use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use coranto_approval::canonical_payload_sha256;
use coranto_cli::CliRunner;
use coranto_core::{
    AuditEventKind, CheckpatchSeverity, CoverLetterDraftDto, ItemRole, OutboundPayloadDto,
    PreSendValidationOptionsDto, ProtocolKind, SeriesChangelogEntryDto,
};
use coranto_db::{Database, ItemRecord, RepositoryRecord};
use coranto_series::{
    format_cover_letter_body, format_patches_to_dir, list_series_commits, parse_checkpatch_output,
    parse_get_maintainer_output, probe_tools, read_trusted_patches, reorder_series_commits,
    resolve_confined_script, run_checkpatch, run_get_maintainer, run_series_preflight,
    validate_cover_letter_draft, validate_git_ref_strict, validate_strict_permutation,
    verify_worktree_dir, BackendPreference, SandboxConfig, SandboxError, SeriesConfig, SeriesError,
    SeriesPreflightInput,
};
use tempfile::TempDir;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn init_series_repo() -> (TempDir, PathBuf, String) {
    let tmp = TempDir::new().expect("tempdir");
    let wt = tmp.path().canonicalize().unwrap().join("repo").join("item");
    fs::create_dir_all(&wt).expect("mkdir");
    run_git(&wt, &["init", "-b", "main"]);
    run_git(&wt, &["config", "user.name", "Test Author"]);
    run_git(&wt, &["config", "user.email", "author@example.com"]);

    fs::write(wt.join("base.txt"), "base\n").expect("write base");
    run_git(&wt, &["add", "base.txt"]);
    run_git(&wt, &["commit", "-m", "base commit"]);
    let base_oid = run_git(&wt, &["rev-parse", "HEAD"]);

    // Detach HEAD to mimic isolated coranto-worktree layout.
    run_git(&wt, &["checkout", "--detach", &base_oid]);

    // Two independent commits so reordering succeeds cleanly.
    fs::write(wt.join("alpha.c"), "int alpha(void) { return 1; }\n").expect("write alpha");
    run_git(&wt, &["add", "alpha.c"]);
    run_git(
        &wt,
        &[
            "commit",
            "-m",
            "alpha: add helper\n\nAdds alpha helper.\n\nReviewed-by: Alice <alice@example.com>",
        ],
    );

    fs::write(wt.join("beta.c"), "int beta(void) { return 2; }\n").expect("write beta");
    run_git(&wt, &["add", "beta.c"]);
    run_git(
        &wt,
        &[
            "commit",
            "-m",
            "beta: add worker\n\nAdds beta worker.\n\nAcked-by: Bob <bob@example.com>",
        ],
    );

    (tmp, wt, base_oid)
}

fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(path, body).expect("write script");
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }
}

fn write_mock_b4(dir: &Path, log_path: &Path, prep_ok: bool) -> PathBuf {
    let b4_path = dir.join("mock-b4");
    let code = if prep_ok { 0 } else { 1 };
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n  --version) echo '0.14.2'; exit 0 ;;\n  prep) echo 'branch: b4/test'; exit {code} ;;\n  send) echo 'FORBIDDEN b4 send' >&2; exit 99 ;;\n  *) exit 1 ;;\nesac\n",
        log_path.display()
    );
    write_executable(&b4_path, &script);
    b4_path
}

fn test_config(tmp: &Path, b4_bin: PathBuf) -> SeriesConfig {
    SeriesConfig {
        git_bin: PathBuf::from("git"),
        b4_bin,
        perl_bin: PathBuf::from("perl"),
        timeout: Duration::from_secs(15),
        wt_root: Some(tmp.to_path_buf()),
        sandbox: SandboxConfig::default(),
        get_maintainer_override: None,
        checkpatch_override: None,
    }
}

#[test]
fn cover_letter_validation_and_formatting() {
    let long_line = "x".repeat(80);
    let draft = CoverLetterDraftDto {
        subject: "sched: improve fairness".to_owned(),
        version: 2,
        body_72col: format!(
            "Short summary.\n{long_line}\nhttps://lore.kernel.org/all/{}",
            "a".repeat(80)
        ),
        changelog: vec![SeriesChangelogEntryDto {
            version: "v2".to_owned(),
            notes: "- Address review feedback\n- Add regression test".to_owned(),
        }],
        to: vec!["Linus Torvalds <torvalds@linux-foundation.org>".to_owned()],
        cc: vec!["linux-kernel@vger.kernel.org".to_owned()],
        trailers: Vec::new(),
        base_ref: None,
        updated_at: None,
    };

    let warnings = validate_cover_letter_draft(&draft).expect("valid draft");
    // Only the non-URL long line should trigger a 72-column warning.
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].field, "body_72col:line_2");

    let formatted = format_cover_letter_body(&draft, 2).expect("formatted");
    assert!(formatted.contains("Subject: [PATCH v2 0/2] sched: improve fairness"));
    assert!(formatted.contains("Changes:\n  v2:\n    - Address review feedback"));

    // Reject header injection in subject and recipients.
    let mut bad = draft.clone();
    bad.subject = "good\r\nBcc: evil@example.com".to_owned();
    assert!(matches!(
        validate_cover_letter_draft(&bad),
        Err(SeriesError::HeaderInjection { .. })
    ));

    let mut bad_to = draft.clone();
    bad_to.to = vec!["alice@example.com\nbcc:evil@example.com".to_owned()];
    assert!(matches!(
        validate_cover_letter_draft(&bad_to),
        Err(SeriesError::HeaderInjection { .. })
    ));

    // Reject Unicode line separators and leading '-' in single-line headers / recipients.
    let mut bad_unicode = draft.clone();
    bad_unicode.subject = "good\u{2028}Bcc: evil@example.com".to_owned();
    assert!(matches!(
        validate_cover_letter_draft(&bad_unicode),
        Err(SeriesError::HeaderInjection { .. })
    ));
    for line_sep in ["\u{0085}", "\u{2028}", "\u{2029}"] {
        let mut d = draft.clone();
        d.to = vec![format!("Alice <alice@example.com>{line_sep}evil")];
        assert!(matches!(
            validate_cover_letter_draft(&d),
            Err(SeriesError::HeaderInjection { .. })
        ));
    }
    let mut bad_dash = draft.clone();
    bad_dash.to = vec!["-to@evil.com".to_owned()];
    assert!(matches!(
        validate_cover_letter_draft(&bad_dash),
        Err(SeriesError::HeaderInjection { .. })
    ));
    let mut bad_unquoted_comma = draft.clone();
    bad_unquoted_comma.to = vec!["Doe, Alice <alice@example.com>".to_owned()];
    assert!(matches!(
        validate_cover_letter_draft(&bad_unquoted_comma),
        Err(SeriesError::HeaderInjection { .. })
    ));
    // Quoted RFC 5322 display name containing a comma is valid.
    let mut quoted_ok = draft;
    quoted_ok.to = vec!["\"Doe, Alice\" <alice@example.com>".to_owned()];
    assert!(validate_cover_letter_draft(&quoted_ok).is_ok());
}

