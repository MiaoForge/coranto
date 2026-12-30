use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::time::Duration;

use coranto_desktop::daemon::{
    build_daemon_args, ensure_private_dir, ensure_rust_log_for_discovery, is_valid_trusted_origin,
    parse_health_http_response, parse_listen_addr_from_line, poll_until_ready, probe_health,
    process_group_alive, resolve_corantod_bin, DaemonLaunchConfig, DaemonProcess, ShellError,
    DEFAULT_TRUSTED_ORIGINS,
};
use coranto_desktop::shell_path::{
    build_login_shell_probe_command, discover_cli_tools, discover_login_shell_path, merge_paths,
    parse_login_shell_path_output, PATH_END_MARKER, PATH_START_MARKER,
};
use coranto_desktop::{parse_bind_env, resolve_static_dir_from};

#[cfg(unix)]
fn write_executable(path: &Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, content).expect("write script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

#[test]
fn parses_login_shell_path_with_noisy_banners() {
    let raw = format!(
        "Welcome to zsh!\n{PATH_START_MARKER}/opt/fake/bin{PATH_END_MARKER}\n\
         echoed again\n{PATH_START_MARKER}/opt/real/bin:/usr/local/bin:/usr/bin{PATH_END_MARKER}\nbye\n"
    );
    assert_eq!(
        parse_login_shell_path_output(raw.as_bytes()).as_deref(),
        Some("/opt/real/bin:/usr/local/bin:/usr/bin")
    );
}

#[test]
fn rejects_missing_empty_or_multiline_login_shell_path() {
    assert_eq!(parse_login_shell_path_output(b"no markers here"), None);
    let empty = format!("{PATH_START_MARKER}   {PATH_END_MARKER}");
    assert_eq!(parse_login_shell_path_output(empty.as_bytes()), None);
    let multiline = format!("{PATH_START_MARKER}/a/bin\n/b/bin{PATH_END_MARKER}");
    assert_eq!(parse_login_shell_path_output(multiline.as_bytes()), None);
}

#[test]
fn merges_paths_preserving_order_and_deduplicating() {
    let merged = merge_paths(
        Some("/opt/homebrew/bin:/usr/bin::/opt/homebrew/bin"),
        Some("/usr/bin:/bin"),
    );
    assert_eq!(merged, "/opt/homebrew/bin:/usr/bin:/bin");
}

#[cfg(unix)]
#[test]
fn discovers_login_shell_path_and_cli_tools_without_executing_tools() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");

    // Fake shell ignores args and emits banner + framed PATH + confirms GH_TOKEN scrubbed.
    let fake_shell = tmp.path().join("fake-shell.sh");
    write_executable(
        &fake_shell,
        &format!(
            "#!/bin/sh\n\
             echo 'profile banner'\n\
             if [ -n \"${{GH_TOKEN:-}}\" ]; then echo 'LEAKED_TOKEN'; exit 9; fi\n\
             printf '%s%s%s\\n' '{PATH_START_MARKER}' '{}' '{PATH_END_MARKER}'\n",
            bin_dir.display()
        ),
    );

    // Populate executable files for git, lei, and b4 (omit gh).
    for tool in ["git", "lei", "b4"] {
        write_executable(&bin_dir.join(tool), "#!/bin/sh\nexit 99\n");
    }
    // Non-executable gh file must be reported as missing.
    fs::write(bin_dir.join("gh"), "#!/bin/sh\nexit 0\n").expect("write non-exec gh");

    std::env::set_var("GH_TOKEN", "should-not-leak-into-probe");
    let discovered = discover_login_shell_path(Some(&fake_shell), Duration::from_secs(2));
    std::env::remove_var("GH_TOKEN");

    let discovered = discovered.expect("should discover path");
    assert_eq!(discovered, bin_dir.display().to_string());

    let tools = discover_cli_tools(&discovered);
    assert_eq!(tools.len(), 4);
    assert!(tools
        .iter()
        .find(|t| t.name == "git")
        .is_some_and(|t| t.found));
    assert!(tools
        .iter()
        .find(|t| t.name == "lei")
        .is_some_and(|t| t.found));
    assert!(tools
        .iter()
        .find(|t| t.name == "b4")
        .is_some_and(|t| t.found));
    assert!(tools
        .iter()
        .find(|t| t.name == "gh")
        .is_some_and(|t| !t.found));
}

