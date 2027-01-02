//! Table-driven project presets and portable build-tool resolution for agent
//! review verification, keeping repository-specific flags and layouts out of
//! the generic verification pipeline.

use coranto_acp::{find_executable_in_path, resolve_provider_executable};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) const DEFAULT_TOOL_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
pub(crate) const DEFAULT_TOOL_DIRS: &[&str] = &["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"];
#[cfg(not(target_os = "macos"))]
pub(crate) const DEFAULT_TOOL_DIRS: &[&str] = &["/usr/bin", "/usr/local/bin"];

/// Fixed system tool directories accepted by verification policy across platforms.
const ALLOWED_SYSTEM_TOOL_DIRS: &[&str] = &["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"];

const ALLOWED_COMPILERS: &[&str] = &["clang", "clang++", "gcc", "g++"];
const ALLOWED_BUILD_TOOLS: &[&str] = &[
    "cmake", "ctest", "ninja", "ccache", "clang", "clang++", "gcc", "g++",
];

/// Optional source-built unit-test detection rule for a project preset.
pub(crate) struct UnittestSuite {
    pub id: &'static str,
    pub display_name: &'static str,
    pub path_prefix: &'static str,
    pub extension: &'static str,
    pub script: &'static str,
    pub timeout_secs: u64,
}

/// Optional prebuilt lit-style test-only PR rule for a project preset.
pub(crate) struct LitSuite {
    pub id: &'static str,
    pub display_prefix: &'static str,
    pub build_dir_env: &'static str,
    pub required_build_files: &'static [&'static str],
    pub path_prefix: &'static str,
    pub extensions: &'static [&'static str],
    pub script: &'static str,
    pub timeout_secs: u64,
}

/// Repository-specific CMake/cache/test preset decoupled from daemon logic.
pub(crate) struct ProjectPreset {
    pub display_name: &'static str,
    pub repo_slug: &'static str,
    pub source_subdir: Option<&'static str>,
    pub cmake_args: &'static [&'static str],
    pub release_flags: &'static str,
    pub primary_target: &'static str,
    pub test_tools: &'static [&'static str],
    pub test_path_prefixes: &'static [&'static str],
    pub lit_binary: &'static str,
    pub linker_tool: &'static str,
    pub supports_prewarm: bool,
    pub unittest_suite: Option<UnittestSuite>,
    pub lit_suite: Option<LitSuite>,
}

impl ProjectPreset {
    pub(crate) fn prewarm_targets(&self) -> Vec<String> {
        let mut targets: Vec<String> = self.test_tools.iter().copied().map(String::from).collect();
        targets.push(self.primary_target.to_owned());
        targets.sort();
        targets.dedup();
        targets
    }
}

// LLVM's precompiled headers otherwise cause ccache to bypass almost
// every C++ compilation. Keep normal dependency and timestamp validation.
const LLVM_CMAKE_ARGS: &[&str] = &[
    "-DCMAKE_DISABLE_PRECOMPILE_HEADERS=ON",
    "-DLLVM_ENABLE_PROJECTS=clang",
    "-DLLVM_TARGETS_TO_BUILD=X86",
    "-DLLVM_USE_LINKER=lld",
    "-DCLANG_ENABLE_CIR=OFF",
    "-DCLANG_ENABLE_STATIC_ANALYZER=OFF",
    "-DCLANG_ENABLE_ARCMT=OFF",
    "-DLLVM_ENABLE_BINDINGS=OFF",
];

const LLVM_TEST_TOOLS: &[&str] = &[
    "FileCheck",
    "split-file",
    "not",
    "count",
    "llvm-config",
    "llvm-bcanalyzer",
    "llvm-dis",
];

pub(crate) const LLVM_PRESET: ProjectPreset = ProjectPreset {
    display_name: "LLVM",
    repo_slug: "llvm/llvm-project",
    source_subdir: Some("llvm"),
    cmake_args: LLVM_CMAKE_ARGS,
    release_flags: "-O0 -DNDEBUG",
    primary_target: "clang",
    test_tools: LLVM_TEST_TOOLS,
    test_path_prefixes: &["clang/test/", "llvm/test/"],
    lit_binary: "bin/llvm-lit",
    linker_tool: "ld.lld",
    supports_prewarm: true,
    unittest_suite: Some(UnittestSuite {
        id: "clang-basic",
        display_name: "从源码构建并运行 Clang BasicTests",
        path_prefix: "clang/unittests/Basic/",
        extension: ".cpp",
        script: include_str!("clang_basic.py"),
        timeout_secs: 1800,
    }),
    lit_suite: Some(LitSuite {
        id: "clang-lit",
        display_prefix: "Clang lit",
        build_dir_env: "CORANTO_LLVM_BUILD_DIR",
        required_build_files: &[
            "bin/clang",
            "bin/FileCheck",
            "tools/clang/test/lit.site.cfg.py",
        ],
        path_prefix: "clang/test/",
        extensions: &["c", "cpp", "m", "mm", "test", "s", "ll"],
        script: include_str!("clang_lit.py"),
        timeout_secs: 300,
    }),
};

