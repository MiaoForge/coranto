use std::collections::{BTreeSet, HashMap};
use std::str::FromStr;

use coranto_core::{AuditEventKind, ItemRole, ProtocolKind, TriageState};
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;
use crate::models::{
    AuditLogRecord, DraftKind, DraftRecord, FileViewedStateRecord, ItemRecord, MailMessageRecord,
    NewAuditLogEntry, PrCheckRecord, PrCommentRecord, PrCommitRecord, PrDiffRecord, PrRecord,
    RepositoryRecord, SubscriptionRecord,
};

/// Computes lowercase hex SHA-256 of arbitrary raw bytes.
pub fn sha256_bytes_hex(payload: &[u8]) -> String {
    let digest = Sha256::digest(payload);
    hex::encode(digest)
}

/// Computes lowercase hex SHA-256 of UTF-8 `payload`.
pub fn sha256_hex(payload: &str) -> String {
    sha256_bytes_hex(payload.as_bytes())
}

pub async fn upsert_repository_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo: &RepositoryRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO repositories (
          id, slug, display_name, protocol, local_git_path, pinned_slot, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        ON CONFLICT(id) DO UPDATE SET
          slug = excluded.slug,
          display_name = excluded.display_name,
          protocol = excluded.protocol,
          local_git_path = excluded.local_git_path,
          pinned_slot = excluded.pinned_slot,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&repo.id)
    .bind(&repo.slug)
    .bind(&repo.display_name)
    .bind(repo.protocol.as_str())
    .bind(&repo.local_git_path)
    .bind(repo.pinned_slot)
    .bind(repo.created_at)
    .bind(repo.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_repositories(pool: &SqlitePool) -> Result<Vec<RepositoryRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, slug, display_name, protocol, local_git_path, pinned_slot, created_at, updated_at
        FROM repositories
        ORDER BY COALESCE(pinned_slot, 999) ASC, slug ASC
        "#,
    )
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let protocol_raw: String = row.try_get("protocol")?;
        out.push(RepositoryRecord {
            id: row.try_get("id")?,
            slug: row.try_get("slug")?,
            display_name: row.try_get("display_name")?,
            protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
            local_git_path: row.try_get("local_git_path")?,
            pinned_slot: row.try_get("pinned_slot")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

pub async fn upsert_subscription_tx(
    tx: &mut Transaction<'_, Sqlite>,
    sub: &SubscriptionRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO subscriptions (
          id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        ON CONFLICT(id) DO UPDATE SET
          repo_id = excluded.repo_id,
          kind = excluded.kind,
          query = excluded.query,
          enabled = excluded.enabled,
          last_synced_at = excluded.last_synced_at,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&sub.id)
    .bind(&sub.repo_id)
    .bind(&sub.kind)
    .bind(&sub.query)
    .bind(i64::from(sub.enabled))
    .bind(sub.last_synced_at)
    .bind(sub.created_at)
    .bind(sub.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_subscriptions(
    pool: &SqlitePool,
    repo_id: &str,
) -> Result<Vec<SubscriptionRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, repo_id, kind, query, enabled, last_synced_at, created_at, updated_at
        FROM subscriptions
        WHERE repo_id = ?1
        ORDER BY id ASC
        "#,
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let enabled: i64 = row.try_get("enabled")?;
        out.push(SubscriptionRecord {
            id: row.try_get("id")?,
            repo_id: row.try_get("repo_id")?,
            kind: row.try_get("kind")?,
            query: row.try_get("query")?,
            enabled: enabled != 0,
            last_synced_at: row.try_get("last_synced_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

pub async fn upsert_item_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item: &ItemRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO items (
          id, repo_id, protocol, external_id, role, title, author_name, author_email,
          latest_revision, status, triage_state, snooze_until, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(id) DO UPDATE SET
          repo_id = excluded.repo_id,
          protocol = excluded.protocol,
          external_id = excluded.external_id,
          role = excluded.role,
          title = excluded.title,
          author_name = excluded.author_name,
          author_email = excluded.author_email,
          latest_revision = excluded.latest_revision,
          status = excluded.status,
          triage_state = excluded.triage_state,
          snooze_until = excluded.snooze_until,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&item.id)
    .bind(&item.repo_id)
    .bind(item.protocol.as_str())
    .bind(&item.external_id)
    .bind(item.role.as_str())
    .bind(&item.title)
    .bind(&item.author_name)
    .bind(&item.author_email)
    .bind(&item.latest_revision)
    .bind(&item.status)
    .bind(item.triage_state.as_str())
    .bind(item.snooze_until)
    .bind(item.created_at)
    .bind(item.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Sync-safe item upsert keyed by `(repo_id, external_id)`.
///
/// Preserves existing local user state (`id`, `role`, `triage_state`,
/// `snooze_until`, `created_at`) on conflict and returns the persisted item ID.
pub async fn upsert_synced_item_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item: &ItemRecord,
) -> Result<String, DbError> {
    let persisted_id: String = sqlx::query_scalar(
        r#"
        INSERT INTO items (
          id, repo_id, protocol, external_id, role, title, author_name, author_email,
          latest_revision, status, triage_state, snooze_until, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(repo_id, external_id) DO UPDATE SET
          protocol = excluded.protocol,
          synced_role = excluded.role,
          title = excluded.title,
          author_name = excluded.author_name,
          author_email = excluded.author_email,
          latest_revision = excluded.latest_revision,
          status = excluded.status,
          updated_at = excluded.updated_at
        RETURNING id
        "#,
    )
    .bind(&item.id)
    .bind(&item.repo_id)
    .bind(item.protocol.as_str())
    .bind(&item.external_id)
    .bind(item.role.as_str())
    .bind(&item.title)
    .bind(&item.author_name)
    .bind(&item.author_email)
    .bind(&item.latest_revision)
    .bind(&item.status)
    .bind(item.triage_state.as_str())
    .bind(item.snooze_until)
    .bind(item.created_at)
    .bind(item.updated_at)
    .fetch_one(&mut **tx)
    .await?;
    Ok(persisted_id)
}

/// Looks up an item inside an active transaction by `(repo_id, external_id)`.
pub async fn get_item_by_external_id_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    external_id: &str,
) -> Result<Option<ItemRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, repo_id, protocol, external_id, role, title, author_name, author_email,
               latest_revision, status, triage_state, snooze_until, created_at, updated_at
        FROM items
        WHERE repo_id = ?1 AND external_id = ?2
        "#,
    )
    .bind(repo_id)
    .bind(external_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(item_from_row).transpose()
}

/// Looks up an item inside an active transaction by its primary key `id`.
pub async fn get_item_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
) -> Result<Option<ItemRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, repo_id, protocol, external_id, role, title, author_name, author_email,
               latest_revision, status, triage_state, snooze_until, created_at, updated_at
        FROM items
        WHERE id = ?1
        "#,
    )
    .bind(item_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(item_from_row).transpose()
}

/// Resolves existing `(message_id -> item_id)` mappings inside `repo_id` for a
/// batch of candidate Message-IDs so incremental syncs attach to the persisted item.
pub async fn find_items_by_message_ids_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    message_ids: &[String],
) -> Result<HashMap<String, String>, DbError> {
    const CHUNK_SIZE: usize = 500;
    let mut mapping = HashMap::new();
    for chunk in message_ids.chunks(CHUNK_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            r#"
            SELECT m.message_id, m.item_id
            FROM mail_messages m
            INNER JOIN items i ON i.id = m.item_id
            WHERE i.repo_id = ? AND m.message_id IN ({placeholders})
            "#
        );
        let mut query = sqlx::query(&sql).bind(repo_id);
        for msg_id in chunk {
            query = query.bind(msg_id);
        }
        let rows = query.fetch_all(&mut **tx).await?;
        for row in rows {
            let message_id: String = row.try_get("message_id")?;
            let item_id: String = row.try_get("item_id")?;
            mapping.entry(message_id).or_insert(item_id);
        }
    }
    Ok(mapping)
}

/// Resolves all persisted items inside `repo_id` connected to any ID in
/// `message_ids` via forward (`m.message_id`), reverse (`m.in_reply_to`,
/// `m.references_json`), or shared-ancestor matching.
///
/// Returns `message_id_or_ref -> set of matching item_ids`.
pub async fn find_related_items_by_message_ids_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    message_ids: &[String],
) -> Result<HashMap<String, BTreeSet<String>>, DbError> {
    const CHUNK_SIZE: usize = 300;
    let mut mapping: HashMap<String, BTreeSet<String>> = HashMap::new();
    for chunk in message_ids.chunks(CHUNK_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            r#"
            SELECT m.message_id AS matched_id, m.item_id AS item_id
            FROM mail_messages m
            INNER JOIN items i ON i.id = m.item_id
            WHERE i.repo_id = ? AND m.message_id IN ({placeholders})
            UNION
            SELECT m.in_reply_to AS matched_id, m.item_id AS item_id
            FROM mail_messages m
            INNER JOIN items i ON i.id = m.item_id
            WHERE i.repo_id = ? AND m.in_reply_to IN ({placeholders})
            UNION
            SELECT CAST(je.value AS TEXT) AS matched_id, m.item_id AS item_id
            FROM mail_messages m
            INNER JOIN items i ON i.id = m.item_id
            INNER JOIN json_each(m.references_json) je
            WHERE i.repo_id = ? AND je.value IN ({placeholders})
            "#
        );
        let mut query = sqlx::query(&sql);
        for _ in 0..3 {
            query = query.bind(repo_id);
            for msg_id in chunk {
                query = query.bind(msg_id);
            }
        }
        let rows = query.fetch_all(&mut **tx).await?;
        for row in rows {
            let matched_id: String = row.try_get("matched_id")?;
            let item_id: String = row.try_get("item_id")?;
            mapping.entry(matched_id).or_default().insert(item_id);
        }
    }
    Ok(mapping)
}

