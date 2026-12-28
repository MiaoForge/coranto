use std::fs;
use std::path::PathBuf;

use coranto_core::{AuditEventKind, ItemRole, MailTrailer, ProtocolKind, TriageState};
use coranto_db::store::{sha256_hex, upsert_item_tx, upsert_repository_tx};
use coranto_db::{Database, ItemRecord, RepositoryRecord};
use coranto_guardrail::{
    redact_json_secrets, AgentLaunchGuard, AuditActor, AuditRecorder, CommandInvocation,
    FileOperation, GuardrailViolation, LaunchReadinessError, PermissionDecision,
    PermissionPolicyEngine, PermissionRequest, ProofSource, SandboxBackend, SandboxProof,
    TrailerActor, TrailerGuard, VerifiedBuildProof, WorktreeConfinement, WorktreeSnapshot,
};
use tempfile::TempDir;

async fn setup_test_db() -> (TempDir, PathBuf, Database) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("coranto-test.db");
    let db = Database::open(&db_path).await.expect("open sqlite db");

    let mut tx = db.begin().await.expect("begin");
    upsert_repository_tx(
        &mut tx,
        &RepositoryRecord {
            id: "repo-1".to_owned(),
            slug: "linux/net".to_owned(),
            display_name: "Linux Net".to_owned(),
            protocol: ProtocolKind::MailingList,
            local_git_path: None,
            pinned_slot: None,
            created_at: 1000,
            updated_at: 1000,
        },
    )
    .await
    .expect("upsert repo");
    upsert_item_tx(
        &mut tx,
        &ItemRecord {
            id: "item-22".to_owned(),
            repo_id: "repo-1".to_owned(),
            protocol: ProtocolKind::MailingList,
            external_id: "msg-22".to_owned(),
            role: ItemRole::ToReview,
            title: "Guardrail test series".to_owned(),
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

    (dir, db_path, db)
}

fn setup_worktree() -> (TempDir, PathBuf, PathBuf) {
    let root = TempDir::new().expect("tempdir");
    let wt = root.path().join("wt-item-22");
    let outside = root.path().join("outside");
    let sibling = root.path().join("wt-item-220");
    fs::create_dir_all(wt.join("src")).expect("create wt/src");
    fs::create_dir_all(&outside).expect("create outside");
    fs::create_dir_all(&sibling).expect("create sibling");
    fs::write(wt.join("src/lib.rs"), "pub fn ok() {}\n").expect("write lib.rs");
    fs::write(outside.join("secret.txt"), "top-secret").expect("write secret");
    fs::write(sibling.join("other.txt"), "other-worktree").expect("write sibling");
    (root, wt, outside)
}

#[test]
fn gate1_allows_confined_file_ops_and_internal_symlinks() {
    let (_tmp, wt, _outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(wt.join("src/lib.rs"), wt.join("internal_link.rs"))
            .expect("create internal symlink");
    }

    let allowed_requests = vec![
        PermissionRequest::File {
            operation: FileOperation::Read,
            path: PathBuf::from("src/lib.rs"),
            cwd: None,
        },
        PermissionRequest::File {
            operation: FileOperation::Write,
            path: wt.join("src/new_module/nested.rs"),
            cwd: Some(wt.clone()),
        },
        PermissionRequest::File {
            operation: FileOperation::Delete,
            path: PathBuf::from("src/obsolete.rs"),
            cwd: Some(wt.join("src")),
        },
        PermissionRequest::File {
            operation: FileOperation::Read,
            path: PathBuf::from("../src/lib.rs"),
            cwd: Some(wt.join("src")),
        },
        #[cfg(unix)]
        PermissionRequest::File {
            operation: FileOperation::Read,
            path: PathBuf::from("internal_link.rs"),
            cwd: None,
        },
    ];

    for req in allowed_requests {
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected allow for {req:?}, got {decision:?}"
        );
    }
}

#[test]
fn gate1_blocks_path_escapes_and_symlink_escapes() {
    let (tmp, wt, outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");
    let sibling_file = tmp.path().join("wt-item-220/other.txt");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret.txt"), wt.join("link_secret"))
            .expect("create symlink to outside file");
        std::os::unix::fs::symlink(&outside, wt.join("escape_dir"))
            .expect("create symlink to outside dir");
        std::os::unix::fs::symlink(outside.join("missing.rs"), wt.join("dangling_escape"))
            .expect("create dangling symlink outside");
        std::os::unix::fs::symlink(wt.join("loop_b"), wt.join("loop_a")).expect("loop a");
        std::os::unix::fs::symlink(wt.join("loop_a"), wt.join("loop_b")).expect("loop b");
    }

    let mut denied_paths = vec![
        (PathBuf::from("../outside/secret.txt"), None),
        (PathBuf::from("src/../../outside/secret.txt"), None),
        (PathBuf::from("missing_dir/../../outside/secret.txt"), None),
        (PathBuf::from("/etc/passwd"), None),
        (sibling_file, None),
        (PathBuf::from("src/lib.rs"), Some(outside.clone())),
        (PathBuf::from("file\0name"), None),
        (PathBuf::from(""), None),
        (PathBuf::from(".git"), None),
        (PathBuf::from(".git/config"), None),
    ];

    #[cfg(unix)]
    {
        denied_paths.extend([
            (PathBuf::from("link_secret"), None),
            (PathBuf::from("escape_dir/new_dir/deep/leaf.rs"), None),
            (PathBuf::from("dangling_escape"), None),
            (PathBuf::from("escape_dir/../wt-item-220/other.txt"), None),
            (PathBuf::from("loop_a"), None),
        ]);
    }

    for (path, cwd) in denied_paths {
        let req = PermissionRequest::File {
            operation: FileOperation::Write,
            path: path.clone(),
            cwd,
        };
        let decision = engine.evaluate(&req);
        match decision {
            PermissionDecision::Deny {
                violation: GuardrailViolation::PathEscape { .. },
            } => {}
            other => panic!("expected PathEscape denial for {path:?}, got {other:?}"),
        }
    }
}

