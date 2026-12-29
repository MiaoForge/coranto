use std::collections::BTreeSet;

use coranto_core::ProtocolKind;
use coranto_db::{Database, DbError, ItemRecord, MailMessageRecord, PrDiffMetaRow, PrRecord};

use crate::error::HttpError;

/// Maximum accepted revision string length in bytes across daemon handlers.
pub const MAX_REVISION_LEN: usize = 128;

fn map_db_err(err: DbError) -> HttpError {
    HttpError::internal("db_error", err.to_string())
}

/// Validates revision syntax against empty strings, excessive length, and
/// control characters. When `trim_whitespace` is `false`, leading/trailing
/// whitespace is rejected outright; otherwise it is trimmed and returned.
pub fn validate_revision_syntax(raw: &str, trim_whitespace: bool) -> Result<String, HttpError> {
    if raw.bytes().any(|b| b == 0) || raw.chars().any(char::is_control) {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "revision must not contain NUL or control characters",
        ));
    }
    if !trim_whitespace && raw.trim() != raw {
        return Err(HttpError::bad_request(
            "invalid_revision",
            "revision must be a non-empty string up to 128 bytes without leading/trailing whitespace or control characters",
        ));
    }
    let normalized = if trim_whitespace { raw.trim() } else { raw };
    if normalized.is_empty() || normalized.len() > MAX_REVISION_LEN {
        return Err(HttpError::bad_request(
            "invalid_revision",
            format!("revision must be non-empty and at most {MAX_REVISION_LEN} bytes"),
        ));
    }
    Ok(normalized.to_owned())
}

/// Extracts sorted unique `series_version` numbers from mailing-list messages.
pub fn extract_mail_series_versions(messages: &[MailMessageRecord]) -> BTreeSet<i64> {
    let mut versions = BTreeSet::new();
    for msg in messages {
        if let Some(v) = msg.series_version {
            versions.insert(v);
        }
    }
    versions
}

/// Resolves a mailing-list revision string against the item's available
/// `series_version`s, returning `(canonical_revision, target_series_version)`.
///
/// When `allow_unversioned_aliases` is `true`, unversioned series accept
/// `"v1"` and `"unversioned"` in addition to `latest_revision`.
pub fn resolve_mail_version(
    item_id: &str,
    messages: &[MailMessageRecord],
    latest_revision: &str,
    requested_revision: Option<&str>,
    allow_unversioned_aliases: bool,
) -> Result<(String, Option<i64>), HttpError> {
    let versions = extract_mail_series_versions(messages);
    if versions.is_empty() {
        let latest_trimmed = latest_revision.trim();
        let fallback_label = if !latest_trimmed.is_empty() {
            latest_trimmed
        } else if allow_unversioned_aliases {
            "v1"
        } else {
            return Err(HttpError::not_found(
                "revision_not_found",
                format!("no revision found for item `{item_id}`"),
            ));
        };
        let label = match requested_revision {
            Some("") => {
                return Err(HttpError::bad_request(
                    "invalid_revision",
                    "revision must not be empty",
                ));
            }
            Some(rev)
                if rev == fallback_label
                    || (allow_unversioned_aliases && (rev == "v1" || rev == "unversioned")) =>
            {
                fallback_label.to_owned()
            }
            Some(rev) => {
                return Err(HttpError::not_found(
                    "revision_not_found",
                    format!("revision `{rev}` not found for item `{item_id}`"),
                ));
            }
            None => fallback_label.to_owned(),
        };
        return Ok((label, None));
    }

    let available: Vec<String> = versions.iter().map(|v| format!("v{v}")).collect();
    let revision = match requested_revision {
        Some("") => {
            return Err(HttpError::bad_request(
                "invalid_revision",
                "revision must not be empty",
            ));
        }
        Some(rev) => {
            if !available.iter().any(|candidate| candidate == rev) {
                return Err(HttpError::not_found(
                    "revision_not_found",
                    format!("revision `{rev}` not found for item `{item_id}`"),
                ));
            }
            rev.to_owned()
        }
        None => {
            let latest_trimmed = latest_revision.trim();
            if available
                .iter()
                .any(|candidate| candidate == latest_trimmed)
            {
                latest_trimmed.to_owned()
            } else if let Some(last) = available.last() {
                last.clone()
            } else if !latest_trimmed.is_empty() {
                latest_trimmed.to_owned()
            } else {
                return Err(HttpError::not_found(
                    "revision_not_found",
                    format!("no revision found for item `{item_id}`"),
                ));
            }
        }
    };

    let target_ver: i64 = revision
        .strip_prefix('v')
        .and_then(|d| d.parse::<i64>().ok())
        .ok_or_else(|| {
            HttpError::not_found(
                "revision_not_found",
                format!("revision `{revision}` not found for item `{item_id}`"),
            )
        })?;
    Ok((revision, Some(target_ver)))
}