#[test]
fn builds_daemon_args_with_trusted_origins_and_private_secret_file() {
    let config = DaemonLaunchConfig::new(
        PathBuf::from("/usr/local/bin/corantod"),
        PathBuf::from("/opt/coranto/dist"),
        PathBuf::from("/run/user/1000/coranto/desktop/bootstrap-secret"),
    );

    let args: Vec<String> = build_daemon_args(&config)
        .expect("valid args")
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

    assert_eq!(
        args,
        vec![
            "--bind",
            "127.0.0.1:0",
            "--bootstrap-secret-file",
            "/run/user/1000/coranto/desktop/bootstrap-secret",
            "--static-dir",
            "/opt/coranto/dist",
            "--trusted-origin",
            DEFAULT_TRUSTED_ORIGINS[0],
            "--trusted-origin",
            DEFAULT_TRUSTED_ORIGINS[1],
        ]
    );
}

#[test]
fn rejects_non_loopback_bind_and_invalid_trusted_origin() {
    let mut non_loopback = DaemonLaunchConfig::new(
        PathBuf::from("corantod"),
        PathBuf::from("frontend/dist"),
        PathBuf::from("/tmp/secret"),
    );
    non_loopback.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), 3737);
    assert!(matches!(
        build_daemon_args(&non_loopback),
        Err(ShellError::NonLoopbackBind(_))
    ));

    let mut bad_origin = DaemonLaunchConfig::new(
        PathBuf::from("corantod"),
        PathBuf::from("frontend/dist"),
        PathBuf::from("/tmp/secret"),
    );
    bad_origin
        .trusted_origins
        .push("javascript:alert(1)".to_owned());
    assert!(matches!(
        build_daemon_args(&bad_origin),
        Err(ShellError::InvalidConfig(_))
    ));
}

#[cfg(unix)]
#[test]
fn ensure_private_dir_sets_0700_and_rejects_symlinks() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("tempdir");
    let private_dir = tmp.path().join("desktop-run");
    ensure_private_dir(&private_dir).expect("create private dir");
    let mode = fs::metadata(&private_dir)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);

    let symlink_path = tmp.path().join("link-dir");
    std::os::unix::fs::symlink(&private_dir, &symlink_path).expect("symlink");
    assert!(matches!(
        ensure_private_dir(&symlink_path),
        Err(ShellError::InvalidConfig(_))
    ));
}

#[test]
fn parses_listen_addr_with_and_without_ansi_codes() {
    let plain = "2026-12-28T10:00:00Z  INFO corantod: corantod listening listen_addr=127.0.0.1:43210 db_path=/tmp/a.db";
    assert_eq!(
        parse_listen_addr_from_line(plain),
        Some("127.0.0.1:43210".parse().expect("addr"))
    );

    let ansi = "\x1b[2m2026-12-28\x1b[0m \x1b[32mINFO\x1b[0m listen_addr=127.0.0.1:54321, static_assets_available=true";
    assert_eq!(
        parse_listen_addr_from_line(ansi),
        Some("127.0.0.1:54321".parse().expect("addr"))
    );
}

#[test]
fn ensures_rust_log_emits_corantod_info() {
    assert_eq!(ensure_rust_log_for_discovery(None), "info");
    assert_eq!(ensure_rust_log_for_discovery(Some("")), "info");
    assert_eq!(
        ensure_rust_log_for_discovery(Some("warn")),
        "warn,corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("corantod=warn")),
        "corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("corantod=error")),
        "corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("corantod=off")),
        "corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("warn,corantod=error")),
        "warn,corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("corantod=")),
        "corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("corantod=bogus")),
        "corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("corantod=debug")),
        "corantod=debug"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("warn,corantod=debug")),
        "warn,corantod=debug"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("warn,corantod=trace")),
        "warn,corantod=trace"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("warn,corantod=info")),
        "warn,corantod=info"
    );
    assert_eq!(
        ensure_rust_log_for_discovery(Some("warn,")),
        "warn,corantod=info"
    );
}

#[test]
fn trusted_origin_validation_rejects_commas_invalid_ports_and_bad_ipv6() {
    assert!(is_valid_trusted_origin("tauri://localhost"));
    assert!(is_valid_trusted_origin("http://tauri.localhost"));
    assert!(is_valid_trusted_origin("http://127.0.0.1:5173"));
    assert!(is_valid_trusted_origin("http://[::1]:3737"));
    assert!(is_valid_trusted_origin("https://[::1]"));

    for bad in [
        "http://127.0.0.1:3737,http://evil.example",
        "http://127.0.0.1:0",
        "http://127.0.0.1:99999",
        "http://127.0.0.1:abc",
        "http://::1:3737",
        "http://[not-ipv6]:3737",
        "http://[::1]extra",
        "http://user@127.0.0.1:3737",
        "http://127.0.0.1:3737/path",
        "javascript:alert(1)",
        "null",
    ] {
        assert!(
            !is_valid_trusted_origin(bad),
            "expected invalid origin: {bad}"
        );
    }
}

