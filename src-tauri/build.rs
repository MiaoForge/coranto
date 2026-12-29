fn expected_sidecar_names(target: &str) -> Vec<&'static str> {
    let mut names = vec!["corantod", "coranto-mcp-stdio"];
    if target.contains("linux") {
        names.push("coranto-landlock-exec");
    }
    names
}

fn main() {
    let manifest_dir = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()),
    );
    let frontend_dist = manifest_dir.join("..").join("frontend").join("dist");
    let binaries_dir = manifest_dir.join("binaries");
    println!("cargo:rerun-if-changed={}", frontend_dist.display());
    println!("cargo:rerun-if-changed={}", binaries_dir.display());
    println!("cargo:rerun-if-changed=shell-dist");

    // In offline `cargo check` / `clippy` / `test` runs (without `custom-protocol`),
    // clear missing `bundle.resources` and `bundle.externalBin` so `tauri-build`
    // does not fail before `frontend/dist` or `binaries/*` are pre-built.
    // Packaged builds (`custom-protocol` enabled by `cargo tauri build`) keep
    // strict validation intact.
    let is_custom_protocol = std::env::var_os("CARGO_FEATURE_CUSTOM_PROTOCOL").is_some();
    if !is_custom_protocol && std::env::var_os("TAURI_CONFIG").is_none() {
        let mut overrides = Vec::new();
        if !frontend_dist.is_dir() {
            overrides.push(r#""resources":null"#);
        }
        let target = std::env::var("TARGET").unwrap_or_default();
        let ext = if target.contains("windows") {
            ".exe"
        } else {
            ""
        };
        let sidecars_present = !target.is_empty()
            && expected_sidecar_names(&target)
                .into_iter()
                .all(|name| binaries_dir.join(format!("{name}-{target}{ext}")).is_file());
        if !sidecars_present {
            overrides.push(r#""externalBin":null"#);
        }
        if !overrides.is_empty() {
            let patch = format!(r#"{{"bundle":{{{}}}}}"#, overrides.join(","));
            std::env::set_var("TAURI_CONFIG", patch);
        }
    }

    tauri_build::build();
}