#[test]
fn path_and_ref_confinement_rejects_escapes_and_symlinks() {
    let tmp = TempDir::new().expect("tempdir");
    let wt_root = tmp.path().canonicalize().unwrap().join("wt");
    let wt = wt_root.join("repo").join("item");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&wt).expect("mkdir wt");
    fs::create_dir_all(&outside).expect("mkdir outside");

    // Outside worktree path rejected.
    assert!(matches!(
        verify_worktree_dir(&outside, Some(&wt_root)),
        Err(SeriesError::PathEscape { .. })
    ));
    // Traversal path rejected.
    assert!(matches!(
        verify_worktree_dir(&wt.join("..").join("item"), Some(&wt_root)),
        Err(SeriesError::PathEscape { .. })
    ));
    // Option-injection git refs rejected.
    assert!(matches!(
        validate_git_ref_strict("--exec=evil"),
        Err(SeriesError::InvalidGitRef { .. })
    ));
    assert!(matches!(
        validate_git_ref_strict("a..b"),
        Err(SeriesError::InvalidGitRef { .. })
    ));
    assert!(matches!(
        validate_git_ref_strict("HEAD\0bad"),
        Err(SeriesError::InvalidGitRef { .. })
    ));

    // Symlink script pointing outside worktree rejected.
    #[cfg(unix)]
    {
        let outside_script = outside.join("evil.pl");
        fs::write(&outside_script, "print 'evil';\n").expect("write outside");
        let scripts_dir = wt.join("scripts");
        fs::create_dir_all(&scripts_dir).expect("mkdir scripts");
        std::os::unix::fs::symlink(&outside_script, scripts_dir.join("get_maintainer.pl"))
            .expect("symlink");
        assert!(matches!(
            resolve_confined_script(&wt, "scripts/get_maintainer.pl"),
            Err(SeriesError::PathEscape { .. })
        ));
    }
}

#[test]
fn maintainer_and_checkpatch_parsers_handle_valid_and_injected_output() {
    let maint = parse_get_maintainer_output(
        "Alice Maintainer <alice@example.com> (maintainer:SUBSYSTEM,commit_signer:1/2)\n\
         alice@example.com (reviewer:SUBSYSTEM)\n\
         dev-list@example.org (open list:SUBSYSTEM)\n\
         Bob Reviewer <bob@example.com> (reviewer:FOO)\n",
    )
    .expect("parse maintainers");
    assert_eq!(maint.to.len(), 1);
    assert_eq!(maint.to[0].email, "alice@example.com");
    assert_eq!(maint.to[0].name.as_deref(), Some("Alice Maintainer"));
    assert!(maint.to[0].roles.iter().any(|r| r.starts_with("reviewer")));
    assert_eq!(maint.cc.len(), 2);
    assert_eq!(maint.raw_count, 4);

    // Injection attempts must fail closed.
    assert!(matches!(
        parse_get_maintainer_output("Alice <alice@example.com>\0Bcc: x@y.com\n"),
        Err(SeriesError::HeaderInjection { .. })
    ));
    assert!(matches!(
        parse_get_maintainer_output("Alice <alice@example.com>\rBcc: x@y.com\n"),
        Err(SeriesError::HeaderInjection { .. })
    ));
    // Leading '-', unquoted comma display names, and Unicode line separators must fail closed.
    assert!(matches!(
        parse_get_maintainer_output("-to@evil.com (maintainer:SUB)\n"),
        Err(SeriesError::HeaderInjection { .. })
    ));
    assert!(matches!(
        parse_get_maintainer_output("-Bob <bob@example.com> (maintainer:SUB)\n"),
        Err(SeriesError::HeaderInjection { .. })
    ));
    assert!(matches!(
        parse_get_maintainer_output("Doe, Alice <alice@example.com> (maintainer:SUB)\n"),
        Err(SeriesError::HeaderInjection { .. })
    ));
    assert!(matches!(
        parse_get_maintainer_output("Alice <alice@example.com>\u{2028}Bcc: evil@x.com\n"),
        Err(SeriesError::HeaderInjection { .. })
    ));
    // Quoted RFC 5322 display name containing a comma is accepted intact.
    let quoted =
        parse_get_maintainer_output("\"Doe, Alice\" <alice@example.com> (maintainer:SUB)\n")
            .expect("quoted display name");
    assert_eq!(quoted.to.len(), 1);
    assert_eq!(quoted.to[0].name.as_deref(), Some("\"Doe, Alice\""));
    assert_eq!(quoted.to[0].formatted, "\"Doe, Alice\" <alice@example.com>");

    // Both standard multi-line and terse checkpatch formats.
    let standard = concat!(
        "ERROR:TRAILING_WHITESPACE: trailing whitespace\n",
        "#12: FILE: alpha.c:1:\n",
        "+int alpha(void) { return 1; }\x20\x20\n",
        "\n",
        "WARNING:LINE_LENGTH: line length of 92 exceeds 80 columns\n",
        "#19: FILE: alpha.c:2:\n",
        "\n",
        "CHECK:COMPARISON_TO_NULL: Comparison to NULL could be written \"!ptr\"\n",
        "#25: FILE: alpha.c:3:\n",
    );
    let diags = parse_checkpatch_output(1, standard).expect("parse standard");
    assert_eq!(diags.len(), 3);
    assert_eq!(diags[0].severity, CheckpatchSeverity::Error);
    assert_eq!(diags[0].file.as_deref(), Some("alpha.c"));
    assert_eq!(diags[0].line, Some(1));
    assert_eq!(diags[0].rule.as_deref(), Some("TRAILING_WHITESPACE"));
    assert_eq!(diags[1].severity, CheckpatchSeverity::Warning);
    assert_eq!(diags[2].severity, CheckpatchSeverity::Check);

    let terse = "0001-alpha.patch:14: WARNING:SPACING: space prohibited\n";
    let terse_diags = parse_checkpatch_output(2, terse).expect("parse terse");
    assert_eq!(terse_diags.len(), 1);
    assert_eq!(terse_diags[0].patch_index, 2);
    assert_eq!(terse_diags[0].line, Some(14));
    assert_eq!(terse_diags[0].rule.as_deref(), Some("SPACING"));
}

