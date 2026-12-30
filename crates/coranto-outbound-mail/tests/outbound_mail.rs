use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_approval::{ApprovalError, ApprovalTokenStore, IssueTokenInput};
use coranto_cli::CliRunner;
use coranto_core::{
    AuditEventKind, GithubReviewDecision, ItemRole, MailTrailer, MailingListPatchDto,
    OutboundMailDeliveryStatus, OutboundMailMessageStatus, OutboundMailTransport,
    OutboundPayloadDto, PreSendValidationOptionsDto, ProtocolKind, TriageState,
};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, ItemRecord, RepositoryRecord};
use coranto_outbound_mail::{
    build_git_identity_query_spec, build_git_send_email_spec, format_mailing_list_messages,
    parse_format_patch_envelope, parse_git_identity, resume_unsent_payload,
    sanitize_transport_output, verify_b4_generated_series, OutboundMailConfig, OutboundMailError,
    OutboundMailSender, SendOutboundMailInput, DEFAULT_MESSAGE_ID_DOMAIN,
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("write mock script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    path
}

async fn setup_db_and_item() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");
    let mut tx = db.begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux RISC-V".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: Some(0),
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert repo");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-gh".to_owned(),
            slug: "org/repo".to_owned(),
            display_name: "GH Repo".to_owned(),
            protocol: ProtocolKind::GithubPr,
            local_git_path: None,
            pinned_slot: Some(1),
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert gh repo");
    for (id, repo, proto, ext) in [
        ("item-1", "repo-1", ProtocolKind::MailingList, "ml:1"),
        ("item-2", "repo-1", ProtocolKind::MailingList, "ml:2"),
        ("item-gh", "repo-gh", ProtocolKind::GithubPr, "pr:1"),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: id.to_owned(),
                repo_id: repo.to_owned(),
                protocol: proto,
                external_id: ext.to_owned(),
                role: ItemRole::ToReview,
                title: "riscv: tighten lock".to_owned(),
                author_name: "Alice".to_owned(),
                author_email: Some("alice@example.org".to_owned()),
                latest_revision: "v2".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: 1000,
                updated_at: 1000,
            },
        )
        .await
        .expect("upsert item");
    }
    tx.commit().await.expect("commit");
    (dir, db)
}

async fn issue_token(
    store: &ApprovalTokenStore,
    payload: &OutboundPayloadDto,
    now: i64,
    ttl_secs: u64,
) -> String {
    store
        .issue_token(IssueTokenInput {
            payload,
            item_id_fk: Some(payload.item_id()),
            session_id_hash: "sess-hash",
            dry_run_audit_id: None,
            now_unix_secs: now,
            ttl_secs,
        })
        .await
        .expect("issue token")
        .raw_token
}

fn sample_reply(item_id: &str) -> OutboundPayloadDto {
    OutboundPayloadDto::MailingListReply {
        item_id: item_id.to_owned(),
        subject: "Re: [PATCH v2] riscv: tighten lock".to_owned(),
        in_reply_to: Some("<orig-msg@example.org>".to_owned()),
        references: vec![],
        to: vec!["Palmer Dabbelt <palmer@example.org>".to_owned()],
        cc: vec!["linux-riscv@lists.example.org".to_owned()],
        body_72col: "> old line\nLooks good to me after checking lock ordering.".to_owned(),
        trailers: vec![MailTrailer {
            key: "Reviewed-by".to_owned(),
            value: "Bob <bob@example.org>".to_owned(),
        }],
        target_revision: Some("v2".to_owned()),
    }
}

fn sample_series(item_id: &str) -> OutboundPayloadDto {
    OutboundPayloadDto::MailingListSeries {
        item_id: item_id.to_owned(),
        cover_letter: Some(
            "Subject: [PATCH v2 0/2] riscv: cleanup locks\n\nSummary of the two patches."
                .to_owned(),
        ),
        patches: vec![
            MailingListPatchDto {
                index: 1,
                subject: "[PATCH v2 1/2] riscv: add helper".to_owned(),
                body: "Add helper for lock check.\n---\ndiff --git a/a.c b/a.c\n+int x;\n"
                    .to_owned(),
            },
            MailingListPatchDto {
                index: 2,
                subject: "[PATCH v2 2/2] riscv: use helper".to_owned(),
                body: "Use helper in trap path.\n---\ndiff --git a/b.c b/b.c\n+int y;\n".to_owned(),
            },
        ],
        to: vec!["alice@example.org".to_owned()],
        cc: vec!["list@example.org".to_owned()],
        trailers: vec![MailTrailer {
            key: "Acked-by".to_owned(),
            value: "Carol <carol@example.org>".to_owned(),
        }],
        target_revision: Some("v2".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: vec![],
    }
}

#[test]
fn transport_spec_emits_full_git_config_isolation_and_no_cc_when_empty() {
    let mut payload = sample_reply("item-1");
    if let OutboundPayloadDto::MailingListReply { cc, .. } = &mut payload {
        cc.clear();
    }
    let msgs = format_mailing_list_messages(&payload, "dlv-iso").expect("format");
    let config = OutboundMailConfig::default();
    let spec = build_git_send_email_spec(
        &config,
        &msgs[0],
        Path::new("/tmp/coranto-mail-test/0000.eml"),
        None,
    )
    .expect("build spec");

    let args: Vec<String> = spec
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let send_email_pos = args
        .iter()
        .position(|a| a == "send-email")
        .expect("send-email subcommand");

    for required_override in [
        "sendemail.to=",
        "sendemail.cc=",
        "sendemail.bcc=",
        "sendemail.toCmd=",
        "sendemail.ccCmd=",
        "sendemail.headerCmd=",
        "sendemail.suppresscc=all",
        "sendemail.suppressfrom=true",
        "sendemail.aliasfiletype=",
        "sendemail.aliasesfile=",
        "sendemail.signedoffbycc=false",
        "sendemail.signedoffcc=false",
        "sendemail.confirm=never",
        "sendemail.chainreplyto=false",
        "sendemail.annotate=false",
    ] {
        let pos = args
            .iter()
            .position(|a| a == required_override)
            .unwrap_or_else(|| panic!("missing -c {required_override}"));
        assert!(
            pos < send_email_pos && args[pos - 1] == "-c",
            "{required_override} must be passed via -c before send-email"
        );
    }

    for required_flag in [
        "--confirm=never",
        "--suppress-cc=all",
        "--suppress-from",
        "--no-bcc",
        "--no-cc",
        "--no-header-cmd",
        "--no-thread",
        "--no-chain-reply-to",
        "--no-annotate",
        "--to-cmd=true",
        "--cc-cmd=true",
        "--to=Palmer Dabbelt <palmer@example.org>",
    ] {
        let pos = args
            .iter()
            .position(|a| a == required_flag)
            .unwrap_or_else(|| panic!("missing flag {required_flag}"));
        assert!(pos > send_email_pos);
    }

    assert!(!args.iter().any(|a| a == "--"));
    assert_eq!(
        args.last().map(String::as_str),
        Some("/tmp/coranto-mail-test/0000.eml")
    );
    assert_eq!(
        spec.cwd.as_deref(),
        Some(Path::new("/tmp/coranto-mail-test"))
    );

    // Generated Message-ID must use RFC 2606/6761 domain, never `.local`.
    assert!(msgs[0]
        .message_id
        .ends_with(&format!("@{DEFAULT_MESSAGE_ID_DOMAIN}>")));
    assert!(!msgs[0].message_id.contains(".local"));
    // Empty `references` auto-populates from `in_reply_to`.
    assert_eq!(msgs[0].references, vec!["<orig-msg@example.org>"]);
}

#[test]
fn sanitize_transport_output_redacts_broadened_secret_patterns() {
    let raw = b"ok line\npass: secret1\nPASS secret2\ntoken: abc\nsecret: xyz\napi_key: k1\napi-key: k2\nglpat-123456\nghp_abcdef\ngithub_pat_xyz\nsmtp-auth failed\nfinal ok\n";
    let clean = sanitize_transport_output(raw);
    let lines: Vec<&str> = clean.lines().collect();
    assert_eq!(lines[0], "ok line");
    for line in &lines[1..lines.len() - 1] {
        assert_eq!(*line, "[REDACTED]");
    }
    assert_eq!(lines[lines.len() - 1], "final ok");
}

#[cfg(unix)]
#[tokio::test]
async fn sends_single_reply_with_exact_rfc2822_headers_and_cleans_up_temp_files() {
    let (dir, db) = setup_db_and_item().await;
    let log_dir = dir.path().join("captured");
    fs::create_dir_all(&log_dir).expect("mkdir captured");

    let mock_git = write_mock_script(
        dir.path(),
        "mock-git",
        &format!(
            r#"
if [ "${{1:-}}" = "config" ]; then exit 1; fi
count_file="{0}/count"
n=0
if [ -f "$count_file" ]; then n=$(cat "$count_file"); fi
n=$((n + 1))
echo "$n" > "$count_file"
printf '%s\n' "$@" > "{0}/args-$n.txt"
file_path=""
for arg in "$@"; do
  file_path="$arg"
done
mode() {{ stat -c '%a' "$1" 2>/dev/null || stat -f '%Lp' "$1"; }}
dir_mode=$(mode "$(dirname "$file_path")")
file_mode=$(mode "$file_path")
echo "$dir_mode $file_mode $file_path" > "{0}/meta-$n.txt"
cp "$file_path" "{0}/msg-$n.eml"
echo "Message sent ok ($n)"
"#,
            log_dir.display()
        ),
    );

    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: mock_git,
            b4_bin: PathBuf::from("/nonexistent-b4"),
            timeout: Duration::from_secs(10),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());
    let payload = sample_reply("item-1");
    let token = issue_token(&store, &payload, 2000, 300).await;

    let outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &token,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &payload,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 2000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("send reply");

    assert_eq!(outcome.delivery.status, OutboundMailDeliveryStatus::Sent);
    assert_eq!(outcome.delivery.sent_count, 1);
    assert_eq!(outcome.delivery.failed_count, 0);
    assert_eq!(outcome.messages.len(), 1);
    assert_eq!(outcome.messages[0].status, OutboundMailMessageStatus::Sent);

    let args = fs::read_to_string(log_dir.join("args-1.txt")).expect("read args");
    assert!(args.contains("sendemail.to=\n"));
    assert!(args.contains("sendemail.bcc=\n"));
    assert!(args.contains("sendemail.toCmd=\n"));
    assert!(args.contains("sendemail.headerCmd=\n"));
    assert!(args.contains("send-email\n"));
    assert!(args.contains("--confirm=never\n"));
    assert!(args.contains("--suppress-cc=all\n"));
    assert!(args.contains("--no-bcc\n"));
    assert!(args.contains("--no-header-cmd\n"));
    assert!(args.contains("--to-cmd=true\n"));
    assert!(args.contains("--cc-cmd=true\n"));
    assert!(args.contains("--to=Palmer Dabbelt <palmer@example.org>\n"));
    assert!(args.contains("--cc=linux-riscv@lists.example.org\n"));

    let meta = fs::read_to_string(log_dir.join("meta-1.txt")).expect("read meta");
    let mut parts = meta.split_whitespace();
    assert_eq!(parts.next(), Some("700"), "temp dir must be 0700");
    assert_eq!(parts.next(), Some("600"), "temp eml must be 0600");
    let temp_eml_path = PathBuf::from(parts.next().expect("eml path"));
    assert!(
        !temp_eml_path.exists(),
        "temp eml must be deleted after send"
    );

    let eml = fs::read_to_string(log_dir.join("msg-1.eml")).expect("read eml");
    assert!(eml.contains(&format!("@{DEFAULT_MESSAGE_ID_DOMAIN}>\n")));
    assert!(eml.contains("Subject: Re: [PATCH v2] riscv: tighten lock\n"));
    assert!(eml.contains("In-Reply-To: <orig-msg@example.org>\n"));
    assert!(eml.contains("References: <orig-msg@example.org>\n"));
    assert!(eml.contains("To: Palmer Dabbelt <palmer@example.org>\n"));
    assert!(eml.contains("Cc: linux-riscv@lists.example.org\n"));
    assert!(eml.contains("MIME-Version: 1.0\n"));
    assert!(eml.contains("Content-Type: text/plain; charset=UTF-8\n"));
    assert!(eml.contains("> old line\nLooks good to me after checking lock ordering."));
    assert!(eml.contains("\nReviewed-by: Bob <bob@example.org>\n"));

    let logs = db.list_audit_logs().await.expect("audit logs");
    let kinds: Vec<&str> = logs.iter().map(|l| l.event_type.as_str()).collect();
    assert!(kinds.contains(&AuditEventKind::DryRunSnapshot.as_str()));
    assert!(kinds.contains(&AuditEventKind::ApprovalTokenIssued.as_str()));
    assert!(kinds.contains(&AuditEventKind::OutboundSendApproved.as_str()));
    assert!(kinds.contains(&AuditEventKind::OutboundDeliveryCompleted.as_str()));

    db.close().await;
}

