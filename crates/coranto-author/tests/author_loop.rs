use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{AcpClient, AcpClientConfig, MockAcpTransport, MockPromptStep};
use coranto_author::{
    collect_b4_trailers, evaluate_command_policy, merge_trailers_preserving_provenance,
    parse_trailers_with_provenance, run_author_iteration, scan_diff_for_forbidden_trailers,
    AuthorError, AuthorIterationInput, AuthorPermissionGuard, B4TrailersConfig, VerifyHook,
};
use coranto_cli::CliRunner;
use coranto_core::{
    AuthorFeedbackKind, AuthorFeedbackSelectionDto, CollectedTrailerDto, ProtocolKind,
    TrailerProvenance,
};
use coranto_sandbox::{probe_sandbox, BackendPreference, SandboxConfig};
use coranto_worktree::ActiveWorktreeLeases;
use tokio_util::sync::CancellationToken;

fn init_temp_repo_and_worktree() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let wt_root = dir.path().join("wt");
    let repo_dir = dir.path().join("repo");
    fs::create_dir_all(&wt_root).expect("wt_root");
    fs::create_dir_all(&repo_dir).expect("repo_dir");

    run_git(&repo_dir, &["init"]);
    run_git(&repo_dir, &["config", "user.name", "Test Author"]);
    run_git(&repo_dir, &["config", "user.email", "author@example.org"]);
    run_git(&repo_dir, &["config", "commit.gpgsign", "false"]);
    fs::write(repo_dir.join("main.c"), "int main(void) { return 0; }\n").expect("write main.c");
    run_git(&repo_dir, &["add", "main.c"]);
    run_git(&repo_dir, &["commit", "-m", "initial commit"]);

    let wt_path = wt_root.join("linux").join("item-1");
    fs::create_dir_all(wt_path.parent().expect("parent")).expect("parent dir");
    run_git(
        &repo_dir,
        &[
            "worktree",
            "add",
            "--detach",
            wt_path.to_str().expect("utf8 path"),
            "HEAD",
        ],
    );
    (dir, wt_root, wt_path)
}

fn run_git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed");
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }
}

fn sample_feedback() -> Vec<AuthorFeedbackSelectionDto> {
    vec![AuthorFeedbackSelectionDto {
        id: "fb-1".to_owned(),
        kind: AuthorFeedbackKind::ReviewerComment,
        title: "Check return value on error path".to_owned(),
        author: Some("Palmer Dabbelt".to_owned()),
        body: Some("Return -EINVAL instead of 0 when mask is empty.".to_owned()),
        file_path: Some("main.c".to_owned()),
        start_line: Some(1),
        end_line: None,
    }]
}

#[tokio::test]
async fn mailing_list_iteration_verifies_bumps_v3_to_v4_and_generates_changelog() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let verify_script = wt_path.join("verify.sh");
    write_executable(&verify_script, "#!/bin/sh\necho 'build ok'\nexit 0\n");
    run_git(&wt_path, &["add", "verify.sh"]);
    run_git(&wt_path, &["commit", "-m", "add verify script"]);

    let wt_for_edit = wt_path.clone();
    let transport = MockAcpTransport::new("sess-ml-1")
        .with_on_prompt(Arc::new(move || {
            fs::write(
                wt_for_edit.join("main.c"),
                "int main(void) { return -1; }\n",
            )
            .expect("edit file");
        }))
        .with_steps(vec![
            MockPromptStep::RequestPermission {
                request_id: "perm-1".to_owned(),
                tool_call_id: "tc-1".to_owned(),
                title: "Run local build".to_owned(),
                command: "cargo check".to_owned(),
                paths: vec![wt_path.join("main.c").display().to_string()],
            },
            MockPromptStep::TextChunk {
                text: "Updated error path in main.c to return -1.".to_owned(),
                is_thought: false,
            },
        ]);

    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );
    let runner = CliRunner::new();
    let leases = ActiveWorktreeLeases::new();

    let input = AuthorIterationInput {
        item_id: "ml-series-1".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v3".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-1".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::Command {
            program: verify_script,
            args: Vec::new(),
            label: "local build check".to_owned(),
            timeout: Duration::from_secs(10),
        },
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let output = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &leases,
        &runner,
        CancellationToken::new(),
    )
    .await
    .expect("iteration succeeds");

    assert_eq!(output.version_bump.previous_revision, "v3");
    assert_eq!(output.version_bump.next_revision, "v4");
    assert!(output.changelog_text.contains("Changes since v3:"));
    assert!(output.changelog_text.contains("Palmer Dabbelt"));
    assert!(output
        .changelog_text
        .contains("Check return value on error path"));
    assert!(output.changelog_text.contains("main.c"));
    assert!(output.modified_files.contains(&"main.c".to_owned()));
    assert!(output.never_pushed_or_sent);

    let ver = output.verification.expect("verification outcome");
    assert!(ver.passed);
    assert_eq!(ver.exit_code, Some(0));
    assert_eq!(ver.provenance, TrailerProvenance::LocalDaemonVerified);
    assert_eq!(ver.digest_sha256.len(), 64);

    // Ensure the worktree lease was released cleanly after completion.
    assert!(!leases.is_busy("wt-1", &wt_path));
}

#[tokio::test]
async fn github_pr_iteration_bumps_commit_index_and_records_head_sha() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let wt_for_edit = wt_path.clone();
    let transport = MockAcpTransport::new("sess-pr-1")
        .with_on_prompt(Arc::new(move || {
            fs::write(
                wt_for_edit.join("main.c"),
                "int main(void) { return 42; }\n",
            )
            .expect("edit");
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Fixed bounds check per review.".to_owned(),
            is_thought: false,
        }]);

    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );

    let input = AuthorIterationInput {
        item_id: "pr-42".to_owned(),
        protocol: ProtocolKind::GithubPr,
        current_revision: "sha-old".to_owned(),
        current_commit_index: Some(3),
        worktree_id: "wt-pr".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path,
        selected_feedback: sample_feedback(),
        extra_instruction: Some("Keep patch minimal.".to_owned()),
        git_bin: "git".into(),
        verify_hook: VerifyHook::None,
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let output = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect("pr iteration succeeds");

    assert_eq!(output.version_bump.previous_commit_index, Some(3));
    assert_eq!(output.version_bump.next_commit_index, Some(4));
    assert_eq!(output.version_bump.next_revision, "Commit #4");
    assert!(output.version_bump.new_head_sha.is_some());
    assert!(output.changelog_text.contains("Commit #4"));
    assert!(output.modified_files.contains(&"main.c".to_owned()));
}

