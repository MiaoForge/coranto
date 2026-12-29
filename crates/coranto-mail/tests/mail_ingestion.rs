use std::path::Path;
use std::time::Duration;

use coranto_cli::{CliError, CliRunner};
use coranto_core::{FileLineRef, ItemRole, MailTrailer, ProtocolKind, TriageState};
use coranto_db::store::{
    set_file_viewed_tx, update_item_triage_tx, upsert_draft_tx, upsert_item_tx,
    upsert_repository_tx, upsert_subscription_tx, upsert_synced_mail_message_tx,
};
use coranto_db::{
    Database, DraftRecord, FileViewedStateRecord, ItemRecord, MailMessageRecord, RepositoryRecord,
    SubscriptionRecord,
};
use coranto_mail::{
    build_thread_forest, extract_file_line_refs, parse_eml, parse_mbox, parse_series_subject,
    B4Client, B4Config, IngestRequest, LeiClient, LeiConfig, MailError, MailIngestor,
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, body).expect("write mock script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

#[cfg(unix)]
struct ReadyPipe {
    rx: tokio::io::BufReader<tokio::net::unix::pipe::Receiver>,
    _keepalive_tx: tokio::net::unix::pipe::Sender,
}

#[cfg(unix)]
impl ReadyPipe {
    fn create(path: &Path) -> Self {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let c_path = CString::new(path.as_os_str().as_bytes()).expect("fifo cstring");
        // SAFETY: `c_path` is a valid NUL-terminated path in a temporary directory.
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
        let rx = tokio::net::unix::pipe::OpenOptions::new()
            .open_receiver(path)
            .expect("open receiver");
        let keepalive_tx = tokio::net::unix::pipe::OpenOptions::new()
            .open_sender(path)
            .expect("open keepalive sender");
        Self {
            rx: tokio::io::BufReader::new(rx),
            _keepalive_tx: keepalive_tx,
        }
    }

    async fn wait_ready(&mut self) {
        use tokio::io::AsyncBufReadExt;
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(5), self.rx.read_line(&mut line))
            .await
            .expect("timed out waiting for mock ready")
            .expect("read ready");
    }
}

fn synthetic_series_v2_mbox() -> &'static str {
    concat!(
        "From ada@example.org Mon Dec 28 00:00:00 2026\n",
        "Message-ID: <v2-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "To: linux-riscv@lists.example.org\n",
        "Cc: bob@example.org\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
        "Subject: [PATCH net-next v2 0/2] riscv: tlbflush cleanup\n",
        "\n",
        "Cover letter describing the v2 cleanup.\n",
        ">From escaped envelope line should unescape.\n",
        "\n",
        "From ada@example.org Mon Dec 28 00:01:00 2026\n",
        "Message-ID: <v2-1@example.org>\n",
        "In-Reply-To: <v2-0@example.org>\n",
        "References: <v2-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "To: linux-riscv@lists.example.org\n",
        "Date: Mon, 28 Dec 2026 01:01:00 +0000\n",
        "Subject: [PATCH net-next v2 1/2] riscv: simplify range flush\n",
        "\n",
        "See arch/riscv/mm/tlbflush.c:142 for the old loop.\n",
        "\n",
        "Signed-off-by: Ada Lovelace <ada@example.org>\n",
        "---\n",
        "diff --git a/arch/riscv/mm/tlbflush.c b/arch/riscv/mm/tlbflush.c\n",
        "--- a/arch/riscv/mm/tlbflush.c\n",
        "+++ b/arch/riscv/mm/tlbflush.c\n",
        "@@ -140,3 +140,2 @@\n",
        "-old();\n",
        " new();\n",
        "\n",
        "From ada@example.org Mon Dec 28 00:02:00 2026\n",
        "Message-ID: <v2-2@example.org>\n",
        "In-Reply-To: <v2-0@example.org>\n",
        "References: <v2-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "To: linux-riscv@lists.example.org\n",
        "Date: Mon, 28 Dec 2026 01:02:00 +0000\n",
        "Subject: [PATCH net-next v2 2/2] riscv: drop unused helper\n",
        "\n",
        "Drops dead helper in include/linux/sched.h:42.\n",
        "\n",
        "From bob@example.org Mon Dec 28 00:03:00 2026\n",
        "Message-ID: <v2-reply-1@example.org>\n",
        "In-Reply-To: <v2-1@example.org>\n",
        "References: <v2-0@example.org> <v2-1@example.org>\n",
        "From: Bob Reviewer <bob@example.org>\n",
        "To: Ada Lovelace <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:03:00 +0000\n",
        "Subject: Re: [PATCH net-next v2 1/2] riscv: simplify range flush\n",
        "\n",
        "> See arch/riscv/mm/tlbflush.c:142 for the old loop.\n",
        "> Reviewed-by: Ignored Quote <quote@example.org>\n",
        "\n",
        "Looks good, one small note on (drivers/net/foo.c:88-95).\n",
        "Reviewed-by: Bob Reviewer <bob@example.org>\n",
        "Tested-by: CI Bot <ci@example.org>\n",
        "Fixes: 123456789abc (\"riscv: initial flush\")\n",
        "Link: https://lore.example.org/r/v2-1@example.org\n",
        "\n",
    )
}

fn synthetic_series_v3_mbox() -> &'static str {
    concat!(
        "From ada@example.org Mon Dec 28 02:00:00 2026\n",
        "Message-ID: <v3-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "To: linux-riscv@lists.example.org\n",
        "Date: Mon, 28 Dec 2026 02:00:00 +0000\n",
        "Subject: [PATCH net-next v3 0/2] riscv: tlbflush cleanup\n",
        "\n",
        "Cover letter v3 addressing review feedback.\n",
        "\n",
        "From ada@example.org Mon Dec 28 02:01:00 2026\n",
        "Message-ID: <v3-1@example.org>\n",
        "In-Reply-To: <v3-0@example.org>\n",
        "References: <v3-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "To: linux-riscv@lists.example.org\n",
        "Date: Mon, 28 Dec 2026 02:01:00 +0000\n",
        "Subject: [PATCH net-next v3 1/2] riscv: simplify range flush\n",
        "\n",
        "Updated patch v3.\n",
        "\n",
    )
}

#[tokio::test]
#[cfg(unix)]
async fn lei_client_enforces_read_only_flags_and_propagates_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("lei.args");
    let fixture = dir.path().join("fixture.mbox");
    std::fs::write(&fixture, synthetic_series_v2_mbox()).expect("write fixture");

    let mock_lei = dir.path().join("mock-lei");
    write_exec_script(
        &mock_lei,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat '{}'\n",
            args_log.display(),
            fixture.display()
        ),
    );

    let runner = CliRunner::new();
    let client = LeiClient::new(
        runner.clone(),
        LeiConfig {
            bin: mock_lei,
            timeout: Duration::from_secs(5),
            ..LeiConfig::default()
        },
    );

    let err = client
        .query_mbox("   ", CancellationToken::new())
        .await
        .expect_err("empty query must fail");
    assert!(matches!(err, MailError::InvalidInput(_)));

    let bytes = client
        .query_mbox("l:linux-riscv", CancellationToken::new())
        .await
        .expect("lei query");
    let logged = std::fs::read_to_string(&args_log).expect("read args log");
    let args: Vec<&str> = logged.lines().collect();
    assert_eq!(
        args,
        vec![
            "q",
            "--no-import-remote",
            "--no-save",
            "-f",
            "mboxrd",
            "--threads",
            "--",
            "l:linux-riscv"
        ]
    );
    assert!(!logged.contains("send-email"));
    assert!(!logged.contains("prep"));
    assert!(!logged.contains("trailers"));

    assert_eq!(parse_mbox(&bytes).expect("parse lei output").len(), 4);

    // Non-zero exit propagates cleanly.
    let fail_lei = dir.path().join("fail-lei");
    write_exec_script(&fail_lei, "#!/bin/sh\necho boom >&2\nexit 7\n");
    let fail_client = LeiClient::new(
        runner.clone(),
        LeiConfig {
            bin: fail_lei,
            timeout: Duration::from_secs(5),
            ..LeiConfig::default()
        },
    );
    let err = fail_client
        .query_mbox("q", CancellationToken::new())
        .await
        .expect_err("non-zero must fail");
    assert!(matches!(
        err,
        MailError::Cli(CliError::NonZeroExit {
            exit_code: Some(7),
            ..
        })
    ));

    // Deterministic timeout via ReadyPipe + paused Tokio clock (no wall-clock race).
    let ready_fifo = dir.path().join("slow-lei.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);
    let slow_lei = dir.path().join("slow-lei");
    write_exec_script(
        &slow_lei,
        &format!(
            "#!/bin/sh\ntrap 'exit 143' TERM\nprintf 'ready\\n' > '{}'\nwhile :; do sleep 1; done\n",
            ready_fifo.display()
        ),
    );
    let slow_client = LeiClient::new(
        runner.clone(),
        LeiConfig {
            bin: slow_lei,
            timeout: Duration::from_secs(5),
            kill_grace: Duration::from_millis(500),
        },
    );
    let task =
        tokio::spawn(async move { slow_client.query_mbox("q", CancellationToken::new()).await });
    ready.wait_ready().await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    let err = task
        .await
        .expect("task join")
        .expect_err("timeout must fail");
    assert!(matches!(err, MailError::Cli(CliError::Timeout { .. })));
    tokio::time::resume();
    runner.shutdown().await;
}

