#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use coranto_pty::{process_group_alive, validate_cwd, PtyConfig, PtyError, PtyEvent, PtyManager};
use tokio::sync::mpsc;

fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

async fn read_until_contains(rx: &mut mpsc::Receiver<PtyEvent>, needle: &str) -> String {
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if buf.contains(needle) {
            return buf;
        }
        let next = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for `{needle}`; got:\n{buf}"));
        match next {
            Some(PtyEvent::Output(chunk)) => buf.push_str(&chunk),
            Some(PtyEvent::Exited(status)) => {
                panic!("PTY exited ({status:?}) before emitting `{needle}`; got:\n{buf}");
            }
            None => panic!("PTY stream closed before emitting `{needle}`; got:\n{buf}"),
        }
    }
}

async fn wait_for_condition<F>(timeout: Duration, desc: &str, mut cond: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(cond(), "timed out waiting for condition: {desc}");
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1B}' && matches!(chars.peek(), Some('[')) {
            let _ = chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

async fn read_until_numeric_marker(
    rx: &mut mpsc::Receiver<PtyEvent>,
    prefix: &str,
) -> (String, i32) {
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let clean = strip_ansi(&buf);
        if let Some(pid) = clean.lines().find_map(|line| {
            let digits = line.trim().strip_prefix(prefix)?;
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                digits.parse::<i32>().ok()
            } else {
                None
            }
        }) {
            return (clean, pid);
        }
        let next = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| {
                panic!("timed out waiting for numeric `{prefix}<pid>`; got:\n{buf}")
            });
        match next {
            Some(PtyEvent::Output(chunk)) => buf.push_str(&chunk),
            Some(PtyEvent::Exited(status)) => {
                panic!("PTY exited ({status:?}) before emitting `{prefix}<pid>`; got:\n{buf}");
            }
            None => panic!("PTY stream closed before emitting `{prefix}<pid>`; got:\n{buf}"),
        }
    }
}

fn make_sh_manager(root: PathBuf, max_sessions: usize) -> PtyManager {
    let mut cfg = PtyConfig::new(root);
    cfg.shell = Some(PathBuf::from("/bin/sh"));
    cfg.max_sessions = max_sessions;
    cfg.kill_grace = Duration::from_millis(150);
    PtyManager::new(cfg)
}

#[test]
fn validates_cwd_confinement_and_rejects_escapes() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let sibling_dir = tempfile::tempdir().expect("sibling dir");
    let sub_dir = root_dir.path().join("repo").join("item-1");
    fs::create_dir_all(&sub_dir).expect("create subdir");
    let regular_file = root_dir.path().join("note.txt");
    fs::write(&regular_file, "hello").expect("write file");

    // Prefix collision trap: `<parent>/wt_other` must not pass for `<parent>/wt`.
    let prefix_parent = tempfile::tempdir().expect("prefix parent");
    let confined_root = prefix_parent.path().join("wt");
    let prefix_trap = prefix_parent.path().join("wt_other");
    fs::create_dir_all(&confined_root).expect("create wt");
    fs::create_dir_all(&prefix_trap).expect("create wt_other");

    // Symlink pointing outside root.
    let escape_link = root_dir.path().join("escape_link");
    std::os::unix::fs::symlink(sibling_dir.path(), &escape_link).expect("create symlink");

    let canonical_root = fs::canonicalize(root_dir.path()).expect("canonical root");
    let canonical_sub = fs::canonicalize(&sub_dir).expect("canonical sub");

    assert_eq!(
        validate_cwd(root_dir.path(), None).expect("default"),
        canonical_root
    );
    assert_eq!(
        validate_cwd(root_dir.path(), Some("repo/item-1")).expect("rel sub"),
        canonical_sub
    );
    assert_eq!(
        validate_cwd(root_dir.path(), Some(sub_dir.to_str().expect("utf8"))).expect("abs sub"),
        canonical_sub
    );

    for bad in [
        "",
        "bad\0path",
        "../outside",
        "repo/../../outside",
        "does-not-exist",
        "note.txt",
        "escape_link",
        sibling_dir.path().to_str().expect("utf8"),
    ] {
        let err = validate_cwd(root_dir.path(), Some(bad))
            .expect_err(&format!("expected rejection for `{bad}`"));
        assert!(
            matches!(err, PtyError::InvalidCwd { .. }),
            "expected InvalidCwd for `{bad}`, got {err:?}"
        );
    }

    assert!(matches!(
        validate_cwd(&confined_root, Some(prefix_trap.to_str().expect("utf8"))),
        Err(PtyError::InvalidCwd { .. })
    ));

    let missing_root = root_dir.path().join("missing-root");
    assert!(matches!(
        validate_cwd(&missing_root, None),
        Err(PtyError::InvalidRoot { .. })
    ));
    assert!(matches!(
        validate_cwd(&regular_file, None),
        Err(PtyError::InvalidRoot { .. })
    ));
}