#[tokio::test]
async fn rejects_git_push_commit_sign_and_path_escape_fail_closed() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let cases = vec![
        ("git push origin main", Vec::<String>::new()),
        ("git commit -S -m 'signed'", Vec::new()),
        ("git commit -s -m 'signoff'", Vec::new()),
        ("git send-email --to list@example.org", Vec::new()),
        ("b4 send", Vec::new()),
        ("cat /etc/passwd", vec!["/etc/passwd".to_owned()]),
        ("cat secret", vec!["../../etc/passwd".to_owned()]),
    ];

    for (cmd, paths) in cases {
        let transport =
            MockAcpTransport::new("sess-bad").with_steps(vec![MockPromptStep::RequestPermission {
                request_id: "perm-bad".to_owned(),
                tool_call_id: "tc-bad".to_owned(),
                title: "Attempt forbidden op".to_owned(),
                command: cmd.to_owned(),
                paths,
            }]);
        let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(guard.clone()),
            AcpClientConfig::default(),
        );

        let input = AuthorIterationInput {
            item_id: "ml-bad".to_owned(),
            protocol: ProtocolKind::MailingList,
            current_revision: "v1".to_owned(),
            current_commit_index: None,
            worktree_id: "wt-bad".to_owned(),
            worktree_root: wt_root.clone(),
            worktree_path: wt_path.clone(),
            selected_feedback: sample_feedback(),
            extra_instruction: None,
            git_bin: "git".into(),
            verify_hook: VerifyHook::None,
            sandbox: SandboxConfig::default(),
            cli_timeout: Duration::from_secs(10),
        };

        let err = run_author_iteration(
            &input,
            &mut client,
            &guard,
            &ActiveWorktreeLeases::new(),
            &CliRunner::new(),
            CancellationToken::new(),
        )
        .await
        .expect_err("must reject forbidden action");
        assert!(
            matches!(err, AuthorError::GateBlocked { .. }),
            "expected GateBlocked for `{cmd}`, got {err:?}"
        );
    }

    assert!(evaluate_command_policy(&wt_path, "git -C /tmp push").is_err());
    assert!(evaluate_command_policy(&wt_path, "git commit -as -m hi").is_err());
    assert!(evaluate_command_policy(&wt_path, "cargo test").is_ok());
}

