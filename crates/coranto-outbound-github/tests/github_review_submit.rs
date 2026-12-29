use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_approval::{ApprovalError, ApprovalTokenStore, IssueTokenInput};
use coranto_cli::CliRunner;
use coranto_core::{
    AuditEventKind, GithubDiffSide, GithubInlineCommentDto, GithubReviewDecision,
    GithubReviewSubmissionStatus, ItemRole, OutboundPayloadDto, PreSendValidationOptionsDto,
    ProtocolKind, TriageState,
};
use coranto_db::store::{upsert_item_tx, upsert_pr_record_tx, upsert_repository_tx};
use coranto_db::{Database, ItemRecord, PrRecord, RepositoryRecord};
use coranto_outbound_github::{
    GithubOutboundError, GithubReviewSubmitConfig, GithubReviewSubmitter, SubmitGithubReviewParams,
};
use tokio_util::sync::CancellationToken;

const HEAD_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const NEW_HEAD_SHA: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn write_mock_gh(dir: &Path, script_body: &str) -> PathBuf {
    let path = dir.join("mock-gh");
    let full = format!("#!/usr/bin/env bash\nset -euo pipefail\n{script_body}\n");
    fs::write(&path, full).expect("write mock gh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod");
    }
    path
}

async fn setup_db(dir: &Path) -> Database {
    let db = Database::open(&dir.join("coranto.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/coranto".to_owned(),
            display_name: "Coranto".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh-1".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:7".to_owned(),
            role: ItemRole::ToReview,
            title: "Tighten outbound gate".to_owned(),
            author_name: "Bob".to_owned(),
            author_email: None,
            latest_revision: HEAD_SHA.to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-gh-1".to_owned(),
            pr_number: 7,
            author_login: "bob".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            head_ref: "feat/gate".to_owned(),
            head_sha: HEAD_SHA.to_owned(),
            mergeable_state: Some("MERGEABLE".to_owned()),
            ci_summary: Some("passed (3/3)".to_owned()),
            body_markdown: "PR body".to_owned(),
            updated_at: 100,
            is_draft: false,
            mergeable: None,
            review_decision: None,
            additions: 0,
            deletions: 0,
            labels_json: "[]".to_owned(),
            approval_count: 0,
            review_requested_for_me: false,
        },
    )
    .await
    .expect("pr record");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-gh-2".to_owned(),
            repo_id: "repo-gh".to_owned(),
            protocol: ProtocolKind::GithubPr,
            external_id: "pr:8".to_owned(),
            role: ItemRole::ToReview,
            title: "Second PR".to_owned(),
            author_name: "Carol".to_owned(),
            author_email: None,
            latest_revision: HEAD_SHA.to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("item 2");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(1),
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
            title: "riscv: fence".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("ml item");
    tx.commit().await.expect("commit");
    db
}

fn sample_review() -> OutboundPayloadDto {
    OutboundPayloadDto::GithubPrReview {
        item_id: "item-gh-1".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 7,
        head_sha: HEAD_SHA.to_owned(),
        decision: GithubReviewDecision::RequestChanges,
        summary: "Thanks @bob — please address the two inline items below.".to_owned(),
        inline_comments: vec![
            GithubInlineCommentDto {
                file_path: "src/gate.rs".to_owned(),
                diff_side: GithubDiffSide::Right,
                start_line: 42,
                end_line: None,
                body: "@bob guard against empty token here.".to_owned(),
            },
            GithubInlineCommentDto {
                file_path: "src/parser.rs".to_owned(),
                diff_side: GithubDiffSide::Left,
                start_line: 10,
                end_line: Some(14),
                body: "@alice double-check this multi-line span.".to_owned(),
            },
            GithubInlineCommentDto {
                file_path: "src/equal.rs".to_owned(),
                diff_side: GithubDiffSide::Right,
                start_line: 20,
                end_line: Some(20),
                body: "@bob single-line with equal end_line.".to_owned(),
            },
        ],
    }
}

