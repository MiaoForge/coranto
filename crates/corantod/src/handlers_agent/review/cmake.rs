//! CMake plans are data, never shell fragments. Only a successful build of
//! the pinned target can publish objects. Branches see a read-only seed.
pub(crate) mod warm;
use super::presets::{self, ProjectPreset};
use super::*;
use coranto_build::runner::{BuildWorkspace, ExecutionInputs};
use coranto_core::BuildRecipeStepDto;
use coranto_mcp::verification::CmakePlan;
use std::{collections::BTreeMap, fs, path::Path};
use tempfile::TempDir;

const OUT: &str = "/tmp/coranto-out";
const BUILD: &str = "/tmp/coranto-out/build";

pub(crate) fn tool(name: &str) -> String {
    presets::resolve_tool(name)
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

pub(crate) fn configure(preset: Option<&ProjectPreset>) -> Vec<String> {
    let source_dir = preset.and_then(|p| p.source_subdir).unwrap_or(".");
    let mut args = vec!["-S".into(), source_dir.into(), "-B".into(), BUILD.into()];
    args.extend([
        "-G".into(),
        "Ninja".into(),
        format!("-DCMAKE_MAKE_PROGRAM={}", tool("ninja")),
        format!("-DCMAKE_C_COMPILER={}", tool("clang")),
        format!("-DCMAKE_CXX_COMPILER={}", tool("clang++")),
        format!("-DCMAKE_C_COMPILER_LAUNCHER={}", tool("ccache")),
        format!("-DCMAKE_CXX_COMPILER_LAUNCHER={}", tool("ccache")),
        "-DCMAKE_BUILD_TYPE=Release".into(),
    ]);
    if let Some(preset) = preset {
        args.extend(preset.cmake_args.iter().copied().map(String::from));
        if !preset.release_flags.is_empty() {
            args.push(format!(
                "-DCMAKE_CXX_FLAGS_RELEASE={}",
                preset.release_flags
            ));
            args.push(format!("-DCMAKE_C_FLAGS_RELEASE={}", preset.release_flags));
        }
    }
    args
}

fn validate(plan: &CmakePlan, preset: Option<&ProjectPreset>) -> Result<(), String> {
    if !(1..=16).contains(&plan.targets.len())
        || !plan.targets.iter().all(|s| {
            !s.is_empty()
                && s.len() <= 128
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-+".contains(&b))
        })
    {
        return Err("Invalid CMake targets".into());
    }
    let prefixes = preset.map_or(&[][..], |p| p.test_path_prefixes);
    let requires_paths = !prefixes.is_empty();
    if plan.tests.len() > 32
        || (requires_paths && plan.tests.is_empty())
        || !plan.tests.iter().all(|s| {
            s.len() <= 512
                && (requires_paths
                    || s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.+-/".contains(&b)))
                && coranto_guardrail::validate_relative_repo_path(s).is_ok()
                && !s.starts_with('-')
                && (!requires_paths || prefixes.iter().any(|prefix| s.starts_with(prefix)))
        })
    {
        return Err(if requires_paths {
            format!(
                "Expected relative test paths under {} for preset",
                prefixes.join(" or ")
            )
        } else {
            "Expected relative CTest names".into()
        });
    }
    Ok(())
}

fn key(base: &str, preset: Option<&ProjectPreset>, targets: &[String]) -> Result<String, String> {
    let mut stamp = format!(
        "{base} {:?} {:?} {}",
        configure(preset),
        targets,
        std::env::consts::ARCH
    );
    let extra_tool = preset.map_or("ctest", |p| p.linker_tool);
    for bin in ["clang", "clang++", "cmake", "ninja", "ccache", extra_tool] {
        let meta = fs::metadata(tool(bin)).map_err(|e| format!("{bin}: {e}"))?;
        stamp.push_str(&format!(
            " {bin} {} {:?}",
            meta.len(),
            meta.modified().map_err(err)?
        ));
    }
    Ok(coranto_db::sha256_hex(&stamp))
}
fn err(e: std::io::Error) -> String {
    e.to_string()
}
pub(crate) fn counts(log: &str) -> Option<(u32, u32, u32)> {
    let count = |key: &str| {
        log.lines().find_map(|line| {
            let mut w = line.split_whitespace();
            (w.next()? == key)
                .then(|| w.next()?.parse::<u32>().ok())
                .flatten()
        })
    };
    Some((
        count("direct_cache_hit")?.checked_add(count("preprocessed_cache_hit")?)?,
        count("cache_miss")?,
        count("remote_storage_hit").unwrap_or_default(),
    ))
}
fn stats(log: &str) -> String {
    match counts(log) {
        Some((hits, misses, reads)) => format!(
            "编译命中 {hits} · 未命中 {misses} · 共享存储读取命中 {reads} · 预编译头跳过 {}",
            log.lines()
                .filter_map(|line| line.strip_prefix("could_not_use_precompiled_header"))
                .find_map(|s| s.trim().parse::<u32>().ok())
                .unwrap_or_default()
        ),
        None => "无可用编译缓存统计".into(),
    }
}

// ccache 4.14 can expose the private cache of a completed baseline as a
// read-only file backend. This includes both freshly compiled objects and
// hits fetched from the preceding generation, without copying its cold data.
pub(crate) async fn supports_local_layout(state: &AppState, cancel: &CancellationToken) -> bool {
    let spec = coranto_cli::CliSpec::new(tool("ccache"))
        .env_clear()
        .arg("--version")
        .timeout(std::time::Duration::from_secs(3));
    state
        .runtime
        .cli_runner
        .run_checked_with_cancel(&spec, cancel.child_token())
        .await
        .is_ok_and(|out| {
            out.stdout_lossy()
                .lines()
                .next()
                .and_then(|l| l.strip_prefix("ccache version 4."))
                .and_then(|v| v.split('.').next()?.parse::<u32>().ok())
                .is_some_and(|minor| minor >= 14)
        })
}
fn previous(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if name.len() != 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return None;
            }
            let m = fs::symlink_metadata(entry.path()).ok()?;
            if !m.is_dir() {
                return None;
            }
            Some((m.modified().ok()?, entry.path()))
        })
        .max()
        .map(|(_, p)| p)
}
pub(crate) fn mark_local(dir: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::Error::other("invalid ccache layout"));
    }
    fs::File::create_new(dir.join(".coranto-local-layout"))?;
    Ok(())
}

