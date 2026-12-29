use coranto_core::{GithubInlineCommentDto, MailTrailer, MailingListPatchDto, OutboundPayloadDto};
use sha2::{Digest, Sha256};

const DOMAIN_TAG: &[u8] = b"coranto-outbound-v1\0";

/// Computes a deterministic, ambiguity-free SHA-256 hex digest over every field
/// of `payload`.
///
/// Uses explicit domain separation, variant tagging, `Option` presence bytes,
/// and big-endian 64-bit length prefixing for all strings and slices so that:
/// - Any single-byte mutation to any field changes the digest.
/// - Adjacent strings/slices cannot collide across field boundaries.
/// - `None` and `Some("")` always produce distinct digests.
pub fn canonical_payload_sha256(payload: &OutboundPayloadDto) -> String {
    let mut hasher = Sha256::new();
    hasher.update(DOMAIN_TAG);

    match payload {
        OutboundPayloadDto::MailingListReply {
            item_id,
            subject,
            in_reply_to,
            references,
            to,
            cc,
            body_72col,
            trailers,
            target_revision,
        } => {
            write_tag(&mut hasher, b"mailing_list_reply");
            write_field(&mut hasher, b"item_id", |h| write_str(h, item_id));
            write_field(&mut hasher, b"subject", |h| write_str(h, subject));
            write_field(&mut hasher, b"in_reply_to", |h| {
                write_opt_str(h, in_reply_to.as_deref())
            });
            write_field(&mut hasher, b"references", |h| {
                write_str_slice(h, references)
            });
            write_field(&mut hasher, b"to", |h| write_str_slice(h, to));
            write_field(&mut hasher, b"cc", |h| write_str_slice(h, cc));
            write_field(&mut hasher, b"body_72col", |h| write_str(h, body_72col));
            write_field(&mut hasher, b"trailers", |h| write_trailers(h, trailers));
            write_field(&mut hasher, b"target_revision", |h| {
                write_opt_str(h, target_revision.as_deref())
            });
        }
        OutboundPayloadDto::MailingListSeries {
            item_id,
            cover_letter,
            patches,
            to,
            cc,
            trailers,
            target_revision,
            total_patches,
            in_reply_to,
            references,
        } => {
            write_tag(&mut hasher, b"mailing_list_series");
            write_field(&mut hasher, b"item_id", |h| write_str(h, item_id));
            write_field(&mut hasher, b"cover_letter", |h| {
                write_opt_str(h, cover_letter.as_deref())
            });
            write_field(&mut hasher, b"patches", |h| write_patches(h, patches));
            write_field(&mut hasher, b"to", |h| write_str_slice(h, to));
            write_field(&mut hasher, b"cc", |h| write_str_slice(h, cc));
            write_field(&mut hasher, b"trailers", |h| write_trailers(h, trailers));
            write_field(&mut hasher, b"target_revision", |h| {
                write_opt_str(h, target_revision.as_deref())
            });
            write_field(&mut hasher, b"total_patches", |h| {
                write_opt_u32(h, *total_patches)
            });
            write_field(&mut hasher, b"in_reply_to", |h| {
                write_opt_str(h, in_reply_to.as_deref())
            });
            write_field(&mut hasher, b"references", |h| {
                write_str_slice(h, references)
            });
        }
        OutboundPayloadDto::GithubPrComment {
            item_id,
            repo_slug,
            pr_number,
            head_sha,
            body,
        } => {
            write_tag(&mut hasher, b"github_pr_comment");
            write_field(&mut hasher, b"item_id", |h| write_str(h, item_id));
            write_field(&mut hasher, b"repo_slug", |h| write_str(h, repo_slug));
            write_field(&mut hasher, b"pr_number", |h| {
                h.update(pr_number.to_be_bytes())
            });
            write_field(&mut hasher, b"head_sha", |h| write_str(h, head_sha));
            write_field(&mut hasher, b"body", |h| write_str(h, body));
        }
        OutboundPayloadDto::GithubReviewThread {
            item_id,
            repo_slug,
            pr_number,
            head_sha,
            thread_id,
            operation,
            body,
        } => {
            write_tag(&mut hasher, b"github_review_thread");
            write_field(&mut hasher, b"item_id", |h| write_str(h, item_id));
            write_field(&mut hasher, b"repo_slug", |h| write_str(h, repo_slug));
            write_field(&mut hasher, b"pr_number", |h| {
                h.update(pr_number.to_be_bytes())
            });
            write_field(&mut hasher, b"head_sha", |h| write_str(h, head_sha));
            write_field(&mut hasher, b"thread_id", |h| write_str(h, thread_id));
            write_field(&mut hasher, b"operation", |h| {
                write_str(
                    h,
                    match operation {
                        coranto_core::GithubThreadOperation::Reply => "reply",
                        coranto_core::GithubThreadOperation::Resolve => "resolve",
                        coranto_core::GithubThreadOperation::Reopen => "reopen",
                    },
                )
            });
            write_field(&mut hasher, b"body", |h| write_str(h, body));
        }
        OutboundPayloadDto::GithubPrReview {
            item_id,
            repo_slug,
            pr_number,
            head_sha,
            decision,
            summary,
            inline_comments,
        } => {
            write_tag(&mut hasher, b"github_pr_review");
            write_field(&mut hasher, b"item_id", |h| write_str(h, item_id));
            write_field(&mut hasher, b"repo_slug", |h| write_str(h, repo_slug));
            write_field(&mut hasher, b"pr_number", |h| {
                h.update(pr_number.to_be_bytes())
            });
            write_field(&mut hasher, b"head_sha", |h| write_str(h, head_sha));
            write_field(&mut hasher, b"decision", |h| {
                write_str(h, decision.as_str())
            });
            write_field(&mut hasher, b"summary", |h| write_str(h, summary));
            write_field(&mut hasher, b"inline_comments", |h| {
                write_inline_comments(h, inline_comments)
            });
        }
    }

    hex::encode(hasher.finalize())
}

