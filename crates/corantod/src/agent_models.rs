//! Project only user-visible capabilities from the local Codex CLI catalog.
//! Never expose the cache's account metadata, prompts or tool configuration.
use coranto_core::{AgentModelDto, AgentModelSelection};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Model {
    slug: String,
    display_name: String,
    visibility: String,
    default_reasoning_level: String,
    supported_reasoning_levels: Vec<Level>,
}

#[derive(Deserialize)]
struct Level {
    effort: String,
}

fn parse(bytes: &[u8]) -> Vec<AgentModelDto> {
    #[derive(Deserialize)]
    struct Cache {
        models: Vec<serde_json::Value>,
    }
    let Ok(cache) = serde_json::from_slice::<Cache>(bytes) else {
        return vec![];
    };
    cache
        .models
        .into_iter()
        .filter_map(|row| {
            let model: Model = serde_json::from_value(row).ok()?;
            if model.visibility != "list" || model.slug.is_empty() {
                return None;
            }
            let efforts: Vec<_> = model
                .supported_reasoning_levels
                .into_iter()
                .map(|level| level.effort)
                .collect();
            if !efforts.contains(&model.default_reasoning_level) {
                return None;
            }
            Some(AgentModelDto {
                id: model.slug,
                name: model.display_name,
                efforts,
                default_effort: model.default_reasoning_level,
            })
        })
        .collect()
}

pub async fn catalog() -> Vec<AgentModelDto> {
    let Some(home) = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".codex")))
        .filter(|p| p.is_absolute())
    else {
        return vec![];
    };
    let path = home.join("models_cache.json");
    if !tokio::fs::metadata(&path)
        .await
        .is_ok_and(|m| m.is_file() && m.len() <= 16 * 1024 * 1024)
    {
        return vec![];
    }
    match tokio::fs::read(path).await {
        Ok(bytes) => parse(&bytes),
        Err(_) => vec![],
    }
}

pub fn supports(models: &[AgentModelDto], choice: &AgentModelSelection) -> bool {
    models
        .iter()
        .any(|m| m.id == choice.model && m.efforts.contains(&choice.reasoning_effort))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agent_models_only_offer_visible_supported_pairs() {
        let model = serde_json::json!({"slug":"example","display_name":"Example","visibility":"list",
            "default_reasoning_level":"low","supported_reasoning_levels":[{"effort":"low"},{"effort":"high"}]});
        let mut hidden = model.clone();
        hidden["visibility"] = "hide".into();
        hidden["slug"] = "internal".into();
        let models = parse(
            serde_json::json!({"models":[hidden,{},model]})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(models.len(), 1);
        let mut choice = AgentModelSelection {
            model: "example".into(),
            reasoning_effort: "high".into(),
        };
        assert!(supports(&models, &choice));
        choice.reasoning_effort = "max".into();
        assert!(!supports(&models, &choice));
        assert!(parse(b"truncated").is_empty());
    }
}
