use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_core::{
    AuditEventKind, CreateSessionRequest, IssueApprovalTokenRequest, IssueApprovalTokenResponse,
    ItemRole, MailTrailer, MailingListPatchDto, OutboundMailDeliveryDto,
    OutboundMailDeliveryStatus, OutboundMailMessageStatus, OutboundMailTransport,
    OutboundPayloadDto, PreSendCheckRequest, PreSendCheckResponse, PreSendValidationOptionsDto,
    ProtocolKind, ResumeOutboundMailRequest, SendOutboundMailRequest, SendOutboundMailResponse,
    SessionInfo, TriageState, WorktreeStatus,
};
use coranto_db::store::{upsert_item_tx, upsert_repository_tx};
use coranto_db::worktree::upsert_worktree_tx;
use coranto_db::{ItemRecord, RepositoryRecord, WorktreeRecord};
use coranto_outbound_mail::format_mailing_list_messages;
use corantod::{start_server, DaemonConfig, DaemonHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct HttpResponse {
    status: u16,
    headers: HashMap<String, Vec<String>>,
    body: String,
}

impl HttpResponse {
    fn first_header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|vals| vals.first())
            .map(String::as_str)
    }

    fn cookie_pair(&self) -> Option<String> {
        let set_cookie = self.first_header("set-cookie")?;
        Some(set_cookie.split(';').next()?.trim().to_owned())
    }
}

async fn send_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to corantod");
    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    let mut has_host = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        req.push_str(&format!("Host: {addr}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    stream.write_all(req.as_bytes()).await.expect("write head");
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.expect("write body");
    }

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let raw_str = String::from_utf8_lossy(&raw).into_owned();
    let (head, body_part) = raw_str
        .split_once("\r\n\r\n")
        .expect("HTTP response separator");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");

    let mut header_map: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            header_map
                .entry(k.trim().to_ascii_lowercase())
                .or_default()
                .push(v.trim().to_owned());
        }
    }

    HttpResponse {
        status,
        headers: header_map,
        body: body_part.to_owned(),
    }
}

#[cfg(unix)]
fn write_mock_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("write mock script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    path
}

async fn start_daemon(git_bin: PathBuf, b4_bin: PathBuf) -> (tempfile::TempDir, DaemonHandle) {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: dir.path().join("missing-static"),
        bootstrap_secret: Some("test-outbound-mail-secret".to_owned()),
        session_ttl: Duration::from_secs(300),
        db_path: Some(dir.path().join("coranto.db")),
        worktree_root: Some(dir.path().join("wt")),
        trusted_origins: Vec::new(),
        git_bin,
        b4_bin,
        cli_timeout: Duration::from_secs(10),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start server");

    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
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
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: fix trap".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert item");
    tx.commit().await.expect("commit");

    (dir, handle)
}

async fn login(addr: SocketAddr, secret: &str) -> (String, String, String) {
    let origin = format!("http://{addr}");
    let body = serde_json::to_string(&CreateSessionRequest {
        bootstrap_secret: Some(secret.to_owned()),
    })
    .expect("serialize login");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/auth/session",
        &[("Origin", &origin)],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 200, "login failed: {}", resp.body);
    let cookie = resp.cookie_pair().expect("session cookie");
    let info: SessionInfo = serde_json::from_str(&resp.body).expect("session info");
    (origin, cookie, info.csrf_token)
}

async fn dry_run_and_approve(
    addr: SocketAddr,
    origin: &str,
    cookie: &str,
    csrf: &str,
    payload: &OutboundPayloadDto,
) -> IssueApprovalTokenResponse {
    let dry_body = serde_json::to_string(&PreSendCheckRequest {
        payload: payload.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize dry-run");
    let dry_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/dry-run",
        &[
            ("Origin", origin),
            ("Cookie", cookie),
            ("X-Coranto-Csrf", csrf),
        ],
        Some(&dry_body),
    )
    .await;
    assert_eq!(dry_resp.status, 200, "dry-run failed: {}", dry_resp.body);
    let dry: PreSendCheckResponse = serde_json::from_str(&dry_resp.body).expect("parse dry-run");
    assert!(dry.ok, "dry-run errors: {:?}", dry.errors);

    let approve_body = serde_json::to_string(&IssueApprovalTokenRequest {
        payload: payload.clone(),
        expected_payload_sha256: dry.payload_sha256,
        options: PreSendValidationOptionsDto::default(),
        dry_run_audit_id: Some(dry.dry_run_audit_id),
        ttl_secs: Some(300),
        human_confirmed: true,
    })
    .expect("serialize approve");
    let app_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/approve",
        &[
            ("Origin", origin),
            ("Cookie", cookie),
            ("X-Coranto-Csrf", csrf),
        ],
        Some(&approve_body),
    )
    .await;
    assert_eq!(app_resp.status, 201, "approve failed: {}", app_resp.body);
    serde_json::from_str(&app_resp.body).expect("parse approve")
}