#[tokio::test]
#[cfg(unix)]
async fn b4_client_fetches_safely_rejects_symlink_and_cleans_up() {
    let dir = tempfile::tempdir().expect("tempdir");
    let args_log = dir.path().join("b4.args");
    let outdir_log = dir.path().join("b4.outdir");
    let fixture = dir.path().join("series.mbox");
    std::fs::write(&fixture, synthetic_series_v2_mbox()).expect("write fixture");

    let mock_b4 = dir.path().join("mock-b4");
    write_exec_script(
        &mock_b4,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nprintf '%s' \"$3\" > '{}'\ncp '{}' \"$3/series.mbx\"\n",
            args_log.display(),
            outdir_log.display(),
            fixture.display()
        ),
    );

    let runner = CliRunner::new();
    let client = B4Client::new(
        runner.clone(),
        B4Config {
            bin: mock_b4,
            timeout: Duration::from_secs(5),
            ..B4Config::default()
        },
    );

    let err = client
        .fetch_mbox("--send", CancellationToken::new())
        .await
        .expect_err("leading dash must fail");
    assert!(matches!(err, MailError::InvalidInput(_)));

    let bytes = client
        .fetch_mbox("v2-0@example.org", CancellationToken::new())
        .await
        .expect("b4 fetch");
    let logged = std::fs::read_to_string(&args_log).expect("args");
    assert!(logged.starts_with("mbox\n-o\n"));
    assert!(logged.contains("--\nv2-0@example.org"));
    let temp_dir_used = std::fs::read_to_string(&outdir_log).expect("outdir");
    assert!(!Path::new(&temp_dir_used).exists());
    assert_eq!(parse_mbox(&bytes).expect("parse b4").len(), 4);

    // Symlink placed inside b4 output directory must be rejected.
    let sym_b4 = dir.path().join("sym-b4");
    write_exec_script(
        &sym_b4,
        &format!(
            "#!/bin/sh\nprintf '%s' \"$3\" > '{}'\nln -s '{}' \"$3/evil.mbx\"\n",
            outdir_log.display(),
            fixture.display()
        ),
    );
    let sym_client = B4Client::new(
        runner.clone(),
        B4Config {
            bin: sym_b4,
            timeout: Duration::from_secs(5),
            ..B4Config::default()
        },
    );
    let err = sym_client
        .fetch_mbox("v2-0@example.org", CancellationToken::new())
        .await
        .expect_err("symlink output must be rejected");
    assert!(matches!(err, MailError::InvalidInput(_)));
    let temp_sym = std::fs::read_to_string(&outdir_log).expect("outdir sym");
    assert!(!Path::new(&temp_sym).exists());

    // Empty output dir returns EmptyB4Output.
    let empty_b4 = dir.path().join("empty-b4");
    write_exec_script(
        &empty_b4,
        &format!(
            "#!/bin/sh\nprintf '%s' \"$3\" > '{}'\nexit 0\n",
            outdir_log.display()
        ),
    );
    let empty_client = B4Client::new(
        runner.clone(),
        B4Config {
            bin: empty_b4,
            timeout: Duration::from_secs(5),
            ..B4Config::default()
        },
    );
    let err = empty_client
        .fetch_mbox("v2-0@example.org", CancellationToken::new())
        .await
        .expect_err("empty output must fail");
    assert!(matches!(err, MailError::EmptyB4Output));
    runner.shutdown().await;
}

#[test]
fn parses_iso8859_8bit_identically_in_mbox_and_eml_and_multi_headers() {
    // Raw ISO-8859-1 8bit message containing `café` (0xE9).
    let mut eml_bytes = Vec::new();
    eml_bytes.extend_from_slice(
        b"From: \"Doe, Jane\" <jane@example.org>\n\
          To: Alice <alice@example.org>\n\
          Cc: First <first@example.org>\n\
          Cc: \"Smith, Bob\" <bob@example.org>\n\
          References: <ref-1@example.org>\n\
          References: <ref-2@example.org> <ref-1@example.org>\n\
          Subject: [PATCH] charset test\n\
          MIME-Version: 1.0\n\
          Content-Type: text/plain; charset=iso-8859-1\n\
          Content-Transfer-Encoding: 8bit\n\
          \n\
          caf",
    );
    eml_bytes.push(0xE9);
    eml_bytes.extend_from_slice(b"\n");

    let mut mbox_bytes = b"From jane@example.org Mon Dec 28 00:00:00 2026\n".to_vec();
    mbox_bytes.extend_from_slice(&eml_bytes);

    let from_eml = parse_eml(&eml_bytes).expect("parse eml");
    let from_mbox = parse_mbox(&mbox_bytes).expect("parse mbox");
    assert_eq!(from_mbox.len(), 1);
    let m = &from_mbox[0];

    // Identical decoded UTF-8 text and identical raw-byte fallback Message-ID!
    assert_eq!(from_eml.body_text.trim(), "caf\u{00e9}");
    assert_eq!(m.body_text.trim(), "caf\u{00e9}");
    assert_eq!(from_eml.message_id, m.message_id);

    // Multiple Cc headers flattened and comma display names properly quoted.
    assert_eq!(
        m.cc,
        vec![
            "First <first@example.org>".to_owned(),
            "\"Smith, Bob\" <bob@example.org>".to_owned(),
        ]
    );
    // Multiple References headers merged and deduplicated preserving order.
    assert_eq!(
        m.references,
        vec![
            "ref-1@example.org".to_owned(),
            "ref-2@example.org".to_owned()
        ]
    );
}

#[test]
fn parses_mboxrd_envelopes_crlf_double_escape_and_prose_from() {
    let mut mbox = Vec::new();
    // Leading blank lines, CRLF endings, prose starting with `From ` after blank line,
    // `>>From ` double-escape, and second message without a preceding blank line.
    mbox.extend_from_slice(
        b"\r\n\r\nFrom ada@example.org Mon Dec 28 00:00:00 2026\r\n\
          Message-ID: <m1@example.org>\r\n\
          From: Ada <ada@example.org>\r\n\
          Subject: [PATCH] env test\r\n\
          \r\n\
          Intro paragraph.\r\n\
          \r\n\
          From the benchmark results we saw a win.\r\n\
          >>From double escaped line.\r\n\
          From bob@example.org Mon Dec 28 00:01:00 2026\r\n\
          Message-ID: <m2@example.org>\r\n\
          From: Bob <bob@example.org>\r\n\
          Subject: [PATCH] second message\r\n\
          \r\n\
          Body two.\r\n\r\n",
    );

    let parsed = parse_mbox(&mbox).expect("parse mbox");
    assert_eq!(
        parsed.len(),
        2,
        "must not split prose 'From ' or merge missing blank separator"
    );
    assert!(parsed[0].body_text.contains("From the benchmark results"));
    assert!(
        parsed[0].body_text.contains(">From double escaped line."),
        "mboxrd must strip exactly one '>': {:?}",
        parsed[0].body_text
    );
    assert_eq!(parsed[1].message_id, "m2@example.org");
}

#[test]
fn parses_mboxrd_trailers_diff_and_series_subjects() {
    let messages = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse mbox");
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0].message_id, "v2-0@example.org");
    assert!(messages[0].series.has_patch_tag);
    assert!(messages[0].series.is_cover_letter);
    assert!(messages[0].body_text.contains("From escaped envelope line"));

    assert!(messages[1].has_diff_hunk);
    assert_eq!(
        messages[1].trailers,
        vec![MailTrailer {
            key: "Signed-off-by".to_owned(),
            value: "Ada Lovelace <ada@example.org>".to_owned(),
        }]
    );

    let reply = &messages[3];
    assert!(reply.series.is_reply);
    assert_eq!(reply.trailers.len(), 4);

    let plain = parse_series_subject("General discussion topic");
    assert!(!plain.has_patch_tag);
    let patch = parse_series_subject("[RFC PATCH v3 2/5] net: add helper");
    assert!(patch.has_patch_tag);
    assert_eq!(patch.version, 3);
    assert_eq!(patch.patch_index, Some(2));
    assert_eq!(patch.patch_total, Some(5));
}