async fn issue_token(
    db: &Database,
    payload: &OutboundPayloadDto,
    item_id: &str,
    now: i64,
    ttl_secs: u64,
) -> String {
    let store = ApprovalTokenStore::new(db.clone());
    store
        .issue_token(IssueTokenInput {
            payload,
            item_id_fk: Some(item_id),
            session_id_hash: "sess-hash",
            dry_run_audit_id: None,
            now_unix_secs: now,
            ttl_secs,
        })
        .await
        .expect("issue token")
        .raw_token
}

fn read_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn submits_batched_review_via_stdin_json_and_records_full_audit_trail() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_db(dir.path()).await;
    let log_args = dir.path().join("args.log");
    let captured_stdin = dir.path().join("stdin.json");

    let gh = write_mock_gh(
        dir.path(),
        &format!(
            r#"
echo "$*" >> "{log_args}"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  echo "{HEAD_SHA}"
  exit 0
fi
if [[ "$*" == *"--method POST repos/org/coranto/pulls/7/reviews --input -"* ]]; then
  cat > "{captured_stdin}"
  printf '%s\n' '{{"id":554433,"html_url":"https://github.com/org/coranto/pull/7#pullrequestreview-554433"}}'
  exit 0
fi
echo "unexpected args: $*" >&2
exit 9
"#,
            log_args = log_args.display(),
            captured_stdin = captured_stdin.display(),
        ),
    );

    let payload = sample_review();
    let token = issue_token(&db, &payload, "item-gh-1", 1000, 300).await;

    let submitter = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh,
            timeout: Duration::from_secs(10),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    );

    let resp = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &token,
                payload: &payload,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1005,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect("submit review");

    assert_eq!(
        resp.submission.status,
        GithubReviewSubmissionStatus::Submitted
    );
    assert_eq!(resp.submission.github_review_id.as_deref(), Some("554433"));
    assert_eq!(
        resp.submission.github_html_url.as_deref(),
        Some("https://github.com/org/coranto/pull/7#pullrequestreview-554433")
    );
    assert_eq!(resp.submission.inline_comment_count, 3);
    assert!(resp.head_freshness.is_fresh);
    assert_eq!(resp.head_freshness.live_head_sha.as_deref(), Some(HEAD_SHA));

    // Verify review summary/comments NEVER appeared in argv.
    let argv_lines = read_lines(&log_args);
    assert_eq!(argv_lines.len(), 2);
    assert!(!argv_lines.join("\n").contains("@bob"));
    assert!(!argv_lines.join("\n").contains("Thanks"));

    // Verify exact GitHub REST JSON payload piped via stdin.
    let body_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&captured_stdin).expect("read stdin"))
            .expect("valid json");
    assert_eq!(body_json["commit_id"], HEAD_SHA);
    assert_eq!(body_json["event"], "REQUEST_CHANGES");
    assert_eq!(
        body_json["body"],
        "Thanks @bob — please address the two inline items below."
    );
    let comments = body_json["comments"].as_array().expect("comments array");
    assert_eq!(comments.len(), 3);

    // Single-line RIGHT comment omits start_line/start_side.
    assert_eq!(comments[0]["path"], "src/gate.rs");
    assert_eq!(comments[0]["line"], 42);
    assert_eq!(comments[0]["side"], "RIGHT");
    assert!(comments[0].get("start_line").is_none());
    assert!(comments[0].get("start_side").is_none());
    assert_eq!(comments[0]["body"], "@bob guard against empty token here.");

    // Multi-line LEFT comment includes start_line/start_side.
    assert_eq!(comments[1]["path"], "src/parser.rs");
    assert_eq!(comments[1]["start_line"], 10);
    assert_eq!(comments[1]["start_side"], "LEFT");
    assert_eq!(comments[1]["line"], 14);
    assert_eq!(comments[1]["side"], "LEFT");
    assert_eq!(
        comments[1]["body"],
        "@alice double-check this multi-line span."
    );

    // Equal start_line == end_line normalized to single-line (no start_line/start_side).
    assert_eq!(comments[2]["path"], "src/equal.rs");
    assert_eq!(comments[2]["line"], 20);
    assert!(comments[2].get("start_line").is_none());
    assert!(comments[2].get("start_side").is_none());

    // Audit log records complete lifecycle and never leaks raw token.
    let logs = db.list_audit_logs().await.expect("audit logs");
    let event_types: Vec<&str> = logs.iter().map(|l| l.event_type.as_str()).collect();
    assert!(event_types.contains(&AuditEventKind::ApprovalTokenIssued.as_str()));
    assert!(event_types.contains(&AuditEventKind::DryRunSnapshot.as_str()));
    assert!(event_types.contains(&AuditEventKind::OutboundSendApproved.as_str()));
    assert!(event_types.contains(&AuditEventKind::GithubReviewSubmitted.as_str()));
    assert!(logs.iter().all(|l| !l.payload_json.contains(&token)));

    // Submitting a duplicate review with a brand-new token is blocked (non-duplication).
    let token2 = issue_token(&db, &payload, "item-gh-1", 1010, 300).await;
    let dup_err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &token2,
                payload: &payload,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1011,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("duplicate must be blocked");
    assert!(matches!(
        dup_err,
        GithubOutboundError::DuplicateSubmission { .. }
    ));
    assert_eq!(
        read_lines(&log_args).len(),
        2,
        "gh must not be called on duplicate"
    );

    db.close().await;
}

