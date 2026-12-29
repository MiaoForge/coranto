use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use coranto_core::{ItemRole, ProtocolKind, TriageState};
use coranto_db::store::{
    allocate_conflict_free_item_id_tx, find_items_by_external_ids_tx,
    find_related_items_by_message_ids_tx, get_item_by_external_id_tx, get_item_tx,
    mark_subscription_synced_tx, merge_items_tx, merge_matched_items_tx,
    update_synced_item_by_id_tx, upsert_synced_item_tx, upsert_synced_mail_message_tx,
    SyncedItemUpdate,
};
use coranto_db::{sha256_hex, Database, ItemRecord, MailMessageRecord};

use crate::error::MailError;
use crate::parser::{canonical_anchor_series_external_id, ParsedMessage};

/// Parameters describing one read-only mailing list ingestion batch.
#[derive(Debug, Clone)]
pub struct IngestRequest {
    pub repo_id: String,
    pub subscription_id: Option<String>,
    pub synced_at: i64,
}

/// Summary counters returned after committing an ingestion batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestSummary {
    pub items_touched: usize,
    pub messages_inserted: usize,
    pub messages_skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum GroupTarget {
    ExistingItem(String),
    ExternalId(String),
}

struct DisjointSet {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl DisjointSet {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
            rank: vec![0; len],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        match self.rank[ra].cmp(&self.rank[rb]) {
            std::cmp::Ordering::Less => self.parent[ra] = rb,
            std::cmp::Ordering::Greater => self.parent[rb] = ra,
            std::cmp::Ordering::Equal => {
                self.parent[rb] = ra;
                self.rank[ra] = self.rank[ra].saturating_add(1);
            }
        }
    }
}

/// Transactional, idempotent mailing list ingestor persisting into `coranto-db`.
pub struct MailIngestor;

impl MailIngestor {
    /// Persists a batch of parsed messages in one atomic SQLite transaction.
    ///
    /// Identity separation invariant:
    /// 1. **Strong identity** (`message_id`, `in_reply_to`, `references`, and DB
    ///    bidirectional `mail_messages` lookup) builds disjoint components via
    ///    Union-Find and may bridge/merge multiple previously split items.
    /// 2. **Weak series key** (`external_id` / historical `series_external_id`) is
    ///    recorded and queried **only** for true series anchors (cover letters or
    ///    standalone single patches, never `1/N..N/N` sub-patches). An ambiguous
    ///    weak key matching more than one existing item never merges those items.
    pub async fn ingest_messages(
        db: &Database,
        req: &IngestRequest,
        messages: &[ParsedMessage],
    ) -> Result<IngestSummary, MailError> {
        Self::ingest_messages_with_authors(db, req, messages, &[]).await
    }

