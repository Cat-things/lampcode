use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

/// Answer to the one-time first-launch question about update checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum UpdateCheck {
    #[default]
    NotAsked,
    Enabled,
    Disabled,
}

/// Settings written before consent was tied to a host stored `remote_optin` as a
/// list of provider ids. Those entries name no host, so they are dropped (the user
/// is asked again) instead of failing to load the whole settings file.
fn remote_optin_compat<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        Map(BTreeMap<String, String>),
        Legacy(serde::de::IgnoredAny),
    }
    Ok(match Either::deserialize(d)? {
        Either::Map(m) => m,
        Either::Legacy(_) => BTreeMap::new(),
    })
}

/// App settings. Never holds secrets: keys live in the key store.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: Theme,
    pub update_check: UpdateCheck,
    /// Provider ids in the order the user dragged them in the rail.
    pub provider_order: Vec<String>,
    pub disabled_providers: Vec<String>,
    /// Keyless providers on remote hosts the user explicitly turned on: provider id
    /// to the host that was consented to. Consent covers that host only, so a variant
    /// or preset change to another host asks again.
    #[serde(deserialize_with = "remote_optin_compat")]
    #[specta(type = BTreeMap<String, String>)]
    pub remote_optin: BTreeMap<String, String>,
    /// Selected endpoint variant per provider id (variant id from the preset).
    /// Missing or unknown means the preset's main base URL.
    pub provider_variant: BTreeMap<String, String>,
    /// Starred models as `provider_id/model_id`.
    pub favorite_models: Vec<String>,
    pub last_model: Option<ModelRef>,
    /// Non-secret per-provider values for URL placeholders, by provider id
    /// then param id (for example an account id). Never holds secrets.
    pub provider_params: BTreeMap<String, BTreeMap<String, String>>,
    /// Agent CLIs the user confirmed running: binary path to the version, SHA-256 and size that
    /// were confirmed (plus the auth variables the user opted in to passing). A changed path,
    /// version or file is not matched, so it asks again.
    pub agent_cli_confirmed: BTreeMap<String, crate::providers::adapters::agent_cli::Confirmation>,
    /// Hidden achievements already shown (so each toast appears once).
    pub achievements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_list_shaped_remote_optin_loads_as_not_consented() {
        let s: Settings = serde_json::from_str(r#"{"remoteOptin":["freehost"],"theme":"light"}"#).unwrap();
        assert!(s.remote_optin.is_empty());
        assert_eq!(s.theme, Theme::Light);
    }

    #[test]
    fn host_keyed_remote_optin_round_trips() {
        let s: Settings = serde_json::from_str(r#"{"remoteOptin":{"freehost":"free.example.com"}}"#).unwrap();
        assert_eq!(
            s.remote_optin.get("freehost").map(String::as_str),
            Some("free.example.com")
        );
    }
}
