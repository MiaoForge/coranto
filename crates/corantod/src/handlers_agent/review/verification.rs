//! Only full PR reviews receive the capability to run local checks.
use super::*;
use coranto_guardrail::{CommandInvocation, PermissionPolicyEngine, PermissionRequest};
use coranto_mcp::verification::{Check, Verification};
use std::{path::Path, sync::Arc};

impl Review {
    pub(super) fn verification(
        self,
        cancel: CancellationToken,
        progress: ReviewProgress,
    ) -> Arc<Verification> {
        let review = Arc::new(self);
        let head = Arc::new(tokio::sync::Mutex::new(None::<tempfile::TempDir>));
        let progress = Arc::new(progress);
        Arc::new(Verification::new(Box::new(move |check| {
            let (review, cancel, progress) = (review.clone(), cancel.clone(), progress.clone());
            let head = head.clone();
            Box::pin(async move {
                let mut head = head.lock().await;
                let mut check = check;
                if let Some(plan) = check.plan.take() {
                    return review
                        .cmake(plan, &cancel, &progress, &mut head)
                        .await
                        .unwrap_or_else(|e| {
                            let msg = coranto_guardrail::redact_string_secrets(&e);
                            progress("review_error", "CMake 验证未全部通过，查看步骤日志".into());
                            msg
                        });
                }
                let mut workspace = None;
                let mut root = review.path.as_path();
                if let Some(out) = head
                    .as_ref()
                    .filter(|_| check.program.starts_with("build-review/"))
                {
                    root = out.path();
                    check.program = check.program.replacen("build-review/", "build/", 1);
                    workspace = Some(coranto_build::runner::BuildWorkspace {
                        source: review.path.clone(),
                        output: root.into(),
                        seeds: Vec::new(),
                    });
                }
                if !permitted(root, &check) {
                    return "Rejected by local verification policy. Use direct build/test argv, no shell or interpreter scripts. Use a relative build directory and stdin for reproducers.".into();
                }
                let step = coranto_core::BuildRecipeStepDto {
                    id: format!("agent-check-{}", review.run_id),
                    name: format!(
                        "Agent · {}",
                        coranto_guardrail::redact_string_secrets(&check.name)
                    ),
                    program: if workspace.is_some() {
                        format!("/tmp/coranto-out/{}", check.program)
                    } else {
                        check.program
                    },
                    args: check.args,
                    env: if workspace.is_some() {
                        cmake::environment(&[])
                    } else {
                        Default::default()
                    },
                    timeout_secs: check.timeout_secs.unwrap_or(600),
                    continue_on_error: false,
                };
                progress("review_test", step.name.clone());
                let source = RecipeSource::Agent(
                    &step,
                    &review.revision,
                    &review.path,
                    coranto_build::runner::ExecutionInputs {
                        stdin: check.stdin,
                        workspace,
                    },
                );
                review
                    .run_head(source, &cancel, &progress)
                    .await
                    .unwrap_or_else(|e| {
                        progress("review_error", "验证未能执行".into());
                        coranto_guardrail::redact_string_secrets(&e)
                    })
            })
        })))
    }
}

// These additional options apply only inside the network-isolated runner.
// Keep command wrappers and general ACP permissions on the existing policy.
fn cmake_option(arg: &str) -> bool {
    let Some((key, val)) = arg.strip_prefix("-D").and_then(|s| s.split_once('=')) else {
        return false;
    };
    (match key {
        "CMAKE_MAKE_PROGRAM" => presets::is_allowed_make_program(val),
        "CMAKE_C_COMPILER" | "CMAKE_CXX_COMPILER" => presets::is_allowed_compiler(val),
        "CMAKE_C_FLAGS_RELEASE" | "CMAKE_CXX_FLAGS_RELEASE" => val
            .split_whitespace()
            .all(|s| matches!(s, "-O0" | "-O1" | "-O2" | "-g0" | "-DNDEBUG")),
        "LLVM_USE_LINKER" => val == "lld",
        "LLVM_TARGETS_TO_BUILD" | "LLVM_ENABLE_PROJECTS" => val
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_;-".contains(&b)),
        _ => {
            key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                && (key.contains("_ENABLE_") || key.contains("_INCLUDE_"))
                && matches!(val, "ON" | "OFF")
        }
    }) && !val.is_empty()
}

fn permitted(root: &Path, check: &Check) -> bool {
    let Ok(engine) = PermissionPolicyEngine::new(root) else {
        return false;
    };
    let program = &check.program;
    let tool = presets::strip_trusted_tool_prefix(program).unwrap_or(program);
    // Test binaries generated by the project are as untrusted as the build
    // itself. Resolve symlinks before accepting a relative project executable.
    if program.starts_with("build") && program.contains('/') {
        return coranto_guardrail::validate_relative_repo_path(program).is_ok()
            && coranto_guardrail::ensure_confined_path_no_dangling(root, root, Path::new(program))
                .is_ok_and(|p| p.is_file())
            && check.args.iter().all(|arg| {
                !arg.starts_with(['/', '@'])
                    && !arg.split('/').any(|s| s == ".." || s == ".git")
                    && !arg.contains("=/")
            });
    }
    if check.stdin.is_some()
        || matches!(
            tool,
            "sh" | "bash" | "dash" | "zsh" | "env" | "timeout" | "nice" | "nohup" | "command"
        )
    {
        return false;
    }
    let normalized_exe = presets::normalize_allowed_build_tool(program)
        .map(str::to_owned)
        .unwrap_or_else(|| program.clone());
    let mut argv = vec![normalized_exe];
    for arg in &check.args {
        if tool == "cmake" && cmake_option(arg) {
            continue;
        }
        argv.push(arg.clone());
    }
    engine
        .evaluate(&PermissionRequest::Command(CommandInvocation::from_argv(
            argv,
            root.into(),
        )))
        .is_allowed()
}

#[test]
fn checks_are_scoped_to_the_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("llvm")).unwrap();
    std::fs::create_dir(root.join("build")).unwrap();
    std::fs::write(root.join("build/clang"), "").unwrap();
    let allows = |cmd: &str| {
        let mut words = cmd.split_whitespace().map(String::from);
        permitted(
            root,
            &Check {
                name: "check".into(),
                program: words.next().unwrap(),
                args: words.collect(),
                timeout_secs: None,
                stdin: None,
                plan: None,
            },
        )
    };
    assert!(allows(
        "cmake -S llvm -B build -G Ninja -DLLVM_ENABLE_PROJECTS=clang"
    ));
    assert!(allows("/usr/bin/ninja -C build -j4 clang"));
    assert!(allows("/opt/homebrew/bin/ninja -C build -j4 clang"));
    assert!(allows("/usr/local/bin/ninja -C build -j4 clang"));
    assert!(allows(&format!(
        "cmake -S . -B build -G Ninja -DCMAKE_MAKE_PROGRAM={}",
        cmake::tool("ninja")
    )));
    assert!(allows("build/clang -cc1 -std=c++20 -"));
    for command in [
        "git push",
        "git commit -S",
        "git send-email",
        "bash -c git push",
        "/opt/homebrew/bin/sh -c id",
        "/tmp/evil/ninja -C build",
        "cmake -S . -B build -G Ninja -DCMAKE_MAKE_PROGRAM=/tmp/evil/ninja",
        "build/clang ../secret",
        "cmake -B ../outside",
        "cmake -S llvm -B build -DCMAKE_PROJECT_INCLUDE=/tmp/a",
    ] {
        assert!(!allows(command), "{command}");
    }
}