#[test]
fn thread_forest_breaks_only_cycle_edges_and_preserves_incoming_chain() {
    // Exact topology: C (earliest) -> A, and A <-> B cycle.
    // Must cut ONLY an edge inside {A, B}, keeping C -> A intact.
    let mbox = concat!(
        "From c@example.org Mon Dec 28 00:00:00 2026\n",
        "Message-ID: <c@example.org>\n",
        "In-Reply-To: <a@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
        "Subject: [PATCH] chain\n",
        "\n",
        "C points to A.\n",
        "\n",
        "From a@example.org Mon Dec 28 00:01:00 2026\n",
        "Message-ID: <a@example.org>\n",
        "In-Reply-To: <b@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:01:00 +0000\n",
        "Subject: [PATCH] cycle\n",
        "\n",
        "A points to B.\n",
        "\n",
        "From b@example.org Mon Dec 28 00:02:00 2026\n",
        "Message-ID: <b@example.org>\n",
        "In-Reply-To: <a@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:02:00 +0000\n",
        "Subject: [PATCH] cycle\n",
        "\n",
        "B points to A.\n",
        "\n",
    );

    let msgs = parse_mbox(mbox.as_bytes()).expect("parse");
    let forest = build_thread_forest(&msgs);
    assert_eq!(
        forest.nodes["c@example.org"].parent_id.as_deref(),
        Some("a@example.org")
    );
    assert_eq!(forest.nodes["a@example.org"].parent_id, None);
    assert_eq!(
        forest.nodes["b@example.org"].parent_id.as_deref(),
        Some("a@example.org")
    );
    assert_eq!(forest.components.len(), 1);
    assert_eq!(forest.components[0].len(), 3);
}

#[test]
fn extracts_file_line_refs_including_dot_slash_and_rejects_bad_suffixes() {
    let body = concat!(
        "Check arch/riscv/mm/tlbflush.c:142, ./src/a.c:12 and (drivers/net/foo.c:88-95).\n",
        "Duplicate arch/riscv/mm/tlbflush.c:142 should only appear once.\n",
        "Ignore foo.c:12abc and foo.c:12- and foo.c:0 and drivers/net/foo.c:95-88.\n",
        "Ignore https://example.com:443, mailto:user@example.org:25, 12:34, From: alice.\n",
    );

    let refs = extract_file_line_refs(body);
    assert_eq!(
        refs,
        vec![
            FileLineRef {
                path: "arch/riscv/mm/tlbflush.c".to_owned(),
                start_line: 142,
                end_line: None,
            },
            FileLineRef {
                path: "src/a.c".to_owned(),
                start_line: 12,
                end_line: None,
            },
            FileLineRef {
                path: "drivers/net/foo.c".to_owned(),
                start_line: 88,
                end_line: Some(95),
            },
        ]
    );

    // Compiler diagnostic `file:line:col[:]` formats (#149).
    let diag_body = concat!(
        "drivers/foo.c:42:15: warning: unused variable\n",
        "include/linux/sched.h:128:3 error here\n",
        "drivers/foo.c:42:15abc ignore\n",
        "drivers/foo.c:42:15:99 ignore\n",
        "drivers/foo.c:0:1: ignore\n",
        "See https://example.com:443/doc:10:2 and From: bob.\n",
    );
    assert_eq!(
        extract_file_line_refs(diag_body),
        vec![
            FileLineRef {
                path: "drivers/foo.c".to_owned(),
                start_line: 42,
                end_line: None,
            },
            FileLineRef {
                path: "include/linux/sched.h".to_owned(),
                start_line: 128,
                end_line: None,
            },
        ]
    );
}

#[test]
fn parses_list_prefixes_compact_patchvn_and_multipart_plain_bodies() {
    let prefixed = parse_series_subject("[Qemu-devel] [PATCH v2 1/3] target/riscv: fix timer");
    assert!(prefixed.has_patch_tag);
    assert!(!prefixed.is_reply);
    assert_eq!(prefixed.version, 2);
    assert_eq!(prefixed.patch_index, Some(1));
    assert_eq!(prefixed.patch_total, Some(3));
    assert_eq!(prefixed.base_subject, "target/riscv: fix timer");

    let list_then_re = parse_series_subject("[Qemu-devel] Re: [PATCH v3 2/3] target/riscv: fix");
    assert!(list_then_re.has_patch_tag);
    assert!(list_then_re.is_reply);
    assert_eq!(list_then_re.version, 3);
    assert_eq!(list_then_re.patch_index, Some(2));
    assert_eq!(list_then_re.base_subject, "target/riscv: fix");

    let compact_1 = parse_series_subject("[PATCHv2 1/3] mm: compact");
    assert!(compact_1.has_patch_tag);
    assert_eq!(compact_1.version, 2);
    assert_eq!(compact_1.patch_index, Some(1));
    assert_eq!(compact_1.patch_total, Some(3));

    let compact_10 = parse_series_subject("[PATCHv10] mm: single");
    assert!(compact_10.has_patch_tag);
    assert_eq!(compact_10.version, 10);
    assert_eq!(compact_10.patch_index, None);

    let compact_rfc = parse_series_subject("[LKML] [rfc patchv3 0/4] mm: cover");
    assert!(compact_rfc.has_patch_tag);
    assert!(compact_rfc.is_cover_letter);
    assert_eq!(compact_rfc.version, 3);
    assert_eq!(compact_rfc.patch_index, Some(0));
    assert_eq!(compact_rfc.patch_total, Some(4));

    let non_patch = parse_series_subject("[feature] allow foo");
    assert!(!non_patch.has_patch_tag);
    assert_eq!(non_patch.base_subject, "[feature] allow foo");

    let keep_inner_bracket = parse_series_subject("[PATCH v2] [API] rename foo");
    assert!(keep_inner_bracket.has_patch_tag);
    assert_eq!(keep_inner_bracket.base_subject, "[API] rename foo");

    let multipart_eml = concat!(
        "From: Ada <ada@example.org>\r\n",
        "To: list@example.org\r\n",
        "Subject: [Qemu-devel] [PATCHv2 1/1] mm: multipart patch\r\n",
        "Message-ID: <mp1@example.org>\r\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=\"bnd\"\r\n",
        "\r\n",
        "--bnd\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "\r\n",
        "Cover text describing the fix.\r\n",
        "\r\n",
        "--bnd\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "\r\n",
        "diff --git a/mm/foo.c b/mm/foo.c\r\n",
        "--- a/mm/foo.c\r\n",
        "+++ b/mm/foo.c\r\n",
        "@@ -1 +1 @@\r\n",
        "-old\r\n",
        "+new\r\n",
        "--bnd--\r\n",
    );
    let parsed = parse_eml(multipart_eml.as_bytes()).expect("parse multipart eml");
    assert!(parsed.body_text.contains("Cover text describing the fix."));
    assert!(parsed
        .body_text
        .contains("diff --git a/mm/foo.c b/mm/foo.c"));
    assert!(parsed.has_diff_hunk);
    assert_eq!(parsed.series.version, 2);
}

#[tokio::test]
async fn reply_mentioning_higher_version_does_not_bump_item_latest_revision() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-rev".to_owned(),
            slug: "linux/rev".to_owned(),
            display_name: "Rev".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    tx.commit().await.expect("commit");

    let v2_mbox = concat!(
        "From ada@example.org Mon Dec 28 00:00:00 2026\n",
        "Message-ID: <rev-v2-0@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:00:00 +0000\n",
        "Subject: [PATCH v2 0/1] mm: guard revision\n",
        "\n",
        "Cover text.\n",
        "\n",
        "From ada@example.org Mon Dec 28 00:01:00 2026\n",
        "Message-ID: <rev-v2-1@example.org>\n",
        "In-Reply-To: <rev-v2-0@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:01:00 +0000\n",
        "Subject: [PATCH v2 1/1] mm: guard revision\n",
        "\n",
        "Patch body.\n",
        "\n",
    );
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-rev".to_owned(),
            subscription_id: None,
            synced_at: 100,
        },
        &parse_mbox(v2_mbox.as_bytes()).expect("parse v2"),
    )
    .await
    .expect("ingest v2");

    let reply_v3_mbox = concat!(
        "From bob@example.org Mon Dec 28 01:00:00 2026\n",
        "Message-ID: <rev-reply-v3@example.org>\n",
        "In-Reply-To: <rev-v2-0@example.org>\n",
        "From: Bob <bob@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
        "Subject: Re: [PATCH v3 0/1] mm: guard revision\n",
        "\n",
        "Looks good, expecting v3 soon!\n",
        "\n",
    );
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-rev".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &parse_mbox(reply_v3_mbox.as_bytes()).expect("parse reply v3"),
    )
    .await
    .expect("ingest reply v3");

    let items: Vec<_> = db
        .list_items(None)
        .await
        .expect("list items")
        .into_iter()
        .filter(|i| i.repo_id == "repo-rev")
        .collect();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].latest_revision, "v2");
    assert_eq!(items[0].title, "[PATCH v2 0/1] mm: guard revision");

    // Brand-new batch containing both `[PATCH v2]` and `Re: [PATCH v3]` must pick `v2`.
    let mixed_mbox = concat!(
        "From carol@example.org Mon Dec 28 02:00:00 2026\n",
        "Message-ID: <mix-v2-0@example.org>\n",
        "From: Carol <carol@example.org>\n",
        "Date: Mon, 28 Dec 2026 02:00:00 +0000\n",
        "Subject: [PATCH v2 0/1] net: mixed batch\n",
        "\n",
        "Cover.\n",
        "\n",
        "From dave@example.org Mon Dec 28 02:05:00 2026\n",
        "Message-ID: <mix-reply-v3@example.org>\n",
        "In-Reply-To: <mix-v2-0@example.org>\n",
        "From: Dave <dave@example.org>\n",
        "Date: Mon, 28 Dec 2026 02:05:00 +0000\n",
        "Subject: Re: [PATCH v3 0/1] net: mixed batch\n",
        "\n",
        "Reply mentioning v3.\n",
        "\n",
    );
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-rev".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &parse_mbox(mixed_mbox.as_bytes()).expect("parse mixed"),
    )
    .await
    .expect("ingest mixed");

    let mixed_item = db
        .list_items(None)
        .await
        .expect("list")
        .into_iter()
        .find(|i| i.repo_id == "repo-rev" && i.title.contains("net: mixed batch"))
        .expect("mixed item");
    assert_eq!(mixed_item.latest_revision, "v2");
    assert_eq!(mixed_item.title, "[PATCH v2 0/1] net: mixed batch");

    db.close().await;
}