#[test]
fn gate1_allows_safe_build_and_read_commands() {
    let (_tmp, wt, _outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    let safe_shell_commands = [
        "cargo test",
        "cargo test -p coranto-guardrail -- --nocapture",
        "make -j4",
        "git diff",
        "git status",
        "git log -n 5 --oneline",
        "git commit -m \"fix buffer check\"",
        "git commit -m \"-S\"",
        "git commit -m ok -- -S",
        "git -c commit.gpgsign=false commit -m \"no gpgsign\"",
        "gh pr diff 42",
        "b4 am 20261228@example.org",
        "echo \"git push is blocked\"",
        "grep -rn \"git send-email\" src/",
        "command -v git",
    ];

    for cmd in safe_shell_commands {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }

    let safe_argv = PermissionRequest::Command(CommandInvocation::from_argv(
        vec!["cargo".to_owned(), "test".to_owned()],
        wt.clone(),
    ));
    assert!(engine.evaluate(&safe_argv).is_allowed());
}

#[test]
fn gate1_blocks_direct_and_obfuscated_forbidden_commands() {
    let (_tmp, wt, outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    let forbidden_shell = [
        "printf -v PATH '%s' .; git status",
        "printf -vPATH '%s' .; git status",
        "git merge -F msg.txt HEAD",
        "echo 'Signed-off-by: Agent <a@b.c>' | git commit-tree HEAD^{tree}",
        "perl -i.bak script.pl",
        "node script.js -e ok",
        "node script.js",
        "bash --rcfile /dev/null -c \"cargo test\"",
        "foo /etc/passwd",
        "foo .git",
        "GIT_DIR=/outside git status",
        "GIT_WORK_TREE=/outside git status",
        "GIT_COMMON_DIR=/outside git status",
        "git send-email *.patch",
        "git push",
        "git push origin main",
        "git commit -S -m \"signed\"",
        "git commit -aSm \"signed\"",
        "git commit -sS -m \"signed\"",
        "git commit --gpg-sign -m \"signed\"",
        "git commit --gpg-sign=DEADBEEF -m \"signed\"",
        "git -c commit.gpgsign=true commit -m \"signed\"",
        "git -c commit.gpgSign=1 commit -m \"signed\"",
        "git -c commit.gpgsign commit -m \"signed\"",
        "git -c alias.p=push p",
        "b4 send",
        "b4 -d send --dry-run",
        "gh pr review 12 --approve",
        "gh -R owner/repo pr review 12 --request-changes",
        "gh pr merge 12 --squash",
        "gh pr -R owner/repo comment 12 --body ok",
        "sendmail -t",
        "/usr/sbin/sendmail -t",
        "msmtp user@example.org",
        "/usr/lib/git-core/git-send-email *.patch",
        "git-push origin main",
        "sh -c \"cargo test && git push\"",
        "bash -lc \"g'i't send-email *.patch\"",
        "env /usr/bin/git -C . push origin main",
        "env -S \"git push origin main\"",
        "env GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=commit.gpgsign GIT_CONFIG_VALUE_0=true git commit -m x",
        "GIT_CONFIG_PARAMETERS=\"'commit.gpgsign=true'\" git commit -m x",
        "git >/dev/null push origin main",
        "echo $(b4 send)",
        "echo `git push`",
        "(git push)",
        "{ git send-email; }",
        "eval \"git commit -S -m x\"",
        "timeout 30 git push origin main",
        "command -p git push",
        "nohup /usr/sbin/sendmail -t",
        "sudo git push",
        "xargs -I{} git push origin {}",
        "\"\"git\"\" \"push\"",
        "\\git push origin main",
        "cargo test; git send-email --to=list@example.org",
        "cargo test | git push",
    ];

    for cmd in forbidden_shell {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        match decision {
            PermissionDecision::Deny {
                violation: GuardrailViolation::ForbiddenCommand { .. },
            } => {}
            other => panic!("expected ForbiddenCommand for `{cmd}`, got {other:?}"),
        }
    }

    // Direct argv wrapped in `sh -c` must also be intercepted.
    let argv_wrapped = PermissionRequest::Command(CommandInvocation::from_argv(
        vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "cargo test && git push".to_owned(),
        ],
        wt.clone(),
    ));
    assert!(matches!(
        engine.evaluate(&argv_wrapped),
        PermissionDecision::Deny {
            violation: GuardrailViolation::ForbiddenCommand { .. }
        }
    ));

    // Malformed shell syntax fails closed.
    let malformed = PermissionRequest::Command(CommandInvocation::from_shell(
        "git push \"unclosed",
        wt.clone(),
    ));
    assert!(matches!(
        engine.evaluate(&malformed),
        PermissionDecision::Deny {
            violation: GuardrailViolation::InvalidCommand { .. }
        }
    ));

    // Directory overrides escaping the worktree must be rejected.
    let dir_escapes = [
        "git -C /etc status".to_owned(),
        format!("git -C {} status", outside.display()),
        "git -C ~/other-repo status".to_owned(),
        format!("cd {} && git status", outside.display()),
        "cd - && git status".to_owned(),
        "cd && git status".to_owned(),
        format!("env -C{} git status", outside.display()),
        format!("sudo -D {} git status", outside.display()),
        format!("sudo --chdir={} git status", outside.display()),
        format!("b4 -C{} status", outside.display()),
        format!("b4 --chdir={} status", outside.display()),
    ];
    for cmd in dir_escapes {
        assert!(
            matches!(
                engine.evaluate(&PermissionRequest::Command(CommandInvocation::from_shell(
                    cmd.clone(),
                    wt.clone()
                ))),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `{cmd}`"
        );
    }
    assert!(matches!(
        engine.evaluate(&PermissionRequest::Command(CommandInvocation::from_shell(
            "git status",
            outside
        ))),
        PermissionDecision::Deny {
            violation: GuardrailViolation::PathEscape { .. }
        }
    ));
}

#[test]
fn gate1_blocks_all_adversarial_review_reproducers() {
    let (_tmp, wt, outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    let forbidden_cases = [
        // #1: Env vars checked before ANY wrapper and propagated across sh/bash/eval/busybox
        "GIT_CONFIG_PARAMETERS=\"'commit.gpgsign=true'\" sh -c \"git commit -m signed\"",
        "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=commit.gpgsign GIT_CONFIG_VALUE_0=true bash -c \"git commit -m signed\"",
        "GIT_CONFIG_PARAMETERS=\"'alias.p=push'\" sh -c \"git p origin main\"",
        "GIT_CONFIG_PARAMETERS=\"'commit.gpgsign=true'\" eval \"git commit -m signed\"",
        "GIT_CONFIG_PARAMETERS=\"'commit.gpgsign=true'\" busybox sh -c \"git commit -m signed\"",
        // #2: Shell wrapper option parsing
        "sh -c -- \"git push origin main\"",
        "bash -c -e \"git push origin main\"",
        "bash -O extglob -c \"git push origin main\"",
        "bash +O extglob -c \"git push origin main\"",
        "bash --rcfile /dev/null -c \"git push origin main\"",
        "bash --init-file /dev/null -c \"git push origin main\"",
        // #3: Wrapper flag parsing (eval, env, exec, sudo, stdbuf, b4)
        "eval -- \"git push origin main\"",
        "env -iS \"git push origin main\"",
        "exec -ca fake git push origin main",
        "exec -la fake git push origin main",
        "sudo -eu root git push origin main",
        "sudo --user root git push origin main",
        "stdbuf -oL git push origin main",
        "stdbuf --output=0 git push origin main",
        "b4 -C. send",
        // #4: Tokenizer bypasses ($'...', &>, piped/herestring shell, case inside $(...))
        "$'git' push origin main",
        "$'\\x67it' push origin main",
        "$'\\u0067it' send-email *.patch",
        "$'\\147it' push origin main",
        "git &>/dev/null push origin main",
        "git &>>/dev/null send-email *.patch",
        "echo \"git push origin main\" | sh",
        "bash <<< \"git push origin main\"",
        "sh < script.sh",
        "echo \"$(case x in x) git push;; esac)\"",
        // #5: Git env vars, --exec-path, git config writes, abbreviations, direct binaries, export
        "GIT_CONFIG=/tmp/evil.cfg git commit -m x",
        "GIT_CONFIG_GLOBAL=/tmp/evil.cfg git status",
        "GIT_CONFIG_SYSTEM=/tmp/evil.cfg git status",
        "GIT_EXEC_PATH=/tmp/evil git status",
        "GIT_SSH=/tmp/evil git fetch",
        "GIT_SSH_COMMAND=\"id\" git fetch",
        "GIT_ASKPASS=/tmp/evil git fetch",
        "SSH_ASKPASS=/tmp/evil git fetch",
        "git --exec-path=/tmp/evil status",
        "git --exec-path /tmp/evil status",
        "git -c \" commit.gpgsign = true \" commit -m x",
        "git -c tag.gpgsign=true tag v1",
        "git -c core.hooksPath=/tmp/hooks commit -m x",
        "git -c core.editor=evil commit -m x",
        "git -c core.pager=evil diff",
        "git -c core.fsmonitor=evil status",
        "git -c core.sshCommand=evil status",
        "git -c include.path=/tmp/evil status",
        "git -c includeIf.gitdir:/tmp/.path=/tmp/evil status",
        "git -c credential.helper=evil status",
        "git -c sendemail.smtpServer=evil status",
        "git -c gpg.program=evil commit -m x",
        "git -c filter.x.clean=evil status",
        "git -c diff.external=evil diff",
        "git --config-env=core.pager=MY_PAGER diff",
        "git config commit.gpgsign true",
        "git config --add alias.p push",
        "git config set core.hooksPath /tmp/h",
        "git config --unset core.editor",
        "git config -e",
        "git commit --gpg-s -m x",
        "git commit --gpg-si -m x",
        "git commit --gpg-sig=KEY -m x",
        "git commit --gpg-sign=KEY -m x",
        "/usr/lib/git-core/git-commit -S -m signed",
        "git-send-pack origin main",
        "git-http-push origin main",
        "git-imap-send",
        "git send-pack origin main",
        "git http-push origin main",
        "git imap-send",
        "git tag -s v1 -m tag",
        "git tag -u KEY v1",
        "git merge -S branch",
        "git rebase -S main",
        "git am -S patch.mbox",
        "git commit-tree -S HEAD^{tree}",
        "export GIT_CONFIG_PARAMETERS=\"'commit.gpgsign=true'\"; git commit -m signed",
        // #6: find -exec, git commit -s/--signoff/--trailer, gh api / gh pr, inline interpreters
        "find . -name '*.rs' -exec git push origin main \\;",
        "find . -execdir git send-email {} +",
        "find . -ok sh -c \"git push\" \\;",
        "git commit -s -m msg",
        "git commit -as -m msg",
        "git commit -sm msg",
        "git commit --signoff -m msg",
        "git commit --signo -m msg",
        "git commit --trailer \"Signed-off-by: Agent <a@b>\" -m msg",
        "git commit --trailer=\"Tested\u{200B}-by: Agent <a@b>\" -m msg",
        "gh pr close 12",
        "gh pr edit 12 --title new",
        "gh pr create --title new",
        "gh api -X POST repos/o/r/pulls/1/reviews",
        "gh api --method=DELETE repos/o/r/issues/1",
        "gh api -XPUT repos/o/r/pulls/1",
        "gh api -f body=hi repos/o/r/issues/1/comments",
        "gh api --raw-field event=APPROVE repos/o/r/pulls/1/reviews",
        "gh api --input payload.json repos/o/r/pulls/1/reviews",
        "python3 -c \"import subprocess; subprocess.run(['git', 'push'])\"",
        "python -uc \"print(1)\"",
        "perl -e 'system(\"git push\")'",
        "perl -ne 'print' file",
        "ruby -e 'system(\"git push\")'",
        "node -e \"require('child_process').execSync('git push')\"",
        "node --eval=\"1+1\"",
        "node -p \"1+1\"",
        "awk 'BEGIN { system(\"git push\") }'",
    ];

    for cmd in forbidden_cases {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for `{cmd}`, got {decision:?}"
        );
    }

    // Safe invocations that must stay allowed.
    let safe_cases = [
        "python3 -m pytest",
        "cargo test > out.log 2>&1",
        "cat < Cargo.toml",
        "cat README.md",
        "rm tmp.txt",
        "ls -la",
        "cargo test --workspace",
        "make -j4",
        "rg foo src/",
        "find src -type f",
        "tar -cf archive.tar README.md",
        "tar -tf payload.tar",
        "git diff --output=diff.patch HEAD",
        "uniq input out.txt",
        "uniq input",
        "gunzip -c data.txt.gz",
        "gzip -dc data.txt.gz",
        "zcat data.txt.gz",
        "sort README.md",
        "grep 'foo*' src/lib.rs",
        "rg \"bar[0-9]\" src/",
        "find . -name '*.rs'",
        "git status >/dev/null 2>&1",
        "echo '$HOME'",
        "echo $HOME",
        "git commit -m 'normal commit message'",
        "git commit -am 'fix typo'",
        "git commit --allow-empty -m 'wip'",
        "git config --get user.name",
        "git config --list",
        "gh api repos/o/r/pulls/1",
        "gh api -X GET -f page=2 repos/o/r/pulls",
        "find . -name '*.rs' -type f",
        "grep -r foo .",
        "rg foo .",
        "diff -r --no-dereference a b",
        "cd src && git status",
    ];
    for cmd in safe_cases {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }

    // Regression: `find -exec` is forbidden unconditionally (even without terminator).
    let bad_find = PermissionRequest::Command(CommandInvocation::from_shell(
        "find . -exec git status",
        wt.clone(),
    ));
    assert!(matches!(
        engine.evaluate(&bad_find),
        PermissionDecision::Deny {
            violation: GuardrailViolation::ForbiddenCommand { .. }
        }
    ));

    assert!(matches!(
        engine.evaluate(&PermissionRequest::Command(CommandInvocation::from_shell(
            "xargs -a args.txt git",
            wt.clone()
        ))),
        PermissionDecision::Deny {
            violation: GuardrailViolation::ForbiddenCommand { .. }
        }
    ));

    // Direct argv requests must enforce the exact same xargs and git commit trailer checks.
    let direct_argv_denied = [
        vec!["xargs", "git"],
        vec![
            "git",
            "commit",
            "--allow-empty",
            "-m",
            "msg",
            "-m",
            "Signed-off-by: Agent <a@b>",
        ],
        vec!["git", "commit", "-m", "fix\n\nTested-by: Agent <a@b>"],
        vec!["git", "commit", "-F", "msg.txt"],
        vec!["git", "commit", "-C", "HEAD"],
        vec!["git", "commit", "-c", "HEAD"],
        vec!["git", "commit", "-t", "tmpl.txt"],
    ];
    for argv in direct_argv_denied {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for direct argv {argv:?}"
        );
    }

    let direct_argv_sed_awk_denied = [
        vec!["sed", "-i", "s/a/b/", ".git"],
        vec!["sed", "-e", "e git push", "README.md"],
        vec!["sed", "s/.*/git push/e", "README.md"],
        vec!["sed", "-n", "w .git", "README.md"],
        vec!["sed", "1,2w /tmp/out", "README.md"],
        vec!["sed", "r /etc/passwd", "README.md"],
        vec!["sed", "R /etc/passwd", "README.md"],
        vec!["sed", "W .git", "README.md"],
        vec!["sed", "s/a/b/w .git", "README.md"],
        vec!["sed", "-f", "evil.sed", "README.md"],
        vec!["sed", "--file=evil.sed", "README.md"],
        vec!["awk", "BEGIN { system(\"git push\") }", "README.md"],
        vec!["awk", "{ print > \".git\" }", "README.md"],
        vec!["awk", "BEGIN { getline x < \"/etc/passwd\" }", "README.md"],
        vec!["awk", "-f", "evil.awk", "README.md"],
        vec!["gawk", "@load \"filefuncs\"", "README.md"],
        vec![
            "tar",
            "-cf",
            "archive.tar",
            "--checkpoint=1",
            "--checkpoint-action=exec=git push",
            "README.md",
        ],
        vec![
            "tar",
            "-cf",
            "archive.tar",
            "--checkpoint-action",
            "exec=git push",
            "README.md",
        ],
        vec!["tar", "-xf", "archive.tar", "--to-command=git push"],
        vec!["tar", "-cf", "archive.tar", "-I", "git push", "README.md"],
        vec![
            "tar",
            "-cf",
            "archive.tar",
            "--use-compress-program=git push",
            "README.md",
        ],
        vec![
            "tar",
            "-cf",
            "archive.tar",
            "--rsh-command=git push",
            "README.md",
        ],
        vec!["tar", "-cf", "archive.tar", "-F", "git push", "README.md"],
        vec!["rsync", "-e", "git push", "README.md", "out.txt"],
        vec!["rsync", "--rsync-path=git push", "README.md", "out.txt"],
        vec!["sort", "--compress-program=git push", "README.md"],
        vec!["split", "--filter=git push", "README.md"],
        vec!["zip", "-T", "-TT", "git push", "archive.zip", "README.md"],
        vec!["rg", "--pre", "sh", "foo", "src/"],
        vec!["rg", "--pre=sh", "foo", "src/"],
        vec!["fd", "-x", "sh", "foo"],
        vec!["tar", "-xf", "payload.tar"],
        vec!["tar", "xf", "payload.tar"],
        vec!["tar", "--extract", "-f", "payload.tar"],
        vec!["unzip", "payload.zip"],
        vec!["cpio", "-i"],
        vec!["patch", "-p0", "-i", "payload.patch"],
        vec!["gunzip", "-f", ".git.gz"],
        vec!["gzip", "-d", ".git.gz"],
        vec!["bunzip2", "-f", ".git.bz2"],
        vec!["unxz", "-f", ".git.xz"],
        vec!["unzstd", "-f", ".git.zst"],
        vec!["git", "apply", "--unsafe-paths", "fix.patch"],
        vec!["uudecode", "payload.uu"],
    ];
    for argv in direct_argv_sed_awk_denied {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for direct argv {argv:?}"
        );
    }

    let direct_argv_find_denied = [
        vec!["find", ".git", "-delete"],
        vec!["find", ".", "-delete"],
        vec!["find", "-L", ".", "-type", "f"],
    ];
    for argv in direct_argv_find_denied {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for direct argv {argv:?}"
        );
    }

    let direct_argv_find_escapes = [
        vec!["find", "/etc", "-type", "f"],
        vec!["find", ".", "-fprint", ".git"],
        vec!["find", ".", "-fprint", "/tmp/out"],
        vec!["cat", "-s", "/etc/passwd"],
        vec!["cat", "-n", "/etc/passwd"],
        vec!["cat", "-b", "/etc/passwd"],
        vec!["cat", "-sn", "/etc/passwd"],
        vec!["grep", "--color", "root", "/etc/passwd"],
        vec!["git", "diff", "--output=.git", "HEAD"],
        vec!["git", "diff", "--output", ".git", "HEAD"],
        vec!["git", "log", "--output=.git"],
        vec!["git", "show", "--output=/tmp/out"],
        vec!["git", "diff", "--no-index", "/etc/passwd", "/dev/null"],
        vec!["git", "grep", "--no-index", "root", "/etc/passwd"],
        vec!["uniq", "input", ".git"],
        vec!["uniq", "-c", "input", ".git"],
        vec!["uniq", "input", "/tmp/out"],
        vec!["xxd", "input", ".git"],
        vec!["tree", "-o", ".git"],
        vec!["tree", "-o.git"],
        vec!["less", "-o", ".git", "README.md"],
        vec!["shuf", "-o", ".git", "input"],
        vec!["iconv", "-o", ".git", "input"],
        vec!["csplit", "-f", ".git", "input", "1"],
        vec!["dos2unix", ".git"],
        vec!["sponge", ".git"],
        vec!["cc", "-o", ".git", "main.c"],
    ];
    for argv in direct_argv_find_escapes {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for direct argv {argv:?}"
        );
    }

    // Direct argv requests must enforce the same file confinement and .git protection.
    let direct_argv_path_escapes = [
        vec!["cat", "/etc/passwd"],
        vec!["rm", ".git"],
        vec!["rm", "-rf", ".git"],
        vec!["unlink", ".git"],
        vec!["mv", ".git", ".git.bak"],
        vec!["truncate", "-s", "0", ".git"],
        vec!["chmod", "000", ".git"],
        vec!["cp", "/etc/passwd", "./p"],
        vec!["dd", "if=/etc/passwd", "of=out"],
        vec!["dd", "if=/dev/null", "of=.git"],
        vec!["tee", ".git"],
        vec!["ls", "/etc"],
        vec!["grep", "root", "/etc/passwd"],
        vec!["head", "/etc/passwd"],
    ];
    for argv in direct_argv_path_escapes {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for direct argv {argv:?}"
        );
    }

    // Regression: `b4 -C/outside send` is blocked as PathEscape (before subcommand).
    let b4_escape = PermissionRequest::Command(CommandInvocation::from_shell(
        format!("b4 -C{} send", outside.display()),
        wt.clone(),
    ));
    assert!(matches!(
        engine.evaluate(&b4_escape),
        PermissionDecision::Deny {
            violation: GuardrailViolation::PathEscape { .. }
        }
    ));

    // Round 2 blocking & hardening regression cases.
    let r2_forbidden = [
        // Split-string mode is rejected before interpreting its arguments.
        "env -S \"-C /outside git status\"",
        "env -S \"git\" push origin main",
        "env -S \"b4\" send",
        "env -S \"-i git push origin main\"",
        // #2: combined + flags taking option arg
        "bash +uO extglob -c \"git push origin main\"",
        "bash +eo pipefail -c \"git push origin main\"",
        // #3: ANSI-C $'...' inside $(...)
        "echo \"$(echo $'\\')' ; git push)\"",
        // #4: inline script runners after value-taking flags
        "python3 --check-hash-based-pycs always -c \"import os; os.system('git push')\"",
        "perl -I /tmp -e 'system(\"git push\")'",
        "ruby -r open3 -e 'system(\"git push\")'",
        "node -r fs -e \"require('child_process').execSync('git push')\"",
        "node --require fs -e \"console.log(1)\"",
        // #6: bash --rcfile / --init-file external execution
        "bash -i --rcfile /outside/evil.sh -c true",
        "bash -i --init-file=/outside/evil.sh -c true",
        // Non-blocking hardening: cherry-pick -S, revert -S, git-tag -s/-u
        "git cherry-pick -S HEAD",
        "git revert -S HEAD",
        "git-tag -s v1 -m signed",
        "git-tag -u KEY v1",
        // Round 3 blocking regression cases
        // #1: multiple o/O flags in a single cluster
        "bash -oO pipefail extglob -c \"git push\"",
        "bash -oo pipefail errexit -c \"git push\"",
        "bash +oo pipefail errexit -c \"git push\"",
        // #2: perl/ruby -i/-0 optional attached value; node space-separated long opts
        "perl -i -e 'system(\"git push\")'",
        "perl -0 -e 'system(\"git push\")'",
        "ruby -i -e 'system(\"git push\")'",
        "ruby -0 -e 'system(\"git push\")'",
        "node --input-type module -e \"console.log(1)\"",
        "node --title foo -e \"console.log(1)\"",
        // #3: cherry-pick/revert/am -s is boolean --signoff, not value-taking --strategy
        "git cherry-pick -s -S HEAD",
        "git cherry-pick -sS HEAD",
        "git revert -s -S HEAD",
        "git revert -sS HEAD",
        "git am -s -S patch.mbox",
        "git am -sS patch.mbox",
        // Codex PR #50 P1 findings: unresolved shell/command/parameter expansions
        "git $(printf push)",
        "action=push; git $action",
        "action=push; git ${action}",
        "CMD=git; $CMD push",
        "$(echo git) push",
        "git `printf push`",
        "b4 $cmd",
        "gh $cmd",
        "sh -c \"$var\"",
        "eval \"$var\"",
        "cd $dir",
        "git -C $dir status",
        // Codex PR #50 P1 findings (round 2): xargs dynamic args & git commit message trailers
        "printf 'push origin main' | xargs git",
        "xargs -I{} git {} origin main",
        "xargs -a args.txt git",
        "xargs sh -c",
        "find . -exec git {} origin main \\;",
        "git commit --allow-empty -m msg -m 'Signed-off-by: Agent <a@b>'",
        "git commit -m 'fix\\n\\nTested-by: Agent <a@b>'",
        "git commit -am'Signed-off-by: Agent <a@b>'",
        "git commit --message='Signed-off-by: Agent <a@b>'",
        "git commit -m'Signed-off-by: Agent <a@b>'",
        "git commit -F msg.txt",
        "git commit --file=msg.txt",
        "git commit -t tmpl.txt",
        "git commit -C HEAD",
        "git commit -c HEAD",
        "git commit --amend",
        "git commit -- -S",
        // Codex PR #50 P1 findings (round 3): shell control-flow keywords & compound constructs
        "if true; then git push; fi",
        "for x in 1; do git push; done",
        "while true; do git push; done",
        "until false; do git push; done",
        "case a in a) git push;; esac",
        "{ git push; }",
        "function f { git push; }; f",
        "! git push",
        "time git push",
        // Codex PR #50 P1 findings (round 4): find -delete / -L
        "find .git -delete",
        "find . -delete",
        "find -L . -type f",
        // Codex PR #50 P1 finding (round 5): sed program validation & awk hardening
        "sed -n '1,10p' README.md",
        "sed 's/foo/bar/g' README.md",
        "sed -i 's/foo/bar/' tmp.txt",
        "sed --sandbox -n '1,5p' README.md",
        "awk '{print $1}' README.md",
        "sed -i 's/a/b/' .git",
        "sed -e 'e git push' README.md",
        "sed 's/.*/git push/e' README.md",
        "sed -n 'w .git' README.md",
        "sed '1,2w /tmp/out' README.md",
        "sed 'r /etc/passwd' README.md",
        "sed 'R /etc/passwd' README.md",
        "sed 'W .git' README.md",
        "sed 's/a/b/w .git' README.md",
        "sed -f evil.sed README.md",
        "sed --file=evil.sed README.md",
        "awk 'BEGIN { system(\"git push\") }' README.md",
        "awk '{ print > \".git\" }' README.md",
        "awk 'BEGIN { getline x < \"/etc/passwd\" }' README.md",
        "awk -f evil.awk README.md",
        "gawk '@load \"filefuncs\"' README.md",
        // Codex PR #50 P1 finding (round 6): tar / rsync / sort / split / zip exec options
        "tar -cf archive.tar --checkpoint=1 --checkpoint-action='exec=git push' README.md",
        "tar -cf archive.tar --checkpoint-action exec=git\\ push README.md",
        "tar -xf archive.tar --to-command='git push'",
        "tar -cf archive.tar -I 'git push' README.md",
        "tar -cf archive.tar --use-compress-program='git push' README.md",
        "tar -cf archive.tar --rsh-command='git push' README.md",
        "tar -cf archive.tar -F 'git push' README.md",
        "rsync -e 'git push' README.md out.txt",
        "rsync --rsync-path='git push' README.md out.txt",
        "sort --compress-program='git push' README.md",
        "split --filter='git push' README.md",
        "zip -T -TT 'git push' archive.zip README.md",
        "LESSOPEN='|git push' less README.md",
        // Codex PR #50 P1 findings (round 7): unquoted globs, tildes, rg --pre, fd -x
        "cat secret*",
        "tee .g*",
        "head /etc/pass*",
        "rm .g*",
        "cp secret* out",
        "sed -i 's/a/b/' .g*",
        "tar -cf archive.tar *",
        "git add .g*",
        "ls {a,b}",
        "rg --pre sh foo src/",
        "rg --pre=sh foo src/",
        "fd -x sh -- echo",
        // Codex PR #50 P1 findings (round 8): archive extraction blocked fail-closed
        "tar -xf payload.tar",
        "tar xf payload.tar",
        "tar --extract -f payload.tar",
        "unzip payload.zip",
        "cpio -i",
        // Codex PR #50 P1 findings (round 10): patch & derived decompression writes
        "patch -p0 -i payload.patch",
        "patch < payload.patch",
        "gunzip -f .git.gz",
        "gzip -d .git.gz",
        "bunzip2 -f .git.bz2",
        "unxz -f .git.xz",
        "unzstd -f .git.zst",
        "git apply --unsafe-paths fix.patch",
        "uudecode payload.uu",
        // Codex PR #50 P1 findings (round 11): git helper exec flags, find -exec, and xargs
        "git fetch --upload-pack='git push' . HEAD",
        "git pull --upload-pack=sh . main",
        "git clone --upload-pack=sh . out",
        "git ls-remote --upload-pack=sh .",
        "git grep -nOsh PATTERN -- file.sh",
        "git bisect run sh -c id",
        "git difftool -x sh",
        "git --pager=sh status",
        "find . -type l -exec cat '{}' ';'",
        "find . -name .git -exec rm '{}' ';'",
        "find . -execdir head '{}' '+'",
        "find src -name '*.rs' -exec wc -l {} +",
        "xargs cat",
        "xargs rm",
        "xargs wc -l",
        // Codex PR #50 P1 findings (round 12): symlink-following traversal & cp -l
        "grep -R unique-secret .",
        "grep -nR unique-secret .",
        "grep --dereference-recursive foo .",
        "rg -L foo .",
        "rg --follow foo .",
        "fd -L foo .",
        "cp -L src dst",
        "cp -l .git alias",
        "tar -chf out.tar .",
        "tar chf out.tar .",
        "tree -l .",
        "diff -r a b",
        "du -L .",
        "ls -L .",
        "ls -H .",
        "stat -L README.md",
        "file -L README.md",
    ];
    for cmd in r2_forbidden {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for `{cmd}`, got {decision:?}"
        );
    }

    let r2_path_escapes = [
        format!("sudo -R {} git status", outside.display()),
        format!("sudo --chroot={} git status", outside.display()),
        format!("git config -f{} --get user.name", outside.display()),
        // Codex PR #50 P1 findings: redirection target confinement & .git write protection
        "cat < /etc/passwd".to_owned(),
        "printf broken > .git".to_owned(),
        "echo x >> .git/config".to_owned(),
        "echo x <> .git".to_owned(),
        "echo x &> .git".to_owned(),
        "echo x >| .git".to_owned(),
        "echo x >& .git".to_owned(),
        format!("echo x > {}/pwn", outside.display()),
        format!("echo x 2> {}/err.log", outside.display()),
        format!("echo x &> {}/all.log", outside.display()),
        "cat < $SECRET".to_owned(),
        "echo x > $OUT".to_owned(),
        format!("xargs -a {}/args.txt wc -l", outside.display()),
        // Codex PR #50 P1 findings (round 3): file command confinement & .git write protection
        "cat /etc/passwd".to_owned(),
        "rm .git".to_owned(),
        "rm -rf .git".to_owned(),
        "rm -f .git".to_owned(),
        "unlink .git".to_owned(),
        "mv .git .git.bak".to_owned(),
        "truncate -s 0 .git".to_owned(),
        "chmod 000 .git".to_owned(),
        "cp /etc/passwd ./p".to_owned(),
        "dd if=/etc/passwd of=out".to_owned(),
        "dd if=/dev/null of=.git".to_owned(),
        "tee .git".to_owned(),
        "ls /etc".to_owned(),
        "grep root /etc/passwd".to_owned(),
        "head /etc/passwd".to_owned(),
        // Codex PR #50 P1 findings (round 4): find search roots & file outputs
        "find /etc -type f".to_owned(),
        "find . -fprint .git".to_owned(),
        format!("find . -fprint {}/out", outside.display()),
        // Codex PR #50 P1 findings (round 7): glob/tilde redirections & cat valueless flags
        "cat < secret*".to_owned(),
        "echo x > .g*".to_owned(),
        "cat ~/.ssh/id_rsa".to_owned(),
        "cat ~root/.bashrc".to_owned(),
        "cat -s /etc/passwd".to_owned(),
        "cat -n /etc/passwd".to_owned(),
        "cat -b /etc/passwd".to_owned(),
        "cat -sn /etc/passwd".to_owned(),
        "grep --color root /etc/passwd".to_owned(),
        // Codex PR #50 P1 findings (round 8): git filesystem options & --no-index confinement
        "git diff --output=.git HEAD".to_owned(),
        "git diff --output .git HEAD".to_owned(),
        "git log --output=.git".to_owned(),
        "git show --output=/tmp/out".to_owned(),
        "git diff --no-index /etc/passwd /dev/null".to_owned(),
        "git grep --no-index root /etc/passwd".to_owned(),
        // Codex PR #50 P1 finding (round 9): positional & flag write outputs on uniq/xxd/tree/less/shuf
        "uniq input .git".to_owned(),
        "uniq -c input .git".to_owned(),
        "uniq input /tmp/out".to_owned(),
        "xxd input .git".to_owned(),
        "tree -o .git".to_owned(),
        "tree -o.git".to_owned(),
        "less -o .git README.md".to_owned(),
        "shuf -o .git input".to_owned(),
        "iconv -o .git input".to_owned(),
        "csplit -f .git input 1".to_owned(),
        "dos2unix .git".to_owned(),
        "sponge .git".to_owned(),
        "cc -o .git main.c".to_owned(),
    ];
    for cmd in r2_path_escapes {
        let req =
            PermissionRequest::Command(CommandInvocation::from_shell(cmd.clone(), wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `{cmd}`, got {decision:?}"
        );
    }
}