    /// Variant of [`Self::ingest_messages`] that marks newly created items as
    /// [`ItemRole::Authored`] when their author email matches `authored_addresses`
    /// (case-insensitive). Existing items always preserve their persisted role.
    pub async fn ingest_messages_with_authors(
        db: &Database,
        req: &IngestRequest,
        messages: &[ParsedMessage],
        authored_addresses: &[String],
    ) -> Result<IngestSummary, MailError> {
        let authored_set: HashSet<String> = authored_addresses
            .iter()
            .map(|a| a.trim().to_ascii_lowercase())
            .filter(|a| !a.is_empty())
            .collect();
        let mut by_id: BTreeMap<&str, &ParsedMessage> = BTreeMap::new();
        for msg in messages {
            by_id.entry(msg.message_id.as_str()).or_insert(msg);
        }

        let mut ordered_msgs: Vec<&ParsedMessage> = by_id.values().copied().collect();
        ordered_msgs.sort_by(|a, b| {
            a.sent_at
                .cmp(&b.sent_at)
                .then_with(|| a.message_id.cmp(&b.message_id))
        });

        let candidate_ids = collect_candidate_message_ids(&ordered_msgs);
        let candidate_anchor_ext_ids = collect_candidate_anchor_external_ids(&ordered_msgs);

        let mut tx = db.begin_immediate().await?;
        let related_items_by_msgid =
            find_related_items_by_message_ids_tx(&mut tx, &req.repo_id, &candidate_ids).await?;
        let existing_items_by_ext_id =
            find_items_by_external_ids_tx(&mut tx, &req.repo_id, &candidate_anchor_ext_ids).await?;

        let mut items_touched = 0usize;
        let mut messages_inserted = 0usize;
        let mut messages_skipped = 0usize;
        // Track every item deletion redirect across both component merges and
        // later external_id promotions so subsequent components never reference
        // an item row that was already merged away earlier in this batch.
        let mut merged_into: HashMap<String, String> = HashMap::new();

        // Build disjoint components using ONLY strong identity.
        let components = build_strong_components(&ordered_msgs, &related_items_by_msgid);

        let mut groups: BTreeMap<GroupTarget, Vec<&ParsedMessage>> = BTreeMap::new();
        for comp_msgs in components {
            if comp_msgs.is_empty() {
                continue;
            }
            let raw_strong_matched =
                collect_strong_matched_items(&comp_msgs, &related_items_by_msgid);
            let strong_matched: BTreeSet<String> = raw_strong_matched
                .into_iter()
                .map(|id| resolve_merged_id(&merged_into, &id))
                .collect();
            let target = if !strong_matched.is_empty() {
                let primary_id =
                    merge_matched_items_tx(&mut tx, &strong_matched, req.synced_at).await?;
                for id in &strong_matched {
                    if id != &primary_id {
                        merged_into.insert(id.clone(), primary_id.clone());
                    }
                }
                GroupTarget::ExistingItem(primary_id)
            } else {
                match resolve_new_component_target(&comp_msgs, &existing_items_by_ext_id) {
                    GroupTarget::ExistingItem(raw_id) => {
                        GroupTarget::ExistingItem(resolve_merged_id(&merged_into, &raw_id))
                    }
                    other => other,
                }
            };
            groups.entry(target).or_default().extend(comp_msgs);
        }

        for (target, mut group_msgs) in groups {
            group_msgs.sort_by(|a, b| {
                a.sent_at
                    .cmp(&b.sent_at)
                    .then_with(|| a.message_id.cmp(&b.message_id))
            });

            let Some(representative) = pick_representative_message(&group_msgs) else {
                continue;
            };
            // Only non-reply patch messages advance the item's `latest_revision`.
            // Replies mentioning a future version (e.g. `Re: [PATCH v3]`) must
            // never push an existing `v2` series to a patch-less `v3`.
            let non_reply_max_version = group_msgs
                .iter()
                .filter(|m| !m.series.is_reply && m.series.has_patch_tag)
                .map(|m| m.series.version)
                .max();
            let fallback_max_version = group_msgs
                .iter()
                .map(|m| m.series.version)
                .max()
                .unwrap_or(1);

            let persisted_item_id = match target {
                GroupTarget::ExistingItem(raw_existing_id) => {
                    let existing_id = resolve_merged_id(&merged_into, &raw_existing_id);
                    let mut existing = get_item_tx(&mut tx, &existing_id).await?;
                    let (
                        mut title,
                        mut author_name,
                        mut author_email,
                        mut latest_revision,
                        should_refresh,
                    ) = merge_item_metadata(
                        existing.as_ref(),
                        representative,
                        non_reply_max_version,
                        fallback_max_version,
                    );
                    // Promote `external_id` using the exact same monotonic version guard
                    // as title/author updates so replaying an older cover never downgrades
                    // `external_id` back to an old series key.
                    let promoted_external_id = if should_refresh
                        && representative.series.is_cover_letter
                        && !representative.series.is_reply
                    {
                        canonical_anchor_series_external_id(
                            &representative.series,
                            &representative.from_addr,
                        )
                        .filter(|ext| {
                            existing
                                .as_ref()
                                .is_some_and(|item| item.external_id != *ext)
                        })
                    } else {
                        None
                    };
                    if let Some(ref new_ext) = promoted_external_id {
                        if let Some(conflict) =
                            get_item_by_external_id_tx(&mut tx, &req.repo_id, new_ext).await?
                        {
                            if conflict.id != existing_id {
                                merge_items_tx(&mut tx, &existing_id, &conflict.id, req.synced_at)
                                    .await?;
                                merged_into.insert(conflict.id.clone(), existing_id.clone());
                                // Reload the merged item so its preserved revision/title (e.g. a
                                // higher vN from `conflict`) is not overwritten by pre-merge values.
                                existing = get_item_tx(&mut tx, &existing_id).await?;
                                let recomputed = merge_item_metadata(
                                    existing.as_ref(),
                                    representative,
                                    non_reply_max_version,
                                    fallback_max_version,
                                );
                                title = recomputed.0;
                                author_name = recomputed.1;
                                author_email = recomputed.2;
                                latest_revision = recomputed.3;
                            }
                        }
                    }
                    update_synced_item_by_id_tx(
                        &mut tx,
                        &SyncedItemUpdate {
                            item_id: &existing_id,
                            external_id: promoted_external_id.as_deref(),
                            title: &title,
                            author_name: &author_name,
                            author_email: author_email.as_deref(),
                            latest_revision: &latest_revision,
                            status: "open",
                            updated_at: req.synced_at,
                        },
                    )
                    .await?;
                    existing_id
                }
                GroupTarget::ExternalId(external_id) => {
                    let existing =
                        get_item_by_external_id_tx(&mut tx, &req.repo_id, &external_id).await?;
                    let (title, author_name, author_email, latest_revision, _) =
                        merge_item_metadata(
                            existing.as_ref(),
                            representative,
                            non_reply_max_version,
                            fallback_max_version,
                        );
                    let root_msgid = group_msgs
                        .first()
                        .map(|m| m.message_id.as_str())
                        .unwrap_or("unknown");
                    let new_item_id = allocate_conflict_free_item_id_tx(
                        &mut tx,
                        &req.repo_id,
                        &external_id,
                        root_msgid,
                    )
                    .await?;

                    let initial_role = if author_email
                        .as_deref()
                        .map(|e| e.trim().to_ascii_lowercase())
                        .is_some_and(|e| authored_set.contains(&e))
                    {
                        ItemRole::Authored
                    } else {
                        ItemRole::ToReview
                    };

                    let item = ItemRecord {
                        id: new_item_id,
                        repo_id: req.repo_id.clone(),
                        protocol: ProtocolKind::MailingList,
                        external_id,
                        role: initial_role,
                        title,
                        author_name,
                        author_email,
                        latest_revision,
                        status: "open".to_owned(),
                        triage_state: TriageState::Inbox,
                        snooze_until: None,
                        created_at: group_msgs
                            .first()
                            .map(|m| m.sent_at)
                            .unwrap_or(req.synced_at),
                        updated_at: req.synced_at,
                    };
                    upsert_synced_item_tx(&mut tx, &item).await?
                }
            };
            items_touched += 1;

            for msg in group_msgs {
                let msg_id_seed = format!("ml-msg:{persisted_item_id}:{}", msg.message_id);
                let row_id = format!("msg-{}", &sha256_hex(&msg_id_seed)[..16]);
                let record = MailMessageRecord {
                    id: row_id,
                    item_id: persisted_item_id.clone(),
                    message_id: msg.message_id.clone(),
                    in_reply_to: msg.in_reply_to.clone(),
                    references_json: serde_json::to_string(&msg.references)?,
                    series_version: Some(i64::from(msg.series.version)),
                    patch_index: msg.series.patch_index.map(i64::from),
                    patch_total: msg.series.patch_total.map(i64::from),
                    from_name: msg.from_name.clone(),
                    from_addr: msg.from_addr.clone(),
                    to_json: serde_json::to_string(&msg.to)?,
                    cc_json: serde_json::to_string(&msg.cc)?,
                    subject: msg.subject.clone(),
                    body_text: msg.body_text.clone(),
                    raw_headers_json: msg.raw_headers_json.clone(),
                    sent_at: msg.sent_at,
                    created_at: req.synced_at,
                };

                if upsert_synced_mail_message_tx(&mut tx, &record).await? {
                    messages_inserted += 1;
                } else {
                    messages_skipped += 1;
                }
            }
        }

        if let Some(sub_id) = req.subscription_id.as_deref() {
            let updated =
                mark_subscription_synced_tx(&mut tx, &req.repo_id, sub_id, req.synced_at).await?;
            if updated != 1 {
                return Err(MailError::InvalidInput(format!(
                    "subscription `{sub_id}` not found in repository `{}`",
                    req.repo_id
                )));
            }
        }

        tx.commit().await.map_err(coranto_db::DbError::from)?;

        Ok(IngestSummary {
            items_touched,
            messages_inserted,
            messages_skipped,
        })
    }
}

