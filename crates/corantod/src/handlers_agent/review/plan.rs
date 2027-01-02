use super::presets::{LitSuite, ProjectPreset, UnittestSuite};
use super::*;
use coranto_core::BuildRecipeStepDto;
use coranto_sandbox::SandboxSpec;
use std::{fs, path::Path, time::Duration};

// Configuration is evidence for selecting a fixed argv, never shell input.
pub(super) fn detect(path: &Path) -> Option<BuildRecipeStepDto> {
    let file = |name: &str| fs::symlink_metadata(path.join(name)).is_ok_and(|m| m.is_file());
    let (name, program, args) = if file("Cargo.toml") && file("Cargo.lock") {
        ("Cargo", "cargo", vec!["test", "--locked", "--offline"])
    } else if file("go.mod") {
        ("Go", "go", vec!["test", "-mod=readonly", "./..."])
    } else if (file("pyproject.toml") || file("setup.py") || file("setup.cfg"))
        && fs::symlink_metadata(path.join("tests")).is_ok_and(|m| m.is_dir())
    {
        let unittest = ["tox.ini", "Makefile", "setup.cfg", "pyproject.toml"]
            .iter()
            .any(|name| {
                file(name)
                    && fs::metadata(path.join(name)).is_ok_and(|m| m.len() < 262144)
                    && fs::read_to_string(path.join(name))
                        .is_ok_and(|text| text.contains("-m unittest"))
            });
        if unittest {
            (
                "Python unittest",
                "python3",
                vec!["-B", "-m", "unittest", "discover", "-s", "tests"],
            )
        } else {
            (
                "Python pytest",
                "python3",
                vec!["-B", "-m", "pytest", "-p", "no:cacheprovider", "tests"],
            )
        }
    } else {
        return None;
    };
    Some(BuildRecipeStepDto {
        id: "auto-test".into(),
        name: format!("自动验证 · {name}"),
        program: program.into(),
        args: args.into_iter().map(String::from).collect(),
        env: Default::default(),
        timeout_secs: 300,
        continue_on_error: false,
    })
}

pub(super) fn for_preset(preset: &ProjectPreset, diff: &str) -> Option<BuildRecipeStepDto> {
    if let Some(suite) = &preset.unittest_suite {
        if let Some(step) = preset_unittest(suite, diff) {
            return Some(step);
        }
    }
    if let Some(suite) = &preset.lit_suite {
        let build = std::env::var_os(suite.build_dir_env).map(PathBuf::from)?;
        return preset_lit(suite, &build, diff);
    }
    None
}

fn preset_unittest(suite: &UnittestSuite, diff: &str) -> Option<BuildRecipeStepDto> {
    let files = crate::diff_parser::parse_unified_diff(diff);
    if !files.iter().any(|f| {
        f.new_path
            .as_deref()
            .is_some_and(|p| p.starts_with(suite.path_prefix) && p.ends_with(suite.extension))
    }) {
        return None;
    }
    Some(BuildRecipeStepDto {
        id: suite.id.into(),
        name: suite.display_name.into(),
        program: "python3".into(),
        args: vec!["-I".into(), "-B".into(), "-c".into(), suite.script.into()],
        env: Default::default(),
        timeout_secs: suite.timeout_secs,
        continue_on_error: false,
    })
}

// Reusing a prebuilt compiler is meaningful only for test-only PRs.
fn preset_lit(suite: &LitSuite, build: &Path, diff: &str) -> Option<BuildRecipeStepDto> {
    if !build.is_absolute()
        || !suite
            .required_build_files
            .iter()
            .all(|file| build.join(file).is_file())
    {
        return None;
    }
    let files = crate::diff_parser::parse_unified_diff(diff);
    if files.is_empty() || files.len() > 32 {
        return None;
    }
    let mut args = vec![
        "-I".into(),
        "-B".into(),
        "-c".into(),
        suite.script.into(),
        build.to_str()?.to_string(),
        "-v".into(),
        "-j2".into(),
    ];
    for file in files {
        let path = file.new_path?;
        if !path.starts_with(suite.path_prefix)
            || path.contains("/Inputs/")
            || crate::git_read::validate_repo_relative_path(&path).is_err()
            || !suite
                .extensions
                .contains(&Path::new(&path).extension()?.to_str()?)
        {
            return None;
        }
        args.push(path);
    }
    Some(BuildRecipeStepDto {
        id: suite.id.into(),
        name: format!(
            "{} · {} 项改动测试 · 复用本地工具链",
            suite.display_prefix,
            args.len() - 7
        ),
        program: "python3".into(),
        args,
        env: Default::default(),
        timeout_secs: suite.timeout_secs,
        continue_on_error: false,
    })
}