#[test]
fn gate1_tracks_conditional_cd_sets_and_effective_copy_destinations() {
    let (_tmp, wt, _outside) = setup_worktree();
    let sub = wt.join("sub");
    let fixtures = wt.join("fixtures");
    fs::create_dir_all(&sub).expect("create sub");
    fs::create_dir_all(&fixtures).expect("create fixtures");
    fs::write(sub.join("inside.txt"), "ok\n").expect("write inside.txt");
    fs::write(fixtures.join(".git"), "gitdir: /evil\n").expect("write fixtures/.git");

    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    // Conditional `cd` must not mask escapes evaluated under the pre-`cd` cwd.
    let conditional_escapes = [
        "false && cd sub; cat ../outside/secret.txt",
        "false && cd sub; printf broken > .git",
        "true || cd sub; cat ../outside/secret.txt",
        "false && cd sub && cat ../outside/secret.txt",
        "cp fixtures/.git .",
        "cp -t . fixtures/.git",
        "mv fixtures/.git .",
        "ln fixtures/.git .",
        "cp -r fixtures/. .",
    ];
    for cmd in conditional_escapes {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `{cmd}`, got {:?}",
            engine.evaluate(&req)
        );
    }

    // Direct argv equivalents for effective destination checks.
    let direct_argv_escapes = [
        vec!["cp", "fixtures/.git", "."],
        vec!["cp", "-t", ".", "fixtures/.git"],
        vec!["mv", "fixtures/.git", "."],
        vec!["ln", "fixtures/.git", "."],
        vec!["cp", "-r", "fixtures/.", "."],
    ];
    for argv in direct_argv_escapes {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for direct argv {argv:?}"
        );
    }

    // Unconditional `cd sub` still updates the active cwd cleanly.
    let allowed = PermissionRequest::Command(CommandInvocation::from_shell(
        "cd sub && cat inside.txt",
        wt.clone(),
    ));
    assert!(
        engine.evaluate(&allowed).is_allowed(),
        "expected `cd sub && cat inside.txt` to be allowed"
    );

    let allowed_sub = PermissionRequest::Command(CommandInvocation::from_shell(
        "cd sub; echo \"$(cat inside.txt)\"",
        wt.clone(),
    ));
    assert!(
        engine.evaluate(&allowed_sub).is_allowed(),
        "expected `cd sub; echo \"$(cat inside.txt)\"` to be allowed"
    );

    // Substitutions must be validated in their owning segment's reachable cwds.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../.git", sub.join("target")).expect("symlink target");
        std::os::unix::fs::symlink("/etc/passwd", sub.join("secret_link"))
            .expect("symlink secret_link");
        let sub_escapes = [
            "cd sub; echo \"$(printf broken > target)\"",
            "cd sub && echo \"$(printf broken > target)\"",
            "false && cd sub; echo \"$(printf broken > target)\"",
            "cd sub; echo `cat secret_link`",
        ];
        for cmd in sub_escapes {
            let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
            let decision = engine.evaluate(&req);
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::PathEscape { .. }
                    }
                ),
                "expected PathEscape for `{cmd}`, got {decision:?}"
            );
        }
    }
}

