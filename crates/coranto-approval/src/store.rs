use coranto_core::{AuditEventKind, OutboundActionKind, OutboundPayloadDto, ProtocolKind};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{sha256_hex, Database, DbError, NewAuditLogEntry};
use sqlx::{Connection, Row, Sqlite, Transaction};
use subtle::ConstantTimeEq;

use crate::canonical::canonical_payload_sha256;
use crate::error::ApprovalError;

const TOKEN_RANDOM_BYTES: usize = 32;
pub const DEFAULT_APPROVAL_TTL_SECS: u64 = 300;
pub const MAX_APPROVAL_TTL_SECS: u64 = 3600;

/// Inputs for issuing a new single-use approval token bound to `payload`.
#[derive(Debug, Clone)]
pub struct IssueTokenInput<'a> {
    pub payload: &'a OutboundPayloadDto,
    pub item_id_fk: Option<&'a str>,
    pub session_id_hash: &'a str,
    pub dry_run_audit_id: Option<i64>,
    pub now_unix_secs: i64,
    pub ttl_secs: u64,
}

/// Newly issued approval token returned once to the confirming caller.
///
/// Only `SHA-256(raw_token)` is stored in SQLite; `raw_token` is never persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedApprovalToken {
    pub token_id: String,
    pub raw_token: String,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub dry_run_audit_id: Option<i64>,
}

/// Proof that a single-use approval token was atomically consumed and logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumedApproval {
    pub token_id: String,
    pub audit_id: i64,
    pub protocol: ProtocolKind,
    pub action_kind: OutboundActionKind,
    pub payload_sha256: String,
    pub consumed_at: i64,
}

/// SQLite-backed store issuing and atomically consuming single-use SHA-256
/// approval tokens bound to exact outbound payload digests.
#[derive(Debug, Clone)]
pub struct ApprovalTokenStore {
    db: Database,
}