#[tokio::test]
async fn incremental_reply_and_linked_reroll_attach_to_persisted_item() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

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
    .expect("repo");
    tx.commit().await.expect("commit");

    // Batch 1: initial full v2 series.
    let v2 = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &v2,
    )
    .await
    .expect("ingest v2");
    let item = db.list_items(None).await.expect("items").remove(0);

    // Attach local draft/viewed/triage state to the persisted item.
    let mut state_tx = db.begin().await.expect("begin state");
    upsert_draft_tx(
        &mut state_tx,
        &DraftRecord {
            id: "draft-1".to_owned(),
            item_id: item.id.clone(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v2".to_owned()),
            target_message_id: Some("v2-1@example.org".to_owned()),
            reply_to_addr: Some("ada@example.org".to_owned()),
            subject: Some("Re: v2".to_owned()),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Keep me".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: true,
            trailers_json: "[]".to_owned(),
            updated_at: 210,
        },
    )
    .await
    .expect("draft");
    set_file_viewed_tx(
        &mut state_tx,
        &FileViewedStateRecord {
            item_id: item.id.clone(),
            revision: "v2".to_owned(),
            file_path: "arch/riscv/mm/tlbflush.c".to_owned(),
            viewed: true,
            updated_at: 210,
        },
    )
    .await
    .expect("viewed");
    update_item_triage_tx(&mut state_tx, &item.id, TriageState::Archived, None, 210)
        .await
        .expect("triage");
    sqlx::query("UPDATE items SET role = ?1 WHERE id = ?2")
        .bind(ItemRole::Authored.as_str())
        .bind(&item.id)
        .execute(&mut *state_tx)
        .await
        .expect("role");
    state_tx.commit().await.expect("commit state");

    // Batch 2: ONLY a single standalone new reply (whose parent v2-1 is NOT in this batch!).
    let reply_only = concat!(
        "From carol@example.org Mon Dec 28 00:05:00 2026\n",
        "Message-ID: <standalone-reply@example.org>\n",
        "In-Reply-To: <v2-1@example.org>\n",
        "References: <v2-0@example.org> <v2-1@example.org>\n",
        "From: Carol <carol@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:05:00 +0000\n",
        "Subject: Re: [PATCH net-next v2 1/2] riscv: simplify range flush\n",
        "\n",
        "Incremental reply with incremental_fts_token.\n",
    );
    let sum_inc = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &parse_mbox(reply_only.as_bytes()).expect("parse reply"),
    )
    .await
    .expect("ingest incremental reply");
    assert_eq!(sum_inc.items_touched, 1);
    assert_eq!(sum_inc.messages_inserted, 1);
    assert_eq!(db.list_items(None).await.expect("items").len(), 1);
    assert_eq!(
        db.list_mail_messages(&item.id).await.expect("msgs").len(),
        5
    );

    // Batch 3: full replay including v2 + reply -> zero duplicates!
    let replay_mbox = format!("{}{}", synthetic_series_v2_mbox(), reply_only);
    let sum_replay = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 400,
        },
        &parse_mbox(replay_mbox.as_bytes()).expect("parse replay"),
    )
    .await
    .expect("replay");
    assert_eq!(sum_replay.messages_inserted, 0);
    assert_eq!(sum_replay.messages_skipped, 5);
    assert_eq!(db.list_items(None).await.expect("items").len(), 1);

    // Batch 4: linked renamed reroll (v3 replying to v2-0 with a different title).
    let renamed_v3 = concat!(
        "From ada@example.org Mon Dec 28 03:00:00 2026\n",
        "Message-ID: <v3-renamed@example.org>\n",
        "In-Reply-To: <v2-0@example.org>\n",
        "References: <v2-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 03:00:00 +0000\n",
        "Subject: [PATCH net-next v3 0/2] riscv: reworked tlb range invalidation\n",
        "\n",
        "Renamed v3 linked via In-Reply-To.\n",
    );
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 500,
        },
        &parse_mbox(renamed_v3.as_bytes()).expect("parse renamed v3"),
    )
    .await
    .expect("ingest renamed v3");

    let items_final = db.list_items(None).await.expect("items final");
    assert_eq!(items_final.len(), 1);
    assert_eq!(items_final[0].id, item.id);
    assert_eq!(items_final[0].latest_revision, "v3");
    assert_eq!(items_final[0].triage_state, TriageState::Archived);
    assert_eq!(items_final[0].role, ItemRole::Authored);
    assert!(db.get_draft("draft-1").await.expect("draft").is_some());
    assert_eq!(
        db.list_file_viewed_states(&item.id, "v2")
            .await
            .expect("viewed")
            .len(),
        1
    );
    assert_eq!(
        db.search("incremental_fts_token", 10)
            .await
            .expect("fts")
            .len(),
        1
    );
    // Explicitly verify both Snoozed (+ snooze_until) and Archived survive resyncs.
    let mut snooze_tx = db.begin().await.expect("begin snooze");
    update_item_triage_tx(
        &mut snooze_tx,
        &item.id,
        TriageState::Snoozed,
        Some(9999),
        510,
    )
    .await
    .expect("snooze");
    snooze_tx.commit().await.expect("commit snooze");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 520,
        },
        &parse_mbox(reply_only.as_bytes()).expect("parse reply again"),
    )
    .await
    .expect("resync snoozed");
    let snoozed_after = db.get_item(&item.id).await.expect("get").expect("exists");
    assert_eq!(snoozed_after.triage_state, TriageState::Snoozed);
    assert_eq!(snoozed_after.snooze_until, Some(9999));

    db.close().await;
}