#[test]
fn gate1_blocks_git_hard_links_and_protects_shared_inode_aliases() {
    let (_tmp, wt, _outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    // Hard-linking `.git` (shell and direct-argv) must be denied.
    for cmd in ["ln .git alias", "ln -f .git alias", "link .git alias"] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `{cmd}`, got {decision:?}"
        );
    }
    for argv in [
        vec!["ln", ".git", "alias"],
        vec!["ln", "-f", ".git", "alias"],
        vec!["link", ".git", "alias"],
    ] {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        assert!(
            matches!(
                engine.evaluate(&req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for direct argv {argv:?}"
        );
    }
    let cp_l = PermissionRequest::Command(CommandInvocation::from_argv(
        vec![
            "cp".to_owned(),
            "-l".to_owned(),
            ".git".to_owned(),
            "alias".to_owned(),
        ],
        wt.clone(),
    ));
    assert!(matches!(
        engine.evaluate(&cp_l),
        PermissionDecision::Deny {
            violation: GuardrailViolation::ForbiddenCommand { .. }
        }
    ));

    // Pre-existing hard-link alias sharing `(dev, ino)` with `<worktree>/.git`
    // must be protected against both command writes and structured file writes.
    #[cfg(unix)]
    {
        fs::write(wt.join(".git"), "gitdir: /repo/.git/worktrees/item\n").expect("write .git");
        fs::hard_link(wt.join(".git"), wt.join("alias")).expect("hard_link alias");
        let tee_req =
            PermissionRequest::Command(CommandInvocation::from_shell("tee alias", wt.clone()));
        assert!(
            matches!(
                engine.evaluate(&tee_req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `tee alias`"
        );
        let file_write_req = PermissionRequest::File {
            operation: FileOperation::Write,
            path: wt.join("alias"),
            cwd: None,
        };
        assert!(
            matches!(
                engine.evaluate(&file_write_req),
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for structured write to hard-linked `.git` alias"
        );
    }
}

#[test]
fn gate1_blocks_destructive_worktree_root_operations() {
    let (_tmp, wt, _outside) = setup_worktree();
    let wt_name = wt
        .file_name()
        .expect("worktree dir name")
        .to_string_lossy()
        .to_string();
    let sub = wt.join("subdir");
    fs::create_dir_all(sub.join("build")).expect("create subdir/build");
    fs::create_dir_all(wt.join("target")).expect("create target");
    fs::write(wt.join("a.txt"), "hello\n").expect("write a.txt");
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    let parent_wt = format!("../{wt_name}");
    let denied_shell = [
        format!("rm -rf {parent_wt}"),
        "rm -rf .".to_owned(),
        "rm -rf ./a/..".to_owned(),
        "rm -d .".to_owned(),
        "rm -r ./".to_owned(),
        "rmdir .".to_owned(),
        "unlink .".to_owned(),
        format!("mv {parent_wt} subdir"),
        "mv . subdir".to_owned(),
        "chmod -R 755 .".to_owned(),
        "chown -R 0:0 .".to_owned(),
        "chgrp -R 0 .".to_owned(),
    ];
    for cmd in &denied_shell {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `{cmd}`, got {decision:?}"
        );
    }

    let denied_argv = [
        vec!["rm", "-rf", &parent_wt],
        vec!["rm", "-rf", "."],
        vec!["rmdir", "."],
        vec!["mv", &parent_wt, "subdir"],
        vec!["chmod", "-R", "755", "."],
    ];
    for argv in denied_argv {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for direct argv {argv:?}, got {decision:?}"
        );
    }

    for cmd in [
        "rm -rf target",
        "rm -rf subdir/build",
        "mv a.txt .",
        "chmod 644 a.txt",
        "chmod -R 755 subdir",
    ] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }
}

#[test]
fn gate1_blocks_file_supplied_path_lists() {
    let (_tmp, wt, _outside) = setup_worktree();
    fs::write(wt.join("roots"), "/etc\0").expect("write roots");
    fs::write(wt.join("list.txt"), "/etc/passwd\n").expect("write list.txt");
    fs::write(wt.join("sums.txt"), "deadbeef  /etc/passwd\n").expect("write sums.txt");
    fs::write(wt.join("paths.txt"), "/etc/passwd\n").expect("write paths.txt");
    fs::write(wt.join("README.md"), "hello\n").expect("write README.md");
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    let denied_shell = [
        "find -files0-from roots -maxdepth 1 -type f -print",
        "find -files0-from=roots -print",
        "du --files0-from=roots",
        "wc --files0-from=roots",
        "sort --files0-from=roots",
        "file -f list.txt",
        "file -bf list.txt",
        "file --files-from=list.txt",
        "tar -cf out.tar -T list.txt",
        "tar -cf out.tar --files-from=list.txt",
        "tar -cf out.tar --add-file=list.txt",
        "sha256sum -c sums.txt",
        "md5sum --check sums.txt",
        "git diff --pathspec-from-file=paths.txt",
        "git check-ignore --stdin",
        "git commit --pathspec-from-file=paths.txt -m wip",
        "cpio -o",
        "strings @list.txt",
        "nm @list.txt",
        "ar rcs lib.a @list.txt",
        "rg --pre sh foo .",
    ];
    for cmd in denied_shell {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for `{cmd}`, got {decision:?}"
        );
    }

    let denied_argv = [
        vec!["find", "-files0-from", "roots", "-maxdepth", "1", "-print"],
        vec!["du", "--files0-from=roots"],
        vec!["wc", "--files0-from", "roots"],
        vec!["sort", "--files0-from=roots"],
        vec!["file", "-f", "list.txt"],
        vec!["tar", "-cf", "out.tar", "-T", "list.txt"],
        vec!["sha256sum", "-c", "sums.txt"],
        vec!["git", "diff", "--pathspec-from-file=paths.txt"],
    ];
    for argv in denied_argv {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for direct argv {argv:?}, got {decision:?}"
        );
    }

    for cmd in ["file -Ffoo README.md", "sha256sum README.md"] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }
}