fn write_len(hasher: &mut Sha256, len: usize) {
    let len_u64 = u64::try_from(len).unwrap_or(u64::MAX);
    hasher.update(len_u64.to_be_bytes());
}

fn write_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    write_len(hasher, bytes.len());
    hasher.update(bytes);
}

fn write_tag(hasher: &mut Sha256, tag: &[u8]) {
    write_bytes(hasher, tag);
}

fn write_str(hasher: &mut Sha256, value: &str) {
    write_bytes(hasher, value.as_bytes());
}

fn write_opt_str(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        None => hasher.update([0u8]),
        Some(s) => {
            hasher.update([1u8]);
            write_str(hasher, s);
        }
    }
}

fn write_opt_u32(hasher: &mut Sha256, value: Option<u32>) {
    match value {
        None => hasher.update([0u8]),
        Some(n) => {
            hasher.update([1u8]);
            hasher.update(n.to_be_bytes());
        }
    }
}

fn write_field(hasher: &mut Sha256, name: &[u8], f: impl FnOnce(&mut Sha256)) {
    write_bytes(hasher, name);
    f(hasher);
}

fn write_str_slice(hasher: &mut Sha256, values: &[String]) {
    write_len(hasher, values.len());
    for v in values {
        write_str(hasher, v);
    }
}

fn write_trailers(hasher: &mut Sha256, trailers: &[MailTrailer]) {
    write_len(hasher, trailers.len());
    for t in trailers {
        write_field(hasher, b"key", |h| write_str(h, &t.key));
        write_field(hasher, b"value", |h| write_str(h, &t.value));
    }
}

fn write_patches(hasher: &mut Sha256, patches: &[MailingListPatchDto]) {
    write_len(hasher, patches.len());
    for p in patches {
        write_field(hasher, b"index", |h| h.update(p.index.to_be_bytes()));
        write_field(hasher, b"subject", |h| write_str(h, &p.subject));
        write_field(hasher, b"body", |h| write_str(h, &p.body));
    }
}

fn write_inline_comments(hasher: &mut Sha256, comments: &[GithubInlineCommentDto]) {
    write_len(hasher, comments.len());
    for c in comments {
        write_field(hasher, b"file_path", |h| write_str(h, &c.file_path));
        write_field(hasher, b"diff_side", |h| write_str(h, c.diff_side.as_str()));
        write_field(hasher, b"start_line", |h| {
            h.update(c.start_line.to_be_bytes())
        });
        write_field(hasher, b"end_line", |h| write_opt_u32(h, c.end_line));
        write_field(hasher, b"body", |h| write_str(h, &c.body));
    }
}