#[test]
fn resolve_static_dir_from_checks_override_resources_and_dev_layouts() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let explicit = tmp.path().join("explicit-dist");
    let resource_dir = tmp.path().join("resources");
    let bundled_dist = resource_dir.join("dist");
    let repo_root = tmp.path().join("repo");
    let repo_dist = repo_root.join("frontend").join("dist");
    let sub_tauri = repo_root.join("src-tauri");
    fs::create_dir_all(&bundled_dist).expect("mkdir bundled");
    fs::create_dir_all(&repo_dist).expect("mkdir repo dist");
    fs::create_dir_all(&sub_tauri).expect("mkdir src-tauri");

    // Fallback when nothing has index.html yet.
    assert_eq!(
        resolve_static_dir_from(Some(&resource_dir), &repo_root, Some("".as_ref())),
        repo_dist
    );

    // Explicit override takes priority even if index.html is not present.
    assert_eq!(
        resolve_static_dir_from(Some(&resource_dir), &repo_root, Some(explicit.as_os_str())),
        explicit
    );

    // Parent layout (`../frontend/dist`) resolves when launched from `src-tauri/`.
    fs::write(repo_dist.join("index.html"), "<html></html>").expect("write repo index");
    assert_eq!(
        resolve_static_dir_from(Some(&resource_dir), &sub_tauri, None),
        sub_tauri.join("..").join("frontend").join("dist")
    );
    assert_eq!(
        resolve_static_dir_from(Some(&resource_dir), &repo_root, None),
        repo_dist
    );

    // Bundled `<resource_dir>/dist` takes precedence over checkout layouts.
    fs::write(bundled_dist.join("index.html"), "<html></html>").expect("write bundled index");
    assert_eq!(
        resolve_static_dir_from(Some(&resource_dir), &repo_root, None),
        bundled_dist
    );
}

#[test]
fn parse_bind_env_treats_empty_as_unset_and_validates_addr() {
    assert_eq!(parse_bind_env(None).expect("none"), None);
    assert_eq!(parse_bind_env(Some("".as_ref())).expect("empty"), None);
    assert_eq!(
        parse_bind_env(Some("   ".as_ref())).expect("whitespace"),
        None
    );
    assert_eq!(
        parse_bind_env(Some("127.0.0.1:4567".as_ref())).expect("valid"),
        Some("127.0.0.1:4567".parse().expect("addr"))
    );
    assert!(matches!(
        parse_bind_env(Some("not-an-addr".as_ref())),
        Err(ShellError::InvalidConfig(_))
    ));
}

#[test]
fn build_login_shell_probe_command_handles_fish_and_posix() {
    let fish_cmd = build_login_shell_probe_command(Path::new("/usr/bin/fish"));
    assert!(fish_cmd.contains("(string join : $PATH)"));
    assert!(fish_cmd.contains(PATH_START_MARKER));
    assert!(fish_cmd.contains(PATH_END_MARKER));

    let zsh_cmd = build_login_shell_probe_command(Path::new("/bin/zsh"));
    assert!(zsh_cmd.contains("\"$PATH\""));
    assert!(!zsh_cmd.contains("string join"));
}

#[cfg(unix)]
#[test]
fn login_shell_probe_bounds_wait_when_grandchild_inherits_stdout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let grandchild_pid_file = tmp.path().join("grandchild.pid");
    let fake_shell = tmp.path().join("lingering-shell.sh");
    write_executable(
        &fake_shell,
        &format!(
            "#!/bin/sh\n\
             sleep 30 &\n\
             echo $! > '{}'\n\
             printf '%s/bin%s' '{PATH_START_MARKER}' '{PATH_END_MARKER}'\n\
             exit 0\n",
            grandchild_pid_file.display()
        ),
    );

    let start = std::time::Instant::now();
    let result = discover_login_shell_path(Some(&fake_shell), Duration::from_millis(200));
    let elapsed = start.elapsed();

    assert_eq!(result, None);
    assert!(
        elapsed < Duration::from_secs(3),
        "probe blocked on lingering grandchild stdout: {elapsed:?}"
    );
    if let Ok(pid_text) = fs::read_to_string(&grandchild_pid_file) {
        if let Ok(pid) = pid_text.trim().parse::<i32>() {
            // Probe the specific grandchild PID (not `-pid`), allowing a briefly
            // unreaped zombie right after SIGKILL while rejecting any live process.
            let state = fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.chars().next()))
                .flatten();
            let still_running = match state {
                Some('Z') | Some('X') | None => {
                    if state.is_none() {
                        unsafe { libc::kill(pid, 0) == 0 }
                    } else {
                        false
                    }
                }
                Some(_) => true,
            };
            assert!(
                !still_running,
                "grandchild sleep process {pid} should be dead or zombie (state={state:?})"
            );
        }
    }
}