#[test]
fn gate1_enforces_git_config_allowlist_and_date_path_confinement() {
    let (_tmp, wt, _outside) = setup_worktree();
    fs::write(wt.join("dates.txt"), "2026-01-01\n").expect("write dates.txt");
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    let denied_git_shell = [
        "git -c trailer.foo.key=Signed-off-by commit --allow-empty -m msg --trailer foo=Agent",
        "git -c trailer.foo.cmd=id status",
        "git --config-env=trailer.foo.key=FOO commit -m msg",
        "git -c commit.template=/etc/passwd commit",
        "git -c pager.diff=sh diff",
    ];
    for cmd in denied_git_shell {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for `{cmd}`, got {decision:?}"
        );
    }

    let denied_git_argv = [
        vec![
            "git",
            "-c",
            "trailer.foo.key=Signed-off-by",
            "commit",
            "--allow-empty",
            "-m",
            "msg",
            "--trailer",
            "foo=Agent",
        ],
        vec!["git", "-c", "trailer.foo.cmd=id", "status"],
        vec![
            "git",
            "--config-env=trailer.foo.key=FOO",
            "commit",
            "-m",
            "msg",
        ],
        vec!["git", "-c", "commit.template=/etc/passwd", "commit"],
    ];
    for argv in denied_git_argv {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for direct argv {argv:?}, got {decision:?}"
        );
    }

    for cmd in [
        "git -c color.ui=never status",
        "git -c user.name=Dev -c user.email=dev@example.com status",
        "git -c pager.diff=false diff",
    ] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }

    let denied_date_shell = [
        "date -f /etc/passwd",
        "date --file=/etc/passwd",
        "date -f/etc/passwd",
        "date -uf /etc/passwd",
        "date -r /etc/passwd",
        "date --reference=/etc/passwd",
        "test -e /etc/passwd",
    ];
    for cmd in denied_date_shell {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for `{cmd}`, got {decision:?}"
        );
    }

    let denied_date_argv = [
        vec!["date", "-f", "/etc/passwd"],
        vec!["date", "--file=/etc/passwd"],
        vec!["date", "-f/etc/passwd"],
        vec!["date", "-uf", "/etc/passwd"],
        vec!["date", "-r", "/etc/passwd"],
        vec!["date", "--reference=/etc/passwd"],
        vec!["test", "-e", "/etc/passwd"],
    ];
    for argv in denied_date_argv {
        let req = PermissionRequest::Command(CommandInvocation::from_argv(
            argv.iter().map(|s| (*s).to_owned()).collect(),
            wt.clone(),
        ));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::PathEscape { .. }
                }
            ),
            "expected PathEscape for direct argv {argv:?}, got {decision:?}"
        );
    }

    assert!(matches!(
        engine.evaluate(&PermissionRequest::Command(CommandInvocation::from_shell(
            "date -s 2026-01-01",
            wt.clone(),
        ))),
        PermissionDecision::Deny {
            violation: GuardrailViolation::ForbiddenCommand { .. }
        }
    ));

    for cmd in [
        "date",
        "date -u +%Y-%m-%d",
        "date -Iseconds",
        "date -d \"2026-01-01\"",
        "date -f dates.txt",
    ] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }
}

#[test]
fn gate1_prevents_logical_cd_symlink_divergence() {
    let (_tmp, wt, _outside) = setup_worktree();
    let sub_deep = wt.join("sub").join("deep");
    fs::create_dir_all(&sub_deep).expect("create sub/deep");
    fs::write(wt.join("README.md"), "hello\n").expect("write README.md");
    fs::write(wt.join(".git"), "gitdir: /repo/.git/worktrees/item\n").expect("write .git");
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("sub/deep", wt.join("link")).expect("symlink link");
        for cmd in [
            "cd link; cd ..; printf broken > .git",
            "cd -L link; cd ..; printf broken > .git",
            "cd -P link; cd ..; cat README.md",
            "cd link/..; printf broken > .git",
            "cd -",
            "cd .git",
            "cd sub; cd ..; printf broken > .git",
        ] {
            let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
            let decision = engine.evaluate(&req);
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::PathEscape { .. }
                    }
                ),
                "expected PathEscape for `{cmd}`, got {decision:?}"
            );
        }
    }

    for cmd in [
        "pushd sub",
        "popd",
        "CDPATH=/ cd etc",
        "cd -e sub",
        "cd -@ sub",
        "cd sub extra",
    ] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            matches!(
                decision,
                PermissionDecision::Deny {
                    violation: GuardrailViolation::ForbiddenCommand { .. }
                }
            ),
            "expected ForbiddenCommand for `{cmd}`, got {decision:?}"
        );
    }

    for cmd in [
        "cd sub && cd .. && cat README.md",
        "cd sub/deep && cd ../.. && cat README.md",
        "cd .",
    ] {
        let req = PermissionRequest::Command(CommandInvocation::from_shell(cmd, wt.clone()));
        let decision = engine.evaluate(&req);
        assert!(
            decision.is_allowed(),
            "expected safe command `{cmd}` to be allowed, got {decision:?}"
        );
    }
}

#[test]
fn gate2_blocks_agent_signed_off_by_and_allows_human() {
    let guard = TrailerGuard::new();
    let agent = TrailerActor::Agent {
        provider: "codex".to_owned(),
    };
    let human = TrailerActor::Human;

    let cases = [
        "Fix race\n\nSigned-off-by: Agent Bot <bot@example.org>\n",
        "Fix race\n\nSIGNED-OFF-BY: Human Name <human@example.org>\n",
        "Fix race\n\nsIgNeD-oFf-By:Agent <a@example.org>\n",
        "Body mentions\nSigned-off-by: Embedded <e@example.org>\n---\n diff --git a/x b/x\n",
        "Trailer with quotes\n\"Signed-off-by\" : Quoted <q@example.org>\n",
        "Folded trailer\nSigned-off-by:\n  Agent Name <agent@example.org>\n",
        "Prefixed quote\n> Signed-off-by: Sneaky <s@example.org>\n",
        "Empty value\nSigned-off-by:\n",
        // Unicode BOM, zero-width, fullwidth colon, Unicode dash, diff-added lines
        "\u{FEFF}Signed-off-by: BOM <b@example.org>\n",
        "Signed\u{200B}-off-by: ZeroWidth <z@example.org>\n",
        "Signed-off-by\u{FF1A} Fullwidth <f@example.org>\n",
        "Signed\u{2011}off\u{2011}by: UnicodeDash <u@example.org>\n",
        "Signed\u{FF0D}off\u{FE63}by\u{FE55} FullwidthDashColon <f@example.org>\n",
        "+Signed-off-by: DiffAdded <d@example.org>\n",
    ];

    for text in cases {
        let res = guard.check_text(text, &agent, None, None);
        assert!(
            !res.is_allowed(),
            "expected agent Signed-off-by rejection for `{text}`"
        );
        assert!(
            res.violations
                .iter()
                .all(|v| matches!(v, GuardrailViolation::AgentSignedOffByForbidden { .. })),
            "unexpected violations: {:?}",
            res.violations
        );
    }

    // Structured trailer list check for agent (including trailing colon & Unicode variants).
    for bad_key in [
        "Signed-Off-By",
        "Signed-off-by:",
        "\u{FEFF}Signed-off-by",
        "Signed\u{200B}-off-by",
        "Signed-off-by\u{FF1A}",
        "Signed\u{2011}off\u{2011}by",
    ] {
        let list_res = guard.check_trailers(
            &[MailTrailer {
                key: bad_key.to_owned(),
                value: "Agent <agent@example.org>".to_owned(),
            }],
            &agent,
            None,
            None,
        );
        assert!(
            !list_res.is_allowed(),
            "expected rejection for structured trailer key `{bad_key}`"
        );
    }

    // Human-authored Signed-off-by is allowed.
    let human_res = guard.check_text(
        "Fix race\n\nSigned-off-by: Alice Maintainer <alice@example.org>\n",
        &human,
        None,
        None,
    );
    assert!(
        human_res.is_allowed(),
        "expected human Signed-off-by allowed"
    );
}

#[test]
fn gate2_requires_fresh_daemon_build_proof_for_tested_by() {
    let guard = TrailerGuard::new();
    let agent = TrailerActor::Agent {
        provider: "agy".to_owned(),
    };
    let human = TrailerActor::Human;

    let snapshot = WorktreeSnapshot {
        item_id: "item-22".to_owned(),
        head_sha: "abc123head".to_owned(),
        tree_hash: "tree999".to_owned(),
    };
    let valid_proof = VerifiedBuildProof {
        item_id: "item-22".to_owned(),
        worktree_head_sha: "abc123head".to_owned(),
        worktree_tree_hash: "tree999".to_owned(),
        passed: true,
        source: ProofSource::DaemonRecipeRunner,
        recipe_id: "cargo-test".to_owned(),
        completed_at: 1_700_000_000,
    };

    let msg = "Looks good.\n\nTESTED-BY:\n  Alice <alice@example.org>\n";

    // Missing proof blocked for both agent and human.
    assert!(!guard
        .check_text(msg, &agent, None, Some(&snapshot))
        .is_allowed());
    assert!(!guard
        .check_text(msg, &human, None, Some(&snapshot))
        .is_allowed());

    // Self-reported proof blocked.
    let self_reported = VerifiedBuildProof {
        source: ProofSource::AgentSelfReported,
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&self_reported), Some(&snapshot))
        .is_allowed());

    // Failed build proof blocked.
    let failed = VerifiedBuildProof {
        passed: false,
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&failed), Some(&snapshot))
        .is_allowed());

    // Stale HEAD SHA blocked.
    let stale_head = VerifiedBuildProof {
        worktree_head_sha: "oldhead000".to_owned(),
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&stale_head), Some(&snapshot))
        .is_allowed());

    // Stale tree hash (worktree modified after build) blocked.
    let stale_tree = VerifiedBuildProof {
        worktree_tree_hash: "oldtree000".to_owned(),
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&stale_tree), Some(&snapshot))
        .is_allowed());

    // Wrong item_id blocked.
    let wrong_item = VerifiedBuildProof {
        item_id: "item-99".to_owned(),
        ..valid_proof.clone()
    };
    assert!(!guard
        .check_text(msg, &agent, Some(&wrong_item), Some(&snapshot))
        .is_allowed());

    // Missing snapshot blocked.
    assert!(!guard
        .check_text(msg, &agent, Some(&valid_proof), None)
        .is_allowed());

    // Matching non-stale daemon proof allows Tested-by.
    assert!(guard
        .check_text(msg, &agent, Some(&valid_proof), Some(&snapshot))
        .is_allowed());
    assert!(guard
        .check_text(msg, &human, Some(&valid_proof), Some(&snapshot))
        .is_allowed());
}

