//! CMake plans are data, never shell fragments. Only a successful build of
//! the pinned target can publish objects. Branches see a read-only seed.
pub(crate) mod warm;
use super::*;
use coranto_build::runner::{BuildWorkspace, ExecutionInputs};
use coranto_core::BuildRecipeStepDto;
use coranto_mcp::verification::CmakePlan;
use std::{collections::BTreeMap, fs, path::Path};
use tempfile::TempDir;

const OUT: &str = "/tmp/coranto-out";
const LLVM_TEST_TOOLS: &str = "FileCheck split-file not count llvm-config llvm-bcanalyzer llvm-dis";
const BUILD: &str = "/tmp/coranto-out/build";
// Managed plans use fixed tool paths, never a repository-provided PATH.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const TOOLS: &str = "/opt/homebrew/bin";
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const TOOLS: &str = "/usr/local/bin";
#[cfg(not(target_os = "macos"))]
const TOOLS: &str = "/usr/bin";

pub(crate) fn tool(name: &str) -> String {
    if matches!(name, "clang" | "clang++") {
        format!("/usr/bin/{name}")
    } else {
        format!("{TOOLS}/{name}")
    }
}
// LLVM's precompiled headers otherwise cause ccache to bypass almost
// every C++ compilation. Keep normal dependency and timestamp validation.
const LLVM: &str = concat!(
    "-DCMAKE_DISABLE_PRECOMPILE_HEADERS=ON ",
    "-DLLVM_ENABLE_PROJECTS=clang ",
    "-DLLVM_TARGETS_TO_BUILD=X86 ",
    "-DLLVM_USE_LINKER=lld ",
    "-DCLANG_ENABLE_CIR=OFF ",
    "-DCLANG_ENABLE_STATIC_ANALYZER=OFF ",
    "-DCLANG_ENABLE_ARCMT=OFF ",
    "-DLLVM_ENABLE_BINDINGS=OFF",
);
fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

