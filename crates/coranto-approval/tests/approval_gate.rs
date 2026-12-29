use std::sync::{Arc, Mutex};

use coranto_approval::{
    canonical_payload_sha256, pre_send_dry_run, validate_outbound_payload, ApprovalError,
    ApprovalTokenStore, ConsumedApproval, IssueTokenInput, VerifiedBuildEvidence,
};
use coranto_core::{
    AuditEventKind, GithubDiffSide, GithubInlineCommentDto, GithubReviewDecision, ItemRole,
    MailTrailer, MailingListPatchDto, OutboundPayloadDto, PreSendValidationOptionsDto,
    ProtocolKind, TriageState,
};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{sha256_hex, Database, ItemRecord, RepositoryRecord};
use sqlx::Row;
use tokio::sync::Barrier;

async fn setup_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("approval-test.db");
    let db = Database::open(&db_path).await.expect("open db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux RISC-V".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: flush local TLB".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v2".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml item");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(1),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh-1".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:42".to_owned(),
            role: ItemRole::ToReview,
            title: "Add approval gate".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("gh item");
    tx.commit().await.expect("commit");
    (dir, db)
}

fn sample_ml_reply() -> OutboundPayloadDto {
    OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH v2] riscv: flush local TLB".to_owned(),
        in_reply_to: Some("<cover.v2@example.org>".to_owned()),
        references: vec!["<root@example.org>".to_owned()],
        to: vec!["alice@example.org".to_owned()],
        cc: vec!["linux-riscv@lists.infradead.org".to_owned()],
        body_72col: "> +    local_flush_tlb_all();\n\nLooks good to me after wrapping.\n"
            .to_owned(),
        trailers: vec![MailTrailer {
            key: "Reviewed-by".to_owned(),
            value: "Reviewer <rev@example.org>".to_owned(),
        }],
        target_revision: Some("v2".to_owned()),
    }
}

fn sample_ml_series() -> OutboundPayloadDto {
    OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: Some("Cover letter explaining the patch series.\n".to_owned()),
        patches: vec![MailingListPatchDto {
            index: 1,
            subject: "[PATCH v3 1/1] riscv: fix fence".to_owned(),
            body: "Fix fence ordering.\n\ndiff --git a/a.c b/a.c\n".to_owned(),
        }],
        to: vec!["maintainer@example.org".to_owned()],
        cc: vec!["list@example.org".to_owned()],
        trailers: vec![MailTrailer {
            key: "Acked-by".to_owned(),
            value: "Maintainer <m@example.org>".to_owned(),
        }],
        target_revision: Some("v3".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: vec![],
    }
}

fn sample_gh_review() -> OutboundPayloadDto {
    OutboundPayloadDto::GithubPrReview {
        item_id: "item-gh-1".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 42,
        head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
        decision: GithubReviewDecision::Comment,
        summary: "Overall solid change.".to_owned(),
        inline_comments: vec![GithubInlineCommentDto {
            file_path: "src/lib.rs".to_owned(),
            diff_side: GithubDiffSide::Right,
            start_line: 10,
            end_line: Some(12),
            body: "Consider checking for overflow here.".to_owned(),
        }],
    }
}