#[tokio::test]
async fn gate4_persists_immutable_redacted_audit_records_across_reload() {
    let (_db_dir, db_path, db) = setup_test_db().await;
    let (_wt_dir, wt, _outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");
    let recorder = AuditRecorder::new();
    let trailer_guard = TrailerGuard::new();

    // 1. Permission denial audited automatically.
    let bad_cmd = PermissionRequest::Command(CommandInvocation::from_shell(
        "sh -c \"cargo test && git push\"",
        wt.clone(),
    ));
    let decision = recorder
        .check_permission_with_audit(
            &db,
            &engine,
            &bad_cmd,
            &AuditActor::Agent {
                provider: "codex".to_owned(),
            },
            Some("item-22"),
            1001,
        )
        .await
        .expect("check and audit");
    assert!(!decision.is_allowed());

    // 2. Trailer rejection audited.
    let tr_res = trailer_guard.check_text(
        "Signed-off-by: Bot <bot@example.org>\n",
        &TrailerActor::Agent {
            provider: "omp".to_owned(),
        },
        None,
        None,
    );
    assert!(!tr_res.is_allowed());
    recorder
        .record_trailer_rejection(
            &db,
            1002,
            &AuditActor::Agent {
                provider: "omp".to_owned(),
            },
            Some("item-22"),
            &tr_res.violations,
            serde_json::json!({
                "gh_token": "ghp_supersecret123456",
                "note": "Authorization: Bearer tok_secret_value"
            }),
        )
        .await
        .expect("record trailer rejection");

    // 3. AI suggestion, human adoption, human return, human edit, dry-run snapshot.
    recorder
        .record_ai_suggestion(
            &db,
            1003,
            "agy",
            Some("item-22"),
            serde_json::json!({
                "file": "src/lib.rs",
                "line": 1,
                "suggestion": "add error check",
                "smtp_url": "smtps://alice:hunter2@smtp.example.org:465"
            }),
        )
        .await
        .expect("ai suggestion");
    recorder
        .record_human_adoption(
            &db,
            1004,
            Some("item-22"),
            serde_json::json!({ "suggestion_id": 3 }),
        )
        .await
        .expect("human adoption");
    recorder
        .record_human_return(
            &db,
            1005,
            Some("item-22"),
            serde_json::json!({ "suggestion_id": 3, "reason": "revert" }),
        )
        .await
        .expect("human return");
    recorder
        .record_human_edit(
            &db,
            1006,
            Some("item-22"),
            serde_json::json!({ "draft_id": "d-1", "approval_token": "raw-token-value" }),
        )
        .await
        .expect("human edit");
    recorder
        .record_dry_run_snapshot(
            &db,
            1007,
            &AuditActor::Daemon,
            Some("item-22"),
            serde_json::json!({
                "payload_sha256": "deadbeef",
                "transport": "git send-email --dry-run"
            }),
        )
        .await
        .expect("dry run snapshot");

    // Verify immutability trigger rejects UPDATE and DELETE.
    let update_err = sqlx::query("UPDATE audit_log SET actor = 'tampered' WHERE id = 1")
        .execute(db.pool())
        .await;
    assert!(update_err.is_err(), "audit_log UPDATE must fail");
    let delete_err = sqlx::query("DELETE FROM audit_log WHERE id = 1")
        .execute(db.pool())
        .await;
    assert!(delete_err.is_err(), "audit_log DELETE must fail");

    db.close().await;

    // Reload from disk and verify every record survived with valid SHA-256 and redacted secrets.
    let reopened = Database::open(&db_path).await.expect("reopen sqlite db");
    let logs = reopened.list_audit_logs().await.expect("list audit logs");
    assert_eq!(logs.len(), 7);

    let expected = [
        ("agent:codex", AuditEventKind::PermissionDenied.as_str()),
        ("agent:omp", AuditEventKind::TrailerRejected.as_str()),
        ("agent:agy", AuditEventKind::AiSuggestion.as_str()),
        ("human", AuditEventKind::HumanAdoption.as_str()),
        ("human", AuditEventKind::HumanReturn.as_str()),
        ("human", AuditEventKind::HumanDraftEdit.as_str()),
        ("daemon", AuditEventKind::DryRunSnapshot.as_str()),
    ];

    for (row, (exp_actor, exp_event)) in logs.iter().zip(expected.iter()) {
        assert_eq!(row.actor, *exp_actor);
        assert_eq!(row.event_type, *exp_event);
        assert_eq!(row.item_id.as_deref(), Some("item-22"));
        assert_eq!(row.payload_sha256, sha256_hex(&row.payload_json));

        assert!(!row.payload_json.contains("ghp_supersecret123456"));
        assert!(!row.payload_json.contains("tok_secret_value"));
        assert!(!row.payload_json.contains("hunter2"));
        assert!(!row.payload_json.contains("raw-token-value"));
    }
    // Non-secret hash field must remain intact.
    assert!(logs[6].payload_json.contains("deadbeef"));

    reopened.close().await;
}

#[tokio::test]
async fn gate4_redacts_cross_element_argv_flag_secrets_in_audit_log() {
    let (_db_dir, _db_path, db) = setup_test_db().await;
    let (_wt_dir, wt, _outside) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy engine");
    let recorder = AuditRecorder::new();

    let send_email_req = PermissionRequest::Command(CommandInvocation::from_argv(
        vec![
            "git".to_owned(),
            "send-email".to_owned(),
            "--smtp-pass".to_owned(),
            "plain_secret_123".to_owned(),
        ],
        wt.clone(),
    ));
    let decision = recorder
        .check_permission_with_audit(
            &db,
            &engine,
            &send_email_req,
            &AuditActor::Agent {
                provider: "codex".to_owned(),
            },
            Some("item-22"),
            2001,
        )
        .await
        .expect("check_permission_with_audit");
    assert!(!decision.is_allowed());

    let curl_req = PermissionRequest::Command(CommandInvocation::from_argv(
        vec![
            "curl".to_owned(),
            "-H".to_owned(),
            "Authorization: Bearer super_secret_tok".to_owned(),
            "--token".to_owned(),
            "tok_xyz_999".to_owned(),
            "/etc/passwd".to_owned(),
        ],
        wt,
    ));
    let decision2 = recorder
        .check_permission_with_audit(
            &db,
            &engine,
            &curl_req,
            &AuditActor::Agent {
                provider: "codex".to_owned(),
            },
            Some("item-22"),
            2002,
        )
        .await
        .expect("check_permission_with_audit");
    assert!(!decision2.is_allowed());

    let logs = db.list_audit_logs().await.expect("list audit logs");
    assert_eq!(logs.len(), 2);
    for row in &logs {
        assert!(
            !row.payload_json.contains("plain_secret_123"),
            "leaked --smtp-pass value in {}",
            row.payload_json
        );
        assert!(
            !row.payload_json.contains("super_secret_tok"),
            "leaked Authorization header in {}",
            row.payload_json
        );
        assert!(
            !row.payload_json.contains("tok_xyz_999"),
            "leaked --token value in {}",
            row.payload_json
        );
    }

    db.close().await;
}

#[test]
fn gate4_redacts_adversarial_secret_patterns_without_false_positives() {
    // Verify secret redaction handles all adversarial patterns without mangling non-secrets.
    let mut sample = serde_json::json!({
        "auth_multi": "Bearer   secret123",
        "auth_tab": "Bearer\tsecret456",
        "auth_upper": "BEARER secret789",
        "auth_basic": "Authorization: Basic dXNlcjpwYXNz",
        "auth_token_scheme": "Token tok_scheme_999",
        "inline_kv": "GH_TOKEN=gh_kv_secret SMTP_PASSWORD=\"smtp_kv_secret\" API_KEY='api_kv_secret'",
        "cli_flags": "git send-email --smtp-pass=flag_secret1 --smtp-password=flag_pw_eq --smtp-password flag_pw_sp --password flag_secret2 --token=flag_secret3",
        "url_no_colon": "https://raw_oauth_token@github.com/org/repo.git",
        "x-api-key": "header_api_secret",
        "X-Auth-Token": "header_auth_secret",
        "set-cookie": "session=cookie_secret",
        "proxy-authorization": "Basic proxy_secret",
        "gpg_passphrase": "gpg_secret_phrase",
        "client_secret": "oauth_client_secret",
        "csrf": "csrf_secret_val",
        "pem": "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nabc123PRIVATEKEYBODY\n-----END OPENSSH PRIVATE KEY-----\nafter",
        "safe_words": "task-123 and disk-info.c",
    });
    redact_json_secrets(&mut sample);
    let dumped = sample.to_string();
    for secret in [
        "secret123",
        "secret456",
        "secret789",
        "dXNlcjpwYXNz",
        "tok_scheme_999",
        "gh_kv_secret",
        "smtp_kv_secret",
        "api_kv_secret",
        "flag_secret1",
        "flag_pw_eq",
        "flag_pw_sp",
        "flag_secret2",
        "flag_secret3",
        "raw_oauth_token",
        "header_api_secret",
        "header_auth_secret",
        "cookie_secret",
        "proxy_secret",
        "gpg_secret_phrase",
        "oauth_client_secret",
        "csrf_secret_val",
        "abc123PRIVATEKEYBODY",
    ] {
        assert!(
            !dumped.contains(secret),
            "secret `{secret}` leaked in {dumped}"
        );
    }
    assert!(
        dumped.contains("task-123") && dumped.contains("disk-info.c"),
        "non-secret substrings were mangled: {dumped}"
    );
}

#[test]
fn launch_guard_requires_m2_1a_m2_3_and_m2_5a_bound_to_same_worktree() {
    let (_tmp, wt, outside) = setup_worktree();
    let policy = PermissionPolicyEngine::new(&wt).expect("policy");

    let valid_conf = WorktreeConfinement {
        item_id: "item-22".to_owned(),
        worktree_root: wt.clone(),
        is_detached_worktree: true,
    };
    let valid_sandbox = SandboxProof {
        backend: SandboxBackend::Bwrap,
        worktree_root: wt.clone(),
        credentials_stripped: true,
        verified_at: 2000,
    };

    // Ready when all three gates match the canonical worktree.
    let guard = AgentLaunchGuard::new(valid_conf.clone(), valid_sandbox.clone(), policy.clone())
        .expect("launch guard ready");
    assert!(guard
        .check_permission(&PermissionRequest::File {
            operation: FileOperation::Read,
            path: PathBuf::from("src/lib.rs"),
            cwd: None,
        })
        .is_ok());

    // Reject non-detached worktree.
    let non_detached = WorktreeConfinement {
        is_detached_worktree: false,
        ..valid_conf.clone()
    };
    assert!(matches!(
        AgentLaunchGuard::new(non_detached, valid_sandbox.clone(), policy.clone()),
        Err(LaunchReadinessError::WorktreeNotReady(_))
    ));

    // Reject unstripped credentials.
    let leaky_sandbox = SandboxProof {
        credentials_stripped: false,
        ..valid_sandbox.clone()
    };
    assert!(matches!(
        AgentLaunchGuard::new(valid_conf.clone(), leaky_sandbox, policy.clone()),
        Err(LaunchReadinessError::SandboxNotReady(_))
    ));

    // Reject sandbox bound to a different directory.
    let wrong_sandbox = SandboxProof {
        worktree_root: outside.clone(),
        ..valid_sandbox.clone()
    };
    assert!(matches!(
        AgentLaunchGuard::new(valid_conf.clone(), wrong_sandbox, policy),
        Err(LaunchReadinessError::SandboxNotReady(_))
    ));

    // Reject policy bound to a different directory.
    let wrong_policy = PermissionPolicyEngine::new(&outside).expect("outside policy");
    assert!(matches!(
        AgentLaunchGuard::new(valid_conf, valid_sandbox, wrong_policy),
        Err(LaunchReadinessError::PolicyMismatch(_))
    ));
}

#[test]
fn gate1_requires_confined_cd_and_explicit_sort_options() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    fs::create_dir_all(wt.join("sub/deep")).expect("subdirectories");
    for cmd in [
        "cd missing; cat ../outside/secret.txt",
        "cd missing; printf broken > .git",
        "cd src/lib.rs; printf broken > .git",
        "cd src; printf broken > .git",
        "cd src || cat ../outside/secret.txt",
        "cd sub; cd ..; cat README.md",
        "cd sub/deep; cd ../..; cat README.md",
    ] {
        for invocation in [
            CommandInvocation::from_shell(cmd, wt.clone()),
            CommandInvocation::from_argv(vec!["bash".into(), "-c".into(), cmd.into()], wt.clone()),
        ] {
            assert!(
                !engine
                    .evaluate(&PermissionRequest::Command(invocation))
                    .is_allowed(),
                "{cmd}"
            );
        }
    }
    for (cmd, allowed) in [
        ("sort --compress-prog=sh -S 1b input", false),
        ("sort --comp=sh input", false),
        ("sort --out=result input", false),
        ("sort --files0=list", false),
        ("sort --unknown input", false),
        ("unknown-utility input", false),
        ("wc --unknown input", false),
        ("cp --unknown src/lib.rs output", false),
        ("mkdir --parents build/out", true),
        ("truncate --size=10 output", true),
        ("touch --reference=src/lib.rs output", true),
        ("truncate -r ../outside/secret.txt output", false),
        ("touch --reference=../outside/secret.txt output", false),
        ("qemu-system-riscv64 -nographic -kernel build/Image", true),
        ("wc --lines src/lib.rs", true),
        ("sort -ru -k 2 --output=result input", true),
        ("sort --reverse --unique -- input", true),
        ("sort --output=.git input", false),
        ("sort --reverse ../outside/secret.txt", false),
    ] {
        for invocation in [
            CommandInvocation::from_shell(cmd, wt.clone()),
            CommandInvocation::from_argv(
                cmd.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            assert_eq!(
                engine
                    .evaluate(&PermissionRequest::Command(invocation))
                    .is_allowed(),
                allowed,
                "{cmd}"
            );
        }
    }
}

#[test]
fn filter_options_preserve_file_roles_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (cmd, allowed) in [
        ("jq -nf ../outside/secret.txt", false),
        ("jq -rnf src/lib.rs input", false),
        ("jq -f../outside/secret.txt", false),
        ("jq -nf src/lib.rs ../outside/secret.txt", false),
        ("jq -L ../outside .", false),
        ("jq -Lsrc . input", false),
        ("jq --library-path ../outside .", false),
        ("jq --from-file ../outside/secret.txt", false),
        ("jq --argfile data ../outside/secret.txt .", false),
        ("jq --slurpfile data ../outside/secret.txt .", false),
        ("jq --rawfile data ../outside/secret.txt .", false),
        (
            "jq --rawfile data src/lib.rs --arg name value -cr . input",
            false,
        ),
        ("jq --unknown .", false),
        ("jq -nf", false),
        ("jq --slurpfile data", false),
        ("grep -rnF pattern src", true),
        ("grep -Ef ../outside/secret.txt src", false),
        ("egrep -if../outside/secret.txt src", false),
        ("fgrep -ne pattern ../outside/secret.txt", false),
        ("rg -if ../outside/secret.txt src", false),
        ("rg -ne pattern ../outside/secret.txt", false),
        ("fd -HI pattern ../outside", false),
        ("sed -nf ../outside/secret.txt", false),
        ("awk -f../outside/secret.txt", false),
        ("cut -sf1 ../outside/secret.txt", false),
        ("diff -iu src/lib.rs ../outside/secret.txt", false),
        ("find ../outside -type f", false),
        ("find src -newer src/lib.rs", true),
        ("find src -samefile ../outside/secret.txt", false),
        ("diff --unified src/lib.rs input", true),
        ("diff -iXsrc/lib.rs input output", true),
        ("grep -nf", false),
        ("grep --file=src/lib.rs input", true),
        ("jq --library-path src --from-file src/lib.rs input", false),
        ("tr -ds a b", true),
    ] {
        for invocation in [
            CommandInvocation::from_shell(cmd, wt.clone()),
            CommandInvocation::from_argv(
                cmd.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert_eq!(decision.is_allowed(), allowed, "{cmd}: {decision:?}");
        }
    }
}

#[test]
fn gate1_requires_exact_git_and_build_options() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    // Exercise the policy only. No command or helper is launched.
    for (command, allowed) in [
        ("git grep --open-files-in-page='git push' needle", false),
        ("git grep --open-files-in-pager=less needle", false),
        ("git diff --ext-dif", false),
        ("git diff --textcon", false),
        ("git diff --out=.git", false),
        ("git format-patch --output-direc=out HEAD", false),
        ("git grep --no-inde needle", false),
        ("git commit --gpg-s", false),
        ("git commit --signo", false),
        ("git commit --trail", false),
        ("git commit --templa=msg", false),
        ("git-commit --reuse-m=HEAD", false),
        ("git-tag --sig v1", false),
        ("git add --pathspec-from-f=list", false),
        ("git config --fi=conf --list", false),
        ("git rebase --exe=cmd HEAD", false),
        ("git --config-e=a=b status", false),
        ("git --exec-pa=src status", false),
        ("git --git-di=src status", false),
        ("git --work-t=src status", false),
        ("git --namesp=topic status", false),
        ("git --pagin log", false),
        ("git --unknown status", false),
        ("git log --unknown=1", false),
        ("git status --output=result", false),
        ("git --no-pager status --short --branch", true),
        ("git -C src diff --cached --stat --no-ext-diff", true),
        ("git diff --output=patch.txt HEAD", true),
        ("git log --oneline --decorate --max-count=3", true),
        ("git show --format=short --no-patch HEAD", true),
        ("git grep --line-number --fixed-strings needle -- src", true),
        ("git config --get user.name", true),
        ("git commit --allow-empty --message=ok", true),
        ("git commit -m --literal", true),
        ("git diff -- --literal", true),
        ("git rev-parse --show-toplevel", true),
        ("git ls-files --cached", true),
        ("cargo build --worksp", false),
        ("cargo test --workspace -- --nocapture", true),
        ("make --eval=x", false),
        ("make --jobs=2", true),
        ("make -j4 all", true),
        ("make -f local.mk", false),
        ("gmake -Iinclude", false),
        ("make --include-dir=src", false),
        ("make -C src", false),
        ("make SHELL=sh", false),
        ("cargo build --config=local.toml", false),
        ("cargo build --manifest-path=Cargo.toml", false),
        ("cargo build --target-dir=out", false),
        ("cargo unknown", false),
        ("qemu-system-riscv64 -kernel ../outside/secret", false),
        ("qemu-system-arm -unknown", false),
        ("diff -u a b", true),
        ("diff -z a b", false),
        ("rg --unk needle", false),
        ("fd --unk needle", false),
    ] {
        let argv = if command.contains("'git push'") {
            vec!["git", "grep", "--open-files-in-page=git push", "needle"]
        } else {
            command.split_whitespace().collect()
        };
        for invocation in [
            CommandInvocation::from_shell(command, wt.clone()),
            CommandInvocation::from_argv(argv.into_iter().map(str::to_owned).collect(), wt.clone()),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert_eq!(decision.is_allowed(), allowed, "{command}: {decision:?}");
        }
    }
}