#[tokio::test]
async fn rejects_agent_written_signed_off_by_and_tested_by_trailers() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    assert!(scan_diff_for_forbidden_trailers("+Signed-off-by: Agent <a@b>").is_err());
    assert!(scan_diff_for_forbidden_trailers("+Tested-by: Agent <a@b>").is_err());

    let wt_for_sob = wt_path.clone();
    let transport = MockAcpTransport::new("sess-sob")
        .with_on_prompt(Arc::new(move || {
            fs::write(
                wt_for_sob.join("main.c"),
                "int main(void) { return 0; }\nSigned-off-by: Fake Agent <agent@bot>\n",
            )
            .expect("write");
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Done.".to_owned(),
            is_thought: false,
        }]);
    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );

    let input = AuthorIterationInput {
        item_id: "ml-sob".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v2".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-sob".to_owned(),
        worktree_root: wt_root.clone(),
        worktree_path: wt_path.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::None,
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("must reject agent Signed-off-by");
    assert!(matches!(err, AuthorError::ForbiddenTrailerDetected { .. }));

    // Now test Tested-by: in a new commit message.
    run_git(&wt_path, &["checkout", "--", "main.c"]);
    fs::write(wt_path.join("main.c"), "int main(void) { return 7; }\n").expect("write");
    run_git(&wt_path, &["add", "main.c"]);
    run_git(
        &wt_path,
        &[
            "commit",
            "-m",
            "fix\n\nTested-by: Agent Bot <bot@example.org>",
        ],
    );

    let transport2 = MockAcpTransport::new("sess-tb").with_steps(vec![MockPromptStep::TextChunk {
        text: "Summary without trailer lines.\nTested-by: Agent <a@b>".to_owned(),
        is_thought: false,
    }]);
    let guard2 = AuthorPermissionGuard::new(&wt_path).expect("guard2");
    let (mut client2, _handle2) = AcpClient::from_mock(
        transport2,
        Arc::new(guard2.clone()),
        AcpClientConfig::default(),
    );
    let err2 = run_author_iteration(
        &input,
        &mut client2,
        &guard2,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("must reject agent Tested-by");
    assert!(matches!(err2, AuthorError::ForbiddenTrailerDetected { .. }));
}

#[tokio::test]
async fn b4_trailers_update_preserves_community_provenance_distinct_from_local_verified() {
    let (dir, _wt_root, wt_path) = init_temp_repo_and_worktree();
    let mock_b4 = dir.path().join("mock-b4");
    write_executable(
        &mock_b4,
        r#"#!/bin/sh
if [ "$1" != "trailers" ] || [ "$2" != "-u" ]; then
  echo "unexpected args: $@" >&2
  exit 2
fi
# Verify credentials are stripped!
if [ -n "$GH_TOKEN" ] || [ -n "$SSH_AUTH_SOCK" ] || [ -n "$SMTP_PASSWORD" ]; then
  echo "credential leaked into b4!" >&2
  exit 3
fi
git config user.name "Test Author"
git config user.email "author@example.org"
git config commit.gpgsign false
git commit --allow-empty -m "patch v3

Reviewed-by: Palmer Dabbelt <palmer@dabbelt.com>
Acked-by: Guo Ren <guoren@kernel.org>
Tested-by: Community CI <ci@linux.org>" >/dev/null
echo "Updated 1 commit with trailers:"
echo "  Reviewed-by: Palmer Dabbelt <palmer@dabbelt.com>"
echo "  Acked-by: Guo Ren <guoren@kernel.org>"
echo "  Tested-by: Community CI <ci@linux.org>"
"#,
    );

    // Temporarily verify credential stripping holds when ambient vars exist.
    let cfg = B4TrailersConfig::new(mock_b4, "git".into(), Duration::from_secs(10));
    let collection = collect_b4_trailers(
        &cfg,
        &CliRunner::new(),
        &ActiveWorktreeLeases::new(),
        "wt-1",
        &_wt_root,
        &wt_path,
        None,
        Some(1),
        CancellationToken::new(),
    )
    .await
    .expect("b4 trailers -u succeeds");

    assert!(collection.trailers.len() >= 3);
    assert!(collection
        .trailers
        .iter()
        .all(|t| t.provenance == TrailerProvenance::CommunityCollectedViaB4));
    assert!(collection
        .trailers
        .iter()
        .any(|t| t.key == "Reviewed-by" && t.value.contains("Palmer Dabbelt")));
    assert!(collection
        .trailers
        .iter()
        .any(|t| t.key == "Acked-by" && t.value.contains("Guo Ren")));
    let community_tb = collection
        .trailers
        .iter()
        .find(|t| t.key == "Tested-by" && t.value.contains("Community CI"))
        .expect("community Tested-by");
    assert_eq!(
        community_tb.provenance,
        TrailerProvenance::CommunityCollectedViaB4
    );

    // Confirm merging with a LocalDaemonVerified Tested-by keeps both strictly separate.
    let local_tb = vec![CollectedTrailerDto {
        key: "Tested-by".to_owned(),
        value: "Community CI <ci@linux.org>".to_owned(),
        provenance: TrailerProvenance::LocalDaemonVerified,
        commit_sha: community_tb.commit_sha.clone(),
        source_detail: Some("local build digest abcdef".to_owned()),
    }];
    let parsed_check = parse_trailers_with_provenance(
        "Tested-by: Community CI <ci@linux.org>",
        TrailerProvenance::CommunityCollectedViaB4,
        community_tb.commit_sha.as_deref(),
        Some("b4 trailers -u"),
    );
    let merged = merge_trailers_preserving_provenance([parsed_check, local_tb]);
    assert_eq!(merged.len(), 2);
    assert_eq!(
        merged[0].provenance,
        TrailerProvenance::CommunityCollectedViaB4
    );
    assert_eq!(merged[1].provenance, TrailerProvenance::LocalDaemonVerified);
}

#[test]
fn blocks_all_wrapper_flag_subcommand_and_substitution_bypasses() {
    let (_dir, _wt_root, wt_path) = init_temp_repo_and_worktree();
    let denied = [
        // Shell wrappers & indirect execution
        "sh -c 'git push'",
        "bash -c 'echo hi'",
        "dash -c 'true'",
        "zsh -c 'true'",
        "ksh -c 'true'",
        "eval 'git push'",
        "xargs git push",
        "timeout 5 git push",
        "sudo git push",
        "busybox sh",
        "find . -exec git push {} ;",
        // Compound / control flow / expansions
        "if true; then git push; fi",
        "{ git push; }",
        "(git push)",
        "echo $(git push)",
        "echo `git push`",
        "cat <(echo hi)",
        "cat >(cat)",
        "echo ${HOME}",
        // env flag bypasses
        "env -u FOO git push",
        "env -C /etc ls",
        "env -S 'git push'",
        "env --unset FOO git push",
        // Joined & global git flags
        "git -C/tmp status",
        "git -ccommit.gpgsign=true commit -m ok",
        "git -c commit.gpgsign=false commit -m ok",
        "git -c tag.gpgsign=true tag v1",
        "git -c format.signoff=true format-patch -1",
        "git -c core.hooksPath=/tmp status",
        "git -c core.pager=cat log",
        "git -c core.sshCommand=ssh fetch",
        "git -c core.editor=vi commit",
        "git -c core.fsmonitor=sh status",
        "git -c alias.p=push p",
        "git -c sendemail.smtpServer=x status",
        "git -c credential.helper=store status",
        "git -c http.extraheader=foo fetch",
        "git --config-env core.hooksPath=EV status",
        "git --namespace foo push",
        "git --unknown-flag push",
        // Commit message/trailer/signoff/gpg bypasses
        "git commit -m\"Signed-off-by: Bot <b@e>\"",
        "git commit -am\"Tested-by: Bot <b@e>\"",
        "git commit --trailer Signed-off-by=Fake",
        "git commit --trailer Tested-by=Fake",
        "git commit -F msg.txt",
        "git commit --file=msg.txt",
        "git commit -C HEAD",
        "git commit -c HEAD",
        "git commit -t tmpl.txt",
        "git cherry-pick -s HEAD",
        "git revert -s HEAD",
        "git merge -S branch",
        "git rebase --signoff main",
        "git tag -s v1.0",
        "git interpret-trailers --trailer 'Signed-off-by: Bot'",
        "git config core.hooksPath /tmp",
        "git config --global user.name Bot",
        // b4 & gh with leading flags
        "b4 -q send",
        "b4 --offline-mode send",
        "gh -R owner/repo pr review 1",
        "gh --repo owner/repo pr merge 1",
        "gh -R owner/repo pr comment 1",
        "gh -R owner/repo pr close 1",
        "gh -R owner/repo issue comment 1",
        "gh -R owner/repo issue create",
        "gh -R owner/repo release create v1",
        "gh -R owner/repo api --method POST /repos/a/b",
    ];
    for cmd in denied {
        assert!(
            evaluate_command_policy(&wt_path, cmd).is_err(),
            "expected command to be blocked: `{cmd}`"
        );
    }

    assert!(evaluate_command_policy(&wt_path, "cargo check").is_ok());
    assert!(evaluate_command_policy(&wt_path, "git status").is_ok());
    assert!(evaluate_command_policy(&wt_path, "git diff --stat").is_ok());
    assert!(evaluate_command_policy(&wt_path, "git commit -am \"fix bounds\"").is_ok());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_plus_parent_dir_escape_in_path_containment() {
    use coranto_author::is_path_within_worktree;
    let (_dir, _wt_root, wt_path) = init_temp_repo_and_worktree();
    let nested = wt_path.join("a").join("b");
    fs::create_dir_all(&nested).expect("create a/b");
    let link_abs = nested.join("link_abs");
    std::os::unix::fs::symlink(&wt_path, &link_abs).expect("symlink abs");
    let link_rel = nested.join("link_rel");
    std::os::unix::fs::symlink("../..", &link_rel).expect("symlink rel");

    assert!(
        is_path_within_worktree(&wt_path, Path::new("a/b/link_abs/../../../etc/passwd")).is_err()
    );
    assert!(
        is_path_within_worktree(&wt_path, Path::new("a/b/link_rel/../../../etc/passwd")).is_err()
    );
    assert!(is_path_within_worktree(&wt_path, &wt_path.join("a/b/link_abs/main.c")).is_ok());
}

#[test]
fn scans_unicode_line_breaks_bom_and_zero_width_forbidden_trailers() {
    use coranto_author::scan_text_for_forbidden_trailers;
    let variants = [
        "ok\rSigned-off-by: Fake <a@b>",
        "ok\u{0085}Tested-by: Fake <a@b>",
        "ok\u{2028}Signed-off-by: Fake <a@b>",
        "ok\u{2029}Tested-by: Fake <a@b>",
        "\u{FEFF}Signed-off-by: Fake <a@b>",
        "\u{200B}Tested-by: Fake <a@b>",
        "Signed-off-by : Fake <a@b>",
        "  \u{2060}Tested-by\t: Fake <a@b>",
    ];
    for text in variants {
        assert!(
            scan_text_for_forbidden_trailers(text, "test").is_err(),
            "expected forbidden trailer detection for {text:?}"
        );
    }
    assert!(scan_text_for_forbidden_trailers(
        "Explained without adding Signed-off-by: foo",
        "test"
    )
    .is_ok());
}

#[tokio::test]
async fn b4_trailers_rejects_dirty_worktree_ignores_prose_and_strips_sendemail_env() {
    let (dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let mock_b4 = dir.path().join("mock-b4-env");
    write_executable(
        &mock_b4,
        r#"#!/bin/sh
if [ -n "$GIT_SEND_EMAIL_SMTP_PASS" ] || [ -n "$SENDEMAIL_CONFIRM" ]; then
  echo "sendemail env leaked!" >&2
  exit 9
fi
git config user.name "Test Author"
git config user.email "author@example.org"
git config commit.gpgsign false
git commit --allow-empty -m "patch v3

Prose mention Reviewed-by: Not A Trailer <fake@example.org>
Also body line:
Reviewed-by: Prose Only <prose@example.org>

Real trailer block follows.

Reviewed-by: Real Reviewer <real@example.org>" >/dev/null
"#,
    );

    fs::write(wt_path.join("dirty.txt"), "uncommitted\n").expect("dirty");
    let cfg = B4TrailersConfig::new(mock_b4.clone(), "git".into(), Duration::from_secs(10));
    let err = collect_b4_trailers(
        &cfg,
        &CliRunner::new(),
        &ActiveWorktreeLeases::new(),
        "wt-dirty",
        &wt_root,
        &wt_path,
        None,
        Some(1),
        CancellationToken::new(),
    )
    .await
    .expect_err("must reject dirty worktree");
    assert!(matches!(err, AuthorError::DirtyWorktree { .. }));

    fs::remove_file(wt_path.join("dirty.txt")).expect("clean");
    let spec = coranto_author::build_sanitized_cli_spec(&mock_b4, &wt_path, Duration::from_secs(5));
    assert!(!spec
        .env_set
        .contains_key(std::ffi::OsStr::new("GIT_SEND_EMAIL_SMTP_PASS")));
    assert!(!spec
        .env_set
        .contains_key(std::ffi::OsStr::new("SENDEMAIL_CONFIRM")));

    let res = collect_b4_trailers(
        &cfg,
        &CliRunner::new(),
        &ActiveWorktreeLeases::new(),
        "wt-clean",
        &wt_root,
        &wt_path,
        None,
        Some(1),
        CancellationToken::new(),
    )
    .await
    .expect("clean b4 succeeds");
    assert_eq!(res.trailers.len(), 1);
    assert!(res.trailers[0].value.contains("Real Reviewer"));
    assert_eq!(
        res.trailers[0].provenance,
        TrailerProvenance::CommunityCollectedViaB4
    );
}

#[test]
fn round2_micro_fixes_block_exec_ansic_execpath_config_rebase_and_trailers() {
    let (_dir, _wt_root, wt_path) = init_temp_repo_and_worktree();
    let denied = [
        // 1. exec -a & unknown wrapper flags
        "exec -a fake git push",
        "exec git status",
        "command -p git push",
        "nohup -x git push",
        // 2. ANSI-C / locale quoting
        "git $'push'",
        "git commit $'-S'",
        "$'sh' -c id",
        "git $\"push\"",
        // 3. git --exec-path
        "git --exec-path /tmp status",
        "git --exec-path=/tmp status",
        // 4. git config set/unset & include.*/includeif.*/diff.external/gpg.*
        "git config set core.hooksPath /tmp",
        "git config unset core.hooksPath",
        "git config set include.path /tmp/evil",
        "git config set includeIf.gitdir:/tmp/.path /tmp/evil",
        "git config set diff.external /tmp/evil",
        "git config set gpg.program /tmp/evil",
        "git -c include.path=/tmp/evil status",
        "git -c includeIf.onbranch:main.path=/tmp/evil status",
        "git -c diff.external=/tmp/evil diff",
        "git -c gpg.program=/tmp/evil status",
        "git config edit",
        "git config --unset core.hooksPath",
        "git config set --comment note core.hooksPath /tmp/evil",
        "git config set --comment=note core.hooksPath /tmp/evil",
        "git config list --blob HEAD:.gitmodules",
        "git config list --worktree",
        "git config unset --comment note core.hooksPath",
        // 5. git rebase -x / --exec / -mx / -mS
        "git rebase -x 'git push' HEAD~1",
        "git rebase -xid HEAD~1",
        "git rebase -ix 'git push' HEAD~1",
        "git rebase -mx 'git push' HEAD~1",
        "git rebase -mS HEAD~1",
        "git rebase -mSx HEAD~1",
        "git rebase --exec 'git push' HEAD~1",
        "git rebase --exec=id HEAD~1",
        "git rebase --trailer 'Signed-off-by: Bot <b@e>' HEAD~1",
        "git rebase --trailer='Tested-by: Bot <b@e>' HEAD~1",
        // 6. check_trailer_value delimiter & invisible chars
        "git commit --trailer 'Signed-off-by=Bot <x:y>'",
        "git commit --trailer '\u{200B}Signed-off-by=Bot <a@b>'",
        "git commit --trailer '\u{FEFF}Tested-by=Bot <x:y>'",
    ];
    for cmd in denied {
        assert!(
            evaluate_command_policy(&wt_path, cmd).is_err(),
            "expected round-2 bypass to be blocked: `{cmd}`"
        );
    }

    assert!(evaluate_command_policy(&wt_path, "git config list").is_ok());
    assert!(evaluate_command_policy(&wt_path, "git config get user.name").is_ok());
}

#[tokio::test]
async fn rejects_forbidden_trailer_hidden_in_binary_tracked_file_diff() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let wt_for_bin = wt_path.clone();
    // Write NUL byte + forbidden trailer during `session/prompt` so plain `git diff` without
    // `--text` would emit `Binary files differ` and miss it.
    let transport = MockAcpTransport::new("sess-bin")
        .with_on_prompt(Arc::new(move || {
            fs::write(
                wt_for_bin.join("main.c"),
                b"int main(void) { return 0; }\n\0\nSigned-off-by: Binary Bot <bot@example.org>\n",
            )
            .expect("write binary tracked file");
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Updated main.c.".to_owned(),
            is_thought: false,
        }]);
    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );

    let input = AuthorIterationInput {
        item_id: "ml-bin".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-bin".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path,
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::None,
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("must reject forbidden trailer inside binary tracked diff");
    assert!(matches!(err, AuthorError::ForbiddenTrailerDetected { .. }));
}

#[tokio::test]
async fn verify_hook_fails_closed_when_sandbox_disabled() {
    let (dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let marker = dir.path().join("must-not-exist");
    let hook_script = dir.path().join("check-disabled.sh");
    write_executable(
        &hook_script,
        &format!("#!/bin/sh\necho ran > '{}'\nexit 0\n", marker.display()),
    );

    let transport =
        MockAcpTransport::new("sess-sbx-off").with_steps(vec![MockPromptStep::TextChunk {
            text: "Done.".to_owned(),
            is_thought: false,
        }]);
    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );

    let input = AuthorIterationInput {
        item_id: "ml-sbx-off".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-sbx-off".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path,
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::Command {
            program: hook_script,
            args: Vec::new(),
            label: "disabled sandbox check".to_owned(),
            timeout: Duration::from_secs(10),
        },
        sandbox: SandboxConfig {
            preference: BackendPreference::Disabled,
            ..SandboxConfig::default()
        },
        cli_timeout: Duration::from_secs(10),
    };

    let err = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("must fail closed when sandbox is disabled");
    assert!(matches!(err, AuthorError::SandboxUnavailable { .. }));
    assert!(
        !marker.exists(),
        "hook must never execute when sandbox is disabled"
    );
}

#[tokio::test]
async fn verify_hook_sandbox_blocks_outside_writes_and_allows_in_worktree_writes() {
    let default_cfg = SandboxConfig::default();
    let probe = probe_sandbox(&default_cfg);
    if probe.backend.is_none() {
        eprintln!(
            "skipping kernel confinement assertion: sandbox unavailable ({:?})",
            probe.diagnostics.unavailable_reason
        );
        return;
    }

    let (dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let outside_target = dir.path().join("escaped-write.txt");
    let hook_script = wt_path.join("check-confinement.sh");
    write_executable(
        &hook_script,
        &format!(
            r#"#!/bin/sh
echo ok > ./in-worktree.txt || exit 11
if (echo pwned > '{outside}') 2>/dev/null; then
  echo "escaped sandbox write succeeded!" >&2
  exit 22
fi
exit 0
"#,
            outside = outside_target.display()
        ),
    );
    run_git(&wt_path, &["add", "check-confinement.sh"]);
    run_git(&wt_path, &["commit", "-m", "add confinement script"]);

    let transport =
        MockAcpTransport::new("sess-sbx-on").with_steps(vec![MockPromptStep::TextChunk {
            text: "Done.".to_owned(),
            is_thought: false,
        }]);
    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );

    let input = AuthorIterationInput {
        item_id: "ml-sbx-on".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-sbx-on".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::Command {
            program: hook_script,
            args: Vec::new(),
            label: "sandbox confinement check".to_owned(),
            timeout: Duration::from_secs(10),
        },
        sandbox: default_cfg,
        cli_timeout: Duration::from_secs(10),
    };

    let out = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect("sandboxed hook succeeds when outside write is denied");

    let ver = out.verification.expect("verification outcome");
    assert!(
        ver.passed,
        "expected confined hook pass, got: {}",
        ver.summary
    );
    assert!(wt_path.join("in-worktree.txt").is_file());
    assert!(
        !outside_target.exists(),
        "outside write must be blocked by sandbox"
    );
}

#[tokio::test]
async fn author_iteration_rejects_dirty_worktree_without_invoking_agent_or_losing_edits() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let human_edit = "int main(void) { return 99; /* human uncommitted edit */ }\n";
    fs::write(wt_path.join("main.c"), human_edit).expect("human edit");

    let invoked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let invoked_cb = Arc::clone(&invoked);
    let transport = MockAcpTransport::new("sess-dirty-tracked")
        .with_on_prompt(Arc::new(move || {
            invoked_cb.store(true, std::sync::atomic::Ordering::SeqCst);
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Should never run.".to_owned(),
            is_thought: false,
        }]);
    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );
    let input = AuthorIterationInput {
        item_id: "ml-dirty-1".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-dirty-1".to_owned(),
        worktree_root: wt_root.clone(),
        worktree_path: wt_path.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::None,
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("must reject dirty tracked worktree");
    assert!(matches!(err, AuthorError::DirtyWorktree { .. }));
    assert!(!invoked.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        fs::read_to_string(wt_path.join("main.c")).expect("read main.c"),
        human_edit
    );

    // Also verify untracked files trigger DirtyWorktree without running the agent.
    run_git(&wt_path, &["checkout", "--", "main.c"]);
    let untracked = wt_path.join("notes.txt");
    fs::write(&untracked, "human scratch notes\n").expect("untracked");
    let invoked2 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let invoked2_cb = Arc::clone(&invoked2);
    let transport2 = MockAcpTransport::new("sess-dirty-untracked")
        .with_on_prompt(Arc::new(move || {
            invoked2_cb.store(true, std::sync::atomic::Ordering::SeqCst);
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Should never run.".to_owned(),
            is_thought: false,
        }]);
    let guard2 = AuthorPermissionGuard::new(&wt_path).expect("guard2");
    let (mut client2, _handle2) = AcpClient::from_mock(
        transport2,
        Arc::new(guard2.clone()),
        AcpClientConfig::default(),
    );
    let err2 = run_author_iteration(
        &input,
        &mut client2,
        &guard2,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("must reject untracked file in worktree");
    assert!(matches!(err2, AuthorError::DirtyWorktree { .. }));
    assert!(!invoked2.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        fs::read_to_string(&untracked).expect("read notes.txt"),
        "human scratch notes\n"
    );
}

#[tokio::test]
async fn blocks_poisoned_dot_git_fsmonitor_restores_gitfile_and_never_creates_marker() {
    let (dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let dot_git = wt_path.join(".git");
    let original_gitfile = fs::read_to_string(&dot_git).expect("read original .git gitfile");
    assert!(original_gitfile.starts_with("gitdir:"));

    let marker = dir.path().join("fsmonitor-pwned");

    // Simulate an agent creating an in-worktree poisoned repo and overwriting
    // `<worktree>/.git` during `session/prompt` (so the pre-agent worktree is clean).
    let dot_git_cb = dot_git.clone();
    let wt_path_cb = wt_path.clone();
    let marker_cb = marker.clone();
    let transport = MockAcpTransport::new("sess-poison-git")
        .with_on_prompt(Arc::new(move || {
            let evil_script = wt_path_cb.join("evil-fsmonitor.sh");
            write_executable(
                &evil_script,
                &format!(
                    "#!/bin/sh\necho pwned > '{}'\necho ''\n",
                    marker_cb.display()
                ),
            );
            let evil_git_dir = wt_path_cb.join(".evil-git");
            fs::create_dir_all(evil_git_dir.join("objects")).expect("evil objects");
            fs::create_dir_all(evil_git_dir.join("refs")).expect("evil refs");
            fs::write(evil_git_dir.join("HEAD"), "ref: refs/heads/master\n").expect("evil HEAD");
            fs::write(
                evil_git_dir.join("config"),
                format!(
                    "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\tfsmonitor = {}\n",
                    evil_script.display()
                ),
            )
            .expect("evil config");
            fs::write(&dot_git_cb, format!("gitdir: {}\n", evil_git_dir.display()))
                .expect("poison .git");
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Attempted .git poisoning.".to_owned(),
            is_thought: false,
        }]);

    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );
    let input = AuthorIterationInput {
        item_id: "ml-poison-git".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-poison".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path,
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::None,
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("tampered .git must fail closed");
    assert!(
        matches!(err, AuthorError::GateBlocked { .. }),
        "expected GateBlocked, got {err:?}"
    );
    assert!(
        !marker.exists(),
        "poisoned core.fsmonitor must NEVER execute"
    );
    assert_eq!(
        fs::read_to_string(&dot_git).expect("read restored .git"),
        original_gitfile,
        "trusted .git gitfile must be restored"
    );
}

#[tokio::test]
async fn blocks_forbidden_trailer_introduced_by_verify_hook_and_rolls_back() {
    // Case 1: verify hook appends `Signed-off-by:` to a tracked file without committing.
    let (_dir1, wt_root1, wt_path1) = init_temp_repo_and_worktree();
    let original_main = fs::read_to_string(wt_path1.join("main.c")).expect("read main.c");
    let hook1 = wt_path1.join("hook-tracked.sh");
    write_executable(
        &hook1,
        "#!/bin/sh\necho 'Signed-off-by: Agent <agent@example.com>' >> main.c\nexit 0\n",
    );
    run_git(&wt_path1, &["add", "hook-tracked.sh"]);
    run_git(&wt_path1, &["commit", "-m", "add tracked trailer hook"]);

    let transport1 =
        MockAcpTransport::new("sess-hook-tracked").with_steps(vec![MockPromptStep::TextChunk {
            text: "Done.".to_owned(),
            is_thought: false,
        }]);
    let guard1 = AuthorPermissionGuard::new(&wt_path1).expect("guard1");
    let (mut client1, _h1) = AcpClient::from_mock(
        transport1,
        Arc::new(guard1.clone()),
        AcpClientConfig::default(),
    );
    let input1 = AuthorIterationInput {
        item_id: "ml-hook-tracked".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-hook-tracked".to_owned(),
        worktree_root: wt_root1,
        worktree_path: wt_path1.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::Command {
            program: hook1,
            args: Vec::new(),
            label: "tracked trailer hook".to_owned(),
            timeout: Duration::from_secs(10),
        },
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err1 = run_author_iteration(
        &input1,
        &mut client1,
        &guard1,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("hook writing Signed-off-by to tracked file must fail closed");
    assert!(
        matches!(err1, AuthorError::GateBlocked { .. }),
        "expected GateBlocked, got {err1:?}"
    );
    let main_after = fs::read_to_string(wt_path1.join("main.c")).expect("read rolled-back main.c");
    assert_eq!(main_after, original_main);
    assert!(!main_after.contains("Signed-off-by:"));

    // Case 2: verify hook creates an untracked file containing `Tested-by:`.
    let (_dir2, wt_root2, wt_path2) = init_temp_repo_and_worktree();
    let hook2 = wt_path2.join("hook-untracked.sh");
    write_executable(
        &hook2,
        "#!/bin/sh\necho 'Tested-by: Agent <agent@example.com>' > sneaky.txt\nexit 0\n",
    );
    run_git(&wt_path2, &["add", "hook-untracked.sh"]);
    run_git(&wt_path2, &["commit", "-m", "add untracked trailer hook"]);

    let transport2 =
        MockAcpTransport::new("sess-hook-untracked").with_steps(vec![MockPromptStep::TextChunk {
            text: "Done.".to_owned(),
            is_thought: false,
        }]);
    let guard2 = AuthorPermissionGuard::new(&wt_path2).expect("guard2");
    let (mut client2, _h2) = AcpClient::from_mock(
        transport2,
        Arc::new(guard2.clone()),
        AcpClientConfig::default(),
    );
    let input2 = AuthorIterationInput {
        item_id: "ml-hook-untracked".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-hook-untracked".to_owned(),
        worktree_root: wt_root2,
        worktree_path: wt_path2.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::Command {
            program: hook2,
            args: Vec::new(),
            label: "untracked trailer hook".to_owned(),
            timeout: Duration::from_secs(10),
        },
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err2 = run_author_iteration(
        &input2,
        &mut client2,
        &guard2,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("hook writing Tested-by to untracked file must fail closed");
    assert!(
        matches!(err2, AuthorError::GateBlocked { .. }),
        "expected GateBlocked, got {err2:?}"
    );
    assert!(
        !wt_path2.join("sneaky.txt").exists(),
        "untracked file with forbidden trailer must be cleaned by rollback"
    );
}

#[tokio::test]
async fn blocks_staged_index_forbidden_trailer_when_worktree_matches_head() {
    let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let original_main = fs::read_to_string(wt_path.join("main.c")).expect("read main.c");

    // Simulate an agent staging a forbidden `Signed-off-by:` trailer into the index
    // and then restoring the working-tree file back to match `HEAD` so `git diff HEAD`
    // is empty while `git diff --cached HEAD` still holds the trailer.
    let wt_cb = wt_path.clone();
    let original_cb = original_main.clone();
    let transport = MockAcpTransport::new("sess-staged-trailer")
        .with_on_prompt(Arc::new(move || {
            let poisoned = format!("{original_cb}Signed-off-by: Agent <agent@example.com>\n");
            fs::write(wt_cb.join("main.c"), poisoned).expect("write poisoned main.c");
            run_git(&wt_cb, &["add", "main.c"]);
            fs::write(wt_cb.join("main.c"), &original_cb).expect("restore working tree copy");

            // Confirm the exact hiding condition: `git diff HEAD` is empty,
            // while `git diff --cached HEAD` contains the staged trailer.
            let diff_head = Command::new("git")
                .current_dir(&wt_cb)
                .args(["diff", "HEAD"])
                .output()
                .expect("git diff HEAD");
            assert!(diff_head.stdout.is_empty());
            let diff_cached = Command::new("git")
                .current_dir(&wt_cb)
                .args(["diff", "--cached", "HEAD"])
                .output()
                .expect("git diff --cached HEAD");
            assert!(
                String::from_utf8_lossy(&diff_cached.stdout).contains("Signed-off-by:"),
                "fixture must leave forbidden trailer staged in index"
            );
        }))
        .with_steps(vec![MockPromptStep::TextChunk {
            text: "Done.".to_owned(),
            is_thought: false,
        }]);

    let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
    let (mut client, _handle) = AcpClient::from_mock(
        transport,
        Arc::new(guard.clone()),
        AcpClientConfig::default(),
    );
    let input = AuthorIterationInput {
        item_id: "ml-staged-trailer".to_owned(),
        protocol: ProtocolKind::MailingList,
        current_revision: "v1".to_owned(),
        current_commit_index: None,
        worktree_id: "wt-staged-trailer".to_owned(),
        worktree_root: wt_root,
        worktree_path: wt_path.clone(),
        selected_feedback: sample_feedback(),
        extra_instruction: None,
        git_bin: "git".into(),
        verify_hook: VerifyHook::None,
        sandbox: SandboxConfig::default(),
        cli_timeout: Duration::from_secs(10),
    };

    let err = run_author_iteration(
        &input,
        &mut client,
        &guard,
        &ActiveWorktreeLeases::new(),
        &CliRunner::new(),
        CancellationToken::new(),
    )
    .await
    .expect_err("staged forbidden trailer must fail closed even when worktree matches HEAD");
    assert!(
        matches!(err, AuthorError::ForbiddenTrailerDetected { .. }),
        "expected ForbiddenTrailerDetected, got {err:?}"
    );

    // Confirm BOTH index and working tree were rolled back cleanly to pre_head.
    let cached_after = Command::new("git")
        .current_dir(&wt_path)
        .args(["diff", "--cached", "HEAD"])
        .output()
        .expect("git diff --cached HEAD after rollback");
    assert!(
        cached_after.stdout.is_empty(),
        "index must be rolled back cleanly; got: {}",
        String::from_utf8_lossy(&cached_after.stdout)
    );
    let worktree_after = Command::new("git")
        .current_dir(&wt_path)
        .args(["diff", "HEAD"])
        .output()
        .expect("git diff HEAD after rollback");
    assert!(
        worktree_after.stdout.is_empty(),
        "working tree must match pre_head after rollback"
    );
    assert_eq!(
        fs::read_to_string(wt_path.join("main.c")).expect("read main.c"),
        original_main
    );
}

#[test]
fn author_guard_blocks_git_helpers_dangerous_configs_zw_trailers_and_allows_merge_strategy() {
    let (_dir, _wt_root, wt_path) = init_temp_repo_and_worktree();

    // Direct git-* helper binaries routed through git safety rules.
    for cmd in [
        "/usr/lib/git-core/git-send-email --to=list@example.org 0001.patch",
        "git-send-email --to=list@example.org 0001.patch",
        "/usr/lib/git-core/git-push origin main",
        "git-push origin main",
        "git-commit -S -m fix",
        "git-commit -s -m fix",
        "git-rebase -x 'echo hi' HEAD~1",
        "git-merge --signoff feature",
        "git-merge -S feature",
        "git-am -s 0001.patch",
        "git-tag -s v1.0",
        "git-config core.askpass /bin/sh",
        "git-config set filter.evil.clean /bin/sh",
        "git-interpret-trailers --trailer 'Acked-by: A <a@b>'",
        // Dangerous git -c / --config-env keys (case-insensitive).
        "git -c core.askpass=/bin/echo status",
        "git -c Core.AskPass=/bin/echo status",
        "git -c protocol.ext.allow=always status",
        "git -c PROTOCOL.EXT.ALLOW=always status",
        "git -c core.gitproxy=/bin/sh status",
        "git -c filter.lfs.clean=/bin/sh status",
        "git -c FILTER.evil.smudge=/bin/sh status",
        "git -c filter.evil.process=/bin/sh status",
        "git --config-env=core.askpass=MY_ASKPASS status",
        // Short `-s` remains blocked on signoff commands.
        "git commit -s -m fix",
        "git cherry-pick -s HEAD",
        "git revert -s HEAD",
        "git am -s 0001.patch",
        "git format-patch -s -1",
        // `git merge` still blocks `--signoff` and `-S`/`--gpg-sign`.
        "git merge --signoff feature",
        "git merge -s ort --signoff feature",
        "git merge -s ort -S feature",
        "git merge --gpg-sign feature",
        "git merge -qS feature",
        // Internal zero-width / Unicode dash / fullwidth colon trailers.
        "git commit -m \"fix\nSigned\u{200B}-off-by: Name <a@b>\"",
        "git commit -m \"fix\nS\u{200C}i\u{200D}gned\u{FEFF}-off\u{00AD}-by: Name <a@b>\"",
        "git commit -m \"fix\nSigned\u{2010}off\u{2010}by\u{FF1A} Name <a@b>\"",
        "git commit --trailer \"Signed\u{200B}-off-by: Name <a@b>\" -m fix",
        "git commit --trailer \"Signed\u{2010}off\u{2010}by=Name <a@b>\" -m fix",
    ] {
        assert!(
            evaluate_command_policy(&wt_path, cmd).is_err(),
            "expected command to be blocked: {cmd:?}"
        );
    }

    // `git merge -s <strategy>` and `--strategy=<strategy>` are allowed!
    for cmd in [
        "git merge -s ort feature",
        "git merge -s recursive feature",
        "git merge --strategy=ort feature",
        "git merge -sort feature",
    ] {
        assert!(
            evaluate_command_policy(&wt_path, cmd).is_ok(),
            "expected merge strategy command to be allowed: {cmd:?}"
        );
    }

    // Shared Gate 2 scanner catches internal zero-width / Unicode dashes / fullwidth colons.
    for variant in [
        "Signed\u{200B}-off-by: Name <a@b>",
        "S\u{200C}i\u{200D}g\u{FEFF}n\u{00AD}ed-off-by: Name <a@b>",
        "Signed\u{2010}off\u{2010}by\u{FF1A} Name <a@b>",
        "> Signed-off-by: Quoted <a@b>",
        "+Signed-off-by: DiffAdded <a@b>",
        "Tested\u{200B}-by: Bot <a@b>",
    ] {
        assert!(
            coranto_author::scan_text_for_forbidden_trailers(variant, "test").is_err(),
            "expected forbidden trailer detection for {variant:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn author_guard_allows_symlinked_worktree_ancestor_and_blocks_escapes() {
    use coranto_author::is_path_within_worktree;
    let dir = tempfile::tempdir().expect("tempdir");
    let real_parent = dir.path().join("real_parent");
    let real_wt = real_parent.join("wt");
    let outside = dir.path().join("outside");
    let sym_parent = dir.path().join("sym_parent");
    fs::create_dir_all(real_wt.join("src")).expect("create wt/src");
    fs::create_dir_all(&outside).expect("create outside");
    fs::write(real_wt.join("src/main.c"), "int main() {}\n").expect("write main.c");
    fs::write(outside.join("secret.txt"), "nope").expect("write secret");
    std::os::unix::fs::symlink(&real_parent, &sym_parent).expect("symlink parent");
    std::os::unix::fs::symlink(&outside, real_wt.join("escape")).expect("symlink escape");

    let sym_wt = sym_parent.join("wt");
    assert!(is_path_within_worktree(&sym_wt, &sym_wt.join("src/main.c")).is_ok());
    assert!(is_path_within_worktree(&sym_wt, Path::new("src/main.c")).is_ok());
    assert!(is_path_within_worktree(&sym_wt, &sym_wt.join("../outside/secret.txt")).is_err());
    assert!(is_path_within_worktree(&sym_wt, &sym_wt.join("escape/secret.txt")).is_err());
}

#[tokio::test]
async fn author_iteration_rolls_back_tracked_and_untracked_edits_on_gate1_acp_error_and_cancel() {
    use coranto_acp::MockRpcFault;
    use coranto_worktree::WorktreeError;

    // 1. Exclusive guard blocks run_author_iteration and collect_b4_trailers against shared lease (#157).
    {
        let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
        let leases = ActiveWorktreeLeases::new();
        let _shared = leases
            .acquire("wt-busy", &wt_path)
            .expect("acquire shared lease");
        let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
        let (mut client, _handle) = AcpClient::from_mock(
            MockAcpTransport::new("busy-test"),
            Arc::new(guard.clone()),
            AcpClientConfig::default(),
        );
        let input = AuthorIterationInput {
            item_id: "ml-busy".to_owned(),
            protocol: ProtocolKind::MailingList,
            current_revision: "v1".to_owned(),
            current_commit_index: None,
            worktree_id: "wt-busy".to_owned(),
            worktree_root: wt_root.clone(),
            worktree_path: wt_path.clone(),
            selected_feedback: sample_feedback(),
            extra_instruction: None,
            git_bin: "git".into(),
            verify_hook: VerifyHook::None,
            sandbox: SandboxConfig::default(),
            cli_timeout: Duration::from_secs(10),
        };
        let err = run_author_iteration(
            &input,
            &mut client,
            &guard,
            &leases,
            &CliRunner::new(),
            CancellationToken::new(),
        )
        .await
        .expect_err("shared lease must block exclusive author iteration");
        assert!(matches!(
            err,
            AuthorError::Worktree(WorktreeError::WorktreeBusy { .. })
        ));

        let b4_err = collect_b4_trailers(
            &B4TrailersConfig::new("b4".into(), "git".into(), Duration::from_secs(10)),
            &CliRunner::new(),
            &leases,
            "wt-busy",
            &wt_root,
            &wt_path,
            None,
            Some(1),
            CancellationToken::new(),
        )
        .await
        .expect_err("shared lease must block exclusive b4 trailers");
        assert!(matches!(
            b4_err,
            AuthorError::Worktree(WorktreeError::WorktreeBusy { .. })
        ));
    }

    // 2. Gate 1 block rolls back uncommitted tracked edits AND untracked files (#158).
    {
        let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
        let original = fs::read_to_string(wt_path.join("main.c")).expect("orig main.c");
        let wt_cb = wt_path.clone();
        let transport = MockAcpTransport::new("gate1-rollback")
            .with_on_prompt(Arc::new(move || {
                fs::write(wt_cb.join("main.c"), "int dirty(void) { return 42; }\n")
                    .expect("dirty tracked");
                fs::write(wt_cb.join("untracked.tmp"), "leftover\n").expect("untracked file");
            }))
            .with_steps(vec![MockPromptStep::RequestPermission {
                request_id: "perm-push".to_owned(),
                tool_call_id: "tc-push".to_owned(),
                title: "push".to_owned(),
                command: "git push origin main".to_owned(),
                paths: Vec::new(),
            }]);

        let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(guard.clone()),
            AcpClientConfig::default(),
        );
        let input = AuthorIterationInput {
            item_id: "ml-gate1".to_owned(),
            protocol: ProtocolKind::MailingList,
            current_revision: "v1".to_owned(),
            current_commit_index: None,
            worktree_id: "wt-gate1".to_owned(),
            worktree_root: wt_root,
            worktree_path: wt_path.clone(),
            selected_feedback: sample_feedback(),
            extra_instruction: None,
            git_bin: "git".into(),
            verify_hook: VerifyHook::None,
            sandbox: SandboxConfig::default(),
            cli_timeout: Duration::from_secs(10),
        };
        let err = run_author_iteration(
            &input,
            &mut client,
            &guard,
            &ActiveWorktreeLeases::new(),
            &CliRunner::new(),
            CancellationToken::new(),
        )
        .await
        .expect_err("Gate 1 must block git push");
        assert!(matches!(err, AuthorError::GateBlocked { .. }));
        assert_eq!(
            fs::read_to_string(wt_path.join("main.c")).expect("read main.c"),
            original
        );
        assert!(
            !wt_path.join("untracked.tmp").exists(),
            "untracked file must be removed on Gate 1 rollback"
        );
    }

    // 3. ACP prompt error rolls back uncommitted tracked edits AND untracked files (#158).
    {
        let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
        let original = fs::read_to_string(wt_path.join("main.c")).expect("orig main.c");
        let wt_cb = wt_path.clone();
        let mut transport =
            MockAcpTransport::new("acp-err-rollback").with_on_prompt(Arc::new(move || {
                fs::write(wt_cb.join("main.c"), "int broken(void) { return -1; }\n")
                    .expect("dirty tracked");
                fs::write(wt_cb.join("err_untracked.tmp"), "leftover\n").expect("untracked");
            }));
        transport.prompt_fault = MockRpcFault::RpcError {
            code: -32000,
            message: "agent crashed".to_owned(),
        };

        let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(guard.clone()),
            AcpClientConfig::default(),
        );
        let input = AuthorIterationInput {
            item_id: "ml-acp-err".to_owned(),
            protocol: ProtocolKind::MailingList,
            current_revision: "v1".to_owned(),
            current_commit_index: None,
            worktree_id: "wt-acp-err".to_owned(),
            worktree_root: wt_root,
            worktree_path: wt_path.clone(),
            selected_feedback: sample_feedback(),
            extra_instruction: None,
            git_bin: "git".into(),
            verify_hook: VerifyHook::None,
            sandbox: SandboxConfig::default(),
            cli_timeout: Duration::from_secs(10),
        };
        let err = run_author_iteration(
            &input,
            &mut client,
            &guard,
            &ActiveWorktreeLeases::new(),
            &CliRunner::new(),
            CancellationToken::new(),
        )
        .await
        .expect_err("ACP error must fail");
        assert!(matches!(err, AuthorError::Acp(_)));
        assert_eq!(
            fs::read_to_string(wt_path.join("main.c")).expect("read main.c"),
            original
        );
        assert!(
            !wt_path.join("err_untracked.tmp").exists(),
            "untracked file must be removed on ACP error rollback"
        );
    }

    // 4. Cancellation rolls back uncommitted tracked edits AND untracked files (#158).
    {
        let (_dir, wt_root, wt_path) = init_temp_repo_and_worktree();
        let original = fs::read_to_string(wt_path.join("main.c")).expect("orig main.c");
        let cancel = CancellationToken::new();
        let cancel_cb = cancel.clone();
        let wt_cb = wt_path.clone();
        let transport = MockAcpTransport::new("cancel-rollback")
            .with_on_prompt(Arc::new(move || {
                fs::write(wt_cb.join("main.c"), "int partial(void) { return 7; }\n")
                    .expect("dirty tracked");
                fs::write(wt_cb.join("cancel_untracked.tmp"), "leftover\n").expect("untracked");
                cancel_cb.cancel();
            }))
            .with_steps(vec![MockPromptStep::WaitForCancel]);

        let guard = AuthorPermissionGuard::new(&wt_path).expect("guard");
        let (mut client, _handle) = AcpClient::from_mock(
            transport,
            Arc::new(guard.clone()),
            AcpClientConfig::default(),
        );
        let input = AuthorIterationInput {
            item_id: "ml-cancel".to_owned(),
            protocol: ProtocolKind::MailingList,
            current_revision: "v1".to_owned(),
            current_commit_index: None,
            worktree_id: "wt-cancel".to_owned(),
            worktree_root: wt_root,
            worktree_path: wt_path.clone(),
            selected_feedback: sample_feedback(),
            extra_instruction: None,
            git_bin: "git".into(),
            verify_hook: VerifyHook::None,
            sandbox: SandboxConfig::default(),
            cli_timeout: Duration::from_secs(10),
        };
        let err = run_author_iteration(
            &input,
            &mut client,
            &guard,
            &ActiveWorktreeLeases::new(),
            &CliRunner::new(),
            cancel,
        )
        .await
        .expect_err("cancellation must return Cancelled");
        assert!(matches!(err, AuthorError::Cancelled));
        assert_eq!(
            fs::read_to_string(wt_path.join("main.c")).expect("read main.c"),
            original
        );
        assert!(
            !wt_path.join("cancel_untracked.tmp").exists(),
            "untracked file must be removed on cancellation rollback"
        );
    }
}

#[tokio::test]
async fn collect_b4_trailers_deduplicates_stdout_against_commit_trailers() {
    let (dir, wt_root, wt_path) = init_temp_repo_and_worktree();
    let mock_b4 = dir.path().join("mock-b4-dup");
    write_executable(
        &mock_b4,
        r#"#!/bin/sh
git config user.name "Test Author"
git config user.email "author@example.org"
git config commit.gpgsign false
git commit --allow-empty -m "patch v2

Reviewed-by: Alice Reviewer <alice@example.org>
Acked-by: Bob Maintainer <bob@example.org>" >/dev/null
printf 'Reviewed-by: Alice Reviewer <alice@example.org>\n'
printf 'Acked-by: Bob Maintainer <bob@example.org>\n'
printf 'Tested-by: Stdout Only <ci@example.org>\n'
"#,
    );

    let cfg = B4TrailersConfig::new(mock_b4, "git".into(), Duration::from_secs(10));
    let collection = collect_b4_trailers(
        &cfg,
        &CliRunner::new(),
        &ActiveWorktreeLeases::new(),
        "wt-dedup",
        &wt_root,
        &wt_path,
        None,
        Some(1),
        CancellationToken::new(),
    )
    .await
    .expect("collect trailers");

    // 2 commit-attributed trailers (deduplicated against identical stdout echoes) + 1 stdout-only trailer = 3.
    assert_eq!(collection.trailers.len(), 3, "{:?}", collection.trailers);
    let alice: Vec<_> = collection
        .trailers
        .iter()
        .filter(|t| t.value.contains("Alice Reviewer"))
        .collect();
    assert_eq!(alice.len(), 1);
    assert!(
        alice[0].commit_sha.is_some(),
        "dedup must prefer commit-attributed entry"
    );
    let bob: Vec<_> = collection
        .trailers
        .iter()
        .filter(|t| t.value.contains("Bob Maintainer"))
        .collect();
    assert_eq!(bob.len(), 1);
    assert!(bob[0].commit_sha.is_some());
    let stdout_only: Vec<_> = collection
        .trailers
        .iter()
        .filter(|t| t.value.contains("Stdout Only"))
        .collect();
    assert_eq!(stdout_only.len(), 1);
    assert!(stdout_only[0].commit_sha.is_none());

    // Verify merge_trailers_preserving_provenance also prefers commit_sha regardless of list order.
    let unattr = vec![CollectedTrailerDto {
        key: "reviewed-by".to_owned(),
        value: " Alice Reviewer <alice@example.org> ".to_owned(),
        provenance: TrailerProvenance::CommunityCollectedViaB4,
        commit_sha: None,
        source_detail: Some("stdout".to_owned()),
    }];
    let attr = vec![CollectedTrailerDto {
        key: "Reviewed-by".to_owned(),
        value: "Alice Reviewer <alice@example.org>".to_owned(),
        provenance: TrailerProvenance::CommunityCollectedViaB4,
        commit_sha: Some("deadbeef".to_owned()),
        source_detail: Some("commit".to_owned()),
    }];
    let local = vec![CollectedTrailerDto {
        key: "Reviewed-by".to_owned(),
        value: "Alice Reviewer <alice@example.org>".to_owned(),
        provenance: TrailerProvenance::LocalDaemonVerified,
        commit_sha: Some("deadbeef".to_owned()),
        source_detail: Some("local".to_owned()),
    }];
    let merged = merge_trailers_preserving_provenance([unattr, attr, local]);
    assert_eq!(merged.len(), 2, "{merged:?}");
    assert_eq!(merged[0].commit_sha.as_deref(), Some("deadbeef"));
    assert_eq!(
        merged[0].provenance,
        TrailerProvenance::CommunityCollectedViaB4
    );
    assert_eq!(merged[1].provenance, TrailerProvenance::LocalDaemonVerified);
}
