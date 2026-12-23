use crate::providers::adapters::agent_cli::Confirmation;
use crate::providers::chain::Chain;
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

/// Confirmations saved by the first version of this field were `path -> version`. They carry no
/// file hash, so they are dropped (the user confirms again) instead of failing to load the whole
/// settings file.
fn agent_cli_confirmed_compat<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Confirmation>, D::Error> {
    let raw = BTreeMap::<String, serde_json::Value>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .filter_map(|(k, v)| serde_json::from_value::<Confirmation>(v).ok().map(|c| (k, c)))
        .collect())
}

/// Settings keys (camelCase) a whole-value patch from the webview may not set. Agent CLI
/// confirmations are written by backend commands only; the per-entry maps and lists below are
/// changed one entry at a time through [`SettingsEdit`] and `remote_optin_set`, so a window's
/// stale copy can never drop an entry another writer just stored.
pub const NOT_PATCHABLE: &[&str] = &[
    "agentCliConfirmed",
    "remoteOptin",
    "providerVariant",
    "providerParams",
    "disabledProviders",
    "favoriteModels",
    "chains",
    "spendCaps",
    "mcpServers",
];

/// One change to one entry of a per-provider or per-model setting. Applied under the settings
/// lock to what is stored now, so concurrent edits of different entries all survive.
#[derive(Debug, Clone, PartialEq, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SettingsEdit {
    /// Select an endpoint variant for a provider (`None` means the preset's main base URL).
    Variant {
        provider_id: String,
        variant: Option<String>,
    },
    /// Set or clear one URL placeholder value for a provider.
    Param {
        provider_id: String,
        param_id: String,
        value: Option<String>,
    },
    /// Turn a provider off or back on.
    Disabled { provider_id: String, disabled: bool },
    /// Star or unstar a model (`provider_id/model_id`).
    Favorite { model: String, favorite: bool },
    /// Set or clear a provider's local spend cap.
    SpendCap { provider_id: String, cap: Option<SpendCap> },
}

impl SettingsEdit {
    pub fn apply(self, s: &mut Settings) {
        match self {
            SettingsEdit::Variant { provider_id, variant } => match variant {
                Some(v) => {
                    s.provider_variant.insert(provider_id, v);
                }
                None => {
                    s.provider_variant.remove(&provider_id);
                }
            },
            SettingsEdit::Param {
                provider_id,
                param_id,
                value,
            } => match value {
                Some(v) => {
                    s.provider_params.entry(provider_id).or_default().insert(param_id, v);
                }
                None => {
                    if let Some(m) = s.provider_params.get_mut(&provider_id) {
                        m.remove(&param_id);
                        if m.is_empty() {
                            s.provider_params.remove(&provider_id);
                        }
                    }
                }
            },
            SettingsEdit::Disabled { provider_id, disabled } => {
                set_member(&mut s.disabled_providers, provider_id, disabled)
            }
            SettingsEdit::Favorite { model, favorite } => set_member(&mut s.favorite_models, model, favorite),
            SettingsEdit::SpendCap { provider_id, cap } => match cap.map(SpendCap::cleaned).filter(|c| !c.is_empty()) {
                Some(c) => {
                    s.spend_caps.insert(provider_id, c);
                }
                None => {
                    s.spend_caps.remove(&provider_id);
                }
            },
        }
    }
}

fn set_member(list: &mut Vec<String>, item: String, present: bool) {
    let has = list.contains(&item);
    if present && !has {
        list.push(item);
    } else if !present {
        list.retain(|x| x != &item);
    }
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
    #[serde(deserialize_with = "agent_cli_confirmed_compat")]
    #[specta(type = BTreeMap<String, Confirmation>)]
    pub agent_cli_confirmed: BTreeMap<String, Confirmation>,
    /// Hidden achievements already shown (so each toast appears once).
    pub achievements: Vec<String>,
    /// The user's additions to the sensitive file deny list (same format as the defaults).
    pub deny_patterns: Vec<String>,
    /// Built-in danger rules the user turned off, by id.
    pub danger_disabled: Vec<String>,
    /// The user's own danger rules.
    pub danger_extra: Vec<crate::security::danger::DangerRule>,
    /// Settings > Year in review switch. Off by default means the recap is on.
    pub recap_disabled: bool,
    /// The last year whose recap opened on its own, so it auto-opens once per year.
    pub recap_shown_year: Option<i32>,
    /// The user's fallback chains (the built-in one is computed, never stored).
    pub chains: Vec<Chain>,
    /// Local spend caps by provider id.
    pub spend_caps: BTreeMap<String, SpendCap>,
    /// MCP servers the user added. Their secrets are in the key store.
    pub mcp_servers: Vec<crate::mcp::McpServer>,
    /// The agent may read web pages (each new host still asks).
    pub web_fetch: bool,
    /// The search service the agent may use; `None` means no web search.
    pub web_search: Option<crate::web::search::SearchEngine>,
    /// Chats without a new message for this many days are deleted, except pinned ones. `None`
    /// keeps everything.
    pub delete_chats_after_days: Option<u32>,
    /// Don't flash the taskbar when a turn ends or an approval waits in the background.
    pub attention_disabled: bool,
}

/// Most a provider may cost, in USD, counted on this computer. A provider at its cap is skipped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct SpendCap {
    pub daily: Option<f64>,
    pub monthly: Option<f64>,
}

impl SpendCap {
    /// Limits that are not a positive number are dropped.
    fn cleaned(self) -> Self {
        let ok = |v: Option<f64>| v.filter(|x| x.is_finite() && *x > 0.0);
        Self {
            daily: ok(self.daily),
            monthly: ok(self.monthly),
        }
    }
    fn is_empty(&self) -> bool {
        self.daily.is_none() && self.monthly.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recap_is_on_and_unseen_for_old_settings_files() {
        let s: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(!s.recap_disabled);
        assert_eq!(s.recap_shown_year, None);
    }

    #[test]
    fn old_list_shaped_remote_optin_loads_as_not_consented() {
        let s: Settings = serde_json::from_str(r#"{"remoteOptin":["freehost"],"theme":"light"}"#).unwrap();
        assert!(s.remote_optin.is_empty());
        assert_eq!(s.theme, Theme::Light);
    }

    #[test]
    fn legacy_agent_cli_confirmations_are_dropped_but_other_settings_survive() {
        let raw = r#"{"theme":"light","agentCliConfirmed":{"/bin/claude":"1.0","/bin/ok":
            {"version":"2","sha256":"ab","size":3,"envAllow":[]}}}"#;
        let s: Settings = serde_json::from_str(raw).unwrap();
        assert_eq!(s.theme, Theme::Light);
        assert_eq!(s.agent_cli_confirmed.len(), 1);
        assert!(s.agent_cli_confirmed.contains_key("/bin/ok"));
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