impl ApprovalTokenStore {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Generates a 256-bit random token, stores only its SHA-256 hex digest in
    /// `approval_tokens`, and writes an immutable `approval_token_issued` audit record.
    pub async fn issue_token(
        &self,
        input: IssueTokenInput<'_>,
    ) -> Result<IssuedApprovalToken, ApprovalError> {
        if input.ttl_secs == 0 || input.ttl_secs > MAX_APPROVAL_TTL_SECS {
            return Err(ApprovalError::InvalidTtl);
        }
        let ttl_i64 = i64::try_from(input.ttl_secs).map_err(|_| ApprovalError::InvalidTtl)?;
        let expires_at = input
            .now_unix_secs
            .checked_add(ttl_i64)
            .ok_or(ApprovalError::InvalidTtl)?;

        let raw_token = generate_random_hex_token()?;
        let token_hash = sha256_hex(&raw_token);
        let id_suffix = generate_random_hex_token()?;
        let token_id = format!("atok-{}", &id_suffix[..16]);

        let protocol = input.payload.protocol();
        let action_kind = input.payload.action_kind();
        let payload_sha256 = canonical_payload_sha256(input.payload);
        let item_id_fk = input.item_id_fk.map(str::to_owned);

        let mut tx = self.db.begin().await?;
        sqlx::query(
            r#"
            INSERT INTO approval_tokens (
              id, token_hash, item_id, protocol, action_kind, payload_sha256,
              created_at, expires_at, consumed_at, created_by_session_id, dry_run_audit_id
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10)
            "#,
        )
        .bind(&token_id)
        .bind(&token_hash)
        .bind(&item_id_fk)
        .bind(protocol.as_str())
        .bind(action_kind.as_str())
        .bind(&payload_sha256)
        .bind(input.now_unix_secs)
        .bind(expires_at)
        .bind(input.session_id_hash)
        .bind(input.dry_run_audit_id)
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;

        // Never store plaintext token or bearer secret in audit_log.
        let audit_payload = serde_json::to_string(&serde_json::json!({
            "token_id": token_id,
            "protocol": protocol,
            "action_kind": action_kind,
            "payload_sha256": payload_sha256,
            "expires_at": expires_at,
            "dry_run_audit_id": input.dry_run_audit_id,
        }))?;
        append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: input.now_unix_secs,
                actor: "human".to_owned(),
                event_type: AuditEventKind::ApprovalTokenIssued,
                item_id: item_id_fk,
                payload_json: audit_payload,
            },
        )
        .await?;

        tx.commit().await.map_err(DbError::from)?;

        Ok(IssuedApprovalToken {
            token_id,
            raw_token,
            protocol,
            action_kind,
            payload_sha256,
            created_at: input.now_unix_secs,
            expires_at,
            dry_run_audit_id: input.dry_run_audit_id,
        })
    }

    /// Read-only preflight check validating that `raw_token` exists, has not
    /// been consumed or expired, and matches `payload`, `expected_action_kind`,
    /// and (when provided) `expected_item_id`.
    ///
    /// Does not consume the token; the authoritative single-use transition
    /// still happens inside a `BEGIN IMMEDIATE` transaction via
    /// [`consume_token_and_audit_tx`].
    pub async fn verify_token_unconsumed(
        &self,
        raw_token: &str,
        payload: &OutboundPayloadDto,
        now_unix_secs: i64,
        expected_item_id: Option<&str>,
    ) -> Result<String, ApprovalError> {
        let trimmed = raw_token.trim();
        if trimmed.is_empty() {
            return Err(ApprovalError::MissingToken);
        }

        let token_hash = sha256_hex(trimmed);
        let payload_sha256 = canonical_payload_sha256(payload);
        let action_kind = payload.action_kind();

        let existing = sqlx::query(
            r#"
            SELECT id, item_id, action_kind, payload_sha256, expires_at, consumed_at
            FROM approval_tokens
            WHERE token_hash = ?1
            "#,
        )
        .bind(&token_hash)
        .fetch_optional(self.db.pool())
        .await
        .map_err(DbError::from)?;

        let Some(row) = existing else {
            return Err(ApprovalError::InvalidToken);
        };

        let token_id: String = row.try_get("id").map_err(DbError::from)?;
        let stored_consumed: Option<i64> = row.try_get("consumed_at").map_err(DbError::from)?;
        let stored_sha: String = row.try_get("payload_sha256").map_err(DbError::from)?;
        let stored_action: String = row.try_get("action_kind").map_err(DbError::from)?;
        let stored_item_id: Option<String> = row.try_get("item_id").map_err(DbError::from)?;
        let stored_expires: i64 = row.try_get("expires_at").map_err(DbError::from)?;

        if stored_consumed.is_some() {
            return Err(ApprovalError::AlreadyConsumed);
        }
        if stored_action != action_kind.as_str() {
            return Err(ApprovalError::PayloadMismatch);
        }
        if let Some(expected_item) = expected_item_id {
            if stored_item_id.as_deref() != Some(expected_item) {
                return Err(ApprovalError::PayloadMismatch);
            }
        }
        if !bool::from(stored_sha.as_bytes().ct_eq(payload_sha256.as_bytes())) {
            return Err(ApprovalError::PayloadMismatch);
        }
        if stored_expires <= now_unix_secs {
            return Err(ApprovalError::ExpiredToken);
        }
        Ok(token_id)
    }

    /// Atomically consumes a single-use approval token matching `payload` and
    /// appends an immutable `outbound_send_approved` entry to `audit_log`.
    ///
    /// Acquires a SQLite write transaction via `BEGIN IMMEDIATE` so concurrent
    /// callers racing on the same token serialize cleanly under `busy_timeout`:
    /// exactly one succeeds and every other caller receives `AlreadyConsumed`.
    pub async fn consume_token_and_audit(
        &self,
        raw_token: &str,
        payload: &OutboundPayloadDto,
        now_unix_secs: i64,
        actor: &str,
        extra_audit: serde_json::Value,
    ) -> Result<ConsumedApproval, ApprovalError> {
        let mut conn = self.db.pool().acquire().await.map_err(DbError::from)?;
        let mut tx = conn
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(DbError::from)?;
        let consumed = match consume_token_and_audit_tx(
            &mut tx,
            raw_token,
            payload,
            None,
            now_unix_secs,
            actor,
            extra_audit,
        )
        .await
        {
            Ok(consumed) => consumed,
            Err(err) => {
                let _ = tx.rollback().await;
                return Err(err);
            }
        };

        tx.commit().await.map_err(DbError::from)?;
        Ok(consumed)
    }

    /// Atomically consumes a single-use approval token inside an existing
    /// SQLite write transaction (caller should use `BEGIN IMMEDIATE` for strict
    /// write serialization across concurrent senders).
    ///
    /// Verifies exact `payload_sha256`, `action_kind`, and (when supplied)
    /// `item_id` and `expected_action_kind`, marks `consumed_at`, and appends
    /// an immutable `outbound_send_approved` entry to `audit_log` in the same
    /// transaction.
    #[allow(clippy::too_many_arguments)]
    pub async fn consume_token_tx(
        tx: &mut Transaction<'_, Sqlite>,
        raw_token: &str,
        payload: &OutboundPayloadDto,
        expected_item_id: Option<&str>,
        expected_action_kind: Option<OutboundActionKind>,
        now_unix_secs: i64,
        actor: &str,
        extra_audit: serde_json::Value,
    ) -> Result<ConsumedApproval, ApprovalError> {
        consume_token_and_audit_tx_inner(
            tx,
            raw_token,
            payload,
            expected_item_id,
            expected_action_kind,
            now_unix_secs,
            actor,
            extra_audit,
        )
        .await
    }
}