#[tokio::test]
async fn stale_head_sha_in_db_and_live_both_block_submission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_db(dir.path()).await;
    let log_args = dir.path().join("args.log");

    let gh = write_mock_gh(
        dir.path(),
        &format!(
            r#"
echo "$*" >> "{log_args}"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  echo "{NEW_HEAD_SHA}"
  exit 0
fi
echo "POST MUST NOT RUN" >&2
exit 99
"#,
            log_args = log_args.display(),
        ),
    );

    let submitter = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh,
            timeout: Duration::from_secs(10),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    );

    // 1. Live head SHA moved remotely -> GET runs, POST never runs, token untouched.
    let payload = sample_review();
    let token = issue_token(&db, &payload, "item-gh-1", 1000, 300).await;
    let err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &token,
                payload: &payload,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1001,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("stale live head must fail");
    match err {
        GithubOutboundError::StaleHeadSha(details) => {
            assert!(!details.freshness.is_fresh);
            assert_eq!(
                details.freshness.live_head_sha.as_deref(),
                Some(NEW_HEAD_SHA)
            );
            assert!(details.message.contains("stale_head_sha"));
        }
        other => panic!("expected StaleHeadSha, got {other:?}"),
    }
    let lines = read_lines(&log_args);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("--jq .head.sha"));

    // 2. DB head SHA mismatch -> gh is NEVER invoked at all.
    let mut tx = db.begin().await.expect("begin");
    upsert_pr_record_tx(
        &mut tx,
        &PrRecord {
            item_id: "item-gh-1".to_owned(),
            pr_number: 7,
            author_login: "bob".to_owned(),
            base_ref: "main".to_owned(),
            base_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            head_ref: "feat/gate".to_owned(),
            head_sha: NEW_HEAD_SHA.to_owned(),
            mergeable_state: Some("MERGEABLE".to_owned()),
            ci_summary: None,
            body_markdown: "updated".to_owned(),
            updated_at: 1002,
            is_draft: false,
            mergeable: None,
            review_decision: None,
            additions: 0,
            deletions: 0,
            labels_json: "[]".to_owned(),
            approval_count: 0,
            review_requested_for_me: false,
        },
    )
    .await
    .expect("update pr head");
    tx.commit().await.expect("commit");

    let err2 = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &token,
                payload: &payload,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1003,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("stale db head must fail");
    assert!(matches!(err2, GithubOutboundError::StaleHeadSha(_)));
    assert_eq!(
        read_lines(&log_args).len(),
        1,
        "gh must not run on DB stale head"
    );

    db.close().await;
}