fn msg_all_ids(msg: &ParsedMessage) -> impl Iterator<Item = &str> {
    std::iter::once(msg.message_id.as_str())
        .chain(msg.in_reply_to.as_deref())
        .chain(msg.references.iter().map(String::as_str))
        .filter(|id| !id.is_empty())
}

fn build_strong_components<'a>(
    ordered_msgs: &[&'a ParsedMessage],
    related_items_by_msgid: &HashMap<String, BTreeSet<String>>,
) -> Vec<Vec<&'a ParsedMessage>> {
    let mut dsu = DisjointSet::new(ordered_msgs.len());

    // 1. Union messages sharing any reference ID (including missing shared parents).
    let mut first_by_ref: HashMap<&str, usize> = HashMap::new();
    for (idx, msg) in ordered_msgs.iter().enumerate() {
        for id in msg_all_ids(msg) {
            if let Some(&prev) = first_by_ref.get(id) {
                dsu.union(prev, idx);
            } else {
                first_by_ref.insert(id, idx);
            }
        }
    }

    // 2. Union messages matching the same persisted DB item_id via strong references.
    let mut first_by_item: HashMap<&str, usize> = HashMap::new();
    for (idx, msg) in ordered_msgs.iter().enumerate() {
        for id in msg_all_ids(msg) {
            if let Some(item_ids) = related_items_by_msgid.get(id) {
                for item_id in item_ids {
                    if let Some(&prev) = first_by_item.get(item_id.as_str()) {
                        dsu.union(prev, idx);
                    } else {
                        first_by_item.insert(item_id.as_str(), idx);
                    }
                }
            }
        }
    }

    let mut buckets: BTreeMap<usize, Vec<&'a ParsedMessage>> = BTreeMap::new();
    for (idx, msg) in ordered_msgs.iter().enumerate() {
        let root = dsu.find(idx);
        buckets.entry(root).or_default().push(*msg);
    }
    buckets.into_values().collect()
}

