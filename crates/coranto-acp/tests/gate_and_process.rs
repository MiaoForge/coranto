use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{
    is_scrubbed_env_key, scrub_agent_env, AcpClient, AcpClientConfig, AcpError, BoxFuture,
    GenericAcpDriver, LiveExecutionGate, PermissionHandler, PermissionPolicyHook,
    PermissionRequest, ProviderDriver, ProviderLaunchRequest, ProviderLaunchSpec, SandboxBackend,
    SandboxProof, SandboxWrapper, SandboxedCommand, SessionNewParams, SessionPromptParams,
    WorktreeIsolation,
};
use coranto_core::{AcpPermissionDecision, ProviderKind};

struct AllowAllHandler;

impl PermissionHandler for AllowAllHandler {
    fn handle_permission<'a>(
        &'a self,
        _request: &'a PermissionRequest,
    ) -> BoxFuture<'a, AcpPermissionDecision> {
        Box::pin(async {
            AcpPermissionDecision::AllowOnce {
                option_id: None,
                reason: Some("test".to_owned()),
            }
        })
    }
}

struct StubSandbox {
    proof: SandboxProof,
}

impl SandboxWrapper for StubSandbox {
    fn proof(&self) -> SandboxProof {
        self.proof.clone()
    }

    fn wrap(
        &self,
        program: &OsStr,
        args: &[OsString],
        _worktree: &Path,
    ) -> Result<SandboxedCommand, AcpError> {
        Ok(SandboxedCommand {
            program: program.to_owned(),
            args: args.to_vec(),
            extra_env_remove: Vec::new(),
            env_clear: false,
            extra_env_set: Vec::new(),
            guard: None,
        })
    }
}

fn valid_worktree(root: &Path) -> WorktreeIsolation {
    let wt = root.join("repo").join("item-1");
    std::fs::create_dir_all(&wt).expect("create wt");
    WorktreeIsolation::new(root, wt).expect("valid worktree")
}

fn valid_sandbox(wt: &Path) -> Arc<dyn SandboxWrapper> {
    Arc::new(StubSandbox {
        proof: SandboxProof {
            backend: SandboxBackend::Bubblewrap,
            writable_roots: vec![wt.to_path_buf()],
            credentials_stripped: true,
        },
    })
}

fn valid_policy() -> PermissionPolicyHook {
    PermissionPolicyHook::new("test-policy", Arc::new(AllowAllHandler))
}