#[test]
fn parses_health_http_responses_strictly() {
    let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"status\":\"ok\",\"version\":\"0.1.0\"}";
    assert!(parse_health_http_response(ok).expect("parse ok"));

    let bad_status = b"HTTP/1.1 503 Service Unavailable\r\n\r\n{\"status\":\"ok\"}";
    assert!(!parse_health_http_response(bad_status).expect("parse 503"));

    let bad_body = b"HTTP/1.1 200 OK\r\n\r\n{\"status\":\"degraded\"}";
    assert!(!parse_health_http_response(bad_body).expect("parse degraded"));
}

#[test]
fn poll_until_ready_handles_retry_early_exit_and_timeout_without_sleeps() {
    let addr: SocketAddr = "127.0.0.1:3737".parse().expect("addr");

    let mut attempts = 0;
    let mut waited = 0;
    poll_until_ready(
        addr,
        Duration::from_secs(1),
        || None,
        |_| {
            attempts += 1;
            attempts >= 3
        },
        || waited += 1,
        || false,
    )
    .expect("should become ready on 3rd attempt");
    assert_eq!(attempts, 3);
    assert_eq!(waited, 2);

    let err = poll_until_ready(
        addr,
        Duration::from_secs(1),
        || Some(42),
        |_| false,
        || {},
        || false,
    )
    .expect_err("should report early exit");
    assert!(matches!(
        err,
        ShellError::DaemonExitedEarly { status: Some(42) }
    ));

    let checks = std::cell::Cell::new(0);
    let err = poll_until_ready(
        addr,
        Duration::from_secs(1),
        || None,
        |_| {
            checks.set(checks.get() + 1);
            false
        },
        || {},
        || checks.get() >= 2,
    )
    .expect_err("should report timeout");
    assert!(matches!(err, ShellError::ReadinessTimeout { .. }));
}

#[cfg(unix)]
#[test]
fn resolve_corantod_bin_prefers_sibling_then_path() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exe_dir = tmp.path().join("exe");
    let path_dir = tmp.path().join("path");
    fs::create_dir_all(&exe_dir).expect("mkdir exe");
    fs::create_dir_all(&path_dir).expect("mkdir path");

    let sibling = exe_dir.join("corantod");
    let in_path = path_dir.join("corantod");
    write_executable(&in_path, "#!/bin/sh\nexit 0\n");

    let found_path = resolve_corantod_bin(Some(&exe_dir), Some(path_dir.to_str().expect("utf8")));
    assert_eq!(found_path, in_path);

    write_executable(&sibling, "#!/bin/sh\nexit 0\n");
    let found_sibling =
        resolve_corantod_bin(Some(&exe_dir), Some(path_dir.to_str().expect("utf8")));
    assert_eq!(found_sibling, sibling);
}

