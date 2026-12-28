use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use coranto_acp::{
    discover_providers, find_executable_in_path, login_shell_path_script, sanitize_diagnostic_text,
    AcpError, AgyDriver, CodexDriver, DiscoveryConfig, GenericAcpDriver, OmpDriver, PermissionMode,
    ProviderDriver, ProviderLaunchRequest,
};
use coranto_cli::CliRunner;
use coranto_core::{ProviderAuthState, ProviderKind};

#[test]
fn driver_launch_specs_and_permission_modes_are_safe() {
    let wt = Path::new("/tmp/coranto-wt/repo/item");
    let req = ProviderLaunchRequest::new(wt)
        .with_permission_mode(PermissionMode::WorkspaceWrite)
        .with_model("test-model");

    let drivers: Vec<Box<dyn ProviderDriver>> = vec![
        Box::new(CodexDriver::new()),
        Box::new(OmpDriver::new()),
        Box::new(AgyDriver::new()),
        Box::new(
            GenericAcpDriver::new("Custom", "custom-acp")
                .with_base_args(["--stdio"])
                .with_permission_flag("--mode"),
        ),
    ];

    for driver in drivers {
        let spec = driver.build_acp_launch(&req).expect("launch spec");
        assert!(spec.acp_supported);
        let joined: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(joined.contains(&"--model".to_owned()));
        assert!(joined.contains(&"test-model".to_owned()));
        for forbidden in [
            "--dangerously-bypass-approvals-and-sandbox",
            "--yolo",
            "--no-sandbox",
        ] {
            assert!(
                !joined.iter().any(|a| a == forbidden),
                "driver {} must never emit {forbidden}",
                driver.display_name()
            );
        }
    }
}

#[test]
fn sanitize_diagnostic_text_redacts_secrets() {
    assert_eq!(
        sanitize_diagnostic_text("cli 1.0 sk-liveSECRET1234567890"),
        "cli 1.0 [REDACTED]"
    );
    assert_eq!(
        sanitize_diagnostic_text("auth Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9"),
        "auth Bearer [REDACTED]"
    );
    assert_eq!(
        sanitize_diagnostic_text("status token=ghp_1234567890abcdef api_key=xyz"),
        "status token=[REDACTED] api_key=[REDACTED]"
    );
    assert_eq!(
        sanitize_diagnostic_text("Cookie: session=abc123"),
        "Cookie: [REDACTED]"
    );
    assert_eq!(
        sanitize_diagnostic_text("Authorization: Basic dXNlcjpwYXNz"),
        "Authorization: Basic [REDACTED]"
    );
    assert_eq!(
        sanitize_diagnostic_text(
            "x-api-key: supersecret password:mysecret token:mytok Authorization:secretval"
        ),
        "x-api-key: [REDACTED] password:[REDACTED] token:[REDACTED] Authorization:[REDACTED]"
    );
    assert_eq!(
        sanitize_diagnostic_text("proxy https://user:secretpass@example.com/api"),
        "proxy https://[REDACTED]@example.com/api"
    );
    for tok in [
        "AIzaSyDummyKeyValue123456",
        "sk_live_1234567890abcdef",
        "glpat-1234567890abcdef",
        "hf_1234567890abcdef",
    ] {
        assert_eq!(
            sanitize_diagnostic_text(&format!("leak {tok}")),
            "leak [REDACTED]",
            "expected `{tok}` to be redacted"
        );
    }
}

#[test]
fn extra_args_rejects_forbidden_bypass_flags() {
    let wt = Path::new("/tmp/coranto-wt/repo/item");
    for bad_arg in [
        "--dangerously-bypass-approvals-and-sandbox",
        "--dangerously-skip-permissions",
        "--ask-for-approval",
        "--full-auto",
        "--yolo",
        "--no-sandbox",
        "--sandbox",
        "--sandbox=danger-full-access",
        "sandbox_mode=danger-full-access",
        "danger-full-access",
        "--permission-mode",
        "--permission-mode=bypass",
        "--approval-mode=auto",
    ] {
        let mut req = ProviderLaunchRequest::new(wt);
        req.extra_args.push(OsString::from(bad_arg));
        let drivers: Vec<Box<dyn ProviderDriver>> = vec![
            Box::new(CodexDriver::new()),
            Box::new(OmpDriver::new()),
            Box::new(AgyDriver::new()),
            Box::new(GenericAcpDriver::new("Custom", "custom-acp")),
        ];
        for driver in drivers {
            let err = driver
                .build_acp_launch(&req)
                .expect_err("forbidden extra_arg must fail");
            assert!(
                matches!(err, AcpError::ExecutionGateBlocked { .. }),
                "driver {} must reject {bad_arg}",
                driver.display_name()
            );
        }
    }
}