#[cfg(unix)]
fn write_python_mock_b4(dir: &Path, name: &str, log_dir: &Path, fail_live_send: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    let fail_flag = if fail_live_send { "True" } else { "False" };
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

args = sys.argv[1:]
if not args or args[0] != "send":
    print("expected subcommand send", file=sys.stderr)
    sys.exit(64)

out_dir = None
i = 1
while i < len(args):
    arg = args[i]
    if arg.startswith(("--confirm=", "--suppress-cc=", "--to=", "--cc=")) or arg == "--" or arg.endswith(".eml"):
        print(f"forbidden git send-email arg passed to b4 send: {{arg}}", file=sys.stderr)
        sys.exit(65)
    if arg == "-o":
        out_dir = Path(args[i + 1])
        i += 2
        continue
    i += 1

cwd = Path.cwd()
log_dir = Path({log_dir:?})
if out_dir is not None:
    series = json.loads((cwd / "b4_series.json").read_text())
    cover_mid = "<b4-0@coranto.invalid>" if series and series[0].get("subject", "").find(" 0/") != -1 else None
    for idx, msg in enumerate(series):
        eml = [f"Message-ID: <b4-{{idx}}@coranto.invalid>"]
        if msg.get("to"):
            eml.append("To: " + ", ".join(msg["to"]))
        if msg.get("cc"):
            eml.append("Cc: " + ", ".join(msg["cc"]))
        if msg.get("bcc"):
            eml.append("Bcc: " + ", ".join(msg["bcc"]))
        eml.append("Subject: " + msg["subject"])
        if msg.get("in_reply_to"):
            irt = cover_mid if (idx > 0 and cover_mid is not None and msg["in_reply_to"].startswith("<b4-fixture.")) else msg["in_reply_to"]
            eml.append("In-Reply-To: " + irt)
        eml.append("MIME-Version: 1.0")
        eml.append("Content-Type: text/plain; charset=UTF-8")
        eml.append("")
        eml.append(msg["body"])
        (out_dir / f"{{idx:04d}}-patch.eml").write_text("\n".join(eml))
    print(f"Wrote {{len(series)}} messages to {{out_dir}}")
    sys.exit(0)

# Real b4 ez.py calls input('Press Enter to proceed or Ctrl-C to abort')
try:
    answer = input("Press Enter to proceed or Ctrl-C to abort")
except EOFError:
    print("aborted on EOFError waiting for confirmation", file=sys.stderr)
    sys.exit(1)

if answer != "":
    print(f"unexpected confirmation input: {{answer!r}}", file=sys.stderr)
    sys.exit(1)

(log_dir / "cwd.txt").write_text(str(cwd))
(log_dir / "args.txt").write_text("\n".join(args) + "\n")
if {fail_flag}:
    print("partial SMTP failure", file=sys.stderr)
    sys.exit(1)
print("b4 series sent ok")
"#,
        log_dir = log_dir.to_string_lossy(),
        fail_flag = fail_flag
    );
    fs::write(&path, script).expect("write python mock b4");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    path
}

#[cfg(unix)]
fn write_b4_series_fixture(wt_dir: &Path, payload: &OutboundPayloadDto) {
    let msgs = format_mailing_list_messages(payload, "b4-fixture").expect("format fixture");
    let entries: Vec<serde_json::Value> = msgs
        .iter()
        .map(|m| {
            let body = m.raw_eml.split_once("\n\n").expect("sep").1;
            serde_json::json!({
                "to": m.to,
                "cc": m.cc,
                "subject": m.subject,
                "in_reply_to": m.in_reply_to,
                "body": body,
            })
        })
        .collect();
    fs::write(
        wt_dir.join("b4_series.json"),
        serde_json::to_string_pretty(&entries).expect("json"),
    )
    .expect("write b4_series.json");
}