#[cfg(unix)]
#[test]
fn mock_daemon_spawns_on_ephemeral_port_serves_health_and_shuts_down_on_sigterm() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let secret_file = tmp.path().join("run").join("bootstrap-secret");
    let static_dir = tmp.path().join("dist");
    let args_log = tmp.path().join("args.json");
    let shutdown_marker = tmp.path().join("shutdown-clean");
    fs::create_dir_all(&static_dir).expect("mkdir dist");

    let mock_bin = tmp.path().join("mock-corantod");
    write_executable(
        &mock_bin,
        &format!(
            r#"#!/usr/bin/env python3
import http.server, json, os, pathlib, signal, sys

args = sys.argv[1:]
def opt(name):
    return args[args.index(name) + 1] if name in args else None

secret_file = pathlib.Path(opt("--bootstrap-secret-file"))
secret_file.write_text("mock-secret-value", encoding="utf-8")
os.chmod(secret_file, 0o600)

pathlib.Path({args_log:?}).write_text(json.dumps(args), encoding="utf-8")

def handle_term(_signum, _frame):
    pathlib.Path({shutdown_marker:?}).write_text("sigterm", encoding="utf-8")
    raise KeyboardInterrupt()

signal.signal(signal.SIGTERM, handle_term)

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/api/v1/health":
            body = b'{{"status":"ok","version":"0.1.0"}}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, _fmt, *_args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
host, port = server.server_address
print(f"INFO corantod listening listen_addr={{host}}:{{port}} static_assets_available=true", flush=True)
try:
    server.serve_forever()
except KeyboardInterrupt:
    pass
finally:
    server.server_close()
"#,
            args_log = args_log.display().to_string(),
            shutdown_marker = shutdown_marker.display().to_string(),
        ),
    );

    let mut config = DaemonLaunchConfig::new(mock_bin, static_dir.clone(), secret_file.clone());
    config.readiness_timeout = Duration::from_secs(5);
    config.shutdown_grace = Duration::from_secs(3);

    let mut proc = DaemonProcess::spawn(&config).expect("spawn mock daemon");
    let addr = proc.addr();
    let pid = proc.pid().expect("pid") as i32;

    assert!(addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);
    assert!(probe_health(addr, Duration::from_secs(1)).expect("health probe"));

    // Verify private 0700 parent directory was created and args passed correctly.
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(secret_file.parent().expect("parent"))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }

    let recorded_args: Vec<String> =
        serde_json::from_str(&fs::read_to_string(&args_log).expect("read args")).expect("json");
    assert!(recorded_args.contains(&"tauri://localhost".to_owned()));
    assert!(recorded_args.contains(&"http://tauri.localhost".to_owned()));
    assert!(recorded_args.contains(&static_dir.display().to_string()));
    assert!(recorded_args.contains(&secret_file.display().to_string()));

    proc.stop();
    // Second stop must be a safe no-op.
    proc.stop();

    assert_eq!(
        fs::read_to_string(&shutdown_marker).expect("shutdown marker"),
        "sigterm"
    );
    assert!(!process_group_alive(pid));
    assert!(
        TcpListener::bind(addr).is_ok(),
        "port should be released after shutdown"
    );
}

#[cfg(unix)]
#[test]
fn mock_daemon_escalates_to_sigkill_when_ignoring_sigterm() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let secret_file = tmp.path().join("run").join("bootstrap-secret");
    let static_dir = tmp.path().join("dist");
    fs::create_dir_all(&static_dir).expect("mkdir dist");

    let mock_bin = tmp.path().join("stubborn-corantod");
    write_executable(
        &mock_bin,
        r#"#!/usr/bin/env python3
import http.server, signal, sys

signal.signal(signal.SIGTERM, signal.SIG_IGN)

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/api/v1/health":
            body = b'{"status":"ok","version":"0.1.0"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, _fmt, *_args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
host, port = server.server_address
print(f"INFO corantod listening listen_addr={host}:{port}", flush=True)
server.serve_forever()
"#,
    );

    let mut config = DaemonLaunchConfig::new(mock_bin, static_dir, secret_file);
    config.readiness_timeout = Duration::from_secs(5);
    config.shutdown_grace = Duration::from_millis(80);

    let mut proc = DaemonProcess::spawn(&config).expect("spawn stubborn daemon");
    let pid = proc.pid().expect("pid") as i32;
    assert!(process_group_alive(pid));

    proc.stop();
    assert!(!process_group_alive(pid));
}

#[cfg(unix)]
#[test]
fn mock_daemon_fails_fast_when_exiting_early() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let secret_file = tmp.path().join("run").join("bootstrap-secret");
    let static_dir = tmp.path().join("dist");
    fs::create_dir_all(&static_dir).expect("mkdir dist");

    let mock_bin = tmp.path().join("failing-corantod");
    write_executable(&mock_bin, "#!/bin/sh\nexit 7\n");

    let mut config = DaemonLaunchConfig::new(mock_bin, static_dir, secret_file);
    config.readiness_timeout = Duration::from_secs(5);

    let err = DaemonProcess::spawn(&config).err().expect("must fail fast");
    assert!(matches!(
        err,
        ShellError::DaemonExitedEarly { status: Some(7) }
    ));
}