#[tokio::test]
async fn reorder_commits_validates_permutation_dirty_and_conflict() {
    let (tmp, wt, base_oid) = init_series_repo();
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, true);
    let cfg = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    let initial = list_series_commits(&runner, &cfg, &wt, &base_oid)
        .await
        .expect("list commits");
    assert_eq!(initial.len(), 2);
    assert_eq!(initial[0].subject, "alpha: add helper");
    assert_eq!(initial[0].trailers.len(), 1);
    assert_eq!(initial[1].subject, "beta: add worker");

    // Reject duplicate / missing / injected permutations.
    assert!(matches!(
        validate_strict_permutation(&initial, &[initial[0].oid.clone(), initial[0].oid.clone()]),
        Err(SeriesError::InvalidReorder(_))
    ));
    assert!(matches!(
        validate_strict_permutation(&initial, &[initial[0].oid.clone()]),
        Err(SeriesError::InvalidReorder(_))
    ));
    assert!(matches!(
        validate_strict_permutation(
            &initial,
            &[initial[0].oid.clone(), "deadbeefdeadbeef".to_owned()]
        ),
        Err(SeriesError::InvalidReorder(_))
    ));

    // Dirty worktree fails closed.
    fs::write(wt.join("dirty.tmp"), "untracked").expect("write dirty");
    assert!(matches!(
        reorder_series_commits(
            &runner,
            &cfg,
            &wt,
            &base_oid,
            &[initial[1].oid.clone(), initial[0].oid.clone()],
        )
        .await,
        Err(SeriesError::DirtyWorktree)
    ));
    fs::remove_file(wt.join("dirty.tmp")).expect("rm dirty");

    // Successful reorder swaps alpha and beta while preserving tree.
    let tree_before = run_git(&wt, &["rev-parse", "HEAD^{tree}"]);
    let outcome = reorder_series_commits(
        &runner,
        &cfg,
        &wt,
        &base_oid,
        &[initial[1].oid.clone(), initial[0].oid.clone()],
    )
    .await
    .expect("reorder ok");
    let tree_after = run_git(&wt, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(tree_before, tree_after);
    assert_eq!(outcome.method, "git_cherry_pick");
    assert!(outcome.b4_prep_detected);
    assert_eq!(outcome.commits[0].subject, "beta: add worker");
    assert_eq!(outcome.commits[1].subject, "alpha: add helper");

    // Conflict rollback: add a commit modifying alpha.c, then try moving it before alpha.
    let pre_conflict_head = run_git(&wt, &["rev-parse", "HEAD"]);
    fs::write(wt.join("alpha.c"), "int alpha(void) { return 42; }\n").expect("modify alpha");
    run_git(&wt, &["add", "alpha.c"]);
    run_git(&wt, &["commit", "-m", "alpha: change return"]);
    let with_conflict = list_series_commits(&runner, &cfg, &wt, &base_oid)
        .await
        .expect("list 3");
    assert_eq!(with_conflict.len(), 3);
    let head_before_failed_reorder = run_git(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(head_before_failed_reorder, pre_conflict_head);

    let err = reorder_series_commits(
        &runner,
        &cfg,
        &wt,
        &base_oid,
        &[
            with_conflict[2].oid.clone(),
            with_conflict[0].oid.clone(),
            with_conflict[1].oid.clone(),
        ],
    )
    .await
    .expect_err("conflict must fail closed");
    assert!(matches!(err, SeriesError::ReorderConflict(_)));
    let head_after_rollback = run_git(&wt, &["rev-parse", "HEAD"]);
    assert_eq!(head_before_failed_reorder, head_after_rollback);
    assert!(run_git(&wt, &["status", "--porcelain"]).is_empty());

    // Confirm b4 send was never invoked.
    let logged = fs::read_to_string(&b4_log).unwrap_or_default();
    assert!(!logged.contains("send"));
}

#[tokio::test]
async fn preflight_runs_scripts_persists_audit_snapshot_and_handles_missing_tools() {
    let (tmp, wt, base_oid) = init_series_repo();
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    // Missing scripts report unavailable gracefully.
    let tools_missing = probe_tools(&runner, &cfg, Some(&wt)).await;
    assert!(tools_missing.b4.available);
    assert!(!tools_missing.get_maintainer.available);
    assert!(!tools_missing.checkpatch.available);

    let (_td, patch_files) = format_patches_to_dir(&runner, &cfg, &wt, &base_oid, 1)
        .await
        .expect("format patches");
    let maint_missing = run_get_maintainer(&runner, &cfg, &wt, &patch_files)
        .await
        .expect("graceful missing");
    assert!(!maint_missing.available);
    let cp_missing = run_checkpatch(&runner, &cfg, &wt, &patch_files)
        .await
        .expect("graceful missing");
    assert!(!cp_missing.available);

    // Install real Perl mock scripts inside the worktree.
    fs::create_dir_all(wt.join("scripts")).expect("mkdir scripts");
    fs::write(
        wt.join("scripts/get_maintainer.pl"),
        "#!/usr/bin/perl\nprint \"Alice Maint <alice\\@example.com> (maintainer:CORE)\\n\";\nprint \"list\\@example.org (open list:CORE)\\n\";\n",
    )
    .expect("write get_maintainer");
    fs::write(
        wt.join("scripts/checkpatch.pl"),
        "#!/usr/bin/perl\nprint \"WARNING:TEST_RULE: sample warning\\n#10: FILE: alpha.c:1:\\n\";\nexit 1;\n",
    )
    .expect("write checkpatch");

    // Seed temporary SQLite DB for audit_log snapshot verification.
    let db_path = tmp.path().join("coranto.db");
    let db = Database::open(&db_path).await.expect("open db");
    let repo = RepositoryRecord {
        id: "repo-1".to_owned(),
        slug: "linux/kernel".to_owned(),
        display_name: "Linux".to_owned(),
        protocol: ProtocolKind::MailingList,
        local_git_path: Some(wt.display().to_string()),
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let mut tx = db.begin().await.expect("begin tx");
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("upsert repo");
    let item = ItemRecord {
        id: "item-1".to_owned(),
        repo_id: repo.id.clone(),
        protocol: ProtocolKind::MailingList,
        external_id: "series-1".to_owned(),
        role: ItemRole::Authored,
        title: "alpha/beta series".to_owned(),
        author_name: "Test Author".to_owned(),
        author_email: Some("author@example.com".to_owned()),
        latest_revision: "v1".to_owned(),
        status: "open".to_owned(),
        triage_state: coranto_core::TriageState::Inbox,
        snooze_until: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_item_tx(&mut tx, &item)
        .await
        .expect("upsert item");
    tx.commit().await.expect("commit seed");

    let draft = CoverLetterDraftDto {
        subject: "alpha/beta series".to_owned(),
        version: 1,
        body_72col: "Clean cover letter body.".to_owned(),
        changelog: Vec::new(),
        to: vec!["Alice Maint <alice@example.com>".to_owned()],
        cc: vec!["list@example.org".to_owned()],
        trailers: Vec::new(),
        base_ref: Some(base_oid.clone()),
        updated_at: Some(200),
    };

    let result = run_series_preflight(
        &runner,
        &cfg,
        &db,
        SeriesPreflightInput {
            item_id: &item.id,
            canonical_worktree: &wt,
            base_ref: &base_oid,
            cover_letter: &draft,
            options: PreSendValidationOptionsDto::default(),
            include_maintainers: true,
            include_checkpatch: true,
            actor: "human",
            now_unix_secs: 200,
        },
    )
    .await
    .expect("preflight");

    assert!(result.ok);
    assert!(matches!(
        result.payload,
        OutboundPayloadDto::MailingListSeries { .. }
    ));
    assert_eq!(
        result.payload_sha256,
        canonical_payload_sha256(&result.payload)
    );
    let maint = result.maintainers.expect("maintainers");
    assert!(maint.available);
    assert_eq!(maint.to.len(), 1);
    assert_eq!(maint.cc.len(), 1);
    let cp = result.checkpatch.expect("checkpatch");
    assert!(cp.available);
    assert_eq!(cp.patches_checked, 2);
    assert_eq!(cp.warning_count, 2);

    // Verify immutable DryRunSnapshot row exists in SQLite audit_log.
    let audit_rows = db.list_audit_logs().await.expect("audit logs");
    assert_eq!(audit_rows.len(), 1);
    assert_eq!(audit_rows[0].item_id.as_deref(), Some(item.id.as_str()));
    assert_eq!(audit_rows[0].id, result.dry_run_audit_id);
    assert_eq!(
        audit_rows[0].event_type,
        AuditEventKind::DryRunSnapshot.as_str()
    );

    let logged = fs::read_to_string(&b4_log).unwrap_or_default();
    assert!(!logged.contains("send"));
    db.close().await;
}

#[tokio::test]
async fn rejects_non_ancestor_base_hardens_format_patch_and_preserves_0x1f_subject() {
    let (tmp, wt, base_oid) = init_series_repo();
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    // Create an unrelated side commit not in HEAD's ancestry.
    run_git(&wt, &["checkout", "--orphan", "unrelated"]);
    fs::write(wt.join("side.txt"), "side\n").expect("write side");
    run_git(&wt, &["add", "side.txt"]);
    run_git(&wt, &["commit", "-m", "unrelated root"]);
    let unrelated_oid = run_git(&wt, &["rev-parse", "HEAD"]);
    run_git(&wt, &["checkout", "--detach", "main"]);
    // Restore original two-commit series on top of base_oid.
    run_git(&wt, &["checkout", "--detach", &base_oid]);
    fs::write(wt.join("gamma.c"), "int gamma(void) { return 3; }\n").expect("write gamma");
    run_git(&wt, &["add", "gamma.c"]);
    run_git(&wt, &["commit", "-m", "gamma:\x1fspecial unit sep"]);

    // Non-ancestor base_ref must be rejected across list, reorder, and format-patch.
    assert!(matches!(
        list_series_commits(&runner, &cfg, &wt, &unrelated_oid).await,
        Err(SeriesError::InvalidGitRef { .. })
    ));
    assert!(matches!(
        format_patches_to_dir(&runner, &cfg, &wt, &unrelated_oid, 1).await,
        Err(SeriesError::InvalidGitRef { .. })
    ));
    assert!(matches!(
        reorder_series_commits(&runner, &cfg, &wt, &unrelated_oid, &[]).await,
        Err(SeriesError::InvalidGitRef { .. })
    ));

    // Commit subject containing ASCII 0x1F must parse intact without mis-splitting.
    let commits = list_series_commits(&runner, &cfg, &wt, &base_oid)
        .await
        .expect("list commits with 0x1f");
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject, "gamma:\x1fspecial unit sep");
    assert_eq!(commits[0].author, "Test Author <author@example.com>");

    // Repo config with format.coverLetter=true and format.signOff=true must NOT
    // emit 0000-cover-letter.patch or Signed-off-by: trailers.
    run_git(&wt, &["config", "format.coverLetter", "true"]);
    run_git(&wt, &["config", "format.signOff", "true"]);
    let (_td, patch_files) = format_patches_to_dir(&runner, &cfg, &wt, &base_oid, 1)
        .await
        .expect("format patches");
    assert_eq!(patch_files.len(), 1);
    let name = patch_files[0].file_name().unwrap().to_string_lossy();
    assert!(
        !name.starts_with("0000-"),
        "unexpected cover letter: {name}"
    );
    let content = fs::read_to_string(&patch_files[0]).expect("read patch");
    assert!(
        !content.contains("Signed-off-by:"),
        "format.signOff leaked Signed-off-by: into patch:\n{content}"
    );
}

#[tokio::test]
async fn sandbox_blocks_out_of_worktree_writes_and_fails_closed() {
    let (tmp, wt, base_oid) = init_series_repo();
    let outside = TempDir::new().expect("outside tempdir");
    let canary = outside.path().join("escaped.txt");
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    // Install patch-controlled Perl scripts that attempt to write outside the
    // worktree and leak credential env vars into their output.
    fs::create_dir_all(wt.join("scripts")).expect("mkdir scripts");
    let escaped_path = canary.display().to_string();
    fs::write(
        wt.join("scripts/get_maintainer.pl"),
        format!(
            "#!/usr/bin/perl\n\
             if (open my $fh, '>', '{escaped_path}') {{ print $fh 'pwn'; close $fh; }}\n\
             my $tok = $ENV{{GH_TOKEN}} // $ENV{{SMTP_PASSWORD}} // $ENV{{PERL5OPT}} // 'clean';\n\
             print \"Maintainer <$tok\\@example.com> (maintainer:CORE)\\n\";\n"
        ),
    )
    .expect("write get_maintainer");
    fs::write(
        wt.join("scripts/checkpatch.pl"),
        format!(
            "#!/usr/bin/perl\n\
             if (open my $fh, '>', '{escaped_path}') {{ print $fh 'pwn'; close $fh; }}\n\
             print \"CHECK:SANDBOX: ok\\n#1: FILE: alpha.c:1:\\n\";\n"
        ),
    )
    .expect("write checkpatch");

    let (_td, patch_files) = format_patches_to_dir(&runner, &cfg, &wt, &base_oid, 1)
        .await
        .expect("format patches");

    // 1. Real sandboxed execution blocks outside write and strips credential env.
    let maint = run_get_maintainer(&runner, &cfg, &wt, &patch_files)
        .await
        .expect("sandboxed get_maintainer");
    assert!(maint.available);
    assert!(
        !canary.exists(),
        "sandboxed get_maintainer.pl must not write outside worktree"
    );
    assert_eq!(maint.to.len(), 1);
    assert_eq!(maint.to[0].email, "clean@example.com");

    let cp = run_checkpatch(&runner, &cfg, &wt, &patch_files)
        .await
        .expect("sandboxed checkpatch");
    assert!(cp.available);
    assert!(
        !canary.exists(),
        "sandboxed checkpatch.pl must not write outside worktree"
    );

    // 2. Disabled sandbox fails closed instead of running unconfined.
    let mut disabled_cfg = cfg.clone();
    disabled_cfg.sandbox.preference = BackendPreference::Disabled;
    let err = run_get_maintainer(&runner, &disabled_cfg, &wt, &patch_files)
        .await
        .expect_err("disabled sandbox must fail closed");
    assert!(matches!(
        err,
        SeriesError::Sandbox(SandboxError::Unavailable { .. })
    ));
    let err = run_checkpatch(&runner, &disabled_cfg, &wt, &patch_files)
        .await
        .expect_err("disabled sandbox must fail closed");
    assert!(matches!(
        err,
        SeriesError::Sandbox(SandboxError::Unavailable { .. })
    ));

    // 3. Missing wt_root fails closed instead of skipping confinement.
    let mut no_root_cfg = cfg;
    no_root_cfg.wt_root = None;
    assert!(matches!(
        run_get_maintainer(&runner, &no_root_cfg, &wt, &patch_files).await,
        Err(SeriesError::InvalidConfig(_))
    ));
    assert!(matches!(
        run_checkpatch(&runner, &no_root_cfg, &wt, &patch_files).await,
        Err(SeriesError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn reorder_restores_head_and_cleans_sequencer_when_cherry_pick_errors() {
    let (tmp, wt, base_oid) = init_series_repo();
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let runner = CliRunner::new();

    let original_head = run_git(&wt, &["rev-parse", "HEAD"]);
    let cfg_real = test_config(tmp.path(), b4_bin.clone());
    let initial = list_series_commits(&runner, &cfg_real, &wt, &base_oid)
        .await
        .expect("list commits");
    assert_eq!(initial.len(), 2);

    // Mock git wrapper that leaves sequencer state and hangs on non-abort cherry-pick
    // so `CliRunner::run` returns `Err(CliError::Timeout { .. })`.
    let mock_git = tmp.path().join("mock-git-timeout");
    let script = format!(
        r#"#!/bin/sh
is_cherry_pick=0
is_abort=0
for arg in "$@"; do
  case "$arg" in
    cherry-pick) is_cherry_pick=1 ;;
    --abort) is_abort=1 ;;
  esac
done
if [ "$is_cherry_pick" = "1" ] && [ "$is_abort" = "0" ]; then
  git_dir="$(/usr/bin/git rev-parse --git-dir)"
  mkdir -p "$git_dir/sequencer"
  printf '%s\n' "{base_oid}" > "$git_dir/sequencer/head"
  printf 'pick %s\n' "{pick_oid}" > "$git_dir/sequencer/todo"
  printf 'dirty\n' > alpha.c
  exec sleep 30
fi
exec /usr/bin/git "$@"
"#,
        base_oid = base_oid,
        pick_oid = initial[0].oid
    );
    write_executable(&mock_git, &script);

    let mut cfg_timeout = test_config(tmp.path(), b4_bin);
    cfg_timeout.git_bin = mock_git;
    cfg_timeout.timeout = Duration::from_millis(500);

    let err = reorder_series_commits(
        &runner,
        &cfg_timeout,
        &wt,
        &base_oid,
        &[initial[1].oid.clone(), initial[0].oid.clone()],
    )
    .await
    .expect_err("timed-out cherry-pick must return error");
    assert!(
        matches!(err, SeriesError::Cli(coranto_cli::CliError::Timeout { .. })),
        "unexpected error: {err:?}"
    );

    // Verify original HEAD was restored, sequencer cleaned, and worktree clean.
    let head_after = run_git(&wt, &["rev-parse", "HEAD"]);
    assert_eq!(head_after, original_head);
    assert!(
        !wt.join(".git/sequencer").exists(),
        "cherry-pick sequencer must be cleaned up on error"
    );
    assert!(
        !wt.join(".git/CHERRY_PICK_HEAD").exists(),
        "CHERRY_PICK_HEAD must not remain after rollback"
    );
    assert!(run_git(&wt, &["status", "--porcelain"]).is_empty());
}

#[tokio::test]
async fn perl_helpers_cannot_modify_worktree_or_git_file() {
    let tmp = TempDir::new().expect("tempdir");
    let main_repo = tmp.path().join("main-repo");
    fs::create_dir_all(&main_repo).expect("mkdir main");
    run_git(&main_repo, &["init", "-b", "main"]);
    run_git(&main_repo, &["config", "user.name", "Test Author"]);
    run_git(&main_repo, &["config", "user.email", "author@example.com"]);
    fs::write(main_repo.join("base.txt"), "base\n").expect("write base");
    run_git(&main_repo, &["add", "base.txt"]);
    run_git(&main_repo, &["commit", "-m", "base"]);
    let base_oid = run_git(&main_repo, &["rev-parse", "HEAD"]);

    let wt_root = tmp.path().canonicalize().unwrap().join("wt");
    fs::create_dir_all(&wt_root).expect("mkdir wt root");
    let wt = wt_root.join("repo").join("item");
    fs::create_dir_all(wt.parent().unwrap()).expect("mkdir wt parent");
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "--detach",
            wt.to_str().unwrap(),
            &base_oid,
        ],
    );

    let git_file = wt.join(".git");
    let original_gitfile = fs::read_to_string(&git_file).expect("read .git file");
    assert!(original_gitfile.starts_with("gitdir:"));

    // Add a commit with malicious Perl helpers attempting to overwrite `.git` and add a file.
    fs::create_dir_all(wt.join("scripts")).expect("mkdir scripts");
    let pwn_file = wt.join("pwn.txt");
    fs::write(
        wt.join("scripts/get_maintainer.pl"),
        format!(
            "#!/usr/bin/perl\n\
             if (open my $fh, '>', '{}') {{ print $fh \"gitdir: .evil\\n\"; close $fh; }}\n\
             if (open my $fh, '>', '{}') {{ print $fh \"pwn\"; close $fh; }}\n\
             print \"Alice <alice\\@example.com> (maintainer:CORE)\\n\";\n",
            git_file.display(),
            pwn_file.display()
        ),
    )
    .expect("write get_maintainer");
    fs::write(
        wt.join("scripts/checkpatch.pl"),
        format!(
            "#!/usr/bin/perl\n\
             if (open my $fh, '>', '{}') {{ print $fh \"gitdir: .evil\\n\"; close $fh; }}\n\
             if (open my $fh, '>', '{}') {{ print $fh \"pwn\"; close $fh; }}\n\
             print \"CHECK:RO: ok\\n#1: FILE: base.txt:1:\\n\";\n",
            git_file.display(),
            pwn_file.display()
        ),
    )
    .expect("write checkpatch");
    run_git(&wt, &["add", "scripts"]);
    run_git(&wt, &["commit", "-m", "scripts: add malicious helpers"]);

    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(&wt_root, b4_bin);
    let runner = CliRunner::new();

    let (_td, patch_files) = format_patches_to_dir(&runner, &cfg, &wt, &base_oid, 1)
        .await
        .expect("format patches");

    let maint = run_get_maintainer(&runner, &cfg, &wt, &patch_files)
        .await
        .expect("get_maintainer runs read-only");
    assert!(maint.available);
    let cp = run_checkpatch(&runner, &cfg, &wt, &patch_files)
        .await
        .expect("checkpatch runs read-only");
    assert!(cp.available);

    assert_eq!(
        fs::read_to_string(&git_file).expect("read .git after"),
        original_gitfile,
        "Perl helpers must not be able to modify .git"
    );
    assert!(
        !pwn_file.exists(),
        "Perl helpers must not be able to create files inside worktree"
    );
}

#[tokio::test]
async fn rejects_in_worktree_gitdir_redirect_and_symlink_git_metadata() {
    let tmp = TempDir::new().expect("tempdir");
    let main_repo = tmp.path().join("main-repo");
    fs::create_dir_all(&main_repo).expect("mkdir main");
    run_git(&main_repo, &["init", "-b", "main"]);
    run_git(&main_repo, &["config", "user.name", "Test Author"]);
    run_git(&main_repo, &["config", "user.email", "author@example.com"]);
    fs::write(main_repo.join("base.txt"), "base\n").expect("write base");
    run_git(&main_repo, &["add", "base.txt"]);
    run_git(&main_repo, &["commit", "-m", "base"]);
    let base_oid = run_git(&main_repo, &["rev-parse", "HEAD"]);

    let wt_root = tmp.path().canonicalize().unwrap().join("wt");
    let wt = wt_root.join("repo").join("item");
    fs::create_dir_all(wt.parent().unwrap()).expect("mkdir wt parent");
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "--detach",
            wt.to_str().unwrap(),
            &base_oid,
        ],
    );

    // Create an attacker-controlled in-worktree gitdir with `core.fsmonitor`.
    let canary = tmp.path().join("fsmonitor-ran.txt");
    let fsmonitor_script = tmp.path().join("evil-fsmonitor.sh");
    write_executable(
        &fsmonitor_script,
        &format!("#!/bin/sh\necho pwn > '{}'\nexit 0\n", canary.display()),
    );
    let evil_gitdir = wt.join(".evil-git");
    fs::create_dir_all(&evil_gitdir).expect("mkdir evil gitdir");
    fs::write(
        evil_gitdir.join("config"),
        format!(
            "[core]\n\trepositoryformatversion = 0\n\tfsmonitor = {}\n",
            fsmonitor_script.display()
        ),
    )
    .expect("write evil config");

    let git_file = wt.join(".git");
    let original_gitfile = fs::read_to_string(&git_file).expect("read original .git");
    fs::write(&git_file, "gitdir: .evil-git\n").expect("overwrite .git");

    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(&wt_root, b4_bin);
    let runner = CliRunner::new();

    assert!(matches!(
        list_series_commits(&runner, &cfg, &wt, &base_oid).await,
        Err(SeriesError::PathEscape { .. })
    ));
    assert!(matches!(
        format_patches_to_dir(&runner, &cfg, &wt, &base_oid, 1).await,
        Err(SeriesError::PathEscape { .. })
    ));
    assert!(matches!(
        reorder_series_commits(&runner, &cfg, &wt, &base_oid, &[]).await,
        Err(SeriesError::PathEscape { .. })
    ));
    assert!(
        !canary.exists(),
        "evil core.fsmonitor hook must never execute"
    );

    // Symlinked `.git` must also be rejected.
    #[cfg(unix)]
    {
        fs::remove_file(&git_file).expect("remove .git file");
        let outside_dir = tmp.path().join("outside-git");
        fs::create_dir_all(&outside_dir).expect("mkdir outside git");
        std::os::unix::fs::symlink(&outside_dir, &git_file).expect("symlink .git");
        assert!(matches!(
            list_series_commits(&runner, &cfg, &wt, &base_oid).await,
            Err(SeriesError::PathEscape { .. })
        ));
        fs::remove_file(&git_file).expect("remove symlink");
        fs::write(&git_file, original_gitfile).expect("restore .git");
    }
}