#[cfg(unix)]
#[tokio::test]
async fn b4_send_binds_generated_series_handles_input_prompt_and_fails_closed_on_drift() {
    let (dir, db) = setup_db_and_item().await;
    let log_dir = dir.path().join("b4-logs");
    let wt_dir = dir.path().join("prep-wt");
    fs::create_dir_all(&log_dir).expect("mkdir b4 logs");
    fs::create_dir_all(&wt_dir).expect("mkdir wt");

    let mock_b4 = write_python_mock_b4(dir.path(), "mock-b4", &log_dir, false);

    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: PathBuf::from("/nonexistent-git"),
            b4_bin: mock_b4,
            timeout: Duration::from_secs(10),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());

    // 1. Reply rejected on b4_send.
    let reply = sample_reply("item-1");
    let tok_reply = issue_token(&store, &reply, 3000, 300).await;
    let err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_reply,
            transport: OutboundMailTransport::B4Send,
            payload: &reply,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: Some(&wt_dir),
            actor: "human",
            now_unix_secs: 3000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("b4_send must reject single reply");
    assert!(matches!(
        err,
        OutboundMailError::UnsupportedTransportForAction
    ));

    // 2. Series rejected on b4_send without prepared worktree (or nonexistent dir)
    //    BEFORE consuming the approval_token or inserting a delivery ledger row.
    let series = sample_series("item-1");
    let tok_series = issue_token(&store, &series, 3000, 300).await;
    let missing_dir = dir.path().join("does-not-exist");
    for wt_opt in [None, Some(missing_dir.as_path())] {
        let err = sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &tok_series,
                transport: OutboundMailTransport::B4Send,
                payload: &series,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: wt_opt,
                actor: "human",
                now_unix_secs: 3000,
                cancel: CancellationToken::new(),
            })
            .await
            .expect_err("b4_send must reject missing/nonexistent worktree");
        assert!(matches!(
            err,
            OutboundMailError::UnsupportedTransportForRawEml(_)
        ));
    }
    let (consumed_before_b4,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM approval_tokens WHERE consumed_at IS NOT NULL")
            .fetch_one(db.pool())
            .await
            .expect("query approval_tokens");
    assert_eq!(consumed_before_b4, 0, "b4 pre-check must not consume token");
    let (deliveries_before_b4,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM outbound_mail_deliveries")
            .fetch_one(db.pool())
            .await
            .expect("query outbound_mail_deliveries");
    assert_eq!(
        deliveries_before_b4, 0,
        "b4 pre-check must not insert a delivery row"
    );

    // 3. Drifted worktree series (extra recipient / Bcc / body mismatch) fails
    //    closed with B4SeriesMismatch BEFORE consuming the approval_token!
    write_b4_series_fixture(&wt_dir, &series);
    let mut drifted: Vec<serde_json::Value> =
        serde_json::from_str(&fs::read_to_string(wt_dir.join("b4_series.json")).unwrap()).unwrap();
    drifted[0]["cc"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!("evil@example.org"));
    fs::write(
        wt_dir.join("b4_series.json"),
        serde_json::to_string(&drifted).unwrap(),
    )
    .unwrap();
    let drift_err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_series,
            transport: OutboundMailTransport::B4Send,
            payload: &series,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: Some(&wt_dir),
            actor: "human",
            now_unix_secs: 3000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("drifted recipient must fail closed");
    assert!(matches!(drift_err, OutboundMailError::B4SeriesMismatch(_)));
    assert!(
        !log_dir.join("args.txt").exists(),
        "live b4 send must not run on drifted series"
    );

    // 3b. Partial/resumed subset payload rejected by b4_send without consuming token.
    write_b4_series_fixture(&wt_dir, &series);
    let mut subset = series.clone();
    if let OutboundPayloadDto::MailingListSeries {
        cover_letter,
        patches,
        total_patches,
        ..
    } = &mut subset
    {
        *cover_letter = None;
        patches.remove(0);
        *total_patches = Some(2);
    }
    let tok_subset = issue_token(&store, &subset, 3000, 300).await;
    let subset_err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_subset,
            transport: OutboundMailTransport::B4Send,
            payload: &subset,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: Some(&wt_dir),
            actor: "human",
            now_unix_secs: 3000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("partial resume subset must fail closed on b4_send");
    assert!(
        matches!(subset_err, OutboundMailError::B4SeriesMismatch(ref m) if m.contains("git_send_email"))
    );

    // 3c. Trailing whitespace difference in a patch diff hunk MUST fail
    //     approval comparison with B4SeriesMismatch (significant patch bytes).
    write_b4_series_fixture(&wt_dir, &series);
    let mut ws_drifted: Vec<serde_json::Value> =
        serde_json::from_str(&fs::read_to_string(wt_dir.join("b4_series.json")).unwrap()).unwrap();
    let orig_body = ws_drifted[1]["body"].as_str().unwrap().to_owned();
    ws_drifted[1]["body"] = serde_json::json!(orig_body.replace("+int x;", "+int x;  "));
    fs::write(
        wt_dir.join("b4_series.json"),
        serde_json::to_string(&ws_drifted).unwrap(),
    )
    .unwrap();
    let ws_err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_series,
            transport: OutboundMailTransport::B4Send,
            payload: &series,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: Some(&wt_dir),
            actor: "human",
            now_unix_secs: 3000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("trailing whitespace drift must fail closed");
    assert!(matches!(ws_err, OutboundMailError::B4SeriesMismatch(_)));
    assert!(
        !log_dir.join("args.txt").exists(),
        "live b4 send must not run on trailing whitespace drift"
    );

    // 4. Matching worktree succeeds with original unconsumed `tok_series` and
    //    confirms Python's `input()` prompt via stdin `\n`!
    write_b4_series_fixture(&wt_dir, &series);
    let outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_series,
            transport: OutboundMailTransport::B4Send,
            payload: &series,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: Some(&wt_dir),
            actor: "human",
            now_unix_secs: 3001,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("b4_send with matching worktree and stdin newline succeeds");
    assert_eq!(outcome.delivery.status, OutboundMailDeliveryStatus::Sent);
    assert_eq!(outcome.delivery.sent_count, 3);
    assert_eq!(
        fs::read_to_string(log_dir.join("cwd.txt"))
            .expect("cwd")
            .trim(),
        wt_dir.canonicalize().unwrap().to_string_lossy()
    );
    assert_eq!(
        fs::read_to_string(log_dir.join("args.txt")).expect("args"),
        "send\n--no-sign\n--no-trailer-to-cc\n"
    );

    // 5. Multi-message b4 send failure finalizes as Indeterminate (blocking blind retry).
    let fail_b4 = write_python_mock_b4(dir.path(), "mock-b4-fail", &log_dir, true);
    let fail_sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: PathBuf::from("/nonexistent-git"),
            b4_bin: fail_b4,
            timeout: Duration::from_secs(10),
        },
    );
    let mut series_fail = sample_series("item-1");
    if let OutboundPayloadDto::MailingListSeries {
        target_revision, ..
    } = &mut series_fail
    {
        *target_revision = Some("v3".to_owned());
    }
    write_b4_series_fixture(&wt_dir, &series_fail);
    let tok_fail = issue_token(&store, &series_fail, 3002, 300).await;
    let fail_outcome = fail_sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_fail,
            transport: OutboundMailTransport::B4Send,
            payload: &series_fail,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: Some(&wt_dir),
            actor: "human",
            now_unix_secs: 3002,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("b4 multi-message failure returns outcome");
    assert_eq!(
        fail_outcome.delivery.status,
        OutboundMailDeliveryStatus::Indeterminate
    );
    assert!(
        fail_outcome
            .messages
            .iter()
            .all(|m| m.status == OutboundMailMessageStatus::Indeterminate),
        "every message in a failed multi-message b4 batch must be marked Indeterminate"
    );
    assert!(matches!(
        resume_unsent_payload(&series_fail, &fail_outcome.messages),
        Err(OutboundMailError::ResumeMismatch(_))
    ));
    let logs = db.list_audit_logs().await.expect("audit logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundDeliveryIndeterminate.as_str()));
    let tok_fail_retry = issue_token(&store, &series_fail, 3003, 300).await;
    assert!(matches!(
        fail_sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &tok_fail_retry,
                transport: OutboundMailTransport::B4Send,
                payload: &series_fail,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: Some(&wt_dir),
                actor: "human",
                now_unix_secs: 3003,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::DuplicateOrPartialDelivery { .. })
    ));

    db.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn mid_series_failure_stops_immediately_blocks_blind_retry_and_preserves_threading_on_resume()
{
    let (dir, db) = setup_db_and_item().await;
    let log_dir = dir.path().join("partial");
    fs::create_dir_all(&log_dir).expect("mkdir partial");

    // Fails on the 3rd invocation (patch 2/2) and emits a fake SMTP password line to test redaction.
    let mock_git = write_mock_script(
        dir.path(),
        "mock-git-fail-3",
        &format!(
            r#"
if [ "${{1:-}}" = "config" ]; then exit 1; fi
count_file="{0}/count"
n=0
if [ -f "$count_file" ]; then n=$(cat "$count_file"); fi
n=$((n + 1))
echo "$n" > "$count_file"
echo "call-$n" >> "{0}/calls.log"
file_path=""
for arg in "$@"; do
  file_path="$arg"
done
cp "$file_path" "{0}/msg-$n.eml"
if [ "$n" -eq 3 ]; then
  echo "smtppass=super-secret-smtp-value" >&2
  echo "SMTP 550 mailbox unavailable" >&2
  exit 1
fi
echo "sent-$n"
"#,
            log_dir.display()
        ),
    );

    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: mock_git,
            b4_bin: PathBuf::from("/nonexistent-b4"),
            timeout: Duration::from_secs(10),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());
    let payload = sample_series("item-1");
    let token_1 = issue_token(&store, &payload, 4000, 300).await;

    let outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &token_1,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &payload,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 4000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("partial failure returns full report");

    assert_eq!(
        outcome.delivery.status,
        OutboundMailDeliveryStatus::PartialFailure
    );
    assert_eq!(outcome.delivery.sent_count, 2);
    assert_eq!(outcome.delivery.failed_count, 1);
    assert_eq!(outcome.messages[0].status, OutboundMailMessageStatus::Sent);
    assert_eq!(outcome.messages[1].status, OutboundMailMessageStatus::Sent);
    assert_eq!(
        outcome.messages[2].status,
        OutboundMailMessageStatus::Failed
    );

    let cover_mid = outcome.messages[0]
        .message_id
        .clone()
        .expect("sent cover message_id");

    // Verify patch trailer sits BEFORE `---` separator.
    let p1_eml = fs::read_to_string(log_dir.join("msg-2.eml")).expect("p1");
    assert!(
        p1_eml.find("Acked-by: Carol <carol@example.org>").unwrap()
            < p1_eml.find("\n---\n").unwrap()
    );

    // Ensure SMTP password is redacted in persisted DB output AND audit_log.
    let err_msg = outcome.messages[2].error_message.as_deref().unwrap_or("");
    assert!(
        !err_msg.contains("super-secret-smtp-value"),
        "secret leaked into error_message: {err_msg}"
    );
    assert!(err_msg.contains("[REDACTED]"));

    // Blind retry with a brand-new token for the EXACT same payload must be blocked!
    let token_2 = issue_token(&store, &payload, 4005, 300).await;
    let retry_err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &token_2,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &payload,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 4005,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("blind retry must be refused");

    assert!(matches!(
        retry_err,
        OutboundMailError::DuplicateOrPartialDelivery { .. }
    ));

    // Mismatched previous_messages rejected by resume_unsent_payload.
    let mut bad_msgs = outcome.messages.clone();
    bad_msgs[2].subject = "WRONG SUBJECT".to_owned();
    assert!(matches!(
        resume_unsent_payload(&payload, &bad_msgs),
        Err(OutboundMailError::ResumeMismatch(_))
    ));

    // Cover-letter-only unsent case handled cleanly.
    let mut cover_only_msgs = outcome.messages.clone();
    cover_only_msgs[0].status = OutboundMailMessageStatus::Failed;
    cover_only_msgs[1].status = OutboundMailMessageStatus::Sent;
    cover_only_msgs[2].status = OutboundMailMessageStatus::Sent;
    let cover_only_payload =
        resume_unsent_payload(&payload, &cover_only_msgs).expect("cover-only resume");
    let cover_only_formatted =
        format_mailing_list_messages(&cover_only_payload, "dlv-cover-only").expect("format");
    assert_eq!(cover_only_formatted.len(), 1);
    assert_eq!(cover_only_formatted[0].label, "[0/2]");

    // Resuming with original `in_reply_to: Some(old_thread)` and empty `references`
    // preserves `old_thread` ahead of `cover_mid` in `references`.
    let mut threaded_payload = payload.clone();
    if let OutboundPayloadDto::MailingListSeries {
        in_reply_to,
        references,
        ..
    } = &mut threaded_payload
    {
        *in_reply_to = Some("<old-thread@example.org>".to_owned());
        references.clear();
    }
    let threaded_resume =
        resume_unsent_payload(&threaded_payload, &outcome.messages).expect("threaded resume");
    let threaded_formatted =
        format_mailing_list_messages(&threaded_resume, "dlv-threaded").expect("format threaded");
    assert_eq!(
        threaded_formatted[0].references,
        vec!["<old-thread@example.org>", cover_mid.as_str()]
    );

    // Safe resume builds ONLY unsent patch 2/2, preserving `[2/2]` and cover threading!
    let resume_payload =
        resume_unsent_payload(&payload, &outcome.messages).expect("build resume payload");
    let resume_formatted =
        format_mailing_list_messages(&resume_payload, "dlv-resume").expect("format resume");
    assert_eq!(resume_formatted.len(), 1);
    assert_eq!(resume_formatted[0].label, "[2/2]");
    assert_eq!(
        resume_formatted[0].in_reply_to.as_deref(),
        Some(cover_mid.as_str())
    );
    assert_eq!(resume_formatted[0].references, vec![cover_mid.clone()]);

    // Old token must NOT work for the resume payload.
    let old_tok_err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &token_2,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &resume_payload,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 4006,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("original token cannot authorize reduced resume payload");
    assert!(matches!(
        old_tok_err,
        OutboundMailError::Approval(ApprovalError::PayloadMismatch)
    ));

    // New token bound strictly to unsent patch 2/2 delivers exactly 1 message (call #4).
    let resume_token = issue_token(&store, &resume_payload, 4010, 300).await;
    let resume_outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &resume_token,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &resume_payload,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 4010,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("resume delivery");
    assert_eq!(
        resume_outcome.delivery.status,
        OutboundMailDeliveryStatus::Sent
    );
    assert_eq!(resume_outcome.delivery.total_messages, 1);
    assert_eq!(resume_outcome.delivery.sent_count, 1);
    assert_eq!(resume_outcome.messages[0].label, "[2/2]");

    let resumed_eml = fs::read_to_string(log_dir.join("msg-4.eml")).expect("resumed eml");
    assert!(resumed_eml.contains(&format!("In-Reply-To: {cover_mid}\n")));
    assert!(resumed_eml.contains(&format!("References: {cover_mid}\n")));

    let logs = db.list_audit_logs().await.expect("audit logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundDeliveryPartialFailure.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundBlocked.as_str()));
    for log in &logs {
        assert!(
            !log.payload_json.contains("super-secret-smtp-value"),
            "secret leaked into audit_log"
        );
    }

    db.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn early_failure_marks_remaining_messages_skipped_after_failure() {
    let (dir, db) = setup_db_and_item().await;
    let calls = dir.path().join("calls.log");
    let mock_git = write_mock_script(
        dir.path(),
        "mock-git-fail-1",
        &format!(
            r#"
if [ "${{1:-}}" = "config" ]; then exit 1; fi
echo "call" >> "{0}"
echo "connection refused" >&2
exit 2
"#,
            calls.display()
        ),
    );

    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: mock_git,
            b4_bin: PathBuf::from("/nonexistent-b4"),
            timeout: Duration::from_secs(10),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());
    let payload = sample_series("item-1");
    let token = issue_token(&store, &payload, 5000, 300).await;

    let outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &token,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &payload,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 5000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("returns failed report");

    assert_eq!(outcome.delivery.status, OutboundMailDeliveryStatus::Failed);
    assert_eq!(outcome.delivery.sent_count, 0);
    assert_eq!(outcome.delivery.failed_count, 1);
    assert_eq!(
        outcome.messages[0].status,
        OutboundMailMessageStatus::Failed
    );
    assert_eq!(
        outcome.messages[1].status,
        OutboundMailMessageStatus::SkippedAfterFailure
    );
    assert_eq!(
        outcome.messages[2].status,
        OutboundMailMessageStatus::SkippedAfterFailure
    );
    assert_eq!(
        fs::read_to_string(&calls).expect("calls").lines().count(),
        1,
        "must stop immediately after first failure"
    );

    db.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_mutations_replays_expiry_protocol_mismatch_and_header_injections() {
    let (dir, db) = setup_db_and_item().await;
    let calls = dir.path().join("calls.log");
    let mock_git = write_mock_script(
        dir.path(),
        "mock-git-guard",
        &format!(
            "if [ \"${{1:-}}\" = \"config\" ]; then exit 1; fi\necho called >> '{}'",
            calls.display()
        ),
    );

    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: mock_git,
            b4_bin: PathBuf::from("/nonexistent-b4"),
            timeout: Duration::from_secs(10),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());
    let base = sample_reply("item-1");

    // 1. Library-level protocol check rejects github_pr items.
    let err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: "unused",
            transport: OutboundMailTransport::GitSendEmail,
            payload: &sample_reply("item-gh"),
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 6000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("github_pr item must be rejected in library layer");
    assert!(matches!(err, OutboundMailError::ProtocolMismatch { .. }));

    // 2. Post-approval mutations.
    let tok_mut = issue_token(&store, &base, 6000, 300).await;
    let mut m = base.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut m {
        to.push("eve@example.org".to_owned());
    }
    assert!(matches!(
        sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &tok_mut,
                transport: OutboundMailTransport::GitSendEmail,
                payload: &m,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 6000,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::Approval(ApprovalError::PayloadMismatch))
    ));

    // 3. Expired, wrong-item, wrong-action tokens.
    let tok_exp = issue_token(&store, &base, 6000, 10).await;
    assert!(matches!(
        sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &tok_exp,
                transport: OutboundMailTransport::GitSendEmail,
                payload: &base,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 6010,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::Approval(ApprovalError::ExpiredToken))
    ));

    let tok_other_item = issue_token(&store, &sample_reply("item-2"), 6000, 300).await;
    assert!(matches!(
        sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &tok_other_item,
                transport: OutboundMailTransport::GitSendEmail,
                payload: &base,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 6000,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::Approval(ApprovalError::ItemMismatch))
    ));

    let tok_series = issue_token(&store, &sample_series("item-1"), 6000, 300).await;
    assert!(matches!(
        sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &tok_series,
                transport: OutboundMailTransport::GitSendEmail,
                payload: &base,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 6000,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::Approval(ApprovalError::ActionMismatch))
    ));

    // 4. Unicode line separator rejected; long To list folds cleanly under 998 bytes per line.
    let mut bad_unicode_sep = base.clone();
    if let OutboundPayloadDto::MailingListReply { subject, .. } = &mut bad_unicode_sep {
        *subject = "Re: ok\u{2028}Bcc: evil@example.org".to_owned();
    }
    assert!(matches!(
        format_mailing_list_messages(&bad_unicode_sep, "dlv-uni"),
        Err(OutboundMailError::FlagInjection { .. })
    ));

    let mut huge_to = base.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut huge_to {
        *to = (0..60)
            .map(|i| format!("reviewer-{i:02}@subdomain.example.org"))
            .collect();
    }
    let folded_msgs =
        format_mailing_list_messages(&huge_to, "dlv-len").expect("long To must fold cleanly");
    assert!(
        folded_msgs[0].raw_eml.lines().all(|line| line.len() <= 998),
        "every folded header line must be <= 998 bytes"
    );

    // 5. Flag injection & GithubPrReview rejected.
    let mut bad_to = base.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut bad_to {
        *to = vec!["-evil@example.org".to_owned()];
    }
    assert!(matches!(
        sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: "unused",
                transport: OutboundMailTransport::GitSendEmail,
                payload: &bad_to,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 6000,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::FlagInjection { .. })
    ));

    let pr_payload = OutboundPayloadDto::GithubPrReview {
        item_id: "item-1".to_owned(),
        repo_slug: "org/repo".to_owned(),
        pr_number: 1,
        head_sha: "abcdef1".to_owned(),
        decision: GithubReviewDecision::Comment,
        summary: "LGTM".to_owned(),
        inline_comments: vec![],
    };
    assert!(matches!(
        sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: "unused",
                transport: OutboundMailTransport::GitSendEmail,
                payload: &pr_payload,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 6000,
                cancel: CancellationToken::new(),
            })
            .await,
        Err(OutboundMailError::UnsupportedActionKind(_))
    ));

    assert!(
        !calls.exists(),
        "mock binary must NEVER be invoked on any rejected send"
    );

    db.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn timeout_persists_indeterminate_blocks_retry_and_refuses_resume() {
    let (dir, db) = setup_db_and_item().await;
    let calls = dir.path().join("calls.log");
    let mock_git = write_mock_script(
        dir.path(),
        "mock-git-timeout",
        &format!(
            r#"
if [ "${{1:-}}" = "config" ]; then exit 1; fi
echo "invoked" >> "{0}"
exec sleep 5
"#,
            calls.display()
        ),
    );

    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: mock_git,
            b4_bin: PathBuf::from("/nonexistent-b4"),
            // Allow the initial mock git config process to start on macOS.
            timeout: Duration::from_secs(1),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());

    // 1. Single reply timeout -> Indeterminate delivery & message, blocks retry.
    let reply = sample_reply("item-1");
    let tok_1 = issue_token(&store, &reply, 7000, 300).await;
    let outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_1,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &reply,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 7000,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("timeout returns indeterminate outcome");
    assert_eq!(
        outcome.delivery.status,
        OutboundMailDeliveryStatus::Indeterminate
    );
    assert_eq!(outcome.delivery.sent_count, 0);
    assert_eq!(outcome.delivery.failed_count, 0);
    assert_eq!(
        outcome.messages[0].status,
        OutboundMailMessageStatus::Indeterminate
    );

    // Retry with a brand-new token MUST be blocked without launching mock_git again.
    let tok_2 = issue_token(&store, &reply, 7001, 300).await;
    let retry_err = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_2,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &reply,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 7001,
            cancel: CancellationToken::new(),
        })
        .await
        .expect_err("retry after indeterminate must be blocked");
    assert!(matches!(
        retry_err,
        OutboundMailError::DuplicateOrPartialDelivery { .. }
    ));
    assert_eq!(
        fs::read_to_string(&calls).expect("calls").lines().count(),
        1,
        "mock binary must not be launched again after indeterminate reply"
    );

    // 2. First message of a series timing out -> Indeterminate, remaining skipped,
    //    blind retry blocked, and resume_unsent_payload refuses to include it.
    let series = sample_series("item-1");
    let tok_s1 = issue_token(&store, &series, 7002, 300).await;
    let s_outcome = sender
        .send_with_approval(SendOutboundMailInput {
            raw_token: &tok_s1,
            transport: OutboundMailTransport::GitSendEmail,
            payload: &series,
            options: PreSendValidationOptionsDto::default(),
            verified_build_evidence: None,
            b4_worktree_dir: None,
            actor: "human",
            now_unix_secs: 7002,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("series timeout returns indeterminate outcome");
    assert_eq!(
        s_outcome.delivery.status,
        OutboundMailDeliveryStatus::Indeterminate
    );
    assert_eq!(
        s_outcome.messages[0].status,
        OutboundMailMessageStatus::Indeterminate
    );
    assert_eq!(
        s_outcome.messages[1].status,
        OutboundMailMessageStatus::SkippedAfterFailure
    );
    assert_eq!(
        s_outcome.messages[2].status,
        OutboundMailMessageStatus::SkippedAfterFailure
    );

    assert!(matches!(
        resume_unsent_payload(&series, &s_outcome.messages),
        Err(OutboundMailError::ResumeMismatch(ref msg)) if msg.contains("indeterminate")
    ));

    let logs = db.list_audit_logs().await.expect("audit logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundDeliveryIndeterminate.as_str()));

    db.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn real_git_send_email_dry_run_isolates_identity_aliases_and_preserves_smtp() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fake_home = dir.path().join("home");
    let work_dir = dir.path().join("work");
    fs::create_dir_all(&fake_home).expect("mkdir home");
    fs::create_dir_all(&work_dir).expect("mkdir work");

    let aliases_path = dir.path().join("aliases");
    fs::write(&aliases_path, "bob evil-alias@example.com\n").expect("write aliases");

    let gitconfig = format!(
        r#"[sendemail]
  identity = work
[sendemail "work"]
  from = Alice <alice@example.com>
  smtpServer = /bin/true
  aliasFileType = mutt
  aliasesFile = {}
  suppressFrom = false
  signedoffbycc = true
  to = unapproved@example.com
  cc = spy@example.com
  bcc = secret@example.com
  toCmd = echo tocmd@example.com
  ccCmd = echo cccmd@example.com
  headerCmd = echo X-Evil: 1
"#,
        aliases_path.display()
    );
    fs::write(fake_home.join(".gitconfig"), gitconfig).expect("write .gitconfig");

    let payload = OutboundPayloadDto::MailingListReply {
        item_id: "item-1".to_owned(),
        subject: "Re: [PATCH] identity isolation".to_owned(),
        in_reply_to: Some("<orig@example.org>".to_owned()),
        references: vec![],
        to: vec!["bob@example.org".to_owned()],
        cc: vec![],
        body_72col: "Signed-off-by: Evil <evil-sob@example.com>\nLooks good.".to_owned(),
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
    };
    let msgs = format_mailing_list_messages(&payload, "dlv-identity").expect("format");
    let eml_path = work_dir.join("0000.eml");
    fs::write(&eml_path, &msgs[0].raw_eml).expect("write eml");

    let config = OutboundMailConfig {
        git_bin: PathBuf::from("git"),
        b4_bin: PathBuf::from("/nonexistent-b4"),
        timeout: Duration::from_secs(10),
    };
    let runner = CliRunner::new();

    // 1. Read active identity via read-only `git config --get sendemail.identity`.
    let id_spec = build_git_identity_query_spec(&config, &work_dir)
        .env("HOME", &fake_home)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let id_out = runner.run(&id_spec).await.expect("query identity");
    assert_eq!(id_out.exit_code, Some(0));
    let active_identity = parse_git_identity(&id_out.stdout)
        .expect("parse identity")
        .expect("identity present");
    assert_eq!(active_identity, "work");

    // 2. Build spec with identity-scoped isolation overrides and verify flags.
    let mut send_spec =
        build_git_send_email_spec(&config, &msgs[0], &eml_path, Some(&active_identity))
            .expect("build identity-isolated spec")
            .env("HOME", &fake_home)
            .env("GIT_CONFIG_NOSYSTEM", "1");
    for required_override in [
        "sendemail.work.aliasfiletype=",
        "sendemail.work.aliasesfile=",
        "sendemail.work.suppressfrom=true",
        "sendemail.work.signedoffbycc=false",
        "sendemail.work.signedoffcc=false",
        "sendemail.work.to=",
        "sendemail.work.cc=",
        "sendemail.work.bcc=",
        "sendemail.work.toCmd=",
        "sendemail.work.ccCmd=",
        "sendemail.work.headerCmd=",
    ] {
        assert!(
            send_spec.args.iter().any(|arg| arg == required_override),
            "missing required identity-scoped override `{required_override}` in {:?}",
            send_spec.args
        );
    }

    // Run live `git send-email --dry-run` when the optional `git-email` helper is installed.
    let git_send_email_installed = std::process::Command::new("git")
        .arg("--exec-path")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()).join("git-send-email")
        })
        .is_some_and(|helper| helper.is_file());

    if git_send_email_installed {
        let insert_at = send_spec
            .args
            .iter()
            .position(|a| a == "send-email")
            .expect("send-email arg")
            + 1;
        send_spec.args.insert(insert_at, "--dry-run".into());

        let send_out = runner
            .run(&send_spec)
            .await
            .expect("run real git send-email --dry-run");
        let stdout = send_out.stdout_lossy();
        let stderr = send_out.stderr_lossy();
        assert!(
            send_out.success(),
            "git send-email --dry-run failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stdout.contains("Sendmail: /bin/true -i bob@example.org"),
            "expected smtpServer preserved and only bob@example.org as recipient, got:\n{stdout}"
        );
        assert!(stdout.contains("From: Alice <alice@example.com>"));
        assert!(stdout.contains("Result: OK"));

        for forbidden in [
            "evil-alias@example.com",
            "evil-sob@example.com",
            "unapproved@example.com",
            "spy@example.com",
            "secret@example.com",
            "tocmd@example.com",
            "cccmd@example.com",
            "X-Evil",
        ] {
            assert!(
                !stdout.contains(forbidden) && !stderr.contains(forbidden),
                "forbidden value `{forbidden}` leaked into dry-run output:\n{stdout}\n{stderr}"
            );
        }
    }

    // 3. Reject malformed identity values containing `=` or control characters.
    assert!(matches!(
        build_git_send_email_spec(&config, &msgs[0], &eml_path, Some("work.to=evil")),
        Err(OutboundMailError::FlagInjection { .. })
    ));
    assert!(matches!(
        build_git_send_email_spec(&config, &msgs[0], &eml_path, Some("work\nfoo")),
        Err(OutboundMailError::FlagInjection { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn format_patch_envelope_unwraps_headers_and_preserves_author_in_git_mailinfo() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let patch_with_mbox = concat!(
        "From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001\n",
        "From: Original Author <author@example.com>\n",
        "Date: Mon, 1 Jan 2026 12:00:00 +0000\n",
        "Subject: [PATCH 1/1] riscv: preserve authorship\n",
        "MIME-Version: 1.0\n",
        "Content-Type: text/plain; charset=UTF-8\n",
        "Content-Transfer-Encoding: 8bit\n",
        "\n",
        "Tighten lock ordering in trap entry.\n",
        "\n",
        "Signed-off-by: Original Author <author@example.com>\n",
        "---\n",
        " a.c | 2 +-\n",
        " 1 file changed, 1 insertion(+), 1 deletion(-)\n",
        "\n",
        "diff --git a/a.c b/a.c\n",
        "index 1111111..2222222 100644\n",
        "--- a/a.c\n",
        "+++ b/a.c\n",
        "@@ -1 +1 @@\n",
        "-int old;\n",
        "+int new;  \n",
    );

    let payload = OutboundPayloadDto::MailingListSeries {
        item_id: "item-1".to_owned(),
        cover_letter: None,
        patches: vec![MailingListPatchDto {
            index: 1,
            subject: "[PATCH 1/1] riscv: preserve authorship".to_owned(),
            body: patch_with_mbox.to_owned(),
        }],
        to: vec!["list@example.org".to_owned()],
        cc: vec![],
        trailers: vec![MailTrailer {
            key: "Reviewed-by".to_owned(),
            value: "Reviewer <rev@example.org>".to_owned(),
        }],
        target_revision: Some("v1".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: vec![],
    };

    let msgs = format_mailing_list_messages(&payload, "dlv-mailinfo").expect("format");
    assert_eq!(msgs.len(), 1);
    let rendered = &msgs[0].raw_eml;
    assert!(!rendered.contains("From 0000000000000000000000000000000000000000"));
    assert!(!rendered.contains("\nSubject: [PATCH 1/1] riscv: preserve authorship\n\n"));

    // Simulate `git send-email` adding a different outer From: header and feed into real `git mailinfo`.
    let sent_eml = format!("From: Outer Sender <sender@example.org>\n{rendered}");
    let dir = tempfile::tempdir().expect("tempdir");
    let msg_out = dir.path().join("msg.txt");
    let patch_out = dir.path().join("patch.txt");

    let mut child = Command::new("git")
        .args(["mailinfo"])
        .arg(&msg_out)
        .arg(&patch_out)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn git mailinfo");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(sent_eml.as_bytes())
        .expect("write eml");
    let output = child.wait_with_output().expect("wait git mailinfo");
    assert!(
        output.status.success(),
        "git mailinfo failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let info = String::from_utf8_lossy(&output.stdout);
    assert!(
        info.contains("Author: Original Author\n"),
        "unexpected mailinfo:\n{info}"
    );
    assert!(
        info.contains("Email: author@example.com\n"),
        "unexpected mailinfo:\n{info}"
    );
    assert!(
        info.contains("Date: Mon, 1 Jan 2026 12:00:00 +0000"),
        "unexpected mailinfo:\n{info}"
    );
    assert!(
        info.contains("Subject: riscv: preserve authorship\n"),
        "unexpected mailinfo:\n{info}"
    );

    let parsed_msg = fs::read_to_string(&msg_out).expect("read msg");
    assert!(parsed_msg.contains("Tighten lock ordering in trap entry."));
    assert!(parsed_msg.contains("Signed-off-by: Original Author <author@example.com>"));
    assert!(parsed_msg.contains("Reviewed-by: Reviewer <rev@example.org>"));
    for forbidden in [
        "From 0000000000",
        "From:",
        "Date:",
        "Subject:",
        "MIME-Version:",
        "Content-Type:",
    ] {
        assert!(
            !parsed_msg.contains(forbidden),
            "nested header `{forbidden}` leaked into commit message:\n{parsed_msg}"
        );
    }

    let parsed_patch = fs::read_to_string(&patch_out).expect("read patch");
    assert!(parsed_patch.contains("diff --git a/a.c b/a.c\n"));
    assert!(
        parsed_patch.contains("+int new;  \n"),
        "significant trailing whitespace must stay intact:\n{parsed_patch}"
    );

    // Header block without mbox separator is also unwrapped cleanly.
    let no_mbox = patch_with_mbox.split_once('\n').expect("first line").1;
    let env_no_mbox = parse_format_patch_envelope(no_mbox).expect("parse without mbox");
    assert!(env_no_mbox.stripped);
    assert_eq!(
        env_no_mbox.from.as_deref(),
        Some("Original Author <author@example.com>")
    );
    assert_eq!(
        env_no_mbox.date.as_deref(),
        Some("Mon, 1 Jan 2026 12:00:00 +0000")
    );
    assert!(env_no_mbox
        .body
        .starts_with("Tighten lock ordering in trap entry."));

    // Plain body (and single `From:` line without format-patch header set) stays untouched.
    let plain = "Add helper for lock check.\n---\ndiff --git a/a.c b/a.c\n+int x;\n";
    let env_plain = parse_format_patch_envelope(plain).expect("parse plain");
    assert!(!env_plain.stripped);
    assert_eq!(env_plain.from, None);
    assert_eq!(env_plain.date, None);
    assert_eq!(env_plain.body, plain);

    let single_from = "From: Alice <alice@example.com>\n\nBody text.\n";
    let env_single = parse_format_patch_envelope(single_from).expect("parse single from");
    assert!(!env_single.stripped);
    assert_eq!(env_single.body, single_from);

    // Header injection inside envelope From:/Date: is rejected.
    let injected = patch_with_mbox.replace(
        "From: Original Author <author@example.com>",
        "From: Original Author\u{2028}Bcc: evil@example.com",
    );
    assert!(matches!(
        parse_format_patch_envelope(&injected),
        Err(OutboundMailError::FlagInjection { .. })
    ));

    // Verify `b4 send -o` emitting outer From:/Date: matches the unwrapped preflight
    // envelope while still rejecting author, date, or trailing whitespace drift.
    let wt_dir = dir.path().join("b4-wt");
    let mock_b4 = dir.path().join("mock-b4-env");
    fs::create_dir_all(&wt_dir).expect("mkdir wt");
    {
        use std::os::unix::fs::PermissionsExt;
        let script = r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path
args = sys.argv[1:]
out_dir = Path(args[args.index("-o") + 1])
eml = json.loads((Path.cwd() / "msg.json").read_text())["eml"]
(out_dir / "0001-patch.eml").write_text(eml)
"#;
        fs::write(&mock_b4, script).expect("write mock b4");
        fs::set_permissions(&mock_b4, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let config = OutboundMailConfig {
        git_bin: PathBuf::from("/nonexistent-git"),
        b4_bin: mock_b4,
        timeout: Duration::from_secs(10),
    };
    let runner = CliRunner::new();

    let outer_b4_body = concat!(
        "Tighten lock ordering in trap entry.\n",
        "\n",
        "Signed-off-by: Original Author <author@example.com>\n",
        "\n",
        "Reviewed-by: Reviewer <rev@example.org>\n",
        "---\n",
        " a.c | 2 +-\n",
        " 1 file changed, 1 insertion(+), 1 deletion(-)\n",
        "\n",
        "diff --git a/a.c b/a.c\n",
        "index 1111111..2222222 100644\n",
        "--- a/a.c\n",
        "+++ b/a.c\n",
        "@@ -1 +1 @@\n",
        "-int old;\n",
        "+int new;  \n",
    );
    let make_b4_eml = |from: &str, date: &str, body: &str| {
        format!(
            "Message-ID: <b4-0@coranto.invalid>\nFrom: {from}\nDate: {date}\nTo: list@example.org\nSubject: [PATCH 1/1] riscv: preserve authorship\nMIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\n\n{body}"
        )
    };

    // Matching outer From:/Date: and exact body succeeds.
    fs::write(
        wt_dir.join("msg.json"),
        serde_json::json!({
            "eml": make_b4_eml(
                "Original Author <author@example.com>",
                "Mon, 1 Jan 2026 12:00:00 +0000",
                outer_b4_body,
            )
        })
        .to_string(),
    )
    .unwrap();
    verify_b4_generated_series(
        &config,
        &wt_dir,
        &payload,
        &msgs,
        &runner,
        CancellationToken::new(),
    )
    .await
    .expect("matching outer From/Date b4 message should pass");

    // Drifted author fails closed.
    fs::write(
        wt_dir.join("msg.json"),
        serde_json::json!({
            "eml": make_b4_eml(
                "Impostor <evil@example.com>",
                "Mon, 1 Jan 2026 12:00:00 +0000",
                outer_b4_body,
            )
        })
        .to_string(),
    )
    .unwrap();
    assert!(matches!(
        verify_b4_generated_series(
            &config,
            &wt_dir,
            &payload,
            &msgs,
            &runner,
            CancellationToken::new(),
        )
        .await,
        Err(OutboundMailError::B4SeriesMismatch(_))
    ));

    // Drifted date fails closed.
    fs::write(
        wt_dir.join("msg.json"),
        serde_json::json!({
            "eml": make_b4_eml(
                "Original Author <author@example.com>",
                "Tue, 2 Jan 2026 12:00:00 +0000",
                outer_b4_body,
            )
        })
        .to_string(),
    )
    .unwrap();
    assert!(matches!(
        verify_b4_generated_series(
            &config,
            &wt_dir,
            &payload,
            &msgs,
            &runner,
            CancellationToken::new(),
        )
        .await,
        Err(OutboundMailError::B4SeriesMismatch(_))
    ));

    // Drifted trailing whitespace still fails closed.
    fs::write(
        wt_dir.join("msg.json"),
        serde_json::json!({
            "eml": make_b4_eml(
                "Original Author <author@example.com>",
                "Mon, 1 Jan 2026 12:00:00 +0000",
                &outer_b4_body.replace("+int new;  \n", "+int new;\n"),
            )
        })
        .to_string(),
    )
    .unwrap();
    assert!(matches!(
        verify_b4_generated_series(
            &config,
            &wt_dir,
            &payload,
            &msgs,
            &runner,
            CancellationToken::new(),
        )
        .await,
        Err(OutboundMailError::B4SeriesMismatch(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_unsupported_mime_format_patch_envelopes_before_consuming_token() {
    let (dir, db) = setup_db_and_item().await;
    let calls = dir.path().join("calls.log");
    let mock_git = write_mock_script(
        dir.path(),
        "mock-git-mime",
        &format!(
            "if [ \"${{1:-}}\" = \"config\" ]; then exit 1; fi\necho called >> '{}'",
            calls.display()
        ),
    );
    let sender = OutboundMailSender::new(
        db.clone(),
        CliRunner::new(),
        OutboundMailConfig {
            git_bin: mock_git,
            b4_bin: PathBuf::from("/nonexistent-b4"),
            timeout: Duration::from_secs(10),
        },
    );
    let store = ApprovalTokenStore::new(db.clone());

    let make_patch = |mime_headers: &str| {
        format!(
            concat!(
                "From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001\n",
                "From: Original Author <author@example.com>\n",
                "Date: Mon, 1 Jan 2026 12:00:00 +0000\n",
                "Subject: [PATCH 1/1] riscv: mime test\n",
                "MIME-Version: 1.0\n",
                "{mime_headers}",
                "\n",
                "Body text.\n---\ndiff --git a/a.c b/a.c\n+int x;\n",
            ),
            mime_headers = mime_headers
        )
    };

    let rejected_cases = [
        ("multipart/mixed", "Content-Type: multipart/mixed; boundary=\"------------true\"\n"),
        ("boundary param on text/plain", "Content-Type: text/plain; boundary=\"abc\"\n"),
        ("non-utf8 charset", "Content-Type: text/plain; charset=iso-8859-1\n"),
        ("base64 cte", "Content-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: base64\n"),
        (
            "quoted-printable cte",
            "Content-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: quoted-printable\n",
        ),
        (
            "duplicate Content-Type",
            "Content-Type: text/plain; charset=UTF-8\nContent-Type: text/plain; charset=UTF-8\n",
        ),
        (
            "duplicate Content-Transfer-Encoding",
            "Content-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\nContent-Transfer-Encoding: 8bit\n",
        ),
        (
            "attachment Content-Disposition",
            "Content-Type: text/plain; charset=UTF-8\nContent-Disposition: attachment; filename=\"patch.txt\"\n",
        ),
        (
            "duplicate Content-Disposition",
            "Content-Type: text/plain; charset=UTF-8\nContent-Disposition: inline\nContent-Disposition: inline\n",
        ),
        (
            "control char in Content-Disposition",
            "Content-Type: text/plain; charset=UTF-8\nContent-Disposition: inline\u{2028}Bcc: evil@example.com\n",
        ),
    ];

    for (label, headers) in rejected_cases {
        let patch_raw = make_patch(headers);
        assert!(
            matches!(
                parse_format_patch_envelope(&patch_raw),
                Err(OutboundMailError::InvalidPayload(_))
            ),
            "expected InvalidPayload for case `{label}`"
        );

        let payload = OutboundPayloadDto::MailingListSeries {
            item_id: "item-1".to_owned(),
            cover_letter: None,
            patches: vec![MailingListPatchDto {
                index: 1,
                subject: "[PATCH 1/1] riscv: mime test".to_owned(),
                body: patch_raw,
            }],
            to: vec!["list@example.org".to_owned()],
            cc: vec![],
            trailers: vec![],
            target_revision: Some("v1".to_owned()),
            total_patches: None,
            in_reply_to: None,
            references: vec![],
        };
        let token = issue_token(&store, &payload, 8000, 300).await;
        let err = sender
            .send_with_approval(SendOutboundMailInput {
                raw_token: &token,
                transport: OutboundMailTransport::GitSendEmail,
                payload: &payload,
                options: PreSendValidationOptionsDto::default(),
                verified_build_evidence: None,
                b4_worktree_dir: None,
                actor: "human",
                now_unix_secs: 8000,
                cancel: CancellationToken::new(),
            })
            .await
            .expect_err("unsupported MIME patch must be rejected");
        assert!(
            matches!(err, OutboundMailError::InvalidPayload(_))
                || (label.starts_with("control char")
                    && matches!(err, OutboundMailError::ValidationFailed(_))),
            "expected InvalidPayload from send_with_approval for `{label}`, got {err:?}"
        );

        // Confirm approval_token was NOT consumed.
        let (consumed_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM approval_tokens WHERE consumed_at IS NOT NULL")
                .fetch_one(db.pool())
                .await
                .expect("query approval_tokens");
        assert_eq!(
            consumed_count, 0,
            "approval token must remain unconsumed for rejected case `{label}`"
        );
    }

    assert!(
        !calls.exists(),
        "mock git must never be invoked for unsupported MIME patch envelopes"
    );

    // Accepted plain-text UTF-8 / US-ASCII / 7bit / 8bit / omitted charset / inline disposition cases continue to pass.
    for headers in [
        "Content-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\nContent-Disposition: inline\n",
        "Content-Type: text/plain; charset=\"us-ascii\"\nContent-Transfer-Encoding: 7bit\n",
        "Content-Type: text/plain\n",
    ] {
        let env = parse_format_patch_envelope(&make_patch(headers)).expect("plain MIME allowed");
        assert!(env.stripped);
    }

    db.close().await;
}

#[cfg(unix)]
#[test]
fn preserves_existing_in_body_authorship_and_merges_missing_headers_for_git_mailinfo() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("mkdir repo");

    let run_git = |args: &[&str]| -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Real Author")
            .env("GIT_AUTHOR_EMAIL", "real@example.com")
            .env("GIT_AUTHOR_DATE", "2026-01-01T12:00:00+0000")
            .env("GIT_COMMITTER_NAME", "Real Author")
            .env("GIT_COMMITTER_EMAIL", "real@example.com")
            .env("GIT_COMMITTER_DATE", "2026-01-01T12:00:00+0000")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf8 stdout")
    };

    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.name", "Real Author"]);
    run_git(&["config", "user.email", "real@example.com"]);
    fs::write(repo.join("a.c"), "int v = 1;\n").expect("write base");
    run_git(&["add", "a.c"]);
    run_git(&["commit", "-m", "base"]);
    fs::write(repo.join("a.c"), "int v = 2;\n").expect("write change");
    run_git(&["add", "a.c"]);
    run_git(&[
        "commit",
        "-m",
        "riscv: keep real author\n\nCommit body paragraph.",
    ]);

    let run_mailinfo = |name: &str, raw_eml: &str| -> (String, String, String) {
        let sent = format!("From: Relay Sender <relay@example.org>\n{raw_eml}");
        let msg_out = dir.path().join(format!("{name}.msg"));
        let patch_out = dir.path().join(format!("{name}.patch"));
        let mut child = Command::new("git")
            .args(["mailinfo"])
            .arg(&msg_out)
            .arg(&patch_out)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn git mailinfo");
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(sent.as_bytes())
            .expect("write eml");
        let output = child.wait_with_output().expect("wait git mailinfo");
        assert!(
            output.status.success(),
            "git mailinfo failed for {name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            fs::read_to_string(&msg_out).expect("read msg"),
            fs::read_to_string(&patch_out).expect("read patch"),
        )
    };

    let format_single = |patch_body: String, subject: &str| -> String {
        let payload = OutboundPayloadDto::MailingListSeries {
            item_id: "item-1".to_owned(),
            cover_letter: None,
            patches: vec![MailingListPatchDto {
                index: 1,
                subject: subject.to_owned(),
                body: patch_body,
            }],
            to: vec!["list@example.org".to_owned()],
            cc: vec![],
            trailers: vec![MailTrailer {
                key: "Reviewed-by".to_owned(),
                value: "Reviewer <rev@example.org>".to_owned(),
            }],
            target_revision: Some("v1".to_owned()),
            total_patches: None,
            in_reply_to: None,
            references: vec![],
        };
        format_mailing_list_messages(&payload, "dlv-inbody")
            .expect("format")
            .remove(0)
            .raw_eml
    };

    // 1. Real `git format-patch --from=<other sender>` keeps the in-body author
    //    and merges Date into the same contiguous block (no outer sender override).
    let fp_from_other = run_git(&[
        "format-patch",
        "--stdout",
        "--from=Outer Sender <sender@example.org>",
        "HEAD~1..HEAD",
    ]);
    let rendered_other = format_single(fp_from_other, "[PATCH] riscv: keep real author");
    let (_, body_other) = rendered_other.split_once("\n\n").expect("sep");
    assert_eq!(
        body_other.matches("From:").count(),
        1,
        "must not duplicate From: header:\n{body_other}"
    );
    assert!(!body_other.contains("Outer Sender <sender@example.org>"));
    let (info, msg, _) = run_mailinfo("from-other", &rendered_other);
    assert!(info.contains("Author: Real Author\n"), "{info}");
    assert!(info.contains("Email: real@example.com\n"), "{info}");
    assert!(
        info.contains("Date: Thu, 1 Jan 2026 12:00:00 +0000"),
        "{info}"
    );
    assert!(
        info.contains("Subject: riscv: keep real author\n"),
        "{info}"
    );
    assert!(msg.contains("Commit body paragraph."));
    assert!(msg.contains("Reviewed-by: Reviewer <rev@example.org>"));
    assert!(!msg.contains("From:"), "leaked From: in msg:\n{msg}");
    assert!(!msg.contains("Date:"), "leaked Date: in msg:\n{msg}");

    // 2. Real `git format-patch --from=<author> --force-in-body-from` avoids duplicate From:.
    let fp_force = run_git(&[
        "format-patch",
        "--stdout",
        "--from=Real Author <real@example.com>",
        "--force-in-body-from",
        "HEAD~1..HEAD",
    ]);
    let rendered_force = format_single(fp_force, "[PATCH] riscv: keep real author");
    let (_, body_force) = rendered_force.split_once("\n\n").expect("sep");
    assert_eq!(
        body_force.matches("From:").count(),
        1,
        "force-in-body-from must not duplicate From::\n{body_force}"
    );
    let (info, msg, _) = run_mailinfo("force-in-body", &rendered_force);
    assert!(info.contains("Author: Real Author\n"), "{info}");
    assert!(info.contains("Email: real@example.com\n"), "{info}");
    assert!(
        info.contains("Date: Thu, 1 Jan 2026 12:00:00 +0000"),
        "{info}"
    );
    assert!(!msg.contains("From:"), "leaked From: in msg:\n{msg}");
    assert!(!msg.contains("Date:"), "leaked Date: in msg:\n{msg}");

    // 3. Body already containing both From: and Date: is preserved without prepending either.
    let fp_both = concat!(
        "From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001\n",
        "From: Outer Sender <sender@example.org>\n",
        "Date: Fri, 2 Jan 2026 00:00:00 +0000\n",
        "Subject: [PATCH] outer subject\n",
        "\n",
        "From: True Author <true@example.com>\n",
        "Date: Thu, 1 Jan 2026 09:00:00 +0000\n",
        "\n",
        "Both headers already in body.\n",
        "---\n",
        "diff --git a/a.c b/a.c\n",
        "+int z;\n",
    );
    let rendered_both = format_single(fp_both.to_owned(), "[PATCH] outer subject");
    let (_, body_both) = rendered_both.split_once("\n\n").expect("sep");
    assert_eq!(body_both.matches("From:").count(), 1);
    assert_eq!(body_both.matches("Date:").count(), 1);
    assert!(body_both.starts_with(
        "From: True Author <true@example.com>\nDate: Thu, 1 Jan 2026 09:00:00 +0000\n\nBoth headers"
    ));
    let (info, msg, _) = run_mailinfo("both-in-body", &rendered_both);
    assert!(info.contains("Author: True Author\n"), "{info}");
    assert!(info.contains("Email: true@example.com\n"), "{info}");
    assert!(
        info.contains("Date: Thu, 1 Jan 2026 09:00:00 +0000"),
        "{info}"
    );
    assert!(!msg.contains("From:") && !msg.contains("Date:"), "{msg}");

    // 4. Existing in-body Subject: (with folded continuation) merges missing From:/Date:
    //    into the same contiguous header block with no blank line between them.
    let fp_subject = concat!(
        "From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001\n",
        "From: Real Author <real@example.com>\n",
        "Date: Thu, 1 Jan 2026 12:00:00 +0000\n",
        "Subject: [PATCH] fallback subject\n",
        "\n",
        "Subject: [PATCH] folded\n",
        " inner subject\n",
        "\n",
        "Body after subject header.\n",
        "---\n",
        "diff --git a/a.c b/a.c\n",
        "+int w;\n",
    );
    let rendered_subj = format_single(fp_subject.to_owned(), "[PATCH] fallback subject");
    let (_, body_subj) = rendered_subj.split_once("\n\n").expect("sep");
    assert!(
        body_subj.starts_with(
            "Subject: [PATCH] folded\n inner subject\nFrom: Real Author <real@example.com>\nDate: Thu, 1 Jan 2026 12:00:00 +0000\n\nBody after"
        ),
        "expected contiguous merged header block:\n{body_subj}"
    );
    let (info, msg, _) = run_mailinfo("subject-in-body", &rendered_subj);
    assert!(info.contains("Author: Real Author\n"), "{info}");
    assert!(info.contains("Email: real@example.com\n"), "{info}");
    assert!(
        info.contains("Date: Thu, 1 Jan 2026 12:00:00 +0000"),
        "{info}"
    );
    assert!(info.contains("Subject: folded inner subject\n"), "{info}");
    assert!(
        !msg.contains("Subject:") && !msg.contains("From:") && !msg.contains("Date:"),
        "{msg}"
    );

    // 5. Leading blank lines before an existing in-body From: block are skipped when merging.
    let fp_leading_blank = concat!(
        "From 0000000000000000000000000000000000000000 Mon Sep 17 00:00:00 2001\n",
        "From: Outer Sender <sender@example.org>\n",
        "Date: Thu, 1 Jan 2026 12:00:00 +0000\n",
        "Subject: [PATCH] leading blank\n",
        "\n",
        "\n",
        "From: Real Author <real@example.com>\n",
        "\n",
        "Body after leading blank.\n",
        "---\n",
        "diff --git a/a.c b/a.c\n",
        "+int k;\n",
    );
    let rendered_blank = format_single(fp_leading_blank.to_owned(), "[PATCH] leading blank");
    let (_, body_blank) = rendered_blank.split_once("\n\n").expect("sep");
    assert_eq!(body_blank.matches("From:").count(), 1);
    let (info, msg, _) = run_mailinfo("leading-blank", &rendered_blank);
    assert!(info.contains("Author: Real Author\n"), "{info}");
    assert!(info.contains("Email: real@example.com\n"), "{info}");
    assert!(
        info.contains("Date: Thu, 1 Jan 2026 12:00:00 +0000"),
        "{info}"
    );
    assert!(!msg.contains("From:") && !msg.contains("Date:"), "{msg}");
}

#[cfg(unix)]
#[tokio::test]
async fn preserves_crlf_bytes_in_patch_diffs_through_mailinfo_apply_and_b4_verify() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("mkdir repo");

    let run_git = |cwd: &Path, args: &[&str]| -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "CRLF Author")
            .env("GIT_AUTHOR_EMAIL", "crlf@example.com")
            .env("GIT_AUTHOR_DATE", "2026-01-01T12:00:00+0000")
            .env("GIT_COMMITTER_NAME", "CRLF Author")
            .env("GIT_COMMITTER_EMAIL", "crlf@example.com")
            .env("GIT_COMMITTER_DATE", "2026-01-01T12:00:00+0000")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf8 stdout")
    };

    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "CRLF Author"]);
    run_git(&repo, &["config", "user.email", "crlf@example.com"]);
    run_git(&repo, &["config", "core.autocrlf", "false"]);

    // Base commit with an existing CRLF file.
    fs::write(repo.join("existing.txt"), b"line1\r\nold\r\nline3\r\n").expect("write existing");
    run_git(&repo, &["add", "existing.txt"]);
    run_git(&repo, &["commit", "-m", "base"]);
    let base_oid = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    // Case A commit: add a new CRLF file.
    fs::write(repo.join("added.txt"), b"hello\r\nworld\r\n").expect("write added");
    run_git(&repo, &["add", "added.txt"]);
    run_git(&repo, &["commit", "-m", "add crlf file"]);
    let add_oid = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    // Case B commit: edit the existing CRLF file.
    fs::write(repo.join("existing.txt"), b"line1\r\nnew\r\nline3\r\n").expect("edit existing");
    run_git(&repo, &["add", "existing.txt"]);
    run_git(&repo, &["commit", "-m", "edit crlf file"]);

    let format_and_apply = |name: &str, range: &str, subject: &str, parent: &str| {
        let fp = run_git(&repo, &["format-patch", "--stdout", range]);
        assert!(
            fp.contains("\r\n"),
            "format-patch should contain CRLF diff bytes"
        );

        let payload = OutboundPayloadDto::MailingListSeries {
            item_id: "item-1".to_owned(),
            cover_letter: None,
            patches: vec![MailingListPatchDto {
                index: 1,
                subject: subject.to_owned(),
                body: fp,
            }],
            to: vec!["list@example.org".to_owned()],
            cc: vec![],
            trailers: vec![MailTrailer {
                key: "Reviewed-by".to_owned(),
                value: "Reviewer <rev@example.org>".to_owned(),
            }],
            target_revision: Some("v1".to_owned()),
            total_patches: None,
            in_reply_to: None,
            references: vec![],
        };
        let msgs = format_mailing_list_messages(&payload, &format!("dlv-{name}")).expect("format");
        let rendered = &msgs[0].raw_eml;
        assert!(
            rendered.contains("\r\n"),
            "rendered email lost CRLF diff bytes:\n{rendered:?}"
        );

        let sent = format!("From: Outer Sender <sender@example.org>\n{rendered}");
        let msg_out = dir.path().join(format!("{name}.msg"));
        let patch_out = dir.path().join(format!("{name}.patch"));
        let mut child = Command::new("git")
            .args(["mailinfo"])
            .arg(&msg_out)
            .arg(&patch_out)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn git mailinfo");
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(sent.as_bytes())
            .expect("write eml");
        let mi_out = child.wait_with_output().expect("wait mailinfo");
        assert!(
            mi_out.status.success(),
            "git mailinfo failed: {}",
            String::from_utf8_lossy(&mi_out.stderr)
        );
        let parsed_msg = fs::read_to_string(&msg_out).expect("read msg");
        assert!(parsed_msg.contains("Reviewed-by: Reviewer <rev@example.org>"));

        let apply_wt = dir.path().join(format!("apply-{name}"));
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                apply_wt.to_str().unwrap(),
                parent,
            ],
        );
        let apply_out = Command::new("git")
            .arg("-C")
            .arg(&apply_wt)
            .args(["apply", "--index"])
            .arg(&patch_out)
            .output()
            .expect("run git apply");
        assert!(
            apply_out.status.success(),
            "git apply failed for {name}: {}",
            String::from_utf8_lossy(&apply_out.stderr)
        );
        (apply_wt, payload, msgs)
    };

    // Case A: newly added CRLF file keeps exact `\r\n` bytes.
    let (add_wt, add_payload, add_msgs) = format_and_apply(
        "add-crlf",
        &format!("{base_oid}..{add_oid}"),
        "[PATCH] add crlf file",
        &base_oid,
    );
    assert_eq!(
        fs::read(add_wt.join("added.txt")).expect("read added.txt"),
        b"hello\r\nworld\r\n"
    );

    // Case B: editing an existing CRLF file applies cleanly and keeps exact `\r\n` bytes.
    let (edit_wt, _, _) = format_and_apply(
        "edit-crlf",
        &format!("{add_oid}..HEAD"),
        "[PATCH] edit crlf file",
        &add_oid,
    );
    assert_eq!(
        fs::read(edit_wt.join("existing.txt")).expect("read existing.txt"),
        b"line1\r\nnew\r\nline3\r\n"
    );

    // Case C: b4_verify accepts matching CRLF patch and rejects one with CR stripped.
    let b4_wt = dir.path().join("b4-crlf-wt");
    let mock_b4 = dir.path().join("mock-b4-crlf");
    fs::create_dir_all(&b4_wt).expect("mkdir b4 wt");
    {
        use std::os::unix::fs::PermissionsExt;
        let script = r#"#!/usr/bin/env python3
import sys
from pathlib import Path
args = sys.argv[1:]
out_dir = Path(args[args.index("-o") + 1])
(out_dir / "0001-patch.eml").write_bytes((Path.cwd() / "msg.eml").read_bytes())
"#;
        fs::write(&mock_b4, script).expect("write mock b4");
        fs::set_permissions(&mock_b4, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let config = OutboundMailConfig {
        git_bin: PathBuf::from("/nonexistent-git"),
        b4_bin: mock_b4,
        timeout: Duration::from_secs(10),
    };
    let runner = CliRunner::new();

    fs::write(b4_wt.join("msg.eml"), add_msgs[0].raw_eml.as_bytes()).unwrap();
    verify_b4_generated_series(
        &config,
        &b4_wt,
        &add_payload,
        &add_msgs,
        &runner,
        CancellationToken::new(),
    )
    .await
    .expect("matching CRLF patch should pass b4_verify");

    let stripped_eml = add_msgs[0].raw_eml.replace("\r\n", "\n");
    fs::write(b4_wt.join("msg.eml"), stripped_eml.as_bytes()).unwrap();
    assert!(
        matches!(
            verify_b4_generated_series(
                &config,
                &b4_wt,
                &add_payload,
                &add_msgs,
                &runner,
                CancellationToken::new(),
            )
            .await,
            Err(OutboundMailError::B4SeriesMismatch(_))
        ),
        "b4_verify must reject patch whose CR bytes were stripped"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn interrupted_git_and_single_patch_b4_failures_block_retry() {
    for (transport, failure) in [
        (
            OutboundMailTransport::GitSendEmail,
            "echo 'Died at git-send-email line 1754.' >&2; exit 1",
        ),
        (
            OutboundMailTransport::GitSendEmail,
            "echo 'OK. Log says:'; echo '554 rejected' >&2; exit 1",
        ),
        (OutboundMailTransport::GitSendEmail, "kill -TERM $$"),
        (OutboundMailTransport::B4Send, "exit 1"),
    ] {
        let (dir, db) = setup_db_and_item().await;
        let wt = dir.path();
        let mut payload = sample_series("item-1");
        if let OutboundPayloadDto::MailingListSeries {
            cover_letter,
            patches,
            ..
        } = &mut payload
        {
            *cover_letter = None;
            patches.truncate(1);
            patches[0].subject = "[PATCH v2 1/1] riscv: add helper".into();
        }
        write_b4_series_fixture(wt, &payload);
        let sender = OutboundMailSender::new(
            db.clone(),
            CliRunner::new(),
            OutboundMailConfig {
                git_bin: write_mock_script(
                    wt,
                    "git-interrupted",
                    &format!(
                        r#"if [ "$1" = config ]; then exit 1; fi
{failure}"#
                    ),
                ),
                b4_bin: write_python_mock_b4(wt, "b4-late-failure", wt, true),
                timeout: Duration::from_secs(10),
            },
        );
        let store = ApprovalTokenStore::new(db.clone());
        for attempt in 0..2 {
            let now = 8000 + attempt;
            let token = issue_token(&store, &payload, now, 300).await;
            let result = sender
                .send_with_approval(SendOutboundMailInput {
                    raw_token: &token,
                    transport,
                    payload: &payload,
                    options: PreSendValidationOptionsDto::default(),
                    verified_build_evidence: None,
                    b4_worktree_dir: Some(wt),
                    actor: "human",
                    now_unix_secs: now,
                    cancel: CancellationToken::new(),
                })
                .await;
            if attempt == 0 {
                let outcome = result.expect("delivery ledger");
                assert_eq!(
                    outcome.delivery.status,
                    OutboundMailDeliveryStatus::Indeterminate,
                    "{transport:?}"
                );
                assert_eq!(
                    outcome.messages[0].status,
                    OutboundMailMessageStatus::Indeterminate
                );
                assert!(resume_unsent_payload(&payload, &outcome.messages).is_err());
            } else {
                assert!(matches!(
                    result,
                    Err(OutboundMailError::DuplicateOrPartialDelivery { .. })
                ));
            }
        }
        db.close().await;
    }
}

#[test]
fn folds_long_cc_and_references_and_allows_leading_dash_in_eml_headers() {
    let long_cc: Vec<String> = (0..40)
        .map(|i| format!("maintainer-{i:02}@subsystem.kernel.example.org"))
        .collect();
    let long_refs: Vec<String> = (0..35)
        .map(|i| format!("<thread-message-{i:02}@archive.kernel.example.org>"))
        .collect();
    assert!(long_cc.join(", ").len() > 1200);
    assert!(long_refs.join(" ").len() > 1200);

    let payload = OutboundPayloadDto::MailingListReply {
        item_id: "item-141".to_owned(),
        subject: "-Werror build fix for strict warnings".to_owned(),
        in_reply_to: Some("<root@archive.kernel.example.org>".to_owned()),
        references: long_refs.clone(),
        to: vec!["alice@example.org".to_owned()],
        cc: long_cc.clone(),
        body_72col: "Fix compiler warnings under -Werror.\n".to_owned(),
        trailers: vec![MailTrailer {
            key: "Link".to_owned(),
            value: "-internal-ref".to_owned(),
        }],
        target_revision: Some("v1".to_owned()),
    };

    let report = coranto_approval::validate_outbound_payload(
        &payload,
        PreSendValidationOptionsDto::default(),
        None,
    );
    assert!(report.ok, "unexpected approval errors: {:?}", report.errors);

    let msgs = format_mailing_list_messages(&payload, "dlv-141").expect("format should succeed");
    assert_eq!(msgs.len(), 1);
    let eml = &msgs[0].raw_eml;
    assert!(eml.contains("Subject: -Werror build fix for strict warnings\n"));
    assert!(eml.contains("Link: -internal-ref\n"));
    assert!(eml.contains("\nCc: "));
    assert!(eml.contains("\nReferences: "));
    assert!(eml.contains("\n "));
    for line in eml.lines() {
        assert!(
            line.len() <= 998,
            "line exceeded RFC 5322 998 bytes ({} bytes): {line}",
            line.len()
        );
    }

    // Round-trip parse with mail-parser to confirm folded headers unfold losslessly.
    let parsed = mail_parser::MessageParser::default()
        .parse(eml.as_bytes())
        .expect("parse folded eml");
    assert_eq!(
        parsed.subject(),
        Some("-Werror build fix for strict warnings")
    );
    assert_eq!(parsed.cc().map(|a| a.iter().count()), Some(long_cc.len()));

    // Single oversized recipient > 998 bytes is still rejected cleanly.
    let oversized_recipient = OutboundPayloadDto::MailingListReply {
        item_id: "item-141".to_owned(),
        subject: "ok".to_owned(),
        in_reply_to: None,
        references: vec![],
        to: vec![format!("{}@example.org", "a".repeat(995))],
        cc: vec![],
        body_72col: "Body.\n".to_owned(),
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
    };
    assert!(matches!(
        format_mailing_list_messages(&oversized_recipient, "dlv-141-big"),
        Err(OutboundMailError::MessageFormatting(_))
    ));

    // CLI flag injection in recipient addresses and CRLF/Unicode header injection remain blocked.
    let mut bad_cc = payload.clone();
    if let OutboundPayloadDto::MailingListReply { cc, .. } = &mut bad_cc {
        *cc = vec!["--exec=evil@example.org".to_owned()];
    }
    assert!(matches!(
        format_mailing_list_messages(&bad_cc, "dlv-141-cc"),
        Err(OutboundMailError::FlagInjection { .. })
    ));

    let mut bad_subj_crlf = payload;
    if let OutboundPayloadDto::MailingListReply { subject, .. } = &mut bad_subj_crlf {
        *subject = "-Werror\r\nBcc: evil@example.org".to_owned();
    }
    assert!(matches!(
        format_mailing_list_messages(&bad_subj_crlf, "dlv-141-crlf"),
        Err(OutboundMailError::FlagInjection { .. })
    ));
}