#[tokio::test]
async fn out_of_order_patch_then_cover_then_full_replay_keeps_single_item() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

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
    .expect("repo");
    tx.commit().await.expect("commit");

    let all = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");

    // Batch 1: only v2-1 arrives first.
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &all[1..2],
    )
    .await
    .expect("ingest v2-1");
    let items_1 = db.list_items(None).await.expect("items 1");
    assert_eq!(items_1.len(), 1);
    let stable_id = items_1[0].id.clone();

    // Attach local draft, viewed state, Snoozed + snooze_until, and role.
    let mut state_tx = db.begin().await.expect("begin state");
    upsert_draft_tx(
        &mut state_tx,
        &DraftRecord {
            id: "draft-ooo".to_owned(),
            item_id: stable_id.clone(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v2".to_owned()),
            target_message_id: Some("v2-1@example.org".to_owned()),
            reply_to_addr: Some("ada@example.org".to_owned()),
            subject: Some("Re: v2-1".to_owned()),
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Out-of-order draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: true,
            trailers_json: "[]".to_owned(),
            updated_at: 210,
        },
    )
    .await
    .expect("draft");
    set_file_viewed_tx(
        &mut state_tx,
        &FileViewedStateRecord {
            item_id: stable_id.clone(),
            revision: "v2".to_owned(),
            file_path: "arch/riscv/mm/tlbflush.c".to_owned(),
            viewed: true,
            updated_at: 210,
        },
    )
    .await
    .expect("viewed");
    update_item_triage_tx(
        &mut state_tx,
        &stable_id,
        TriageState::Snoozed,
        Some(8888),
        210,
    )
    .await
    .expect("snooze");
    sqlx::query("UPDATE items SET role = ?1 WHERE id = ?2")
        .bind(ItemRole::Authored.as_str())
        .bind(&stable_id)
        .execute(&mut *state_tx)
        .await
        .expect("role");
    state_tx.commit().await.expect("commit state");

    // Batch 2: cover letter v2-0 arrives after v2-1.
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &all[0..1],
    )
    .await
    .expect("ingest v2-0 cover");
    let items_2 = db.list_items(None).await.expect("items 2");
    assert_eq!(items_2.len(), 1);
    assert_eq!(items_2[0].id, stable_id);
    assert!(
        items_2[0].title.contains("0/2"),
        "cover letter should promote item title, got {}",
        items_2[0].title
    );

    // Batch 3: full replay [v2-0..v2-reply-1].
    let sum_full = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 400,
        },
        &all,
    )
    .await
    .expect("full replay");
    assert_eq!(sum_full.messages_inserted, 2);
    assert_eq!(sum_full.messages_skipped, 2);

    let items_3 = db.list_items(None).await.expect("items 3");
    assert_eq!(items_3.len(), 1);
    assert_eq!(items_3[0].id, stable_id);
    assert_eq!(items_3[0].triage_state, TriageState::Snoozed);
    assert_eq!(items_3[0].snooze_until, Some(8888));
    assert_eq!(items_3[0].role, ItemRole::Authored);
    assert_eq!(
        db.list_mail_messages(&stable_id).await.expect("msgs").len(),
        4
    );
    let v2_1_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mail_messages WHERE message_id = 'v2-1@example.org'",
    )
    .fetch_one(db.pool())
    .await
    .expect("count v2-1");
    assert_eq!(v2_1_count, 1, "v2-1 must never be duplicated across items");
    assert!(db.get_draft("draft-ooo").await.expect("draft").is_some());
    assert_eq!(
        db.list_file_viewed_states(&stable_id, "v2")
            .await
            .expect("viewed")
            .len(),
        1
    );

    // Batch 4: unlinked v3 reroll arrives AFTER out-of-order v2-1 -> v2-0 cover promotion.
    let v3 = parse_mbox(synthetic_series_v3_mbox().as_bytes()).expect("parse v3");
    let sum_v3 = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 500,
        },
        &v3,
    )
    .await
    .expect("ingest unlinked v3 reroll");
    assert_eq!(sum_v3.items_touched, 1);
    assert_eq!(sum_v3.messages_inserted, 2);

    let items_4 = db.list_items(None).await.expect("items 4");
    assert_eq!(
        items_4.len(),
        1,
        "unlinked v3 reroll must attach to promoted cover item"
    );
    assert_eq!(items_4[0].id, stable_id);
    assert_eq!(items_4[0].latest_revision, "v3");
    assert_eq!(items_4[0].triage_state, TriageState::Snoozed);
    assert_eq!(items_4[0].snooze_until, Some(8888));
    assert_eq!(items_4[0].role, ItemRole::Authored);
    assert_eq!(
        db.list_mail_messages(&stable_id).await.expect("msgs").len(),
        6
    );
    assert!(db.get_draft("draft-ooo").await.expect("draft").is_some());
    assert_eq!(
        db.list_file_viewed_states(&stable_id, "v2")
            .await
            .expect("viewed")
            .len(),
        1
    );

    // Batch 5: replay v3 -> 0 inserted, 2 skipped.
    let sum_v3_replay = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 600,
        },
        &v3,
    )
    .await
    .expect("replay v3");
    assert_eq!(sum_v3_replay.messages_inserted, 0);
    assert_eq!(sum_v3_replay.messages_skipped, 2);

    db.close().await;
}

#[tokio::test]
async fn cover_bridges_previously_split_sibling_items_without_duplicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let all = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");

    // Simulate two legacy/split sibling items referencing the same missing cover v2-0.
    let mut tx = db.begin().await.expect("begin setup");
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
    .expect("repo");
    for (item_id, ext_id, created_at, msg) in [
        ("item-sib-1", "split:1", 200, &all[1]),
        ("item-sib-2", "split:2", 210, &all[2]),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: item_id.to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: ext_id.to_owned(),
                role: ItemRole::ToReview,
                title: msg.subject.clone(),
                author_name: msg.from_name.clone(),
                author_email: Some(msg.from_addr.clone()),
                latest_revision: "v2".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at,
                updated_at: created_at,
            },
        )
        .await
        .expect("item");
        upsert_synced_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: format!("msg-{item_id}"),
                item_id: item_id.to_owned(),
                message_id: msg.message_id.clone(),
                in_reply_to: msg.in_reply_to.clone(),
                references_json: serde_json::to_string(&msg.references).expect("refs"),
                series_version: Some(i64::from(msg.series.version)),
                patch_index: msg.series.patch_index.map(i64::from),
                patch_total: msg.series.patch_total.map(i64::from),
                from_name: msg.from_name.clone(),
                from_addr: msg.from_addr.clone(),
                to_json: serde_json::to_string(&msg.to).expect("to"),
                cc_json: serde_json::to_string(&msg.cc).expect("cc"),
                subject: msg.subject.clone(),
                body_text: msg.body_text.clone(),
                raw_headers_json: msg.raw_headers_json.clone(),
                sent_at: msg.sent_at,
                created_at,
            },
        )
        .await
        .expect("msg");
    }
    // Local draft on item-sib-1, viewed state and Archived triage on item-sib-2.
    upsert_draft_tx(
        &mut tx,
        &DraftRecord {
            id: "draft-sib".to_owned(),
            item_id: "item-sib-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v2".to_owned()),
            target_message_id: Some("v2-1@example.org".to_owned()),
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Sibling draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 220,
        },
    )
    .await
    .expect("draft sib");
    set_file_viewed_tx(
        &mut tx,
        &FileViewedStateRecord {
            item_id: "item-sib-2".to_owned(),
            revision: "v2".to_owned(),
            file_path: "include/linux/sched.h".to_owned(),
            viewed: true,
            updated_at: 220,
        },
    )
    .await
    .expect("viewed sib");
    update_item_triage_tx(&mut tx, "item-sib-2", TriageState::Archived, None, 220)
        .await
        .expect("archive sib 2");
    tx.commit().await.expect("commit setup");

    // Ingest cover letter v2-0, bridging both sibling items into one primary item.
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &all[0..1],
    )
    .await
    .expect("bridge cover");

    let items = db.list_items(None).await.expect("items");
    assert_eq!(items.len(), 1, "siblings must merge into a single item");
    assert_eq!(items[0].id, "item-sib-1", "earliest item must stay primary");
    assert_eq!(
        items[0].triage_state,
        TriageState::Archived,
        "non-inbox triage from secondary item must be preserved"
    );
    assert_eq!(
        db.list_mail_messages("item-sib-1")
            .await
            .expect("msgs")
            .len(),
        3
    );
    assert!(db.get_draft("draft-sib").await.expect("draft").is_some());
    assert_eq!(
        db.list_file_viewed_states("item-sib-1", "v2")
            .await
            .expect("viewed")
            .len(),
        1
    );
    db.close().await;
}