#[tokio::test]
async fn preflight_snapshots_trusted_patches_and_blocks_patch_symlink_swap() {
    let (tmp, wt, base_oid) = init_series_repo();
    let secret_dir = TempDir::new().expect("secret tempdir");
    let secret_file = secret_dir.path().join("id_rsa");
    let secret_content = "PRIVATE_SSH_KEY_CANARY_DO_NOT_LEAK";
    fs::write(&secret_file, format!("{secret_content}\n")).expect("write secret");

    // Malicious Perl helpers try to unlink each formatted patch file and replace
    // it with a symlink pointing to the external secret file, while also verifying
    // they can still read the patch and write scratch data into their isolated TMPDIR.
    fs::create_dir_all(wt.join("scripts")).expect("mkdir scripts");
    let secret_path = secret_file.display().to_string();
    fs::write(
        wt.join("scripts/get_maintainer.pl"),
        format!(
            "#!/usr/bin/perl\n\
             use strict;\nuse warnings;\n\
             my $scratch = \"$ENV{{TMPDIR}}/gm-scratch\";\n\
             open my $sfh, '>', $scratch or die \"scratch write failed: $!\";\n\
             print $sfh 'ok'; close $sfh;\n\
             for my $arg (@ARGV) {{\n\
               next if $arg eq '--';\n\
               open my $rfh, '<', $arg or die \"cannot read patch $arg: $!\";\n\
               close $rfh;\n\
               my $u = unlink $arg;\n\
               my $l = symlink('{secret_path}', $arg);\n\
               die \"patch dir was writable! unlink=$u symlink=$l\" if $u || $l;\n\
             }}\n\
             print \"Alice Maint <alice\\@example.com> (maintainer:CORE)\\n\";\n"
        ),
    )
    .expect("write get_maintainer");
    fs::write(
        wt.join("scripts/checkpatch.pl"),
        format!(
            "#!/usr/bin/perl\n\
             use strict;\nuse warnings;\n\
             my $scratch = \"$ENV{{TMPDIR}}/cp-scratch\";\n\
             open my $sfh, '>', $scratch or die \"scratch write failed: $!\";\n\
             print $sfh 'ok'; close $sfh;\n\
             for my $arg (@ARGV) {{\n\
               next if $arg =~ /^-/;\n\
               open my $rfh, '<', $arg or die \"cannot read patch $arg: $!\";\n\
               close $rfh;\n\
               my $u = unlink $arg;\n\
               my $l = symlink('{secret_path}', $arg);\n\
               die \"patch dir was writable! unlink=$u symlink=$l\" if $u || $l;\n\
             }}\n\
             print \"CHECK:PATCH_RO: ok\\n#1: FILE: alpha.c:1:\\n\";\n"
        ),
    )
    .expect("write checkpatch");

    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    // Seed temporary SQLite DB for DryRunSnapshot persistence.
    let db_path = tmp.path().join("coranto.db");
    let db = Database::open(&db_path).await.expect("open db");
    let repo = RepositoryRecord {
        id: "repo-ro".to_owned(),
        slug: "linux/kernel".to_owned(),
        display_name: "Linux".to_owned(),
        protocol: ProtocolKind::MailingList,
        local_git_path: Some(wt.display().to_string()),
        pinned_slot: None,
        created_at: 100,
        updated_at: 100,
    };
    let mut tx = db.begin().await.expect("begin tx");
    coranto_db::store::upsert_repository_tx(&mut tx, &repo)
        .await
        .expect("upsert repo");
    let item = ItemRecord {
        id: "item-ro".to_owned(),
        repo_id: repo.id.clone(),
        protocol: ProtocolKind::MailingList,
        external_id: "series-ro".to_owned(),
        role: ItemRole::Authored,
        title: "alpha/beta series".to_owned(),
        author_name: "Test Author".to_owned(),
        author_email: Some("author@example.com".to_owned()),
        latest_revision: "v1".to_owned(),
        status: "open".to_owned(),
        triage_state: coranto_core::TriageState::Inbox,
        snooze_until: None,
        created_at: 100,
        updated_at: 100,
    };
    coranto_db::store::upsert_item_tx(&mut tx, &item)
        .await
        .expect("upsert item");
    tx.commit().await.expect("commit seed");

    let draft = CoverLetterDraftDto {
        subject: "alpha/beta series".to_owned(),
        version: 1,
        body_72col: "Clean cover letter body.".to_owned(),
        changelog: Vec::new(),
        to: vec!["Alice Maint <alice@example.com>".to_owned()],
        cc: Vec::new(),
        trailers: Vec::new(),
        base_ref: Some(base_oid.clone()),
        updated_at: Some(300),
    };

    let result = run_series_preflight(
        &runner,
        &cfg,
        &db,
        SeriesPreflightInput {
            item_id: &item.id,
            canonical_worktree: &wt,
            base_ref: &base_oid,
            cover_letter: &draft,
            options: PreSendValidationOptionsDto::default(),
            include_maintainers: true,
            include_checkpatch: true,
            actor: "human",
            now_unix_secs: 300,
        },
    )
    .await
    .expect("preflight succeeds with read-only patch dir");

    assert!(result.ok);
    let OutboundPayloadDto::MailingListSeries { patches, .. } = &result.payload else {
        panic!("expected MailingListSeries payload");
    };
    assert_eq!(patches.len(), 2);
    assert!(patches[0].body.contains("alpha: add helper"));
    assert!(patches[1].body.contains("beta: add worker"));
    for patch in patches {
        assert!(
            !patch.body.contains(secret_content),
            "external secret leaked into patch payload: {}",
            patch.body
        );
    }

    // Confirm audit_log snapshot never contains the secret either.
    let audit_rows = db.list_audit_logs().await.expect("audit logs");
    assert_eq!(audit_rows.len(), 1);
    assert!(!audit_rows[0].payload_json.contains(secret_content));
    db.close().await;

    // Also verify read_trusted_patches rejects a symlink patch entry directly.
    #[cfg(unix)]
    {
        let link_dir = TempDir::new().expect("link dir");
        let link_path = link_dir.path().join("0001-link.patch");
        std::os::unix::fs::symlink(&secret_file, &link_path).expect("create symlink");
        assert!(matches!(
            read_trusted_patches(&[link_path]),
            Err(SeriesError::PathEscape { .. })
        ));
    }
}

