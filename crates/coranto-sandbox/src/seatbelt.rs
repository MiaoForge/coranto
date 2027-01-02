//! Seatbelt policies are applied before exec and inherited by child processes.
//! Never interpolate filenames into SBPL. They are data passed through -D.
use crate::{SandboxBackend, SandboxProbe, SanitizedEnv, SensitivePaths, ValidatedSandboxPaths};
use coranto_cli::CliSpec;
use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const EXEC: &str = "/usr/bin/sandbox-exec";
const BASE: &str = r#"(version 1)
(deny default)
(allow file-read* file-map-executable process-exec process-fork sysctl-read)
; Match Bubblewrap's private /tmp. Validated inputs and scratch are
; granted below, before masking Coranto state and credentials.
(deny file-read* file-map-executable (subpath "/private/tmp"))
(allow signal (target same-sandbox))
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-write* (literal "/dev/null") (subpath (param "OUT")))
"#;
const MINIMAL_BASE: &str = r#"(version 1)
(deny default)
(allow process-exec process-fork sysctl-read)
(allow signal (target same-sandbox))
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-read* (literal "/dev/null") (literal "/dev/zero") (literal "/dev/random") (literal "/dev/urandom"))
(allow file-write* (literal "/dev/null") (subpath (param "OUT")))
"#;
const NETWORK: &str = r#"(allow network-outbound (remote ip "*:*"))
(allow mach-lookup (global-name "com.apple.mDNSResponder")
                   (global-name "com.apple.trustd.agent")
                   (global-name "com.apple.SystemConfiguration.configd"))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
"#;

fn policy_with_mode(offline: bool, minimal_ro_root: bool) -> String {
    let mut profile = if minimal_ro_root {
        MINIMAL_BASE.to_owned()
    } else {
        BASE.to_owned()
    };
    if !offline {
        profile.push_str(NETWORK);
    }
    profile
}

fn policy(offline: bool) -> String {
    policy_with_mode(offline, false)
}

pub(super) fn probe(offline: bool) -> SandboxProbe {
    let mut cmd = Command::new(EXEC);
    cmd.env_clear().args([
        "-D",
        "OUT=/dev/null",
        "-p",
        &policy(offline),
        "/usr/bin/true",
    ]);
    let result = crate::run_bounded(cmd, Duration::from_secs(2)).and_then(|out| {
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    });
    let ok = result.is_ok();
    SandboxProbe {
        backend: ok.then_some(SandboxBackend::Seatbelt),
        diagnostics: SandboxDiagnosticsDto {
            backend: if ok {
                SandboxBackendKind::Seatbelt
            } else {
                SandboxBackendKind::Unavailable
            },
            enforced: ok,
            credential_dir_masking: ok,
            env_stripping: true,
            bwrap_path: None,
            bwrap_version: None,
            bwrap_error: None,
            landlock_abi: None,
            landlock_error: None,
            unavailable_reason: result
                .err()
                .map(|e| format!("macOS Seatbelt unavailable: {e}")),
            notes: vec!["macOS Seatbelt confines writes and masks credential paths.".into()],
            remediation: if ok {
                vec![]
            } else {
                vec!["Check /usr/bin/sandbox-exec or run corantod on a Linux host.".into()]
            },
        },
    }
}

fn parameter(spec: &mut CliSpec, name: &str, path: &Path) {
    let mut value = OsString::from(format!("{name}="));
    value.push(path);
    spec.args.extend(["-D".into(), value]);
}

pub(super) struct Invocation<'a> {
    pub paths: &'a ValidatedSandboxPaths,
    pub sensitive: &'a SensitivePaths,
    pub read_only_dirs: &'a [PathBuf],
    pub read_only: bool,
    pub minimal_ro_root: bool,
    pub worktree_excluded_names: &'a [String],
    pub offline: bool,
    pub build_layout: bool,
}

