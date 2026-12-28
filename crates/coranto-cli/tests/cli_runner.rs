use std::path::Path;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use coranto_cli::{CliError, CliRunner, CliSpec};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
struct ReadyPipe {
    rx: tokio::io::BufReader<tokio::net::unix::pipe::Receiver>,
    // Keep a writer open so `read_line` waits cleanly until a real writer sends
    // a line or the timeout expires, and so tests can also send gate signals.
    tx: tokio::net::unix::pipe::Sender,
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

        // Open receiver first (O_RDONLY | O_NONBLOCK), then sender (O_WRONLY | O_NONBLOCK)
        // before spawning any child so neither open can ever block a worker or blocking thread.
        let rx = tokio::net::unix::pipe::OpenOptions::new()
            .open_receiver(path)
            .expect("open non-blocking fifo receiver");
        let tx = tokio::net::unix::pipe::OpenOptions::new()
            .open_sender(path)
            .expect("open non-blocking fifo keepalive sender");

        Self {
            rx: tokio::io::BufReader::new(rx),
            tx,
        }
    }

    async fn signal(&mut self) {
        use tokio::io::AsyncWriteExt;

        self.tx
            .write_all(b"go\n")
            .await
            .expect("write gate signal to async FIFO");
    }

    async fn read_pid_timeout(&mut self, limit: Duration) -> Result<i32, &'static str> {
        use tokio::io::AsyncBufReadExt;

        let mut line = String::new();
        match tokio::time::timeout(limit, self.rx.read_line(&mut line)).await {
            Err(_) => Err("timed out"),
            Ok(Err(_)) => Err("io error"),
            Ok(Ok(0)) => Err("eof"),
            Ok(Ok(_)) => line.trim().parse::<i32>().map_err(|_| "invalid pid"),
        }
    }

    async fn read_pid(&mut self) -> i32 {
        self.read_pid_timeout(Duration::from_secs(5))
            .await
            .expect("timed out waiting for grandchild ready PID on async FIFO")
    }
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
            if matches!(state, Some('Z' | 'X')) {
                return false;
            }
            return true;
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
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    !is_pid_alive(pid)
}

#[tokio::test]
#[cfg(unix)]
async fn ready_pipe_times_out_cleanly_without_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fifo = dir.path().join("no-writer.fifo");
    let mut ready = ReadyPipe::create(&fifo);
    let err = tokio::time::timeout(
        Duration::from_secs(1),
        ready.read_pid_timeout(Duration::from_millis(40)),
    )
    .await
    .expect("read_pid_timeout must not stall runtime")
    .expect_err("must return timeout error with no writer");
    assert_eq!(err, "timed out");
}

#[tokio::test]
#[cfg(unix)]
async fn ready_pipe_times_out_cleanly_when_writer_does_not_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fifo = dir.path().join("silent-writer.fifo");
    let mut ready = ReadyPipe::create(&fifo);
    let _silent_writer = tokio::net::unix::pipe::OpenOptions::new()
        .open_sender(&fifo)
        .expect("open silent writer");

    let err = tokio::time::timeout(
        Duration::from_secs(1),
        ready.read_pid_timeout(Duration::from_millis(40)),
    )
    .await
    .expect("read_pid_timeout must not stall runtime")
    .expect_err("must return timeout error when writer sends nothing");
    assert_eq!(err, "timed out");
}