fn collect_candidate_message_ids(ordered_msgs: &[&ParsedMessage]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for msg in ordered_msgs {
        for id in msg_all_ids(msg) {
            if seen.insert(id.to_owned()) {
                ids.push(id.to_owned());
            }
        }
    }
    ids
}

fn collect_candidate_anchor_external_ids(ordered_msgs: &[&ParsedMessage]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for msg in ordered_msgs {
        if let Some(ext_id) = canonical_anchor_series_external_id(&msg.series, &msg.from_addr) {
            if seen.insert(ext_id.clone()) {
                ids.push(ext_id);
            }
        }
    }
    ids
}

fn collect_strong_matched_items(
    comp_msgs: &[&ParsedMessage],
    related_items_by_msgid: &HashMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut matched = BTreeSet::new();
    for msg in comp_msgs {
        for id in msg_all_ids(msg) {
            if let Some(items) = related_items_by_msgid.get(id) {
                matched.extend(items.iter().cloned());
            }
        }
    }
    matched
}

fn resolve_new_component_target(
    comp_msgs: &[&ParsedMessage],
    existing_items_by_ext_id: &HashMap<String, BTreeSet<String>>,
) -> GroupTarget {
    let root_msgid = comp_msgs
        .iter()
        .min_by(|a, b| {
            a.sent_at
                .cmp(&b.sent_at)
                .then_with(|| a.message_id.cmp(&b.message_id))
        })
        .map(|m| m.message_id.as_str())
        .unwrap_or("unknown");

    // Only a true series anchor (cover letter or standalone single patch) may
    // match an existing item via the weak series key, and ONLY when unambiguous.
    if let Some(anchor) = pick_series_anchor(comp_msgs) {
        if let Some(anchor_ext) =
            canonical_anchor_series_external_id(&anchor.series, &anchor.from_addr)
        {
            match existing_items_by_ext_id.get(&anchor_ext) {
                Some(items) if items.len() == 1 => {
                    if let Some(single_id) = items.iter().next() {
                        return GroupTarget::ExistingItem(single_id.clone());
                    }
                }
                Some(items) if items.len() > 1 => {
                    // Ambiguous weak key: never merge multiple persisted items.
                    return GroupTarget::ExternalId(format_external_id("thread", root_msgid));
                }
                _ => return GroupTarget::ExternalId(anchor_ext),
            }
        }
    }

    GroupTarget::ExternalId(format_external_id("thread", root_msgid))
}