#[cfg(unix)]
#[test]
fn mock_daemon_handles_invalid_utf8_before_listen_addr() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let secret_file = tmp.path().join("run").join("bootstrap-secret");
    let static_dir = tmp.path().join("dist");
    fs::create_dir_all(&static_dir).expect("mkdir dist");

    let mock_bin = tmp.path().join("utf8-corantod");
    write_executable(
        &mock_bin,
        r#"#!/usr/bin/env python3
import http.server, sys

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/api/v1/health":
            body = b'{"status":"ok","version":"0.1.0"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, _fmt, *_args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
host, port = server.server_address
sys.stdout.buffer.write(b"\xff\xfe invalid utf8 line\n")
sys.stdout.buffer.write(f"INFO corantod listening listen_addr={host}:{port}\n".encode("utf-8"))
sys.stdout.buffer.flush()
server.serve_forever()
"#,
    );

    let mut config = DaemonLaunchConfig::new(mock_bin, static_dir, secret_file);
    config.readiness_timeout = Duration::from_secs(5);
    config.shutdown_grace = Duration::from_millis(80);

    let mut proc = DaemonProcess::spawn(&config).expect("spawn mock daemon after invalid utf8");
    assert!(probe_health(proc.addr(), Duration::from_secs(1)).expect("health probe"));
    proc.stop();
}

#[cfg(unix)]
#[test]
fn login_shell_probe_scrubs_extended_secret_env_keys() {
    use coranto_desktop::shell_path::is_sensitive_probe_env_key;
    use std::ffi::OsStr;

    for key in [
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
        "GH_CONFIG_DIR",
        "GNUPGHOME",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_0",
        "NETRC",
        "CORANTO_SESSION_SECRET",
        "CORANTO_BOOTSTRAP_SECRET",
        "CORANTO_BOOTSTRAP_SECRET_FILE",
        "CORANTO_CUSTOM_TOKEN",
        "CORANTO_CUSTOM_SECRET",
        "SMTP_PASS",
        "SMTPS_PASSWORD",
        "GIT_SMTP_PASS",
        "GIT_SEND_EMAIL_PASSWORD",
        "MSMTP_PASSWORD",
        "SENDEMAIL_SMTPPASS",
        "MAIL_FROM",
        "SENDMAIL_PATH",
        "AWS_SECRET_ACCESS_KEY",
        "CUSTOM_ASKPASS",
        "smtp_user",
        "gh_token",
    ] {
        assert!(
            is_sensitive_probe_env_key(OsStr::new(key)),
            "expected `{key}` to be scrubbed during login-shell probe"
        );
    }
    assert!(!is_sensitive_probe_env_key(OsStr::new("PATH")));
    assert!(!is_sensitive_probe_env_key(OsStr::new("HOME")));

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_shell = tmp.path().join("check-env-shell.sh");
    write_executable(
        &fake_shell,
        &format!(
            "#!/bin/sh\n\
             for k in GH_ENTERPRISE_TOKEN GNUPGHOME GIT_CONFIG_PARAMETERS GIT_CONFIG_KEY_0 NETRC CORANTO_BOOTSTRAP_SECRET SMTP_PASS MSMTP_PASSWORD CUSTOM_ASKPASS smtp_user; do\n\
               eval \"v=\\${{$k:-}}\"\n\
               if [ -n \"$v\" ]; then echo \"LEAKED=$k\"; exit 9; fi\n\
             done\n\
             printf '%s/opt/safe/bin%s\\n' '{PATH_START_MARKER}' '{PATH_END_MARKER}'\n"
        ),
    );

    let vars = [
        ("GH_ENTERPRISE_TOKEN", "ghe_secret"),
        ("GNUPGHOME", "/tmp/gnupg"),
        ("GIT_CONFIG_PARAMETERS", "'sendemail.smtpServer=evil'"),
        ("GIT_CONFIG_KEY_0", "credential.helper"),
        ("NETRC", "/tmp/.netrc"),
        ("CORANTO_BOOTSTRAP_SECRET", "boot-secret"),
        ("SMTP_PASS", "smtp-secret"),
        ("MSMTP_PASSWORD", "msmtp-secret"),
        ("CUSTOM_ASKPASS", "/bin/askpass"),
        ("smtp_user", "alice"),
    ];
    for (k, v) in vars {
        std::env::set_var(k, v);
    }
    let found = discover_login_shell_path(Some(&fake_shell), Duration::from_secs(2));
    for (k, _) in vars {
        std::env::remove_var(k);
    }
    assert_eq!(found.as_deref(), Some("/opt/safe/bin"));
}