/// Merges `secondary_item_id` into `primary_item_id` inside an active transaction:
/// - deduplicates and migrates `mail_messages`,
/// - migrates `drafts`,
/// - migrates `outbound_mail_deliveries`, `approval_tokens`, `verification_runs`,
///   `ensemble_runs`, and `worktrees` (preserving all history and local state),
/// - merges `file_viewed_states` (preserving `viewed = 1` on conflict),
/// - preserves non-default local `triage_state`/`snooze_until`/`role` and maximum `vN` revision,
/// - deletes the empty `secondary_item_id` shell row (allowing `audit_log` FK `ON DELETE SET NULL`).
pub async fn merge_items_tx(
    tx: &mut Transaction<'_, Sqlite>,
    primary_item_id: &str,
    secondary_item_id: &str,
    updated_at: i64,
) -> Result<(), DbError> {
    if primary_item_id == secondary_item_id {
        return Ok(());
    }
    let Some(primary) = get_item_tx(tx, primary_item_id).await? else {
        return Ok(());
    };
    let Some(secondary) = get_item_tx(tx, secondary_item_id).await? else {
        return Ok(());
    };

    let primary_v = parse_rev_num(&primary.latest_revision);
    let secondary_v = parse_rev_num(&secondary.latest_revision);
    let merged_rev = format!("v{}", primary_v.max(secondary_v).max(1));

    let (merged_triage, merged_snooze) = if primary.triage_state == TriageState::Inbox
        && secondary.triage_state != TriageState::Inbox
    {
        (secondary.triage_state, secondary.snooze_until)
    } else {
        (primary.triage_state, primary.snooze_until)
    };
    let merged_role = if primary.role == ItemRole::ToReview && secondary.role != ItemRole::ToReview
    {
        secondary.role
    } else {
        primary.role
    };

    // Drop duplicate message IDs from secondary before re-parenting remaining rows.
    sqlx::query(
        r#"
        DELETE FROM mail_messages
        WHERE item_id = ?1
          AND message_id IN (
            SELECT message_id FROM mail_messages WHERE item_id = ?2
          )
        "#,
    )
    .bind(secondary_item_id)
    .bind(primary_item_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query("UPDATE mail_messages SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    sqlx::query("UPDATE drafts SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    // Preserve outbound mailing list delivery history across thread/series merges
    // before deleting the secondary item (FK is ON DELETE RESTRICT).
    sqlx::query("UPDATE outbound_mail_deliveries SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    // Preserve approval token item bindings instead of letting ON DELETE SET NULL clear them.
    sqlx::query("UPDATE approval_tokens SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    // Preserve completed/in-flight verification runs (FK is ON DELETE CASCADE).
    sqlx::query("UPDATE verification_runs SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    // Preserve Ensemble review runs across merges (FK is ON DELETE CASCADE).
    sqlx::query("UPDATE ensemble_runs SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    // Preserve worktrees from both items across merges (UNIQUE(item_id) was dropped in 0010,
    // while `origin_item_id` retains the original leaf path binding for safe deletion).
    sqlx::query("UPDATE worktrees SET item_id = ?1 WHERE item_id = ?2")
        .bind(primary_item_id)
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO file_viewed_states (item_id, revision, file_path, viewed, updated_at)
        SELECT ?1, revision, file_path, viewed, updated_at
        FROM file_viewed_states
        WHERE item_id = ?2
        ON CONFLICT(item_id, revision, file_path) DO UPDATE SET
          viewed = MAX(file_viewed_states.viewed, excluded.viewed),
          updated_at = MAX(file_viewed_states.updated_at, excluded.updated_at)
        "#,
    )
    .bind(primary_item_id)
    .bind(secondary_item_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM file_viewed_states WHERE item_id = ?1")
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    sqlx::query(
        r#"
        UPDATE items
        SET latest_revision = ?1,
            triage_state = ?2,
            snooze_until = ?3,
            role = ?4,
            updated_at = ?5
        WHERE id = ?6
        "#,
    )
    .bind(merged_rev)
    .bind(merged_triage.as_str())
    .bind(merged_snooze)
    .bind(merged_role.as_str())
    .bind(updated_at)
    .bind(primary_item_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query("DELETE FROM items WHERE id = ?1")
        .bind(secondary_item_id)
        .execute(&mut **tx)
        .await?;

    Ok(())
}

/// Picks the deterministic primary item (earliest `created_at`, tie-break `id`)
/// from `matched_ids`, merges every other item into it, and returns the primary ID.
pub async fn merge_matched_items_tx(
    tx: &mut Transaction<'_, Sqlite>,
    matched_ids: &BTreeSet<String>,
    updated_at: i64,
) -> Result<String, DbError> {
    let mut best: Option<(i64, String)> = None;
    for id in matched_ids {
        if let Some(item) = get_item_tx(tx, id).await? {
            let key = (item.created_at, item.id);
            if best.as_ref().is_none_or(|curr| key < *curr) {
                best = Some(key);
            }
        }
    }
    let primary_id = best
        .map(|(_, id)| id)
        .or_else(|| matched_ids.iter().next().cloned())
        .unwrap_or_default();
    for secondary_id in matched_ids {
        if secondary_id != &primary_id {
            merge_items_tx(tx, &primary_id, secondary_id, updated_at).await?;
        }
    }
    Ok(primary_id)
}

fn parse_rev_num(rev: &str) -> u32 {
    rev.strip_prefix('v')
        .or_else(|| rev.strip_prefix('V'))
        .and_then(|digits| digits.parse::<u32>().ok())
        .unwrap_or(0)
}

/// Resolves existing `(external_id -> set of item_ids)` mappings inside `repo_id`
/// matching both current `items.external_id` AND historical `series_external_id`
/// values recorded in `mail_messages.raw_headers_json`.
///
/// Checking historical `series_external_id` ensures that after a series rename
/// (`A -> B`), a later unlinked message carrying old key `A` still attaches to
/// the original persisted `item.id` without causing a primary-key collision.
pub async fn find_items_by_external_ids_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    external_ids: &[String],
) -> Result<HashMap<String, BTreeSet<String>>, DbError> {
    const CHUNK_SIZE: usize = 300;
    let mut mapping: HashMap<String, BTreeSet<String>> = HashMap::new();
    for chunk in external_ids.chunks(CHUNK_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            r#"
            SELECT external_id AS ext_id, id AS item_id
            FROM items
            WHERE repo_id = ? AND external_id IN ({placeholders})
            UNION
            SELECT json_extract(m.raw_headers_json, '$.series_external_id') AS ext_id,
                   m.item_id AS item_id
            FROM mail_messages m
            INNER JOIN items i ON i.id = m.item_id
            WHERE i.repo_id = ?
              AND json_extract(m.raw_headers_json, '$.series_external_id') IN ({placeholders})
            "#
        );
        let mut query = sqlx::query(&sql);
        for _ in 0..2 {
            query = query.bind(repo_id);
            for ext_id in chunk {
                query = query.bind(ext_id);
            }
        }
        let rows = query.fetch_all(&mut **tx).await?;
        for row in rows {
            let ext_id: String = row.try_get("ext_id")?;
            let item_id: String = row.try_get("item_id")?;
            mapping.entry(ext_id).or_default().insert(item_id);
        }
    }
    Ok(mapping)
}

/// Allocates a conflict-free `items.id` inside `tx`: uses the deterministic
/// `(repo_id, external_id)` hash unless that primary key is already occupied by
/// a different item (e.g. after a cover promoted `external_id`), in which case
/// `root_msgid` disambiguates the new ID.
pub async fn allocate_conflict_free_item_id_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    external_id: &str,
    root_msgid: &str,
) -> Result<String, DbError> {
    let base_seed = format!("ml-item:{repo_id}:{external_id}");
    let base_id = format!("item-{}", &sha256_hex(&base_seed)[..16]);
    if let Some(existing) = get_item_tx(tx, &base_id).await? {
        if existing.repo_id != repo_id || existing.external_id != external_id {
            let disambig_seed = format!("ml-item:{repo_id}:{external_id}:{root_msgid}");
            return Ok(format!("item-{}", &sha256_hex(&disambig_seed)[..16]));
        }
    }
    Ok(base_id)
}

/// Sync-managed metadata fields updated on an existing item without touching
/// user-owned local state (`role`, `triage_state`, `snooze_until`, `created_at`).
#[derive(Debug, Clone, Copy)]
pub struct SyncedItemUpdate<'a> {
    pub item_id: &'a str,
    pub external_id: Option<&'a str>,
    pub title: &'a str,
    pub author_name: &'a str,
    pub author_email: Option<&'a str>,
    pub latest_revision: &'a str,
    pub status: &'a str,
    pub updated_at: i64,
}

/// Updates an existing item's sync-managed metadata in place while preserving
/// user-owned local fields (`role`, `triage_state`, `snooze_until`, `created_at`).
pub async fn update_synced_item_by_id_tx(
    tx: &mut Transaction<'_, Sqlite>,
    update: &SyncedItemUpdate<'_>,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE items
        SET external_id = COALESCE(?1, external_id),
            title = ?2,
            author_name = ?3,
            author_email = ?4,
            latest_revision = ?5,
            status = ?6,
            updated_at = ?7
        WHERE id = ?8
        "#,
    )
    .bind(update.external_id)
    .bind(update.title)
    .bind(update.author_name)
    .bind(update.author_email)
    .bind(update.latest_revision)
    .bind(update.status)
    .bind(update.updated_at)
    .bind(update.item_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Sync-safe mail message insert deduplicated by `(item_id, message_id)`.
/// Returns `true` if a new row was inserted and `false` if it already existed.
pub async fn upsert_synced_mail_message_tx(
    tx: &mut Transaction<'_, Sqlite>,
    msg: &MailMessageRecord,
) -> Result<bool, DbError> {
    let res = sqlx::query(
        r#"
        INSERT INTO mail_messages (
          id, item_id, message_id, in_reply_to, references_json, series_version,
          patch_index, patch_total, from_name, from_addr, to_json, cc_json,
          subject, body_text, raw_headers_json, sent_at, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
        ON CONFLICT(item_id, message_id) DO NOTHING
        "#,
    )
    .bind(&msg.id)
    .bind(&msg.item_id)
    .bind(&msg.message_id)
    .bind(&msg.in_reply_to)
    .bind(&msg.references_json)
    .bind(msg.series_version)
    .bind(msg.patch_index)
    .bind(msg.patch_total)
    .bind(&msg.from_name)
    .bind(&msg.from_addr)
    .bind(&msg.to_json)
    .bind(&msg.cc_json)
    .bind(&msg.subject)
    .bind(&msg.body_text)
    .bind(&msg.raw_headers_json)
    .bind(msg.sent_at)
    .bind(msg.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Updates `subscriptions.last_synced_at` scoped to `repo_id` inside an active
/// sync transaction so a mismatched repository cannot advance another repo's cursor.
pub async fn mark_subscription_synced_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    subscription_id: &str,
    synced_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE subscriptions
        SET last_synced_at = ?1, updated_at = ?1
        WHERE id = ?2 AND repo_id = ?3
        "#,
    )
    .bind(synced_at)
    .bind(subscription_id)
    .bind(repo_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn get_item(pool: &SqlitePool, item_id: &str) -> Result<Option<ItemRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, repo_id, protocol, external_id, role, title, author_name, author_email,
               latest_revision, status, triage_state, snooze_until, created_at, updated_at
        FROM items
        WHERE id = ?1
        "#,
    )
    .bind(item_id)
    .fetch_optional(pool)
    .await?;

    row.map(item_from_row).transpose()
}

pub async fn list_items(
    pool: &SqlitePool,
    triage_state: Option<TriageState>,
) -> Result<Vec<ItemRecord>, DbError> {
    let rows = match triage_state {
        Some(state) => {
            sqlx::query(
                r#"
                SELECT id, repo_id, protocol, external_id, role, title, author_name, author_email,
                       latest_revision, status, triage_state, snooze_until, created_at, updated_at
                FROM items
                WHERE triage_state = ?1
                ORDER BY updated_at DESC, id ASC
                "#,
            )
            .bind(state.as_str())
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(
                r#"
                SELECT id, repo_id, protocol, external_id, role, title, author_name, author_email,
                       latest_revision, status, triage_state, snooze_until, created_at, updated_at
                FROM items
                ORDER BY updated_at DESC, id ASC
                "#,
            )
            .fetch_all(pool)
            .await?
        }
    };

    rows.into_iter().map(item_from_row).collect()
}

pub async fn update_item_triage_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    triage_state: TriageState,
    snooze_until: Option<i64>,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE items
        SET triage_state = ?1, snooze_until = ?2, updated_at = ?3
        WHERE id = ?4
        "#,
    )
    .bind(triage_state.as_str())
    .bind(snooze_until)
    .bind(updated_at)
    .bind(item_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn update_item_role_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    role: ItemRole,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE items
        SET role = ?1, updated_at = ?2
        WHERE id = ?3
        "#,
    )
    .bind(role.as_str())
    .bind(updated_at)
    .bind(item_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

pub async fn delete_item_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query("DELETE FROM items WHERE id = ?1")
        .bind(item_id)
        .execute(&mut **tx)
        .await?;
    Ok(res.rows_affected())
}

pub async fn upsert_mail_message_tx(
    tx: &mut Transaction<'_, Sqlite>,
    msg: &MailMessageRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO mail_messages (
          id, item_id, message_id, in_reply_to, references_json, series_version,
          patch_index, patch_total, from_name, from_addr, to_json, cc_json,
          subject, body_text, raw_headers_json, sent_at, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
        ON CONFLICT(id) DO UPDATE SET
          item_id = excluded.item_id,
          message_id = excluded.message_id,
          in_reply_to = excluded.in_reply_to,
          references_json = excluded.references_json,
          series_version = excluded.series_version,
          patch_index = excluded.patch_index,
          patch_total = excluded.patch_total,
          from_name = excluded.from_name,
          from_addr = excluded.from_addr,
          to_json = excluded.to_json,
          cc_json = excluded.cc_json,
          subject = excluded.subject,
          body_text = excluded.body_text,
          raw_headers_json = excluded.raw_headers_json,
          sent_at = excluded.sent_at
        "#,
    )
    .bind(&msg.id)
    .bind(&msg.item_id)
    .bind(&msg.message_id)
    .bind(&msg.in_reply_to)
    .bind(&msg.references_json)
    .bind(msg.series_version)
    .bind(msg.patch_index)
    .bind(msg.patch_total)
    .bind(&msg.from_name)
    .bind(&msg.from_addr)
    .bind(&msg.to_json)
    .bind(&msg.cc_json)
    .bind(&msg.subject)
    .bind(&msg.body_text)
    .bind(&msg.raw_headers_json)
    .bind(msg.sent_at)
    .bind(msg.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_mail_messages_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
) -> Result<Vec<MailMessageRecord>, DbError> {
    list_mail_messages_exec(&mut **tx, item_id).await
}

pub async fn list_mail_messages(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<MailMessageRecord>, DbError> {
    list_mail_messages_exec(pool, item_id).await
}

async fn list_mail_messages_exec<'e, E>(
    executor: E,
    item_id: &str,
) -> Result<Vec<MailMessageRecord>, DbError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, message_id, in_reply_to, references_json, series_version,
               patch_index, patch_total, from_name, from_addr, to_json, cc_json,
               subject, body_text, raw_headers_json, sent_at, created_at
        FROM mail_messages
        WHERE item_id = ?1
        ORDER BY sent_at ASC, id ASC
        "#,
    )
    .bind(item_id)
    .fetch_all(executor)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(MailMessageRecord {
            id: row.try_get("id")?,
            item_id: row.try_get("item_id")?,
            message_id: row.try_get("message_id")?,
            in_reply_to: row.try_get("in_reply_to")?,
            references_json: row.try_get("references_json")?,
            series_version: row.try_get("series_version")?,
            patch_index: row.try_get("patch_index")?,
            patch_total: row.try_get("patch_total")?,
            from_name: row.try_get("from_name")?,
            from_addr: row.try_get("from_addr")?,
            to_json: row.try_get("to_json")?,
            cc_json: row.try_get("cc_json")?,
            subject: row.try_get("subject")?,
            body_text: row.try_get("body_text")?,
            raw_headers_json: row.try_get("raw_headers_json")?,
            sent_at: row.try_get("sent_at")?,
            created_at: row.try_get("created_at")?,
        });
    }
    Ok(out)
}

pub async fn upsert_pr_record_tx(
    tx: &mut Transaction<'_, Sqlite>,
    pr: &PrRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO pr_records (
          item_id, pr_number, author_login, base_ref, base_sha, head_ref, head_sha,
          mergeable_state, ci_summary, body_markdown, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
        ON CONFLICT(item_id) DO UPDATE SET
          pr_number = excluded.pr_number,
          author_login = excluded.author_login,
          base_ref = excluded.base_ref,
          base_sha = excluded.base_sha,
          head_ref = excluded.head_ref,
          head_sha = excluded.head_sha,
          mergeable_state = excluded.mergeable_state,
          ci_summary = excluded.ci_summary,
          body_markdown = excluded.body_markdown,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&pr.item_id)
    .bind(pr.pr_number)
    .bind(&pr.author_login)
    .bind(&pr.base_ref)
    .bind(&pr.base_sha)
    .bind(&pr.head_ref)
    .bind(&pr.head_sha)
    .bind(&pr.mergeable_state)
    .bind(&pr.ci_summary)
    .bind(&pr.body_markdown)
    .bind(pr.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_pr_record_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
) -> Result<Option<PrRecord>, DbError> {
    get_pr_record_exec(&mut **tx, item_id).await
}

pub async fn get_pr_record(pool: &SqlitePool, item_id: &str) -> Result<Option<PrRecord>, DbError> {
    get_pr_record_exec(pool, item_id).await
}

async fn get_pr_record_exec<'e, E>(executor: E, item_id: &str) -> Result<Option<PrRecord>, DbError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let row = sqlx::query(
        r#"
        SELECT item_id, pr_number, author_login, base_ref, base_sha, head_ref, head_sha,
               mergeable_state, ci_summary, body_markdown, updated_at
        FROM pr_records
        WHERE item_id = ?1
        "#,
    )
    .bind(item_id)
    .fetch_optional(executor)
    .await?;

    match row {
        Some(row) => Ok(Some(PrRecord {
            item_id: row.try_get("item_id")?,
            pr_number: row.try_get("pr_number")?,
            author_login: row.try_get("author_login")?,
            base_ref: row.try_get("base_ref")?,
            base_sha: row.try_get("base_sha")?,
            head_ref: row.try_get("head_ref")?,
            head_sha: row.try_get("head_sha")?,
            mergeable_state: row.try_get("mergeable_state")?,
            ci_summary: row.try_get("ci_summary")?,
            body_markdown: row.try_get("body_markdown")?,
            updated_at: row.try_get("updated_at")?,
        })),
        None => Ok(None),
    }
}

pub async fn upsert_pr_comment_tx(
    tx: &mut Transaction<'_, Sqlite>,
    comment: &PrCommentRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO pr_comments (
          id, item_id, external_comment_id, thread_id, in_reply_to_id, author_login,
          file_path, diff_side, start_line, end_line, body_markdown,
          is_resolved, is_outdated, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        ON CONFLICT(id) DO UPDATE SET
          item_id = excluded.item_id,
          external_comment_id = excluded.external_comment_id,
          thread_id = excluded.thread_id,
          in_reply_to_id = excluded.in_reply_to_id,
          author_login = excluded.author_login,
          file_path = excluded.file_path,
          diff_side = excluded.diff_side,
          start_line = excluded.start_line,
          end_line = excluded.end_line,
          body_markdown = excluded.body_markdown,
          is_resolved = excluded.is_resolved,
          is_outdated = excluded.is_outdated,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&comment.id)
    .bind(&comment.item_id)
    .bind(&comment.external_comment_id)
    .bind(&comment.thread_id)
    .bind(&comment.in_reply_to_id)
    .bind(&comment.author_login)
    .bind(&comment.file_path)
    .bind(&comment.diff_side)
    .bind(comment.start_line)
    .bind(comment.end_line)
    .bind(&comment.body_markdown)
    .bind(i64::from(comment.is_resolved))
    .bind(i64::from(comment.is_outdated))
    .bind(comment.created_at)
    .bind(comment.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_pr_comments_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
) -> Result<Vec<PrCommentRecord>, DbError> {
    list_pr_comments_exec(&mut **tx, item_id).await
}

pub async fn list_pr_comments(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<PrCommentRecord>, DbError> {
    list_pr_comments_exec(pool, item_id).await
}

async fn list_pr_comments_exec<'e, E>(
    executor: E,
    item_id: &str,
) -> Result<Vec<PrCommentRecord>, DbError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, external_comment_id, thread_id, in_reply_to_id, author_login,
               file_path, diff_side, start_line, end_line, body_markdown,
               is_resolved, is_outdated, created_at, updated_at
        FROM pr_comments
        WHERE item_id = ?1
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(item_id)
    .fetch_all(executor)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let is_resolved: i64 = row.try_get("is_resolved")?;
        let is_outdated: i64 = row.try_get("is_outdated")?;
        out.push(PrCommentRecord {
            id: row.try_get("id")?,
            item_id: row.try_get("item_id")?,
            external_comment_id: row.try_get("external_comment_id")?,
            thread_id: row.try_get("thread_id")?,
            in_reply_to_id: row.try_get("in_reply_to_id")?,
            author_login: row.try_get("author_login")?,
            file_path: row.try_get("file_path")?,
            diff_side: row.try_get("diff_side")?,
            start_line: row.try_get("start_line")?,
            end_line: row.try_get("end_line")?,
            body_markdown: row.try_get("body_markdown")?,
            is_resolved: is_resolved != 0,
            is_outdated: is_outdated != 0,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

pub async fn upsert_pr_check_tx(
    tx: &mut Transaction<'_, Sqlite>,
    check: &PrCheckRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO pr_checks (
          id, item_id, external_check_id, name, status, conclusion, details_url, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        ON CONFLICT(id) DO UPDATE SET
          item_id = excluded.item_id,
          external_check_id = excluded.external_check_id,
          name = excluded.name,
          status = excluded.status,
          conclusion = excluded.conclusion,
          details_url = excluded.details_url,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&check.id)
    .bind(&check.item_id)
    .bind(&check.external_check_id)
    .bind(&check.name)
    .bind(&check.status)
    .bind(&check.conclusion)
    .bind(&check.details_url)
    .bind(check.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_pr_checks(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<PrCheckRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, external_check_id, name, status, conclusion, details_url, updated_at
        FROM pr_checks
        WHERE item_id = ?1
        ORDER BY name ASC, id ASC
        "#,
    )
    .bind(item_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(PrCheckRecord {
            id: row.try_get("id")?,
            item_id: row.try_get("item_id")?,
            external_check_id: row.try_get("external_check_id")?,
            name: row.try_get("name")?,
            status: row.try_get("status")?,
            conclusion: row.try_get("conclusion")?,
            details_url: row.try_get("details_url")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

pub async fn upsert_draft_tx(
    tx: &mut Transaction<'_, Sqlite>,
    draft: &DraftRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO drafts (
          id, item_id, protocol, draft_kind, target_revision, target_message_id, reply_to_addr,
          subject, to_json, cc_json, review_decision, body_text, inline_comments_json,
          trim_context, trailers_json, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
        ON CONFLICT(id) DO UPDATE SET
          item_id = excluded.item_id,
          protocol = excluded.protocol,
          draft_kind = excluded.draft_kind,
          target_revision = excluded.target_revision,
          target_message_id = excluded.target_message_id,
          reply_to_addr = excluded.reply_to_addr,
          subject = excluded.subject,
          to_json = excluded.to_json,
          cc_json = excluded.cc_json,
          review_decision = excluded.review_decision,
          body_text = excluded.body_text,
          inline_comments_json = excluded.inline_comments_json,
          trim_context = excluded.trim_context,
          trailers_json = excluded.trailers_json,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&draft.id)
    .bind(&draft.item_id)
    .bind(draft.protocol.as_str())
    .bind(draft.draft_kind.as_str())
    .bind(&draft.target_revision)
    .bind(&draft.target_message_id)
    .bind(&draft.reply_to_addr)
    .bind(&draft.subject)
    .bind(&draft.to_json)
    .bind(&draft.cc_json)
    .bind(&draft.review_decision)
    .bind(&draft.body_text)
    .bind(&draft.inline_comments_json)
    .bind(i64::from(draft.trim_context))
    .bind(&draft.trailers_json)
    .bind(draft.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_draft_tx(
    tx: &mut Transaction<'_, Sqlite>,
    draft_id: &str,
) -> Result<Option<DraftRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, protocol, draft_kind, target_revision, target_message_id, reply_to_addr,
               subject, to_json, cc_json, review_decision, body_text, inline_comments_json,
               trim_context, trailers_json, updated_at
        FROM drafts
        WHERE id = ?1
        "#,
    )
    .bind(draft_id)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(draft_from_row).transpose()
}

pub async fn get_draft(pool: &SqlitePool, draft_id: &str) -> Result<Option<DraftRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, protocol, draft_kind, target_revision, target_message_id, reply_to_addr,
               subject, to_json, cc_json, review_decision, body_text, inline_comments_json,
               trim_context, trailers_json, updated_at
        FROM drafts
        WHERE id = ?1
        "#,
    )
    .bind(draft_id)
    .fetch_optional(pool)
    .await?;
    row.map(draft_from_row).transpose()
}

fn draft_from_row(row: sqlx::sqlite::SqliteRow) -> Result<DraftRecord, DbError> {
    let protocol_raw: String = row.try_get("protocol")?;
    let draft_kind_raw: String = row.try_get("draft_kind")?;
    let trim_context: i64 = row.try_get("trim_context")?;
    Ok(DraftRecord {
        id: row.try_get("id")?,
        item_id: row.try_get("item_id")?,
        protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
        draft_kind: DraftKind::from_str(&draft_kind_raw).map_err(DbError::InvalidData)?,
        target_revision: row.try_get("target_revision")?,
        target_message_id: row.try_get("target_message_id")?,
        reply_to_addr: row.try_get("reply_to_addr")?,
        subject: row.try_get("subject")?,
        to_json: row.try_get("to_json")?,
        cc_json: row.try_get("cc_json")?,
        review_decision: row.try_get("review_decision")?,
        body_text: row.try_get("body_text")?,
        inline_comments_json: row.try_get("inline_comments_json")?,
        trim_context: trim_context != 0,
        trailers_json: row.try_get("trailers_json")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub async fn set_file_viewed_tx(
    tx: &mut Transaction<'_, Sqlite>,
    state: &FileViewedStateRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO file_viewed_states (item_id, revision, file_path, viewed, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(item_id, revision, file_path) DO UPDATE SET
          viewed = excluded.viewed,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&state.item_id)
    .bind(&state.revision)
    .bind(&state.file_path)
    .bind(i64::from(state.viewed))
    .bind(state.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn list_file_viewed_states(
    pool: &SqlitePool,
    item_id: &str,
    revision: &str,
) -> Result<Vec<FileViewedStateRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT item_id, revision, file_path, viewed, updated_at
        FROM file_viewed_states
        WHERE item_id = ?1 AND revision = ?2
        ORDER BY file_path ASC
        "#,
    )
    .bind(item_id)
    .bind(revision)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let viewed: i64 = row.try_get("viewed")?;
        out.push(FileViewedStateRecord {
            item_id: row.try_get("item_id")?,
            revision: row.try_get("revision")?,
            file_path: row.try_get("file_path")?,
            viewed: viewed != 0,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(out)
}

/// Appends an immutable entry to `audit_log`, automatically computing `payload_sha256`
/// from `payload_json`.
pub async fn append_audit_log_tx(
    tx: &mut Transaction<'_, Sqlite>,
    entry: &NewAuditLogEntry,
) -> Result<i64, DbError> {
    let payload_sha256 = sha256_hex(&entry.payload_json);
    let res = sqlx::query(
        r#"
        INSERT INTO audit_log (created_at, actor, event_type, item_id, payload_sha256, payload_json)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        "#,
    )
    .bind(entry.created_at)
    .bind(&entry.actor)
    .bind(entry.event_type.as_str())
    .bind(&entry.item_id)
    .bind(payload_sha256)
    .bind(&entry.payload_json)
    .execute(&mut **tx)
    .await?;
    Ok(res.last_insert_rowid())
}

pub async fn list_audit_logs(pool: &SqlitePool) -> Result<Vec<AuditLogRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, created_at, actor, event_type, item_id, payload_sha256, payload_json
        FROM audit_log
        ORDER BY id ASC
        "#,
    )
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(AuditLogRecord {
            id: row.try_get("id")?,
            created_at: row.try_get("created_at")?,
            actor: row.try_get("actor")?,
            event_type: row.try_get("event_type")?,
            item_id: row.try_get("item_id")?,
            payload_sha256: row.try_get("payload_sha256")?,
            payload_json: row.try_get("payload_json")?,
        });
    }
    Ok(out)
}

/// Looks up the latest `ai_suggestion` audit row matching `suggestion_id` via
/// the partial JSON expression index (`LIMIT 1`), avoiding full-table scans.
pub async fn find_latest_ai_suggestion_by_id(
    pool: &SqlitePool,
    suggestion_id: &str,
) -> Result<Option<AuditLogRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, created_at, actor, event_type, item_id, payload_sha256, payload_json
        FROM audit_log
        WHERE event_type = ?1
          AND json_valid(payload_json) = 1
          AND json_extract(payload_json, '$.suggestion_id') = ?2
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(AuditEventKind::AiSuggestion.as_str())
    .bind(suggestion_id)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => Ok(Some(AuditLogRecord {
            id: row.try_get("id")?,
            created_at: row.try_get("created_at")?,
            actor: row.try_get("actor")?,
            event_type: row.try_get("event_type")?,
            item_id: row.try_get("item_id")?,
            payload_sha256: row.try_get("payload_sha256")?,
            payload_json: row.try_get("payload_json")?,
        })),
        None => Ok(None),
    }
}

pub async fn get_latest_draft_for_item(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Option<DraftRecord>, DbError> {
    get_latest_draft_for_item_by_kind(pool, item_id, DraftKind::Reply).await
}

pub async fn get_latest_draft_for_item_by_kind(
    pool: &SqlitePool,
    item_id: &str,
    draft_kind: DraftKind,
) -> Result<Option<DraftRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, protocol, draft_kind, target_revision, target_message_id, reply_to_addr,
               subject, to_json, cc_json, review_decision, body_text, inline_comments_json,
               trim_context, trailers_json, updated_at
        FROM drafts
        WHERE item_id = ?1 AND draft_kind = ?2
        ORDER BY updated_at DESC, id ASC
        LIMIT 1
        "#,
    )
    .bind(item_id)
    .bind(draft_kind.as_str())
    .fetch_optional(pool)
    .await?;

    row.map(draft_from_row).transpose()
}

/// Atomically deletes only the currently displayed/latest reply draft for `item_id`
/// (matching `get_latest_draft_for_item` ordering) and records a
/// `human_draft_edit` entry in `audit_log` when a row was deleted.
///
/// Cover letter drafts, author iteration drafts, and any older merged reply
/// draft rows for `item_id` remain intact.
pub async fn delete_latest_draft_for_item_with_audit(
    pool: &SqlitePool,
    item_id: &str,
    actor: &str,
    now_unix_secs: i64,
    audit_payload_for_draft: impl FnOnce(&str) -> String,
) -> Result<(Option<String>, Option<i64>), DbError> {
    delete_latest_draft_for_item_by_kind_with_audit(
        pool,
        item_id,
        DraftKind::Reply,
        actor,
        now_unix_secs,
        audit_payload_for_draft,
    )
    .await
}

pub async fn delete_latest_draft_for_item_by_kind_with_audit(
    pool: &SqlitePool,
    item_id: &str,
    draft_kind: DraftKind,
    actor: &str,
    now_unix_secs: i64,
    audit_payload_for_draft: impl FnOnce(&str) -> String,
) -> Result<(Option<String>, Option<i64>), DbError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let target_id: Option<String> = sqlx::query_scalar(
        r#"
        SELECT id
        FROM drafts
        WHERE item_id = ?1 AND draft_kind = ?2
        ORDER BY updated_at DESC, id ASC
        LIMIT 1
        "#,
    )
    .bind(item_id)
    .bind(draft_kind.as_str())
    .fetch_optional(&mut *tx)
    .await?;

    let (deleted_id, audit_id) = match target_id {
        Some(draft_id) => {
            let res = sqlx::query("DELETE FROM drafts WHERE id = ?1")
                .bind(&draft_id)
                .execute(&mut *tx)
                .await?;
            if res.rows_affected() > 0 {
                let payload_json = audit_payload_for_draft(&draft_id);
                let id = append_audit_log_tx(
                    &mut tx,
                    &NewAuditLogEntry {
                        created_at: now_unix_secs,
                        actor: actor.to_owned(),
                        event_type: AuditEventKind::HumanDraftEdit,
                        item_id: Some(item_id.to_owned()),
                        payload_json,
                    },
                )
                .await?;
                (Some(draft_id), Some(id))
            } else {
                (None, None)
            }
        }
        None => (None, None),
    };
    tx.commit().await?;
    Ok((deleted_id, audit_id))
}

/// Atomically upserts a draft and records a paired `human_draft_edit` entry in `audit_log`.
pub async fn save_draft_with_audit(
    pool: &SqlitePool,
    draft: &DraftRecord,
    actor: &str,
    payload_json: &str,
) -> Result<i64, DbError> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    upsert_draft_tx(&mut tx, draft).await?;
    let audit_id = append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: draft.updated_at,
            actor: actor.to_owned(),
            event_type: AuditEventKind::HumanDraftEdit,
            item_id: Some(draft.item_id.clone()),
            payload_json: payload_json.to_owned(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(audit_id)
}

/// Fetches a repository record inside an active transaction.
pub async fn get_repository_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
) -> Result<Option<RepositoryRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, slug, display_name, protocol, local_git_path, pinned_slot, created_at, updated_at
        FROM repositories
        WHERE id = ?1
        "#,
    )
    .bind(repo_id)
    .fetch_optional(&mut **tx)
    .await?;

    match row {
        Some(row) => {
            let protocol_raw: String = row.try_get("protocol")?;
            Ok(Some(RepositoryRecord {
                id: row.try_get("id")?,
                slug: row.try_get("slug")?,
                display_name: row.try_get("display_name")?,
                protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
                local_git_path: row.try_get("local_git_path")?,
                pinned_slot: row.try_get("pinned_slot")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
            }))
        }
        None => Ok(None),
    }
}

/// Sync-safe GitHub PR item upsert keyed by `(repo_id, external_id)`.
///
/// Preserves existing local user state (`id`, `role`, `triage_state`,
/// `snooze_until`, `created_at`) on conflict and returns the persisted item ID.
pub async fn upsert_synced_pr_item_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item: &ItemRecord,
) -> Result<String, DbError> {
    let persisted_id: String = sqlx::query_scalar(
        r#"
        INSERT INTO items (
          id, repo_id, protocol, external_id, role, title, author_name, author_email,
          latest_revision, status, triage_state, snooze_until, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(repo_id, external_id) DO UPDATE SET
          protocol = excluded.protocol,
          synced_role = excluded.role,
          title = excluded.title,
          author_name = excluded.author_name,
          author_email = excluded.author_email,
          latest_revision = excluded.latest_revision,
          status = excluded.status,
          updated_at = excluded.updated_at
        RETURNING id
        "#,
    )
    .bind(&item.id)
    .bind(&item.repo_id)
    .bind(item.protocol.as_str())
    .bind(&item.external_id)
    .bind(item.role.as_str())
    .bind(&item.title)
    .bind(&item.author_name)
    .bind(&item.author_email)
    .bind(&item.latest_revision)
    .bind(&item.status)
    .bind(item.triage_state.as_str())
    .bind(item.snooze_until)
    .bind(item.created_at)
    .bind(item.updated_at)
    .fetch_one(&mut **tx)
    .await?;
    Ok(persisted_id)
}

/// Sync-safe GitHub PR comment upsert keyed by `(item_id, external_comment_id)`.
/// Edits, thread resolution, and outdated flags update in place without duplicates.
pub async fn upsert_synced_pr_comment_tx(
    tx: &mut Transaction<'_, Sqlite>,
    comment: &PrCommentRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO pr_comments (
          id, item_id, external_comment_id, thread_id, in_reply_to_id, author_login,
          file_path, diff_side, start_line, end_line, body_markdown,
          is_resolved, is_outdated, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        ON CONFLICT(item_id, external_comment_id) DO UPDATE SET
          thread_id = excluded.thread_id,
          in_reply_to_id = excluded.in_reply_to_id,
          author_login = excluded.author_login,
          file_path = excluded.file_path,
          diff_side = excluded.diff_side,
          start_line = excluded.start_line,
          end_line = excluded.end_line,
          body_markdown = excluded.body_markdown,
          is_resolved = excluded.is_resolved,
          is_outdated = excluded.is_outdated,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&comment.id)
    .bind(&comment.item_id)
    .bind(&comment.external_comment_id)
    .bind(&comment.thread_id)
    .bind(&comment.in_reply_to_id)
    .bind(&comment.author_login)
    .bind(&comment.file_path)
    .bind(&comment.diff_side)
    .bind(comment.start_line)
    .bind(comment.end_line)
    .bind(&comment.body_markdown)
    .bind(i64::from(comment.is_resolved))
    .bind(i64::from(comment.is_outdated))
    .bind(comment.created_at)
    .bind(comment.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Sync-safe GitHub PR check upsert keyed by `(item_id, external_check_id)`.
pub async fn upsert_synced_pr_check_tx(
    tx: &mut Transaction<'_, Sqlite>,
    check: &PrCheckRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO pr_checks (
          id, item_id, external_check_id, name, status, conclusion, details_url, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
        ON CONFLICT(item_id, external_check_id) DO UPDATE SET
          name = excluded.name,
          status = excluded.status,
          conclusion = excluded.conclusion,
          details_url = excluded.details_url,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&check.id)
    .bind(&check.item_id)
    .bind(&check.external_check_id)
    .bind(&check.name)
    .bind(&check.status)
    .bind(&check.conclusion)
    .bind(&check.details_url)
    .bind(check.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Removes stale `pr_comments` rows for `item_id` not present in the latest snapshot.
/// Deleting rows automatically fires the FTS5 delete trigger on `pr_comments`.
pub async fn prune_stale_pr_comments_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    keep_ids_json: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        DELETE FROM pr_comments
        WHERE item_id = ?1
          AND external_comment_id NOT IN (SELECT value FROM json_each(?2))
        "#,
    )
    .bind(item_id)
    .bind(keep_ids_json)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Removes stale `pr_checks` rows for `item_id` not present in the latest snapshot.
pub async fn prune_stale_pr_checks_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    keep_ids_json: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        DELETE FROM pr_checks
        WHERE item_id = ?1
          AND external_check_id NOT IN (SELECT value FROM json_each(?2))
        "#,
    )
    .bind(item_id)
    .bind(keep_ids_json)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// Replaces the ordered commit list for `item_id` atomically within `tx`.
pub async fn replace_pr_commits_tx(
    tx: &mut Transaction<'_, Sqlite>,
    item_id: &str,
    commits: &[PrCommitRecord],
) -> Result<(), DbError> {
    sqlx::query("DELETE FROM pr_commits WHERE item_id = ?1")
        .bind(item_id)
        .execute(&mut **tx)
        .await?;

    for commit in commits {
        sqlx::query(
            r#"
            INSERT INTO pr_commits (
              item_id, commit_sha, position, author_name, author_email,
              message_headline, message_body, committed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
        )
        .bind(item_id)
        .bind(&commit.commit_sha)
        .bind(commit.position)
        .bind(&commit.author_name)
        .bind(&commit.author_email)
        .bind(&commit.message_headline)
        .bind(&commit.message_body)
        .bind(commit.committed_at)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn list_pr_commits(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<Vec<PrCommitRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT item_id, commit_sha, position, author_name, author_email,
               message_headline, message_body, committed_at
        FROM pr_commits
        WHERE item_id = ?1
        ORDER BY position ASC, commit_sha ASC
        "#,
    )
    .bind(item_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(PrCommitRecord {
            item_id: row.try_get("item_id")?,
            commit_sha: row.try_get("commit_sha")?,
            position: row.try_get("position")?,
            author_name: row.try_get("author_name")?,
            author_email: row.try_get("author_email")?,
            message_headline: row.try_get("message_headline")?,
            message_body: row.try_get("message_body")?,
            committed_at: row.try_get("committed_at")?,
        });
    }
    Ok(out)
}

/// Upserts a PR raw unified diff snapshot keyed by `(item_id, head_sha)`.
pub async fn upsert_pr_diff_tx(
    tx: &mut Transaction<'_, Sqlite>,
    diff: &PrDiffRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO pr_diffs (item_id, head_sha, base_sha, base_ref, raw_diff, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        ON CONFLICT(item_id, head_sha) DO UPDATE SET
          base_sha = excluded.base_sha,
          base_ref = excluded.base_ref,
          raw_diff = excluded.raw_diff,
          updated_at = excluded.updated_at
        "#,
    )
    .bind(&diff.item_id)
    .bind(&diff.head_sha)
    .bind(&diff.base_sha)
    .bind(&diff.base_ref)
    .bind(&diff.raw_diff)
    .bind(diff.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_pr_diff(
    pool: &SqlitePool,
    item_id: &str,
    head_sha: &str,
) -> Result<Option<PrDiffRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT item_id, head_sha, base_sha, base_ref, raw_diff, updated_at
        FROM pr_diffs
        WHERE item_id = ?1 AND head_sha = ?2
        "#,
    )
    .bind(item_id)
    .bind(head_sha)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => Ok(Some(PrDiffRecord {
            item_id: row.try_get("item_id")?,
            head_sha: row.try_get("head_sha")?,
            base_sha: row.try_get("base_sha")?,
            base_ref: row.try_get("base_ref")?,
            raw_diff: row.try_get("raw_diff")?,
            updated_at: row.try_get("updated_at")?,
        })),
        None => Ok(None),
    }
}

/// Updates `subscriptions.last_synced_at` scoped to `repo_id` for GitHub PR syncs.
pub async fn mark_github_subscription_synced_tx(
    tx: &mut Transaction<'_, Sqlite>,
    repo_id: &str,
    subscription_id: &str,
    synced_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE subscriptions
        SET last_synced_at = ?1, updated_at = ?1
        WHERE id = ?2 AND repo_id = ?3
        "#,
    )
    .bind(synced_at)
    .bind(subscription_id)
    .bind(repo_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

fn item_from_row(row: sqlx::sqlite::SqliteRow) -> Result<ItemRecord, DbError> {
    let protocol_raw: String = row.try_get("protocol")?;
    let role_raw: String = row.try_get("role")?;
    let triage_raw: String = row.try_get("triage_state")?;
    Ok(ItemRecord {
        id: row.try_get("id")?,
        repo_id: row.try_get("repo_id")?,
        protocol: ProtocolKind::from_str(&protocol_raw).map_err(DbError::InvalidData)?,
        external_id: row.try_get("external_id")?,
        role: ItemRole::from_str(&role_raw).map_err(DbError::InvalidData)?,
        title: row.try_get("title")?,
        author_name: row.try_get("author_name")?,
        author_email: row.try_get("author_email")?,
        latest_revision: row.try_get("latest_revision")?,
        status: row.try_get("status")?,
        triage_state: TriageState::from_str(&triage_raw).map_err(DbError::InvalidData)?,
        snooze_until: row.try_get("snooze_until")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