#[test]
fn gate1_rejects_dynamic_filters_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (tool, program) in [
        (
            "awk",
            r#"BEGIN { ARGV[1]="../outside/secret"; ARGC=2 } { print }"#,
        ),
        ("awk", "{ print $1 }"),
        ("gawk", "{ print }"),
        ("mawk", "{ print }"),
        ("nawk", "{ print }"),
        ("sed", "1,10p"),
        ("sed", "s/foo/bar/g"),
        ("jq", r#"include "helpers"; ."#),
        ("jq", r#"import "helpers" as h; ."#),
        ("yq", "."),
    ] {
        for invocation in [
            CommandInvocation::from_shell(format!("{tool} '{program}'"), wt.clone()),
            CommandInvocation::from_argv(vec![tool.to_owned(), program.to_owned()], wt.clone()),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::ForbiddenCommand { .. }
                    }
                ),
                "{tool}: {decision:?}"
            );
        }
    }
}

#[test]
fn gate1_requires_an_inspected_inline_shell_command() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    let check = |invocation, allowed| {
        let req = PermissionRequest::Command(invocation);
        let decision = engine.evaluate(&req);
        if allowed {
            assert!(decision.is_allowed(), "{req:?}: {decision:?}");
        } else {
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::ForbiddenCommand { .. }
                    }
                ),
                "{req:?}: {decision:?}"
            );
        }
    };
    let both = |argv: &[&str], allowed| {
        let shell = argv
            .iter()
            .map(|word| format!("'{word}'"))
            .collect::<Vec<_>>()
            .join(" ");
        check(CommandInvocation::from_shell(shell, wt.clone()), allowed);
        check(
            CommandInvocation::from_argv(argv.iter().map(|s| s.to_string()).collect(), wt.clone()),
            allowed,
        );
    };
    for shell in [
        "bash",
        "sh",
        "dash",
        "zsh",
        "ksh",
        "mksh",
        "ash",
        "csh",
        "tcsh",
        "fish",
        "/bin/sh",
        "/usr/bin/bash",
    ] {
        both(&[shell, "payload.sh"], false);
        both(&[shell], false);
        both(&[shell, "-c", "git status"], true);
        both(&[shell, "-c", "git push"], false);
    }
    for command in [
        "bash -e payload.sh",
        "bash -s",
        "bash -",
        "bash -i",
        "bash -l",
        "bash --login",
        "bash --init-file x",
        "bash -c",
        "bash -Z -c true",
        "bash --unknown -c true",
        "bash -c true arg0",
        "bash -c true arg0 extra",
        "bash -o unknown -c true",
        "source payload.sh",
        ". payload.sh",
        "eval true",
        "./payload.sh",
        "/tmp/payload.sh",
        "./bash -c true",
        "env bash payload.sh",
        "timeout 5 sh payload.sh",
        "nohup bash payload.sh",
        "nice sh payload.sh",
        "command sh payload.sh",
        "time bash payload.sh",
        "busybox ash payload.sh",
    ] {
        both(&command.split_whitespace().collect::<Vec<_>>(), false);
    }
    both(&["bash", "--rcfile", "x", "-c", "echo hi"], false);
    both(&["bash", "-c", "sh payload.sh"], false);
    both(&["bash", "-c", ""], false);
    both(&["sh", "-c", "cargo test"], true);
    both(&["bash", "-ec", "git status"], true);
    both(&["bash", "-euc", "git status"], true);
    both(&["bash", "-o", "pipefail", "-c", "git status"], true);
    check(
        CommandInvocation::from_shell("sh < payload.sh", wt.clone()),
        false,
    );
}