#[cfg(unix)]
#[test]
fn mock_daemon_discovers_port_via_ready_file_when_rust_log_disabled() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let secret_file = tmp.path().join("run").join("bootstrap-secret");
    let ready_file = tmp.path().join("run").join("ready.json");
    let static_dir = tmp.path().join("dist");
    let observed_rust_log = tmp.path().join("rust-log.txt");
    fs::create_dir_all(&static_dir).expect("mkdir dist");

    let mock_bin = tmp.path().join("silent-corantod");
    write_executable(
        &mock_bin,
        &format!(
            r#"#!/usr/bin/env python3
import http.server, json, os, pathlib, sys

args = sys.argv[1:]
ready_path = pathlib.Path(args[args.index("--ready-file") + 1])
pathlib.Path({observed_rust_log:?}).write_text(os.environ.get("RUST_LOG", ""), encoding="utf-8")

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/api/v1/health":
            body = b'{{"status":"ok","version":"0.1.0"}}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, _fmt, *_args):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
host, port = server.server_address
# Write zero stdout lines; rely strictly on --ready-file.
ready_path.write_text(json.dumps({{"listen_addr": f"{{host}}:{{port}}", "pid": os.getpid()}}), encoding="utf-8")
server.serve_forever()
"#,
            observed_rust_log = observed_rust_log.display().to_string(),
        ),
    );

    std::env::set_var("RUST_LOG", "corantod::=off");
    let mut config = DaemonLaunchConfig::new(mock_bin, static_dir, secret_file);
    config.ready_file = Some(ready_file.clone());
    config.readiness_timeout = Duration::from_secs(5);
    config.shutdown_grace = Duration::from_millis(80);
    let spawn_res = DaemonProcess::spawn(&config);
    std::env::remove_var("RUST_LOG");

    let mut proc = spawn_res
        .expect("daemon must become ready via ready_file even with RUST_LOG=corantod::=off");
    assert_eq!(
        fs::read_to_string(&observed_rust_log).expect("rust log file"),
        "corantod::=off"
    );
    assert!(probe_health(proc.addr(), Duration::from_secs(1)).expect("health probe"));
    assert!(ready_file.is_file());
    proc.stop();
    assert!(!ready_file.exists(), "ready_file must be removed on stop");
}

#[cfg(unix)]
#[test]
fn resolve_corantod_bin_accepts_target_triple_sidecar() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exe_dir = tmp.path().join("exe");
    fs::create_dir_all(&exe_dir).expect("mkdir exe");

    let sidecar = exe_dir.join("corantod-x86_64-unknown-linux-gnu");
    write_executable(&sidecar, "#!/bin/sh\nexit 0\n");

    let resolved = resolve_corantod_bin(Some(&exe_dir), Some(""));
    assert_eq!(resolved, sidecar);
}

#[test]
fn tauri_conf_bundles_sidecars_and_avoids_duplicate_frontend_dist() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let conf: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(manifest_dir.join("tauri.conf.json")).expect("conf"),
    )
    .expect("json");
    let linux_conf: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(manifest_dir.join("tauri.linux.conf.json")).expect("linux conf"),
    )
    .expect("linux json");

    assert_ne!(conf["build"]["frontendDist"], "../frontend/dist");
    assert_eq!(conf["bundle"]["resources"]["../frontend/dist"], "dist");
    assert_eq!(
        conf["build"]["beforeBuildCommand"],
        "pnpm --dir frontend build"
    );
    assert_eq!(conf["build"]["beforeDevCommand"], "pnpm --dir frontend dev");
    let before_dev = conf["build"]["beforeDevCommand"]
        .as_str()
        .expect("beforeDevCommand");
    assert!(
        !before_dev.contains("build"),
        "beforeDevCommand must not run a redundant production build: {before_dev}"
    );
    let bins: Vec<&str> = conf["bundle"]["externalBin"]
        .as_array()
        .expect("externalBin")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(bins.contains(&"binaries/corantod"));
    assert!(bins.contains(&"binaries/coranto-mcp-stdio"));
    let mac_conf: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(manifest_dir.join("tauri.macos.conf.json")).expect("macOS conf"),
    )
    .expect("macOS json");
    assert_eq!(mac_conf["bundle"]["targets"], serde_json::json!(["app"]));
    assert_eq!(mac_conf["bundle"]["macOS"]["signingIdentity"], "-");
    assert!(mac_conf["bundle"].get("externalBin").is_none());
    assert!(!bins.contains(&"binaries/coranto-landlock-exec"));
    let linux_bins: Vec<&str> = linux_conf["bundle"]["externalBin"]
        .as_array()
        .expect("linux externalBin")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(linux_bins.contains(&"binaries/coranto-landlock-exec"));
    assert!(manifest_dir.join("shell-dist/index.html").is_file());
}

