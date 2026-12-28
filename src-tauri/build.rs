fn main() {
    let manifest_dir = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| ".".into()),
    );
    let frontend_dist = manifest_dir.join("..").join("frontend").join("dist");
    println!("cargo:rerun-if-changed={}", frontend_dist.display());

    // `tauri.conf.json` declares `bundle.resources` mapping `../frontend/dist` -> `dist`
    // for packaged builds. When running plain `cargo check`/`clippy`/`test` in a fresh
    // checkout where `frontend/dist` has not been built yet (and `custom-protocol` is off),
    // temporarily clear `bundle.resources` via `TAURI_CONFIG` so `tauri-build` does not
    // fail trying to canonicalize the absent directory.
    let is_custom_protocol = std::env::var_os("CARGO_FEATURE_CUSTOM_PROTOCOL").is_some();
    if !frontend_dist.is_dir() && !is_custom_protocol && std::env::var_os("TAURI_CONFIG").is_none()
    {
        std::env::set_var("TAURI_CONFIG", r#"{"bundle":{"resources":null}}"#);
    }

    tauri_build::build();
}
