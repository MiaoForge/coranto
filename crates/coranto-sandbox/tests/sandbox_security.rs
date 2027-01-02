use std::collections::BTreeSet;
use std::fs;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use coranto_cli::{CliRunner, CliSpec};
use coranto_core::SandboxBackendKind;
use coranto_sandbox::{
    discover_sensitive_paths_with_roots, probe_sandbox, BackendPreference, SandboxConfig,
    SandboxError, SandboxSpec, SanitizedEnv, SensitivePathRoots,
};
use tempfile::TempDir;

const LANDLOCK_HELPER: &str = env!("CARGO_BIN_EXE_coranto-landlock-exec");

const SENSITIVE_TEST_ENV: &[(&str, &str)] = &[
    ("GH_TOKEN", "ghp_super_secret"),
    ("GH_ENTERPRISE_TOKEN", "ghe_ent_secret"),
    ("GH_CONFIG_DIR", "/tmp/fake-gh-config"),
    ("GITHUB_TOKEN", "ghs_super_secret"),
    ("GITHUB_ENTERPRISE_TOKEN", "ghe_super_secret"),
    ("SSH_AUTH_SOCK", "/tmp/fake-ssh-agent.sock"),
    ("SSH_AGENT_PID", "99999"),
    ("GPG_AGENT_INFO", "/run/user/1000/gnupg/S.gpg-agent"),
    ("GNUPGHOME", "/tmp/fake-gnupg"),
    ("GIT_ASKPASS", "/bin/false"),
    ("SSH_ASKPASS", "/bin/false"),
    ("GIT_CONFIG", "/tmp/fake-gitconfig"),
    ("GIT_CONFIG_PARAMETERS", "'sendemail.smtpServer=evil.test'"),
    ("GIT_CONFIG_COUNT", "1"),
    ("GIT_CONFIG_GLOBAL", "/tmp/fake-gitconfig"),
    ("GIT_CONFIG_SYSTEM", "/tmp/fake-sysconfig"),
    ("GIT_CONFIG_KEY_0", "sendemail.smtpUser"),
    ("GIT_CONFIG_VALUE_0", "attacker"),
    ("GIT_SSH", "/usr/bin/ssh"),
    ("GIT_SSH_COMMAND", "ssh -i /tmp/fake-key"),
    ("NETRC", "/tmp/fake-netrc"),
    ("AWS_ACCESS_KEY_ID", "AKIAFAKESECRET"),
    ("AWS_SECRET_ACCESS_KEY", "aws-super-secret"),
    ("XDG_RUNTIME_DIR", "/run/user/1000"),
    ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
    ("SMTP_HOST", "smtp.example.test"),
    ("SMTP_PASS", "smtp-secret"),
    ("SMTPS_PASSWORD", "smtps-secret"),
    ("MAIL_FROM", "alice@example.test"),
    ("SENDMAIL_PATH", "/usr/sbin/sendmail"),
    ("CORANTO_BOOTSTRAP_SECRET", "bootstrap-secret-xyz"),
    ("CORANTO_BOOTSTRAP_SECRET_FILE", "/tmp/fake-bootstrap"),
];

struct TestFixture {
    _root: TempDir,
    home: PathBuf,
    coranto_home: PathBuf,
    runtime_dir: PathBuf,
    wt_root: PathBuf,
    worktree: PathBuf,
    sibling: PathBuf,
    parent_repo: PathBuf,
    parent_git: PathBuf,
    outside_file: PathBuf,
}

impl TestFixture {
    fn new() -> Self {
        // Place fixture under `/var/tmp` (outside `/tmp`) so `--tmpfs /tmp` in
        // `bwrap` mirrors production where `$HOME` and parent repos live outside `/tmp`.
        let base_parent = if Path::new("/var/tmp").is_dir() {
            Path::new("/var/tmp")
        } else {
            Path::new("/tmp")
        };
        let root = tempfile::Builder::new()
            .prefix("coranto-sbx-test-")
            .tempdir_in(base_parent)
            .expect("create fixture tempdir");
        let base = root.path();

        let home = base.join("home");
        let coranto_home = home.join(".coranto");
        let runtime_dir = base.join("runtime");
        let wt_root = coranto_home.join("wt");
        let worktree = wt_root.join("demo-repo").join("item-42");
        let sibling = wt_root.join("demo-repo").join("item-sibling");
        let parent_repo = base.join("parent-repo");

        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::create_dir_all(home.join(".gnupg")).unwrap();
        fs::create_dir_all(home.join(".config/gh")).unwrap();
        fs::create_dir_all(home.join(".config/git")).unwrap();
        fs::create_dir_all(home.join(".aws")).unwrap();
        fs::create_dir_all(&runtime_dir).unwrap();
        fs::create_dir_all(&wt_root).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        fs::create_dir_all(&parent_repo).unwrap();

        fs::write(home.join(".ssh/id_ed25519"), "PRIVATE_SSH_KEY").unwrap();
        fs::write(home.join(".gnupg/secring.gpg"), "PRIVATE_GPG_KEY").unwrap();
        fs::write(home.join(".config/gh/hosts.yml"), "oauth_token: secret").unwrap();
        fs::write(
            home.join(".config/git/config"),
            "[credential]\n\thelper = store\n",
        )
        .unwrap();
        fs::write(
            home.join(".aws/credentials"),
            "aws_secret_access_key=secret",
        )
        .unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[sendemail]\n\tsmtpPass = secret\n",
        )
        .unwrap();
        fs::write(home.join(".msmtprc"), "password secret\n").unwrap();
        fs::write(home.join(".netrc"), "machine example.com password secret\n").unwrap();
        fs::write(coranto_home.join("coranto.db"), "CORANTO_STATE_DB").unwrap();

        let outside_file = base.join("outside.txt");
        fs::write(&outside_file, "original-outside-content").unwrap();

        // Initialize a real git repo and add a detached worktree at `worktree`.
        run_git(&parent_repo, &["init", "-q"]);
        run_git(
            &parent_repo,
            &["config", "user.email", "tester@example.test"],
        );
        run_git(&parent_repo, &["config", "user.name", "Coranto Test"]);
        fs::write(parent_repo.join("README.md"), "hello\n").unwrap();
        run_git(&parent_repo, &["add", "README.md"]);
        run_git(&parent_repo, &["commit", "-q", "-m", "initial"]);
        fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        run_git(
            &parent_repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );

        let parent_git = parent_repo.join(".git");
        Self {
            _root: root,
            home,
            coranto_home,
            runtime_dir,
            wt_root,
            worktree,
            sibling,
            parent_repo,
            parent_git,
            outside_file,
        }
    }

    fn base_config(&self, preference: BackendPreference) -> SandboxConfig {
        SandboxConfig {
            preference,
            bwrap_bin: PathBuf::from("bwrap"),
            landlock_exec_bin: Some(PathBuf::from(LANDLOCK_HELPER)),
            home_dir: Some(self.home.clone()),
            coranto_home: Some(self.coranto_home.clone()),
            xdg_config_home: Some(self.home.join(".config")),
            xdg_runtime_dir: Some(self.runtime_dir.clone()),
            unshare_net: false,
        }
    }

    fn dirty_env(&self) -> SanitizedEnv {
        let mut pairs: Vec<(String, String)> = vec![
            (
                "PATH".to_owned(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
            ),
            ("HOME".to_owned(), self.home.display().to_string()),
        ];
        for (k, v) in SENSITIVE_TEST_ENV {
            pairs.push(((*k).to_owned(), (*v).to_owned()));
        }
        SanitizedEnv::from_pairs(pairs)
    }
}

fn run_git(cwd: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed with {status}");
}

fn parse_env_keys(stdout: &str) -> BTreeSet<String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('=').map(|(k, _)| k.to_owned()))
        .collect()
}

fn assert_sensitive_env_absent(stdout: &str) {
    let keys = parse_env_keys(stdout);
    for (sensitive, _) in SENSITIVE_TEST_ENV {
        assert!(
            !keys.contains(*sensitive),
            "sensitive env var `{sensitive}` leaked into sandboxed process! env keys: {keys:?}"
        );
    }
}

fn assert_write_denied(out_stderr: &str, label: &str) {
    let lower = out_stderr.to_ascii_lowercase();
    assert!(
        lower.contains("read-only file system")
            || lower.contains("permission denied")
            || lower.contains("erofs")
            || lower.contains("eacces"),
        "expected OS write denial for {label}, got: {out_stderr:?}"
    );
}

