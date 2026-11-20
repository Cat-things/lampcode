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

/// App settings. Never holds secrets: keys live in the key store.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme: Theme,
    pub update_check: UpdateCheck,
    /// Provider ids in the order the user dragged them in the rail.
    pub provider_order: Vec<String>,
    pub disabled_providers: Vec<String>,
    /// Keyless providers on remote hosts the user explicitly turned on. They get
    /// no traffic until listed here.
    pub remote_optin: Vec<String>,
    /// Selected endpoint variant per provider id (variant id from the preset).
    /// Missing or unknown means the preset's main base URL.
    pub provider_variant: BTreeMap<String, String>,
    /// Starred models as `provider_id/model_id`.
    pub favorite_models: Vec<String>,
    pub last_model: Option<ModelRef>,
    /// Non-secret per-provider values for URL placeholders, by provider id
    /// then param id (for example an account id). Never holds secrets.
    pub provider_params: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
}