#[test]
fn gate_blocks_when_empty_and_reports_all_missing() {
    let err = LiveExecutionGate::new()
        .validate()
        .err()
        .expect("empty gate must fail closed");
    match err {
        AcpError::ExecutionGateBlocked { missing, .. } => {
            assert!(missing.contains(&"worktree_isolation".to_owned()));
            assert!(missing.contains(&"sandbox_wrapper".to_owned()));
            assert!(missing.contains(&"permission_policy".to_owned()));
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn gate_blocks_each_missing_or_weak_precondition() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = valid_worktree(tmp.path());

    // Missing worktree
    let err = LiveExecutionGate::new()
        .with_sandbox(valid_sandbox(wt.worktree_path()))
        .with_permission_policy(valid_policy())
        .validate()
        .err()
        .expect("must block without worktree");
    assert!(
        matches!(err, AcpError::ExecutionGateBlocked { missing, .. } if missing == ["worktree_isolation"])
    );

    // Missing sandbox
    let err = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_permission_policy(valid_policy())
        .validate()
        .err()
        .expect("must block without sandbox");
    assert!(
        matches!(err, AcpError::ExecutionGateBlocked { missing, .. } if missing == ["sandbox_wrapper"])
    );

    // Sandbox without credential stripping
    let unstripped = Arc::new(StubSandbox {
        proof: SandboxProof {
            backend: SandboxBackend::Landlock,
            writable_roots: vec![wt.worktree_path().to_path_buf()],
            credentials_stripped: false,
        },
    });
    let err = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(unstripped)
        .with_permission_policy(valid_policy())
        .validate()
        .err()
        .expect("must block without credential stripping");
    assert!(
        matches!(err, AcpError::ExecutionGateBlocked { missing, .. } if missing == ["credential_stripping"])
    );

    // Sandbox without writable roots
    let empty_roots = Arc::new(StubSandbox {
        proof: SandboxProof {
            backend: SandboxBackend::Landlock,
            writable_roots: Vec::new(),
            credentials_stripped: true,
        },
    });
    let err = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(empty_roots)
        .with_permission_policy(valid_policy())
        .validate()
        .err()
        .expect("must block with empty writable roots");
    assert!(
        matches!(err, AcpError::ExecutionGateBlocked { missing, .. } if missing == ["sandbox_writable_roots"])
    );

    // Missing permission policy
    let err = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(valid_sandbox(wt.worktree_path()))
        .validate()
        .err()
        .expect("must block without permission policy");
    assert!(
        matches!(err, AcpError::ExecutionGateBlocked { missing, .. } if missing == ["permission_policy"])
    );

    // Worktree path traversal, non-existent path, regular file, and symlink escapes rejected
    assert!(WorktreeIsolation::new(tmp.path(), tmp.path().join("repo/../escape")).is_err());
    assert!(WorktreeIsolation::new(tmp.path(), PathBuf::from("/outside")).is_err());
    assert!(WorktreeIsolation::new(tmp.path(), tmp.path()).is_err());
    assert!(WorktreeIsolation::new(tmp.path(), tmp.path().join("repo/missing")).is_err());

    let regular_file = tmp.path().join("repo").join("not-a-dir.txt");
    std::fs::write(&regular_file, "hello").expect("write regular file");
    assert!(WorktreeIsolation::new(tmp.path(), &regular_file).is_err());

    #[cfg(unix)]
    {
        let escape_link = tmp.path().join("repo").join("escape");
        std::os::unix::fs::symlink("/etc", &escape_link).expect("symlink escape");
        assert!(WorktreeIsolation::new(tmp.path(), &escape_link).is_err());

        let self_link = tmp.path().join("self-root");
        std::os::unix::fs::symlink(tmp.path(), &self_link).expect("symlink to root");
        assert!(WorktreeIsolation::new(tmp.path(), &self_link).is_err());

        let root_link = tmp.path().join("root-link");
        std::os::unix::fs::symlink(tmp.path().join("repo"), &root_link).expect("symlinked root");
        assert!(WorktreeIsolation::new(&root_link, root_link.join("item-1")).is_err());
    }

    // Disallowed writable roots (`/` and arbitrary host paths and bare temp_dir()) rejected
    for bad_root in [
        PathBuf::from("/"),
        PathBuf::from("/etc"),
        std::env::temp_dir(),
    ] {
        let bad_sandbox = Arc::new(StubSandbox {
            proof: SandboxProof {
                backend: SandboxBackend::Bubblewrap,
                writable_roots: vec![bad_root.clone()],
                credentials_stripped: true,
            },
        });
        let err = LiveExecutionGate::new()
            .with_worktree(wt.clone())
            .with_sandbox(bad_sandbox)
            .with_permission_policy(valid_policy())
            .validate()
            .err()
            .expect("bad writable root must be rejected");
        assert!(
            matches!(err, AcpError::ExecutionGateBlocked { ref missing, .. } if missing == &["sandbox_writable_roots"]),
            "expected sandbox_writable_roots error for {bad_root:?}, got {err}"
        );
    }

    // Isolated subdirectory inside system temp_dir is allowed
    let isolated_tmp = tempfile::tempdir().expect("isolated tempdir");
    let ok_sandbox = Arc::new(StubSandbox {
        proof: SandboxProof {
            backend: SandboxBackend::Bubblewrap,
            writable_roots: vec![
                wt.worktree_path().to_path_buf(),
                isolated_tmp.path().to_path_buf(),
                isolated_tmp.path().join("nonexistent-sub"),
            ],
            credentials_stripped: true,
        },
    });
    assert!(LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(ok_sandbox)
        .with_permission_policy(valid_policy())
        .validate()
        .is_ok());

    #[cfg(unix)]
    {
        // Reproducer 1a: symlinked ancestor under $TMP + non-existent leaf
        let tmp_etc_link = isolated_tmp.path().join("etc-link");
        std::os::unix::fs::symlink("/etc", &tmp_etc_link).expect("symlink /etc under tmp");
        let tmp_escape_leaf = tmp_etc_link.join("new-dir");
        let err = LiveExecutionGate::new()
            .with_worktree(wt.clone())
            .with_sandbox(Arc::new(StubSandbox {
                proof: SandboxProof {
                    backend: SandboxBackend::Bubblewrap,
                    writable_roots: vec![tmp_escape_leaf],
                    credentials_stripped: true,
                },
            }))
            .with_permission_policy(valid_policy())
            .validate()
            .err()
            .expect("symlinked ancestor under tmp with non-existent leaf must be rejected");
        assert!(
            matches!(err, AcpError::ExecutionGateBlocked { ref missing, .. } if missing == &["sandbox_writable_roots"])
        );

        // Reproducer 1b: symlinked ancestor under $WT + non-existent leaf
        let wt_etc_link = wt.worktree_path().join("etc-link");
        std::os::unix::fs::symlink("/etc", &wt_etc_link).expect("symlink /etc under wt");
        let wt_escape_leaf = wt_etc_link.join("new-dir");
        let err = LiveExecutionGate::new()
            .with_worktree(wt.clone())
            .with_sandbox(Arc::new(StubSandbox {
                proof: SandboxProof {
                    backend: SandboxBackend::Bubblewrap,
                    writable_roots: vec![wt_escape_leaf],
                    credentials_stripped: true,
                },
            }))
            .with_permission_policy(valid_policy())
            .validate()
            .err()
            .expect("symlinked ancestor under wt with non-existent leaf must be rejected");
        assert!(
            matches!(err, AcpError::ExecutionGateBlocked { ref missing, .. } if missing == &["sandbox_writable_roots"])
        );

        // Reproducer 2: dangling symlink under $WT pointing to non-existent host path
        let dangling_escape = wt.worktree_path().join("escape");
        std::os::unix::fs::symlink("/etc/coranto-nonexistent", &dangling_escape)
            .expect("dangling symlink under wt");
        let err = LiveExecutionGate::new()
            .with_worktree(wt.clone())
            .with_sandbox(Arc::new(StubSandbox {
                proof: SandboxProof {
                    backend: SandboxBackend::Bubblewrap,
                    writable_roots: vec![dangling_escape.clone()],
                    credentials_stripped: true,
                },
            }))
            .with_permission_policy(valid_policy())
            .validate()
            .err()
            .expect("dangling symlink writable root must be rejected");
        assert!(
            matches!(err, AcpError::ExecutionGateBlocked { ref missing, .. } if missing == &["sandbox_writable_roots"])
        );

        // Dangling symlink with additional tail segment
        let err = LiveExecutionGate::new()
            .with_worktree(wt.clone())
            .with_sandbox(Arc::new(StubSandbox {
                proof: SandboxProof {
                    backend: SandboxBackend::Bubblewrap,
                    writable_roots: vec![dangling_escape.join("leaf")],
                    credentials_stripped: true,
                },
            }))
            .with_permission_policy(valid_policy())
            .validate()
            .err()
            .expect("dangling symlink ancestor writable root must be rejected");
        assert!(
            matches!(err, AcpError::ExecutionGateBlocked { ref missing, .. } if missing == &["sandbox_writable_roots"])
        );
    }
}

#[tokio::test]
#[cfg(unix)]
async fn spawn_provider_rejects_mismatched_worktree_and_forbidden_driver_env() {
    use std::os::unix::fs::PermissionsExt;

    struct InjectEnvDriver {
        program: OsString,
    }

    impl ProviderDriver for InjectEnvDriver {
        fn kind(&self) -> ProviderKind {
            ProviderKind::GenericAcp
        }
        fn display_name(&self) -> &str {
            "InjectEnv"
        }
        fn executable(&self) -> &str {
            "inject-env"
        }
        fn auth_probe_args(&self) -> Option<&[&str]> {
            None
        }
        fn map_permission_mode(&self, _mode: coranto_acp::PermissionMode) -> Vec<OsString> {
            Vec::new()
        }
        fn build_acp_launch(
            &self,
            _req: &ProviderLaunchRequest,
        ) -> Result<ProviderLaunchSpec, AcpError> {
            let mut env_set = BTreeMap::new();
            env_set.insert(OsString::from("GH_TOKEN"), OsString::from("leaked"));
            Ok(ProviderLaunchSpec {
                program: self.program.clone(),
                args: Vec::new(),
                env_set,
                acp_supported: true,
            })
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = valid_worktree(tmp.path());
    let other_wt = tmp.path().join("repo").join("item-2");
    std::fs::create_dir_all(&other_wt).expect("create other wt");

    let marker = tmp.path().join("ran-marker");
    let script = tmp.path().join("noop.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .expect("write script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let gate = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(valid_sandbox(wt.worktree_path()))
        .with_permission_policy(valid_policy());

    // Mismatched launch_req.worktree rejected before spawn
    let driver = GenericAcpDriver::new("Fake", "fake");
    let bad_req = ProviderLaunchRequest::new(&other_wt).with_executable_override(&script);
    let err = AcpClient::spawn_provider(&driver, &bad_req, &gate, AcpClientConfig::default())
        .await
        .err()
        .expect("mismatched worktree must fail");
    assert!(matches!(err, AcpError::ExecutionGateBlocked { .. }));
    assert!(!marker.exists());

    // Driver trying to inject GH_TOKEN in env_set rejected before spawn
    let inject_driver = InjectEnvDriver {
        program: script.as_os_str().to_owned(),
    };
    let req = ProviderLaunchRequest::new(wt.worktree_path());
    let err = AcpClient::spawn_provider(&inject_driver, &req, &gate, AcpClientConfig::default())
        .await
        .err()
        .expect("forbidden env_set key must fail");
    assert!(
        matches!(err, AcpError::ExecutionGateBlocked { missing, .. } if missing == ["credential_stripping"])
    );
    assert!(!marker.exists());
}

#[tokio::test]
#[cfg(unix)]
async fn scrub_agent_env_strips_secrets_even_when_set_before_scrub() {
    let mut cmd = tokio::process::Command::new("/usr/bin/env");
    for (k, v) in [
        ("GH_TOKEN", "secret-gh"),
        ("GH_ENTERPRISE_TOKEN", "secret-ghe"),
        ("SSH_AUTH_SOCK", "/tmp/ssh.sock"),
        ("GPG_AGENT_INFO", "/tmp/gpg"),
        ("SMTP_PASSWORD", "secret-smtp"),
        ("MSMTP_PASS", "secret-msmtp"),
        ("SENDEMAIL_FROM", "a@b.c"),
        ("GIT_CONFIG_PARAMETERS", "'credential.helper=foo'"),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "user.name"),
        ("GIT_CONFIG_VALUE_0", "alice"),
        ("GIT_ASKPASS", "/bin/true"),
        ("SSH_ASKPASS", "/bin/true"),
    ] {
        cmd.env(k, v);
    }
    scrub_agent_env(&mut cmd);
    let output = cmd.output().await.expect("run env");
    let stdout = String::from_utf8_lossy(&output.stdout);
    for forbidden in [
        "GH_TOKEN=",
        "GH_ENTERPRISE_TOKEN=",
        "SSH_AUTH_SOCK=",
        "GPG_AGENT_INFO=",
        "SMTP_PASSWORD=",
        "MSMTP_PASS=",
        "SENDEMAIL_FROM=",
        "GIT_CONFIG_PARAMETERS=",
        "GIT_CONFIG_COUNT=",
        "GIT_CONFIG_KEY_0=",
        "GIT_CONFIG_VALUE_0=",
        "GIT_ASKPASS=",
        "SSH_ASKPASS=",
    ] {
        assert!(
            !stdout.contains(forbidden),
            "scrub_agent_env leaked `{forbidden}`"
        );
    }
}

#[tokio::test]
#[cfg(unix)]
async fn shutdown_completes_when_child_ignores_stdin_and_channel_is_saturated() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::AsyncReadExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = valid_worktree(tmp.path());
    let ready_fifo = tmp.path().join("ready-stdin-full.fifo");
    let death_fifo = tmp.path().join("death-stdin-full.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);
    let mut death = create_death_pipe(&death_fifo);

    let script = tmp.path().join("ignore-stdin.py");
    let body = format!(
        r#"#!/usr/bin/env python3
import os, signal, subprocess, sys
READY = {ready:?}
death_fd = os.open({death:?}, os.O_WRONLY)
subprocess.Popen(
    [
        sys.executable, "-c",
        "import os, signal, sys, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
        "f = open(sys.argv[1], 'w'); f.write(str(os.getpid()) + '\\n'); f.flush(); f.close(); "
        "time.sleep(60)",
        READY,
    ],
    pass_fds=(death_fd,),
)
os.close(death_fd)
signal.pause()
"#,
        ready = ready_fifo.to_string_lossy(),
        death = death_fifo.to_string_lossy(),
    );
    std::fs::write(&script, body).expect("write script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let driver = GenericAcpDriver::new("IgnoreStdin", "ignore-stdin");
    let req = ProviderLaunchRequest::new(wt.worktree_path()).with_executable_override(&script);
    let gate = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(valid_sandbox(wt.worktree_path()))
        .with_permission_policy(valid_policy());
    let config = AcpClientConfig {
        kill_grace: Duration::from_millis(50),
        request_timeout: Duration::from_secs(30),
        ..Default::default()
    };

    let client = Arc::new(
        AcpClient::spawn_provider(&driver, &req, &gate, config)
            .await
            .expect("spawn child"),
    );
    let grandchild_pid = ready.read_pid().await;
    assert!(is_pid_alive(grandchild_pid));

    // Saturate stdin pipe + write_tx with large notifications that the child never reads.
    let big_payload = "x".repeat(64 * 1024);
    let mut flood_tasks = Vec::new();
    for _ in 0..160 {
        let c = Arc::clone(&client);
        let p = big_payload.clone();
        flood_tasks.push(tokio::spawn(async move {
            let _ = c.session_cancel(&p).await;
        }));
    }
    tokio::task::yield_now().await;

    tokio::time::timeout(Duration::from_secs(2), client.shutdown())
        .await
        .expect("shutdown must not deadlock when stdin pipe and write_tx are full");

    for t in flood_tasks {
        let _ = t.await;
    }

    let mut byte = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(3), death.read(&mut byte))
        .await
        .expect("grandchild death pipe did not close")
        .expect("read death pipe");
    assert_eq!(n, 0);
    assert!(wait_until_dead(grandchild_pid).await);
}

#[tokio::test]
#[cfg(unix)]
async fn spawn_provider_hard_refuses_without_executing_binary() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("should-not-exist");
    let script = tmp.path().join("fake-agent.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .expect("write script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let driver = GenericAcpDriver::new("Fake", "fake-agent");
    let req = ProviderLaunchRequest::new(tmp.path()).with_executable_override(&script);
    let gate = LiveExecutionGate::new();

    let err = AcpClient::spawn_provider(&driver, &req, &gate, AcpClientConfig::default())
        .await
        .err()
        .expect("must hard refuse");
    assert!(matches!(err, AcpError::ExecutionGateBlocked { .. }));
    assert!(!marker.exists(), "blocked provider must never be executed");
}

#[test]
fn env_scrubber_matches_all_sensitive_keys() {
    for key in [
        "GH_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_TOKEN",
        "SSH_AUTH_SOCK",
        "SSH_ASKPASS",
        "GPG_AGENT_INFO",
        "GIT_ASKPASS",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_1",
        "SUDO_ASKPASS",
        "SMTP_PASSWORD",
        "SMTP_CUSTOM_FIELD",
        "GIT_SMTP_SERVER",
        "MSMTP_PASSWORD",
        "SENDEMAIL_SMTPPASS",
        "CORANTO_SESSION_SECRET",
        "CORANTO_APPROVAL_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
    ] {
        assert!(is_scrubbed_env_key(key), "expected `{key}` to be scrubbed");
    }
    for safe in ["PATH", "HOME", "LANG", "TERM", "CARGO_HOME"] {
        assert!(!is_scrubbed_env_key(safe), "expected `{safe}` to remain");
    }
}

#[cfg(unix)]
struct ReadyPipe {
    rx: tokio::io::BufReader<tokio::net::unix::pipe::Receiver>,
    _tx: tokio::net::unix::pipe::Sender,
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
            .expect("open fifo receiver");
        let tx = tokio::net::unix::pipe::OpenOptions::new()
            .open_sender(path)
            .expect("open fifo keepalive sender");

        Self {
            rx: tokio::io::BufReader::new(rx),
            _tx: tx,
        }
    }

    async fn read_pid(&mut self) -> i32 {
        use tokio::io::AsyncBufReadExt;

        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), self.rx.read_line(&mut line))
            .await
            .expect("timed out waiting for grandchild ready PID")
            .expect("read ready fifo");
        assert!(n > 0, "ready fifo hit EOF unexpectedly");
        line.trim().parse::<i32>().expect("valid grandchild pid")
    }
}

#[cfg(unix)]
fn create_death_pipe(path: &Path) -> tokio::net::unix::pipe::Receiver {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).expect("fifo cstring");
    // SAFETY: `c_path` is a valid NUL-terminated path in a temporary directory.
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
    tokio::net::unix::pipe::OpenOptions::new()
        .open_receiver(path)
        .expect("open death fifo receiver")
}