#[cfg(unix)]
#[tokio::test]
async fn outbound_mail_http_end_to_end_reply_partial_failure_conflict_and_repo_delete_guard() {
    let script_dir = tempfile::tempdir().expect("script tempdir");
    let calls_log = script_dir.path().join("calls.log");
    let git_count = script_dir.path().join("git-count");
    // Call 1 = single reply (succeeds), Call 2 = series 0/3 (succeeds), Call 3 = series 1/3 (fails).
    let mock_git = write_mock_script(
        script_dir.path(),
        "mock-git",
        &format!(
            r#"
if [ "${{1:-}}" = "config" ]; then exit 1; fi
n=0
if [ -f "{0}" ]; then n=$(cat "{0}"); fi
n=$((n + 1))
echo "$n" > "{0}"
echo "git-$n $@" >> "{1}"
if [ "$n" -eq 3 ]; then
  echo "554 rejected" >&2
  exit 1
fi
echo "git sent $n"
"#,
            git_count.display(),
            calls_log.display()
        ),
    );
    // Strict Python mock b4 supports `-o <dir>` series rendering and requires
    // `\n` on stdin for `input('Press Enter to proceed or Ctrl-C to abort')`.
    let mock_b4 = {
        use std::os::unix::fs::PermissionsExt;
        let path = script_dir.path().join("mock-b4");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path

args = sys.argv[1:]
out_dir = None
i = 0
while i < len(args):
    arg = args[i]
    if arg.startswith(("--confirm=", "--suppress-cc=", "--to=", "--cc=")) or arg == "--" or arg.endswith(".eml"):
        print(f"forbidden git send-email flag: {{arg}}", file=sys.stderr)
        sys.exit(65)
    if arg == "-o":
        out_dir = Path(args[i + 1])
        i += 2
        continue
    i += 1

if out_dir is not None:
    series = json.loads((Path.cwd() / "b4_series.json").read_text())
    for idx, msg in enumerate(series):
        eml = [f"Message-ID: <b4-{{idx}}@coranto.invalid>"]
        if msg.get("to"):
            eml.append("To: " + ", ".join(msg["to"]))
        if msg.get("cc"):
            eml.append("Cc: " + ", ".join(msg["cc"]))
        eml.append("Subject: " + msg["subject"])
        eml.append("MIME-Version: 1.0")
        eml.append("Content-Type: text/plain; charset=UTF-8")
        eml.append("")
        eml.append(msg["body"])
        (out_dir / f"{{idx:04d}}-patch.eml").write_text("\n".join(eml))
    sys.exit(0)

try:
    answer = input("Press Enter to proceed or Ctrl-C to abort")
except EOFError:
    print("EOF waiting for confirmation", file=sys.stderr)
    sys.exit(1)
if answer != "":
    sys.exit(1)

with open({calls_log:?}, "a", encoding="utf-8") as f:
    f.write("b4 " + " ".join(args) + "\n")
print("b4 sent ok")
"#,
            calls_log = calls_log.to_string_lossy()
        );
        fs::write(&path, script).expect("write python mock b4");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
        path
    };

    let (_dir, handle) = start_daemon(mock_git, mock_b4).await;
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(addr, handle.bootstrap_secret()).await;

    // 1. Unauthenticated request rejected.
    let reply = OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH] riscv: fix trap".to_owned(),
        in_reply_to: Some("<orig@example.org>".to_owned()),
        references: vec![],
        to: vec!["alice@example.org".to_owned()],
        cc: vec!["list@example.org".to_owned()],
        body_72col: "> old\nLooks good to me.".to_owned(),
        trailers: vec![MailTrailer {
            key: "Reviewed-by".to_owned(),
            value: "Bob <bob@example.org>".to_owned(),
        }],
        target_revision: Some("v1".to_owned()),
    };
    let send_body_unauth = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: "nope".to_owned(),
        transport: OutboundMailTransport::GitSendEmail,
        payload: reply.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let unauth = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[("Origin", &origin)],
        Some(&send_body_unauth),
    )
    .await;
    assert_eq!(unauth.status, 401);

    // 2. Single reply succeeds with valid approval_token via git_send_email.
    let tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &reply).await;
    let send_reply_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok.approval_token.clone(),
        transport: OutboundMailTransport::GitSendEmail,
        payload: reply.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize send reply");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&send_reply_body),
    )
    .await;
    assert_eq!(resp.status, 200, "send reply failed: {}", resp.body);
    let sent: SendOutboundMailResponse = serde_json::from_str(&resp.body).expect("parse send");
    assert_eq!(sent.delivery.status, OutboundMailDeliveryStatus::Sent);
    assert_eq!(sent.delivery.sent_count, 1);

    // 3. b4_send on MailingListReply is rejected with 400 unsupported_transport_for_action.
    let b4_reply_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &reply).await;
    let b4_reply_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: b4_reply_tok.approval_token,
        transport: OutboundMailTransport::B4Send,
        payload: reply,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let b4_reply_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&b4_reply_body),
    )
    .await;
    assert_eq!(b4_reply_resp.status, 400, "{}", b4_reply_resp.body);
    assert!(b4_reply_resp
        .body
        .contains("unsupported_transport_for_action"));

    // 4. Repo deletion is refused with 409 because outbound delivery exists.
    let del_resp = send_http(
        addr,
        "DELETE",
        "/api/v1/repos/repo-ml",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        None,
    )
    .await;
    assert_eq!(
        del_resp.status, 409,
        "repo delete must be blocked: {}",
        del_resp.body
    );
    assert!(del_resp.body.contains("repo_has_local_state"));

    // 5. b4_send on MailingListSeries without a ready worktree fails closed with 400.
    let series = OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: Some("Subject: [PATCH 0/3] series\n\nIntro.".to_owned()),
        patches: vec![
            MailingListPatchDto {
                index: 1,
                subject: "[PATCH 1/3] one".to_owned(),
                body: "First patch.\n".to_owned(),
            },
            MailingListPatchDto {
                index: 2,
                subject: "[PATCH 2/3] two".to_owned(),
                body: "Second patch.\n".to_owned(),
            },
            MailingListPatchDto {
                index: 3,
                subject: "[PATCH 3/3] three".to_owned(),
                body: "Third patch.\n".to_owned(),
            },
        ],
        to: vec!["alice@example.org".to_owned()],
        cc: vec![],
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: vec![],
    };
    let series_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &series).await;
    let b4_no_wt_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: series_tok.approval_token.clone(),
        transport: OutboundMailTransport::B4Send,
        payload: series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let b4_no_wt_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&b4_no_wt_body),
    )
    .await;
    assert_eq!(b4_no_wt_resp.status, 400, "{}", b4_no_wt_resp.body);
    assert!(b4_no_wt_resp
        .body
        .contains("unsupported_transport_for_raw_eml"));

    // 6. Same series delivered via git_send_email hits mid-series failure on 1/3 -> partial_failure.
    let send_series_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: series_tok.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize series");
    let series_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&send_series_body),
    )
    .await;
    assert_eq!(series_resp.status, 200, "series send: {}", series_resp.body);
    let partial: SendOutboundMailResponse =
        serde_json::from_str(&series_resp.body).expect("parse partial");
    assert_eq!(
        partial.delivery.status,
        OutboundMailDeliveryStatus::PartialFailure
    );
    assert_eq!(partial.delivery.total_messages, 4);
    assert_eq!(partial.delivery.sent_count, 1);
    assert_eq!(partial.delivery.failed_count, 1);
    assert_eq!(
        partial.delivery.messages[0].status,
        OutboundMailMessageStatus::Sent
    );
    assert_eq!(
        partial.delivery.messages[1].status,
        OutboundMailMessageStatus::Failed
    );
    assert_eq!(
        partial.delivery.messages[2].status,
        OutboundMailMessageStatus::SkippedAfterFailure
    );
    assert_eq!(
        partial.delivery.messages[3].status,
        OutboundMailMessageStatus::SkippedAfterFailure
    );

    // 7. Blind retry with a fresh token is rejected with 409 duplicate_or_partial_delivery_blocked.
    let retry_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &series).await;
    let retry_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: retry_tok.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: series,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize retry");
    let retry_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&retry_body),
    )
    .await;
    assert_eq!(
        retry_resp.status, 409,
        "retry must 409: {}",
        retry_resp.body
    );
    let retry_json: serde_json::Value = serde_json::from_str(&retry_resp.body).expect("json");
    assert_eq!(retry_json["code"], "duplicate_or_partial_delivery_blocked");
    assert_eq!(retry_json["existing_delivery"]["status"], "partial_failure");

    // 8a. A corrupted worktrees.path outside worktree_root MUST be rejected before b4 runs.
    let escaped_dir = script_dir.path().join("escaped-wt");
    fs::create_dir_all(&escaped_dir).expect("mkdir escaped wt");
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: escaped_dir.to_string_lossy().into_owned(),
            base_commit: "abc1234".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 1000,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert escaped wt");
    tx.commit().await.expect("commit escaped wt");

    let b4_series = OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: None,
        patches: vec![MailingListPatchDto {
            index: 1,
            subject: "[PATCH 1/1] b4 prepared".to_owned(),
            body: "Prepared via b4 prep.\n".to_owned(),
        }],
        to: vec!["alice@example.org".to_owned()],
        cc: vec![],
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: vec![],
    };
    let b4_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &b4_series).await;
    let b4_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: b4_tok.approval_token.clone(),
        transport: OutboundMailTransport::B4Send,
        payload: b4_series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let escaped_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&b4_body),
    )
    .await;
    assert_eq!(
        escaped_resp.status, 400,
        "escaped worktree path must be rejected: {}",
        escaped_resp.body
    );
    assert!(escaped_resp
        .body
        .contains("unsupported_transport_for_raw_eml"));

    // 8b. Register a valid depth-2 worktree inside worktree_root and verify b4_send succeeds.
    let wt_dir = handle.worktrees().root().join("repo-ml").join("item-ml-1");
    fs::create_dir_all(&wt_dir).expect("mkdir wt");
    let b4_fixture: Vec<serde_json::Value> =
        format_mailing_list_messages(&b4_series, "b4-http-fixture")
            .expect("format fixture")
            .iter()
            .map(|m| {
                let body = m.raw_eml.split_once("\n\n").expect("sep").1;
                serde_json::json!({
                    "to": m.to,
                    "cc": m.cc,
                    "subject": m.subject,
                    "body": body,
                })
            })
            .collect();
    fs::write(
        wt_dir.join("b4_series.json"),
        serde_json::to_string_pretty(&b4_fixture).expect("json"),
    )
    .expect("write fixture");
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-1".to_owned(),
            item_id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: wt_dir.to_string_lossy().into_owned(),
            base_commit: "abc1234".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 1001,
            created_at: 1000,
            updated_at: 1001,
        },
    )
    .await
    .expect("upsert valid wt");
    tx.commit().await.expect("commit valid wt");

    let b4_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&b4_body),
    )
    .await;
    assert_eq!(b4_resp.status, 200, "b4 send failed: {}", b4_resp.body);
    let b4_sent: SendOutboundMailResponse = serde_json::from_str(&b4_resp.body).expect("json");
    assert_eq!(b4_sent.delivery.status, OutboundMailDeliveryStatus::Sent);

    // 9. GET delivery history returns all 3 deliveries ordered newest-first.
    let list_resp = send_http(
        addr,
        "GET",
        "/api/v1/items/item-ml-1/outbound/mail/deliveries",
        &[("Cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(list_resp.status, 200, "list failed: {}", list_resp.body);
    let list: Vec<OutboundMailDeliveryDto> = serde_json::from_str(&list_resp.body).expect("list");
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].transport, OutboundMailTransport::B4Send);
    assert_eq!(list[1].status, OutboundMailDeliveryStatus::PartialFailure);
    assert_eq!(list[2].status, OutboundMailDeliveryStatus::Sent);

    // 4 transport invocations total: 3 git + 1 b4.
    let calls = fs::read_to_string(&calls_log).expect("calls log");
    assert_eq!(calls.lines().count(), 4, "unexpected calls:\n{calls}");
    assert!(calls.contains("b4 send --no-sign --no-trailer-to-cc\n"));

    let logs = handle.db().list_audit_logs().await.expect("audit logs");
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundDeliveryCompleted.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundDeliveryPartialFailure.as_str()));
    assert!(logs
        .iter()
        .any(|l| l.event_type == AuditEventKind::OutboundBlocked.as_str()));

    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn outbound_mail_http_blocks_mutations_injections_and_unverified_tested_by() {
    let script_dir = tempfile::tempdir().expect("script tempdir");
    let calls_log = script_dir.path().join("calls.log");
    let mock_git = write_mock_script(
        script_dir.path(),
        "mock-git",
        &format!(
            "if [ \"${{1:-}}\" = \"config\" ]; then exit 1; fi\necho called >> '{}'",
            calls_log.display()
        ),
    );
    let mock_b4 = write_mock_script(
        script_dir.path(),
        "mock-b4",
        &format!("echo called >> '{}'", calls_log.display()),
    );

    let (_dir, handle) = start_daemon(mock_git, mock_b4).await;
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(addr, handle.bootstrap_secret()).await;

    let reply = OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH] riscv: fix trap".to_owned(),
        in_reply_to: Some("<orig@example.org>".to_owned()),
        references: vec![],
        to: vec!["alice@example.org".to_owned()],
        cc: vec![],
        body_72col: "Looks good.".to_owned(),
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
    };
    let tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &reply).await;

    // 1. Mutated recipient after approval -> 409 payload_sha256_mismatch.
    let mut mutated = reply.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut mutated {
        to.push("eve@example.org".to_owned());
    }
    let body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok.approval_token.clone(),
        transport: OutboundMailTransport::GitSendEmail,
        payload: mutated,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 409, "mutation must 409: {}", resp.body);
    assert!(resp.body.contains("payload_sha256_mismatch"));

    // 2. Flag injection -> 400 flag_or_header_injection.
    let mut injected = reply.clone();
    if let OutboundPayloadDto::MailingListReply { to, .. } = &mut injected {
        *to = vec!["-evil@example.org".to_owned()];
    }
    let body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok.approval_token.clone(),
        transport: OutboundMailTransport::GitSendEmail,
        payload: injected,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(resp.status, 400, "injection must 400: {}", resp.body);
    assert!(resp.body.contains("flag_or_header_injection"));

    // 3. Client-supplied allow_human_tested_by without daemon-verified build evidence -> 400.
    let mut with_tested_by = reply;
    if let OutboundPayloadDto::MailingListReply { trailers, .. } = &mut with_tested_by {
        trailers.push(MailTrailer {
            key: "Tested-by".to_owned(),
            value: "Bob <bob@example.org>".to_owned(),
        });
    }
    let body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: with_tested_by,
        options: PreSendValidationOptionsDto {
            allow_human_signed_off_by: false,
            allow_human_tested_by: true,
        },
    })
    .expect("serialize");
    let resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(
        resp.status, 400,
        "unverified Tested-by must 400: {}",
        resp.body
    );
    assert!(resp.body.contains("pre_send_validation_failed"));

    assert!(!calls_log.exists(), "mock binary must never be called");
    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn outbound_mail_http_timeout_marks_indeterminate_and_blocks_retry() {
    let script_dir = tempfile::tempdir().expect("script tempdir");
    let calls_log = script_dir.path().join("calls.log");
    let mock_git = write_mock_script(
        script_dir.path(),
        "mock-git-hang",
        &format!(
            r#"
if [ "${{1:-}}" = "config" ]; then exit 1; fi
echo "invoked" >> "{0}"
exec sleep 5
"#,
            calls_log.display()
        ),
    );
    let mock_b4 = write_mock_script(script_dir.path(), "mock-b4-unused", "exit 99");

    let dir = tempfile::tempdir().expect("daemon tempdir");
    let config = DaemonConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        allow_non_loopback: false,
        static_dir: dir.path().join("missing-static"),
        bootstrap_secret: Some("test-timeout-secret".to_owned()),
        session_ttl: Duration::from_secs(300),
        db_path: Some(dir.path().join("coranto.db")),
        worktree_root: Some(dir.path().join("wt")),
        trusted_origins: Vec::new(),
        git_bin: mock_git,
        b4_bin: mock_b4,
        // Allow the initial mock git config process to start on macOS.
        cli_timeout: Duration::from_secs(1),
        ..DaemonConfig::default()
    };
    let handle = start_server(config).await.expect("start server");
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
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
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "ml:1".to_owned(),
            role: ItemRole::ToReview,
            title: "riscv: fix trap".to_owned(),
            author_name: "Alice".to_owned(),
            author_email: Some("alice@example.org".to_owned()),
            latest_revision: "v1".to_owned(),
            status: "open".to_owned(),
            triage_state: TriageState::Inbox,
            snooze_until: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert item");
    tx.commit().await.expect("commit");

    let addr = handle.addr();
    let (origin, cookie, csrf) = login(addr, handle.bootstrap_secret()).await;
    let reply = OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH] riscv: fix trap".to_owned(),
        in_reply_to: Some("<orig@example.org>".to_owned()),
        references: vec![],
        to: vec!["alice@example.org".to_owned()],
        cc: vec![],
        body_72col: "Looks good.".to_owned(),
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
    };

    let tok_1 = dry_run_and_approve(addr, &origin, &cookie, &csrf, &reply).await;
    let body_1 = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok_1.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: reply.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let resp_1 = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body_1),
    )
    .await;
    assert_eq!(resp_1.status, 200, "timeout response: {}", resp_1.body);
    let parsed_1: SendOutboundMailResponse = serde_json::from_str(&resp_1.body).expect("json");
    assert_eq!(
        parsed_1.delivery.status,
        OutboundMailDeliveryStatus::Indeterminate
    );
    assert_eq!(
        parsed_1.delivery.messages[0].status,
        OutboundMailMessageStatus::Indeterminate
    );

    // Subsequent retry with a fresh token MUST return 409 duplicate_or_partial_delivery_blocked.
    let tok_2 = dry_run_and_approve(addr, &origin, &cookie, &csrf, &reply).await;
    let body_2 = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok_2.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: reply,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("serialize");
    let resp_2 = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&body_2),
    )
    .await;
    assert_eq!(resp_2.status, 409, "retry must 409: {}", resp_2.body);
    let retry_json: serde_json::Value = serde_json::from_str(&resp_2.body).expect("json");
    assert_eq!(retry_json["code"], "duplicate_or_partial_delivery_blocked");
    assert_eq!(retry_json["existing_delivery"]["status"], "indeterminate");
    assert_eq!(
        fs::read_to_string(&calls_log)
            .expect("calls")
            .lines()
            .count(),
        1
    );

    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn outbound_mail_send_allows_tested_by_only_with_matching_passing_build() {
    use coranto_build::compute_worktree_fingerprint;
    use coranto_cli::CliRunner;
    use coranto_core::{VerificationRunStatus, VerificationSource};
    use coranto_db::build::insert_verification_run_tx;
    use coranto_db::VerificationRunRecord;
    use tokio_util::sync::CancellationToken;

    let tmp_bin = tempfile::tempdir().expect("tmp bin");
    let calls_log = tmp_bin.path().join("git-send-email.calls");
    let real_git = String::from_utf8(
        std::process::Command::new("which")
            .arg("git")
            .output()
            .expect("which git")
            .stdout,
    )
    .expect("utf8")
    .trim()
    .to_owned();
    let mock_git = write_mock_script(
        tmp_bin.path(),
        "mock-git",
        &format!(
            "case \" $* \" in\n  *\" send-email \"*)\n    printf '%s\\n' \"$*\" >> '{}'\n    echo 'OK: sent'\n    exit 0\n    ;;\nesac\nexec '{}' \"$@\"",
            calls_log.display(),
            real_git
        ),
    );
    let mock_b4 = write_mock_script(tmp_bin.path(), "mock-b4", "exit 1");
    let (dir, handle) = start_daemon(mock_git, mock_b4).await;
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(addr, "test-outbound-mail-secret").await;

    // Create a real local git worktree matching `item-ml-1` revision `v1`.
    let wt_path = dir.path().join("wt").join("repo-ml").join("item-ml-1");
    fs::create_dir_all(&wt_path).expect("mkdir wt");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "dev@example.org"],
        vec!["config", "user.name", "Dev"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&wt_path)
            .output()
            .expect("git init");
        assert!(out.status.success(), "git {args:?} failed");
    }
    fs::write(wt_path.join("trap.c"), "int trap(void) { return 0; }\n").expect("write");
    for args in [vec!["add", "trap.c"], vec!["commit", "-m", "init"]] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&wt_path)
            .output()
            .expect("git commit");
        assert!(out.status.success(), "git {args:?} failed");
    }
    let fp = compute_worktree_fingerprint(
        &CliRunner::new(),
        Path::new("git"),
        &wt_path,
        Duration::from_secs(10),
        CancellationToken::new(),
    )
    .await
    .expect("fingerprint");

    let mut tx = handle.db().begin().await.expect("begin tx");
    insert_verification_run_tx(
        &mut tx,
        &VerificationRunRecord {
            id: "run-pass-mail-v1".to_owned(),
            item_id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            recipe_id: None,
            recipe_name: "build".to_owned(),
            worktree_id: None,
            worktree_path: wt_path.display().to_string(),
            revision: "v1".to_owned(),
            git_head_sha: fp.head_sha,
            worktree_tree_digest: fp.tree_digest.clone(),
            post_tree_digest: Some(fp.tree_digest),
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Passed,
            source: VerificationSource::DaemonRecipeRunner,
            started_at: 1000,
            completed_at: Some(1005),
            summary_text: "passed".to_owned(),
            failure_attribution: None,
        },
    )
    .await
    .expect("insert run");
    tx.commit().await.expect("commit");

    let opts = PreSendValidationOptionsDto {
        allow_human_signed_off_by: false,
        allow_human_tested_by: true,
    };
    let reply = OutboundPayloadDto::MailingListReply {
        item_id: "item-ml-1".to_owned(),
        subject: "Re: [PATCH] riscv: fix trap".to_owned(),
        in_reply_to: Some("<orig@example.org>".to_owned()),
        references: Vec::new(),
        to: vec!["alice@example.org".to_owned()],
        cc: Vec::new(),
        body_72col: "Tested locally and looks good.\n".to_owned(),
        trailers: vec![MailTrailer {
            key: "Tested-by".to_owned(),
            value: "Bob <bob@example.org>".to_owned(),
        }],
        target_revision: Some("v1".to_owned()),
    };
    let series = OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: Some("Subject: [PATCH 0/1] riscv: trap fix\n\nTested locally.\n".to_owned()),
        patches: vec![MailingListPatchDto {
            index: 1,
            subject: "[PATCH 1/1] riscv: fix trap".to_owned(),
            body: "Fix trap handling.\n".to_owned(),
        }],
        to: vec!["alice@example.org".to_owned()],
        cc: Vec::new(),
        trailers: vec![MailTrailer {
            key: "Tested-by".to_owned(),
            value: "Bob <bob@example.org>".to_owned(),
        }],
        target_revision: Some("v1".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: Vec::new(),
    };

    // Approve both reply and series with passing build evidence.
    let approve_with_opts = |payload: OutboundPayloadDto| {
        let origin = origin.clone();
        let cookie = cookie.clone();
        let csrf = csrf.clone();
        async move {
            let dr = send_http(
                addr,
                "POST",
                "/api/v1/outbound/dry-run",
                &[
                    ("Origin", &origin),
                    ("Cookie", &cookie),
                    ("X-Coranto-Csrf", &csrf),
                ],
                Some(
                    &serde_json::to_string(&PreSendCheckRequest {
                        payload: payload.clone(),
                        options: opts,
                    })
                    .expect("json"),
                ),
            )
            .await;
            assert_eq!(dr.status, 200, "{}", dr.body);
            let parsed: PreSendCheckResponse = serde_json::from_str(&dr.body).expect("parse");
            assert!(parsed.ok, "errors: {:?}", parsed.errors);

            let app = send_http(
                addr,
                "POST",
                "/api/v1/outbound/approve",
                &[
                    ("Origin", &origin),
                    ("Cookie", &cookie),
                    ("X-Coranto-Csrf", &csrf),
                ],
                Some(
                    &serde_json::to_string(&IssueApprovalTokenRequest {
                        payload,
                        expected_payload_sha256: parsed.payload_sha256,
                        options: opts,
                        dry_run_audit_id: Some(parsed.dry_run_audit_id),
                        ttl_secs: Some(300),
                        human_confirmed: true,
                    })
                    .expect("json"),
                ),
            )
            .await;
            assert_eq!(app.status, 201, "{}", app.body);
            serde_json::from_str::<IssueApprovalTokenResponse>(&app.body).expect("parse")
        }
    };

    let reply_tok = approve_with_opts(reply.clone()).await;
    let send_reply = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&SendOutboundMailRequest {
                approval_token: reply_tok.approval_token,
                transport: OutboundMailTransport::GitSendEmail,
                payload: reply,
                options: opts,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(send_reply.status, 200, "{}", send_reply.body);
    let parsed_send: SendOutboundMailResponse =
        serde_json::from_str(&send_reply.body).expect("parse");
    assert_eq!(
        parsed_send.delivery.status,
        OutboundMailDeliveryStatus::Sent
    );

    // Approve series, then mutate the worktree before send: send MUST reject!
    let series_tok = approve_with_opts(series.clone()).await;
    fs::write(wt_path.join("trap.c"), "int trap(void) { return 99; }\n").expect("mutate");
    let send_series = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(
            &serde_json::to_string(&SendOutboundMailRequest {
                approval_token: series_tok.approval_token,
                transport: OutboundMailTransport::GitSendEmail,
                payload: series,
                options: opts,
            })
            .expect("json"),
        ),
    )
    .await;
    assert_eq!(send_series.status, 400, "{}", send_series.body);
    assert!(send_series.body.contains("unverified_tested_by"));

    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn b4_send_rejects_non_ready_and_shared_leased_worktrees() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock_git = write_mock_script(dir.path(), "mock-git", "exit 0");
    let mock_b4 = write_mock_script(dir.path(), "mock-b4", "exit 0");
    let (daemon_dir, handle) = start_daemon(mock_git, mock_b4).await;
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(addr, "test-outbound-mail-secret").await;

    let wt_path = daemon_dir
        .path()
        .join("wt")
        .join("linux-riscv")
        .join("item-ml-1");
    fs::create_dir_all(&wt_path).expect("mkdir wt");

    let series = OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: Some(
            "Subject: [PATCH v1 0/1] riscv: fix trap\n\nShort cover letter.\n".to_owned(),
        ),
        patches: vec![MailingListPatchDto {
            index: 1,
            subject: "[PATCH v1 1/1] riscv: fix trap".to_owned(),
            body: "Fix.\n".to_owned(),
        }],
        to: vec!["maint@example.org".to_owned()],
        cc: Vec::new(),
        trailers: Vec::new(),
        target_revision: Some("v1".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: Vec::new(),
    };
    let tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &series).await;
    let send_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: tok.approval_token,
        transport: OutboundMailTransport::B4Send,
        payload: series,
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");

    // 1. Non-Ready worktree returns 409 worktree_not_ready.
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-b4-1".to_owned(),
            item_id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: wt_path.display().to_string(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Preparing,
            disk_bytes: 0,
            last_used_at: 1000,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert wt preparing");
    tx.commit().await.expect("commit");

    let not_ready = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&send_body),
    )
    .await;
    assert_eq!(not_ready.status, 409, "{}", not_ready.body);
    assert!(not_ready.body.contains("worktree_not_ready"));

    // 2. Ready worktree with an active shared lease returns 409 worktree_busy (exclusive guard required).
    let mut tx = handle.db().begin().await.expect("begin tx");
    upsert_worktree_tx(
        &mut tx,
        &WorktreeRecord {
            id: "wt-b4-1".to_owned(),
            item_id: "item-ml-1".to_owned(),
            repo_id: "repo-ml".to_owned(),
            path: wt_path.display().to_string(),
            base_commit: "deadbeef".to_owned(),
            applied_revision: "v1".to_owned(),
            status: WorktreeStatus::Ready,
            disk_bytes: 0,
            last_used_at: 1001,
            created_at: 1000,
            updated_at: 1001,
        },
    )
    .await
    .expect("upsert wt ready");
    tx.commit().await.expect("commit");

    let _shared_lease = handle
        .worktrees()
        .leases()
        .acquire("wt-b4-1", &wt_path)
        .expect("acquire shared lease");
    let busy = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&send_body),
    )
    .await;
    assert_eq!(busy.status, 409, "{}", busy.body);
    assert!(busy.body.contains("worktree_busy"));

    handle.shutdown().await.expect("shutdown");
}