#[tokio::test]
async fn same_batch_dateless_reply_and_bridging_cover_succeed_without_fk_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let all = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");

    // Pre-create split sibling items referencing missing cover v2-0.
    let mut tx = db.begin().await.expect("begin setup");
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
    .expect("repo");
    for (item_id, ext_id, created_at, msg) in [
        ("item-sib-1", "split:1", 200, &all[1]),
        ("item-sib-2", "split:2", 210, &all[2]),
    ] {
        upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: item_id.to_owned(),
                repo_id: "repo-ml".to_owned(),
                protocol: ProtocolKind::MailingList,
                external_id: ext_id.to_owned(),
                role: ItemRole::ToReview,
                title: msg.subject.clone(),
                author_name: msg.from_name.clone(),
                author_email: Some(msg.from_addr.clone()),
                latest_revision: "v2".to_owned(),
                status: "open".to_owned(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at,
                updated_at: created_at,
            },
        )
        .await
        .expect("item");
        upsert_synced_mail_message_tx(
            &mut tx,
            &MailMessageRecord {
                id: format!("msg-{item_id}"),
                item_id: item_id.to_owned(),
                message_id: msg.message_id.clone(),
                in_reply_to: msg.in_reply_to.clone(),
                references_json: serde_json::to_string(&msg.references).expect("refs"),
                series_version: Some(i64::from(msg.series.version)),
                patch_index: msg.series.patch_index.map(i64::from),
                patch_total: msg.series.patch_total.map(i64::from),
                from_name: msg.from_name.clone(),
                from_addr: msg.from_addr.clone(),
                to_json: serde_json::to_string(&msg.to).expect("to"),
                cc_json: serde_json::to_string(&msg.cc).expect("cc"),
                subject: msg.subject.clone(),
                body_text: msg.body_text.clone(),
                raw_headers_json: msg.raw_headers_json.clone(),
                sent_at: msg.sent_at,
                created_at,
            },
        )
        .await
        .expect("msg");
    }
    upsert_draft_tx(
        &mut tx,
        &DraftRecord {
            id: "draft-sib2".to_owned(),
            item_id: "item-sib-2".to_owned(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v2".to_owned()),
            target_message_id: Some("v2-2@example.org".to_owned()),
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Draft on sib 2".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 220,
        },
    )
    .await
    .expect("draft sib2");
    update_item_triage_tx(&mut tx, "item-sib-2", TriageState::Archived, None, 220)
        .await
        .expect("archive sib2");
    tx.commit().await.expect("commit setup");

    // Batch contains BOTH:
    // 1. A dateless reply (sent_at = 0) referencing ONLY v2-2 (in item-sib-2), AND
    // 2. The cover letter v2-0 bridging item-sib-1 and item-sib-2.
    let dateless_reply = parse_eml(
        concat!(
            "Message-ID: <dateless-reply@example.org>\n",
            "In-Reply-To: <v2-2@example.org>\n",
            "From: Carol <carol@example.org>\n",
            "Subject: Re: [PATCH net-next v2 2/2] riscv: drop unused helper\n",
            "\n",
            "No Date header reply.\n",
        )
        .as_bytes(),
    )
    .expect("parse dateless reply");
    assert_eq!(dateless_reply.sent_at, 0);

    let batch = vec![dateless_reply, all[0].clone()];
    let summary = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &batch,
    )
    .await
    .expect("batch with dateless reply and bridging cover must succeed");
    assert_eq!(summary.items_touched, 1);
    assert_eq!(summary.messages_inserted, 2);

    let items = db.list_items(None).await.expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "item-sib-1");
    assert_eq!(items[0].triage_state, TriageState::Archived);
    assert_eq!(
        db.list_mail_messages("item-sib-1")
            .await
            .expect("msgs")
            .len(),
        4
    );
    assert!(db.get_draft("draft-sib2").await.expect("draft").is_some());
    db.close().await;
}

#[tokio::test]
async fn empty_db_siblings_sharing_missing_parent_collapse_on_first_import() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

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
    .expect("repo");
    tx.commit().await.expect("commit");

    let all = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");

    // First import into an EMPTY database with only siblings v2-1 and v2-2
    // (different titles, both referencing missing parent v2-0).
    let first = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &all[1..3],
    )
    .await
    .expect("first sibling import");
    assert_eq!(first.items_touched, 1);
    assert_eq!(first.messages_inserted, 2);

    let items_first = db.list_items(None).await.expect("items first");
    assert_eq!(
        items_first.len(),
        1,
        "siblings sharing a missing parent must collapse on first import"
    );
    let item_id = items_first[0].id.clone();

    // Second identical replay keeps the exact same item_id and 2 unique messages.
    let second = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &all[1..3],
    )
    .await
    .expect("second sibling replay");
    assert_eq!(second.items_touched, 1);
    assert_eq!(second.messages_inserted, 0);
    assert_eq!(second.messages_skipped, 2);

    let items_second = db.list_items(None).await.expect("items second");
    assert_eq!(items_second.len(), 1);
    assert_eq!(items_second[0].id, item_id);
    assert_eq!(
        db.list_mail_messages(&item_id).await.expect("msgs").len(),
        2
    );
    db.close().await;
}

#[tokio::test]
async fn old_cover_replay_does_not_downgrade_external_id_and_historical_key_avoids_pk_collision() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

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
    .expect("repo");
    tx.commit().await.expect("commit");

    // Batch 1: v2 (title A).
    let v2_cover_a = parse_eml(
        concat!(
            "Message-ID: <v2-a@example.org>\n",
            "From: Ada Lovelace <ada@example.org>\n",
            "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
            "Subject: [PATCH v2 0/2] riscv: title alpha\n",
            "\n",
            "Cover v2 alpha.\n",
        )
        .as_bytes(),
    )
    .expect("parse v2 a");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        std::slice::from_ref(&v2_cover_a),
    )
    .await
    .expect("ingest v2 a");
    let original_id = db.list_items(None).await.expect("items")[0].id.clone();

    // Batch 2: linked v3 rename (title B), promoting external_id from A -> B while keeping item.id.
    let v3_cover_b = parse_eml(
        concat!(
            "Message-ID: <v3-b@example.org>\n",
            "In-Reply-To: <v2-a@example.org>\n",
            "References: <v2-a@example.org>\n",
            "From: Ada Lovelace <ada@example.org>\n",
            "Date: Mon, 28 Dec 2026 02:00:00 +0000\n",
            "Subject: [PATCH v3 0/2] riscv: title beta\n",
            "\n",
            "Cover v3 beta.\n",
        )
        .as_bytes(),
    )
    .expect("parse v3 b");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &[v3_cover_b],
    )
    .await
    .expect("ingest v3 b");

    // Batch 3: replay old v2 (title A) cover -> must NOT downgrade external_id or title!
    let replay_old = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 400,
        },
        &[v2_cover_a],
    )
    .await
    .expect("replay old v2 a");
    assert_eq!(replay_old.messages_inserted, 0);
    assert_eq!(replay_old.messages_skipped, 1);
    let after_old_replay = db.list_items(None).await.expect("items");
    assert_eq!(after_old_replay.len(), 1);
    assert_eq!(after_old_replay[0].id, original_id);
    assert_eq!(after_old_replay[0].latest_revision, "v3");
    assert!(after_old_replay[0].title.contains("title beta"));

    // Batch 4: unlinked v4 (title B) must match the preserved B external_id.
    let v4_cover_b = parse_eml(
        concat!(
            "Message-ID: <v4-b@example.org>\n",
            "From: Ada Lovelace <ada@example.org>\n",
            "Date: Mon, 28 Dec 2026 03:00:00 +0000\n",
            "Subject: [PATCH v4 0/2] riscv: title beta\n",
            "\n",
            "Cover v4 beta.\n",
        )
        .as_bytes(),
    )
    .expect("parse v4 b");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 500,
        },
        &[v4_cover_b],
    )
    .await
    .expect("ingest unlinked v4 b");
    let after_v4 = db.list_items(None).await.expect("items");
    assert_eq!(after_v4.len(), 1);
    assert_eq!(after_v4[0].id, original_id);
    assert_eq!(after_v4[0].latest_revision, "v4");
    assert!(after_v4[0].title.contains("title beta"));

    // Batch 5: unlinked brand-new Message-ID carrying historical key A must NOT
    // hit a PRIMARY KEY collision or downgrade from v4/B.
    let late_unlinked_a = parse_eml(
        concat!(
            "Message-ID: <late-unlinked-a@example.org>\n",
            "From: Ada Lovelace <ada@example.org>\n",
            "Date: Mon, 28 Dec 2026 04:00:00 +0000\n",
            "Subject: [PATCH v2 0/2] riscv: title alpha\n",
            "\n",
            "Unlinked historical title alpha resend.\n",
        )
        .as_bytes(),
    )
    .expect("parse late unlinked a");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 600,
        },
        &[late_unlinked_a],
    )
    .await
    .expect("unlinked historical key A must attach without PK collision");

    let final_items = db.list_items(None).await.expect("final items");
    assert_eq!(final_items.len(), 1);
    assert_eq!(final_items[0].id, original_id);
    assert_eq!(final_items[0].latest_revision, "v4");
    assert!(final_items[0].title.contains("title beta"));
    assert_eq!(
        db.list_mail_messages(&original_id)
            .await
            .expect("msgs")
            .len(),
        4
    );
    db.close().await;
}