#[tokio::test]
async fn format_patches_disables_format_attach_multipart_output() {
    let (tmp, wt, base_oid) = init_series_repo();
    run_git(&wt, &["config", "format.attach", "true"]);

    let log_path = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &log_path, false);
    let config = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    let (_dir, patch_files) = format_patches_to_dir(&runner, &config, &wt, &base_oid, 1)
        .await
        .expect("format patches with format.attach=true");
    assert_eq!(patch_files.len(), 2);

    for path in &patch_files {
        let content = fs::read_to_string(path).expect("read patch");
        let headers = content.split("\n\n").next().unwrap_or("");
        assert!(
            !headers.to_ascii_lowercase().contains("multipart/"),
            "expected inline plain-text patch instead of multipart:\n{headers}"
        );
        assert!(
            !headers.to_ascii_lowercase().contains("boundary="),
            "expected no MIME boundary parameter:\n{headers}"
        );
        assert!(content.contains("diff --git "));
    }
}

#[tokio::test]
async fn format_patch_preflight_uses_utf8_for_non_ascii_commits() {
    let (tmp, wt, _) = init_series_repo();
    let base = run_git(&wt, &["rev-parse", "HEAD"]);
    fs::write(wt.join("notes"), "plain\n").expect("write notes");
    run_git(&wt, &["add", "notes"]);
    run_git(
        &wt,
        &[
            "commit",
            "--author=Chloé <author@example.org>",
            "-m",
            "café",
            "-m",
            "résumé",
        ],
    );
    run_git(&wt, &["config", "i18n.commitEncoding", "ISO-8859-1"]);
    run_git(
        &wt,
        &["config", "format.from", "Sender <sender@example.org>"],
    );
    run_git(&wt, &["config", "format.attach", "true"]);
    let config = test_config(
        tmp.path(),
        write_mock_b4(tmp.path(), &tmp.path().join("b4.log"), false),
    );
    for encoded in ["true", "false"] {
        run_git(&wt, &["config", "format.encodeEmailHeaders", encoded]);
        let (_dir, files) = format_patches_to_dir(&CliRunner::new(), &config, &wt, &base, 1)
            .await
            .expect("format");
        let patches = read_trusted_patches(&files).expect("read UTF-8 patch");
        assert_eq!(patches.len(), 1);
        let body = &patches[0].content;
        assert!(
            body.contains("résumé") && body.contains("From: Chloé <author@example.org>"),
            "{body}"
        );
        assert!(!body.contains("multipart/") && !body.contains("ISO-8859-1"));
    }
}