#[tokio::test]
async fn spawns_shell_writes_input_clamps_resize_and_reports_exit() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let sub_dir = root_dir.path().join("worktree-a");
    fs::create_dir_all(&sub_dir).expect("create subdir");
    let canonical_sub = fs::canonicalize(&sub_dir).expect("canonical sub");

    let manager = make_sh_manager(root_dir.path().to_path_buf(), 4);
    let (session, mut rx) = manager
        .spawn(Some("worktree-a"), 0, 999)
        .await
        .expect("spawn pty");

    assert_eq!(session.cwd(), canonical_sub.as_path());
    assert_eq!(session.size(), (1, 500));

    assert_eq!(session.resize(0, 0).await.expect("clamp min"), (1, 1));
    assert_eq!(
        session.resize(1200, 800).await.expect("clamp max"),
        (500, 500)
    );
    assert_eq!(session.resize(100, 32).await.expect("normal"), (100, 32));

    session
        .write_input("echo \"CWD=$(pwd)\"\nexit 0\n")
        .await
        .expect("write input");

    let expected_cwd_line = format!("CWD={}", canonical_sub.display());
    let output = read_until_contains(&mut rx, &expected_cwd_line).await;
    assert!(output.contains(&expected_cwd_line));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut exit_status = None;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(PtyEvent::Exited(status))) => {
                exit_status = Some(status);
                break;
            }
            Ok(Some(PtyEvent::Output(_))) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    let status = exit_status.expect("expected Exited event");
    assert_eq!(status.exit_code, Some(0));
    assert_eq!(status.signal, None);

    session.close().await.expect("close pty");
    assert_eq!(manager.active_count(), 0);
}

#[tokio::test]
async fn enforces_max_concurrent_sessions() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let manager = make_sh_manager(root_dir.path().to_path_buf(), 2);

    let (s1, _rx1) = manager.spawn(None, 80, 24).await.expect("spawn 1");
    let (s2, _rx2) = manager.spawn(None, 80, 24).await.expect("spawn 2");
    assert_eq!(manager.active_count(), 2);

    let err = match manager.spawn(None, 80, 24).await {
        Ok(_) => panic!("third session must hit limit"),
        Err(err) => err,
    };
    assert!(matches!(err, PtyError::SessionLimitReached { max: 2 }));

    s1.close().await.expect("close 1");
    assert_eq!(manager.active_count(), 1);

    let (s3, _rx3) = manager.spawn(None, 80, 24).await.expect("spawn 3");
    assert_eq!(manager.active_count(), 2);

    s2.close().await.expect("close 2");
    s3.close().await.expect("close 3");
    assert_eq!(manager.active_count(), 0);
}

#[tokio::test]
async fn close_kills_entire_process_group_including_sigterm_ignoring_child() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let manager = make_sh_manager(root_dir.path().to_path_buf(), 4);

    let (session, mut rx) = manager.spawn(None, 80, 24).await.expect("spawn");
    let pgid = session.process_group_id().expect("unix pgid");

    // Disable interactive job control so the background child stays in the PTY's process group.
    session
        .write_input("set +m; sh -c 'trap \"\" TERM; sleep 60' &\necho \"CHILD\"\"_PID=$!\"\n")
        .await
        .expect("write command");

    let (_output, child_pid) = read_until_numeric_marker(&mut rx, "CHILD_PID=").await;
    assert!(pid_alive(child_pid), "child {child_pid} should be running");
    assert!(process_group_alive(pgid), "group {pgid} should be running");

    session.close().await.expect("close pty");

    assert!(
        !process_group_alive(pgid),
        "process group {pgid} must be dead after close"
    );
    assert!(
        !pid_alive(child_pid),
        "SIGTERM-ignoring child {child_pid} must be killed via SIGKILL escalation"
    );
    assert_eq!(manager.active_count(), 0);
}