#[tokio::test]
async fn mutated_payload_fields_and_invalid_tokens_never_call_gh() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_db(dir.path()).await;
    let marker = dir.path().join("gh-called");

    let gh = write_mock_gh(
        dir.path(),
        &format!(
            r#"
echo called >> "{marker}"
exit 99
"#,
            marker = marker.display()
        ),
    );
    let submitter = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh,
            timeout: Duration::from_secs(10),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    );

    let original = sample_review();
    let valid_token = issue_token(&db, &original, "item-gh-1", 1000, 300).await;

    // Mutating decision, head_sha, summary, or any inline comment field fails SHA-256.
    let mut mutations: Vec<OutboundPayloadDto> = Vec::new();
    let mut m_decision = original.clone();
    if let OutboundPayloadDto::GithubPrReview { decision, .. } = &mut m_decision {
        *decision = GithubReviewDecision::Approve;
    }
    mutations.push(m_decision);

    let mut m_sha = original.clone();
    if let OutboundPayloadDto::GithubPrReview { head_sha, .. } = &mut m_sha {
        *head_sha = NEW_HEAD_SHA.to_owned();
    }
    mutations.push(m_sha);

    let mut m_summary = original.clone();
    if let OutboundPayloadDto::GithubPrReview { summary, .. } = &mut m_summary {
        summary.push('!');
    }
    mutations.push(m_summary);

    let mut m_path = original.clone();
    if let OutboundPayloadDto::GithubPrReview {
        inline_comments, ..
    } = &mut m_path
    {
        inline_comments[0].file_path = "src/other.rs".to_owned();
    }
    mutations.push(m_path);

    let mut m_line = original.clone();
    if let OutboundPayloadDto::GithubPrReview {
        inline_comments, ..
    } = &mut m_line
    {
        inline_comments[0].start_line = 43;
    }
    mutations.push(m_line);

    let mut m_side = original.clone();
    if let OutboundPayloadDto::GithubPrReview {
        inline_comments, ..
    } = &mut m_side
    {
        inline_comments[0].diff_side = GithubDiffSide::Left;
    }
    mutations.push(m_side);

    let mut m_mention = original.clone();
    if let OutboundPayloadDto::GithubPrReview {
        inline_comments, ..
    } = &mut m_mention
    {
        inline_comments[0].body = "@carol guard against empty token here.".to_owned();
    }
    mutations.push(m_mention);

    for mutated in mutations {
        let err = submitter
            .submit_review(
                &db,
                SubmitGithubReviewParams {
                    raw_token: &valid_token,
                    payload: &mutated,
                    options: PreSendValidationOptionsDto::default(),
                    now_unix_secs: 1001,
                    actor: "human",
                    cancel: CancellationToken::new(),
                },
            )
            .await
            .expect_err("mutated payload must be rejected");
        assert!(matches!(
            err,
            GithubOutboundError::Approval(ApprovalError::PayloadMismatch)
                | GithubOutboundError::StaleHeadSha(_)
        ));
    }

    // Expired token rejected before gh.
    let expired_token = issue_token(&db, &original, "item-gh-1", 100, 10).await;
    let err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &expired_token,
                payload: &original,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1001,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("expired token must fail");
    assert!(matches!(
        err,
        GithubOutboundError::Approval(ApprovalError::ExpiredToken)
    ));

    // Wrong-item token rejected before gh.
    let wrong_item_payload = OutboundPayloadDto::GithubPrReview {
        item_id: "item-gh-2".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 8,
        head_sha: HEAD_SHA.to_owned(),
        decision: GithubReviewDecision::Approve,
        summary: "Looks good".to_owned(),
        inline_comments: vec![],
    };
    let wrong_item_tok = issue_token(&db, &wrong_item_payload, "item-gh-2", 1000, 300).await;
    let err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &wrong_item_tok,
                payload: &original,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1001,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("wrong-item token must fail");
    assert!(matches!(
        err,
        GithubOutboundError::Approval(ApprovalError::ItemMismatch)
    ));

    // Wrong-action token (mailing list reply) rejected before gh.
    let ml_payload = OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH] fence".to_owned(),
        in_reply_to: None,
        references: vec![],
        to: vec!["alice@example.org".to_owned()],
        cc: vec![],
        body_72col: "Looks good.".to_owned(),
        trailers: vec![],
        target_revision: None,
    };
    let wrong_action_tok = issue_token(&db, &ml_payload, "item-ml-1", 1000, 300).await;
    let err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &wrong_action_tok,
                payload: &original,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1001,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("wrong-action token must fail");
    assert!(matches!(
        err,
        GithubOutboundError::Approval(ApprovalError::ItemMismatch)
    ));

    // Replayed (already consumed) token rejected before gh.
    let store = ApprovalTokenStore::new(db.clone());
    store
        .consume_token_and_audit(
            &valid_token,
            &original,
            1002,
            "human",
            serde_json::json!({}),
        )
        .await
        .expect("pre-consume token");
    let err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &valid_token,
                payload: &original,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1003,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("replayed token must fail");
    assert!(matches!(
        err,
        GithubOutboundError::Approval(ApprovalError::AlreadyConsumed)
    ));

    assert!(!marker.exists(), "gh binary must NEVER have been invoked");

    db.close().await;
}