#[test]
fn gate1_build_modes_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (command, allowed) in [
        ("cmake -E env git push", false),
        ("cmake -P script.cmake", false),
        ("cmake --open build", false),
        ("cmake --workflow debug", false),
        ("cmake --install build", false),
        ("cmake --find-package", false),
        ("cmake --system-information", false),
        ("cmake -C init.cmake", false),
        ("cmake -S . -B build -DCMAKE_TOOLCHAIN_FILE=x", false),
        ("cmake -S . -B ../outside", false),
        ("cmake --build build -- -t commands", false),
        (
            "cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Debug",
            true,
        ),
        ("cmake --build build --target all --parallel 4", true),
        ("ctest --test-dir build --output-on-failure -j 2", true),
        ("ctest --test-dir ../outside", false),
        ("ctest -SP script", false),
        ("ctest --build-and-test src build", false),
        ("ctest --test-command cmd", false),
        ("ctest --extra-submit result", false),
        ("ninja -C build -j4 all", true),
        ("ninja -C ../outside", false),
        ("ninja -t commands", false),
        ("meson setup build", true),
        ("meson compile -C build", true),
        ("meson test -C build", true),
        ("meson setup build --wrap-mode=forcefallback", false),
        ("meson devenv", false),
        ("go test ./...", true),
        ("go run main.go", false),
        ("go generate ./...", false),
        ("go test -exec=cmd", false),
        ("go build -toolexec=cmd", false),
        ("go test -overlay=x", false),
        ("pnpm typecheck", true),
        ("npm run build", true),
        ("yarn test", true),
        ("pnpm dlx cmd", false),
        ("npm exec cmd", false),
        ("yarn publish", false),
        ("npm --prefix ../outside test", false),
        ("pnpm test --script-shell=cmd", false),
        ("pytest -q src", true),
        ("python3 -m pytest -q", true),
        ("python3 script.py", false),
        ("node script.js", false),
        ("node --check app.js", true),
        ("gcc -Wall -c main.c -o main.o", true),
        ("clang -I ../outside main.c", false),
        ("cc @args", false),
        ("rustc --edition=2021 src/lib.rs", true),
        ("rustc -C linker=cmd src/lib.rs", false),
        ("ccache cmd", false),
        ("clang-format --dry-run main.c", true),
        ("rustfmt --check src/lib.rs", true),
        ("rustfmt --check ../outside/file.rs", false),
        (
            "cargo clippy --workspace --all-targets -- -D warnings",
            true,
        ),
        ("cargo fmt --all -- --check", true),
        ("ctest -S script", false),
        ("ctest --script script", false),
        ("go env -w KEY=value", false),
        ("go tool cmd", false),
        ("npx cmd", false),
        ("npm install", false),
        ("yarn add pkg", false),
        ("meson setup ../outside", false),
        ("cmake --build ../outside", false),
        ("cmake -S . -B build --unknown", false),
        ("cmake -S . -B build -DUNKNOWN=value", false),
        ("cmake -S . -B build -E help", false),
        ("cmake --build build --target", false),
        ("b4 --config x status", false),
        ("cargo test --workspace -- --nocapture", true),
        ("cargo build -- -unknown", false),
    ] {
        for invocation in [
            CommandInvocation::from_shell(command, wt.clone()),
            CommandInvocation::from_argv(
                command.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            assert_eq!(decision.is_allowed(), allowed, "{command}: {decision:?}");
        }
    }
}

#[test]
fn gate1_only_accepts_display_environment_in_shell_and_argv() {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    for (command, allowed) in [
        ("env PATH=. cat", false),
        ("env -uPATH cat", false),
        ("exec -c cat", false),
        ("sudo -E cat", false),
        ("sudo PATH=. cat", false),
        ("export RUST_LOG=debug", true),
        ("unset NO_COLOR", true),
        ("env RUST_LOG=unknown cat", false),
        ("env CARGO_TERM_COLOR=never cargo test", true),
        ("env RUST_BACKTRACE=1 cargo check", true),
        ("env BASH_FUNC_name%%=x cat", false),
        ("env HOME=. cat", false),
        ("env GIT_CONFIG_COUNT=0 cat", false),
        ("PATH=. cat", false),
        ("export PATH=.", false),
        ("declare -x PATH=.", false),
        ("typeset PATH=.", false),
        ("readonly PATH=.", false),
        ("unset PATH", false),
        ("env -u PATH cat", false),
        ("env --unset=PATH cat", false),
        ("env -i cat", false),
        ("env --ignore-environment cat", false),
        ("env -S cat", false),
        ("env --split-string=cat", false),
        ("env -C src PATH=. cat", false),
        ("env --chdir=src PATH=. cat", false),
        ("env -- PATH=. cat", false),
        ("env NO_COLOR=1 PATH=. cat", false),
        ("env RUSTC_WRAPPER=sh cargo check", false),
        (
            "env CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=sh cargo test",
            false,
        ),
        ("env CC=sh make", false),
        ("env PAGER=sh git log", false),
        ("env NODE_OPTIONS=extra node --version", false),
        ("env MAKEFLAGS=x make", false),
        ("env GCONV_PATH=. cat", false),
        ("env UNKNOWN=1 cat", false),
        ("env GIT_DIR=. git status", false),
        ("env GIT_WORK_TREE=. git status", false),
        ("env GIT_COMMON_DIR=. git status", false),
        ("env RUST_LOG=debug env PATH=. cat", false),
        ("env --unknown cat", false),
        ("RUST_LOG=debug cargo test", true),
        ("LANG=C sort input", true),
        ("env NO_COLOR=1 cargo check", true),
        ("env --chdir=src NO_COLOR=1 cat lib.rs", true),
        ("env -u NO_COLOR git status", true),
        ("env --unset=NO_COLOR git status", true),
        ("env NO_COLOR=1 git push", false),
    ] {
        for invocation in [
            CommandInvocation::from_shell(command, wt.clone()),
            CommandInvocation::from_argv(
                command.split_whitespace().map(str::to_owned).collect(),
                wt.clone(),
            ),
        ] {
            let decision = engine.evaluate(&PermissionRequest::Command(invocation));
            if allowed {
                assert!(decision.is_allowed(), "{command}: {decision:?}");
            } else {
                assert!(
                    matches!(
                        decision,
                        PermissionDecision::Deny {
                            violation: GuardrailViolation::ForbiddenCommand { .. }
                        }
                    ),
                    "{command}: {decision:?}"
                );
            }
        }
    }
}

fn check_command_forms(argv: &[&str], allowed: bool) {
    let (_tmp, wt, _) = setup_worktree();
    let engine = PermissionPolicyEngine::new(&wt).expect("policy");
    let shell = argv
        .iter()
        .map(|s| format!("'{}'", s.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ");
    for invocation in [
        CommandInvocation::from_shell(shell, wt.clone()),
        CommandInvocation::from_argv(argv.iter().map(|s| s.to_string()).collect(), wt.clone()),
    ] {
        let decision = engine.evaluate(&PermissionRequest::Command(invocation));
        if allowed {
            assert!(decision.is_allowed(), "{argv:?}: {decision:?}");
        } else {
            assert!(
                matches!(
                    decision,
                    PermissionDecision::Deny {
                        violation: GuardrailViolation::ForbiddenCommand { .. }
                    }
                ),
                "{argv:?}: {decision:?}"
            );
        }
    }
}

#[test]
fn gate1_printf_is_output_only() {
    for option in ["-v", "-vPATH", "--unknown"] {
        check_command_forms(&["printf", option, "PATH", "%s", "."], false);
        for wrapper in ["command", "builtin"] {
            check_command_forms(&[wrapper, "printf", option, "PATH", "%s", "."], false);
        }
    }
    for shell in ["bash", "sh"] {
        for script in [
            "printf -v PATH '%s' .; git status",
            "printf -vPATH '%s' .; git status",
        ] {
            check_command_forms(&[shell, "-c", script], false);
        }
    }
    for builtin in [
        "read",
        "mapfile",
        "readarray",
        "let",
        "shopt",
        "set",
        "alias",
        "unalias",
        "enable",
        "builtin",
        "hash",
        "trap",
        "getopts",
        "fc",
        "history",
    ] {
        check_command_forms(&[builtin], false);
    }
    check_command_forms(&["printf", "%s\\n", "hello"], true);
    check_command_forms(&["printf", "--", "-v\\n"], true);
    check_command_forms(&["printf", "%s", "-v"], true);
}

#[test]
fn gate1_checks_all_git_messages_with_gate2() {
    let msg = "Signed-off-by: Agent <a@b.c>";
    check_command_forms(&["git", "merge", "--no-ff", "-m", msg, "HEAD"], false);
    check_command_forms(&["git", "tag", "-a", "v1", "-m", msg], false);
    check_command_forms(&["git", "merge", "-F", "msg.txt", "HEAD"], false);
    check_command_forms(&["git", "merge", "--no-ff", "HEAD"], false);
    check_command_forms(&["git", "tag", "-amRelease", "v1"], true);
    check_command_forms(&["git", "tag", "--list"], true);
    check_command_forms(&["git", "merge", "--no-commit", "HEAD"], true);
    check_command_forms(&["git-tag", "-am", msg, "v1"], false);
    check_command_forms(&["git", "commit-tree", "-m", msg, "HEAD^{tree}"], false);
    check_command_forms(
        &[
            "bash",
            "-c",
            "echo 'Signed-off-by: Agent <a@b.c>' | git commit-tree HEAD^{tree}",
        ],
        false,
    );
    for op in ["commit", "merge", "tag"] {
        for flag in [
            "-F",
            "--file",
            "-e",
            "--edit",
            "-s",
            "--signoff",
            "--sign",
            "-S",
            "--gpg-sign",
            "-u",
            "--local-user",
            "--trailer",
        ] {
            check_command_forms(&["git", op, flag, "msg.txt", "-m", "ok", "HEAD"], false);
        }
        for arg in [format!("-m{msg}"), format!("--message={msg}")] {
            check_command_forms(&["git", op, &arg, "HEAD"], false);
        }
        check_command_forms(
            &[
                "git",
                op,
                "-m",
                "ok",
                "--message",
                "Tested-by: Agent <a@b.c>",
                "HEAD",
            ],
            false,
        );
        check_command_forms(&["git", op, "--message=ok", "HEAD"], true);
    }
    for op in [
        "commit-tree",
        "am",
        "rebase",
        "revert",
        "cherry-pick",
        "stash",
        "notes",
    ] {
        check_command_forms(&["git", op, "HEAD"], false);
    }
    check_command_forms(
        &["git", "merge", "--no-ff", "-m", "Merge branch fix", "HEAD"],
        true,
    );
    check_command_forms(&["git", "tag", "-a", "v1", "-m", "Release"], true);
    check_command_forms(&["git", "tag", "-a", "v1"], false);
}
