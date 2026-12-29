use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use coranto_cli::CliRunner;
use coranto_worktree::{
    compute_dir_disk_bytes, sanitize_segment, verify_leaf_worktree_path, verify_path_within_root,
    ActiveWorktreeLeases, MailPatchSource, PatchEmail, PrepareMailWorktreeRequest,
    PreparePrWorktreeRequest, RemoveWorktreeRequest, WorktreeConfig, WorktreeError,
    WorktreeManager,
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

fn init_test_repo(dir: &Path) -> (String, String) {
    fs::create_dir_all(dir).expect("mkdir repo");
    git(dir, &["init", "-b", "main"]);
    git(dir, &["config", "user.name", "Test User"]);
    git(dir, &["config", "user.email", "test@example.org"]);
    git(dir, &["config", "commit.gpgsign", "false"]);

    fs::write(dir.join("hello.txt"), "line1\nline2\n").expect("write hello");
    git(dir, &["add", "hello.txt"]);
    git(dir, &["commit", "-m", "initial commit"]);
    let base_sha = git(dir, &["rev-parse", "HEAD"]);

    // Create a feature commit simulating a PR head ref.
    git(dir, &["checkout", "-b", "pr-branch"]);
    fs::write(dir.join("hello.txt"), "line1\nline2-pr\nline3-pr\n").expect("write pr");
    fs::write(dir.join("pr_only.txt"), "pr payload\n").expect("write pr_only");
    git(dir, &["add", "hello.txt", "pr_only.txt"]);
    git(dir, &["commit", "-m", "pr feature commit"]);
    let pr_sha = git(dir, &["rev-parse", "HEAD"]);

    // Return primary checkout to main and leave an untracked dirty marker.
    git(dir, &["checkout", "main"]);
    fs::write(dir.join("dirty-user-note.txt"), "do not touch\n").expect("write dirty");

    (base_sha, pr_sha)
}

fn make_manager(wt_root: PathBuf) -> WorktreeManager {
    WorktreeManager::new(
        WorktreeConfig::new(wt_root, PathBuf::from("git"), Duration::from_secs(15)),
        CliRunner::new(),
        ActiveWorktreeLeases::new(),
    )
}

#[test]
fn sanitize_segment_is_safe_and_collision_resistant() {
    let a = sanitize_segment("llvm/llvm-project");
    let b = sanitize_segment("llvm-llvm-project");
    let c = sanitize_segment("../../etc/passwd");
    let d = sanitize_segment("..");
    for seg in [&a, &b, &c, &d] {
        assert!(!seg.is_empty());
        assert!(!seg.contains('/'));
        assert!(!seg.contains('\\'));
        assert!(!seg.contains(".."));
        assert!(!seg.starts_with('.'));
        assert!(!seg.starts_with('-'));
    }
    assert_ne!(a, b);
    assert_ne!(c, d);
    assert_eq!(a, sanitize_segment("llvm/llvm-project"));
}

#[tokio::test]
async fn github_pr_detached_checkout_preserves_main_checkout_and_tracks_disk_usage() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (base_sha, pr_sha) = init_test_repo(&repo_dir);

    let manager = make_manager(wt_root.clone());
    let prepared = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-pr-1".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "llvm/llvm-project".to_owned(),
                item_id: "item-pr-42".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha.clone(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare pr worktree");

    assert!(!prepared.reused);
    assert_eq!(prepared.base_commit, pr_sha);
    assert!(prepared
        .path
        .starts_with(fs::canonicalize(&wt_root).expect("canon")));
    assert!(prepared.disk_bytes > 0);
    assert_eq!(
        fs::read_to_string(prepared.path.join("pr_only.txt")).expect("read pr file"),
        "pr payload\n"
    );

    // Worktree HEAD is detached at pr_sha.
    let sym = Command::new("git")
        .arg("-C")
        .arg(&prepared.path)
        .args(["symbolic-ref", "-q", "HEAD"])
        .output()
        .expect("symbolic-ref");
    assert!(!sym.status.success(), "worktree must be detached");
    assert_eq!(git(&prepared.path, &["rev-parse", "HEAD"]), pr_sha);

    // Primary checkout is untouched: still on main at base_sha with dirty marker intact.
    assert_eq!(git(&repo_dir, &["branch", "--show-current"]), "main");
    assert_eq!(git(&repo_dir, &["rev-parse", "HEAD"]), base_sha);
    assert!(!repo_dir.join("pr_only.txt").exists());
    assert_eq!(
        fs::read_to_string(repo_dir.join("dirty-user-note.txt")).expect("dirty marker"),
        "do not touch\n"
    );

    // Calling prepare again without recreate reuses the existing worktree.
    let reused = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-pr-1".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "llvm/llvm-project".to_owned(),
                item_id: "item-pr-42".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha.clone(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("reuse pr worktree");
    assert!(reused.reused);
    assert_eq!(reused.path, prepared.path);

    // Cleanup removes directory and prunes git worktree metadata.
    let outcome = manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "wt-pr-1".to_owned(),
                repo_path: Some(repo_dir.clone()),
                worktree_path: prepared.path.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .expect("remove worktree");
    assert!(outcome.dir_existed);
    assert!(outcome.pruned);
    assert!(!prepared.path.exists());

    let wt_list = git(&repo_dir, &["worktree", "list", "--porcelain"]);
    assert!(
        !wt_list.contains(&prepared.path.display().to_string()),
        "stale worktree entry must be pruned: {wt_list}"
    );
}

#[tokio::test]
async fn depth_2_check_and_ancestor_descendant_leases_protect_siblings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (_base_sha, pr_sha) = init_test_repo(&repo_dir);

    let leases = ActiveWorktreeLeases::new();
    let manager = WorktreeManager::new(
        WorktreeConfig::new(
            wt_root.clone(),
            PathBuf::from("git"),
            Duration::from_secs(15),
        ),
        CliRunner::new(),
        leases.clone(),
    );

    let wt1 = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-1".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "org/repo".to_owned(),
                item_id: "item-1".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha.clone(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare wt1");
    let wt2 = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-2".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "org/repo".to_owned(),
                item_id: "item-2".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha,
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare wt2");

    let repo_bucket = wt1.path.parent().expect("repo bucket").to_path_buf();
    let too_deep = wt1.path.join("subdir");

    // Depth-1 and depth-3 paths are rejected by verify_leaf_worktree_path.
    assert!(matches!(
        verify_leaf_worktree_path(&wt_root, &repo_bucket),
        Err(WorktreeError::PathEscape { .. })
    ));
    assert!(matches!(
        verify_leaf_worktree_path(&wt_root, &too_deep),
        Err(WorktreeError::PathEscape { .. })
    ));

    // Active lease on sibling wt2 blocks removal of ancestor repo bucket AND descendant subdir.
    let lease2 = leases.acquire("wt-2", &wt2.path).expect("acquire wt2");
    assert!(matches!(
        leases.try_begin_removal("other", &repo_bucket),
        Err(WorktreeError::WorktreeBusy { .. })
    ));
    assert!(matches!(
        leases.try_begin_removal("other", &wt2.path.join("nested")),
        Err(WorktreeError::WorktreeBusy { .. })
    ));

    // Removing the depth-1 repo bucket is refused by remove_worktree, keeping both siblings intact.
    let err = manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "bucket".to_owned(),
                repo_path: Some(repo_dir),
                worktree_path: repo_bucket,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("must reject depth-1 removal");
    assert!(matches!(err, WorktreeError::PathEscape { .. }));
    assert!(wt1.path.exists());
    assert!(wt2.path.exists());

    drop(lease2);
}

#[tokio::test]
async fn prepare_reuse_fast_path_honors_exclusive_guard_and_active_lease() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (_base_sha, pr_sha) = init_test_repo(&repo_dir);

    let leases = ActiveWorktreeLeases::new();
    let manager = WorktreeManager::new(
        WorktreeConfig::new(wt_root, PathBuf::from("git"), Duration::from_secs(15)),
        CliRunner::new(),
        leases.clone(),
    );

    let prepared = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-reuse".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "org/repo".to_owned(),
                item_id: "item-reuse".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha.clone(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare");

    // In-flight RemovalGuard blocks reuse fast-path with WorktreeRemoving.
    let guard = manager
        .try_begin_exclusive("wt-reuse", &prepared.path)
        .expect("begin exclusive");
    let removing_err = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-reuse".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "org/repo".to_owned(),
                item_id: "item-reuse".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha.clone(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("reuse must respect RemovalGuard");
    assert!(matches!(
        removing_err,
        WorktreeError::WorktreeRemoving { .. }
    ));
    drop(guard);

    // Active lease blocks reuse fast-path with WorktreeBusy.
    let lease = leases.acquire("wt-reuse", &prepared.path).expect("lease");
    let busy_err = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-reuse".to_owned(),
                repo_path: repo_dir,
                repo_key: "org/repo".to_owned(),
                item_id: "item-reuse".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha,
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("reuse must respect active lease");
    assert!(matches!(busy_err, WorktreeError::WorktreeBusy { .. }));
    drop(lease);
}

#[tokio::test]
async fn mailing_list_patch_series_applies_cleanly_and_cleans_up_on_conflict() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (base_sha, _pr_sha) = init_test_repo(&repo_dir);

    let manager = make_manager(wt_root.clone());
    let patch_body_1 = concat!(
        "Add greeting line for mailing list patch test.\n",
        "\n",
        "From literal sentence in commit body.\n",
        "---\n",
        " hello.txt | 1 +\n",
        " 1 file changed, 1 insertion(+)\n",
        "\n",
        "diff --git a/hello.txt b/hello.txt\n",
        "--- a/hello.txt\n",
        "+++ b/hello.txt\n",
        "@@ -1,2 +1,3 @@\n",
        " line1\n",
        " line2\n",
        "+line3-patch1\n",
        "-- \n",
        "2.45.0\n",
    );
    let patch_body_2 = concat!(
        "Add second file.\n",
        "---\n",
        " newfile.txt | 1 +\n",
        " 1 file changed, 1 insertion(+)\n",
        " create mode 100644 newfile.txt\n",
        "\n",
        "diff --git a/newfile.txt b/newfile.txt\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/newfile.txt\n",
        "@@ -0,0 +1 @@\n",
        "+from-patch-2\n",
        "-- \n",
        "2.45.0\n",
    );

    let prepared = manager
        .prepare_mailing_list(
            PrepareMailWorktreeRequest {
                worktree_id: "wt-ml-1".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "linux-riscv".to_owned(),
                item_id: "series-v2".to_owned(),
                base_ref: Some("main".to_owned()),
                revision_label: "v2".to_owned(),
                previous_applied_revision: None,
                previous_base_commit: None,
                patches: MailPatchSource::Messages(vec![
                    PatchEmail {
                        from_name: "Ada Lovelace".to_owned(),
                        from_addr: "ada@example.org".to_owned(),
                        subject: "[PATCH v2 1/2] hello: add line3".to_owned(),
                        message_id: "<p1@example.org>".to_owned(),
                        sent_at: 1_700_000_000,
                        body_text: patch_body_1.to_owned(),
                    },
                    PatchEmail {
                        from_name: "Ada Lovelace".to_owned(),
                        from_addr: "ada@example.org".to_owned(),
                        subject: "[PATCH v2 2/2] add newfile".to_owned(),
                        message_id: "<p2@example.org>".to_owned(),
                        sent_at: 1_700_000_010,
                        body_text: patch_body_2.to_owned(),
                    },
                ]),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare mailing list worktree");

    assert_eq!(prepared.base_commit, base_sha);
    assert_eq!(
        fs::read_to_string(prepared.path.join("hello.txt")).expect("hello"),
        "line1\nline2\nline3-patch1\n"
    );
    assert_eq!(
        fs::read_to_string(prepared.path.join("newfile.txt")).expect("newfile"),
        "from-patch-2\n"
    );
    let log = git(&prepared.path, &["log", "-2", "--pretty=%s"]);
    assert!(log.contains("add newfile"));
    assert!(log.contains("hello: add line3"));
    let body = git(&prepared.path, &["log", "-1", "--pretty=%B", "HEAD~1"]);
    assert!(
        body.contains("From literal sentence in commit body."),
        "mboxrd must unescape literal From line cleanly: {body}"
    );

    // Main checkout stays completely untouched.
    assert_eq!(git(&repo_dir, &["rev-parse", "HEAD"]), base_sha);
    assert!(!repo_dir.join("newfile.txt").exists());

    // Conflicting patch cleans up the failed detached worktree automatically.
    let bad_path = manager
        .planned_path("linux-riscv", "series-bad")
        .expect("planned");
    let err = manager
        .prepare_mailing_list(
            PrepareMailWorktreeRequest {
                worktree_id: "wt-ml-bad".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "linux-riscv".to_owned(),
                item_id: "series-bad".to_owned(),
                base_ref: Some("main".to_owned()),
                revision_label: "v1".to_owned(),
                previous_applied_revision: None,
                previous_base_commit: None,
                patches: MailPatchSource::Messages(vec![PatchEmail {
                    from_name: "Bad Patch".to_owned(),
                    from_addr: "bad@example.org".to_owned(),
                    subject: "[PATCH] conflict".to_owned(),
                    message_id: "<bad@example.org>".to_owned(),
                    sent_at: 1_700_000_000,
                    body_text: concat!(
                        "---\n",
                        "diff --git a/hello.txt b/hello.txt\n",
                        "--- a/hello.txt\n",
                        "+++ b/hello.txt\n",
                        "@@ -1,2 +1,2 @@\n",
                        "-does-not-exist\n",
                        "+replacement\n",
                    )
                    .to_owned(),
                }]),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("conflicting patch must fail");
    assert!(matches!(err, WorktreeError::PatchApplyFailed { .. }));
    assert!(!bad_path.exists(), "failed worktree must be cleaned up");
}

#[tokio::test]
async fn active_lease_blocks_removal_and_recreation_until_released() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (_base_sha, pr_sha) = init_test_repo(&repo_dir);

    let leases = ActiveWorktreeLeases::new();
    let manager = WorktreeManager::new(
        WorktreeConfig::new(wt_root, PathBuf::from("git"), Duration::from_secs(15)),
        CliRunner::new(),
        leases.clone(),
    );

    let prepared = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-lease".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "repo".to_owned(),
                item_id: "item-1".to_owned(),
                commit_ref: pr_sha.clone(),
                revision_label: pr_sha.clone(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare");

    let lease = leases
        .acquire("wt-lease", &prepared.path)
        .expect("acquire lease");
    assert_eq!(leases.lease_count("wt-lease", &prepared.path), 1);

    let remove_err = manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "wt-lease".to_owned(),
                repo_path: Some(repo_dir.clone()),
                worktree_path: prepared.path.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("must refuse removal while leased");
    assert!(matches!(
        remove_err,
        WorktreeError::WorktreeBusy {
            active_leases: 1,
            ..
        }
    ));
    assert!(prepared.path.exists());

    let recreate_err = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-lease".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "repo".to_owned(),
                item_id: "item-1".to_owned(),
                commit_ref: pr_sha,
                revision_label: "r2".to_owned(),
                recreate: true,
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("must refuse recreate while leased");
    assert!(matches!(recreate_err, WorktreeError::WorktreeBusy { .. }));

    drop(lease);
    assert_eq!(leases.lease_count("wt-lease", &prepared.path), 0);

    manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "wt-lease".to_owned(),
                repo_path: Some(repo_dir),
                worktree_path: prepared.path.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .expect("removal succeeds after lease released");
    assert!(!prepared.path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn cleanup_rejects_traversal_outside_root_and_symlinks_and_disk_usage_ignores_symlink_targets(
) {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt_root = tmp.path().join("wt");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&wt_root).expect("mkdir wt");
    fs::create_dir_all(&outside).expect("mkdir outside");
    let secret_file = outside.join("precious.bin");
    fs::write(&secret_file, vec![b'x'; 8192]).expect("write outside");

    // 1. Path traversal with `..` rejected.
    let traversal = wt_root.join("repo").join("..").join("..").join("outside");
    assert!(matches!(
        verify_path_within_root(&wt_root, &traversal),
        Err(WorktreeError::PathEscape { .. })
    ));

    // 2. Deleting wt_root itself rejected.
    assert!(matches!(
        verify_path_within_root(&wt_root, &wt_root),
        Err(WorktreeError::PathEscape { .. })
    ));

    // 3. Path outside wt_root rejected.
    let manager = make_manager(wt_root.clone());
    let outside_err = manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "wt-outside".to_owned(),
                repo_path: None,
                worktree_path: outside.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("outside path must be rejected");
    assert!(matches!(outside_err, WorktreeError::PathEscape { .. }));
    assert!(secret_file.exists());

    // 4. Symlink directory inside wt_root pointing outside rejected on cleanup.
    let repo_bucket = wt_root.join("repo-a");
    fs::create_dir_all(&repo_bucket).expect("mkdir bucket");
    let symlink_wt = repo_bucket.join("item-link");
    symlink(&outside, &symlink_wt).expect("create symlink");
    let link_err = manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "wt-link".to_owned(),
                repo_path: None,
                worktree_path: symlink_wt.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .expect_err("symlink worktree must be rejected");
    assert!(matches!(link_err, WorktreeError::PathEscape { .. }));
    assert!(secret_file.exists(), "outside target must remain untouched");

    // 5. Symlink ancestor inside wt_root rejected.
    let symlink_parent = wt_root.join("repo-link");
    symlink(&outside, &symlink_parent).expect("create parent symlink");
    assert!(matches!(
        verify_path_within_root(&wt_root, &symlink_parent.join("child")),
        Err(WorktreeError::PathEscape { .. })
    ));

    // 6. compute_dir_disk_bytes must NOT follow symlinks to outside files/dirs.
    let sample_dir = wt_root.join("sample-size");
    fs::create_dir_all(&sample_dir).expect("mkdir sample");
    fs::write(sample_dir.join("real.txt"), b"0123456789").expect("write real");
    symlink(&outside, sample_dir.join("link-to-outside")).expect("symlink outside");
    let bytes = compute_dir_disk_bytes(&sample_dir).expect("disk bytes");
    assert!(
        bytes < 1024,
        "disk usage ({bytes}) must not include 8192-byte symlink target"
    );
    assert!(bytes >= 10);
}

#[tokio::test]
async fn remove_worktree_prunes_stale_git_entry_when_dir_already_deleted() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (_base_sha, pr_sha) = init_test_repo(&repo_dir);

    let manager = make_manager(wt_root);
    let prepared = manager
        .prepare_github_pr(
            PreparePrWorktreeRequest {
                worktree_id: "wt-stale".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "repo".to_owned(),
                item_id: "item-stale".to_owned(),
                commit_ref: pr_sha,
                revision_label: "r1".to_owned(),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("prepare");

    // Simulate external deletion leaving a stale git worktree administrative entry.
    fs::remove_dir_all(&prepared.path).expect("delete dir externally");
    assert!(git(&repo_dir, &["worktree", "list", "--porcelain"])
        .contains(&prepared.path.display().to_string()));

    let outcome = manager
        .remove_worktree(
            RemoveWorktreeRequest {
                worktree_id: "wt-stale".to_owned(),
                repo_path: Some(repo_dir.clone()),
                worktree_path: prepared.path.clone(),
            },
            CancellationToken::new(),
        )
        .await
        .expect("prune stale");
    assert!(!outcome.dir_existed);
    assert!(outcome.pruned);
    assert!(!git(&repo_dir, &["worktree", "list", "--porcelain"])
        .contains(&prepared.path.display().to_string()));
}

#[tokio::test]
async fn mailing_list_reuse_preserves_original_base_commit_and_rebind_id_is_atomic() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_dir = tmp.path().join("repo");
    let wt_root = tmp.path().join("wt");
    let (base_sha, _pr_sha) = init_test_repo(&repo_dir);
    git(&repo_dir, &["checkout", "main"]);
    let current_main = git(&repo_dir, &["rev-parse", "HEAD"]);
    assert_eq!(current_main, base_sha);

    let manager = make_manager(wt_root);
    let patch_body = concat!(
        "Add reuse file.\n",
        "---\n",
        "diff --git a/reused.txt b/reused.txt\n",
        "new file mode 100644\n",
        "--- /dev/null\n",
        "+++ b/reused.txt\n",
        "@@ -0,0 +1 @@\n",
        "+reused-patch\n",
    );
    let patches = vec![PatchEmail {
        from_name: "Ada".to_owned(),
        from_addr: "ada@example.org".to_owned(),
        subject: "[PATCH v1] add reused file".to_owned(),
        message_id: "<reuse-1@example.org>".to_owned(),
        sent_at: 1_700_000_000,
        body_text: patch_body.to_owned(),
    }];

    let first = manager
        .prepare_mailing_list(
            PrepareMailWorktreeRequest {
                worktree_id: "wt-ml-reuse".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "repo".to_owned(),
                item_id: "item-ml-reuse".to_owned(),
                base_ref: None,
                revision_label: "v1".to_owned(),
                previous_applied_revision: None,
                previous_base_commit: None,
                patches: MailPatchSource::Messages(patches.clone()),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("first prepare");
    assert!(!first.reused);
    assert_eq!(first.base_commit, base_sha);
    let patched_head = git(&first.path, &["rev-parse", "HEAD"]);
    assert_ne!(patched_head, base_sha);

    // Advance primary repo HEAD so fallback would differ if previous_base_commit were ignored.
    fs::write(repo_dir.join("main-advance.txt"), "advance\n").expect("advance");
    git(&repo_dir, &["add", "main-advance.txt"]);
    git(&repo_dir, &["commit", "-m", "advance main"]);
    let advanced_sha = git(&repo_dir, &["rev-parse", "HEAD"]);
    assert_ne!(advanced_sha, base_sha);

    let reused = manager
        .prepare_mailing_list(
            PrepareMailWorktreeRequest {
                worktree_id: "wt-ml-reuse".to_owned(),
                repo_path: repo_dir.clone(),
                repo_key: "repo".to_owned(),
                item_id: "item-ml-reuse".to_owned(),
                base_ref: None,
                revision_label: "v1".to_owned(),
                previous_applied_revision: Some("v1".to_owned()),
                previous_base_commit: Some(first.base_commit.clone()),
                patches: MailPatchSource::Messages(patches.clone()),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("reuse prepare");
    assert!(reused.reused);
    assert_eq!(
        reused.base_commit, base_sha,
        "reused mailing list worktree must preserve pre-patch base_commit, not patched HEAD"
    );

    // Even without previous_base_commit, reuse must not return patched HEAD.
    let reused_no_prev = manager
        .prepare_mailing_list(
            PrepareMailWorktreeRequest {
                worktree_id: "wt-ml-reuse".to_owned(),
                repo_path: repo_dir,
                repo_key: "repo".to_owned(),
                item_id: "item-ml-reuse".to_owned(),
                base_ref: None,
                revision_label: "v1".to_owned(),
                previous_applied_revision: Some("v1".to_owned()),
                previous_base_commit: None,
                patches: MailPatchSource::Messages(patches),
                recreate: false,
            },
            CancellationToken::new(),
        )
        .await
        .expect("reuse without prev base");
    assert!(reused_no_prev.reused);
    assert_eq!(reused_no_prev.base_commit, advanced_sha);
    assert_ne!(reused_no_prev.base_commit, patched_head);

    // Verify RemovalGuard::try_rebind_id blocks busy IDs and atomically transfers ownership.
    let leases = ActiveWorktreeLeases::new();
    let mut guard = leases
        .try_acquire_exclusive("wt-provisional", &first.path)
        .expect("exclusive guard");
    let busy_lease = leases.acquire_id("wt-existing").expect("id lease");
    let err = guard
        .try_rebind_id("wt-existing")
        .expect_err("rebind must reject busy id");
    assert!(matches!(err, WorktreeError::WorktreeBusy { .. }));
    assert!(guard.matches("wt-provisional", &first.path));
    drop(busy_lease);

    guard.try_rebind_id("wt-existing").expect("rebind succeeds");
    assert!(guard.matches("wt-existing", &first.path));
    assert!(!guard.matches("wt-provisional", &first.path));
    assert!(matches!(
        leases.acquire_id("wt-existing"),
        Err(WorktreeError::WorktreeRemoving { .. })
    ));
}
