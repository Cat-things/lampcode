//! Commands for web access, skills and the agent CLIs a chat can run through (spec 3.6).

use super::ui_err;
use crate::agent::{instructions, skills};
use crate::providers::adapters::agent_cli;
use crate::providers::hub::Hub;
use crate::security::keys::KeyStore;
use crate::storage::{Db, Settings};
use crate::web::WebAccess;
use crate::web::search::{KEY_IDS, Search};
use age::secrecy::SecretString;
use serde::Serialize;
use specta::Type;
use tauri::State;

/// The web tools this turn may use. A search service that needs a key and has none is left out.
pub(super) fn access(settings: &Settings, hub: &Hub, keys: &KeyStore) -> Option<WebAccess> {
    let search = settings.web_search.clone().and_then(|engine| {
        let key = engine.key_id().and_then(|id| keys.get(id).ok().flatten());
        (engine.key_id().is_none() || key.is_some()).then_some(Search { engine, key })
    });
    (settings.web_fetch || search.is_some()).then(|| WebAccess {
        client: hub.client().clone(),
        fetch: settings.web_fetch,
        search,
    })
}

fn key_id(service: &str) -> Result<&'static str, String> {
    let id = format!("web:{service}");
    KEY_IDS
        .iter()
        .find(|k| **k == id)
        .copied()
        .ok_or_else(|| "Unknown search service.".into())
}

/// Search services with a stored key (`brave`, `tavily`).
#[tauri::command]
#[specta::specta]
pub fn web_search_keys(keys: State<'_, KeyStore>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for id in KEY_IDS {
        if keys.get(id).map_err(ui_err)?.is_some() {
            out.push(id.trim_start_matches("web:").to_string());
        }
    }
    Ok(out)
}

/// Store the key of a search service, or remove it with `None`. It is never handed back.
#[tauri::command]
#[specta::specta]
pub fn web_search_key_set(keys: State<'_, KeyStore>, service: String, key: Option<String>) -> Result<(), String> {
    let id = key_id(&service)?;
    match key {
        Some(k) if k.trim().is_empty() => Err("The key is empty.".into()),
        Some(k) => keys.set(id, SecretString::from(k.trim().to_string())).map_err(ui_err),
        None => keys.delete(id).map_err(ui_err),
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SkillsView {
    /// The folder for the user's own skills, whether it exists yet or not.
    pub dir: Option<String>,
    pub skills: Vec<skills::Skill>,
}

/// The user's own skills. Those of a project are read when a chat in it runs.
#[tauri::command]
#[specta::specta]
pub fn skills_list() -> SkillsView {
    let dir = instructions::global_dir();
    SkillsView {
        skills: skills::load(None, dir.as_deref()),
        dir: dir.map(|d| d.join("skills").display().to_string()),
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReadyCli {
    pub id: String,
    pub name: String,
}

/// Agent CLIs the user confirmed that are still installed at that place. Runs nothing; a changed
/// file is caught when a chat starts it.
#[tauri::command]
#[specta::specta]
pub async fn agent_clis_ready(db: State<'_, Db>) -> Result<Vec<ReadyCli>, String> {
    let confirmed = db.settings().await.map_err(ui_err)?.agent_cli_confirmed;
    Ok(agent_cli::ready(&confirmed, &agent_cli::path_dirs())
        .into_iter()
        .map(|s| ReadyCli {
            id: s.id.into(),
            name: s.name.into(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_search_services_have_web_keys() {
        assert_eq!(key_id("brave").unwrap(), "web:brave");
        assert!(key_id("searxng").is_err() && key_id("../openai").is_err());
    }
}