#[tokio::test]
async fn definite_422_allows_retry_while_indeterminate_outcomes_block_duplicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_db(dir.path()).await;
    let post_count = dir.path().join("post-count");

    let make_payload = |tag: &str| OutboundPayloadDto::GithubPrReview {
        item_id: "item-gh-1".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 7,
        head_sha: HEAD_SHA.to_owned(),
        decision: GithubReviewDecision::Comment,
        summary: format!("review {tag}"),
        inline_comments: vec![],
    };

    // 1. 422 (definite rejection) -> status = Failed, redacts secret, 1 POST, allows fresh retry.
    let gh_422 = write_mock_gh(
        dir.path(),
        &format!(
            r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  echo "{HEAD_SHA}"
  exit 0
fi
echo post >> "{post_count}"
echo 'Authorization: Bearer ghp_1234567890abcdef1234' >&2
echo 'GH_TOKEN=github_pat_SECRETVALUE1234567' >&2
echo 'gh: Unprocessable Entity (HTTP 422): Line could not be resolved' >&2
exit 1
"#,
            post_count = post_count.display()
        ),
    );
    let payload_422 = make_payload("422");
    let submitter_422 = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh_422,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    );
    let tok1 = issue_token(&db, &payload_422, "item-gh-1", 1000, 300).await;
    let err = submitter_422
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &tok1,
                payload: &payload_422,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1001,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("422 must fail");
    assert!(matches!(
        err,
        GithubOutboundError::GithubUnprocessable { .. }
    ));
    assert!(!err.to_string().contains("ghp_1234567890"));
    assert!(!err.to_string().contains("github_pat_SECRETVALUE"));
    assert_eq!(read_lines(&post_count).len(), 1, "must not retry 422");

    // Retry of the 422 payload with a BRAND-NEW token succeeds.
    let gh_ok = write_mock_gh(
        dir.path(),
        &format!(
            r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  echo "{HEAD_SHA}"
  exit 0
fi
echo post >> "{post_count}"
printf '%s\n' '{{"id":777,"html_url":"https://github.com/org/coranto/pull/7#pullrequestreview-777"}}'
exit 0
"#,
            post_count = post_count.display()
        ),
    );
    let submitter_ok = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh_ok,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    );
    let tok_retry = issue_token(&db, &payload_422, "item-gh-1", 1002, 300).await;
    let resp = submitter_ok
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: &tok_retry,
                payload: &payload_422,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1003,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect("fresh retry after 422 succeeds");
    assert_eq!(
        resp.submission.status,
        GithubReviewSubmissionStatus::Submitted
    );
    assert_eq!(read_lines(&post_count).len(), 2);

    // 2. Indeterminate cases: 500 (even with "forbidden" text), timeout, malformed JSON,
    //    empty stdout, and missing id ({}).
    let cases: Vec<(&str, String, Duration)> = vec![
        (
            "500",
            format!(
                r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then echo "{HEAD_SHA}"; exit 0; fi
echo post >> "{}"
echo 'gh: Internal Server Error (HTTP 500) forbidden' >&2
exit 1
"#,
                post_count.display()
            ),
            Duration::from_secs(5),
        ),
        (
            "timeout",
            format!(
                r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then echo "{HEAD_SHA}"; exit 0; fi
echo post >> "{}"
sleep 5
"#,
                post_count.display()
            ),
            Duration::from_millis(200),
        ),
        (
            "bad-json",
            format!(
                r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then echo "{HEAD_SHA}"; exit 0; fi
echo post >> "{}"
echo 'not-valid-json'
exit 0
"#,
                post_count.display()
            ),
            Duration::from_secs(5),
        ),
        (
            "empty-json",
            format!(
                r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then echo "{HEAD_SHA}"; exit 0; fi
echo post >> "{}"
exit 0
"#,
                post_count.display()
            ),
            Duration::from_secs(5),
        ),
        (
            "missing-id",
            format!(
                r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then echo "{HEAD_SHA}"; exit 0; fi
echo post >> "{}"
printf '%s\n' '{{}}'
exit 0
"#,
                post_count.display()
            ),
            Duration::from_secs(5),
        ),
    ];

    let mut expected_posts = 2usize;
    for (idx, (label, script, timeout)) in cases.into_iter().enumerate() {
        let gh = write_mock_gh(dir.path(), &script);
        let submitter = GithubReviewSubmitter::new(
            GithubReviewSubmitConfig {
                gh_bin: gh,
                timeout,
                check_live_head_sha: true,
            },
            CliRunner::new(),
        );
        let p = make_payload(label);
        let base_t = 1100 + (idx as i64) * 10;
        let tok = issue_token(&db, &p, "item-gh-1", base_t, 300).await;
        let err = submitter
            .submit_review(
                &db,
                SubmitGithubReviewParams {
                    raw_token: &tok,
                    payload: &p,
                    options: PreSendValidationOptionsDto::default(),
                    now_unix_secs: base_t + 1,
                    actor: "human",
                    cancel: CancellationToken::new(),
                },
            )
            .await
            .expect_err("indeterminate case must fail");
        expected_posts += 1;
        assert_eq!(
            read_lines(&post_count).len(),
            expected_posts,
            "case `{label}` must not retry"
        );
        if label == "timeout" {
            assert!(matches!(err, GithubOutboundError::GithubTimeout { .. }));
        } else {
            assert!(
                matches!(err, GithubOutboundError::GithubApiFailed { .. }),
                "case `{label}` should map to GithubApiFailed, got {err:?}"
            );
        }

        // Subsequent retry with a brand-new token MUST be blocked (0 extra gh calls).
        let tok2 = issue_token(&db, &p, "item-gh-1", base_t + 2, 300).await;
        let dup_err = submitter_ok
            .submit_review(
                &db,
                SubmitGithubReviewParams {
                    raw_token: &tok2,
                    payload: &p,
                    options: PreSendValidationOptionsDto::default(),
                    now_unix_secs: base_t + 3,
                    actor: "human",
                    cancel: CancellationToken::new(),
                },
            )
            .await
            .expect_err("retry after indeterminate must be blocked");
        match dup_err {
            GithubOutboundError::DuplicateSubmission {
                existing_status, ..
            } => assert_eq!(existing_status, "indeterminate", "case `{label}`"),
            other => panic!("case `{label}` expected DuplicateSubmission, got {other:?}"),
        }
        assert_eq!(
            read_lines(&post_count).len(),
            expected_posts,
            "case `{label}` retry must invoke 0 extra gh POSTs"
        );
    }

    let logs = db.list_audit_logs().await.expect("audit logs");
    let failed_logs = logs
        .iter()
        .filter(|l| l.event_type == AuditEventKind::GithubReviewFailed.as_str())
        .count();
    assert_eq!(failed_logs, 6);
    assert!(logs
        .iter()
        .all(|l| !l.payload_json.contains("ghp_1234567890")
            && !l.payload_json.contains("github_pat_SECRETVALUE")));

    let subs = db
        .list_github_review_submissions("item-gh-1")
        .await
        .expect("list submissions");
    assert_eq!(subs.len(), 7);
    let indet_count = subs
        .iter()
        .filter(|s| s.status == GithubReviewSubmissionStatus::Indeterminate)
        .count();
    assert_eq!(indet_count, 5);
    assert!(subs.iter().all(|s| s
        .error_message
        .as_deref()
        .is_none_or(|m| !m.contains("ghp_1234567890") && !m.contains("SECRETVALUE"))));

    db.close().await;
}