pub(crate) fn configure(llvm: bool) -> Vec<String> {
    let mut args = vec![
        "-S".into(),
        if llvm { "llvm" } else { "." }.into(),
        "-B".into(),
        BUILD.into(),
    ];
    args.extend([
        "-G".into(),
        "Ninja".into(),
        format!("-DCMAKE_MAKE_PROGRAM={TOOLS}/ninja"),
        "-DCMAKE_C_COMPILER=/usr/bin/clang".into(),
        "-DCMAKE_CXX_COMPILER=/usr/bin/clang++".into(),
        format!("-DCMAKE_C_COMPILER_LAUNCHER={TOOLS}/ccache"),
        format!("-DCMAKE_CXX_COMPILER_LAUNCHER={TOOLS}/ccache"),
        "-DCMAKE_BUILD_TYPE=Release".into(),
    ]);
    if llvm {
        args.extend(words(LLVM));
        args.extend([
            "-DCMAKE_CXX_FLAGS_RELEASE=-O0 -DNDEBUG".into(),
            "-DCMAKE_C_FLAGS_RELEASE=-O0 -DNDEBUG".into(),
        ]);
    }
    args
}
fn validate(plan: &CmakePlan, llvm: bool) -> Result<(), String> {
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
    if plan.tests.len() > 32
        || (llvm && plan.tests.is_empty())
        || !plan.tests.iter().all(|s| {
            s.len() <= 512
                && (llvm
                    || s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.+-/".contains(&b)))
                && coranto_guardrail::validate_relative_repo_path(s).is_ok()
                && !s.starts_with('-')
                && (!llvm || s.starts_with("clang/test/") || s.starts_with("llvm/test/"))
        })
    {
        return Err(
            "Expected relative clang/test/... or llvm/test/... paths for LLVM or CTest names"
                .into(),
        );
    }
    Ok(())
}
fn key(base: &str, llvm: bool, targets: &[String]) -> Result<String, String> {
    let mut stamp = format!(
        "{base} {:?} {:?} {}",
        configure(llvm),
        targets,
        std::env::consts::ARCH
    );
    for bin in [
        "clang",
        "clang++",
        "cmake",
        "ninja",
        "ccache",
        if llvm { "ld.lld" } else { "ctest" },
    ] {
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
        (
            "PATH",
            if cfg!(target_os = "macos") {
                format!("{TOOLS}:/usr/bin:/bin")
            } else {
                "/usr/bin:/bin".into()
            },
        ),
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
    async fn build(&self, plan: &CmakePlan, llvm: bool) -> Result<String, String> {
        self.execute("配置", &tool("cmake"), configure(llvm))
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
    async fn test(&self, plan: &CmakePlan, llvm: bool) -> Result<String, String> {
        let ctest = tool("ctest");
        let (program, mut args) = if llvm {
            ("/tmp/coranto-out/build/bin/llvm-lit", words("-sv -j4"))
        } else {
            (
                ctest.as_str(),
                words("--test-dir /tmp/coranto-out/build --output-on-failure --no-tests=error"),
            )
        };
        if llvm {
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
        let llvm = repo.slug.eq_ignore_ascii_case("llvm/llvm-project");
        validate(&plan, llvm)?;
        if llvm {
            plan.targets.extend(words(LLVM_TEST_TOOLS));
        }
        plan.targets.sort();
        plan.targets.dedup();
        let _cache_use = self.state.storage.1.read().await;
        let dir = warm::directory(&repo)?;
        let seed = if llvm {
            warm::for_review(&self.state, &repo, &dir, cancel, progress).await?
        } else {
            dir.join(key(base, llvm, &plan.targets)?)
        };
        let scratch = || {
            tempfile::Builder::new()
                .prefix("build-")
                .tempdir_in(&dir)
                .map_err(err)
        };
        let mut summary = format!(
            "Target {base}, HEAD {}, merge-tree {tree}. {TOOLS}/cmake {:?}, {TOOLS}/ninja targets {:?}. Shared storage hits count lookups, not compilation units.",
            self.revision, configure(llvm), plan.targets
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
        if !llvm {
            let label = format!("基线 {}", &base[..12]);
            let lock = self.state.build_tasks.prewarm_lock(&seed);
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
                summary.push_str(&format!("\n{}", baseline.build(&plan, llvm).await?));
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
        } else {
            summary.push_str("\nUsing the read-only LLVM main compiler cache. See actual cache statistics below.");
        }
        let seeds = if llvm {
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
            let result = match current.build(&plan, llvm).await {
                Ok(cache) => {
                    summary.push_str(&format!("\n{cache}"));
                    if !merged {
                        *head = Some(out);
                    }
                    current.test(&plan, llvm).await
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
        let mut p = CmakePlan {
            targets: words("clang"),
            tests: words("clang/test/Parser/example.cpp"),
        };
        assert!(validate(&p, true).is_ok());
        p.tests = words("llvm/test/Analysis/CostModel/X86/div-rem-i64.ll");
        assert!(validate(&p, true).is_ok());
        for bad in [
            "llvm/test/../../outside",
            "../outside",
            "clang/test/../../a",
            "-h",
            "/tmp/test",
            "other/test",
        ] {
            p.tests = words(bad);
            assert!(validate(&p, true).is_err(), "{bad}");
        }
        p.tests.clear();
        assert!(validate(&p, true).is_err());
        assert!(validate(&p, false).is_ok());
        for bad in ["-t", "../test", "a;echo", "-j999"] {
            p.targets = words(bad);
            assert!(validate(&p, false).is_err());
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
        assert!(configure(true).contains(&"-DCMAKE_DISABLE_PRECOMPILE_HEADERS=ON".to_string()));
        assert!(configure(true).contains(&format!("-DCMAKE_MAKE_PROGRAM={TOOLS}/ninja")));
    }
}