#[test]
fn canonical_sha256_changes_on_every_single_field_mutation() {
    let base_ml = sample_ml_reply();
    let base_ml_hash = canonical_payload_sha256(&base_ml);
    assert_eq!(base_ml_hash.len(), 64);

    // Every single field mutation on MailingListReply must alter the digest.
    let ml_variants: Vec<(&str, OutboundPayloadDto)> = vec![
        ("item_id", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { item_id, .. } = &mut p {
                *item_id = "item-ml-2".to_owned();
            }
            p
        }),
        ("subject", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { subject, .. } = &mut p {
                subject.push('!');
            }
            p
        }),
        ("in_reply_to", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { in_reply_to, .. } = &mut p {
                *in_reply_to = Some("<other.v2@example.org>".to_owned());
            }
            p
        }),
        ("in_reply_to_none", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { in_reply_to, .. } = &mut p {
                *in_reply_to = None;
            }
            p
        }),
        ("references", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { references, .. } = &mut p {
                references.push("<extra@example.org>".to_owned());
            }
            p
        }),
        ("to", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { to, .. } = &mut p {
                *to = vec!["mallory@example.org".to_owned()];
            }
            p
        }),
        ("cc", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { cc, .. } = &mut p {
                cc.push("cc2@example.org".to_owned());
            }
            p
        }),
        ("body_72col", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut p {
                body_72col.push(' ');
            }
            p
        }),
        ("trailers", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut p {
                trailers[0].value.push('!');
            }
            p
        }),
        ("target_revision", {
            let mut p = base_ml.clone();
            if let OutboundPayloadDto::MailingListReply {
                target_revision, ..
            } = &mut p
            {
                *target_revision = Some("v3".to_owned());
            }
            p
        }),
    ];

    for (field, mutated) in ml_variants {
        assert_ne!(
            canonical_payload_sha256(&mutated),
            base_ml_hash,
            "mutating MailingListReply.{field} must change SHA-256"
        );
    }

    // Length-prefix boundary collision check: ["ab", "c"] vs ["a", "bc"].
    let mut split_a = base_ml.clone();
    let mut split_b = base_ml.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut split_a {
        *to = vec!["ab@x.org".to_owned(), "c@x.org".to_owned()];
    }
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut split_b {
        *to = vec!["a@x.org".to_owned(), "bc@x.org".to_owned()];
    }
    assert_ne!(
        canonical_payload_sha256(&split_a),
        canonical_payload_sha256(&split_b)
    );

    // Every single field mutation on MailingListSeries must alter the digest.
    let base_series = sample_ml_series();
    let base_series_hash = canonical_payload_sha256(&base_series);
    let mut s_cover_empty = base_series.clone();
    if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut s_cover_empty {
        *cover_letter = None;
    }
    assert_ne!(canonical_payload_sha256(&s_cover_empty), base_series_hash);
    let mut s_patch_body = base_series.clone();
    if let OutboundPayloadDto::MailingListSeries { patches, .. } = &mut s_patch_body {
        patches[0].body.push('x');
    }
    assert_ne!(canonical_payload_sha256(&s_patch_body), base_series_hash);
    let mut s_rev = base_series.clone();
    if let OutboundPayloadDto::MailingListSeries {
        target_revision, ..
    } = &mut s_rev
    {
        *target_revision = Some("v4".to_owned());
    }
    assert_ne!(canonical_payload_sha256(&s_rev), base_series_hash);

    // Every single field mutation on GithubPrReview must alter the digest.
    let base_gh = sample_gh_review();
    let base_gh_hash = canonical_payload_sha256(&base_gh);
    let gh_variants: Vec<(&str, OutboundPayloadDto)> = vec![
        ("repo_slug", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview { repo_slug, .. } = &mut p {
                *repo_slug = "org/other".to_owned();
            }
            p
        }),
        ("pr_number", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview { pr_number, .. } = &mut p {
                *pr_number = 43;
            }
            p
        }),
        ("head_sha", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview { head_sha, .. } = &mut p {
                *head_sha = "fedcba9876543210fedcba9876543210fedcba98".to_owned();
            }
            p
        }),
        ("decision", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview { decision, .. } = &mut p {
                *decision = GithubReviewDecision::Approve;
            }
            p
        }),
        ("summary", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview { summary, .. } = &mut p {
                summary.push('.');
            }
            p
        }),
        ("file_path", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview {
                inline_comments, ..
            } = &mut p
            {
                inline_comments[0].file_path = "src/main.rs".to_owned();
            }
            p
        }),
        ("diff_side", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview {
                inline_comments, ..
            } = &mut p
            {
                inline_comments[0].diff_side = GithubDiffSide::Left;
            }
            p
        }),
        ("start_line", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview {
                inline_comments, ..
            } = &mut p
            {
                inline_comments[0].start_line = 11;
            }
            p
        }),
        ("end_line", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview {
                inline_comments, ..
            } = &mut p
            {
                inline_comments[0].end_line = Some(13);
            }
            p
        }),
        ("comment_body", {
            let mut p = base_gh.clone();
            if let OutboundPayloadDto::GithubPrReview {
                inline_comments, ..
            } = &mut p
            {
                inline_comments[0].body.push('!');
            }
            p
        }),
    ];

    for (field, mutated) in gh_variants {
        assert_ne!(
            canonical_payload_sha256(&mutated),
            base_gh_hash,
            "mutating GithubPrReview.{field} must change SHA-256"
        );
    }

    // None vs Some("") distinction check on Option<String>.
    let mut none_rev = base_ml.clone();
    let mut empty_rev = base_ml;
    if let OutboundPayloadDto::MailingListReply {
        target_revision, ..
    } = &mut none_rev
    {
        *target_revision = None;
    }
    if let OutboundPayloadDto::MailingListReply {
        target_revision, ..
    } = &mut empty_rev
    {
        *target_revision = Some(String::new());
    }
    assert_ne!(
        canonical_payload_sha256(&none_rev),
        canonical_payload_sha256(&empty_rev)
    );
}