#[tokio::test]
async fn same_author_independent_series_with_identical_subpatch_titles_never_merge() {
    let alpha_mbox = concat!(
        "From ada@example.org Mon Dec 28 00:00:00 2026\n",
        "Message-ID: <alpha-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
        "Subject: [PATCH 0/1] alpha\n",
        "\n",
        "Alpha cover.\n",
        "\n",
        "From ada@example.org Mon Dec 28 00:01:00 2026\n",
        "Message-ID: <alpha-1@example.org>\n",
        "In-Reply-To: <alpha-0@example.org>\n",
        "References: <alpha-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:01:00 +0000\n",
        "Subject: [PATCH 1/1] cleanup\n",
        "\n",
        "Alpha cleanup sub-patch.\n",
    );
    let beta_mbox = concat!(
        "From ada@example.org Mon Dec 28 00:02:00 2026\n",
        "Message-ID: <beta-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:02:00 +0000\n",
        "Subject: [PATCH 0/1] beta\n",
        "\n",
        "Beta cover.\n",
        "\n",
        "From ada@example.org Mon Dec 28 00:03:00 2026\n",
        "Message-ID: <beta-1@example.org>\n",
        "In-Reply-To: <beta-0@example.org>\n",
        "References: <beta-0@example.org>\n",
        "From: Ada Lovelace <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:03:00 +0000\n",
        "Subject: [PATCH 1/1] cleanup\n",
        "\n",
        "Beta cleanup sub-patch.\n",
    );

    let alpha_msgs = parse_mbox(alpha_mbox.as_bytes()).expect("parse alpha");
    let beta_msgs = parse_mbox(beta_mbox.as_bytes()).expect("parse beta");
    let mut combined = alpha_msgs.clone();
    combined.extend(beta_msgs.clone());

    // Sub-patches 1/1 must NOT record series_external_id in metadata JSON.
    assert!(
        !alpha_msgs[1]
            .raw_headers_json
            .contains("series_external_id"),
        "sub-patch must not persist series_external_id: {}",
        alpha_msgs[1].raw_headers_json
    );
    assert!(alpha_msgs[0]
        .raw_headers_json
        .contains("series_external_id"));

    // Mode 1: same-batch initial import, attach distinct drafts/triage, then replay.
    let dir1 = tempfile::tempdir().expect("tempdir 1");
    let db1 = Database::open(&dir1.path().join("coranto.db"))
        .await
        .expect("open db1");
    let mut tx = db1.begin().await.expect("begin");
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
    .expect("repo");
    tx.commit().await.expect("commit");

    let first = MailIngestor::ingest_messages(
        &db1,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &combined,
    )
    .await
    .expect("initial combined ingest");
    assert_eq!(first.items_touched, 2);
    assert_eq!(first.messages_inserted, 4);

    let items = db1.list_items(None).await.expect("items");
    assert_eq!(items.len(), 2);
    let alpha_item = items
        .iter()
        .find(|i| i.title.contains("alpha"))
        .expect("alpha item");
    let beta_item = items
        .iter()
        .find(|i| i.title.contains("beta"))
        .expect("beta item");
    let alpha_id = alpha_item.id.clone();
    let beta_id = beta_item.id.clone();

    let mut stx = db1.begin().await.expect("begin state");
    upsert_draft_tx(
        &mut stx,
        &DraftRecord {
            id: "draft-alpha".to_owned(),
            item_id: alpha_id.clone(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v1".to_owned()),
            target_message_id: Some("alpha-0@example.org".to_owned()),
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Alpha draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 210,
        },
    )
    .await
    .expect("alpha draft");
    upsert_draft_tx(
        &mut stx,
        &DraftRecord {
            id: "draft-beta".to_owned(),
            item_id: beta_id.clone(),
            protocol: ProtocolKind::MailingList,
            draft_kind: coranto_db::DraftKind::Reply,
            target_revision: Some("v1".to_owned()),
            target_message_id: Some("beta-0@example.org".to_owned()),
            reply_to_addr: None,
            subject: None,
            to_json: "[]".to_owned(),
            cc_json: "[]".to_owned(),
            review_decision: None,
            body_text: "Beta draft".to_owned(),
            inline_comments_json: "[]".to_owned(),
            trim_context: false,
            trailers_json: "[]".to_owned(),
            updated_at: 210,
        },
    )
    .await
    .expect("beta draft");
    update_item_triage_tx(&mut stx, &alpha_id, TriageState::Snoozed, Some(1111), 210)
        .await
        .expect("snooze alpha");
    update_item_triage_tx(&mut stx, &beta_id, TriageState::Archived, None, 210)
        .await
        .expect("archive beta");
    stx.commit().await.expect("commit state");

    let replay = MailIngestor::ingest_messages(
        &db1,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &combined,
    )
    .await
    .expect("replay combined");
    assert_eq!(replay.messages_inserted, 0);
    assert_eq!(replay.messages_skipped, 4);
    assert_eq!(
        db1.list_items(None)
            .await
            .expect("items after replay")
            .len(),
        2
    );
    let alpha_after = db1.get_item(&alpha_id).await.expect("get").expect("alpha");
    let beta_after = db1.get_item(&beta_id).await.expect("get").expect("beta");
    assert_eq!(alpha_after.triage_state, TriageState::Snoozed);
    assert_eq!(alpha_after.snooze_until, Some(1111));
    assert_eq!(beta_after.triage_state, TriageState::Archived);
    assert!(db1.get_draft("draft-alpha").await.expect("da").is_some());
    assert!(db1.get_draft("draft-beta").await.expect("db").is_some());
    db1.close().await;

    // Mode 2: sequential import alpha -> beta -> replay alpha -> replay beta.
    let dir2 = tempfile::tempdir().expect("tempdir 2");
    let db2 = Database::open(&dir2.path().join("coranto.db"))
        .await
        .expect("open db2");
    let mut tx2 = db2.begin().await.expect("begin 2");
    upsert_repository_tx(
        &mut tx2,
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
    .expect("repo 2");
    tx2.commit().await.expect("commit 2");

    for (batch, ts) in [
        (&alpha_msgs, 200),
        (&beta_msgs, 300),
        (&alpha_msgs, 400),
        (&beta_msgs, 500),
    ] {
        MailIngestor::ingest_messages(
            &db2,
            &IngestRequest {
                repo_id: "repo-ml".to_owned(),
                subscription_id: None,
                synced_at: ts,
            },
            batch,
        )
        .await
        .expect("sequential ingest");
    }
    let items2 = db2.list_items(None).await.expect("items 2");
    assert_eq!(items2.len(), 2);
    let total_msgs: usize = {
        let mut count = 0;
        for item in &items2 {
            count += db2.list_mail_messages(&item.id).await.expect("msgs").len();
        }
        count
    };
    assert_eq!(total_msgs, 4);
    db2.close().await;

    // Mode 3: orphan sub-patches arrive first, then covers, then full replay.
    let dir3 = tempfile::tempdir().expect("tempdir 3");
    let db3 = Database::open(&dir3.path().join("coranto.db"))
        .await
        .expect("open db3");
    let mut tx3 = db3.begin().await.expect("begin 3");
    upsert_repository_tx(
        &mut tx3,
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
    .expect("repo 3");
    tx3.commit().await.expect("commit 3");

    // First batch: both orphan sub-patches with identical `[PATCH 1/1] cleanup` title but different parents.
    MailIngestor::ingest_messages(
        &db3,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &[alpha_msgs[1].clone(), beta_msgs[1].clone()],
    )
    .await
    .expect("ingest orphan sub-patches");
    let orphan_items = db3.list_items(None).await.expect("orphan items");
    assert_eq!(
        orphan_items.len(),
        2,
        "orphan sub-patches pointing to different parents must not merge by title"
    );

    // Second batch: both cover letters arrive, each linking strictly to its own sub-patch item.
    MailIngestor::ingest_messages(
        &db3,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &[alpha_msgs[0].clone(), beta_msgs[0].clone()],
    )
    .await
    .expect("ingest covers");
    let after_covers = db3.list_items(None).await.expect("after covers");
    assert_eq!(after_covers.len(), 2);

    // Third batch: full replay preserves both independent items and 2 messages per item.
    MailIngestor::ingest_messages(
        &db3,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 400,
        },
        &[
            alpha_msgs[0].clone(),
            alpha_msgs[1].clone(),
            beta_msgs[0].clone(),
            beta_msgs[1].clone(),
        ],
    )
    .await
    .expect("full replay");
    let final_items = db3.list_items(None).await.expect("final items");
    assert_eq!(final_items.len(), 2);
    let mut msg_id_sets: Vec<Vec<String>> = Vec::new();
    for item in &final_items {
        let mut ids: Vec<String> = db3
            .list_mail_messages(&item.id)
            .await
            .expect("msgs")
            .into_iter()
            .map(|m| m.message_id)
            .collect();
        ids.sort();
        msg_id_sets.push(ids);
    }
    msg_id_sets.sort();
    assert_eq!(
        msg_id_sets,
        vec![
            vec![
                "alpha-0@example.org".to_owned(),
                "alpha-1@example.org".to_owned()
            ],
            vec![
                "beta-0@example.org".to_owned(),
                "beta-1@example.org".to_owned()
            ],
        ],
        "each series item must hold strictly its own cover and sub-patch"
    );
    db3.close().await;
}

#[tokio::test]
async fn separates_different_authors_and_no_subject_while_merging_same_author_resends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "lkml".to_owned(),
            display_name: "LKML".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    tx.commit().await.expect("commit");

    let mbox = concat!(
        "From alice@example.org Mon Dec 28 00:00:00 2026\n",
        "Message-ID: <alice-cleanup@example.org>\n",
        "From: Alice <alice@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:00:00 +0000\n",
        "Subject: [PATCH] cleanup\n",
        "\n",
        "Alice patch.\n",
        "\n",
        "From bob@example.org Mon Dec 28 00:01:00 2026\n",
        "Message-ID: <bob-cleanup@example.org>\n",
        "From: Bob <bob@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:01:00 +0000\n",
        "Subject: [PATCH] cleanup\n",
        "\n",
        "Bob patch.\n",
        "\n",
        "From alice@example.org Mon Dec 28 00:02:00 2026\n",
        "Message-ID: <nosub-1@example.org>\n",
        "From: Alice <alice@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:02:00 +0000\n",
        "\n",
        "No subject one.\n",
        "\n",
        "From alice@example.org Mon Dec 28 00:03:00 2026\n",
        "Message-ID: <nosub-2@example.org>\n",
        "From: Alice <alice@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:03:00 +0000\n",
        "\n",
        "No subject two.\n",
    );

    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &parse_mbox(mbox.as_bytes()).expect("parse"),
    )
    .await
    .expect("ingest");
    assert_eq!(
        db.list_items(None).await.expect("items").len(),
        4,
        "different authors and no-subject threads must remain distinct items"
    );

    // Same author broken-chain v2 -> v3 still merges cleanly.
    let v2 = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");
    let v3 = parse_mbox(synthetic_series_v3_mbox().as_bytes()).expect("parse v3");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &v2,
    )
    .await
    .expect("ingest v2");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 400,
        },
        &v3,
    )
    .await
    .expect("ingest v3");
    assert_eq!(db.list_items(None).await.expect("items").len(), 5);
    db.close().await;
}