#[test]
fn select_webview_target_url_preserves_hmr_in_debug_and_uses_daemon_in_release() {
    use coranto_desktop::select_webview_target_url;

    let daemon = "http://127.0.0.1:43210/";
    let default_dev = "http://127.0.0.1:5173";

    // Release builds always navigate to the daemon URL.
    assert_eq!(
        select_webview_target_url(
            daemon,
            false,
            Some("http://127.0.0.1:5173"),
            default_dev,
            true
        ),
        daemon
    );
    // Debug builds honor valid explicit CORANTO_DEV_URL override.
    assert_eq!(
        select_webview_target_url(
            daemon,
            true,
            Some("http://127.0.0.1:5199"),
            default_dev,
            false
        ),
        "http://127.0.0.1:5199"
    );
    // Debug builds preserve default Vite HMR when reachable.
    assert_eq!(
        select_webview_target_url(daemon, true, None, default_dev, true),
        default_dev
    );
    // Debug builds fall back to daemon URL when no dev server is reachable.
    assert_eq!(
        select_webview_target_url(daemon, true, None, default_dev, false),
        daemon
    );
}

#[test]
fn resolve_desktop_bind_addr_aligns_dev_mode_with_vite_proxy_and_keeps_ephemeral_release() {
    use coranto_desktop::{resolve_desktop_bind_addr, DEFAULT_DEV_DAEMON_BIND_ADDR};
    use std::ffi::OsStr;

    // Release / non-dev mode keeps ephemeral loopback port 0.
    assert_eq!(
        resolve_desktop_bind_addr(None, None, false).expect("release default"),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
    );
    // Dev mode defaults to 127.0.0.1:3737 matching frontend/vite.config.ts.
    assert_eq!(
        resolve_desktop_bind_addr(None, None, true).expect("dev default"),
        DEFAULT_DEV_DAEMON_BIND_ADDR
    );
    // Dev mode honors loopback CORANTO_API_TARGET (both IP and localhost).
    assert_eq!(
        resolve_desktop_bind_addr(None, Some(OsStr::new("http://localhost:4747")), true)
            .expect("dev localhost target"),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4747)
    );
    // Explicit CORANTO_BIND always overrides dev default and CORANTO_API_TARGET.
    assert_eq!(
        resolve_desktop_bind_addr(
            Some(OsStr::new("127.0.0.1:4848")),
            Some(OsStr::new("http://127.0.0.1:4747")),
            true,
        )
        .expect("explicit bind"),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4848)
    );
}

#[test]
fn resolve_desktop_bootstrap_secret_file_supports_unix_and_windows_fallbacks() {
    use coranto_desktop::daemon::resolve_desktop_bootstrap_secret_file_from;
    use std::ffi::OsStr;

    assert_eq!(
        resolve_desktop_bootstrap_secret_file_from(
            Some(OsStr::new("/run/user/1000")),
            Some(OsStr::new("/home/ada")),
            None,
            None,
        )
        .expect("xdg"),
        PathBuf::from("/run/user/1000/coranto/desktop/bootstrap-secret")
    );
    assert_eq!(
        resolve_desktop_bootstrap_secret_file_from(
            Some(OsStr::new("relative/dir")),
            Some(OsStr::new("/home/ada")),
            None,
            None,
        )
        .expect("home"),
        PathBuf::from("/home/ada/.coranto/run/desktop/bootstrap-secret")
    );
    assert_eq!(
        resolve_desktop_bootstrap_secret_file_from(
            None,
            None,
            Some(OsStr::new(r"C:\Users\Ada\AppData\Local")),
            Some(OsStr::new(r"C:\Users\Ada")),
        )
        .expect("localappdata"),
        PathBuf::from(r"C:\Users\Ada\AppData\Local")
            .join("Coranto")
            .join("run")
            .join("desktop")
            .join("bootstrap-secret")
    );
    assert_eq!(
        resolve_desktop_bootstrap_secret_file_from(
            None,
            None,
            None,
            Some(OsStr::new(r"C:\Users\Ada")),
        )
        .expect("userprofile"),
        PathBuf::from(r"C:\Users\Ada")
            .join(".coranto")
            .join("run")
            .join("desktop")
            .join("bootstrap-secret")
    );
    assert!(resolve_desktop_bootstrap_secret_file_from(None, None, None, None).is_err());
}