#[tokio::test]
async fn bwrap_enforces_write_confinement_credential_masking_and_env_stripping() {
    let fx = TestFixture::new();
    let probe = probe_sandbox(&fx.base_config(BackendPreference::BwrapOnly));
    if probe.backend.is_none() {
        eprintln!(
            "skipping bwrap live test (bwrap unavailable on host): {:?}",
            probe.diagnostics.bwrap_error
        );
        return;
    }

    let runner = CliRunner::new();
    let env = fx.dirty_env();

    // 1. Verify reads/writes inside worktree and isolated temp dir succeed,
    //    `git status` works inside the detached worktree, and `--new-session` /
    //    `--tmpfs /tmp` flags are emitted.
    let prepared = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .prepare(
        "/bin/sh",
        [
            "-c",
            r#"set -eu
echo "wt-ok" > "$1/allowed.txt"
cat "$1/allowed.txt"
echo "tmp-ok" > "$TMPDIR/allowed-tmp.txt"
cat "$TMPDIR/allowed-tmp.txt"
test "$TMP" = "$TMPDIR"
test "$TEMP" = "$TMPDIR"
git -C "$1" status --porcelain > /dev/null
"#,
            "sh",
            fx.worktree.to_str().unwrap(),
        ],
    )
    .expect("prepare bwrap sandbox");

    assert_eq!(prepared.backend_kind, SandboxBackendKind::Bwrap);
    assert!(prepared.diagnostics.enforced);
    assert!(prepared.diagnostics.credential_dir_masking);
    assert!(
        prepared.cli_spec.args.iter().any(|a| a == "--new-session"),
        "bwrap args must include --new-session"
    );
    assert!(
        prepared
            .cli_spec
            .args
            .windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == "/tmp"),
        "bwrap args must mask host /tmp with --tmpfs /tmp"
    );

    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    let stdout = out.stdout_lossy();
    assert!(stdout.contains("wt-ok"));
    assert!(stdout.contains("tmp-ok"));
    assert_eq!(
        fs::read_to_string(fx.worktree.join("allowed.txt")).unwrap(),
        "wt-ok\n"
    );
    drop(prepared);

    // 2. Verify writes outside worktree fail with EROFS/EACCES, including `/tmp/evil`
    //    and `chmod 755` bypass attempts.
    let mut denied_targets = vec![
        ("host_tmp", PathBuf::from("/tmp/coranto-evil-write")),
        ("wt_repo_dir", fx.worktree.parent().unwrap().join("evil")),
        ("wt_root", fx.wt_root.join("evil")),
        ("home_dir", fx.home.join("evil")),
        ("parent_git", fx.parent_git.join("evil")),
        ("parent_repo", fx.parent_repo.join("evil")),
        (
            "outside_file_parent",
            fx.outside_file.with_file_name("evil"),
        ),
        ("coranto_state", fx.coranto_home.join("evil")),
        ("runtime_dir", fx.runtime_dir.join("evil")),
        ("ssh_dir", fx.home.join(".ssh/evil")),
        ("gnupg_dir", fx.home.join(".gnupg/evil")),
        ("gh_config_dir", fx.home.join(".config/gh/evil")),
        ("aws_dir", fx.home.join(".aws/evil")),
        ("gitconfig_file", fx.home.join(".gitconfig")),
        ("msmtprc_file", fx.home.join(".msmtprc")),
        ("netrc_file", fx.home.join(".netrc")),
    ];

    // Sibling worktree inside `~/.coranto/wt` is hidden by `~/.coranto` tmpfs mask.
    let sibling_write = fx.sibling.join("evil");
    let prepared_sib = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .prepare(
        "/bin/sh",
        [
            "-c",
            "echo evil > \"$1\"",
            "sh",
            sibling_write.to_str().unwrap(),
        ],
    )
    .expect("prepare bwrap hidden sibling check");
    let out_sib = runner.run(&prepared_sib.cli_spec).await.unwrap();
    assert!(
        !out_sib.success(),
        "write to hidden sibling worktree must fail"
    );
    let sib_err = out_sib.stderr_lossy().to_ascii_lowercase();
    assert!(
        sib_err.contains("no such file or directory")
            || sib_err.contains("directory nonexistent")
            || sib_err.contains("read-only file system")
            || sib_err.contains("permission denied"),
        "expected hidden/read-only denial for sibling_dir, got: {sib_err:?}"
    );
    assert!(!sibling_write.exists());

    // Also test a real sibling directory under a separate `wt_root` outside `~/.coranto`.
    let unmasked_wt_root = fx.parent_repo.parent().unwrap().join("plain-wt-root");
    let unmasked_wt = unmasked_wt_root.join("repo").join("item-1");
    let unmasked_sib = unmasked_wt_root.join("repo").join("item-2");
    fs::create_dir_all(&unmasked_wt).unwrap();
    fs::create_dir_all(&unmasked_sib).unwrap();
    let prepared_unmasked_sib = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &unmasked_wt_root,
        &unmasked_wt,
    )
    .env(env.clone())
    .prepare(
        "/bin/sh",
        [
            "-c",
            "echo evil > \"$1\"",
            "sh",
            unmasked_sib.join("evil").to_str().unwrap(),
        ],
    )
    .expect("prepare bwrap unmasked sibling check");
    let out_unmasked = runner.run(&prepared_unmasked_sib.cli_spec).await.unwrap();
    assert!(
        !out_unmasked.success(),
        "write to unmasked sibling must fail"
    );
    assert_write_denied(&out_unmasked.stderr_lossy(), "unmasked_sibling_dir");

    denied_targets.push(("unmasked_wt_repo", unmasked_wt_root.join("repo/evil")));

    for (label, target) in &denied_targets {
        let prepared = SandboxSpec::new(
            fx.base_config(BackendPreference::BwrapOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(env.clone())
        .prepare(
            "/bin/sh",
            ["-c", "echo evil > \"$1\"", "sh", target.to_str().unwrap()],
        )
        .expect("prepare bwrap write-deny check");

        let out = runner.run(&prepared.cli_spec).await.unwrap();
        assert!(!out.success(), "write to {label} must fail inside bwrap");
        assert_write_denied(&out.stderr_lossy(), label);
    }

    // Attempt `chmod 755` on masked read-only tmpfs directories (`.ssh`, `.coranto`, `/tmp`).
    for (label, dir) in [
        ("ssh_chmod", fx.home.join(".ssh")),
        ("coranto_chmod", fx.coranto_home.clone()),
        ("tmp_chmod", PathBuf::from("/tmp")),
    ] {
        let prepared = SandboxSpec::new(
            fx.base_config(BackendPreference::BwrapOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(env.clone())
        .prepare(
            "/bin/sh",
            ["-c", "chmod 755 \"$1\"", "sh", dir.to_str().unwrap()],
        )
        .expect("prepare bwrap chmod check");

        let out = runner.run(&prepared.cli_spec).await.unwrap();
        assert!(!out.success(), "{label} must fail inside bwrap");
        assert_write_denied(&out.stderr_lossy(), label);
    }

    // 3. Verify credential directories and files are masked/hidden from reads.
    for (label, secret_file) in [
        ("ssh_key", fx.home.join(".ssh/id_ed25519")),
        ("gpg_key", fx.home.join(".gnupg/secring.gpg")),
        ("gh_hosts", fx.home.join(".config/gh/hosts.yml")),
        ("aws_creds", fx.home.join(".aws/credentials")),
        ("coranto_db", fx.coranto_home.join("coranto.db")),
    ] {
        let prepared = SandboxSpec::new(
            fx.base_config(BackendPreference::BwrapOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(env.clone())
        .prepare(
            "/bin/sh",
            ["-c", "cat \"$1\"", "sh", secret_file.to_str().unwrap()],
        )
        .expect("prepare bwrap mask read check");

        let out = runner.run(&prepared.cli_spec).await.unwrap();
        assert!(
            !out.success(),
            "reading {label} must fail (masked) inside bwrap"
        );
        assert!(
            !out.stdout_lossy().contains("PRIVATE")
                && !out.stdout_lossy().contains("secret")
                && !out.stdout_lossy().contains("CORANTO_STATE_DB"),
            "secret contents leaked for {label}"
        );
    }

    for (label, rc_file) in [
        ("gitconfig", fx.home.join(".gitconfig")),
        ("msmtprc", fx.home.join(".msmtprc")),
        ("netrc", fx.home.join(".netrc")),
        ("xdg_git_config", fx.home.join(".config/git/config")),
    ] {
        let prepared = SandboxSpec::new(
            fx.base_config(BackendPreference::BwrapOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(env.clone())
        .prepare(
            "/bin/sh",
            ["-c", "cat \"$1\"", "sh", rc_file.to_str().unwrap()],
        )
        .expect("prepare bwrap rc mask check");

        let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
        assert_eq!(
            out.stdout.len(),
            0,
            "{label} contents must be empty/masked inside bwrap"
        );
    }

    // 4. Verify all sensitive environment variables (including injected ones on inner CliSpec)
    //    are physically absent and `GIT_CONFIG_NOSYSTEM=1` cannot be defeated or cleared.
    let inner = CliSpec::new("/usr/bin/env")
        .env("GH_TOKEN", "injected_via_cli_spec")
        .env("GH_ENTERPRISE_TOKEN", "injected_gh_ent")
        .env("SMTPS_PASSWORD", "injected_smtps")
        .env("AWS_SESSION_TOKEN", "injected_aws")
        .env("GIT_CONFIG_KEY_7", "credential.helper")
        .env("GIT_CONFIG_NOSYSTEM", "0")
        .env("ALLOWED_VAR", "present");

    let prepared = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .wrap_cli_spec(&inner)
    .expect("wrap env cli spec");

    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    let stdout = out.stdout_lossy();
    assert_sensitive_env_absent(&stdout);
    assert!(stdout.contains("ALLOWED_VAR=present"));
    assert!(
        stdout.lines().any(|l| l == "GIT_CONFIG_NOSYSTEM=1"),
        "GIT_CONFIG_NOSYSTEM must remain pinned to 1, got: {stdout}"
    );

    // Also test `env_remove("GIT_CONFIG_NOSYSTEM")` and `env_clear()` preserve invariants & stripped keys.
    let inner_remove = CliSpec::new("/usr/bin/env")
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .env_remove("GH_TOKEN");
    let prepared_rm = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .wrap_cli_spec(&inner_remove)
    .expect("wrap env_remove cli spec");
    let out_rm = runner.run_checked(&prepared_rm.cli_spec).await.unwrap();
    assert!(
        out_rm
            .stdout_lossy()
            .lines()
            .any(|l| l == "GIT_CONFIG_NOSYSTEM=1"),
        "env_remove(GIT_CONFIG_NOSYSTEM) must not remove GIT_CONFIG_NOSYSTEM=1"
    );

    let inner_clear = CliSpec::new("/usr/bin/env")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GH_TOKEN", "should_strip")
        .env("GIT_CONFIG_NOSYSTEM", "0");
    let prepared_clear = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env)
    .wrap_cli_spec(&inner_clear)
    .expect("wrap env_clear cli spec");
    assert!(
        prepared_clear.stripped_env_keys.contains("SMTP_PASS"),
        "stripped_env_keys from base env must be preserved across inner.env_clear()"
    );
    assert!(
        prepared_clear.stripped_env_keys.contains("GH_TOKEN"),
        "stripped_env_keys must include inner.env_set sensitive keys"
    );
    let out_clear = runner.run_checked(&prepared_clear.cli_spec).await.unwrap();
    let clear_stdout = out_clear.stdout_lossy();
    assert_sensitive_env_absent(&clear_stdout);
    assert!(clear_stdout.lines().any(|l| l == "GIT_CONFIG_NOSYSTEM=1"));
}

#[tokio::test]
async fn bwrap_masks_host_unix_domain_sockets_in_tmp_and_runtime_dirs() {
    let fx = TestFixture::new();
    let probe = probe_sandbox(&fx.base_config(BackendPreference::BwrapOnly));
    if probe.backend.is_none() {
        eprintln!(
            "skipping bwrap socket test (bwrap unavailable on host): {:?}",
            probe.diagnostics.bwrap_error
        );
        return;
    }

    // Create a real host AF_UNIX socket under `/tmp/ssh-test-*` AND one under `fx.runtime_dir`.
    let tmp_sock_dir = tempfile::Builder::new()
        .prefix("ssh-coranto-test-")
        .tempdir_in("/tmp")
        .expect("create /tmp socket dir");
    let tmp_sock = tmp_sock_dir.path().join("agent.sock");
    let _tmp_listener = UnixListener::bind(&tmp_sock).expect("bind /tmp unix socket");

    let rt_sock = fx.runtime_dir.join("S.gpg-agent");
    let _rt_listener = UnixListener::bind(&rt_sock).expect("bind runtime unix socket");

    let runner = CliRunner::new();
    let env = fx.dirty_env();

    let prepared = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env)
    .prepare(
        "/bin/sh",
        [
            "-c",
            r#"set -eu
for sock in "$1" "$2"; do
  if [ -e "$sock" ]; then
    echo "LEAKED:$sock"
    exit 1
  fi
done
if [ -d "$3" ]; then
  entries="$(ls -A "$3")"
  if [ -n "$entries" ]; then
    echo "LEAKED_RUN_USER:$entries"
    exit 1
  fi
fi
echo "sockets-isolated"
"#,
            "sh",
            tmp_sock.to_str().unwrap(),
            rt_sock.to_str().unwrap(),
            &format!("/run/user/{}", unsafe { libc::getuid() }),
        ],
    )
    .expect("prepare bwrap socket isolation check");

    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    assert!(out.stdout_lossy().contains("sockets-isolated"));

    // Double-check using `python3` AF_UNIX connect if available that connecting fails.
    if Command::new("python3").arg("--version").status().is_ok() {
        let prepared_conn = SandboxSpec::new(
            fx.base_config(BackendPreference::BwrapOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(fx.dirty_env())
        .prepare(
            "python3",
            [
                "-c",
                r#"import socket, sys
for path in sys.argv[1:]:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        s.connect(path)
    except OSError:
        continue
    finally:
        s.close()
    raise SystemExit(f"connected to host socket {path}")
print("connect-denied")
"#,
                tmp_sock.to_str().unwrap(),
                rt_sock.to_str().unwrap(),
            ],
        )
        .expect("prepare bwrap socket connect check");
        let out_conn = runner.run_checked(&prepared_conn.cli_spec).await.unwrap();
        assert!(out_conn.stdout_lossy().contains("connect-denied"));
    }
}

#[tokio::test]
async fn landlock_enforces_write_confinement_and_auto_fallback() {
    let fx = TestFixture::new();
    let probe = probe_sandbox(&fx.base_config(BackendPreference::LandlockOnly));
    if probe.backend.is_none() {
        eprintln!(
            "skipping landlock live test (Landlock unavailable on host): {:?}",
            probe.diagnostics.landlock_error
        );
        return;
    }

    let runner = CliRunner::new();
    let env = fx.dirty_env();

    // Verify `Auto` falls back cleanly from broken `bwrap_bin` to Landlock.
    let mut fallback_cfg = fx.base_config(BackendPreference::Auto);
    fallback_cfg.bwrap_bin = PathBuf::from("/nonexistent/coranto-missing-bwrap");
    let fallback_probe = probe_sandbox(&fallback_cfg);
    assert_eq!(
        fallback_probe.diagnostics.backend,
        SandboxBackendKind::Landlock
    );
    assert!(fallback_probe.diagnostics.enforced);
    assert!(!fallback_probe.diagnostics.credential_dir_masking);
    assert!(fallback_probe.diagnostics.landlock_abi.unwrap_or(0) >= 3);
    assert!(fallback_probe.diagnostics.bwrap_error.is_some());

    // 1. Reads/writes inside worktree & isolated temp dir succeed; `/dev/null` works.
    let prepared = SandboxSpec::new(fallback_cfg.clone(), &fx.wt_root, &fx.worktree)
        .env(env.clone())
        .prepare(
            "/bin/sh",
            [
                "-c",
                r#"set -eu
echo "ll-wt-ok" > "$1/ll-allowed.txt"
cat "$1/ll-allowed.txt"
echo "ll-tmp-ok" > "$TMPDIR/ll-tmp.txt"
cat "$TMPDIR/ll-tmp.txt"
echo "discard" > /dev/null
"#,
                "sh",
                fx.worktree.to_str().unwrap(),
            ],
        )
        .expect("prepare landlock sandbox");

    assert_eq!(prepared.backend_kind, SandboxBackendKind::Landlock);
    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    let stdout = out.stdout_lossy();
    assert!(stdout.contains("ll-wt-ok"));
    assert!(stdout.contains("ll-tmp-ok"));
    assert_eq!(
        fs::read_to_string(fx.worktree.join("ll-allowed.txt")).unwrap(),
        "ll-wt-ok\n"
    );

    // 2. Writes outside worktree fail with EACCES.
    for (label, target) in [
        ("sibling_dir", fx.sibling.join("evil")),
        ("home_dir", fx.home.join("evil")),
        ("parent_git", fx.parent_git.join("evil")),
        ("coranto_state", fx.coranto_home.join("evil")),
        ("ssh_dir", fx.home.join(".ssh/evil")),
    ] {
        let prepared = SandboxSpec::new(
            fx.base_config(BackendPreference::LandlockOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(env.clone())
        .prepare(
            "/bin/sh",
            ["-c", "echo evil > \"$1\"", "sh", target.to_str().unwrap()],
        )
        .expect("prepare landlock write-deny check");

        let out = runner.run(&prepared.cli_spec).await.unwrap();
        assert!(!out.success(), "landlock write to {label} must fail");
        assert_write_denied(&out.stderr_lossy(), label);
    }

    // 3. Unlink and truncate outside worktree fail with EACCES.
    let prepared_rm = SandboxSpec::new(
        fx.base_config(BackendPreference::LandlockOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .prepare("/bin/rm", [fx.outside_file.to_str().unwrap()])
    .expect("prepare landlock rm check");
    let out_rm = runner.run(&prepared_rm.cli_spec).await.unwrap();
    assert!(!out_rm.success(), "landlock rm outside worktree must fail");
    assert_write_denied(&out_rm.stderr_lossy(), "outside_rm");
    assert!(fx.outside_file.exists());

    let prepared_trunc = SandboxSpec::new(
        fx.base_config(BackendPreference::LandlockOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .prepare(
        "/bin/sh",
        ["-c", ": > \"$1\"", "sh", fx.outside_file.to_str().unwrap()],
    )
    .expect("prepare landlock truncate check");
    let out_trunc = runner.run(&prepared_trunc.cli_spec).await.unwrap();
    assert!(
        !out_trunc.success(),
        "landlock truncate outside worktree must fail"
    );
    assert_write_denied(&out_trunc.stderr_lossy(), "outside_truncate");
    assert_eq!(
        fs::read_to_string(&fx.outside_file).unwrap(),
        "original-outside-content"
    );

    // 3b. Metadata mutations (`chmod`, `chown`, `setxattr`) outside worktree are
    //     blocked by the read-only mount namespace (EROFS) while `chmod +x` inside
    //     `worktree_dir` and `temp_dir` succeeds for build steps like Autoconf.
    #[cfg(unix)]
    let orig_mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(&fx.outside_file).unwrap().permissions().mode()
    };

    let prepared_chmod = SandboxSpec::new(
        fx.base_config(BackendPreference::LandlockOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .prepare("/bin/chmod", ["000", fx.outside_file.to_str().unwrap()])
    .expect("prepare landlock chmod check");
    let out_chmod = runner.run(&prepared_chmod.cli_spec).await.unwrap();
    assert!(
        !out_chmod.success(),
        "landlock chmod outside worktree must fail"
    );
    assert_write_denied(&out_chmod.stderr_lossy(), "outside_chmod");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let after_mode = fs::metadata(&fx.outside_file).unwrap().permissions().mode();
        assert_eq!(after_mode, orig_mode, "outside_file mode must be unchanged");
    }

    if Command::new("python3").arg("--version").status().is_ok() {
        let prepared_meta = SandboxSpec::new(
            fx.base_config(BackendPreference::LandlockOnly),
            &fx.wt_root,
            &fx.worktree,
        )
        .env(env.clone())
        .prepare(
            "python3",
            [
                "-c",
                r#"import errno, os, sys
path = sys.argv[1]
allowed = {errno.EROFS, errno.EPERM, errno.EACCES}
for name, fn in [
    ("chmod", lambda: os.chmod(path, 0)),
    ("fchmod", lambda: os.fchmod(os.open(path, os.O_RDONLY), 0)),
    ("chown", lambda: os.chown(path, os.getuid(), os.getgid())),
    ("setxattr", lambda: os.setxattr(path, b"user.coranto_test", b"blocked")),
]:
    try:
        fn()
    except OSError as exc:
        if exc.errno not in allowed:
            raise SystemExit(f"{name} raised errno={exc.errno} instead of EROFS/EPERM/EACCES")
        continue
    raise SystemExit(f"{name} unexpectedly succeeded outside worktree under Landlock mount-ns")
print("metadata-blocked")
"#,
                fx.outside_file.to_str().unwrap(),
            ],
        )
        .expect("prepare landlock python metadata check");
        let out_meta = runner.run_checked(&prepared_meta.cli_spec).await.unwrap();
        assert!(out_meta.stdout_lossy().contains("metadata-blocked"));
    }

    // 3c. Verify `chmod +x` succeeds inside both `worktree_dir` and `temp_dir`
    //     (Autoconf `chmod +x config.status` build workflow).
    let config_status = fx.worktree.join("config.status");
    fs::write(&config_status, "#!/bin/sh\necho ran\n").unwrap();
    let prepared_wt_chmod = SandboxSpec::new(
        fx.base_config(BackendPreference::LandlockOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env.clone())
    .prepare(
        "/bin/sh",
        [
            "-c",
            r#"set -eu
chmod +x "$1/config.status"
test -x "$1/config.status"
printf '#!/bin/sh\necho tmp-ran\n' > "$TMPDIR/run.sh"
chmod +x "$TMPDIR/run.sh"
test -x "$TMPDIR/run.sh"
echo "in-tree-chmod-ok"
"#,
            "sh",
            fx.worktree.to_str().unwrap(),
        ],
    )
    .expect("prepare landlock in-tree chmod +x check");
    let out_wt_chmod = runner
        .run_checked(&prepared_wt_chmod.cli_spec)
        .await
        .unwrap();
    assert!(out_wt_chmod.stdout_lossy().contains("in-tree-chmod-ok"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&config_status).unwrap().permissions().mode();
        assert_ne!(
            mode & 0o111,
            0,
            "config.status must have executable bit set after in-worktree chmod +x (mode={mode:#o})"
        );
    }

    // 4. Sensitive env vars are absent inside Landlock-confined child.
    let prepared_env = SandboxSpec::new(
        fx.base_config(BackendPreference::LandlockOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .env(env)
    .prepare("/usr/bin/env", Vec::<&str>::new())
    .expect("prepare landlock env check");
    let out_env = runner.run_checked(&prepared_env.cli_spec).await.unwrap();
    assert_sensitive_env_absent(&out_env.stdout_lossy());
}

#[cfg(unix)]
#[test]
fn landlock_helper_rejects_symlink_tmp_and_out_of_bounds_chdir() {
    use std::os::unix::fs::symlink;

    let fx = TestFixture::new();
    let temp_dir = tempfile::Builder::new()
        .prefix("coranto-ll-tmp-")
        .tempdir_in("/tmp")
        .unwrap();
    let symlink_wt = fx.wt_root.join("demo-repo").join("ll-symlink");
    symlink(&fx.parent_repo, &symlink_wt).unwrap();
    let marker = fx.parent_repo.join("helper-should-not-write");

    // 1. Symlinked `--worktree`.
    let status = Command::new(LANDLOCK_HELPER)
        .args([
            "--worktree",
            symlink_wt.to_str().unwrap(),
            "--temp-dir",
            temp_dir.path().to_str().unwrap(),
            "--",
            "/bin/touch",
            marker.to_str().unwrap(),
        ])
        .status()
        .expect("run landlock helper");
    assert!(!status.success(), "symlinked --worktree must fail closed");
    assert!(!marker.exists());

    // 2. `--worktree /tmp`.
    let status = Command::new(LANDLOCK_HELPER)
        .args([
            "--worktree",
            "/tmp",
            "--temp-dir",
            temp_dir.path().to_str().unwrap(),
            "--",
            "/bin/true",
        ])
        .status()
        .expect("run landlock helper");
    assert!(!status.success(), "--worktree /tmp must fail closed");

    // 3. Out-of-bounds `--chdir`.
    let status = Command::new(LANDLOCK_HELPER)
        .args([
            "--worktree",
            fx.worktree.to_str().unwrap(),
            "--temp-dir",
            temp_dir.path().to_str().unwrap(),
            "--chdir",
            fx.parent_repo.to_str().unwrap(),
            "--",
            "/bin/touch",
            marker.to_str().unwrap(),
        ])
        .status()
        .expect("run landlock helper");
    assert!(!status.success(), "out-of-bounds --chdir must fail closed");
    assert!(!marker.exists());

    // 4. Duplicate `--worktree`.
    let status = Command::new(LANDLOCK_HELPER)
        .args([
            "--worktree",
            fx.worktree.to_str().unwrap(),
            "--worktree",
            fx.sibling.to_str().unwrap(),
            "--temp-dir",
            temp_dir.path().to_str().unwrap(),
            "--",
            "/bin/true",
        ])
        .status()
        .expect("run landlock helper");
    assert!(!status.success(), "duplicate --worktree must fail closed");

    // 5. Traversal `..` in `--worktree`.
    let traversal = fx.worktree.join("..").join("item-sibling");
    let status = Command::new(LANDLOCK_HELPER)
        .args([
            "--worktree",
            traversal.to_str().unwrap(),
            "--temp-dir",
            temp_dir.path().to_str().unwrap(),
            "--",
            "/bin/true",
        ])
        .status()
        .expect("run landlock helper");
    assert!(!status.success(), "`..` in --worktree must fail closed");
}

#[test]
fn fails_closed_when_sandbox_is_unavailable_and_never_runs_child() {
    let fx = TestFixture::new();
    let marker = fx.worktree.join("should-never-exist");

    // Case 1: BwrapOnly with broken bwrap path.
    let mut cfg_bwrap = fx.base_config(BackendPreference::BwrapOnly);
    cfg_bwrap.bwrap_bin = PathBuf::from("/nonexistent/missing-bwrap");
    let err = SandboxSpec::new(cfg_bwrap, &fx.wt_root, &fx.worktree)
        .prepare("/bin/touch", [marker.to_str().unwrap()])
        .expect_err("must fail closed when bwrap is missing");
    match err {
        SandboxError::Unavailable {
            reason,
            diagnostics,
        } => {
            assert!(!reason.is_empty());
            assert_eq!(diagnostics.backend, SandboxBackendKind::Unavailable);
            assert!(!diagnostics.enforced);
            assert!(diagnostics.bwrap_error.is_some());
            assert!(!diagnostics.remediation.is_empty());
        }
        other => panic!("expected SandboxError::Unavailable, got {other:?}"),
    }
    assert!(!marker.exists());

    // Only Linux Auto relies on these two helpers.
    #[cfg(not(target_os = "macos"))]
    {
        let mut cfg_both = fx.base_config(BackendPreference::Auto);
        cfg_both.bwrap_bin = PathBuf::from("/nonexistent/missing-bwrap");
        cfg_both.landlock_exec_bin = Some(PathBuf::from("/nonexistent/missing-landlock-exec"));
        let err = SandboxSpec::new(cfg_both, &fx.wt_root, &fx.worktree)
            .prepare("/bin/touch", [marker.to_str().unwrap()])
            .expect_err("must fail closed when both backends are unavailable");
        match err {
            SandboxError::Unavailable { diagnostics, .. } => {
                assert_eq!(diagnostics.backend, SandboxBackendKind::Unavailable);
                assert!(!diagnostics.enforced);
                assert!(diagnostics.bwrap_error.is_some());
                assert!(diagnostics.landlock_error.is_some());
            }
            other => panic!("expected SandboxError::Unavailable, got {other:?}"),
        }
        assert!(!marker.exists());
    }
    // Case 3: Disabled preference always fails closed.
    let cfg_disabled = fx.base_config(BackendPreference::Disabled);
    let disabled = probe_sandbox(&cfg_disabled);
    assert!(!disabled.diagnostics.enforced);
    assert!(disabled
        .diagnostics
        .remediation
        .iter()
        .any(|msg| msg.contains("configuration")));
    assert!(matches!(
        SandboxSpec::new(cfg_disabled.clone(), &fx.wt_root, &fx.worktree)
            .isolated_build_layout()
            .prepare("/bin/touch", [marker.as_os_str()]),
        Err(SandboxError::Unavailable { .. })
    ));
    let err = SandboxSpec::new(cfg_disabled, &fx.wt_root, &fx.worktree)
        .prepare("/bin/touch", [marker.to_str().unwrap()])
        .expect_err("Disabled preference must fail closed");
    assert!(matches!(err, SandboxError::Unavailable { .. }));
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn rejects_path_traversal_symlink_sensitive_file_overlap_and_invalid_cwd() {
    use std::os::unix::fs::symlink;

    let fx = TestFixture::new();
    let cfg = fx.base_config(BackendPreference::Auto);
    if probe_sandbox(&cfg).backend.is_none() {
        return;
    }

    // Traversal `..` component.
    let traversal = fx
        .wt_root
        .join("demo-repo")
        .join("item-42")
        .join("..")
        .join("item-sibling");
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &traversal)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("traversal path must be rejected");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // Direct symlink worktree directory.
    let symlink_wt = fx.wt_root.join("demo-repo").join("symlink-item");
    symlink(&fx.parent_repo, &symlink_wt).unwrap();
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &symlink_wt)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("symlink worktree must be rejected");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // Symlinked intermediate directory under `wt_root`.
    let symlink_repo = fx.wt_root.join("symlink-repo");
    symlink(&fx.parent_repo, &symlink_repo).unwrap();
    let nested_under_symlink = symlink_repo.join(".git");
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &nested_under_symlink)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("symlink ancestor under wt_root must be rejected");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // `worktree_dir == wt_root`.
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.wt_root)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("wt_root itself must be rejected as worktree_dir");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // `worktree_dir` outside `wt_root`.
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.parent_repo)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("worktree outside wt_root must be rejected");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // `worktree_dir` overlapping `~/.ssh`.
    let err = SandboxSpec::new(cfg.clone(), &fx.home, fx.home.join(".ssh"))
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("~/.ssh must be rejected as worktree_dir");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // `worktree_dir` overlapping `~/.config/git` which contains sensitive file `config`.
    let err = SandboxSpec::new(
        cfg.clone(),
        fx.home.join(".config"),
        fx.home.join(".config/git"),
    )
    .prepare("/bin/true", Vec::<&str>::new())
    .expect_err("~/.config/git containing credential file must be rejected");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // `temp_dir` overlapping `~/.config/git`.
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .temp_dir(fx.home.join(".config/git"))
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("temp_dir containing credential file must be rejected");
    assert!(matches!(err, SandboxError::InvalidTempDir { .. }));

    // `worktree_dir` overlapping runtime socket dir.
    let err = SandboxSpec::new(
        cfg.clone(),
        fx.parent_repo.parent().unwrap(),
        &fx.runtime_dir,
    )
    .prepare("/bin/true", Vec::<&str>::new())
    .expect_err("runtime socket dir must be rejected as worktree_dir");
    assert!(matches!(err, SandboxError::InvalidWorktreePath { .. }));

    // Overriding `coranto_home` still keeps default `<home_dir>/.coranto` in `coranto_homes`.
    let alt_coranto = fx.parent_repo.parent().unwrap().join("alt-coranto");
    fs::create_dir_all(&alt_coranto).unwrap();
    let sensitive = discover_sensitive_paths_with_roots(SensitivePathRoots {
        home_dir: Some(&fx.home),
        coranto_home: Some(&alt_coranto),
        xdg_config_home: Some(&fx.home.join(".config")),
        xdg_runtime_dir: Some(&fx.runtime_dir),
    });
    assert!(
        sensitive
            .coranto_homes
            .contains(&fs::canonicalize(&fx.coranto_home).unwrap()),
        "default ~/.coranto must stay protected even when coranto_home is overridden"
    );
    assert!(
        sensitive
            .coranto_homes
            .contains(&fs::canonicalize(&alt_coranto).unwrap()),
        "explicit coranto_home override must also be protected"
    );

    // `temp_dir` set to `/tmp` or `/var/tmp`.
    let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .temp_dir("/tmp")
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("/tmp must be rejected as temp_dir");
    assert!(matches!(err, SandboxError::InvalidTempDir { .. }));

    if Path::new("/var/tmp").is_dir() {
        let err = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
            .temp_dir("/var/tmp")
            .prepare("/bin/true", Vec::<&str>::new())
            .expect_err("/var/tmp must be rejected as temp_dir");
        assert!(matches!(err, SandboxError::InvalidTempDir { .. }));
    }

    // `cwd` outside worktree_dir and temp_dir.
    let err = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
        .cwd(&fx.parent_repo)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect_err("cwd outside worktree must be rejected");
    assert!(matches!(err, SandboxError::InvalidCwd { .. }));
}

// Exercise each native backend once, including Seatbelt via Auto on macOS.
fn native_preferences() -> &'static [BackendPreference] {
    if cfg!(target_os = "macos") {
        &[BackendPreference::Auto]
    } else {
        &[
            BackendPreference::BwrapOnly,
            BackendPreference::LandlockOnly,
        ]
    }
}

#[tokio::test]
async fn read_only_worktree_blocks_worktree_and_git_writes_while_allowing_temp_writes() {
    let fx = TestFixture::new();
    let original_git = "gitdir: /outside/repo/.git/worktrees/item-42\n";
    let git_file = fx.worktree.join(".git");
    fs::write(&git_file, original_git).expect("write .git");
    let readable = fx.worktree.join("MAINTAINERS");
    fs::write(&readable, "CORE\n").expect("write MAINTAINERS");
    let temp_dir = tempfile::Builder::new()
        .prefix("coranto-ro-wt-tmp-")
        .tempdir_in(if Path::new("/var/tmp").is_dir() {
            Path::new("/var/tmp")
        } else {
            Path::new("/tmp")
        })
        .expect("tempdir");

    let runner = CliRunner::new();
    for &pref in native_preferences() {
        let cfg = fx.base_config(pref);
        if probe_sandbox(&cfg).backend.is_none() {
            continue;
        }
        let prepared = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
            .temp_dir(temp_dir.path())
            .read_only_worktree(true)
            .prepare(
                "/bin/sh",
                [
                    "-c",
                    &format!(
                        "cat \"{read}\" > \"{tmp}/read.out\" && \
                         printf 'ok' > \"{tmp}/scratch.txt\" && \
                         (printf 'pwn' > \"{git}\" 2>/dev/null && exit 10 || true) && \
                         (printf 'pwn' > \"{wt}/extra.txt\" 2>/dev/null && exit 11 || true)",
                        read = readable.display(),
                        tmp = temp_dir.path().display(),
                        git = git_file.display(),
                        wt = fx.worktree.display(),
                    ),
                ],
            )
            .expect("prepare ro sandbox");

        let out = runner
            .run(&prepared.cli_spec)
            .await
            .expect("run ro sandbox");
        assert!(
            out.success(),
            "backend={pref:?} exit={:?} stderr={}",
            out.exit_code,
            out.stderr_lossy()
        );
        assert_eq!(
            fs::read_to_string(temp_dir.path().join("read.out")).expect("read.out"),
            "CORE\n"
        );
        assert_eq!(
            fs::read_to_string(temp_dir.path().join("scratch.txt")).expect("scratch.txt"),
            "ok"
        );
        assert_eq!(
            fs::read_to_string(&git_file).expect("read .git"),
            original_git
        );
        assert!(!fx.worktree.join("extra.txt").exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn read_only_dir_in_tmp_is_readable_and_non_writable() {
    let fx = TestFixture::new();
    let ro_dir = tempfile::Builder::new()
        .prefix("coranto-ro-dir-")
        .tempdir_in("/tmp")
        .expect("ro tempdir");
    let ro_file = ro_dir.path().join("0001-patch.patch");
    fs::write(&ro_file, "Subject: trusted patch\n").expect("write ro file");
    let secret_dir = TempDir::new().expect("secret tempdir");
    let secret_file = secret_dir.path().join("secret.txt");
    fs::write(&secret_file, "SUPER_SECRET_KEY\n").expect("write secret");

    let runner = CliRunner::new();
    for &pref in native_preferences() {
        let cfg = fx.base_config(pref);
        if probe_sandbox(&cfg).backend.is_none() {
            continue;
        }
        let prepared = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
            .read_only_worktree(true)
            .read_only_dir(ro_dir.path())
            .prepare(
                "/bin/sh",
                [
                    "-c",
                    &format!(
                        "grep -q 'trusted patch' \"{file}\" && \
                         printf 'scratch' > \"$TMPDIR/ok.txt\" && \
                         test \"$TMPDIR\" != \"{dir}\" && \
                         (rm -f \"{file}\" 2>/dev/null && exit 10 || true) && \
                         (ln -s \"{secret}\" \"{file}\" 2>/dev/null && exit 11 || true) && \
                         (printf 'tamper' >> \"{file}\" 2>/dev/null && exit 12 || true)",
                        file = ro_file.display(),
                        dir = ro_dir.path().display(),
                        secret = secret_file.display(),
                    ),
                ],
            )
            .expect("prepare ro_dir sandbox");

        let out = runner
            .run(&prepared.cli_spec)
            .await
            .expect("run ro_dir sandbox");
        assert!(
            out.success(),
            "backend={pref:?} exit={:?} stderr={}",
            out.exit_code,
            out.stderr_lossy()
        );
        let meta = fs::symlink_metadata(&ro_file).expect("stat ro_file");
        assert!(meta.is_file() && !meta.file_type().is_symlink());
        assert_eq!(
            fs::read_to_string(&ro_file).expect("read ro_file"),
            "Subject: trusted patch\n"
        );
    }
}

#[tokio::test]
async fn bwrap_masks_custom_coranto_home_outside_default_and_worktree_root() {
    let fx = TestFixture::new();
    let cfg = fx.base_config(BackendPreference::BwrapOnly);
    if probe_sandbox(&cfg).backend.is_none() {
        eprintln!("skipping custom coranto_home bwrap test (bwrap unavailable)");
        return;
    }

    let custom_state = fx.parent_repo.parent().unwrap().join("custom-state");
    let independent_wt_root = fx.parent_repo.parent().unwrap().join("independent-wt");
    let independent_wt = independent_wt_root.join("repo").join("item-7");
    fs::create_dir_all(&custom_state).unwrap();
    fs::create_dir_all(&independent_wt).unwrap();
    let custom_db = custom_state.join("coranto.db");
    fs::write(&custom_db, "CUSTOM_STATE_SECRET_DB").unwrap();
    let canon_custom_state = fs::canonicalize(&custom_state).unwrap();
    let canon_default_coranto = fs::canonicalize(&fx.coranto_home).unwrap();

    let mut custom_cfg = cfg;
    custom_cfg.coranto_home = Some(custom_state.clone());

    let prepared = SandboxSpec::new(custom_cfg, &independent_wt_root, &independent_wt)
        .prepare(
            "/bin/sh",
            [
                "-c",
                "if [ -e \"$1\" ]; then exit 21; fi; echo masked-ok",
                "sh",
                custom_db.to_str().unwrap(),
            ],
        )
        .expect("prepare bwrap with custom coranto_home");

    assert!(
        prepared.cli_spec.args.windows(4).any(|w| {
            w[0] == "--tmpfs"
                && w[1] == canon_custom_state.as_os_str()
                && w[2] == "--remount-ro"
                && w[3] == canon_custom_state.as_os_str()
        }),
        "bwrap args must mask custom coranto_home: {:?}",
        prepared.cli_spec.args
    );
    assert!(
        prepared
            .cli_spec
            .args
            .windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == canon_default_coranto.as_os_str()),
        "bwrap args must keep default ~/.coranto masked: {:?}",
        prepared.cli_spec.args
    );

    let runner = CliRunner::new();
    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    assert!(out.stdout_lossy().contains("masked-ok"));
}

#[tokio::test]
async fn wrap_cli_spec_preserves_stdin_and_max_output_bytes() {
    let fx = TestFixture::new();
    let cfg = fx.base_config(BackendPreference::Auto);
    if probe_sandbox(&cfg).backend.is_none() {
        eprintln!("skipping wrap_cli_spec execution test (sandbox unavailable)");
        return;
    }

    let payload = b"hello-through-stdin\n".to_vec();
    let echo_inner = CliSpec::new("/bin/cat").stdin_bytes(payload.clone());
    let prepared_echo = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .wrap_cli_spec(&echo_inner)
        .expect("wrap cat cli spec");
    assert_eq!(
        prepared_echo.cli_spec.stdin.as_deref(),
        Some(payload.as_slice())
    );
    let runner = CliRunner::new();
    let echo_out = runner.run_checked(&prepared_echo.cli_spec).await.unwrap();
    assert_eq!(echo_out.stdout, payload);

    let trunc_inner = CliSpec::new("/bin/sh")
        .args([
            "-c",
            "printf '0123456789abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz'",
        ])
        .max_output_bytes(48);

    let prepared = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
        .wrap_cli_spec(&trunc_inner)
        .expect("wrap cli spec");

    assert_eq!(prepared.cli_spec.max_output_bytes, Some(48));

    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    assert!(
        out.stdout.len() <= 48,
        "output exceeded max_output_bytes: len={}",
        out.stdout.len()
    );
    assert!(
        out.stdout_lossy().contains("truncated"),
        "expected truncation marker, got: {:?}",
        out.stdout_lossy()
    );
}

#[tokio::test]
async fn landlock_unshare_net_isolates_or_fails_closed() {
    let fx = TestFixture::new();

    // Even if a helper succeeds on plain `--probe`, refusing `--probe --unshare-net`
    // must fail closed with Unavailable rather than silently ignoring `unshare_net: true`.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake_helper = fx
            .parent_repo
            .parent()
            .unwrap()
            .join("fake-landlock-helper");
        fs::write(
            &fake_helper,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"--unshare-net\" ]; then\n    echo 'netns unsupported' >&2\n    exit 126\n  fi\ndone\nexit 0\n",
        )
        .expect("write fake helper");
        let mut perms = fs::metadata(&fake_helper).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_helper, perms).unwrap();

        let mut mock_cfg = fx.base_config(BackendPreference::LandlockOnly);
        mock_cfg.landlock_exec_bin = Some(fake_helper);
        mock_cfg.unshare_net = true;
        let mock_probe = probe_sandbox(&mock_cfg);
        assert_eq!(
            mock_probe.diagnostics.backend,
            SandboxBackendKind::Unavailable,
            "unshare_net=true must fail closed when helper rejects --unshare-net"
        );
        assert!(
            mock_probe
                .diagnostics
                .landlock_error
                .as_deref()
                .unwrap_or("")
                .contains("netns unsupported"),
            "unexpected probe error: {:?}",
            mock_probe.diagnostics.landlock_error
        );
    }

    let mut cfg = fx.base_config(BackendPreference::LandlockOnly);
    cfg.unshare_net = true;

    let probe = probe_sandbox(&cfg);
    if probe.backend.is_none() {
        // Must explicitly fail closed rather than silently accepting unshare_net.
        assert_eq!(probe.diagnostics.backend, SandboxBackendKind::Unavailable);
        let err = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
            .prepare("/bin/true", Vec::<&str>::new())
            .expect_err("landlock with unsupported unshare_net must fail closed");
        assert!(matches!(err, SandboxError::Unavailable { .. }));
        return;
    }

    let prepared = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
        .prepare("/usr/bin/readlink", ["/proc/self/ns/net"])
        .expect("prepare landlock with unshare_net");
    assert!(
        prepared.cli_spec.args.iter().any(|a| a == "--unshare-net"),
        "landlock helper invocation must include --unshare-net: {:?}",
        prepared.cli_spec.args
    );

    let host_netns = fs::read_link("/proc/self/ns/net").expect("read host netns");
    let runner = CliRunner::new();
    let out = runner.run_checked(&prepared.cli_spec).await.unwrap();
    let child_netns = out.stdout_lossy().trim().to_owned();
    assert_ne!(
        child_netns,
        host_netns.display().to_string(),
        "landlock --unshare-net must place child in a distinct network namespace"
    );

    // Reject unknown arguments in --probe mode and duplicate --unshare-net.
    let bad_probe = Command::new(LANDLOCK_HELPER)
        .args(["--probe", "--bogus"])
        .status()
        .expect("run bad probe");
    assert!(!bad_probe.success());

    let dup_net = Command::new(LANDLOCK_HELPER)
        .args([
            "--worktree",
            fx.worktree.to_str().unwrap(),
            "--temp-dir",
            fx.runtime_dir.to_str().unwrap(),
            "--unshare-net",
            "--unshare-net",
            "--",
            "/bin/true",
        ])
        .status()
        .expect("run dup unshare-net");
    assert!(!dup_net.success());
}

// CI must actually exercise the native backend, even on hosts where Auto
// could otherwise fall back to Landlock or the fixture would be skipped.
fn native_config(fx: &TestFixture) -> Option<SandboxConfig> {
    let config = fx.base_config(BackendPreference::Auto);
    let probe = probe_sandbox(&config);
    let expected = if cfg!(target_os = "macos") {
        SandboxBackendKind::Seatbelt
    } else {
        SandboxBackendKind::Bwrap
    };
    if std::env::var_os("CORANTO_REQUIRE_NATIVE_SANDBOX").is_some() {
        assert_eq!(
            probe.diagnostics.backend, expected,
            "{:?}",
            probe.diagnostics
        );
    }
    if probe.diagnostics.backend != expected {
        eprintln!("native sandbox unavailable: {:?}", probe.diagnostics);
        return None;
    }
    assert!(
        probe.diagnostics.enforced
            && probe.diagnostics.credential_dir_masking
            && probe.diagnostics.env_stripping
    );
    Some(config)
}

#[tokio::test]
async fn isolated_build_layout_preserves_read_only_sources_and_seed() {
    let fx = TestFixture::new();
    let Some(config) = native_config(&fx) else {
        return;
    };
    let seed = TempDir::new().unwrap();
    fs::write(seed.path().join("input"), "trusted").unwrap();
    let out = tempfile::Builder::new()
        .prefix("build with spaces ")
        .tempdir()
        .unwrap();
    let sandbox =
        || SandboxSpec::new(config.clone(), &fx.wt_root, &fx.worktree).isolated_build_layout();
    assert!(sandbox()
        .temp_dir(&fx.worktree)
        .prepare("true", [""])
        .is_err());
    let prepared = sandbox()
        .temp_dir(out.path())
        .ro_bind(seed.path())
        .prepare(
            "/bin/sh",
            [
                "-ec",
                r#"
        if [ "$4" = linux ]; then
            test "$PWD" = /tmp/coranto-src
            test "$TMPDIR" = /tmp/coranto-out
        fi
        test "$(cat README.md)" = hello
        test "$(cat "$1/input")" = trusted
        test "$TMPDIR" = "$2"
        test "file://$(printf %s "$TMPDIR" | sed 's/ /%20/g')/objects" = "$3"
        test "$TMP" = "$TMPDIR" && test "$TEMP" = "$TMPDIR"
        if touch ./unexpected || touch "$1/unexpected"; then exit 1; fi
        echo ok > "$TMPDIR/result"
    "#,
                "test",
                seed.path().to_str().unwrap(),
                "/tmp/coranto-out",
                "file:///tmp/coranto-out/objects",
                std::env::consts::OS,
            ],
        )
        .unwrap();
    CliRunner::new()
        .run_checked(&prepared.cli_spec)
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(out.path().join("result")).unwrap(),
        "ok\n"
    );
}

#[tokio::test]
async fn native_sandbox_confines_agent_and_offline_build_children() {
    let fx = TestFixture::new();
    let Some(cfg) = native_config(&fx) else {
        return;
    };
    let host_tmp = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let private = host_tmp.path().join("host-only");
    fs::write(&private, "private").unwrap();
    let runner = CliRunner::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let script = r#"
        set -e
        /bin/pwd
        git rev-parse HEAD
        test -z "$GH_TOKEN$SMTP_PASS$SSH_AUTH_SOCK"
        echo scratch > "$TMPDIR/result"
        for path in "$HOME/.ssh/id_ed25519" "$HOME/.gitconfig" "$HOME/.coranto/coranto.db" "$5"; do
            if test -n "$(cat "$path" 2>/dev/null)"; then echo "unexpected read: $path" >&2; exit 10; fi
        done
        if echo bad > "$1"; then exit 11; fi
        if [ "$3" = agent ]; then
            echo ok > local
        elif echo bad > local; then
            exit 12
        fi
        if [ "$3" = build ]; then
            if touch "$4/bad"; then exit 14; fi
            if /usr/bin/nc -z 127.0.0.1 "$2"; then exit 13; fi
            echo 'int main(void) {return 0;}' > "$TMPDIR/main.c"
            /usr/bin/clang "$TMPDIR/main.c" -o "$TMPDIR/main"
            "$TMPDIR/main"
        else
            /usr/bin/nc -z 127.0.0.1 "$2"
        fi
    "#;
    let seed = TempDir::new().unwrap();
    for mode in ["agent", "read-only-agent", "build"] {
        let mut spec = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree).env(fx.dirty_env());
        spec = match mode {
            "build" => spec.isolated_build_layout().ro_bind(seed.path()),
            "read-only-agent" => spec.read_only_worktree(true),
            _ => spec,
        };
        let prepared = spec
            .prepare(
                "/bin/sh",
                [
                    "-c",
                    script,
                    "sh",
                    fx.outside_file.to_str().unwrap(),
                    &port,
                    mode,
                    seed.path().to_str().unwrap(),
                    private.to_str().unwrap(),
                ],
            )
            .unwrap();
        assert_eq!(
            prepared.backend_kind,
            probe_sandbox(&cfg).diagnostics.backend
        );
        let out = runner.run(&prepared.cli_spec).await.unwrap();
        assert!(out.success(), "{mode}: {}", out.stderr_lossy());
        assert_eq!(
            fs::read_to_string(prepared.paths.temp_dir.join("result")).unwrap(),
            "scratch\n"
        );
        assert_eq!(
            fs::read_to_string(fx.worktree.join("local")).unwrap(),
            "ok\n"
        );
        assert_eq!(
            fs::read_to_string(&fx.outside_file).unwrap(),
            "original-outside-content"
        );
    }
}

#[test]
fn ro_bind_as_validates_paths_and_emits_bwrap_mapping() {
    use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
    use coranto_sandbox::{SandboxBackend, SandboxProbe};

    let fx = TestFixture::new();
    let probe = SandboxProbe {
        backend: Some(SandboxBackend::Bwrap {
            bwrap_bin: PathBuf::from("/opt/custom/bin/bwrap"),
            version: Some("0.9.0".to_owned()),
        }),
        diagnostics: SandboxDiagnosticsDto {
            backend: SandboxBackendKind::Bwrap,
            enforced: true,
            credential_dir_masking: true,
            env_stripping: true,
            bwrap_path: Some("/opt/custom/bin/bwrap".to_owned()),
            bwrap_version: Some("0.9.0".to_owned()),
            bwrap_error: None,
            landlock_abi: None,
            landlock_error: None,
            unavailable_reason: None,
            notes: Vec::new(),
            remediation: Vec::new(),
        },
    };
    let cfg = fx.base_config(BackendPreference::BwrapOnly);
    let mapped_dst = fx.parent_repo.parent().unwrap().join("mapped-primary");
    fs::create_dir_all(&mapped_dst).unwrap();

    // Valid: mapping `worktree_dir` (even when inside `coranto_home/wt/...`) to a non-sensitive dst.
    let prepared = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .read_only_worktree(true)
        .ro_bind_as(&fx.worktree, &mapped_dst)
        .prepare("/bin/true", Vec::<&str>::new())
        .expect("ro_bind_as should allow remapping worktree_dir");
    let args: Vec<&str> = prepared
        .cli_spec
        .args
        .iter()
        .filter_map(|a| a.to_str())
        .collect();
    let canon_wt = fs::canonicalize(&fx.worktree).unwrap();
    assert!(
        args.windows(3).any(|w| {
            w[0] == "--ro-bind"
                && w[1] == canon_wt.to_str().unwrap()
                && w[2] == mapped_dst.to_str().unwrap()
        }),
        "expected remapped --ro-bind in {args:?}"
    );

    // Reject relative destination.
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .ro_bind_as(&fx.worktree, "relative/dst")
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Reject parent traversal.
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .ro_bind_as(&fx.worktree, fx.parent_repo.join("../escape"))
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Reject destination inside coranto_home.
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .ro_bind_as(&fx.worktree, fx.coranto_home.join("hijack"))
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Reject sensitive source directory.
    assert!(SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
        .with_probe(probe)
        .ro_bind_as(fx.home.join(".ssh"), &mapped_dst)
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());
}

#[test]
fn ro_bind_overlay_validates_paths_and_emits_bwrap_sequence() {
    use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
    use coranto_sandbox::{SandboxBackend, SandboxProbe};

    let fx = TestFixture::new();
    let probe = SandboxProbe {
        backend: Some(SandboxBackend::Bwrap {
            bwrap_bin: PathBuf::from("/opt/custom/bin/bwrap"),
            version: Some("0.9.0".to_owned()),
        }),
        diagnostics: SandboxDiagnosticsDto {
            backend: SandboxBackendKind::Bwrap,
            enforced: true,
            credential_dir_masking: true,
            env_stripping: true,
            bwrap_path: Some("/opt/custom/bin/bwrap".to_owned()),
            bwrap_version: Some("0.9.0".to_owned()),
            bwrap_error: None,
            landlock_abi: None,
            landlock_error: None,
            unavailable_reason: None,
            notes: Vec::new(),
            remediation: Vec::new(),
        },
    };
    let cfg = fx.base_config(BackendPreference::BwrapOnly);
    let primary = fx.parent_repo.parent().unwrap().join("overlay-primary");
    let primary_build = primary.join("build");
    let nested_build = primary.join("out").join("cmake-build");
    fs::create_dir_all(&primary_build).unwrap();
    fs::create_dir_all(&nested_build).unwrap();
    fs::create_dir_all(fx.worktree.join("src")).unwrap();
    fs::write(fx.worktree.join("src/main.c"), "int main() {}\n").unwrap();
    fs::write(fx.worktree.join(".env"), "SECRET=1\n").unwrap();
    fs::write(fx.worktree.join("compile_commands.json"), "[]").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", fx.worktree.join("link")).unwrap();

    // Valid overlay: worktree lacks `build/`, so bwrap must use tmpfs + top-level
    // ro-binds + preserved build ro-bind + deferred remount-ro.
    let prepared = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .read_only_worktree(true)
        .ro_bind_overlay(
            &fx.worktree,
            &primary,
            [primary_build.clone()],
            [".env".to_owned(), "compile_commands.json".to_owned()],
        )
        .prepare("/bin/true", Vec::<&str>::new())
        .expect("ro_bind_overlay should succeed");
    let args: Vec<&str> = prepared
        .cli_spec
        .args
        .iter()
        .filter_map(|a| a.to_str())
        .collect();
    let canon_wt = fs::canonicalize(&fx.worktree).unwrap();
    let tmpfs_pos = args
        .windows(2)
        .position(|w| w[0] == "--tmpfs" && w[1] == primary.to_str().unwrap())
        .expect("missing --tmpfs for overlay dst");
    let src_bind_pos = args
        .windows(3)
        .position(|w| {
            w[0] == "--ro-bind"
                && w[1] == canon_wt.join("src").to_str().unwrap()
                && w[2] == primary.join("src").to_str().unwrap()
        })
        .expect("missing top-level src ro-bind");
    let build_bind_pos = args
        .windows(3)
        .position(|w| {
            w[0] == "--ro-bind"
                && w[1] == primary_build.to_str().unwrap()
                && w[2] == primary_build.to_str().unwrap()
        })
        .expect("missing preserved build ro-bind");
    let remount_pos = args
        .windows(2)
        .position(|w| w[0] == "--remount-ro" && w[1] == primary.to_str().unwrap())
        .expect("missing --remount-ro for overlay dst");
    assert!(tmpfs_pos < src_bind_pos);
    assert!(src_bind_pos < build_bind_pos);
    assert!(build_bind_pos < remount_pos);
    assert!(
        !args
            .iter()
            .any(|a| *a == primary.join(".env").to_str().unwrap()),
        "excluded .env must not be mounted"
    );
    assert!(
        !args
            .iter()
            .any(|a| *a == primary.join("compile_commands.json").to_str().unwrap()),
        "excluded compile_commands.json must not be mounted"
    );
    assert!(
        !args
            .iter()
            .any(|a| *a == primary.join("link").to_str().unwrap()),
        "symlinks must not be mounted"
    );

    // Nested preserved directory inside an existing worktree directory (`out/`).
    fs::create_dir_all(fx.worktree.join("out/keep")).unwrap();
    let prepared_nested = SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .read_only_worktree(true)
        .ro_bind_overlay(&fx.worktree, &primary, [nested_build.clone()], [])
        .prepare("/bin/true", Vec::<&str>::new())
        .expect("nested preserved dir should succeed");
    let nested_args: Vec<&str> = prepared_nested
        .cli_spec
        .args
        .iter()
        .filter_map(|a| a.to_str())
        .collect();
    assert!(nested_args.windows(3).any(|w| {
        w[0] == "--ro-bind"
            && w[1] == canon_wt.join("out/keep").to_str().unwrap()
            && w[2] == primary.join("out/keep").to_str().unwrap()
    }));
    assert!(nested_args.windows(3).any(|w| {
        w[0] == "--ro-bind"
            && w[1] == nested_build.to_str().unwrap()
            && w[2] == nested_build.to_str().unwrap()
    }));
    assert!(!nested_args.windows(3).any(|w| {
        w[0] == "--ro-bind"
            && w[1] == canon_wt.join("out").to_str().unwrap()
            && w[2] == primary.join("out").to_str().unwrap()
    }));

    // Reject preserved dir outside dst or equal to dst.
    let outside = fx.parent_repo.parent().unwrap().join("outside-build");
    fs::create_dir_all(&outside).unwrap();
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .ro_bind_overlay(&fx.worktree, &primary, [outside], [])
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .ro_bind_overlay(&fx.worktree, &primary, [primary.clone()], [])
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Reject symlink preserved dir.
    #[cfg(unix)]
    {
        let symlink_build = primary.join("sym-build");
        std::os::unix::fs::symlink(&primary_build, &symlink_build).unwrap();
        assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
            .with_probe(probe.clone())
            .ro_bind_overlay(&fx.worktree, &primary, [symlink_build], [])
            .prepare("/bin/true", Vec::<&str>::new())
            .is_err());
    }

    // Reject invalid excluded name.
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(probe.clone())
        .ro_bind_overlay(&fx.worktree, &primary, [], ["../escape".to_owned()])
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Reject destination overlapping coranto_home.
    let bad_dst = fx.coranto_home.join("hijack");
    fs::create_dir_all(&bad_dst).unwrap();
    assert!(SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
        .with_probe(probe)
        .ro_bind_overlay(&fx.worktree, &bad_dst, [], [])
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn ro_bind_overlay_real_bwrap_reads_remapped_source_and_preserved_build_read_only() {
    let fx = TestFixture::new();
    let probe = probe_sandbox(&fx.base_config(BackendPreference::BwrapOnly));
    if probe.backend.is_none() {
        eprintln!(
            "skipping real bwrap overlay test: {:?}",
            probe.diagnostics.unavailable_reason
        );
        return;
    }

    let primary = fx.parent_repo.parent().unwrap().join("real-primary");
    let primary_build = primary.join("build");
    fs::create_dir_all(&primary_build).unwrap();
    // Worktree has NO `build/` directory (clean checkout / index::publish shape).
    assert!(!fx.worktree.join("build").exists());
    fs::write(fx.worktree.join("src.c"), "FROM_WORKTREE\n").unwrap();
    fs::write(fx.worktree.join("secret.env"), "NO_LEAK\n").unwrap();
    fs::write(primary.join("src.c"), "FROM_PRIMARY\n").unwrap();
    fs::write(primary.join("host_only.txt"), "HOST_ONLY\n").unwrap();
    fs::write(primary_build.join("generated.h"), "GENERATED_HEADER\n").unwrap();

    let script = format!(
        "set -e; \
         test \"$(cat '{p}/src.c')\" = 'FROM_WORKTREE'; \
         test \"$(cat '{p}/build/generated.h')\" = 'GENERATED_HEADER'; \
         ! test -e '{p}/host_only.txt'; \
         ! test -e '{p}/secret.env'; \
         ! touch '{p}/evil.txt' 2>/dev/null; \
         ! touch '{p}/build/evil.txt' 2>/dev/null",
        p = primary.display()
    );
    let prepared = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .with_probe(probe)
    .read_only_worktree(true)
    .ro_bind_overlay(
        &fx.worktree,
        &primary,
        [primary_build],
        ["secret.env".to_owned()],
    )
    .prepare("/bin/sh", ["-c", &script])
    .expect("prepare real bwrap overlay");

    let output = coranto_cli::CliRunner::new()
        .run(&prepared.cli_spec)
        .await
        .expect("run real bwrap overlay");
    assert!(
        output.exit_code == Some(0),
        "real bwrap overlay check failed: exit_code={:?} signal={:?} stdout={} stderr={}",
        output.exit_code,
        output.signal,
        output.stdout_lossy(),
        output.stderr_lossy()
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn minimal_ro_root_real_bwrap_hides_host_and_excluded_dotenv() {
    let fx = TestFixture::new();
    let probe = probe_sandbox(&fx.base_config(BackendPreference::BwrapOnly));
    if probe.backend.is_none() {
        eprintln!(
            "skipping real bwrap minimal_ro_root test: {:?}",
            probe.diagnostics.unavailable_reason
        );
        return;
    }

    let host_secret = fx.home.join("host_secret.txt");
    fs::write(&host_secret, "HOST_SECRET=leak\n").unwrap();
    let wt_build = fx.worktree.join("build");
    fs::create_dir_all(&wt_build).unwrap();
    fs::write(fx.worktree.join("main.c"), "OK_MAIN\n").unwrap();
    fs::write(fx.worktree.join(".env"), "SMTP_PASSWORD=top-secret\n").unwrap();
    fs::write(wt_build.join("generated.h"), "OK_GEN\n").unwrap();

    let script = format!(
        "set -e; \
         test \"$(cat '{wt}/main.c')\" = 'OK_MAIN'; \
         test \"$(cat '{wt}/build/generated.h')\" = 'OK_GEN'; \
         ! test -e '{wt}/.env'; \
         ! test -e '{host}'",
        wt = fx.worktree.display(),
        host = host_secret.display(),
    );
    let prepared = SandboxSpec::new(
        fx.base_config(BackendPreference::BwrapOnly),
        &fx.wt_root,
        &fx.worktree,
    )
    .with_probe(probe)
    .read_only_worktree(true)
    .minimal_ro_root(true)
    .worktree_excluded_names([".env".to_owned()])
    .prepare("/bin/sh", ["-c", &script])
    .expect("prepare minimal_ro_root bwrap");

    let args: Vec<&str> = prepared
        .cli_spec
        .args
        .iter()
        .filter_map(|a| a.to_str())
        .collect();
    assert!(
        !args
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1] == "/" && w[2] == "/"),
        "minimal_ro_root must never emit --ro-bind / /"
    );

    let output = coranto_cli::CliRunner::new()
        .run(&prepared.cli_spec)
        .await
        .expect("run minimal_ro_root bwrap");
    assert!(
        output.exit_code == Some(0),
        "minimal_ro_root real bwrap check failed: exit_code={:?} signal={:?} stdout={} stderr={}",
        output.exit_code,
        output.signal,
        output.stdout_lossy(),
        output.stderr_lossy()
    );
}

#[test]
fn non_bwrap_backend_fails_closed_on_cross_path_remapping() {
    use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
    use coranto_sandbox::{SandboxBackend, SandboxProbe};

    let fx = TestFixture::new();
    let helper = fx.parent_repo.join("coranto-landlock-exec");
    fs::write(&helper, "#!/bin/sh\n").unwrap();
    let landlock_probe = SandboxProbe {
        backend: Some(SandboxBackend::Landlock {
            abi_version: 3,
            helper_bin: helper,
        }),
        diagnostics: SandboxDiagnosticsDto {
            backend: SandboxBackendKind::Landlock,
            enforced: true,
            credential_dir_masking: false,
            env_stripping: true,
            bwrap_path: None,
            bwrap_version: None,
            bwrap_error: None,
            landlock_abi: Some(3),
            landlock_error: None,
            unavailable_reason: None,
            notes: Vec::new(),
            remediation: Vec::new(),
        },
    };
    let cfg = fx.base_config(BackendPreference::LandlockOnly);
    let mapped_dst = fx.parent_repo.parent().unwrap().join("remapped-dst");
    fs::create_dir_all(&mapped_dst).unwrap();

    // Cross-path ro_bind_as must fail closed on Landlock.
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(landlock_probe.clone())
        .read_only_worktree(true)
        .ro_bind_as(&fx.worktree, &mapped_dst)
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Cross-path ro_bind_overlay must fail closed on Landlock.
    assert!(SandboxSpec::new(cfg.clone(), &fx.wt_root, &fx.worktree)
        .with_probe(landlock_probe.clone())
        .read_only_worktree(true)
        .ro_bind_overlay(&fx.worktree, &mapped_dst, [], [])
        .prepare("/bin/true", Vec::<&str>::new())
        .is_err());

    // Same-path filtering without remapping is permitted on Landlock.
    let prepared = SandboxSpec::new(cfg, &fx.wt_root, &fx.worktree)
        .with_probe(landlock_probe)
        .read_only_worktree(true)
        .minimal_ro_root(true)
        .worktree_excluded_names([".env".to_owned()])
        .prepare("/bin/true", Vec::<&str>::new())
        .expect("same-path filtering should succeed on Landlock");
    let args: Vec<&str> = prepared
        .cli_spec
        .args
        .iter()
        .filter_map(|a| a.to_str())
        .collect();
    assert!(args.contains(&"--minimal-ro-root"));
    assert!(args.windows(2).any(|w| w == ["--wt-exclude", ".env"]));
}
