use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};
use tauri::{ipc::CapabilityBuilder, Manager};

// The desktop daemon has a fresh loopback port on each launch. Never grant
// font access to a wildcard port or to a remote development URL.
pub fn capability(url: &tauri::Url) -> Option<CapabilityBuilder> {
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    {
        return None;
    }
    Some(
        CapabilityBuilder::new("device-fonts")
            .local(false)
            .remote(url.origin().ascii_serialization())
            .window("main")
            .permission("allow-device-fonts"),
    )
}

// Synchronous Tauri commands run on the UI thread, as required by GTK.
#[tauri::command]
pub fn device_fonts(_window: tauri::WebviewWindow) -> Result<BTreeMap<String, bool>, String> {
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(unused_mut))]
    let mut families = BTreeMap::new();
    #[cfg(target_os = "linux")]
    {
        use gtk::{pango::prelude::FontFamilyExt, prelude::WidgetExt};
        let window = _window.gtk_window().map_err(|err| err.to_string())?;
        // Pango uses the same Fontconfig families as the Linux WebView.
        for family in window.pango_context().list_families() {
            families.insert(family.name().to_string(), family.is_monospace());
        }
    }
    #[cfg(target_os = "macos")]
    {
        use core_text::{
            font_collection,
            font_descriptor::{SymbolicTraitAccessors, TraitAccessors},
        };
        if let Some(faces) = font_collection::create_for_all_families().get_descriptors() {
            for face in faces.iter() {
                let mono = face.traits().symbolic_traits().is_monospace();
                *families.entry(face.family_name()).or_insert(false) |= mono;
            }
        }
    }
    Ok(families)
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Choices {
    ui: String,
    code: String,
    // Versions through v0.1.3 saved families only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ui_size: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code_size: Option<u8>,
}

fn preferences(dir: &Path, choices: Option<Choices>) -> std::io::Result<Option<Choices>> {
    let path = dir.join("fonts.json");
    if let Some(value) = choices {
        if [&value.ui, &value.code]
            .iter()
            .any(|s| s.len() > 512 || s.chars().any(char::is_control))
            || value.ui_size.is_some_and(|size| !(10..=24).contains(&size))
            || value
                .code_size
                .is_some_and(|size| !(8..=36).contains(&size))
        {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        fs::create_dir_all(dir)?;
        let tmp = dir.join("fonts.json.tmp");
        fs::write(&tmp, serde_json::to_vec(&value)?)?;
        fs::rename(tmp, path)?;
        return Ok(Some(value));
    }
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

// Persist the selected families and sizes across WebView origin changes.
#[tauri::command]
pub fn font_preferences(
    app: tauri::AppHandle,
    choices: Option<Choices>,
) -> Result<Option<Choices>, String> {
    let dir = app.path().app_config_dir().map_err(|err| err.to_string())?;
    preferences(&dir, choices).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_desktop_loopback_is_eligible() {
        for (url, ok) in [
            ("http://127.0.0.1:37819/", true),
            ("http://localhost:5173/", true),
            ("https://example.org/", false),
            ("http://localhost.example.org/", false),
        ] {
            assert_eq!(capability(&url.parse().unwrap()).is_some(), ok);
        }
    }
    #[test]
    fn upgrades_family_only_settings_and_preserves_valid_choices() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        assert_eq!(preferences(dir, None)?, None);
        let legacy = br#"{"ui":"inter","code":"system-mono"}"#;
        fs::write(dir.join("fonts.json"), legacy)?;
        let mut value = preferences(dir, None)?.unwrap();
        assert_eq!(value.ui, "inter");
        assert_eq!(value.code, "system-mono");
        assert_eq!((value.ui_size, value.code_size), (None, None));
        value.code = "local:宋体".into();
        value.ui_size = Some(16);
        value.code_size = Some(18);
        let saved = preferences(dir, Some(value))?;
        let json: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("fonts.json"))?)?;
        assert_eq!(json["uiSize"], 16);
        assert_eq!(json["codeSize"], 18);
        for (ui_size, code_size) in [(9, 18), (25, 18), (14, 7), (14, 37)] {
            let mut invalid = preferences(dir, None)?.unwrap();
            invalid.ui_size = Some(ui_size);
            invalid.code_size = Some(code_size);
            assert!(preferences(dir, Some(invalid)).is_err());
        }
        let mut invalid = preferences(dir, None)?.unwrap();
        invalid.ui = "x".repeat(513);
        assert!(preferences(dir, Some(invalid)).is_err());
        assert_eq!(preferences(dir, None)?, saved);
        Ok(())
    }
}