/// Collects known commit SHAs for a GitHub PR from diff metadata, optional
/// commit history, and the PR record itself.
pub async fn collect_pr_known_revisions(
    db: &Database,
    item_id: &str,
    include_commits: bool,
) -> Result<(BTreeSet<String>, Option<PrRecord>, Vec<PrDiffMetaRow>), HttpError> {
    let diff_metas = db.list_pr_diff_metas(item_id).await.map_err(map_db_err)?;
    let pr_record = db.get_pr_record(item_id).await.map_err(map_db_err)?;
    let mut known_shas = BTreeSet::new();

    for meta in &diff_metas {
        let sha = meta.head_sha.trim();
        if !sha.is_empty() {
            known_shas.insert(sha.to_owned());
        }
    }
    if include_commits {
        let commits = db.list_pr_commits(item_id).await.map_err(map_db_err)?;
        for commit in &commits {
            let sha = commit.commit_sha.trim();
            if !sha.is_empty() {
                known_shas.insert(sha.to_owned());
            }
        }
    }
    if let Some(ref pr) = pr_record {
        let sha = pr.head_sha.trim();
        if !sha.is_empty() {
            known_shas.insert(sha.to_owned());
        }
    }

    Ok((known_shas, pr_record, diff_metas))
}

/// Selects and validates a GitHub PR revision against `known_shas`.
pub fn select_pr_revision(
    item: &ItemRecord,
    known_shas: &BTreeSet<String>,
    pr_record: Option<&PrRecord>,
    diff_metas: &[PrDiffMetaRow],
    requested_revision: Option<&str>,
    require_valid_latest: bool,
) -> Result<String, HttpError> {
    match requested_revision {
        Some(rev) => {
            let allowed = if known_shas.is_empty() {
                rev == item.latest_revision.trim()
            } else {
                known_shas.contains(rev)
            };
            if !allowed {
                return Err(HttpError::not_found(
                    "revision_not_found",
                    format!("revision `{rev}` not found for item `{}`", item.id),
                ));
            }
            Ok(rev.to_owned())
        }
        None => {
            if require_valid_latest {
                let latest = validate_revision_syntax(&item.latest_revision, true)?;
                if known_shas.is_empty() || known_shas.contains(&latest) {
                    return Ok(latest);
                }
                if let Some(pr) = pr_record.filter(|p| !p.head_sha.trim().is_empty()) {
                    return Ok(pr.head_sha.trim().to_owned());
                }
                if let Some(last) = diff_metas.last() {
                    return Ok(last.head_sha.trim().to_owned());
                }
                return Ok(latest);
            }

            let latest = item.latest_revision.trim();
            if !latest.is_empty() && known_shas.contains(latest) {
                Ok(latest.to_owned())
            } else if let Some(last) = known_shas.iter().next_back() {
                Ok(last.clone())
            } else if !latest.is_empty() {
                Ok(latest.to_owned())
            } else {
                Err(HttpError::not_found(
                    "revision_not_found",
                    format!("no revision found for item `{}`", item.id),
                ))
            }
        }
    }
}