#[test]
fn validation_enforces_header_injection_72col_trailers_and_pr_anchors() {
    let opts = PreSendValidationOptionsDto::default();

    // Valid baseline mailing list reply passes with zero errors and warnings.
    let valid_ml = validate_outbound_payload(&sample_ml_reply(), opts, None);
    assert!(valid_ml.ok);
    assert!(valid_ml.errors.is_empty());
    assert!(valid_ml.warnings.is_empty());

    // Long unquoted line triggers a 72-column warning; long quoted line does not.
    let mut long_ml = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut long_ml {
        *body_72col = format!(
            "> {}\n{}\nhttps://example.org/{}\n",
            "q".repeat(95),
            "a".repeat(80),
            "u".repeat(90)
        );
    }
    let long_report = validate_outbound_payload(&long_ml, opts, None);
    assert!(long_report.ok);
    assert_eq!(long_report.warnings.len(), 1);
    assert_eq!(long_report.warnings[0].code, "line_exceeds_72_cols");

    // CRLF header injection is rejected across subject, to, cc, and in_reply_to.
    let mut crlf_ml = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply {
        subject,
        to,
        cc,
        in_reply_to,
        ..
    } = &mut crlf_ml
    {
        *subject = "Re: ok\r\nBcc: evil@example.org".to_owned();
        *to = vec!["alice@example.org\nX-Bad: 1".to_owned()];
        *cc = vec!["bad\r@example.org".to_owned()];
        *in_reply_to = Some("<id>\r\nInjected: yes".to_owned());
    }
    let crlf_report = validate_outbound_payload(&crlf_ml, opts, None);
    assert!(!crlf_report.ok);
    assert!(
        crlf_report
            .errors
            .iter()
            .filter(|e| e.code == "header_injection")
            .count()
            >= 4
    );

    // Forbidden trailers blocked unless explicitly human-approved.
    let mut trailer_ml = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut trailer_ml {
        trailers.push(MailTrailer {
            key: "Signed-off-by".to_owned(),
            value: "Agent <agent@example.org>".to_owned(),
        });
        trailers.push(MailTrailer {
            key: "Tested-by".to_owned(),
            value: "Unverified <u@example.org>".to_owned(),
        });
    }
    let blocked = validate_outbound_payload(&trailer_ml, opts, None);
    assert!(!blocked.ok);
    assert!(blocked
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_signed_off_by"));
    assert!(blocked
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_tested_by"));

    let human_opts = PreSendValidationOptionsDto {
        allow_human_signed_off_by: true,
        allow_human_tested_by: true,
    };

    // Human flag alone MUST NOT authorize Tested-by without daemon-verified build evidence.
    let no_evidence = validate_outbound_payload(&trailer_ml, human_opts, None);
    assert!(!no_evidence.ok);
    assert!(no_evidence
        .errors
        .iter()
        .any(|e| e.code == "unverified_tested_by"));

    // Mismatched item_id or revision MUST NOT authorize Tested-by.
    let wrong_item = VerifiedBuildEvidence {
        item_id: "item-ml-other".to_owned(),
        revision: "v2".to_owned(),
        record_id: "build-1".to_owned(),
    };
    let wrong_rev = VerifiedBuildEvidence {
        item_id: "item-ml-1".to_owned(),
        revision: "v1".to_owned(),
        record_id: "build-2".to_owned(),
    };
    assert!(!validate_outbound_payload(&trailer_ml, human_opts, Some(&wrong_item)).ok);
    assert!(!validate_outbound_payload(&trailer_ml, human_opts, Some(&wrong_rev)).ok);

    // Valid matching evidence without human consent is still rejected.
    let matching_evidence = VerifiedBuildEvidence {
        item_id: "item-ml-1".to_owned(),
        revision: "v2".to_owned(),
        record_id: "build-ok-1".to_owned(),
    };
    let no_human_consent = validate_outbound_payload(
        &trailer_ml,
        PreSendValidationOptionsDto {
            allow_human_signed_off_by: true,
            allow_human_tested_by: false,
        },
        Some(&matching_evidence),
    );
    assert!(!no_human_consent.ok);
    assert!(no_human_consent
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_tested_by"));

    // Payload omitting target_revision cannot reuse revision-scoped evidence.
    let mut no_target_rev = trailer_ml.clone();
    if let OutboundPayloadDto::MailingListReply {
        target_revision, ..
    } = &mut no_target_rev
    {
        *target_revision = None;
    }
    assert!(!validate_outbound_payload(&no_target_rev, human_opts, Some(&matching_evidence)).ok);

    // BOTH human consent AND matching daemon-verified build evidence succeed.
    let allowed = validate_outbound_payload(&trailer_ml, human_opts, Some(&matching_evidence));
    assert!(allowed.ok);

    // GitHub PR validation rejects bad head_sha, traversal path, and inverted line range.
    let mut bad_gh = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview {
        head_sha,
        inline_comments,
        ..
    } = &mut bad_gh
    {
        *head_sha = "not-a-sha".to_owned();
        inline_comments[0].file_path = "../etc/passwd".to_owned();
        inline_comments[0].start_line = 20;
        inline_comments[0].end_line = Some(10);
    }
    let bad_gh_report = validate_outbound_payload(&bad_gh, opts, None);
    assert!(!bad_gh_report.ok);
    assert!(bad_gh_report
        .errors
        .iter()
        .any(|e| e.code == "invalid_head_sha"));
    assert!(bad_gh_report
        .errors
        .iter()
        .any(|e| e.code == "invalid_file_path"));
    assert!(bad_gh_report
        .errors
        .iter()
        .any(|e| e.code == "invalid_line_range"));
}

#[tokio::test]
async fn sixteen_concurrent_tasks_racing_same_token_allow_exactly_one() {
    let (_dir, db) = setup_db().await;
    let store = ApprovalTokenStore::new(db.clone());
    let payload = Arc::new(sample_ml_reply());

    let dry_run = pre_send_dry_run(
        &db,
        &payload,
        PreSendValidationOptionsDto::default(),
        None,
        Some("item-ml-1"),
        "human",
        1_000,
    )
    .await
    .expect("dry run");
    assert!(dry_run.report.ok);

    let issued = store
        .issue_token(IssueTokenInput {
            payload: &payload,
            item_id_fk: Some("item-ml-1"),
            session_id_hash: "hashed-session-1",
            dry_run_audit_id: Some(dry_run.dry_run_audit_id),
            now_unix_secs: 1_000,
            ttl_secs: 300,
        })
        .await
        .expect("issue token");

    // Raw token must never be persisted at rest in approval_tokens or audit_log.
    let stored_hash: String = sqlx::query("SELECT token_hash FROM approval_tokens WHERE id = ?1")
        .bind(&issued.token_id)
        .fetch_one(db.pool())
        .await
        .expect("select token")
        .try_get("token_hash")
        .expect("token_hash");
    assert_eq!(stored_hash, sha256_hex(&issued.raw_token));
    assert_ne!(stored_hash, issued.raw_token);

    let logs_before = db.list_audit_logs().await.expect("logs");
    for log in &logs_before {
        assert!(
            !log.payload_json.contains(&issued.raw_token),
            "plaintext approval token must never appear in audit_log"
        );
    }

    let n = 16usize;
    let barrier = Arc::new(Barrier::new(n));
    let mut handles = Vec::with_capacity(n);
    for idx in 0..n {
        let store = store.clone();
        let token = issued.raw_token.clone();
        let payload = Arc::clone(&payload);
        let barrier = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            store
                .consume_token_and_audit(
                    &token,
                    &payload,
                    1_010,
                    &format!("worker-{idx}"),
                    serde_json::json!({ "worker": idx }),
                )
                .await
        }));
    }

    let mut successes = 0usize;
    let mut already_consumed = 0usize;
    for handle in handles {
        match handle.await.expect("join worker") {
            Ok(_) => successes += 1,
            Err(ApprovalError::AlreadyConsumed) => already_consumed += 1,
            Err(other) => panic!("unexpected error in race: {other}"),
        }
    }

    assert_eq!(successes, 1, "exactly one concurrent task must succeed");
    assert_eq!(
        already_consumed,
        n - 1,
        "all 15 losing tasks must receive AlreadyConsumed"
    );

    let logs_after = db.list_audit_logs().await.expect("logs after");
    let approved_count = logs_after
        .iter()
        .filter(|l| l.event_type == AuditEventKind::OutboundSendApproved.as_str())
        .count();
    assert_eq!(approved_count, 1);

    db.close().await;
}