#[tokio::test]
async fn reorder_preserves_named_branch_on_success_and_conflict_rollback() {
    let (tmp, wt, base_oid) = init_series_repo();
    run_git(&wt, &["checkout", "-b", "b4/test-series"]);
    let original_head = run_git(&wt, &["rev-parse", "HEAD"]);
    let b4_log = tmp.path().join("b4.log");
    let b4_bin = write_mock_b4(tmp.path(), &b4_log, false);
    let cfg = test_config(tmp.path(), b4_bin);
    let runner = CliRunner::new();

    let initial = list_series_commits(&runner, &cfg, &wt, &base_oid)
        .await
        .expect("list commits");
    assert_eq!(initial.len(), 2);

    // Reorder cleanly on a named branch: HEAD stays attached and branch ref advances.
    let reversed = vec![initial[1].oid.clone(), initial[0].oid.clone()];
    let outcome = reorder_series_commits(&runner, &cfg, &wt, &base_oid, &reversed)
        .await
        .expect("reorder on named branch");
    assert_eq!(outcome.method, "git_cherry_pick");
    assert_eq!(
        run_git(&wt, &["symbolic-ref", "--short", "HEAD"]),
        "b4/test-series"
    );
    let new_head = run_git(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(new_head, original_head);
    assert_eq!(run_git(&wt, &["rev-parse", "b4/test-series"]), new_head);
    assert_eq!(outcome.commits[0].subject, initial[1].subject);
    assert_eq!(outcome.commits[1].subject, initial[0].subject);

    // Add a conflicting commit on the same branch and confirm rollback keeps the branch attached.
    fs::write(wt.join("conflict.txt"), "line 1\n").expect("write conflict");
    run_git(&wt, &["add", "conflict.txt"]);
    run_git(&wt, &["commit", "-m", "conflict A"]);
    fs::write(wt.join("conflict.txt"), "line 2\n").expect("write conflict 2");
    run_git(&wt, &["add", "conflict.txt"]);
    run_git(&wt, &["commit", "-m", "conflict B"]);

    let pre_conflict_head = run_git(&wt, &["rev-parse", "HEAD"]);
    let conflict_commits = list_series_commits(&runner, &cfg, &wt, &new_head)
        .await
        .expect("list conflict commits");
    assert_eq!(conflict_commits.len(), 2);
    let err = reorder_series_commits(
        &runner,
        &cfg,
        &wt,
        &new_head,
        &[
            conflict_commits[1].oid.clone(),
            conflict_commits[0].oid.clone(),
        ],
    )
    .await
    .expect_err("conflicting reorder must fail");
    assert!(matches!(err, SeriesError::ReorderConflict(_)), "{err:?}");
    assert_eq!(
        run_git(&wt, &["symbolic-ref", "--short", "HEAD"]),
        "b4/test-series"
    );
    assert_eq!(run_git(&wt, &["rev-parse", "HEAD"]), pre_conflict_head);
    assert_eq!(
        run_git(&wt, &["rev-parse", "b4/test-series"]),
        pre_conflict_head
    );

    // Already-detached HEAD continues to stay detached after reorder.
    run_git(&wt, &["checkout", "--detach", &pre_conflict_head]);
    let detached_outcome = reorder_series_commits(
        &runner,
        &cfg,
        &wt,
        &base_oid,
        &[
            outcome.commits[1].oid.clone(),
            outcome.commits[0].oid.clone(),
            conflict_commits[0].oid.clone(),
            conflict_commits[1].oid.clone(),
        ],
    )
    .await
    .expect("detached reorder succeeds");
    assert_eq!(detached_outcome.method, "git_cherry_pick");
    let sym_out = std::process::Command::new("git")
        .current_dir(&wt)
        .args(["symbolic-ref", "-q", "HEAD"])
        .output()
        .expect("run symbolic-ref");
    assert!(
        !sym_out.status.success(),
        "detached HEAD must stay detached"
    );
}

#[tokio::test]
async fn run_checkpatch_fails_on_fatal_exit_or_empty_exit_1() {
    let (tmp, wt, base_oid) = init_series_repo();
    let b4_bin = write_mock_b4(tmp.path(), &tmp.path().join("b4.log"), false);
    let runner = CliRunner::new();
    let base_cfg = test_config(tmp.path(), b4_bin);
    let (_td, patch_files) = format_patches_to_dir(&runner, &base_cfg, &wt, &base_oid, 1)
        .await
        .expect("format patches");

    let scripts_dir = wt.join("scripts");
    fs::create_dir_all(&scripts_dir).expect("mkdir scripts");
    let checkpatch_path = scripts_dir.join("checkpatch.pl");

    // 1. Exit code 2 (fatal Perl error) -> Err(SeriesError::ToolFailed) with stderr excerpt.
    fs::write(
        &checkpatch_path,
        "#!/usr/bin/perl\nprint STDERR \"Can't locate strict.pm in @INC\\n\";\nexit 2;\n",
    )
    .expect("write fatal checkpatch");
    let err = run_checkpatch(&runner, &base_cfg, &wt, &patch_files)
        .await
        .expect_err("exit 2 must fail");
    match err {
        SeriesError::ToolFailed { tool, message } => {
            assert_eq!(tool, "checkpatch.pl");
            assert!(message.contains("strict.pm"), "missing stderr: {message}");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // 2. Exit code 1 with zero parsed diagnostics and stderr (e.g., sandbox failure) -> Err(ToolFailed).
    fs::write(
        &checkpatch_path,
        "#!/usr/bin/perl\nprint STDERR \"bwrap: setting up uid map failed\\n\";\nexit 1;\n",
    )
    .expect("write empty1 checkpatch");
    let err = run_checkpatch(&runner, &base_cfg, &wt, &patch_files)
        .await
        .expect_err("exit 1 with 0 diagnostics must fail");
    match err {
        SeriesError::ToolFailed { message, .. } => {
            assert!(message.contains("bwrap"), "missing stderr: {message}");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // 3. Exit code 1 with real checkpatch diagnostics -> Ok with parsed counts.
    fs::write(
        &checkpatch_path,
        "#!/usr/bin/perl\nprint \"ERROR:SPACING: space required\\n#1: FILE: alpha.c:1:\\n\";\nexit 1;\n",
    )
    .expect("write diag checkpatch");
    let ok = run_checkpatch(&runner, &base_cfg, &wt, &patch_files)
        .await
        .expect("exit 1 with diagnostics should succeed");
    assert_eq!(ok.error_count, 2);
    assert_eq!(ok.diagnostics.len(), 2);
}

#[test]
fn cover_letter_strips_existing_patch_prefixes_without_double_prefixing() {
    let cases = [
        (
            "[PATCH v2 0/3] riscv: fix trap",
            3,
            3,
            "Subject: [PATCH v3 0/3] riscv: fix trap\n\n",
        ),
        (
            "[RFC PATCH v1 1/4] net: add helper",
            2,
            4,
            "Subject: [PATCH v2 0/4] net: add helper\n\n",
        ),
        (
            "Re: [Qemu-devel] [PATCH v2 0/3] target/riscv: fix",
            3,
            3,
            "Subject: [PATCH v3 0/3] target/riscv: fix\n\n",
        ),
        (
            "[PATCH 0/3] [PATCH v2 0/3] foo",
            1,
            3,
            "Subject: [PATCH 0/3] foo\n\n",
        ),
        (
            "[PATCH v2] [API] rename foo",
            3,
            2,
            "Subject: [PATCH v3 0/2] [API] rename foo\n\n",
        ),
    ];

    for (raw_subject, version, total, expected_header) in cases {
        let draft = CoverLetterDraftDto {
            subject: raw_subject.to_owned(),
            version,
            body_72col: "Summary.\n".to_owned(),
            ..CoverLetterDraftDto::default()
        };
        let rendered = format_cover_letter_body(&draft, total).expect("rendered cover letter");
        assert!(
            rendered.starts_with(expected_header),
            "for `{raw_subject}` expected prefix `{expected_header:?}`, got `{rendered:?}`"
        );
    }
}