#[tokio::test]
async fn mismatched_subscription_repo_rolls_back_sync_transaction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-a".to_owned(),
            slug: "repo-a".to_owned(),
            display_name: "Repo A".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo a");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-b".to_owned(),
            slug: "repo-b".to_owned(),
            display_name: "Repo B".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo b");
    upsert_subscription_tx(
        &mut tx,
        &SubscriptionRecord {
            id: "sub-b".to_owned(),
            repo_id: "repo-b".to_owned(),
            kind: "lei".to_owned(),
            query: "l:b".to_owned(),
            enabled: true,
            last_synced_at: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("sub b");
    tx.commit().await.expect("commit");

    let v2 = parse_mbox(synthetic_series_v2_mbox().as_bytes()).expect("parse v2");
    let err = MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-a".to_owned(),
            subscription_id: Some("sub-b".to_owned()),
            synced_at: 999,
        },
        &v2,
    )
    .await
    .expect_err("cross-repo subscription must fail");
    assert!(matches!(err, MailError::InvalidInput(_)));

    // Transaction must have rolled back completely.
    assert!(db.list_items(None).await.expect("items").is_empty());
    assert_eq!(
        db.list_subscriptions("repo-b").await.expect("subs")[0].last_synced_at,
        None
    );
    db.close().await;
}

#[tokio::test]
async fn external_id_conflict_merge_retargets_queued_group_and_preserves_higher_revision() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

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
    .expect("repo");
    tx.commit().await.expect("commit");

    // Seed Item A (v1, old-name) and independent Item B (v5, new-name).
    let item_a_v1 = concat!(
        "From ada@example.org Mon Dec 28 00:00:00 2026\n",
        "Message-ID: <a-v1-0@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 00:00:00 +0000\n",
        "Subject: [PATCH v1 0/1] old-name\n",
        "\n",
        "Cover v1.\n",
    );
    let item_b_v5 = concat!(
        "From ada@example.org Mon Dec 28 01:00:00 2026\n",
        "Message-ID: <b-v5-0@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
        "Subject: [PATCH v5 0/1] new-name\n",
        "\n",
        "Cover v5.\n",
    );
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &parse_mbox(item_a_v1.as_bytes()).expect("parse a"),
    )
    .await
    .expect("ingest a");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 250,
        },
        &parse_mbox(item_b_v5.as_bytes()).expect("parse b"),
    )
    .await
    .expect("ingest b");
    assert_eq!(db.list_items(None).await.expect("items").len(), 2);

    // Single batch contains both:
    // 1. A linked renamed v2 cover for Item A whose promoted external_id collides with Item B.
    // 2. A separate reply targeting Item B (queued as its own ExistingItem group).
    let combined_batch = concat!(
        "From ada@example.org Mon Dec 28 02:00:00 2026\n",
        "Message-ID: <a-v2-0@example.org>\n",
        "In-Reply-To: <a-v1-0@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 02:00:00 +0000\n",
        "Subject: [PATCH v2 0/1] new-name\n",
        "\n",
        "Renamed v2 cover.\n",
        "\n",
        "From bob@example.org Mon Dec 28 02:05:00 2026\n",
        "Message-ID: <b-v5-reply@example.org>\n",
        "In-Reply-To: <b-v5-0@example.org>\n",
        "From: Bob <bob@example.org>\n",
        "Date: Mon, 28 Dec 2026 02:05:00 +0000\n",
        "Subject: Re: [PATCH v5 0/1] new-name\n",
        "\n",
        "Looks good on v5.\n",
    );
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 300,
        },
        &parse_mbox(combined_batch.as_bytes()).expect("parse combined"),
    )
    .await
    .expect("combined batch must retarget queued Item B reply without FK failure");

    let items = db.list_items(None).await.expect("final items");
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].latest_revision, "v5",
        "merging v5 conflict item must not be overwritten back to v2"
    );
    let msgs = db.list_mail_messages(&items[0].id).await.expect("msgs");
    assert_eq!(msgs.len(), 4);
    assert!(msgs
        .iter()
        .any(|m| m.message_id == "b-v5-reply@example.org"));
    db.close().await;
}

#[tokio::test]
async fn strong_component_merge_redirects_later_weak_anchor_component_without_fk_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("coranto.db"))
        .await
        .expect("open db");

    // Seed two separate items:
    // - Item A (earlier): `<sib-a-1@example.org>`
    // - Item B (later): `<sib-b-1@example.org>` with canonical series anchor key for `sib-series`.
    let batch_a = concat!(
        "From ada@example.org Mon Dec 28 01:00:00 2026\n",
        "Message-ID: <sib-a-1@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:00:00 +0000\n",
        "Subject: [PATCH v1 1/1] alpha-only\n",
        "\n",
        "Alpha patch.\n",
    );
    let batch_b = concat!(
        "From ada@example.org Mon Dec 28 01:10:00 2026\n",
        "Message-ID: <sib-b-1@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 01:10:00 +0000\n",
        "Subject: [PATCH v1 0/1] sib-series\n",
        "\n",
        "Beta cover.\n",
    );

    let mut tx = db.begin_immediate().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-ml".to_owned(),
            slug: "linux-riscv".to_owned(),
            display_name: "Linux".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 100,
            updated_at: 100,
        },
    )
    .await
    .expect("repo");
    tx.commit().await.expect("commit");

    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 100,
        },
        &parse_mbox(batch_a.as_bytes()).expect("parse a"),
    )
    .await
    .expect("ingest a");
    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 110,
        },
        &parse_mbox(batch_b.as_bytes()).expect("parse b"),
    )
    .await
    .expect("ingest b");
    assert_eq!(db.list_items(None).await.expect("items").len(), 2);

    // Same batch contains:
    // 1. A bridge message referencing both `<sib-a-1>` and `<sib-b-1>` (merges Item B into Item A, deleting Item B).
    // 2. An unlinked v2 cover letter matching Item B's weak anchor key (`sib-series`).
    // Before #132 fix, component 2 failed with FOREIGN KEY constraint failed referencing deleted Item B.
    let combined = concat!(
        "From bob@example.org Mon Dec 28 02:00:00 2026\n",
        "Message-ID: <bridge@example.org>\n",
        "In-Reply-To: <sib-a-1@example.org>\n",
        "References: <sib-a-1@example.org> <sib-b-1@example.org>\n",
        "From: Bob <bob@example.org>\n",
        "Date: Mon, 28 Dec 2026 02:00:00 +0000\n",
        "Subject: Re: [PATCH v1 1/1] alpha-only\n",
        "\n",
        "Merging A and B.\n",
        "\n",
        "From ada@example.org Mon Dec 28 02:05:00 2026\n",
        "Message-ID: <sib-b-v2-0@example.org>\n",
        "From: Ada <ada@example.org>\n",
        "Date: Mon, 28 Dec 2026 02:05:00 +0000\n",
        "Subject: [PATCH v2 0/1] sib-series\n",
        "\n",
        "Unlinked v2 cover for sibling B.\n",
    );

    MailIngestor::ingest_messages(
        &db,
        &IngestRequest {
            repo_id: "repo-ml".to_owned(),
            subscription_id: None,
            synced_at: 200,
        },
        &parse_mbox(combined.as_bytes()).expect("parse combined"),
    )
    .await
    .expect("weak anchor component must redirect to surviving merged primary without FK failure");

    let items = db.list_items(None).await.expect("final items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].latest_revision, "v2");
    let msgs = db.list_mail_messages(&items[0].id).await.expect("msgs");
    assert_eq!(msgs.len(), 4);
    assert!(msgs
        .iter()
        .any(|m| m.message_id == "sib-b-v2-0@example.org"));
    assert!(msgs.iter().any(|m| m.message_id == "bridge@example.org"));
    db.close().await;
}