/// Validates and resolves the active revision for either protocol.
pub async fn resolve_item_revision(
    db: &Database,
    item: &ItemRecord,
    requested_revision: Option<&str>,
    trim_whitespace: bool,
    include_pr_commits: bool,
) -> Result<String, HttpError> {
    let validated_req = requested_revision
        .map(|raw| validate_revision_syntax(raw, trim_whitespace))
        .transpose()?;

    match item.protocol {
        ProtocolKind::MailingList => {
            let messages = db.list_mail_messages(&item.id).await.map_err(map_db_err)?;
            let (rev, _) = resolve_mail_version(
                &item.id,
                &messages,
                &item.latest_revision,
                validated_req.as_deref(),
                false,
            )?;
            Ok(rev)
        }
        ProtocolKind::GithubPr => {
            let (known_shas, pr_record, diff_metas) =
                collect_pr_known_revisions(db, &item.id, include_pr_commits).await?;
            select_pr_revision(
                item,
                &known_shas,
                pr_record.as_ref(),
                &diff_metas,
                validated_req.as_deref(),
                false,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coranto_core::ProtocolKind;

    fn sample_mail_msg(id: &str, version: Option<i64>) -> MailMessageRecord {
        MailMessageRecord {
            id: id.to_owned(),
            item_id: "item-1".to_owned(),
            message_id: format!("{id}@example.org"),
            in_reply_to: None,
            references_json: "[]".to_owned(),
            series_version: version,
            patch_index: Some(1),
            patch_total: Some(1),
            from_name: "Alice".to_owned(),
            from_addr: "alice@example.org".to_owned(),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            subject: "[PATCH] test".to_owned(),
            body_text: "body".to_owned(),
            raw_headers_json: "{}".to_owned(),
            sent_at: 1,
            created_at: 1,
        }
    }

    #[test]
    fn validates_revision_syntax_strict_and_trimmed_modes() {
        assert_eq!(
            validate_revision_syntax("v2", false).expect("valid strict"),
            "v2"
        );
        assert!(validate_revision_syntax(" v2 ", false).is_err());
        assert_eq!(
            validate_revision_syntax(" v2 ", true).expect("valid trimmed"),
            "v2"
        );

        let too_long = "r".repeat(MAX_REVISION_LEN + 1);
        for bad in ["", "   ", "v1\n", "v1\0", too_long.as_str()] {
            assert!(validate_revision_syntax(bad, false).is_err());
            assert!(validate_revision_syntax(bad, true).is_err());
        }
    }

    #[test]
    fn resolves_versioned_and_unversioned_mail_revisions() {
        let versioned = vec![
            sample_mail_msg("m1", Some(1)),
            sample_mail_msg("m2", Some(3)),
        ];
        assert_eq!(
            resolve_mail_version("item-1", &versioned, "v3", None, false).expect("latest"),
            ("v3".to_owned(), Some(3))
        );
        assert_eq!(
            resolve_mail_version("item-1", &versioned, "v9", None, false).expect("fallback last"),
            ("v3".to_owned(), Some(3))
        );
        assert_eq!(
            resolve_mail_version("item-1", &versioned, "v3", Some("v1"), false).expect("explicit"),
            ("v1".to_owned(), Some(1))
        );
        assert!(resolve_mail_version("item-1", &versioned, "v3", Some("v2"), false).is_err());

        let unversioned = vec![sample_mail_msg("m0", None)];
        assert_eq!(
            resolve_mail_version("item-1", &unversioned, "", None, true).expect("fallback v1"),
            ("v1".to_owned(), None)
        );
        assert_eq!(
            resolve_mail_version("item-1", &unversioned, "v1", Some("unversioned"), true)
                .expect("unversioned alias"),
            ("v1".to_owned(), None)
        );
        assert!(
            resolve_mail_version("item-1", &unversioned, "custom", Some("unversioned"), false)
                .is_err()
        );
        let _ = ProtocolKind::MailingList;
    }
}