#[tokio::test]
async fn manager_shutdown_terminates_all_sessions_and_rejects_new_spawns() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let manager = make_sh_manager(root_dir.path().to_path_buf(), 4);

    let (s1, mut rx1) = manager.spawn(None, 80, 24).await.expect("spawn 1");
    let (s2, mut rx2) = manager.spawn(None, 80, 24).await.expect("spawn 2");
    let pgid1 = s1.process_group_id().expect("pgid1");
    let pgid2 = s2.process_group_id().expect("pgid2");

    s1.write_input("set +m; sleep 60 &\necho \"READY1\"\"=$!\"\n")
        .await
        .expect("write 1");
    s2.write_input("set +m; sleep 60 &\necho \"READY2\"\"=$!\"\n")
        .await
        .expect("write 2");

    let (_out1, _pid1) = read_until_numeric_marker(&mut rx1, "READY1=").await;
    let (_out2, _pid2) = read_until_numeric_marker(&mut rx2, "READY2=").await;

    manager.shutdown().await;

    assert_eq!(manager.active_count(), 0);
    assert!(
        !process_group_alive(pgid1),
        "pgid1 must be dead after shutdown"
    );
    assert!(
        !process_group_alive(pgid2),
        "pgid2 must be dead after shutdown"
    );
    assert!(matches!(
        manager.spawn(None, 80, 24).await,
        Err(PtyError::ShuttingDown)
    ));
}

#[tokio::test]
async fn dropping_session_without_close_terminates_process_group() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let manager = make_sh_manager(root_dir.path().to_path_buf(), 4);

    let (session, mut rx) = manager.spawn(None, 80, 24).await.expect("spawn");
    let pgid = session.process_group_id().expect("pgid");

    session
        .write_input("set +m; sleep 60 &\necho \"DROP_OK\"\"=$!\"\n")
        .await
        .expect("write");
    let (_out, _pid) = read_until_numeric_marker(&mut rx, "DROP_OK=").await;

    drop(session);
    drop(rx);

    wait_for_condition(
        Duration::from_secs(3),
        "process group dead after PtySession drop",
        || !process_group_alive(pgid) && manager.active_count() == 0,
    )
    .await;
}

#[tokio::test]
async fn try_write_input_enforces_byte_budget() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let mut cfg = PtyConfig::new(root_dir.path().to_path_buf());
    cfg.shell = Some(PathBuf::from("/bin/sh"));
    cfg.max_input_bytes = 64;
    cfg.kill_grace = Duration::from_millis(150);
    let manager = PtyManager::new(cfg);

    let (session, _rx) = manager.spawn(None, 80, 24).await.expect("spawn");
    let oversized = "x".repeat(65);
    assert!(matches!(
        session.try_write_input(&oversized),
        Err(PtyError::InputBufferFull)
    ));
    session.close().await.expect("close");
    assert_eq!(manager.active_count(), 0);
}

#[tokio::test]
async fn close_terminates_job_control_child_in_separate_pgid() {
    let root_dir = tempfile::tempdir().expect("root dir");
    let manager = make_sh_manager(root_dir.path().to_path_buf(), 4);

    let (session, mut rx) = manager.spawn(None, 80, 24).await.expect("spawn");
    let shell_pgid = session.process_group_id().expect("shell pgid");

    // Enable POSIX job control (`set -m`) so the background child runs in its own pgid.
    session
        .write_input("set -m; sh -c 'trap \"\" TERM; sleep 60' &\nPID=$!\nPGRP=$(ps -o pgid= -p $PID | tr -d ' ')\necho \"JC_INFO\"\"=${PID}:${PGRP}\"\n")
        .await
        .expect("write job-control command");

    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let (child_pid, child_pgid) = loop {
        let clean = strip_ansi(&buf);
        if let Some(pair) = clean.lines().find_map(|line| {
            let payload = line.trim().strip_prefix("JC_INFO=")?;
            let (p_s, g_s) = payload.split_once(':')?;
            let p = p_s.parse::<i32>().ok()?;
            let g = g_s.parse::<i32>().ok()?;
            Some((p, g))
        }) {
            break pair;
        }
        let next = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for JC_INFO; got:\n{buf}"));
        match next {
            Some(PtyEvent::Output(chunk)) => buf.push_str(&chunk),
            other => panic!("unexpected PTY event before JC_INFO: {other:?}\n{buf}"),
        }
    };

    assert_ne!(
        child_pgid, shell_pgid,
        "expected job-control child in its own pgid (shell={shell_pgid}, child={child_pgid})"
    );
    assert!(pid_alive(child_pid), "child {child_pid} should be alive");
    assert!(
        process_group_alive(child_pgid),
        "child pgid {child_pgid} should be alive"
    );

    session.close().await.expect("close session");

    assert!(
        !pid_alive(child_pid),
        "job-control child {child_pid} must be terminated on close"
    );
    assert!(
        !process_group_alive(child_pgid),
        "job-control pgid {child_pgid} must be dead on close"
    );
    assert!(
        !process_group_alive(shell_pgid),
        "shell pgid {shell_pgid} must be dead on close"
    );
    assert_eq!(manager.active_count(), 0);
}