#[test]
fn codex_driver_does_not_duplicate_acp_for_codex_acp_override() {
    let wt = Path::new("/tmp/coranto-wt/repo/item");
    let req = ProviderLaunchRequest::new(wt).with_executable_override("/usr/local/bin/codex-acp");
    let spec = CodexDriver::new()
        .build_acp_launch(&req)
        .expect("codex-acp launch spec");
    assert!(
        !spec.args.iter().any(|a| a == "acp"),
        "must not prepend duplicate `acp` arg for codex-acp override: {:?}",
        spec.args
    );
}

#[test]
fn login_shell_path_script_supports_fish() {
    assert!(login_shell_path_script(true).contains("string join : $PATH"));
    assert!(login_shell_path_script(false).contains("\"$PATH\""));
}

#[cfg(unix)]
fn write_exec(dir: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    std::fs::write(&path, body).expect("write mock binary");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[tokio::test]
#[cfg(unix)]
async fn discover_providers_uses_mock_binaries_without_secret_leakage() {
    let bin = tempfile::tempdir().expect("tempdir");

    write_exec(
        bin.path(),
        "codex",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "codex-cli 0.99.0 sk-TOPSECRET999999999999"
  exit 0
fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then
  echo "Logged in using token=ghp_LEAKEDSECRET1234567890"
  exit 0
fi
exit 1
"#,
    );

    write_exec(
        bin.path(),
        "omp",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "omp 1.2.3"
  exit 0
fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
  echo "Not logged in cookie=session_SUPERSECRET"
  exit 1
fi
exit 1
"#,
    );

    let cfg = DiscoveryConfig {
        probe_timeout: Duration::from_secs(2),
        use_login_shell_path: false,
        override_path: Some(OsString::from(bin.path())),
        drivers: vec![
            Arc::new(CodexDriver::new()),
            Arc::new(OmpDriver::new()),
            Arc::new(AgyDriver::new()),
        ],
        runner: CliRunner::new(),
    };

    let statuses = discover_providers(&cfg).await;
    assert_eq!(statuses.len(), 3);

    let codex = statuses
        .iter()
        .find(|s| s.kind == ProviderKind::Codex)
        .expect("codex");
    assert!(codex.installed);
    assert!(codex.acp_capable);
    assert_eq!(codex.auth_state, ProviderAuthState::Authenticated);
    assert_eq!(
        codex.version.as_deref(),
        Some("codex-cli 0.99.0 [REDACTED]")
    );

    let omp = statuses
        .iter()
        .find(|s| s.kind == ProviderKind::Omp)
        .expect("omp");
    assert!(omp.installed);
    assert_eq!(omp.auth_state, ProviderAuthState::Unauthenticated);
    assert_eq!(omp.version.as_deref(), Some("omp 1.2.3"));

    let agy = statuses
        .iter()
        .find(|s| s.kind == ProviderKind::Agy)
        .expect("agy");
    assert!(!agy.installed);
    assert_eq!(agy.auth_state, ProviderAuthState::Unknown);
    assert!(agy.resolved_path.is_none());

    let serialized = serde_json::to_string(&statuses).expect("serialize statuses");
    for secret in [
        "sk-TOPSECRET999999999999",
        "ghp_LEAKEDSECRET1234567890",
        "session_SUPERSECRET",
    ] {
        assert!(
            !serialized.contains(secret),
            "discovery leaked secret `{secret}` in {serialized}"
        );
    }
}

#[tokio::test]
#[cfg(unix)]
async fn discover_providers_bounds_hanging_probe_with_timeout() {
    let bin = tempfile::tempdir().expect("tempdir");
    write_exec(bin.path(), "codex", "#!/bin/sh\nexec /bin/sleep 60\n");

    let cfg = DiscoveryConfig {
        probe_timeout: Duration::from_millis(80),
        use_login_shell_path: false,
        override_path: Some(OsString::from(bin.path())),
        drivers: vec![Arc::new(CodexDriver::new())],
        runner: CliRunner::new(),
    };

    let statuses = discover_providers(&cfg).await;
    assert_eq!(statuses.len(), 1);
    let codex = &statuses[0];
    assert!(codex.installed);
    assert_eq!(codex.auth_state, ProviderAuthState::Unknown);
    assert!(
        codex.detail.as_deref().unwrap_or("").contains("timed out"),
        "expected timeout detail, got: {:?}",
        codex.detail
    );
}

#[test]
fn find_executable_rejects_traversal_and_relative_path_entries() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path_env = OsString::from(format!(".:relative/dir:{}", tmp.path().display()));
    assert!(find_executable_in_path("../sh", &path_env).is_none());
    assert!(find_executable_in_path("bin/codex", &path_env).is_none());
    assert!(find_executable_in_path("", &path_env).is_none());
}