#[tokio::test]
async fn token_expiring_during_live_head_check_is_rejected_and_unknown_item_skips_audit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_db(dir.path()).await;
    let post_marker = dir.path().join("post-ran");
    let gh = write_mock_gh(
        dir.path(),
        &format!(
            r#"
if [[ "$*" == *"--jq .head.sha"* ]]; then
  echo "{HEAD_SHA}"
  exit 0
fi
echo ran >> "{}"
exit 99
"#,
            post_marker.display()
        ),
    );
    let submitter = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    );

    // 1. Unknown item_id returns ItemNotFound and writes zero audit_log rows.
    let unknown = OutboundPayloadDto::GithubPrReview {
        item_id: "does-not-exist".to_owned(),
        repo_slug: "org/coranto".to_owned(),
        pr_number: 7,
        head_sha: HEAD_SHA.to_owned(),
        decision: GithubReviewDecision::Comment,
        summary: "note".to_owned(),
        inline_comments: vec![],
    };
    let err = submitter
        .submit_review(
            &db,
            SubmitGithubReviewParams {
                raw_token: "unused",
                payload: &unknown,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1000,
                actor: "human",
                cancel: CancellationToken::new(),
            },
        )
        .await
        .expect_err("unknown item must fail");
    assert!(matches!(err, GithubOutboundError::ItemNotFound(_)));
    assert!(db.list_audit_logs().await.expect("audit").is_empty());

    // 2. Token valid at start (t=1001, expires=1010) but clock advances past expiry
    //    before BEGIN IMMEDIATE -> rejected as ExpiredToken, POST never runs.
    let payload = sample_review();
    let token = issue_token(&db, &payload, "item-gh-1", 1000, 10).await;
    let err = submitter
        .submit_review_with_clock(
            &db,
            SubmitGithubReviewParams {
                raw_token: &token,
                payload: &payload,
                options: PreSendValidationOptionsDto::default(),
                now_unix_secs: 1001,
                actor: "human",
                cancel: CancellationToken::new(),
            },
            || 1015,
        )
        .await
        .expect_err("expired-in-flight token must fail");
    assert!(matches!(
        err,
        GithubOutboundError::Approval(ApprovalError::ExpiredToken)
    ));
    assert!(
        !post_marker.exists(),
        "POST must never run on expired token"
    );

    db.close().await;
}