fn pick_series_anchor<'a>(msgs: &[&'a ParsedMessage]) -> Option<&'a ParsedMessage> {
    if let Some(cover) = msgs
        .iter()
        .copied()
        .filter(|m| m.series.is_cover_letter && !m.series.is_reply && m.series.has_patch_tag)
        .max_by_key(|m| m.series.version)
    {
        return Some(cover);
    }
    if let Some(standalone) = msgs.iter().copied().find(|m| {
        m.series.has_patch_tag
            && !m.series.is_reply
            && m.series.patch_index.is_none()
            && m.series.patch_total.is_none()
    }) {
        return Some(standalone);
    }
    if let Some(patch) = msgs
        .iter()
        .copied()
        .find(|m| !m.series.is_reply && m.series.has_patch_tag)
    {
        return Some(patch);
    }
    msgs.first().copied()
}

fn pick_representative_message<'a>(msgs: &[&'a ParsedMessage]) -> Option<&'a ParsedMessage> {
    msgs.iter().copied().max_by_key(|m| {
        let message_class = if !m.series.is_reply && m.series.has_patch_tag {
            2u8
        } else if !m.series.is_reply {
            1u8
        } else {
            0u8
        };
        let role_rank = if m.series.is_cover_letter && !m.series.is_reply {
            3u8
        } else if !m.series.is_reply {
            2u8
        } else {
            1u8
        };
        (
            message_class,
            m.series.version,
            role_rank,
            std::cmp::Reverse(m.series.patch_index.unwrap_or(0)),
        )
    })
}

fn merge_item_metadata(
    existing: Option<&ItemRecord>,
    representative: &ParsedMessage,
    non_reply_max_version: Option<u32>,
    fallback_max_version: u32,
) -> (String, String, Option<String>, String, bool) {
    let existing_version = existing
        .and_then(|item| parse_revision_version(&item.latest_revision))
        .unwrap_or(0);
    let latest_version = match existing {
        Some(_) => match non_reply_max_version {
            Some(inc) => inc.max(existing_version),
            None => existing_version.max(1),
        },
        None => non_reply_max_version.unwrap_or(fallback_max_version),
    };
    let latest_revision = format!("v{latest_version}");

    if let Some(ex) = existing {
        let is_cover = representative.series.is_cover_letter && !representative.series.is_reply;
        let should_refresh = !representative.series.is_reply
            && non_reply_max_version
                .is_some_and(|inc| inc > existing_version || (inc == existing_version && is_cover));
        if should_refresh {
            (
                representative.subject.clone(),
                representative.from_name.clone(),
                non_empty_opt(&representative.from_addr),
                latest_revision,
                true,
            )
        } else {
            (
                ex.title.clone(),
                ex.author_name.clone(),
                ex.author_email.clone(),
                latest_revision,
                false,
            )
        }
    } else {
        (
            representative.subject.clone(),
            representative.from_name.clone(),
            non_empty_opt(&representative.from_addr),
            latest_revision,
            true,
        )
    }
}

fn resolve_merged_id(merged_into: &HashMap<String, String>, id: &str) -> String {
    let mut cur = id;
    while let Some(next) = merged_into.get(cur) {
        if next == cur {
            break;
        }
        cur = next.as_str();
    }
    cur.to_owned()
}

fn format_external_id(prefix: &str, raw_key: &str) -> String {
    if raw_key.len() <= 120 {
        format!("{prefix}:{raw_key}")
    } else {
        format!("{prefix}-sha:{}", &sha256_hex(raw_key)[..24])
    }
}

fn parse_revision_version(rev: &str) -> Option<u32> {
    let digits = rev.strip_prefix('v').or_else(|| rev.strip_prefix('V'))?;
    digits.parse::<u32>().ok()
}

fn non_empty_opt(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}