#[cfg(unix)]
#[tokio::test]
async fn resume_partial_failure_delivery_sends_only_unsent_and_enforces_guards() {
    let script_dir = tempfile::tempdir().expect("script dir");
    let calls_log = script_dir.path().join("calls.log");
    let counter_file = script_dir.path().join("git_count.txt");
    let git_bin = write_mock_script(
        script_dir.path(),
        "mock-git",
        &format!(
            r#"if [ "${{1:-}}" = "config" ]; then
  exit 1
fi
printf '%s\n' "$*" >> "{}"
count=0
if [ -f "{}" ]; then
  count=$(cat "{}")
fi
count=$((count + 1))
printf '%s' "$count" > "{}"
if [ "$count" -eq 2 ]; then
  printf 'SMTP 451 temporary failure\n' >&2
  exit 1
fi
printf 'Result: 250 OK\n'
"#,
            calls_log.display(),
            counter_file.display(),
            counter_file.display(),
            counter_file.display()
        ),
    );
    let b4_bin = write_mock_script(script_dir.path(), "mock-b4", "exit 1");
    let (_tmp, handle) = start_daemon(git_bin, b4_bin).await;
    let addr = handle.addr();
    let (origin, cookie, csrf) = login(addr, "test-outbound-mail-secret").await;

    let series = OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: Some("Subject: [PATCH 0/2] riscv: trap cleanup\n\nOverview.".to_owned()),
        patches: vec![
            MailingListPatchDto {
                index: 1,
                subject: "[PATCH 1/2] riscv: part one".to_owned(),
                body: "Part one body.\n".to_owned(),
            },
            MailingListPatchDto {
                index: 2,
                subject: "[PATCH 2/2] riscv: part two".to_owned(),
                body: "Part two body.\n".to_owned(),
            },
        ],
        to: vec!["palmer@example.org".to_owned()],
        cc: vec![],
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
        total_patches: None,
        in_reply_to: None,
        references: vec![],
    };

    // Initial send: [0/2] succeeds, [1/2] fails (SMTP 451), [2/2] skipped -> partial_failure.
    let initial_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &series).await;
    let send_body = serde_json::to_string(&SendOutboundMailRequest {
        approval_token: initial_tok.approval_token.clone(),
        transport: OutboundMailTransport::GitSendEmail,
        payload: series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let send_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/send",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&send_body),
    )
    .await;
    assert_eq!(send_resp.status, 200, "{}", send_resp.body);
    let partial: SendOutboundMailResponse = serde_json::from_str(&send_resp.body).expect("json");
    assert_eq!(
        partial.delivery.status,
        OutboundMailDeliveryStatus::PartialFailure
    );
    assert_eq!(partial.delivery.sent_count, 1);
    assert_eq!(partial.delivery.failed_count, 1);
    let cover_mid = partial.delivery.messages[0]
        .message_id
        .clone()
        .expect("cover message-id");

    // 1. Unknown delivery ID -> 404.
    let resume_dummy_body = serde_json::to_string(&ResumeOutboundMailRequest {
        approval_token: initial_tok.approval_token.clone(),
        transport: OutboundMailTransport::GitSendEmail,
        payload: series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let unknown_resp = send_http(
        addr,
        "POST",
        "/api/v1/outbound/mail/deliveries/dlv-does-not-exist/resume",
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&resume_dummy_body),
    )
    .await;
    assert_eq!(unknown_resp.status, 404, "{}", unknown_resp.body);
    assert!(unknown_resp.body.contains("delivery_not_found"));

    // 2. Unauthenticated / missing CSRF resume -> 401/403.
    let unauth_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/outbound/mail/deliveries/{}/resume",
            partial.delivery.id
        ),
        &[("Origin", &origin)],
        Some(&resume_dummy_body),
    )
    .await;
    assert!(
        unauth_resp.status == 401 || unauth_resp.status == 403,
        "expected 401/403 without auth/CSRF: {} {}",
        unauth_resp.status,
        unauth_resp.body
    );

    // 3a. Reusing the already-consumed initial token is rejected (409 token_already_consumed).
    let reused_tok_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/outbound/mail/deliveries/{}/resume",
            partial.delivery.id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&resume_dummy_body),
    )
    .await;
    assert_eq!(reused_tok_resp.status, 409, "{}", reused_tok_resp.body);
    assert!(reused_tok_resp.body.contains("token_already_consumed"));

    // 3b. A fresh token bound to the full original series is rejected (409 payload_sha256_mismatch).
    let full_series_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &series).await;
    let full_tok_body = serde_json::to_string(&ResumeOutboundMailRequest {
        approval_token: full_series_tok.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let bad_tok_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/outbound/mail/deliveries/{}/resume",
            partial.delivery.id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&full_tok_body),
    )
    .await;
    assert_eq!(bad_tok_resp.status, 409, "{}", bad_tok_resp.body);
    assert!(bad_tok_resp.body.contains("payload_sha256_mismatch"));

    // 4. Approve a fresh token bound strictly to the unsent subset ([1/2] and [2/2], threaded to cover).
    let unsent_subset = OutboundPayloadDto::MailingListSeries {
        item_id: "item-ml-1".to_owned(),
        cover_letter: None,
        patches: vec![
            MailingListPatchDto {
                index: 1,
                subject: "[PATCH 1/2] riscv: part one".to_owned(),
                body: "Part one body.\n".to_owned(),
            },
            MailingListPatchDto {
                index: 2,
                subject: "[PATCH 2/2] riscv: part two".to_owned(),
                body: "Part two body.\n".to_owned(),
            },
        ],
        to: vec!["palmer@example.org".to_owned()],
        cc: vec![],
        trailers: vec![],
        target_revision: Some("v1".to_owned()),
        total_patches: Some(2),
        in_reply_to: Some(cover_mid.clone()),
        references: vec![cover_mid],
    };
    let resume_tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &unsent_subset).await;
    let resume_body = serde_json::to_string(&ResumeOutboundMailRequest {
        approval_token: resume_tok.approval_token,
        transport: OutboundMailTransport::GitSendEmail,
        payload: series.clone(),
        options: PreSendValidationOptionsDto::default(),
    })
    .expect("json");
    let resume_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/outbound/mail/deliveries/{}/resume",
            partial.delivery.id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&resume_body),
    )
    .await;
    assert_eq!(resume_resp.status, 200, "{}", resume_resp.body);
    let resumed: SendOutboundMailResponse = serde_json::from_str(&resume_resp.body).expect("json");
    assert_eq!(resumed.delivery.status, OutboundMailDeliveryStatus::Sent);
    assert_eq!(resumed.delivery.total_messages, 2);
    assert_eq!(resumed.delivery.sent_count, 2);
    assert_eq!(resumed.delivery.messages[0].label, "[1/2]");
    assert_eq!(resumed.delivery.messages[1].label, "[2/2]");

    // Exactly 4 transport calls total: 2 from initial ([0/2] ok, [1/2] fail) + 2 from resume ([1/2], [2/2]).
    let calls = fs::read_to_string(&calls_log).expect("calls log");
    assert_eq!(calls.lines().count(), 4, "unexpected calls:\n{calls}");

    // 5a. Resume preflight recovers the original payload from audit_log and computes the exact unsent subset.
    let preflight_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/outbound/mail/deliveries/{}/resume/preflight",
            partial.delivery.id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some("{}"),
    )
    .await;
    assert_eq!(preflight_resp.status, 200, "{}", preflight_resp.body);
    let preflight_dto: coranto_core::ResumeOutboundMailPreflightResponse =
        serde_json::from_str(&preflight_resp.body).expect("resume preflight json");
    assert!(preflight_dto.ok);
    assert_eq!(preflight_dto.delivery_id, partial.delivery.id);
    assert_eq!(preflight_dto.original_payload, series);
    assert_eq!(preflight_dto.unsent_payload, unsent_subset);
    assert_eq!(
        preflight_dto.payload_sha256,
        coranto_approval::canonical_payload_sha256(&unsent_subset)
    );

    // 5. Attempting to resume a non-PartialFailure delivery (Sent) returns 409 delivery_not_resumable.
    let sent_resume_resp = send_http(
        addr,
        "POST",
        &format!(
            "/api/v1/outbound/mail/deliveries/{}/resume",
            resumed.delivery.id
        ),
        &[
            ("Origin", &origin),
            ("Cookie", &cookie),
            ("X-Coranto-Csrf", &csrf),
        ],
        Some(&resume_body),
    )
    .await;
    assert_eq!(sent_resume_resp.status, 409, "{}", sent_resume_resp.body);
    assert!(sent_resume_resp.body.contains("delivery_not_resumable"));

    // 6. Seed Failed and Indeterminate deliveries and verify both reject resume with 409.
    for (id, status) in [
        ("dlv-failed-1", OutboundMailDeliveryStatus::Failed),
        ("dlv-indet-1", OutboundMailDeliveryStatus::Indeterminate),
    ] {
        let tok = dry_run_and_approve(addr, &origin, &cookie, &csrf, &series).await;
        let mut tx = handle.db().begin_immediate().await.expect("begin tx");
        coranto_db::outbound_mail::insert_delivery_tx(
            &mut tx,
            &coranto_db::OutboundMailDeliveryRecord {
                id: id.to_owned(),
                item_id: "item-ml-1".to_owned(),
                action_kind: coranto_core::OutboundActionKind::MailingListSeries,
                transport: OutboundMailTransport::GitSendEmail,
                payload_sha256: format!("synthetic-sha-{id}"),
                approval_token_id: tok.token_id,
                status,
                total_messages: 2,
                sent_count: 0,
                failed_count: 1,
                error_summary: Some("synthetic".to_owned()),
                created_at: 2000,
                updated_at: 2000,
            },
        )
        .await
        .expect("insert synthetic delivery");
        tx.commit().await.expect("commit");

        let resp = send_http(
            addr,
            "POST",
            &format!("/api/v1/outbound/mail/deliveries/{id}/resume"),
            &[
                ("Origin", &origin),
                ("Cookie", &cookie),
                ("X-Coranto-Csrf", &csrf),
            ],
            Some(&resume_body),
        )
        .await;
        assert_eq!(resp.status, 409, "status={status}: {}", resp.body);
        assert!(resp.body.contains("delivery_not_resumable"));
    }

    handle.shutdown().await.expect("shutdown");
}