#[derive(Debug, Clone)]
struct TestSendReceipt {
    receipt_id: String,
    token_id: String,
    payload_sha256: String,
}

#[derive(Debug, Clone, Default)]
struct TestFakeOutboundSender {
    records: Arc<Mutex<Vec<(String, OutboundPayloadDto, ConsumedApproval)>>>,
}

impl TestFakeOutboundSender {
    fn new() -> Self {
        Self::default()
    }

    fn records(&self) -> Vec<(String, OutboundPayloadDto, ConsumedApproval)> {
        self.records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

#[allow(clippy::too_many_arguments)]
async fn test_execute_with_approval(
    store: &ApprovalTokenStore,
    raw_token: &str,
    payload: &OutboundPayloadDto,
    options: PreSendValidationOptionsDto,
    verified_build_evidence: Option<&VerifiedBuildEvidence>,
    now_unix_secs: i64,
    actor: &str,
    sender: &TestFakeOutboundSender,
) -> Result<TestSendReceipt, ApprovalError> {
    let report = validate_outbound_payload(payload, options, verified_build_evidence);
    if !report.ok {
        return Err(ApprovalError::ValidationFailed(report));
    }

    let consumed = store
        .consume_token_and_audit(
            raw_token,
            payload,
            now_unix_secs,
            actor,
            serde_json::json!({ "sender": "test_outbound_gate" }),
        )
        .await?;

    let mut guard = sender.records.lock().unwrap_or_else(|p| p.into_inner());
    let receipt_id = format!("fake-msg-{}", guard.len() + 1);
    guard.push((receipt_id.clone(), payload.clone(), consumed.clone()));

    Ok(TestSendReceipt {
        receipt_id,
        token_id: consumed.token_id,
        payload_sha256: consumed.payload_sha256,
    })
}

#[tokio::test]
async fn expiry_mismatch_replay_and_fake_sender_pipeline() {
    let (_dir, db) = setup_db().await;
    let store = ApprovalTokenStore::new(db.clone());
    let sender = TestFakeOutboundSender::new();
    let payload = sample_gh_review();

    // Missing / invalid token errors.
    assert!(matches!(
        store
            .consume_token_and_audit("   ", &payload, 1_000, "human", serde_json::json!({}))
            .await,
        Err(ApprovalError::MissingToken)
    ));
    assert!(matches!(
        store
            .consume_token_and_audit(
                "nonexistent",
                &payload,
                1_000,
                "human",
                serde_json::json!({})
            )
            .await,
        Err(ApprovalError::InvalidToken)
    ));

    // Controlled-clock expiry check (zero sleeps).
    let expiring = store
        .issue_token(IssueTokenInput {
            payload: &payload,
            item_id_fk: Some("item-gh-1"),
            session_id_hash: "sess-hash",
            dry_run_audit_id: None,
            now_unix_secs: 1_000,
            ttl_secs: 60,
        })
        .await
        .expect("issue expiring");
    assert!(matches!(
        store
            .consume_token_and_audit(
                &expiring.raw_token,
                &payload,
                1_060,
                "human",
                serde_json::json!({})
            )
            .await,
        Err(ApprovalError::ExpiredToken)
    ));

    // Full pipeline: dry-run -> issue -> payload mismatch (must NOT consume) -> valid send -> replay rejected.
    let dry_run = pre_send_dry_run(
        &db,
        &payload,
        PreSendValidationOptionsDto::default(),
        None,
        Some("item-gh-1"),
        "human",
        2_000,
    )
    .await
    .expect("dry run");
    let issued = store
        .issue_token(IssueTokenInput {
            payload: &payload,
            item_id_fk: Some("item-gh-1"),
            session_id_hash: "sess-hash",
            dry_run_audit_id: Some(dry_run.dry_run_audit_id),
            now_unix_secs: 2_000,
            ttl_secs: 300,
        })
        .await
        .expect("issue token");

    let mut tampered = payload.clone();
    if let OutboundPayloadDto::GithubPrReview { decision, .. } = &mut tampered {
        *decision = GithubReviewDecision::Approve;
    }
    assert!(matches!(
        test_execute_with_approval(
            &store,
            &issued.raw_token,
            &tampered,
            PreSendValidationOptionsDto::default(),
            None,
            2_010,
            "human",
            &sender,
        )
        .await,
        Err(ApprovalError::PayloadMismatch)
    ));
    assert!(sender.records().is_empty());

    // Original untampered payload still succeeds once because mismatch did not consume token.
    let sent = test_execute_with_approval(
        &store,
        &issued.raw_token,
        &payload,
        PreSendValidationOptionsDto::default(),
        None,
        2_020,
        "human",
        &sender,
    )
    .await
    .expect("approved fake send");
    assert_eq!(sent.receipt_id, "fake-msg-1");
    assert_eq!(sent.token_id, issued.token_id);
    assert_eq!(sent.payload_sha256, issued.payload_sha256);
    assert_eq!(sender.records().len(), 1);

    // Replay is rejected and does not invoke sender again.
    assert!(matches!(
        test_execute_with_approval(
            &store,
            &issued.raw_token,
            &payload,
            PreSendValidationOptionsDto::default(),
            None,
            2_021,
            "human",
            &sender,
        )
        .await,
        Err(ApprovalError::AlreadyConsumed)
    ));
    assert_eq!(sender.records().len(), 1);

    // test_execute_with_approval blocks Tested-by without daemon-verified evidence
    // without consuming the token or invoking the sender.
    let mut tested_payload = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut tested_payload {
        trailers.push(MailTrailer {
            key: "Tested-by".to_owned(),
            value: "Human <h@example.org>".to_owned(),
        });
    }
    let tested_token = store
        .issue_token(IssueTokenInput {
            payload: &tested_payload,
            item_id_fk: Some("item-ml-1"),
            session_id_hash: "sess-hash",
            dry_run_audit_id: None,
            now_unix_secs: 2_030,
            ttl_secs: 300,
        })
        .await
        .expect("issue tested token");
    let human_opts = PreSendValidationOptionsDto {
        allow_human_signed_off_by: false,
        allow_human_tested_by: true,
    };
    let rejected = test_execute_with_approval(
        &store,
        &tested_token.raw_token,
        &tested_payload,
        human_opts,
        None,
        2_031,
        "human",
        &sender,
    )
    .await;
    assert!(matches!(rejected, Err(ApprovalError::ValidationFailed(_))));
    assert_eq!(sender.records().len(), 1);

    let evidence = VerifiedBuildEvidence {
        item_id: "item-ml-1".to_owned(),
        revision: "v2".to_owned(),
        record_id: "build-verified-1".to_owned(),
    };
    let accepted = test_execute_with_approval(
        &store,
        &tested_token.raw_token,
        &tested_payload,
        human_opts,
        Some(&evidence),
        2_032,
        "human",
        &sender,
    )
    .await
    .expect("verified tested-by succeeds");
    assert_eq!(accepted.receipt_id, "fake-msg-2");
    assert_eq!(sender.records().len(), 2);

    // Verify dry_run_snapshot, approval_token_issued, and outbound_send_approved are all recorded.
    let logs = db.list_audit_logs().await.expect("list logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::DryRunSnapshot.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::ApprovalTokenIssued.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundSendApproved.as_str()));

    db.close().await;
}

#[test]
fn body_trailer_guard_blocks_unquoted_trailers_and_allows_quotes_and_diff_hunks() {
    let default_opts = PreSendValidationOptionsDto::default();
    let human_opts = PreSendValidationOptionsDto {
        allow_human_signed_off_by: true,
        allow_human_tested_by: true,
    };

    // Unquoted Signed-off-by / Tested-by in body_72col (even indented/mixed-case) are blocked.
    let mut reply_injected = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut reply_injected {
        *body_72col =
            "Looks fine.\n  signed-off-by: Agent <a@example.org>\nTested-by: Bot <b@example.org>\n"
                .to_owned();
    }
    let res = validate_outbound_payload(&reply_injected, default_opts, None);
    assert!(!res.ok);
    assert!(res
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_signed_off_by"));
    assert!(res
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_tested_by"));
    let ml_evidence = VerifiedBuildEvidence {
        item_id: "item-ml-1".to_owned(),
        revision: "v2".to_owned(),
        record_id: "build-body-1".to_owned(),
    };
    assert!(validate_outbound_payload(&reply_injected, human_opts, None)
        .errors
        .iter()
        .any(|e| e.code == "unverified_tested_by"));
    assert!(validate_outbound_payload(&reply_injected, human_opts, Some(&ml_evidence)).ok);

    // Inline quoted Signed-off-by / Tested-by lines remain allowed.
    let mut reply_quoted = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut reply_quoted {
        *body_72col =
            "> Signed-off-by: Upstream <u@example.org>\n  > Tested-by: CI <ci@example.org>\n\nAck.\n"
                .to_owned();
    }
    assert!(validate_outbound_payload(&reply_quoted, default_opts, None).ok);

    // cover_letter unquoted trailers are blocked.
    let mut series_cover = sample_ml_series();
    if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut series_cover {
        *cover_letter = Some("Series intro.\n\nSigned-off-by: Agent <a@example.org>\n".to_owned());
    }
    let cover_res = validate_outbound_payload(&series_cover, default_opts, None);
    assert!(!cover_res.ok);
    assert!(cover_res
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_signed_off_by"));

    // patch commit message trailers before `---` are blocked.
    let mut series_patch = sample_ml_series();
    if let OutboundPayloadDto::MailingListSeries { patches, .. } = &mut series_patch {
        patches[0].body =
            "Fix fence.\n\nTested-by: Unverified <u@example.org>\n---\ndiff --git a/a.c b/a.c\n"
                .to_owned();
    }
    let patch_res = validate_outbound_payload(&series_patch, default_opts, None);
    assert!(!patch_res.ok);
    assert!(patch_res
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_tested_by"));

    // Trailers appearing AFTER `---` or `diff --git` inside a patch diff hunk remain allowed.
    let mut series_diff_hunk = sample_ml_series();
    if let OutboundPayloadDto::MailingListSeries { patches, .. } = &mut series_diff_hunk {
        patches[0].body = "Fix fence.\n---\ndiff --git a/doc.txt b/doc.txt\nSigned-off-by: Example <e@example.org>\nTested-by: Example <e@example.org>\n".to_owned();
    }
    assert!(validate_outbound_payload(&series_diff_hunk, default_opts, None).ok);

    // Bare CR, quote+bare CR, Python/Unicode line separators, and zero-width BOM
    // prefixes must never bypass the trailer gate.
    for tricky in [
        "Looks good.\rSigned-off-by: Agent <agent@example.org>\n",
        "> \rSigned-off-by: Agent <agent@example.org>\n",
        "Looks good.\u{2028}Signed-off-by: Agent <agent@example.org>\n",
        "Looks good.\x0cTested-by: Bot <bot@example.org>\n",
        "\u{FEFF}Signed-off-by: Agent <agent@example.org>\n",
        "\u{200B}Tested-by: Bot <bot@example.org>\n",
    ] {
        let mut p = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut p {
            *body_72col = tricky.to_owned();
        }
        let report = validate_outbound_payload(&p, default_opts, None);
        assert!(!report.ok, "body `{tricky:?}` must be rejected");
        assert!(
            report.errors.iter().any(|e| {
                e.code == "forbidden_trailer_signed_off_by"
                    || e.code == "forbidden_trailer_tested_by"
            }),
            "body `{tricky:?}` must emit forbidden trailer error, got {:?}",
            report.errors
        );
    }

    // Bare CR must also be rejected even without a forbidden trailer.
    let mut bare_cr = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { body_72col, .. } = &mut bare_cr {
        *body_72col = "Line 1\rLine 2\n".to_owned();
    }
    let bare_cr_rep = validate_outbound_payload(&bare_cr, default_opts, None);
    assert!(!bare_cr_rep.ok);
    assert!(bare_cr_rep
        .errors
        .iter()
        .any(|e| e.code == "non_plain_text_body"));
}

#[test]
fn recipient_validation_rejects_injection_and_accepts_quoted_display_names() {
    let opts = PreSendValidationOptionsDto::default();

    let bad_recipients = [
        "mallory@evil.org, Alice <alice@example.org>",
        "<alice@example.org",
        "alice@example.org>",
        "alice@example.org,notanemail",
        "alice@example.org;bob@example.org",
        "\"Doe, \"Alice\"\" <alice@example.org>",
        "Alice <alice@example.org> extra",
        "alice@.example.org",
        "alice@example..org",
        "alice@example.org.",
        "Alice <<alice@example.org>>",
    ];
    for bad in bad_recipients {
        let mut p = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { to, .. } = &mut p {
            *to = vec![bad.to_owned()];
        }
        let report = validate_outbound_payload(&p, opts, None);
        assert!(
            !report.ok,
            "malformed/injected recipient `{bad}` must be rejected"
        );
    }

    let valid_recipients = [
        "alice@example.org",
        "<alice@example.org>",
        "Alice Doe <alice@example.org>",
        "\"Doe, Alice\" <alice@example.org>",
        "\"O\\\"Brien, Alice\" <alice@example.org>",
    ];
    for valid in valid_recipients {
        let mut p = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { to, .. } = &mut p {
            *to = vec![valid.to_owned()];
        }
        let report = validate_outbound_payload(&p, opts, None);
        assert!(
            report.ok,
            "valid recipient `{valid}` must be accepted, got errors: {:?}",
            report.errors
        );
    }
}

#[test]
fn hardening_checks_cover_repo_slug_msgid_paths_headers_trailers_and_pr_controls() {
    let opts = PreSendValidationOptionsDto::default();

    // GitHub repo_slug hardening.
    for bad_slug in [
        "../repo",
        "org/..",
        "-owner/repo",
        "owner/-repo",
        "owner/repo?x=1",
        "owner/repo#frag",
        "owner/a..b",
    ] {
        let mut p = sample_gh_review();
        if let OutboundPayloadDto::GithubPrReview { repo_slug, .. } = &mut p {
            *repo_slug = bad_slug.to_owned();
        }
        assert!(
            !validate_outbound_payload(&p, opts, None).ok,
            "bad slug `{bad_slug}` must fail"
        );
    }

    // Message-ID format validation.
    for bad_mid in ["not-a-msgid", "<unbalanced@example.org", "a@b,c@d", "a@b>x"] {
        let mut p = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { in_reply_to, .. } = &mut p {
            *in_reply_to = Some(bad_mid.to_owned());
        }
        assert!(
            !validate_outbound_payload(&p, opts, None).ok,
            "bad Message-ID `{bad_mid}` must fail"
        );
    }
    let mut bare_mid = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { in_reply_to, .. } = &mut bare_mid {
        *in_reply_to = Some("cover.v2@example.org".to_owned());
    }
    assert!(validate_outbound_payload(&bare_mid, opts, None).ok);

    // Safe relative path hardening.
    for bad_path in [
        ".",
        "./src/lib.rs",
        "src//lib.rs",
        "src/",
        "src/./lib.rs",
        "/abs.rs",
        "a\\b.rs",
    ] {
        let mut p = sample_gh_review();
        if let OutboundPayloadDto::GithubPrReview {
            inline_comments, ..
        } = &mut p
        {
            inline_comments[0].file_path = bad_path.to_owned();
        }
        assert!(
            !validate_outbound_payload(&p, opts, None).ok,
            "bad path `{bad_path}` must fail"
        );
    }

    // RFC 5322 998-byte header limit.
    let mut long_hdr = sample_ml_reply();
    if let OutboundPayloadDto::MailingListReply { subject, .. } = &mut long_hdr {
        *subject = "s".repeat(999);
    }
    let long_hdr_rep = validate_outbound_payload(&long_hdr, opts, None);
    assert!(!long_hdr_rep.ok);
    assert!(long_hdr_rep
        .errors
        .iter()
        .any(|e| e.code == "line_exceeds_rfc5322_limit"));

    // Invalid trailer key token syntax.
    for bad_key in ["Bad Key", "Bad:Key", "Bad_Key", ""] {
        let mut p = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut p {
            trailers[0].key = bad_key.to_owned();
        }
        assert!(
            !validate_outbound_payload(&p, opts, None).ok,
            "bad trailer key `{bad_key}` must fail"
        );
    }

    // Control chars (NUL / ESC) rejected in GitHub PR summary and inline comments.
    let mut nul_summary = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview { summary, .. } = &mut nul_summary {
        *summary = "ok\x1b[31mred".to_owned();
    }
    assert!(!validate_outbound_payload(&nul_summary, opts, None).ok);

    let mut nul_comment = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview {
        inline_comments, ..
    } = &mut nul_comment
    {
        inline_comments[0].body = "hi\0there".to_owned();
    }
    assert!(!validate_outbound_payload(&nul_comment, opts, None).ok);

    // GitHub PR Markdown comments may exceed the email RFC 5322 998-byte line limit.
    let mut long_gh_comment = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview {
        summary,
        inline_comments,
        ..
    } = &mut long_gh_comment
    {
        *summary = format!("https://example.org/{}", "a".repeat(1_200));
        inline_comments[0].body = "x".repeat(1_100);
    }
    let long_gh_rep = validate_outbound_payload(&long_gh_comment, opts, None);
    assert!(
        long_gh_rep.ok,
        "long GitHub PR Markdown lines should be allowed, got {:?}",
        long_gh_rep.errors
    );
}

#[test]
fn validation_aligns_unicode_headers_head_sha_40_and_cover_letter_subject() {
    let opts = PreSendValidationOptionsDto::default();

    // 1. Unicode line separators rejected in all mail header fields.
    for sep in ['\u{0085}', '\u{2028}', '\u{2029}'] {
        let mut p_subj = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { subject, .. } = &mut p_subj {
            *subject = format!("Re: patch{sep}Bcc: evil@example.org");
        }
        let r_subj = validate_outbound_payload(&p_subj, opts, None);
        assert!(
            r_subj.errors.iter().any(|e| e.code == "header_injection"),
            "subject must reject U+{:04X}",
            sep as u32
        );

        let mut p_rev = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply {
            target_revision, ..
        } = &mut p_rev
        {
            *target_revision = Some(format!("v1{sep}extra"));
        }
        let r_rev = validate_outbound_payload(&p_rev, opts, None);
        assert!(r_rev.errors.iter().any(|e| e.code == "header_injection"));

        let mut p_mid = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { in_reply_to, .. } = &mut p_mid {
            *in_reply_to = Some(format!("<a{sep}@example.org>"));
        }
        assert!(validate_outbound_payload(&p_mid, opts, None)
            .errors
            .iter()
            .any(|e| e.code == "header_injection"));

        let mut p_to = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { to, .. } = &mut p_to {
            to[0] = format!("Alice{sep} <alice@example.org>");
        }
        assert!(validate_outbound_payload(&p_to, opts, None)
            .errors
            .iter()
            .any(|e| e.code == "header_injection"));

        let mut p_trailer = sample_ml_reply();
        if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut p_trailer {
            trailers[0].value = format!("Alice <a@example.org>{sep}Extra: 1");
        }
        assert!(validate_outbound_payload(&p_trailer, opts, None)
            .errors
            .iter()
            .any(|e| e.code == "invalid_trailer_value"));

        let mut p_cover_subj = sample_ml_series();
        if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut p_cover_subj {
            *cover_letter = Some(format!(
                "Subject: [PATCH 0/1] foo{sep}Bcc: evil@example.org\n\nBody."
            ));
        }
        assert!(validate_outbound_payload(&p_cover_subj, opts, None)
            .errors
            .iter()
            .any(|e| e.code == "header_injection"));
    }

    // 2. GitHub PR review head_sha requires exact 40-character hex SHA-1.
    for bad_sha in [
        "0123456",
        "0123456789abcdef0123456789abcdef0123456",
        "0123456789abcdef0123456789abcdef012345678",
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    ] {
        let mut gh = sample_gh_review();
        if let OutboundPayloadDto::GithubPrReview { head_sha, .. } = &mut gh {
            *head_sha = bad_sha.to_owned();
        }
        let report = validate_outbound_payload(&gh, opts, None);
        assert!(
            !report.ok,
            "bad head_sha `{bad_sha}` (len {}) must fail",
            bad_sha.len()
        );
        assert!(report.errors.iter().any(|e| e.code == "invalid_head_sha"));
    }

    let mut gh_ok = sample_gh_review();
    if let OutboundPayloadDto::GithubPrReview { head_sha, .. } = &mut gh_ok {
        *head_sha = "0123456789ABCDEF0123456789abcdef01234567".to_owned();
    }
    assert!(validate_outbound_payload(&gh_ok, opts, None).ok);

    // 3. Cover letter leading Subject: line is stripped before body emptiness,
    //    72-col warning, and trailer scanning.
    let mut long_subj_series = sample_ml_series();
    if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut long_subj_series {
        *cover_letter = Some(format!(
            "Subject: [PATCH v2 0/1] {}\n\nShort cover body.\n",
            "x".repeat(80)
        ));
    }
    let long_subj_rep = validate_outbound_payload(&long_subj_series, opts, None);
    assert!(long_subj_rep.ok, "errors: {:?}", long_subj_rep.errors);
    assert!(
        long_subj_rep.warnings.is_empty(),
        "long leading Subject: must not emit 72-col warning, got {:?}",
        long_subj_rep.warnings
    );

    for empty_after_subj in [
        "Subject: [PATCH 0/1] Title only",
        "Subject: [PATCH 0/1] Title only\n",
        "Subject: [PATCH 0/1] Title only\n\n",
        "Subject: [PATCH 0/1] Title only\n\n   \n",
    ] {
        let mut s = sample_ml_series();
        if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut s {
            *cover_letter = Some(empty_after_subj.to_owned());
        }
        let rep = validate_outbound_payload(&s, opts, None);
        assert!(!rep.ok, "`{empty_after_subj}` must fail empty_body");
        assert!(rep.errors.iter().any(|e| e.code == "empty_body"));
    }

    let mut empty_subj_series = sample_ml_series();
    if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut empty_subj_series {
        *cover_letter = Some("Subject:   \n\nNon-empty body.\n".to_owned());
    }
    let empty_subj_rep = validate_outbound_payload(&empty_subj_series, opts, None);
    assert!(!empty_subj_rep.ok);
    assert!(empty_subj_rep
        .errors
        .iter()
        .any(|e| e.code == "missing_header" && e.field == "cover_letter.subject"));

    let mut trailer_after_subj = sample_ml_series();
    if let OutboundPayloadDto::MailingListSeries { cover_letter, .. } = &mut trailer_after_subj {
        *cover_letter = Some(
            "Subject: [PATCH 0/1] Title\n\nSigned-off-by: Agent <agent@example.org>\n".to_owned(),
        );
    }
    let trailer_rep = validate_outbound_payload(&trailer_after_subj, opts, None);
    assert!(trailer_rep
        .errors
        .iter()
        .any(|e| e.code == "forbidden_trailer_signed_off_by"));
}