const PROJECT_PRESETS: &[ProjectPreset] = &[LLVM_PRESET];

pub(crate) fn for_repo_slug(slug: &str) -> Option<&'static ProjectPreset> {
    PROJECT_PRESETS
        .iter()
        .find(|preset| preset.repo_slug.eq_ignore_ascii_case(slug))
}

fn is_under_tmp(path: &Path) -> bool {
    ["/tmp", "/private/tmp"].iter().any(|root| {
        let root_path = Path::new(root);
        let canon = std::fs::canonicalize(root_path).unwrap_or_else(|_| root_path.to_path_buf());
        path.starts_with(root_path) || path.starts_with(&canon)
    })
}

fn is_clean_absolute_non_tmp(path: &Path) -> bool {
    path.is_absolute()
        && !path.as_os_str().as_encoded_bytes().contains(&0)
        && !path.components().any(|c| matches!(c, Component::ParentDir))
        && !is_under_tmp(path)
}

fn resolve_tool_with(name: &str, path_env: &OsStr, fallback_dirs: &[&str]) -> Option<PathBuf> {
    if let Some(found) = find_executable_in_path(name, path_env) {
        return Some(found);
    }
    for dir in fallback_dirs {
        let candidate = Path::new(dir).join(name);
        if let Some(found) =
            resolve_provider_executable(&candidate.to_string_lossy(), OsStr::new(""))
        {
            return Some(found);
        }
    }
    None
}