impl Review {
    pub(super) async fn python_cache(
        &self,
        path: &Path,
        step: &mut BuildRecipeStepDto,
        cancel: &CancellationToken,
        progress: &ReviewProgress,
    ) -> Option<tempfile::TempDir> {
        let repo = self
            .state
            .db
            .get_repository(&self.item.repo_id)
            .await
            .ok()??;
        let store = crate::managed_git::managed_path(&repo)?;
        let _cache_use = self.state.services.storage.1.read().await;
        let cache = store.parent()?.join("python-cache-v1");
        crate::secret_file::ensure_private_dir(&cache).ok()?;
        if fs::symlink_metadata(cache.join("objects")).is_ok_and(|m| !m.is_dir()) {
            return None;
        }
        let view = tempfile::Builder::new()
            .prefix("view-")
            .tempdir_in(&cache)
            .ok()?;
        let mut cfg = self.state.runtime.sandbox_config.clone();
        cfg.unshare_net = true;
        let spec = coranto_cli::CliSpec::new("python3")
            .cwd(path)
            .args(["-I", "-S", "-B", "-c", include_str!("python_cache.py")])
            .arg(view.path())
            .timeout(Duration::from_secs(30));
        let sandbox = SandboxSpec::new(cfg, self.state.review.worktrees.root(), path)
            .temp_dir(&cache)
            .read_only_worktree(true)
            .wrap_cli_spec(&spec)
            .ok()?;
        let out = self
            .state
            .runtime
            .cli_runner
            .run_checked_with_cancel(&sandbox.cli_spec, cancel.child_token())
            .await
            .ok()?;
        let stats = out.stdout_lossy();
        let mut numbers = stats.split_whitespace().map(str::parse::<usize>);
        let (hit, new) = (numbers.next()?.ok()?, numbers.next()?.ok()?);
        progress(
            "review_cache",
            format!("Python 字节码 · 复用 {hit} · 新编译 {new}"),
        );
        step.args.splice(
            1..1,
            [
                "-X".into(),
                format!("pycache_prefix={}", view.path().to_str()?),
            ],
        );
        Some(view)
    }
}

#[test]
fn fixed_commands_only() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    fs::write(path.join("pyproject.toml"), "").unwrap();
    fs::create_dir(path.join("tests")).unwrap();
    fs::write(
        path.join("tox.ini"),
        "commands=python -m unittest && echo injected",
    )
    .unwrap();
    let step = detect(path).unwrap();
    assert_eq!(
        step.args,
        ["-B", "-m", "unittest", "discover", "-s", "tests"]
    );
    fs::write(path.join("Cargo.toml"), "").unwrap();
    fs::write(path.join("Cargo.lock"), "").unwrap();
    assert_eq!(
        detect(path).unwrap().args,
        ["test", "--locked", "--offline"]
    );
}

#[test]
fn clang_lit_requires_a_test_only_patch_and_a_local_build() {
    let suite = presets::LLVM_PRESET.lit_suite.as_ref().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let patch = |path: &str| {
        format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-before\n+after\n")
    };
    let diff = patch("clang/test/Driver/flag.c");
    assert!(preset_lit(suite, tmp.path(), &diff).is_none());
    for file in [
        "bin/clang",
        "bin/FileCheck",
        "tools/clang/test/lit.site.cfg.py",
    ] {
        let path = tmp.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fixture").unwrap();
    }
    let plan = preset_lit(suite, tmp.path(), &diff).unwrap();
    assert_eq!(plan.args.last().unwrap(), "clang/test/Driver/flag.c");
    assert!(preset_lit(
        suite,
        tmp.path(),
        &(diff + &patch("clang/lib/Driver/Driver.cpp"))
    )
    .is_none());
    assert!(preset_lit(suite, tmp.path(), &patch("clang/test/../private.c")).is_none());
}

#[tokio::test]
async fn bytecode_is_reused_across_roots_but_never_imported_by_the_compiler() {
    let tmp = tempfile::tempdir().unwrap();
    let runner = coranto_cli::CliRunner::new();
    for (i, expected) in ["0 1", "1 0", "0 1"].into_iter().enumerate() {
        let wt = tmp.path().join(format!("src-{i}"));
        let view = tmp.path().join(format!("view-{i}"));
        fs::create_dir(&wt).unwrap();
        fs::create_dir(&view).unwrap();
        let source = if i == 2 {
            "raise Exception('changed')"
        } else {
            "raise Exception('must not import')"
        };
        fs::write(wt.join("example.py"), source).unwrap();
        let spec = coranto_cli::CliSpec::new("python3")
            .cwd(&wt)
            .args(["-I", "-S", "-B", "-c", include_str!("python_cache.py")])
            .arg(&view)
            .timeout(Duration::from_secs(10));
        let out = runner.run_checked(&spec).await.unwrap();
        assert_eq!(out.stdout_lossy().trim(), expected);
    }
}

#[test]
fn basic_changes_require_compilation() {
    let diff="diff --git a/clang/unittests/Basic/Example.cpp b/clang/unittests/Basic/Example.cpp\n--- a/clang/unittests/Basic/Example.cpp\n+++ b/clang/unittests/Basic/Example.cpp\n@@ -1 +1 @@\n-before\n+after\n";
    assert_eq!(
        for_preset(&presets::LLVM_PRESET, diff).unwrap().id,
        "clang-basic"
    );
    assert!(for_preset(&presets::LLVM_PRESET, &diff.replace("Basic/", "AST/")).is_none());
}