#[test]
fn rejects_unsafe_slugs_bad_shas_and_invalid_comment_anchors() {
    let base =
        |repo_slug: &str, pr_number: u64, head_sha: &str, comments: Vec<GithubInlineCommentDto>| {
            OutboundPayloadDto::GithubPrReview {
                item_id: "item-gh-1".to_owned(),
                repo_slug: repo_slug.to_owned(),
                pr_number,
                head_sha: head_sha.to_owned(),
                decision: GithubReviewDecision::Comment,
                summary: "note".to_owned(),
                inline_comments: comments,
            }
        };

    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/../evil",
        1,
        HEAD_SHA,
        vec![]
    ))
    .is_err());
    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/repo?foo=bar",
        1,
        HEAD_SHA,
        vec![]
    ))
    .is_err());
    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/repo#frag",
        1,
        HEAD_SHA,
        vec![]
    ))
    .is_err());
    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/repo",
        0,
        HEAD_SHA,
        vec![]
    ))
    .is_err());
    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/repo",
        1,
        "0123456",
        vec![]
    ))
    .is_err());
    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/repo",
        1,
        HEAD_SHA,
        vec![GithubInlineCommentDto {
            file_path: "../escape.rs".to_owned(),
            diff_side: GithubDiffSide::Right,
            start_line: 1,
            end_line: None,
            body: "bad".to_owned(),
        }]
    ))
    .is_err());
    assert!(coranto_outbound_github::validate_github_review_input(&base(
        "org/repo",
        1,
        HEAD_SHA,
        vec![GithubInlineCommentDto {
            file_path: "src/lib.rs".to_owned(),
            diff_side: GithubDiffSide::Right,
            start_line: 10,
            end_line: Some(5),
            body: "bad".to_owned(),
        }]
    ))
    .is_err());
}