/// Resolves a build tool via `PATH` (rejecting relative entries and traversal),
/// then platform default directories, falling back to the primary default path.
pub(crate) fn resolve_tool(name: &str) -> String {
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    if let Some(found) = resolve_tool_with(name, &path_env, DEFAULT_TOOL_DIRS) {
        return found.to_string_lossy().into_owned();
    }
    Path::new(DEFAULT_TOOL_DIRS[0])
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// Builds a sanitized `PATH` covering resolved tool directories and system defaults.
pub(crate) fn tool_search_path() -> String {
    let mut dirs = Vec::new();
    for tool in ["cmake", "ninja", "ccache", "clang"] {
        let resolved = resolve_tool(tool);
        let path = Path::new(&resolved);
        if is_clean_absolute_non_tmp(path) {
            if let Some(parent) = path.parent() {
                let s = parent.to_string_lossy().into_owned();
                if !dirs.contains(&s) {
                    dirs.push(s);
                }
            }
        }
    }
    for dir in DEFAULT_TOOL_DIRS.iter().copied().chain(["/bin"]) {
        let s = dir.to_owned();
        if !dirs.contains(&s) {
            dirs.push(s);
        }
    }
    dirs.join(":")
}

/// Strips a trusted system tool directory prefix (`/usr/bin/`, `/usr/local/bin/`,
/// `/opt/homebrew/bin/`) from `program` when it matches a known tool name.
pub(crate) fn strip_trusted_tool_prefix(program: &str) -> Option<&str> {
    for dir in ALLOWED_SYSTEM_TOOL_DIRS {
        if let Some(rest) = program.strip_prefix(dir).and_then(|s| s.strip_prefix('/')) {
            if !rest.contains('/') && !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

/// Normalizes an allowlisted build tool path (or resolved host tool) to its bare
/// name for policy evaluation; returns `None` for untrusted or arbitrary paths.
pub(crate) fn normalize_allowed_build_tool(program: &str) -> Option<&'static str> {
    let bare = strip_trusted_tool_prefix(program).unwrap_or(program);
    if let Some(&allowed) = ALLOWED_BUILD_TOOLS.iter().find(|&&name| name == bare) {
        if !program.contains('/') || strip_trusted_tool_prefix(program).is_some() {
            return Some(allowed);
        }
    }
    for &name in ALLOWED_BUILD_TOOLS {
        let resolved = resolve_tool(name);
        if program == resolved && is_clean_absolute_non_tmp(Path::new(&resolved)) {
            return Some(name);
        }
    }
    None
}

fn is_allowed_named_tool_with(
    val: &str,
    allowed_names: &[&str],
    allowed_dirs: &[&str],
    resolved_paths: &[(&str, &str)],
) -> bool {
    if val.is_empty() || val.contains('\0') {
        return false;
    }
    let path = Path::new(val);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    if allowed_names.contains(&val) {
        return true;
    }
    if !path.is_absolute() {
        return false;
    }
    for dir in allowed_dirs {
        if let Some(rest) = val.strip_prefix(dir).and_then(|s| s.strip_prefix('/')) {
            if allowed_names.contains(&rest) {
                return true;
            }
        }
    }
    resolved_paths.iter().any(|(name, resolved)| {
        allowed_names.contains(name)
            && val == *resolved
            && is_clean_absolute_non_tmp(Path::new(resolved))
    })
}

pub(crate) fn is_allowed_make_program(val: &str) -> bool {
    let resolved_ninja = resolve_tool("ninja");
    is_allowed_named_tool_with(
        val,
        &["ninja"],
        ALLOWED_SYSTEM_TOOL_DIRS,
        &[("ninja", &resolved_ninja)],
    )
}

pub(crate) fn is_allowed_compiler(val: &str) -> bool {
    let resolved: Vec<(&str, String)> = ALLOWED_COMPILERS
        .iter()
        .map(|&name| (name, resolve_tool(name)))
        .collect();
    let refs: Vec<(&str, &str)> = resolved
        .iter()
        .map(|(name, path)| (*name, path.as_str()))
        .collect();
    is_allowed_named_tool_with(val, ALLOWED_COMPILERS, ALLOWED_SYSTEM_TOOL_DIRS, &refs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_tools_from_path_then_fallbacks_and_skips_relative_dirs() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let make_exec = |rel: &str| {
            let p = tmp.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        let path_dir = tmp.path().join("bin-path");
        let fb_dir = tmp.path().join("bin-fb");
        let ninja_path = make_exec("bin-path/ninja");
        let clang_fb = make_exec("bin-fb/clang");
        let path_env = std::env::join_paths([Path::new("rel/bin"), &path_dir]).unwrap();
        let fallbacks = [fb_dir.to_str().unwrap()];

        assert_eq!(
            resolve_tool_with("ninja", &path_env, &fallbacks),
            Some(ninja_path)
        );
        assert_eq!(
            resolve_tool_with("clang", &path_env, &fallbacks),
            Some(clang_fb)
        );
        assert_eq!(
            resolve_tool_with("nonexistent", &path_env, &fallbacks),
            None
        );
    }

    #[test]
    fn validates_make_program_and_compilers_consistently_across_platforms() {
        let allowed_dirs = ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"];
        let resolved_custom = "/nix/store/abc-ninja/bin/ninja";
        for ok in [
            "ninja",
            "/usr/bin/ninja",
            "/usr/local/bin/ninja",
            "/opt/homebrew/bin/ninja",
            resolved_custom,
        ] {
            assert!(
                is_allowed_named_tool_with(
                    ok,
                    &["ninja"],
                    &allowed_dirs,
                    &[("ninja", resolved_custom)]
                ),
                "expected allowed: {ok}"
            );
        }
        for bad in [
            "",
            "/tmp/evil/ninja",
            "/usr/bin/../tmp/ninja",
            "/opt/homebrew/bin/sh",
            "./ninja",
            "ninja;id",
        ] {
            assert!(
                !is_allowed_named_tool_with(
                    bad,
                    &["ninja"],
                    &allowed_dirs,
                    &[("ninja", "/tmp/evil/ninja")]
                ),
                "expected denied: {bad}"
            );
        }
        for cc in [
            "clang",
            "clang++",
            "gcc",
            "g++",
            "/usr/bin/clang",
            "/opt/homebrew/bin/clang++",
            "/usr/local/bin/gcc",
        ] {
            assert!(
                is_allowed_named_tool_with(cc, ALLOWED_COMPILERS, &allowed_dirs, &[]),
                "expected allowed compiler: {cc}"
            );
        }
        assert!(!is_allowed_named_tool_with(
            "/tmp/fake/clang",
            ALLOWED_COMPILERS,
            &allowed_dirs,
            &[("clang", "/tmp/fake/clang")]
        ));
    }

    #[test]
    fn looks_up_presets_without_matching_generic_repos() {
        assert!(for_repo_slug("llvm/llvm-project").is_some());
        assert!(for_repo_slug("LLVM/LLVM-Project").is_some());
        assert!(for_repo_slug("acme/cmake-app").is_none());
    }
}