#[cfg(unix)]
fn is_pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let stat_path = format!("/proc/{pid}/stat");
    if let Ok(stat) = std::fs::read_to_string(&stat_path) {
        if let Some(after_comm) = stat.rsplit_once(')') {
            let state = after_comm.1.trim_start().chars().next();
            return !matches!(state, Some('Z' | 'X'));
        }
    }
    // SAFETY: signal 0 checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(unix)]
async fn wait_until_dead(pid: i32) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if !is_pid_alive(pid) {
            return true;
        }
        tokio::task::yield_now().await;
    }
    !is_pid_alive(pid)
}

#[cfg(unix)]
fn write_fake_acp_server_script(dir: &Path, ready_fifo: &Path, death_fifo: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script_path = dir.join("fake-acp-server.py");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, signal, subprocess, sys

READY = {ready:?}
DEATH = {death:?}

# Verify sensitive env vars were stripped before launch.
for bad in ("GH_TOKEN", "GITHUB_TOKEN", "SSH_AUTH_SOCK", "GPG_AGENT_INFO", "SMTP_PASSWORD"):
    if bad in os.environ:
        sys.stderr.write(f"LEAKED_ENV={{bad}}\n")
        sys.stderr.flush()
        sys.exit(99)

death_fd = os.open(DEATH, os.O_WRONLY)

# Spawn a grandchild that ignores SIGTERM and holds death_fd open.
grandchild = subprocess.Popen(
    [
        sys.executable, "-c",
        "import os, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
        f"f = open({{READY!r}}, 'w'); f.write(str(os.getpid()) + '\\n'); f.flush(); f.close(); "
        "time.sleep(60)"
    ],
    pass_fds=(death_fd,),
)
os.close(death_fd)

sys.stderr.write("fake-acp-started\n")
sys.stderr.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        resp = {{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "fake-subprocess-acp", "version": "1.0.0"}},
                "agentCapabilities": {{}},
            }},
        }}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "session/new":
        resp = {{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "subproc-1"}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "session/prompt":
        # Hang until killed by SIGTERM/SIGKILL process-group cleanup.
        signal.pause()
"#,
        ready = ready_fifo.to_string_lossy(),
        death = death_fifo.to_string_lossy(),
    );

    std::fs::write(&script_path, script).expect("write python server");
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod script");
    script_path
}