fn read_only_cache(path: &Path) -> String {
    let layout =
        if fs::symlink_metadata(path.join(".coranto-local-layout")).is_ok_and(|m| m.is_file()) {
            "|layout=local"
        } else {
            ""
        };
    let url = coranto_sandbox::cache_url_path(path);
    format!("file://{url}{layout}|read-only")
}

pub(crate) fn environment(seeds: &[PathBuf]) -> BTreeMap<String, String> {
    [
        ("PATH", presets::tool_search_path()),
        ("HOME", OUT.into()),
        ("LANG", "C.UTF-8".into()),
        ("CCACHE_CONFIGPATH", "/dev/null".into()),
        ("CCACHE_DIR", format!("{OUT}/local")),
        ("CCACHE_COMPILERCHECK", "content".into()),
        ("CCACHE_STATSLOG", format!("{OUT}/stats.log")),
        (
            "CCACHE_REMOTE_STORAGE",
            if seeds.is_empty() {
                format!("file://{OUT}/objects")
            } else {
                seeds
                    .iter()
                    .map(|p| read_only_cache(p))
                    .collect::<Vec<_>>()
                    .join(" ")
            },
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect()
}
struct Stage<'a> {
    review: &'a Review,
    cancel: &'a CancellationToken,
    progress: &'a ReviewProgress,
    label: String,
    workspace: BuildWorkspace,
}
impl Stage<'_> {
    async fn execute(
        &self,
        action: &str,
        program: &str,
        args: Vec<String>,
    ) -> Result<String, String> {
        if self.cancel.is_cancelled() {
            return Err("评审已取消".into());
        }
        let r = self.review;
        let step = BuildRecipeStepDto {
            id: format!("agent-check-{}", r.run_id),
            name: coranto_guardrail::redact_string_secrets(&format!("{} · {action}", self.label)),
            program: program.into(),
            args,
            env: environment(&self.workspace.seeds),
            timeout_secs: 7200,
            continue_on_error: false,
        };
        (self.progress)("review_test", step.name.clone());
        let source = RecipeSource::Agent(
            &step,
            &r.revision,
            &r.path,
            ExecutionInputs {
                stdin: None,
                workspace: Some(self.workspace.clone()),
            },
        );
        let result = r
            .state
            .build_orchestrator()
            .verify_for_review(&r.item.id, source, self.cancel)
            .await
            .map_err(|e| format!("{}: {e}", step.name))?;
        if result.revision != r.revision || result.git_head_sha != r.revision {
            return Err("评审版本变化".into());
        }
        let log = result.steps.first().ok_or("步骤未执行")?;
        let text =
            coranto_guardrail::redact_string_secrets(&format!("{}\n{}", log.stderr, log.stdout));
        if result.status != VerificationRunStatus::Passed {
            let diag = text
                .lines()
                .filter(|s| {
                    s.contains("error:") || s.contains("FAILED") || s.contains("CMake Error")
                })
                .take(6)
                .collect::<Vec<_>>()
                .join("\n");
            return Err(format!(
                "{} · 验证失败 · {}\n{}\n{}",
                step.name,
                log.exit_code.map_or_else(
                    || result.status.to_string(),
                    |code| format!("退出码 {code}")
                ),
                truncate_utf8_bounded(&diag, 1024).0,
                truncate_utf8_bounded(&text, 4096).0
            ));
        }
        Ok(text)
    }
    async fn build(
        &self,
        plan: &CmakePlan,
        preset: Option<&ProjectPreset>,
    ) -> Result<String, String> {
        self.execute("配置", &tool("cmake"), configure(preset))
            .await?;
        let jobs = std::thread::available_parallelism().map_or(2, |n| n.get().min(24));
        let mut args = vec!["-C".into(), BUILD.into(), format!("-j{jobs}")];
        args.extend(plan.targets.clone());
        self.execute(
            &format!("编译 {}", plan.targets.join(" ")),
            &tool("ninja"),
            args,
        )
        .await?;
        let detail = stats(
            &self
                .execute("统计缓存", &tool("ccache"), words("--print-log-stats"))
                .await?,
        );
        let summary = format!("{} · {detail}", self.label);
        (self.progress)("review_cache", summary.clone());
        Ok(summary)
    }
    async fn test(
        &self,
        plan: &CmakePlan,
        preset: Option<&ProjectPreset>,
    ) -> Result<String, String> {
        let ctest = tool("ctest");
        let lit_program = preset.map(|p| format!("{BUILD}/{}", p.lit_binary));
        let (program, mut args) = if let Some(ref lit) = lit_program {
            (lit.as_str(), words("-sv -j4"))
        } else {
            (
                ctest.as_str(),
                words("--test-dir /tmp/coranto-out/build --output-on-failure --no-tests=error"),
            )
        };
        if lit_program.is_some() {
            args.extend(plan.tests.clone())
        } else if !plan.tests.is_empty() {
            args.extend([
                "-R".into(),
                format!(
                    "^({})$",
                    plan.tests
                        .iter()
                        .map(|s| s.replace('.', r"\.").replace('+', r"\+"))
                        .collect::<Vec<_>>()
                        .join("|")
                ),
            ]);
        }
        let action = if plan.tests.is_empty() {
            "运行全部 CTest 测试".into()
        } else {
            format!("运行 {} 个测试路径", plan.tests.len())
        };
        let output = self.execute(&action, program, args).await?;
        let tail = output
            .lines()
            .rev()
            .take(10)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        (self.progress)("review_verified", format!("{} · 测试通过", self.label));
        Ok(format!(
            "{program} {:?}\n{}",
            plan.tests,
            truncate_utf8_bounded(&tail, 1200).0
        ))
    }
}