#[tokio::test]
#[cfg(unix)]
async fn captures_stdout_stderr_and_exit_code() {
    let runner = CliRunner::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg("printf 'hello-out'; printf 'hello-err' >&2");
    let out = runner.run(&spec).await.expect("run succeeded");
    assert!(out.success());
    assert_eq!(out.exit_code, Some(0));
    assert_eq!(out.signal, None);
    assert_eq!(out.stdout_lossy(), "hello-out");
    assert_eq!(out.stderr_lossy(), "hello-err");
    assert_eq!(runner.active_count(), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn captures_non_zero_exit_and_checked_error() {
    let runner = CliRunner::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg("echo out-data; echo err-data >&2; exit 42");

    let out = runner.run(&spec).await.expect("run returns CliOutput");
    assert!(!out.success());
    assert_eq!(out.exit_code, Some(42));
    assert!(out.stdout_lossy().contains("out-data"));
    assert!(out.stderr_lossy().contains("err-data"));

    let err = runner
        .run_checked(&spec)
        .await
        .expect_err("run_checked fails on non-zero exit");
    match err {
        CliError::NonZeroExit {
            exit_code,
            stdout,
            stderr,
            ..
        } => {
            assert_eq!(exit_code, Some(42));
            assert!(String::from_utf8_lossy(&stdout).contains("out-data"));
            assert!(String::from_utf8_lossy(&stderr).contains("err-data"));
        }
        other => panic!("expected NonZeroExit, got {other:?}"),
    }
}

#[tokio::test]
#[cfg(unix)]
async fn respects_cwd_and_env_overrides_and_removals() {
    let dir = tempfile::tempdir().expect("tempdir");
    let runner = CliRunner::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg("printf '%s|%s|%s' \"$PWD\" \"${CORANTO_TEST_KEEP:-missing}\" \"${CORANTO_TEST_DROP:-unset}\"")
        .cwd(dir.path())
        .env("CORANTO_TEST_KEEP", "present")
        .env("CORANTO_TEST_DROP", "should-be-removed")
        .env_remove("CORANTO_TEST_DROP");

    let out = runner.run_checked(&spec).await.expect("run succeeded");
    let text = out.stdout_lossy();
    let expected_cwd = std::fs::canonicalize(dir.path())
        .unwrap_or_else(|_| dir.path().to_path_buf())
        .display()
        .to_string();
    assert!(text.contains("present|unset"), "unexpected output: {text}");
    assert!(
        text.starts_with(&expected_cwd),
        "expected cwd {expected_cwd} in {text}"
    );
}

#[tokio::test]
async fn spawn_failure_returns_typed_error() {
    let runner = CliRunner::new();
    let spec = CliSpec::new("/definitely/nonexistent/coranto-binary-xyz");
    let err = runner.run(&spec).await.expect_err("spawn must fail");
    assert!(matches!(err, CliError::Spawn { .. }), "got {err:?}");
    assert_eq!(runner.active_count(), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn timeout_terminates_process_group_and_grandchild() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);

    let script = format!(
        "sh -c \"printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & wait",
        ready_fifo.display()
    );

    let runner = CliRunner::new();
    // Large command deadline guarantees the grandchild signals readiness first;
    // once ready, we pause and advance Tokio's clock past the deadline deterministically.
    let timeout = Duration::from_secs(600);
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg(script)
        .timeout(timeout)
        .kill_grace(Duration::from_millis(120));

    let run_task = {
        let runner = runner.clone();
        tokio::spawn(async move { runner.run(&spec).await })
    };

    let gpid = ready.read_pid().await;

    // Deterministically advance past the command timeout only after readiness is observed.
    tokio::time::pause();
    tokio::time::advance(timeout + Duration::from_secs(1)).await;
    tokio::time::resume();

    let err = run_task
        .await
        .expect("task join")
        .expect_err("command should time out");
    assert!(matches!(err, CliError::Timeout { .. }), "got {err:?}");
    assert!(
        wait_until_dead(gpid).await,
        "grandchild pid {gpid} survived timeout cleanup"
    );
    assert_eq!(runner.active_count(), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn cancel_escalates_to_sigkill_for_sigterm_ignoring_grandchild() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);

    let script = format!(
        "sh -c \"trap '' TERM; printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & wait",
        ready_fifo.display()
    );

    let runner = CliRunner::new();
    let cancel = CancellationToken::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg(script)
        .kill_grace(Duration::from_millis(100));

    let runner_task = {
        let runner = runner.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { runner.run_with_cancel(&spec, cancel).await })
    };

    let gpid = ready.read_pid().await;
    assert!(
        is_pid_alive(gpid),
        "grandchild should be alive before cancel"
    );

    cancel.cancel();
    let err = runner_task
        .await
        .expect("task join")
        .expect_err("should cancel");
    assert!(matches!(err, CliError::Cancelled { .. }), "got {err:?}");
    assert!(
        wait_until_dead(gpid).await,
        "SIGTERM-ignoring grandchild pid {gpid} survived cancel cleanup"
    );
    assert_eq!(runner.active_count(), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn future_drop_cleans_up_process_group() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);

    let script = format!(
        "sh -c \"printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & wait",
        ready_fifo.display()
    );

    let runner = CliRunner::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg(script)
        .kill_grace(Duration::from_millis(100));

    let mut fut = Box::pin(runner.run(&spec));
    let gpid = tokio::select! {
        res = &mut fut => panic!("command exited unexpectedly: {res:?}"),
        pid = ready.read_pid() => pid,
    };

    assert!(is_pid_alive(gpid), "grandchild should be alive before drop");
    drop(fut);

    runner.shutdown().await;
    assert!(
        wait_until_dead(gpid).await,
        "grandchild pid {gpid} survived future drop"
    );
    assert_eq!(runner.active_count(), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn drop_during_sigterm_grace_still_kills_sigterm_ignoring_grandchild() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);

    let script = format!(
        "sh -c \"trap '' TERM; printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & wait",
        ready_fifo.display()
    );

    let runner = CliRunner::new();
    let cancel = CancellationToken::new();
    // Large kill grace combined with a paused clock guarantees the grace window
    // cannot expire before the future is dropped on loaded CI runners.
    let grace = Duration::from_secs(600);
    let spec = CliSpec::new("sh").arg("-c").arg(script).kill_grace(grace);

    let mut fut = Box::pin(runner.run_with_cancel(&spec, cancel.clone()));
    let gpid = tokio::select! {
        res = &mut fut => panic!("command exited unexpectedly: {res:?}"),
        pid = ready.read_pid() => pid,
    };

    tokio::time::pause();
    cancel.cancel();
    let entered_grace = tokio::time::timeout(Duration::from_millis(50), &mut fut).await;
    assert!(
        entered_grace.is_err(),
        "future should still be inside SIGTERM grace window"
    );
    assert!(
        is_pid_alive(gpid),
        "SIGTERM-ignoring grandchild should still be alive during grace"
    );

    drop(fut);
    assert!(
        runner.active_count() >= 1,
        "active tracking must stay held until detached cleanup completes"
    );

    tokio::time::advance(grace + Duration::from_secs(1)).await;
    tokio::time::resume();

    runner.shutdown().await;
    assert!(
        wait_until_dead(gpid).await,
        "SIGTERM-ignoring grandchild survived drop during grace period"
    );
    assert_eq!(runner.active_count(), 0);
}

#[tokio::test]
#[cfg(unix)]
async fn leader_exit_with_grandchild_holding_stdout_cleans_up_and_blocks_shutdown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);
    let go_fifo = dir.path().join("go.fifo");
    let mut go = ReadyPipe::create(&go_fifo);

    // Leader stays alive on `go_fifo` until the test has observed the grandchild PID,
    // preventing post-exit cleanup from racing grandchild startup on loaded runners.
    let script = format!(
        "printf 'leader-out'; sh -c \"trap '' TERM; printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & read _ < '{}'; exit 0",
        ready_fifo.display(),
        go_fifo.display()
    );

    let runner = CliRunner::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg(script)
        .kill_grace(Duration::from_millis(120));

    let run_task = {
        let runner = runner.clone();
        tokio::spawn(async move { runner.run(&spec).await })
    };

    let gpid = ready.read_pid().await;
    go.signal().await;

    let out = tokio::time::timeout(Duration::from_secs(3), run_task)
        .await
        .expect("run must not hang forever waiting on grandchild stdout EOF")
        .expect("task join")
        .expect("leader exit should return output after cleaning up lingering group");

    assert_eq!(out.exit_code, Some(0));
    assert!(
        out.stdout_lossy().contains("leader-out"),
        "unexpected stdout: {:?}",
        out.stdout_lossy()
    );
    assert!(
        wait_until_dead(gpid).await,
        "grandchild holding stdout survived leader exit cleanup"
    );
    assert_eq!(runner.active_count(), 0);

    // Variant 2: shutdown during post-exit drain waits until grandchild is terminated.
    let ready_fifo2 = dir.path().join("ready2.fifo");
    let mut ready2 = ReadyPipe::create(&ready_fifo2);
    let go_fifo2 = dir.path().join("go2.fifo");
    let mut go2 = ReadyPipe::create(&go_fifo2);
    let script2 = format!(
        "sh -c \"trap '' TERM; printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & read _ < '{}'; exit 0",
        ready_fifo2.display(),
        go_fifo2.display()
    );
    let runner2 = CliRunner::new();
    let spec2 = CliSpec::new("sh")
        .arg("-c")
        .arg(script2)
        .kill_grace(Duration::from_millis(200));
    let task2 = {
        let runner2 = runner2.clone();
        tokio::spawn(async move { runner2.run(&spec2).await })
    };
    let gpid2 = ready2.read_pid().await;
    go2.signal().await;
    runner2.shutdown().await;
    assert!(
        !is_pid_alive(gpid2),
        "shutdown returned while post-exit grandchild {gpid2} was still alive"
    );
    assert_eq!(runner2.active_count(), 0);
    let res2 = task2.await.expect("task2 join");
    assert!(
        matches!(res2, Err(CliError::Cancelled { .. }) | Ok(_)),
        "unexpected result: {res2:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[cfg(unix)]
async fn concurrent_spawn_and_shutdown_no_toctou() {
    let dir = tempfile::tempdir().expect("tempdir");
    for round in 0..20 {
        let marker = dir.path().join(format!("spawned-{round}.log"));
        let runner = CliRunner::new();
        let barrier = Arc::new(Barrier::new(9));
        let mut threads = Vec::new();

        for idx in 0..8 {
            let runner = runner.clone();
            let barrier = Arc::clone(&barrier);
            let marker = marker.clone();
            let rt = tokio::runtime::Handle::current();
            threads.push(std::thread::spawn(move || {
                let spec = CliSpec::new("sh")
                    .arg("-c")
                    .arg(format!("printf '{idx}\\n' >> '{}'", marker.display()));
                barrier.wait();
                rt.block_on(runner.run(&spec))
            }));
        }

        let shutdown_runner = runner.clone();
        let shutdown_barrier = Arc::clone(&barrier);
        let rt = tokio::runtime::Handle::current();
        let shutdown_thread = std::thread::spawn(move || {
            shutdown_barrier.wait();
            rt.block_on(shutdown_runner.shutdown());
        });

        tokio::task::spawn_blocking(move || {
            shutdown_thread.join().expect("shutdown thread");
        })
        .await
        .expect("join shutdown waiter");
        let count_after_shutdown = std::fs::read_to_string(&marker)
            .map(|s| s.lines().count())
            .unwrap_or(0);

        tokio::task::spawn_blocking(move || {
            for thread in threads {
                let _ = thread.join().expect("worker thread");
            }
        })
        .await
        .expect("join worker waiters");

        let count_final = std::fs::read_to_string(&marker)
            .map(|s| s.lines().count())
            .unwrap_or(0);
        assert_eq!(
            count_after_shutdown, count_final,
            "new child ran after shutdown() returned in round {round}"
        );
        assert_eq!(runner.active_count(), 0);
    }
}

#[tokio::test]
#[cfg(unix)]
async fn runner_shutdown_cancels_active_commands_and_waits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ready_fifo = dir.path().join("ready.fifo");
    let mut ready = ReadyPipe::create(&ready_fifo);

    let script = format!(
        "sh -c \"printf '%s\\n' \\$\\$ > '{}'; exec sleep 60\" & wait",
        ready_fifo.display()
    );

    let runner = CliRunner::new();
    let spec = CliSpec::new("sh")
        .arg("-c")
        .arg(script)
        .kill_grace(Duration::from_millis(100));

    let task = {
        let runner = runner.clone();
        tokio::spawn(async move { runner.run(&spec).await })
    };

    let gpid = ready.read_pid().await;
    assert!(is_pid_alive(gpid));

    runner.shutdown().await;
    let err = task
        .await
        .expect("task join")
        .expect_err("should cancel on shutdown");
    assert!(matches!(err, CliError::Cancelled { .. }), "got {err:?}");
    assert!(
        wait_until_dead(gpid).await,
        "grandchild pid {gpid} survived daemon shutdown"
    );
    assert_eq!(runner.active_count(), 0);
}