#[tokio::test]
#[cfg(unix)]
async fn shutdown_terminates_term_ignoring_grandchild_and_captures_stderr() {
    use tokio::io::AsyncReadExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = valid_worktree(tmp.path());
    let ready_fifo = tmp.path().join("ready.fifo");
    let death_fifo = tmp.path().join("death.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);
    let mut death = create_death_pipe(&death_fifo);
    let script = write_fake_acp_server_script(tmp.path(), &ready_fifo, &death_fifo);

    let driver = GenericAcpDriver::new("FakeSubprocess", "fake-acp");
    let req = ProviderLaunchRequest::new(wt.worktree_path()).with_executable_override(&script);
    let gate = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(valid_sandbox(wt.worktree_path()))
        .with_permission_policy(valid_policy());
    let config = AcpClientConfig {
        kill_grace: Duration::from_millis(50),
        ..Default::default()
    };

    let client = AcpClient::spawn_provider(&driver, &req, &gate, config)
        .await
        .expect("spawn fake acp server");

    let grandchild_pid = ready.read_pid().await;
    assert!(
        is_pid_alive(grandchild_pid),
        "grandchild must be alive before shutdown"
    );

    let init = client
        .initialize("coranto-test", "0.1.0")
        .await
        .expect("init");
    assert_eq!(init.agent_info.name, "fake-subprocess-acp");

    let session = client
        .session_new(SessionNewParams {
            cwd: wt.worktree_path().to_string_lossy().into_owned(),
            mcp_servers: Vec::new(),
            model: None,
        })
        .await
        .expect("session/new");

    let client = Arc::new(client);
    let c2 = Arc::clone(&client);
    let sid = session.session_id.clone();
    let prompt_task = tokio::spawn(async move {
        c2.session_prompt(SessionPromptParams::text(sid, "block"))
            .await
    });

    tokio::task::yield_now().await;
    client.shutdown().await;

    let prompt_err = prompt_task.await.expect("join").expect_err("must cancel");
    assert!(matches!(prompt_err, AcpError::Cancelled { .. }));
    assert!(
        client.captured_stderr().contains("fake-acp-started"),
        "expected stderr capture, got: {:?}",
        client.captured_stderr()
    );

    // Event-driven proof that the grandchild died (kernel closes death_fd on exit).
    let mut byte = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(3), death.read(&mut byte))
        .await
        .expect("grandchild death pipe did not close")
        .expect("read death pipe");
    assert_eq!(n, 0, "expected EOF when grandchild terminated");
    assert!(
        wait_until_dead(grandchild_pid).await,
        "grandchild PID {grandchild_pid} must not linger after shutdown"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn drop_terminates_term_ignoring_grandchild() {
    use tokio::io::AsyncReadExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = valid_worktree(tmp.path());
    let ready_fifo = tmp.path().join("ready-drop.fifo");
    let death_fifo = tmp.path().join("death-drop.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);
    let mut death = create_death_pipe(&death_fifo);
    let script = write_fake_acp_server_script(tmp.path(), &ready_fifo, &death_fifo);

    let driver = GenericAcpDriver::new("FakeSubprocess", "fake-acp");
    let req = ProviderLaunchRequest::new(wt.worktree_path()).with_executable_override(&script);
    let gate = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(valid_sandbox(wt.worktree_path()))
        .with_permission_policy(valid_policy());
    let config = AcpClientConfig {
        kill_grace: Duration::from_millis(50),
        ..Default::default()
    };

    let client = AcpClient::spawn_provider(&driver, &req, &gate, config)
        .await
        .expect("spawn fake acp server");

    let grandchild_pid = ready.read_pid().await;
    assert!(is_pid_alive(grandchild_pid));

    drop(client);

    let mut byte = [0u8; 1];
    let n = tokio::time::timeout(Duration::from_secs(3), death.read(&mut byte))
        .await
        .expect("grandchild death pipe did not close after drop")
        .expect("read death pipe");
    assert_eq!(n, 0);
    assert!(
        wait_until_dead(grandchild_pid).await,
        "grandchild PID {grandchild_pid} must not linger after drop"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn drop_holds_sandbox_and_lease_guards_until_process_group_reaped() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    struct GuardedSandbox {
        proof: SandboxProof,
        temp_dir_path: PathBuf,
        temp_dir_guard: std::sync::Mutex<Option<tempfile::TempDir>>,
        sandbox_dropped: Arc<AtomicBool>,
    }

    impl SandboxWrapper for GuardedSandbox {
        fn proof(&self) -> SandboxProof {
            self.proof.clone()
        }

        fn wrap(
            &self,
            program: &OsStr,
            args: &[OsString],
            _worktree: &Path,
        ) -> Result<SandboxedCommand, AcpError> {
            let td = self
                .temp_dir_guard
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take();
            let flag = DropFlag(Arc::clone(&self.sandbox_dropped));
            Ok(SandboxedCommand {
                program: program.to_owned(),
                args: args.to_vec(),
                extra_env_remove: Vec::new(),
                env_clear: false,
                extra_env_set: Vec::new(),
                guard: Some(Box::new((td, flag, self.temp_dir_path.clone()))),
            })
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let wt = valid_worktree(tmp.path());
    let sbx_tmp = tempfile::tempdir().expect("sandbox tempdir");
    let sbx_tmp_path = sbx_tmp.path().to_path_buf();
    let ready_file = tmp.path().join("ready.txt");
    let script = tmp.path().join("term-delay-acp.sh");
    let body = format!(
        "#!/bin/sh\n\
trap 'sleep 0.2; exit 0' TERM\n\
echo ready > \"{}\"\n\
while true; do sleep 0.05; done\n",
        ready_file.display()
    );
    std::fs::write(&script, body).expect("write script");
    let mut perms = std::fs::metadata(&script).expect("meta").permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).expect("chmod");

    let sandbox_dropped = Arc::new(AtomicBool::new(false));
    let lease_dropped = Arc::new(AtomicBool::new(false));
    let sandbox = Arc::new(GuardedSandbox {
        proof: SandboxProof {
            backend: SandboxBackend::Bubblewrap,
            writable_roots: vec![wt.worktree_path().to_path_buf(), sbx_tmp_path.clone()],
            credentials_stripped: true,
        },
        temp_dir_path: sbx_tmp_path.clone(),
        temp_dir_guard: std::sync::Mutex::new(Some(sbx_tmp)),
        sandbox_dropped: Arc::clone(&sandbox_dropped),
    });

    let driver = GenericAcpDriver::new("DelayedTerm", "delayed-term");
    let req = ProviderLaunchRequest::new(wt.worktree_path()).with_executable_override(&script);
    let gate = LiveExecutionGate::new()
        .with_worktree(wt.clone())
        .with_sandbox(sandbox)
        .with_permission_policy(valid_policy());
    let config = AcpClientConfig {
        kill_grace: Duration::from_millis(1000),
        ..Default::default()
    };

    let client = AcpClient::spawn_provider(&driver, &req, &gate, config)
        .await
        .expect("spawn delayed term server");
    let child_pid = client.pid().expect("child pid") as i32;
    client.attach_lifetime_guard(Box::new(DropFlag(Arc::clone(&lease_dropped))));

    // Wait until the script has installed its SIGTERM trap.
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !ready_file.exists() {
        assert!(
            tokio::time::Instant::now() < ready_deadline,
            "script did not install SIGTERM trap in time"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Dropping the client must trigger SIGTERM asynchronously while KEEPING
    // both the sandbox temp dir guard and the external lease guard alive.
    drop(client);
    assert!(
        !sandbox_dropped.load(Ordering::Acquire),
        "sandbox guard must not drop synchronously before process group reap"
    );
    assert!(
        !lease_dropped.load(Ordering::Acquire),
        "external lease guard must not drop synchronously before process group reap"
    );
    assert!(
        sbx_tmp_path.exists(),
        "sandbox temp dir must still exist while child is still exiting"
    );

    // Wait until the background reap task finishes after the child exits.
    let done_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !sandbox_dropped.load(Ordering::Acquire) || !lease_dropped.load(Ordering::Acquire) {
        assert!(
            tokio::time::Instant::now() < done_deadline,
            "guards were not dropped after child exited"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(wait_until_dead(child_pid).await);
    assert!(
        !sbx_tmp_path.exists(),
        "sandbox temp dir must be cleaned up promptly after reap"
    );
}