impl Review {
    pub(super) async fn cmake(
        &self,
        mut plan: CmakePlan,
        cancel: &CancellationToken,
        progress: &ReviewProgress,
        head: &mut Option<TempDir>,
    ) -> Result<String, String> {
        let (base, tree) = self
            .snapshot
            .get()
            .ok_or("No conflict-free integration snapshot")?;
        let repo = self
            .state
            .db
            .get_repository(&self.item.repo_id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Missing repository")?;
        let preset = presets::for_repo_slug(&repo.slug);
        validate(&plan, preset)?;
        if let Some(preset) = preset {
            plan.targets
                .extend(preset.test_tools.iter().copied().map(String::from));
        }
        plan.targets.sort();
        plan.targets.dedup();
        let _cache_use = self.state.services.storage.1.read().await;
        let dir = warm::directory(&repo)?;
        let prewarm_preset = preset.filter(|p| p.supports_prewarm);
        let seed = if let Some(p) = prewarm_preset {
            warm::for_review(&self.state, &repo, p, &dir, cancel, progress).await?
        } else {
            dir.join(key(base, preset, &plan.targets)?)
        };
        let scratch = || {
            tempfile::Builder::new()
                .prefix("build-")
                .tempdir_in(&dir)
                .map_err(err)
        };
        let cmake_bin = tool("cmake");
        let ninja_bin = tool("ninja");
        let mut summary = format!(
            "Target {base}, HEAD {}, merge-tree {tree}. {cmake_bin} {:?}, {ninja_bin} targets {:?}. Shared storage hits count lookups, not compilation units.",
            self.revision, configure(preset), plan.targets
        );
        let stage = |label: String, source: PathBuf, out: &TempDir, seeds: Vec<PathBuf>| Stage {
            review: self,
            progress,
            cancel,
            label,
            workspace: BuildWorkspace {
                source,
                output: out.path().into(),
                seeds,
            },
        };
        if let Some(p) = prewarm_preset {
            summary.push_str(&format!(
                "\nUsing the read-only {} main compiler cache. See actual cache statistics below.",
                p.display_name
            ));
        } else {
            let label = format!("基线 {}", &base[..12]);
            let lock = self.state.review.build_tasks.prewarm_lock(&seed);
            let publisher = match lock.try_lock() {
                Ok(guard) => guard,
                Err(_) => {
                    progress("review_test", format!("{label} · 等待其他评审完成预编译"));
                    tokio::select! {
                        _=cancel.cancelled()=>return Err("已取消等待预编译".into()),
                        guard=lock.lock()=>guard,
                    }
                }
            };
            if !seed.try_exists().map_err(err)? {
                progress("review_test", format!("{label} · 准备预编译"));
                let checkout = self.checkout(base, cancel).await?;
                let out = scratch()?;
                let fallback = if supports_local_layout(&self.state, cancel).await {
                    previous(&dir)
                } else {
                    None
                };
                let inherited = fallback.is_some();
                let objects = out.path().join(if inherited { "local" } else { "objects" });
                fs::create_dir(&objects).map_err(err)?;
                if inherited {
                    progress("review_cache", format!("{label} · 尝试复用上一代基线对象"));
                }
                let baseline = stage(
                    label,
                    checkout.path().join("source"),
                    &out,
                    fallback.into_iter().collect(),
                );
                summary.push_str(&format!("\n{}", baseline.build(&plan, preset).await?));
                warm::publish(&objects, &seed, inherited)?;
            } else {
                let hit = format!("{label} · 已复用预编译缓存");
                progress("review_cache", hit.clone());
                summary.push_str(&format!("\n{hit}"));
            }
            if !fs::symlink_metadata(&seed).map_err(err)?.is_dir() {
                return Err("无效的缓存目录".into());
            }
            drop(publisher);
        }
        let seeds = if prewarm_preset.is_some() {
            warm::review_seeds(&dir, seed)
        } else {
            vec![seed]
        };
        // HEAD and integration must both run even when one fails.
        let mut passed = true;
        for merged in [false, true] {
            if cancel.is_cancelled() {
                return Err("评审已取消".into());
            }
            let (label, checkout) = if merged {
                progress("review_test", "准备合并树".into());
                (
                    format!("合并树 {}", &tree[..12]),
                    Some(self.checkout(tree, cancel).await?),
                )
            } else {
                (format!("PR HEAD {}", &self.revision[..12]), None)
            };
            let source = checkout
                .as_ref()
                .map_or_else(|| self.path.clone(), |c| c.path().join("source"));
            let out = scratch()?;
            let current = stage(label, source, &out, seeds.clone());
            let result = match current.build(&plan, preset).await {
                Ok(cache) => {
                    summary.push_str(&format!("\n{cache}"));
                    if !merged {
                        *head = Some(out);
                    }
                    current.test(&plan, preset).await
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(log) => summary.push_str(&format!("\nTests passed: {log}")),
                Err(e) => {
                    passed = false;
                    summary.push_str(&format!("\n{e}"));
                    progress("review_error", truncate_utf8_bounded(&e, 300).0)
                }
            }
        }
        if passed {
            Ok(summary)
        } else {
            Err(summary)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cmake_reuses_only_published_generations() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("build-scratch")).unwrap();
        assert_eq!(previous(d.path()), None);
        let seed = d.path().join("f".repeat(64));
        fs::create_dir(&seed).unwrap();
        assert_eq!(previous(d.path()).as_ref(), Some(&seed));
        assert!(
            !environment(std::slice::from_ref(&seed))["CCACHE_REMOTE_STORAGE"]
                .contains("layout=local")
        );
        mark_local(&seed).unwrap();
        assert!(
            environment(std::slice::from_ref(&seed))["CCACHE_REMOTE_STORAGE"]
                .ends_with("|layout=local|read-only")
        );
    }
    #[test]
    fn cmake_prewarm_serializes_only_the_same_cache() {
        let tasks = crate::build_orchestrator::BuildTaskTracker::new();
        let path = Path::new("repo/hash");
        let a = tasks.prewarm_lock(path);
        let guard = a.try_lock().unwrap();
        let b = tasks.clone().prewarm_lock(path);
        assert!(b.try_lock().is_err());
        assert!(tasks
            .prewarm_lock(Path::new("other/hash"))
            .try_lock()
            .is_ok());
        drop(guard);
        assert!(b.try_lock().is_ok());
    }
    #[test]
    fn cmake_plan_only_accepts_targets_and_test_paths() {
        let preset = Some(&presets::LLVM_PRESET);
        let mut p = CmakePlan {
            targets: words("clang"),
            tests: words("clang/test/Parser/example.cpp"),
        };
        assert!(validate(&p, preset).is_ok());
        p.tests = words("llvm/test/Analysis/CostModel/X86/div-rem-i64.ll");
        assert!(validate(&p, preset).is_ok());
        for bad in [
            "llvm/test/../../outside",
            "../outside",
            "clang/test/../../a",
            "-h",
            "/tmp/test",
            "other/test",
        ] {
            p.tests = words(bad);
            assert!(validate(&p, preset).is_err(), "{bad}");
        }
        p.tests.clear();
        assert!(validate(&p, preset).is_err());
        assert!(validate(&p, None).is_ok());
        p.tests = words("unit_test_suite");
        assert!(validate(&p, None).is_ok());
        for bad in ["-t", "../test", "a;echo", "-j999"] {
            p.targets = words(bad);
            assert!(validate(&p, None).is_err());
        }
    }
    #[test]
    fn cmake_hits_count_compiles_not_storage_lookups() {
        let parsed = stats(
            "direct_cache_hit\t10\npreprocessed_cache_hit\t3\nremote_storage_hit 25\ncache_miss 4",
        );
        assert!(parsed.contains("命中 13 · 未命中 4"));
        assert!(stats("").contains("无可用"));
        assert!(
            environment(&[PathBuf::from("/seed")])["CCACHE_REMOTE_STORAGE"].ends_with("|read-only")
        );
        let llvm_args = configure(Some(&presets::LLVM_PRESET));
        assert!(llvm_args.contains(&"-DCMAKE_DISABLE_PRECOMPILE_HEADERS=ON".to_string()));
        assert!(llvm_args.contains(&format!("-DCMAKE_MAKE_PROGRAM={}", tool("ninja"))));
        assert!(llvm_args.contains(&format!("-DCMAKE_C_COMPILER={}", tool("clang"))));
        assert!(llvm_args.contains(&format!("-DCMAKE_CXX_COMPILER={}", tool("clang++"))));

        let generic_args = configure(None);
        assert!(generic_args.windows(2).any(|w| w == ["-S", "."]));
        assert!(!generic_args
            .iter()
            .any(|a| a.starts_with("-DLLVM_") || a.starts_with("-DCLANG_")));
        assert!(generic_args.contains(&format!("-DCMAKE_MAKE_PROGRAM={}", tool("ninja"))));
    }
}