/// Transactional single-use approval token consumption helper.
///
/// Must be called inside a `BEGIN IMMEDIATE` transaction so concurrent callers
/// serialize cleanly and atomic side-effect rows (such as outbound submission
/// records) can be inserted in the exact same SQLite commit.
pub async fn consume_token_and_audit_tx(
    tx: &mut Transaction<'_, Sqlite>,
    raw_token: &str,
    payload: &OutboundPayloadDto,
    expected_item_id: Option<&str>,
    now_unix_secs: i64,
    actor: &str,
    extra_audit: serde_json::Value,
) -> Result<ConsumedApproval, ApprovalError> {
    consume_token_and_audit_tx_inner(
        tx,
        raw_token,
        payload,
        expected_item_id,
        None,
        now_unix_secs,
        actor,
        extra_audit,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn consume_token_and_audit_tx_inner(
    tx: &mut Transaction<'_, Sqlite>,
    raw_token: &str,
    payload: &OutboundPayloadDto,
    expected_item_id: Option<&str>,
    expected_action_kind: Option<OutboundActionKind>,
    now_unix_secs: i64,
    actor: &str,
    extra_audit: serde_json::Value,
) -> Result<ConsumedApproval, ApprovalError> {
    let trimmed = raw_token.trim();
    if trimmed.is_empty() {
        return Err(ApprovalError::MissingToken);
    }

    let token_hash = sha256_hex(trimmed);
    let payload_sha256 = canonical_payload_sha256(payload);
    let protocol = payload.protocol();
    let action_kind = payload.action_kind();
    let expected_action = expected_action_kind.unwrap_or(action_kind);

    let update_res = sqlx::query(
        r#"
        UPDATE approval_tokens
        SET consumed_at = ?1
        WHERE token_hash = ?2
          AND payload_sha256 = ?3
          AND action_kind = ?4
          AND (?5 IS NULL OR item_id = ?5)
          AND consumed_at IS NULL
          AND expires_at > ?1
        "#,
    )
    .bind(now_unix_secs)
    .bind(&token_hash)
    .bind(&payload_sha256)
    .bind(expected_action.as_str())
    .bind(expected_item_id)
    .execute(&mut **tx)
    .await
    .map_err(DbError::from)?;

    if update_res.rows_affected() == 0 {
        let existing = sqlx::query(
            r#"
            SELECT item_id, action_kind, payload_sha256, expires_at, consumed_at
            FROM approval_tokens
            WHERE token_hash = ?1
            "#,
        )
        .bind(&token_hash)
        .fetch_optional(&mut **tx)
        .await
        .map_err(DbError::from)?;

        let err = match existing {
            None => ApprovalError::InvalidToken,
            Some(row) => {
                let stored_consumed: Option<i64> =
                    row.try_get("consumed_at").map_err(DbError::from)?;
                let stored_sha: String = row.try_get("payload_sha256").map_err(DbError::from)?;
                let stored_action: String = row.try_get("action_kind").map_err(DbError::from)?;
                let stored_item_id: Option<String> =
                    row.try_get("item_id").map_err(DbError::from)?;
                let stored_expires: i64 = row.try_get("expires_at").map_err(DbError::from)?;

                if stored_consumed.is_some() {
                    ApprovalError::AlreadyConsumed
                } else if stored_expires <= now_unix_secs {
                    ApprovalError::ExpiredToken
                } else if expected_item_id.is_some()
                    && stored_item_id.as_deref() != expected_item_id
                {
                    ApprovalError::ItemMismatch
                } else if stored_action != expected_action.as_str() {
                    ApprovalError::ActionMismatch
                } else if !bool::from(stored_sha.as_bytes().ct_eq(payload_sha256.as_bytes())) {
                    ApprovalError::PayloadMismatch
                } else {
                    ApprovalError::InvalidToken
                }
            }
        };
        return Err(err);
    }

    let meta = sqlx::query(
        r#"
        SELECT id, item_id, dry_run_audit_id
        FROM approval_tokens
        WHERE token_hash = ?1
        "#,
    )
    .bind(&token_hash)
    .fetch_one(&mut **tx)
    .await
    .map_err(DbError::from)?;

    let token_id: String = meta.try_get("id").map_err(DbError::from)?;
    let item_id: Option<String> = meta.try_get("item_id").map_err(DbError::from)?;
    let dry_run_audit_id: Option<i64> = meta.try_get("dry_run_audit_id").map_err(DbError::from)?;

    let audit_payload = serde_json::to_string(&serde_json::json!({
        "token_id": token_id,
        "protocol": protocol,
        "action_kind": action_kind,
        "payload_sha256": payload_sha256,
        "consumed_at": now_unix_secs,
        "dry_run_audit_id": dry_run_audit_id,
        "extra": extra_audit,
    }))?;
    let audit_id = append_audit_log_tx(
        tx,
        &NewAuditLogEntry {
            created_at: now_unix_secs,
            actor: actor.to_owned(),
            event_type: AuditEventKind::OutboundSendApproved,
            item_id,
            payload_json: audit_payload,
        },
    )
    .await?;

    Ok(ConsumedApproval {
        token_id,
        audit_id,
        protocol,
        action_kind,
        payload_sha256,
        consumed_at: now_unix_secs,
    })
}

fn generate_random_hex_token() -> Result<String, ApprovalError> {
    let mut bytes = [0u8; TOKEN_RANDOM_BYTES];
    getrandom::fill(&mut bytes).map_err(|err| ApprovalError::Rng(err.to_string()))?;
    Ok(hex::encode(bytes))
}