impl Invocation<'_> {
    pub fn prepare(&self, env: &SanitizedEnv, program: OsString, args: Vec<OsString>) -> CliSpec {
        let paths = self.paths;
        let mut spec = CliSpec::new(EXEC);
        spec.env_clear = true;
        spec.cwd = Some(if self.build_layout {
            paths.worktree_dir.clone()
        } else {
            paths.cwd.clone()
        });
        let mut profile = policy_with_mode(self.offline, self.minimal_ro_root);
        parameter(&mut spec, "OUT", &paths.temp_dir);
        parameter(&mut spec, "WT", &paths.worktree_dir);
        if self.minimal_ro_root {
            let mut sys_idx = 0usize;
            for raw in crate::MINIMAL_SYSTEM_RO_PATHS {
                let p = Path::new(raw);
                if p.exists() {
                    parameter(&mut spec, &format!("SYS{sys_idx}"), p);
                    profile.push_str(&format!(
                        "(allow file-read* file-map-executable (subpath (param \"SYS{sys_idx}\")))\n"
                    ));
                    sys_idx += 1;
                }
            }
        }
        for (i, path) in self.read_only_dirs.iter().enumerate() {
            parameter(&mut spec, &format!("RO{i}"), path);
            profile.push_str(&format!(
                "(allow file-read* file-map-executable (subpath (param \"RO{i}\")))\n"
            ));
        }
        for (i, path) in self.sensitive.coranto_homes.iter().enumerate() {
            parameter(&mut spec, &format!("STATE{i}"), path);
            profile.push_str(&format!(
                "(deny file-read* file-map-executable (subpath (param \"STATE{i}\")))\n"
            ));
        }
        // Darwin getcwd reads parent directories. Allow only the directory
        // nodes on the path down to this checkout, never their other contents.
        for (i, parent) in paths.worktree_dir.ancestors().skip(1).enumerate() {
            if !self.minimal_ro_root
                && !self
                    .sensitive
                    .coranto_homes
                    .iter()
                    .any(|dir| parent.starts_with(dir))
            {
                break;
            }
            parameter(&mut spec, &format!("PARENT{i}"), parent);
            profile.push_str(&format!(
                "(allow file-read* (require-all (vnode-type DIRECTORY) (literal (param \"PARENT{i}\"))))\n"
            ));
        }
        profile.push_str("(allow file-read* file-map-executable (subpath (param \"OUT\")))\n");
        if self.read_only && (self.minimal_ro_root || !self.worktree_excluded_names.is_empty()) {
            profile.push_str(
                "(allow file-read* (require-all (vnode-type DIRECTORY) (literal (param \"WT\"))))\n",
            );
            for (i, (entry_path, is_dir)) in
                crate::allowed_top_level_entries(&paths.worktree_dir, self.worktree_excluded_names)
                    .into_iter()
                    .enumerate()
            {
                parameter(&mut spec, &format!("WTE{i}"), &entry_path);
                let pred = if is_dir { "subpath" } else { "literal" };
                profile.push_str(&format!(
                    "(allow file-read* file-map-executable ({pred} (param \"WTE{i}\")))\n"
                ));
            }
        } else {
            profile.push_str("(allow file-read* file-map-executable (subpath (param \"WT\")))\n");
        }
        if !self.read_only {
            profile.push_str("(allow file-write* (subpath (param \"WT\")))\n");
        } else {
            profile.push_str("(deny file-write* (subpath (param \"WT\")))\n");
        }
        for i in 0..self.read_only_dirs.len() {
            profile.push_str(&format!("(deny file-write* (subpath (param \"RO{i}\")))\n"));
        }
        // Report masked paths as absent so Git can skip optional global configuration.
        for (i, path) in self
            .sensitive
            .dirs
            .iter()
            .chain(&self.sensitive.files)
            .enumerate()
        {
            parameter(&mut spec, &format!("MASK{i}"), path);
            profile.push_str(&format!(
                "(deny file-read* file-write* file-map-executable (with errno 2) (subpath (param \"MASK{i}\")))\n"
            ));
        }
        // Seatbelt has no bind mounts. Resolve the build runner's virtual output
        // root for structured argv and environment values, without invoking a shell.
        let resolve = |s: OsString| {
            if self.build_layout {
                if let Some(value) = s.to_str() {
                    if let Some(suffix) = value.strip_prefix("file:///tmp/coranto-out/") {
                        return format!(
                            "file://{}/{suffix}",
                            crate::cache_url_path(&paths.temp_dir)
                        )
                        .into();
                    }
                    if let Ok(rel) = Path::new(value).strip_prefix("/tmp/coranto-out") {
                        if rel.as_os_str().is_empty() {
                            return paths.temp_dir.as_os_str().to_owned();
                        }
                        return paths.temp_dir.join(rel).into_os_string();
                    }
                }
            }
            s
        };
        for (k, v) in env.vars() {
            spec.env_set.insert(k.clone(), resolve(v.clone()));
        }
        spec.args
            .extend(["-p".into(), profile.into(), "--".into(), resolve(program)]);
        spec.args.extend(args.into_iter().map(resolve));
        spec
    }
}