#[tokio::test]
async fn head_check_classifies_http_403_rate_limits_before_auth_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = setup_db(dir.path()).await;
    let slug = coranto_github::GithubRepoSlug::parse("org/coranto").expect("slug");

    // 1. Primary HTTP 403 rate limit (plain stderr) -> GithubRateLimited
    let gh_primary_stderr = write_mock_gh(
        dir.path(),
        "echo 'gh: API rate limit exceeded for installation ID 42 (HTTP 403)' >&2\nexit 1\n",
    );
    let err = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh_primary_stderr,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    )
    .check_head_freshness(
        &db,
        "item-gh-1",
        &slug,
        7,
        HEAD_SHA,
        CancellationToken::new(),
    )
    .await
    .expect_err("primary 403 rate limit must fail");
    assert!(
        matches!(err, GithubOutboundError::GithubRateLimited(_)),
        "expected GithubRateLimited, got {err:?}"
    );

    // 2. Secondary HTTP 403 rate limit (JSON stdout) -> GithubRateLimited
    let gh_secondary_json = write_mock_gh(
        dir.path(),
        r#"printf '%s\n' '{"message":"You have exceeded a secondary rate limit.","status":"403"}'
exit 1
"#,
    );
    let err = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh_secondary_json,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    )
    .check_head_freshness(
        &db,
        "item-gh-1",
        &slug,
        7,
        HEAD_SHA,
        CancellationToken::new(),
    )
    .await
    .expect_err("secondary 403 rate limit must fail");
    assert!(
        matches!(err, GithubOutboundError::GithubRateLimited(_)),
        "expected GithubRateLimited, got {err:?}"
    );

    // 3. Genuine HTTP 403 forbidden -> GithubAuthRequired
    let gh_forbidden = write_mock_gh(
        dir.path(),
        r#"printf '%s\n' '{"message":"Resource not accessible by integration","status":"403"}'
exit 1
"#,
    );
    let err = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh_forbidden,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    )
    .check_head_freshness(
        &db,
        "item-gh-1",
        &slug,
        7,
        HEAD_SHA,
        CancellationToken::new(),
    )
    .await
    .expect_err("genuine 403 must fail");
    assert!(
        matches!(err, GithubOutboundError::GithubAuthRequired(_)),
        "expected GithubAuthRequired, got {err:?}"
    );

    // 4. Genuine HTTP 401 bad credentials -> GithubAuthRequired
    let gh_401 = write_mock_gh(
        dir.path(),
        r#"printf '%s\n' '{"message":"Bad credentials","status":"401"}'
exit 1
"#,
    );
    let err = GithubReviewSubmitter::new(
        GithubReviewSubmitConfig {
            gh_bin: gh_401,
            timeout: Duration::from_secs(5),
            check_live_head_sha: true,
        },
        CliRunner::new(),
    )
    .check_head_freshness(
        &db,
        "item-gh-1",
        &slug,
        7,
        HEAD_SHA,
        CancellationToken::new(),
    )
    .await
    .expect_err("genuine 401 must fail");
    assert!(
        matches!(err, GithubOutboundError::GithubAuthRequired(_)),
        "expected GithubAuthRequired, got {err:?}"
    );

    db.close().await;
}
