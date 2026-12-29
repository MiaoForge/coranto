#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_worktree::{
    normalize_lease_path, ActiveWorktreeLeases, PreparePrWorktreeRequest, WorktreeConfig,
    WorktreeError, WorktreeManager,
};
use tokio_util::sync::CancellationToken;

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Runs in a dedicated integration test binary so mutating `GIT_*` env vars
/// cannot interfere with sibling tests executing `git` concurrently.
#[tokio::test]
async fn failed_worktree_add_cleans_up_leftover_dir_and_stale_admin_entry_and_strips_git_env() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let real_wt_root = tmp.path().join("real-wt");
    let link_parent = tmp.path().join("link-parent");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    fs::create_dir_all(&real_wt_root).expect("mkdir real wt");
    symlink(&real_wt_root, &link_parent).expect("symlink parent");

    // Verify normalize_lease_path canonicalizes longest existing ancestor for missing paths.
    let missing_via_link = link_parent.join("future-repo").join("future-item");
    let missing_via_real = fs::canonicalize(&real_wt_root)
        .expect("canon")
        .join("future-repo")
        .join("future-item");
    assert_eq!(
        normalize_lease_path(&missing_via_link),
        normalize_lease_path(&missing_via_real)
    );

    git(&repo_dir, &["init", "-b", "main"]);
    git(&repo_dir, &["config", "user.name", "Test User"]);
    git(&repo_dir, &["config", "user.email", "test@example.org"]);
    git(&repo_dir, &["config", "commit.gpgsign", "false"]);
    fs::write(repo_dir.join("hello.txt"), "initial\n").expect("write hello");
    git(&repo_dir, &["add", "hello.txt"]);
    git(&repo_dir, &["commit", "-m", "initial"]);
    let base_sha = git(&repo_dir, &["rev-parse", "HEAD"]);

    git(&repo_dir, &["checkout", "-b", "pr-branch"]);
    fs::write(repo_dir.join("hello.txt"), "pr\n").expect("write pr");
    git(&repo_dir, &["add", "hello.txt"]);
    git(&repo_dir, &["commit", "-m", "pr"]);
    let pr_sha = git(&repo_dir, &["rev-parse", "HEAD"]);
    git(&repo_dir, &["checkout", "main"]);

    let real_git = String::from_utf8(
        Command::new("which")
            .arg("git")
            .output()
            .expect("which git")
            .stdout,
    )
    .expect("utf8")
    .trim()
    .to_owned();

    let env_leak_marker = tmp.path().join("env-leaked");
    let mock_git = tmp.path().join("mock-git.sh");
    fs::write(
        &mock_git,
        format!(
            concat!(
                "#!/bin/sh\n",
                "if [ -n \"$GIT_DIR\" ] || [ -n \"$GIT_WORK_TREE\" ] || [ -n \"$GIT_COMMON_DIR\" ] || [ -n \"$GIT_INDEX_FILE\" ] || [ -n \"$GIT_CONFIG\" ] || [ -n \"$GIT_CONFIG_PARAMETERS\" ] || [ -n \"$GIT_CONFIG_GLOBAL\" ] || [ -n \"$GIT_CONFIG_SYSTEM\" ] || [ -n \"$GIT_CONFIG_COUNT\" ] || [ -n \"$GIT_CONFIG_KEY_0\" ] || [ -n \"$GIT_CONFIG_VALUE_0\" ] || [ \"$GIT_CONFIG_NOSYSTEM\" != \"1\" ]; then\n",
                "  echo leaked > \"{marker}\"\n",
                "  exit 98\n",
                "fi\n",
                "\"$REAL_GIT\" \"$@\"\n",
                "rc=$?\n",
                "for arg in \"$@\"; do\n",
                "  if [ \"$arg\" = \"add\" ]; then\n",
                "    exit 42\n",
                "  fi\n",
                "done\n",
                "exit $rc\n"
            ),
            marker = env_leak_marker.display()
        ),
    )
    .expect("write mock");
    let mut perms = fs::metadata(&mock_git).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&mock_git, perms).expect("chmod");

    std::env::set_var("REAL_GIT", &real_git);
    std::env::set_var("GIT_DIR", "/tmp/bogus-git-dir");
    std::env::set_var("GIT_WORK_TREE", "/tmp/bogus-wt");
    std::env::set_var("GIT_COMMON_DIR", "/tmp/bogus-common");
    std::env::set_var("GIT_INDEX_FILE", "/tmp/bogus-index");
    std::env::set_var("GIT_CONFIG", "/tmp/bogus-gitconfig");
    std::env::set_var("GIT_CONFIG_PARAMETERS", "'core.hooksPath=/tmp/evil'");
    std::env::set_var("GIT_CONFIG_GLOBAL", "/tmp/bogus-global");
    std::env::set_var("GIT_CONFIG_SYSTEM", "/tmp/bogus-system");
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "0");
    std::env::set_var("GIT_CONFIG_COUNT", "1");
    std::env::set_var("GIT_CONFIG_KEY_0", "core.pager");
    std::env::set_var("GIT_CONFIG_VALUE_0", "bad");

    let manager = WorktreeManager::new(
        WorktreeConfig::new(real_wt_root.clone(), mock_git, Duration::from_secs(15)),
        CliRunner::new(),
        ActiveWorktreeLeases::new(),
    );

    let planned = manager
        .planned_path("org/repo", "item-fail")
        .expect("planned");
    let err = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-fail".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "org/repo".to_owned(),
                item_id: "item-fail".to_owned(),
                commit_ref: pr_sha,
                revision_label: "r1".to_owned(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("mocked git worktree add must fail");

    std::env::remove_var("GIT_DIR");
    std::env::remove_var("GIT_WORK_TREE");
    std::env::remove_var("GIT_COMMON_DIR");
    std::env::remove_var("GIT_INDEX_FILE");
    std::env::remove_var("GIT_CONFIG");
    std::env::remove_var("GIT_CONFIG_PARAMETERS");
    std::env::remove_var("GIT_CONFIG_GLOBAL");
    std::env::remove_var("GIT_CONFIG_SYSTEM");
    std::env::remove_var("GIT_CONFIG_NOSYSTEM");
    std::env::remove_var("GIT_CONFIG_COUNT");
    std::env::remove_var("GIT_CONFIG_KEY_0");
    std::env::remove_var("GIT_CONFIG_VALUE_0");
    std::env::remove_var("REAL_GIT");

    assert!(
        !env_leak_marker.exists(),
        "GIT_* overrides must be stripped from git child env"
    );
    assert!(matches!(err, WorktreeError::GitCommandFailed(_)));
    assert!(
        !planned.exists(),
        "failed git worktree add must remove leftover dir"
    );
    let wt_list = git(&repo_dir, &["worktree", "list", "--porcelain"]);
    assert!(
        !wt_list.contains(&planned.display().to_string()),
        "failed git worktree add must prune stale admin entry: {wt_list}"
    );
    assert_eq!(git(&repo_dir, &["rev-parse", "HEAD"]), base_sha);
}
