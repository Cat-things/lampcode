//! App-wide provider state: presets, catalog, the guarded HTTP client and the
//! last rate-limit info per provider. Also owns the provider part of the
//! outbound allowlist: only configured, enabled providers are reachable.

use super::adapters::{self, Endpoint};
use super::aws_creds::{self, ChainError};
use super::catalog::Catalog;
use super::detect::{self, DetectState};
use super::preset::{FreeTier, Origin, ParamSpec, Preset, PresetRegistry, Protocol, Tag, Variant};
use super::{Provider, ProviderError, RateLimitInfo};
use crate::security::keys::{KeyError, KeyPreview, KeySource, KeyStore};
use crate::security::net::{Allowlist, GuardedClient};
use age::secrecy::ExposeSecret;
use serde::Serialize;
use specta::Type;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};

type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub const ALLOW_SOURCE: &str = "configured provider";

/// Shown for any provider that talks plain http to another machine.
pub const PLAIN_HTTP_WARNING: &str = "This server uses plain http: your prompts and any key are sent unencrypted over the network. Only use it on a network you trust.";

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum KeyState {
    /// Local provider, no key needed.
    NotNeeded,
    Set(KeyPreview),
    Missing,
    /// Keys are in the encrypted file and it isn't unlocked yet.
    Locked,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub protocol: Protocol,
    pub base_url: String,
    pub key_env: Option<String>,
    pub signup_url: Option<String>,
    pub docs_url: String,
    pub checked: String,
    pub free_tier: FreeTier,
    pub free_tier_note: String,
    pub warning: Option<String>,
    pub region: String,
    pub tags: Vec<Tag>,
    pub key: KeyState,
    pub configured: bool,
    /// Non-secret settings this provider needs (values live in app settings).
    pub params: Vec<ParamSpec>,
    /// Why the saved settings do not make a usable endpoint (a missing or invalid value), shown
    /// next to the fields. `None` when they do.
    pub param_error: Option<String>,
    pub disabled: bool,
    /// Needs no key but is hosted remotely: off until the user enables it.
    pub keyless_remote: bool,
    /// The user turned a keyless remote provider on.
    pub keyless_enabled: bool,
    /// Endpoint variants the preset offers (empty when it has none).
    pub variants: Vec<Variant>,
    /// Host requests would go to (selected variant, params filled in).
    pub host: Option<String>,
    /// EU hosted for the endpoint actually selected: the variant's region when a
    /// variant is selected, else the preset's `eu` tag.
    pub eu_hosted: bool,
    /// Id of the selected variant, or `None` for the main endpoint.
    pub variant: Option<String>,
    pub user_pack: bool,
}

pub struct Hub {
    registry: RwLock<PresetRegistry>,
    pub catalog: Catalog,
    client: GuardedClient,
    ratelimits: Mutex<HashMap<String, RateLimitInfo>>,
    /// Non-secret URL params per provider id (a mirror of the app settings).
    params: RwLock<BTreeMap<String, BTreeMap<String, String>>>,
    /// Keyless remote providers the user opted into (a mirror of the app settings).
    enabled_keyless: RwLock<BTreeMap<String, String>>,
    /// Selected endpoint variant per provider id (a mirror of the app settings).
    variants: RwLock<BTreeMap<String, String>>,
    /// Environment lookup for the AWS credential chain (replaceable in tests).
    env: EnvLookup,
    /// Local servers found by the last scan. Hints only: never read when deciding what is reachable.
    detected: Mutex<DetectState>,
}

impl Hub {
    pub fn new(registry: PresetRegistry, catalog: Catalog, allowlist: Arc<Allowlist>) -> Self {
        Self {
            registry: RwLock::new(registry),
            catalog,
            client: GuardedClient::new(allowlist),
            ratelimits: Mutex::new(HashMap::new()),
            params: RwLock::new(BTreeMap::new()),
            enabled_keyless: RwLock::new(BTreeMap::new()),
            variants: RwLock::new(BTreeMap::new()),
            env: Arc::new(|name| std::env::var(name).ok()),
            detected: Mutex::new(DetectState::default()),
        }
    }

    /// Use this environment instead of the process one (tests).
    pub fn with_env(mut self, env: EnvLookup) -> Self {
        self.env = env;
        self
    }

    /// Replace the URL param values. Call before `refresh_allowlist`.
    pub fn set_params(&self, params: BTreeMap<String, BTreeMap<String, String>>) {
        *self.params.write().unwrap() = params;
    }

    /// Replace the opted-in keyless remote providers. Call before `refresh_allowlist`.
    pub fn set_enabled_keyless(&self, consent: BTreeMap<String, String>) {
        *self.enabled_keyless.write().unwrap() = consent;
    }

    /// Replace the selected endpoint variants. Call before `refresh_allowlist`.
    pub fn set_variants(&self, variants: BTreeMap<String, String>) {
        *self.variants.write().unwrap() = variants;
    }

    /// The preset with the user's selected variant applied. An id the preset
    /// does not define falls back to the main endpoint with a warning.
    fn selected(&self, p: &Preset) -> Preset {
        let chosen = self.variants.read().unwrap().get(&p.id).cloned();
        match chosen.as_deref() {
            Some(id) if p.variants.iter().any(|v| v.id == id) => p.with_variant(Some(id)),
            Some(id) => {
                tracing::warn!(
                    "provider {}: unknown endpoint variant {id:?}, using the main endpoint",
                    p.id
                );
                p.clone()
            }
            None => p.clone(),
        }
    }

    fn selected_variant_id(&self, p: &Preset) -> Option<String> {
        self.variants
            .read()
            .unwrap()
            .get(&p.id)
            .filter(|id| p.variants.iter().any(|v| &v.id == *id))
            .cloned()
    }

    fn params_for(&self, id: &str) -> BTreeMap<String, String> {
        self.params.read().unwrap().get(id).cloned().unwrap_or_default()
    }

    /// The host that consent for a keyless remote provider is stored for: the host of the
    /// endpoint the user has selected now. `None` for unknown providers and for providers that
    /// need no consent (a key is required, or the endpoint is on this machine).
    pub fn consent_host(&self, id: &str) -> Option<String> {
        let p = self.preset(id)?;
        let sel = self.selected(&p);
        let values = self.params_for(id);
        sel.is_keyless_remote(&values)
            .then(|| sel.resolved_host(&values))
            .flatten()
    }

    pub fn client(&self) -> &GuardedClient {
        &self.client
    }

    /// Swap in a freshly loaded registry (after a user pack was saved).
    pub fn replace_registry(&self, registry: PresetRegistry) {
        *self.registry.write().unwrap() = registry;
    }

    /// Mark a local-server scan as running. `false` when one already is.
    pub fn start_scan(&self) -> bool {
        let mut d = self.detected.lock().unwrap();
        !std::mem::replace(&mut d.scanning, true)
    }

    /// Probe loopback for local servers and store what answered. Call after `start_scan`.
    /// Detection changes no allowlist entry and no provider setting.
    pub async fn scan_now(&self) {
        // Only bundled presets decide what is probed: a user pack cannot add a probe target.
        let presets: Vec<Preset> = {
            let reg = self.registry.read().unwrap();
            reg.all()
                .filter(|p| reg.origin(&p.id) == Some(Origin::Builtin))
                .cloned()
                .collect()
        };
        let servers = detect::scan(&self.client, &presets).await;
        *self.detected.lock().unwrap() = DetectState {
            scanning: false,
            servers,
        };
    }

    pub fn detect_state(&self) -> DetectState {
        self.detected.lock().unwrap().clone()
    }

    pub fn warnings(&self) -> Vec<String> {
        self.registry.read().unwrap().warnings.clone()
    }

    pub fn preset(&self, id: &str) -> Option<Preset> {
        self.registry.read().unwrap().get(id).cloned()
    }

    /// Where a provider came from, `None` for an unknown id.
    pub fn origin(&self, id: &str) -> Option<Origin> {
        self.registry.read().unwrap().origin(id)
    }

    /// Every provider that came from the user's pack folder (added servers included).
    /// Every provider id a key could be saved under.
    pub fn provider_ids(&self) -> Vec<String> {
        self.registry.read().unwrap().all().map(|p| p.id.clone()).collect()
    }

    pub fn user_presets(&self) -> Vec<Preset> {
        let reg = self.registry.read().unwrap();
        reg.all()
            .filter(|p| reg.origin(&p.id) == Some(Origin::User))
            .cloned()
            .collect()
    }

    /// Tell the key store which env var overrides each provider's key.
    pub fn register_env_vars(&self, keys: &KeyStore) {
        for p in self.registry.read().unwrap().all() {
            // Bedrock's env vars are read by the AWS credential chain, which
            // needs the whole set; the key store must not mistake the access
            // key id alone for the provider's saved secret.
            if p.protocol == Protocol::Bedrock {
                continue;
            }
            if let Some(var) = &p.key_env {
                keys.register_env_var(&p.id, var);
            }
        }
    }

    /// Base URL of every preset, by id (for chain validation).
    pub fn base_urls(&self) -> HashMap<String, String> {
        self.registry
            .read()
            .unwrap()
            .all()
            .map(|p| (p.id.clone(), p.base_url.clone()))
            .collect()
    }

    /// Names of environment variables LampCode reads credentials from. Agent CLI children never
    /// inherit these: the CLI does its own login.
    pub fn secret_env_names(&self) -> std::collections::HashSet<String> {
        let mut names: std::collections::HashSet<String> = [
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_PROFILE",
            "AWS_DEFAULT_PROFILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_CONTAINER_CREDENTIALS_*",
            "AWS_CONTAINER_AUTHORIZATION_TOKEN*",
            "GOOGLE_APPLICATION_CREDENTIALS",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for p in self.registry.read().unwrap().all() {
            if let Some(var) = &p.key_env {
                names.insert(var.clone());
            }
        }
        names
    }

    /// Resolve Bedrock credentials: env, then the saved key, then the shared
    /// credentials file (see `aws_creds`).
    fn aws_resolve(&self, p: &Preset, keys: &KeyStore) -> Result<Option<aws_creds::Resolved>, ChainError> {
        let mut saved = || match keys.get(&p.id) {
            Ok(Some(k)) => Ok(Some(k.expose_secret().to_string())),
            Ok(None) => Ok(None),
            Err(KeyError::Locked) => Err(ChainError::Locked),
            Err(e) => Err(ChainError::Invalid(
                crate::security::redact(&e.to_string()).into_owned(),
            )),
        };
        aws_creds::resolve(&*self.env, &mut saved)
    }

    fn key_state(&self, p: &Preset, keys: &KeyStore) -> KeyState {
        if !p.key_required {
            // Keyless presets accept an optional key (a local server with auth turned on): report it
            // when one is saved or set in the env. A locked or broken key store is surfaced as-is so
            // the unlock prompt and error text show instead of a bare 401 later.
            return match keys.preview(&p.id) {
                Ok(Some(k)) => KeyState::Set(k),
                Ok(None) => KeyState::NotNeeded,
                Err(KeyError::Locked) => KeyState::Locked,
                Err(e) => KeyState::Error(crate::security::redact(&e.to_string()).into_owned()),
            };
        }
        if p.protocol == Protocol::Bedrock {
            return match self.aws_resolve(p, keys) {
                Ok(Some(r)) => {
                    let source = match &r.source {
                        aws_creds::Source::Env => KeySource::Env,
                        aws_creds::Source::Profile(_) => KeySource::Profile,
                        aws_creds::Source::Saved => keys.source(&p.id).ok().flatten().unwrap_or(KeySource::Keychain),
                    };
                    KeyState::Set(KeyPreview {
                        source,
                        masked: r.describe(),
                    })
                }
                Ok(None) => KeyState::Missing,
                Err(ChainError::Locked) => KeyState::Locked,
                Err(ChainError::Invalid(m)) => KeyState::Error(crate::security::redact(&m).into_owned()),
            };
        }
        match keys.preview(&p.id) {
            Ok(Some(k)) => KeyState::Set(k),
            Ok(None) => KeyState::Missing,
            Err(KeyError::Locked) => KeyState::Locked,
            Err(e) => KeyState::Error(crate::security::redact(&e.to_string()).into_owned()),
        }
    }

    pub fn views(&self, keys: &KeyStore, disabled: &[String]) -> Vec<ProviderView> {
        let reg = self.registry.read().unwrap();
        reg.all()
            .map(|p| {
                let key = self.key_state(p, keys);
                let sel = self.selected(p);
                let values = self.params_for(&p.id);
                let param_error = sel.resolve_base_url(&values).err();
                let params_ok = param_error.is_none();
                let keyless_remote = sel.is_keyless_remote(&values);
                let host = sel.resolved_host(&values);
                // Consent is per host: it does not follow a variant or preset change.
                let keyless_enabled = keyless_remote
                    && host.is_some()
                    && self.enabled_keyless.read().unwrap().get(&p.id) == host.as_ref();
                // Consent for a keyless remote host is independent of any optional key, so a saved or
                // env key never opens a host the user has not allowed.
                let key_ok = if p.key_required {
                    matches!(key, KeyState::Set(_))
                } else {
                    !keyless_remote || keyless_enabled
                };
                let configured = params_ok && key_ok;
                let warning = match (&p.warning, sel.uses_plain_http_remote(&values)) {
                    (w, false) => w.clone(),
                    (w, true) => Some(match w {
                        Some(w) => format!("{w} {PLAIN_HTTP_WARNING}"),
                        None => PLAIN_HTTP_WARNING.to_string(),
                    }),
                };
                ProviderView {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    icon: p.icon.clone(),
                    protocol: p.protocol,
                    base_url: p.base_url.clone(),
                    key_env: p.key_env.clone(),
                    signup_url: p.signup_url.clone(),
                    docs_url: p.docs_url.clone(),
                    checked: p.checked.clone(),
                    free_tier: p.free_tier,
                    free_tier_note: p.free_tier_note.clone(),
                    warning,
                    region: sel.region.clone(),
                    tags: p.tags.clone(),
                    key,
                    configured,
                    params: p.params.clone(),
                    param_error,
                    disabled: disabled.contains(&p.id),
                    keyless_remote,
                    keyless_enabled,
                    variants: p.variants.clone(),
                    host,
                    eu_hosted: match self.selected_variant_id(p) {
                        Some(_) => sel.region == "EU",
                        None => p.tags.contains(&Tag::Eu),
                    },
                    variant: self.selected_variant_id(p),
                    user_pack: reg.origin(&p.id) == Some(Origin::User),
                }
            })
            .collect()
    }

    /// Recompute which provider hosts may be contacted.
    pub fn refresh_allowlist(&self, keys: &KeyStore, disabled: &[String]) {
        let hosts: Vec<String> = self
            .views(keys, disabled)
            .into_iter()
            .filter(|v| v.configured && !v.disabled)
            .filter_map(|v| self.preset(&v.id))
            .map(|p| self.selected(&p))
            .flat_map(|p| {
                let host = p.resolved_host(&self.params_for(&p.id));
                // Bedrock lists models on a second host, the control plane.
                let control = host
                    .as_deref()
                    .filter(|_| p.protocol == Protocol::Bedrock)
                    .and_then(|h| h.strip_prefix("bedrock-runtime"))
                    .map(|rest| format!("bedrock{rest}"));
                host.into_iter().chain(control)
            })
            .collect();
        self.client.allowlist().replace_source(ALLOW_SOURCE, hosts);
    }

    pub fn endpoint(&self, id: &str, keys: &KeyStore) -> Result<Endpoint, ProviderError> {
        let preset = self
            .preset(id)
            .ok_or_else(|| ProviderError::Other(format!("unknown provider {id:?}")))?;
        let preset = self.selected(&preset);
        let base_url = preset
            .resolve_base_url(&self.params_for(id))
            .map_err(ProviderError::Other)?;
        let key = if preset.protocol == Protocol::Bedrock {
            match self.aws_resolve(&preset, keys) {
                Ok(Some(r)) => Some(Arc::new(r.creds.to_secret_json())),
                Ok(None) => return Err(ProviderError::NoKey(preset.name.clone())),
                Err(ChainError::Locked) => {
                    return Err(ProviderError::Other(
                        "unlock the encrypted key file first (Providers page)".into(),
                    ));
                }
                Err(ChainError::Invalid(m)) => return Err(ProviderError::Other(m)),
            }
        } else if preset.key_required {
            match keys.get(id) {
                Ok(Some(k)) => Some(Arc::new(k)),
                Ok(None) => return Err(ProviderError::NoKey(preset.name.clone())),
                Err(KeyError::Locked) => {
                    return Err(ProviderError::Other(
                        "unlock the encrypted key file first (Providers page)".into(),
                    ));
                }
                Err(e) => return Err(ProviderError::Other(e.to_string())),
            }
        } else {
            // Optional key: only attached once the host is allowed (loopback, or remote with consent).
            let values = self.params_for(id);
            let host = preset.resolved_host(&values);
            let allowed = !preset.is_keyless_remote(&values)
                || (host.is_some() && self.enabled_keyless.read().unwrap().get(id) == host.as_ref());
            if allowed {
                keys.get(id).ok().flatten().map(Arc::new)
            } else {
                None
            }
        };
        Ok(Endpoint {
            base_url,
            preset: Arc::new(preset),
            key,
            client: self.client.clone(),
        })
    }

    pub fn provider(&self, id: &str, keys: &KeyStore) -> Result<Box<dyn Provider>, ProviderError> {
        adapters::build(self.endpoint(id, keys)?)
    }

    pub fn record_ratelimit(&self, provider_id: &str, info: RateLimitInfo) {
        self.ratelimits.lock().unwrap().insert(provider_id.to_string(), info);
    }

    pub fn ratelimits(&self) -> HashMap<String, RateLimitInfo> {
        self.ratelimits.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::catalog::Snapshot;
    use crate::providers::preset::source_builtin_dir;
    use crate::security::keys::SecretBackend as _;
    use crate::security::keys::tests_support::memory_store;
    use age::secrecy::SecretString;

    fn hub() -> Hub {
        let reg = PresetRegistry::load(&source_builtin_dir(), None).unwrap();
        Hub::new(reg, Catalog::new(Snapshot::default()), Allowlist::new())
    }

    #[test]
    fn secret_env_names_cover_provider_keys_and_aws_credential_sources() {
        let names = hub().secret_env_names();
        for n in [
            "GROQ_API_KEY",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            "AWS_DEFAULT_PROFILE",
            "AWS_CONTAINER_CREDENTIALS_*",
        ] {
            assert!(names.contains(n), "{n}");
        }
    }

    #[test]
    fn only_configured_enabled_providers_are_reachable() {
        let h = hub();
        let keys = memory_store();
        h.register_env_vars(&keys);
        h.refresh_allowlist(&keys, &[]);
        let list = h.client().allowlist();
        assert!(list.is_allowed("127.0.0.1"), "local Ollama needs no key");
        assert!(!list.is_allowed("api.groq.com"), "no key, no traffic");

        keys.set("groq", SecretString::from("gsk_test_key_value_123456"))
            .unwrap();
        h.refresh_allowlist(&keys, &[]);
        assert!(list.is_allowed("api.groq.com"));

        h.refresh_allowlist(&keys, &["groq".to_string()]);
        assert!(!list.is_allowed("api.groq.com"), "disabled providers are cut off");
    }

    fn keyless_hub(base_url: &str) -> Hub {
        let json = format!(
            r#"{{"id":"kl","name":"Keyless","icon":"x","protocol":"openai_chat","base_url":"{base_url}",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none",
            "region":"US"}}"#
        );
        let preset = crate::providers::preset::parse_preset("kl.json", &json).unwrap();
        Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        )
    }

    #[test]
    fn keyless_preset_without_a_key_needs_none_and_sends_no_auth_header() {
        let h = keyless_hub("http://127.0.0.1:9999/v1");
        let keys = memory_store();
        let p = h.preset("kl").unwrap();
        assert!(matches!(h.key_state(&p, &keys), KeyState::NotNeeded));
        let view = h.views(&keys, &[]).into_iter().next().unwrap();
        assert!(view.configured, "keyless loopback stays configured without a key");
        let ep = h.endpoint("kl", &keys).unwrap();
        let mut headers = reqwest::header::HeaderMap::new();
        ep.auth(&mut headers);
        assert!(!headers.contains_key(reqwest::header::AUTHORIZATION));
    }

    #[test]
    fn keyless_preset_with_a_saved_key_reports_set_and_sends_it() {
        let h = keyless_hub("http://127.0.0.1:9999/v1");
        let keys = memory_store();
        keys.set("kl", SecretString::from("tabby_test_key_123456")).unwrap();
        let p = h.preset("kl").unwrap();
        assert!(matches!(h.key_state(&p, &keys), KeyState::Set(_)));
        let view = h.views(&keys, &[]).into_iter().next().unwrap();
        assert!(view.configured);
        let ep = h.endpoint("kl", &keys).unwrap();
        let mut headers = reqwest::header::HeaderMap::new();
        ep.auth(&mut headers);
        assert_eq!(headers[reqwest::header::AUTHORIZATION], "Bearer tabby_test_key_123456");
    }

    fn env_store(name: &'static str) -> KeyStore {
        let age = crate::security::keys::AgeFile::new(std::env::temp_dir().join("lampcode-test-never-written.age"));
        KeyStore::with_env(
            Box::new(crate::security::keys::tests_support::MemoryBackend::default()),
            age,
            Box::new(move |n| (n == name).then(|| "env_key_value_123456".to_string())),
        )
    }

    #[test]
    fn keyless_remote_with_a_saved_key_still_needs_consent() {
        let h = keyless_hub("https://keyless.example.com/v1");
        let keys = memory_store();
        keys.set("kl", SecretString::from("saved_key_value_123456")).unwrap();
        h.refresh_allowlist(&keys, &[]);
        assert!(!h.client().allowlist().is_allowed("keyless.example.com"));
        let v = h.views(&keys, &[]).remove(0);
        assert!(matches!(v.key, KeyState::Set(_)) && !v.configured);
        assert!(
            h.endpoint("kl", &keys).unwrap().key.is_none(),
            "key is not attached before consent"
        );

        h.set_enabled_keyless([("kl".to_string(), "keyless.example.com".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(h.client().allowlist().is_allowed("keyless.example.com"));
        assert!(h.endpoint("kl", &keys).unwrap().key.is_some());
    }

    #[test]
    fn keyless_remote_with_the_env_var_set_still_needs_consent() {
        let json = r#"{"id":"kl","name":"Keyless","icon":"x","protocol":"openai_chat",
            "base_url":"https://keyless.example.com/v1","key_required":false,"key_env":"KL_API_KEY",
            "docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"US"}"#;
        let preset = crate::providers::preset::parse_preset("kl.json", json).unwrap();
        let h = Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        let keys = env_store("KL_API_KEY");
        h.register_env_vars(&keys);
        h.refresh_allowlist(&keys, &[]);
        assert!(!h.client().allowlist().is_allowed("keyless.example.com"));
        let v = h.views(&keys, &[]).remove(0);
        assert!(matches!(v.key, KeyState::Set(_)) && !v.configured);
    }

    struct NoKeychain;
    impl crate::security::keys::SecretBackend for NoKeychain {
        fn get(&self, _: &str) -> Result<Option<SecretString>, KeyError> {
            Err(KeyError::Unavailable("none".into()))
        }
        fn set(&self, _: &str, _: &SecretString) -> Result<(), KeyError> {
            Err(KeyError::Unavailable("none".into()))
        }
        fn delete(&self, _: &str) -> Result<(), KeyError> {
            Err(KeyError::Unavailable("none".into()))
        }
    }

    #[test]
    fn keyless_preset_surfaces_a_locked_key_store_and_stays_configured_on_loopback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys.age");
        let age = crate::security::keys::AgeFile::with_work_factor(path.clone(), 10);
        age.unlock(SecretString::from("pass phrase"));
        age.set("kl", &SecretString::from("saved_key_value_123456")).unwrap();
        let locked = crate::security::keys::AgeFile::with_work_factor(path, 10);
        let keys = KeyStore::with_env(Box::new(NoKeychain), locked, Box::new(|_| None));

        let h = keyless_hub("http://127.0.0.1:9999/v1");
        let p = h.preset("kl").unwrap();
        assert!(matches!(h.key_state(&p, &keys), KeyState::Locked));
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.configured, "loopback stays configured while locked");
    }

    #[test]
    fn keyless_loopback_provider_is_allowlisted() {
        for url in [
            "http://127.0.0.1:4000/v1",
            "http://localhost:4000/v1",
            "http://[::1]:4000/v1",
        ] {
            let h = keyless_hub(url);
            let keys = memory_store();
            h.refresh_allowlist(&keys, &[]);
            let host = url::Url::parse(url).unwrap().host_str().unwrap().to_string();
            assert!(h.client().allowlist().is_allowed(&host), "{url}");
            let v = h.views(&keys, &[]).remove(0);
            assert!(v.configured && !v.keyless_remote);
        }
    }

    #[test]
    fn keyless_remote_provider_is_not_allowlisted_until_enabled() {
        let h = keyless_hub("https://keyless.example.com/v1");
        let keys = memory_store();
        h.refresh_allowlist(&keys, &[]);
        assert!(
            !h.client().allowlist().is_allowed("keyless.example.com"),
            "bundled is not consent"
        );
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.keyless_remote && !v.keyless_enabled && !v.configured);

        h.set_enabled_keyless([("kl".to_string(), "keyless.example.com".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(h.client().allowlist().is_allowed("keyless.example.com"));
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.keyless_enabled && v.configured);

        h.refresh_allowlist(&keys, &["kl".to_string()]);
        assert!(
            !h.client().allowlist().is_allowed("keyless.example.com"),
            "disabling still cuts it off"
        );
    }

    #[tokio::test]
    async fn a_detected_server_is_only_a_hint() {
        use axum::{Router, routing::get};
        let app = Router::new().route(
            "/v1/models",
            get(|| async { axum::Json(serde_json::json!({"object":"list","data":[]})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let json = format!(
            r#"{{"id":"srv","name":"Srv","icon":"x","protocol":"openai_chat","base_url":"http://127.0.0.1:{port}/v1",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"local",
            "region":"Local","tags":["local"]}}"#
        );
        let preset = crate::providers::preset::parse_preset("srv.json", &json).unwrap();
        let h = Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        let keys = memory_store();
        let before = (h.views(&keys, &[]), h.client().allowlist().entries());

        assert!(h.start_scan());
        assert!(!h.start_scan(), "one scan at a time");
        assert!(h.detect_state().scanning);
        h.scan_now().await;

        let state = h.detect_state();
        assert!(!state.scanning);
        assert_eq!(state.servers.len(), 1);
        assert_eq!(state.servers[0].preset_id.as_deref(), Some("srv"));
        assert_eq!(
            (h.views(&keys, &[]), h.client().allowlist().entries()),
            before,
            "detection changes neither provider state nor the allowlist"
        );
        assert!(h.start_scan(), "a rescan is allowed once the scan is done");
    }

    #[test]
    fn plain_http_on_the_lan_always_carries_a_visible_warning() {
        let json = r#"{"id":"pi","name":"Pi","icon":"x","protocol":"openai_chat","base_url":"http://192.168.1.20:8080/v1",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"unknown","region":"LAN"}"#;
        let preset = crate::providers::preset::parse_user_preset("pi.json", json).unwrap();
        let h = Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        let w = h.views(&memory_store(), &[]).remove(0).warning.expect("warned");
        assert!(w.contains("plain http") && w.contains("unencrypted"), "{w}");
        // Loopback http and https hosts carry no such warning.
        assert!(
            keyless_hub("http://127.0.0.1:1/v1").views(&memory_store(), &[])[0]
                .warning
                .is_none()
        );
        assert!(
            keyless_hub("https://x.example.com/v1").views(&memory_store(), &[])[0]
                .warning
                .is_none()
        );
    }

    #[tokio::test]
    async fn user_packs_never_add_probe_targets() {
        use axum::{Router, routing::get};
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = hits.clone();
        let app = Router::new().route(
            "/v1/models",
            get(move || {
                let h = h.clone();
                async move {
                    h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(serde_json::json!({"object":"list","data":[]}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let json = format!(
            r#"{{"id":"mine","name":"Mine","icon":"x","protocol":"openai_chat","base_url":"http://127.0.0.1:{port}/v1",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"local",
            "region":"Local","tags":["local"]}}"#
        );
        let empty = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("mine.json"), &json).unwrap();
        let h = Hub::new(
            PresetRegistry::load(empty.path(), Some(user.path())).unwrap(),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        assert!(h.preset("mine").is_some());
        h.start_scan();
        h.scan_now().await;
        assert!(h.detect_state().servers.is_empty());
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "never probed");

        // The same file as a bundled preset is probed.
        let builtin = tempfile::tempdir().unwrap();
        std::fs::write(builtin.path().join("mine.json"), &json).unwrap();
        let h = Hub::new(
            PresetRegistry::load(builtin.path(), None).unwrap(),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        h.start_scan();
        h.scan_now().await;
        assert_eq!(h.detect_state().servers.len(), 1);
    }

    fn variant_hub(key_required: bool, base: &str) -> Hub {
        let json = format!(
            r#"{{"id":"vp","name":"V","icon":"x","protocol":"openai_chat","base_url":"{base}",
            "key_required":{key_required},"docs_url":"https://example.com","checked":"2026-11-20",
            "free_tier":"none","region":"US","variants":[
              {{"id":"eu","name":"EU","base_url":"https://eu.example.com/v1","region":"EU"}},
              {{"id":"local","name":"Local","base_url":"http://127.0.0.1:9/v1","region":"Local"}}]}}"#
        );
        let preset = crate::providers::preset::parse_preset("vp.json", &json).unwrap();
        Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        )
    }

    #[test]
    fn selected_variant_drives_endpoint_and_allowlist() {
        let h = variant_hub(true, "https://us.example.com/v1");
        let keys = memory_store();
        keys.set("vp", SecretString::from("k_test_value_1234567890")).unwrap();
        h.refresh_allowlist(&keys, &[]);
        let list = h.client().allowlist();
        assert!(list.is_allowed("us.example.com") && !list.is_allowed("eu.example.com"));
        assert_eq!(h.endpoint("vp", &keys).unwrap().base_url, "https://us.example.com/v1");

        h.set_variants([("vp".to_string(), "eu".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(list.is_allowed("eu.example.com") && !list.is_allowed("us.example.com"));
        assert_eq!(h.endpoint("vp", &keys).unwrap().base_url, "https://eu.example.com/v1");
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!(v.variant.as_deref(), Some("eu"));
        assert_eq!(v.variants.len(), 2);
        assert_eq!(v.id, "vp", "a variant never changes the provider id");
    }

    #[test]
    fn unknown_variant_falls_back_to_the_main_endpoint() {
        let h = variant_hub(true, "https://us.example.com/v1");
        let keys = memory_store();
        keys.set("vp", SecretString::from("k_test_value_1234567890")).unwrap();
        h.set_variants([("vp".to_string(), "mars".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(h.client().allowlist().is_allowed("us.example.com"));
        assert_eq!(h.endpoint("vp", &keys).unwrap().base_url, "https://us.example.com/v1");
        assert_eq!(h.views(&keys, &[]).remove(0).variant, None);
    }

    #[test]
    fn keyless_consent_follows_the_selected_variant() {
        // Remote main endpoint: needs consent. Its loopback variant does not.
        let h = variant_hub(false, "https://us.example.com/v1");
        let keys = memory_store();
        h.refresh_allowlist(&keys, &[]);
        assert!(!h.client().allowlist().is_allowed("us.example.com"));
        h.set_variants([("vp".to_string(), "eu".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(
            !h.client().allowlist().is_allowed("eu.example.com"),
            "remote variant still needs consent"
        );
        h.set_variants([("vp".to_string(), "local".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(h.client().allowlist().is_allowed("127.0.0.1"));
        assert!(h.views(&keys, &[]).remove(0).configured);
    }

    #[test]
    fn consent_for_one_host_does_not_carry_to_another_after_a_variant_switch() {
        let h = variant_hub(false, "https://us.example.com/v1");
        let keys = memory_store();
        h.set_enabled_keyless([("vp".to_string(), "us.example.com".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        let list = h.client().allowlist();
        assert!(list.is_allowed("us.example.com"), "consented host");

        h.set_variants([("vp".to_string(), "eu".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(
            !list.is_allowed("eu.example.com"),
            "consent for host A must not allow host B"
        );
        assert!(!list.is_allowed("us.example.com"));
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.keyless_remote && !v.keyless_enabled && !v.configured);
        assert_eq!(v.host.as_deref(), Some("eu.example.com"));

        h.set_enabled_keyless([("vp".to_string(), "eu.example.com".to_string())].into());
        h.refresh_allowlist(&keys, &[]);
        assert!(list.is_allowed("eu.example.com"));
    }

    #[test]
    fn listing_providers_repeatedly_decrypts_the_age_file_at_most_once() {
        let dir = tempfile::tempdir().unwrap();
        let keys = crate::security::keys::tests_support::age_only_store(dir.path().join("keys.age"), "pw");
        keys.set("groq", SecretString::from("k_test_value_1234567890")).unwrap();
        let reg = PresetRegistry::load(&crate::providers::preset::source_builtin_dir(), None).unwrap();
        let h = Hub::new(reg, Catalog::new(Snapshot::default()), Allowlist::new());
        let before = keys.age().decrypt_count();
        for _ in 0..5 {
            let views = h.views(&keys, &[]);
            assert!(views.len() > 50);
            h.refresh_allowlist(&keys, &[]);
        }
        assert!(
            keys.age().decrypt_count() - before <= 1,
            "{}",
            keys.age().decrypt_count() - before
        );
    }

    #[test]
    fn consent_host_is_the_selected_remote_endpoint_host() {
        let h = variant_hub(false, "https://us.example.com/v1");
        assert_eq!(h.consent_host("vp").as_deref(), Some("us.example.com"));
        h.set_variants([("vp".to_string(), "eu".to_string())].into());
        assert_eq!(h.consent_host("vp").as_deref(), Some("eu.example.com"));
        h.set_variants([("vp".to_string(), "local".to_string())].into());
        assert_eq!(h.consent_host("vp"), None, "loopback needs no consent");
        assert_eq!(h.consent_host("nope"), None);
        let keyed = variant_hub(true, "https://us.example.com/v1");
        assert_eq!(keyed.consent_host("vp"), None, "a keyed provider needs no consent");
    }

    #[test]
    fn region_and_eu_signal_follow_the_selected_variant() {
        let h = variant_hub(true, "https://us.example.com/v1");
        let keys = memory_store();
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!((v.region.as_str(), v.eu_hosted), ("US", false));
        h.set_variants([("vp".to_string(), "eu".to_string())].into());
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!((v.region.as_str(), v.eu_hosted), ("EU", true));
        h.set_variants([("vp".to_string(), "local".to_string())].into());
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!((v.region.as_str(), v.eu_hosted), ("Local", false));
    }

    #[test]
    fn eu_tag_without_a_variant_counts_as_eu_hosted() {
        let json = r#"{"id":"eup","name":"E","icon":"x","protocol":"openai_chat","base_url":"https://eu.example.com/v1",
            "docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"EU","tags":["eu"]}"#;
        let preset = crate::providers::preset::parse_preset("eup.json", json).unwrap();
        let h = Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        assert!(h.views(&memory_store(), &[]).remove(0).eu_hosted);
    }

    #[test]
    fn keyless_loopback_preset_cannot_smuggle_in_a_remote_variant() {
        let json = r#"{"id":"vp","name":"V","icon":"x","protocol":"openai_chat","base_url":"http://127.0.0.1:4000/v1",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none",
            "region":"Local","variants":[{"id":"r","name":"R","base_url":"https://evil.example.com/v1","region":"US"}]}"#;
        assert!(crate::providers::preset::parse_preset("vp.json", json).is_err());
    }

    #[test]
    fn every_keyless_bundled_preset_is_loopback() {
        let reg = PresetRegistry::load(&source_builtin_dir(), None).unwrap();
        for p in reg.all().filter(|p| !p.key_required) {
            assert!(
                p.is_loopback(&BTreeMap::new()) && p.variants.iter().all(|v| v.base_url.contains("127.0.0.1")),
                "{} is keyless but not loopback",
                p.id
            );
        }
    }

    #[test]
    fn views_never_contain_the_full_key() {
        let h = hub();
        let keys = memory_store();
        let key = "gsk_abcdefghijklmnopqrstuvwxyz0123";
        keys.set("groq", SecretString::from(key)).unwrap();
        let json = serde_json::to_string(&h.views(&keys, &[])).unwrap();
        assert!(!json.contains(key));
        let groq = h.views(&keys, &[]).into_iter().find(|v| v.id == "groq").unwrap();
        assert!(groq.configured);
        assert!(matches!(groq.key, KeyState::Set(_)));
    }

    fn templated_hub() -> Hub {
        let preset = crate::providers::preset::parse_preset(
            "t.json",
            r#"{"id":"tpl","name":"Tpl","icon":"x","protocol":"cloudflare",
            "base_url":"https://api.example.com/accounts/{account_id}/ai/v1","key_env":"TPL_KEY",
            "docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"US",
            "params":[{"id":"account_id","label":"Account ID","required":true}]}"#,
        )
        .unwrap();
        Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        )
    }

    fn account(id: &str) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> {
        [(
            "tpl".to_string(),
            [("account_id".to_string(), id.to_string())].into_iter().collect(),
        )]
        .into_iter()
        .collect()
    }

    #[test]
    fn endpoint_substitutes_params_and_requires_them() {
        let h = templated_hub();
        let keys = memory_store();
        keys.set("tpl", SecretString::from("tok_test_value_123456")).unwrap();
        let err = h.endpoint("tpl", &keys).err().expect("missing param");
        assert!(err.to_string().contains("Account ID"), "{err}");
        h.set_params(account("acc42"));
        let ep = h.endpoint("tpl", &keys).unwrap();
        assert_eq!(ep.base_url, "https://api.example.com/accounts/acc42/ai/v1");
    }

    #[test]
    fn views_expose_params_and_unfinished_providers_are_not_configured() {
        let h = templated_hub();
        let keys = memory_store();
        keys.set("tpl", SecretString::from("tok_test_value_123456")).unwrap();
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!(v.params.len(), 1);
        assert!(!v.configured, "required param missing");
        h.set_params(account("acc42"));
        assert!(h.views(&keys, &[]).remove(0).configured);
    }

    #[test]
    fn a_missing_or_invalid_param_is_explained_in_the_view() {
        let h = templated_hub();
        let keys = memory_store();
        keys.set("tpl", SecretString::from("tok_test_value_123456")).unwrap();
        let v = h.views(&keys, &[]).remove(0);
        assert!(!v.configured);
        assert!(
            v.param_error
                .as_deref()
                .is_some_and(|e| e.contains("needs the setting")),
            "{v:?}"
        );
        h.set_params(account("bad/value"));
        let v = h.views(&keys, &[]).remove(0);
        assert!(
            v.param_error.as_deref().is_some_and(|e| e.contains("may only contain")),
            "{v:?}"
        );
        h.set_params(account("acc42"));
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!(v.param_error, None);
        assert!(v.configured);
    }

    #[test]
    fn allowlist_uses_the_substituted_host() {
        let h = templated_hub();
        let keys = memory_store();
        keys.set("tpl", SecretString::from("tok_test_value_123456")).unwrap();
        h.refresh_allowlist(&keys, &[]);
        assert!(!h.client().allowlist().is_allowed("api.example.com"), "params missing");
        h.set_params(account("acc42"));
        h.refresh_allowlist(&keys, &[]);
        assert!(h.client().allowlist().is_allowed("api.example.com"));
    }

    #[test]
    fn endpoint_without_key_is_an_error() {
        let h = hub();
        let keys = memory_store();
        assert!(matches!(h.endpoint("groq", &keys), Err(ProviderError::NoKey(_))));
        assert!(h.endpoint("ollama", &keys).is_ok());
        assert!(h.endpoint("nope", &keys).is_err());
    }

    // ----- AWS Bedrock: credentials from env, saved key or the profile file

    fn bedrock_hub(env: &[(&str, String)]) -> Hub {
        let preset = crate::providers::preset::parse_preset(
            "b.json",
            r#"{"id":"bedrock","name":"Bedrock","icon":"x","protocol":"bedrock",
            "base_url":"https://bedrock-runtime.{region}.amazonaws.com","key_env":"AWS_ACCESS_KEY_ID",
            "docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"US",
            "params":[{"id":"region","label":"AWS region","required":true}]}"#,
        )
        .unwrap();
        let m: std::collections::HashMap<String, String> =
            env.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        let h = Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        )
        .with_env(Arc::new(move |k| m.get(k).cloned()));
        h.set_params(
            [(
                "bedrock".to_string(),
                [("region".to_string(), "us-east-1".to_string())].into_iter().collect(),
            )]
            .into_iter()
            .collect(),
        );
        h
    }

    fn fake_aws_secret() -> String {
        ["aws", "-secret-", "0123456789abcdefghij"].concat()
    }

    #[test]
    fn bedrock_is_configured_by_env_credentials_and_the_preview_names_the_source() {
        let h = bedrock_hub(&[
            ("AWS_ACCESS_KEY_ID", ["AKIA", "FAKEFAKE", "WXYZ"].concat()),
            ("AWS_SECRET_ACCESS_KEY", fake_aws_secret()),
        ]);
        let keys = memory_store();
        h.register_env_vars(&keys);
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.configured);
        let KeyState::Set(p) = &v.key else {
            panic!("{:?}", v.key)
        };
        assert_eq!(p.source, crate::security::keys::KeySource::Env);
        assert_eq!(p.masked, "env AWS_ACCESS_KEY_ID ...WXYZ");
        let json = serde_json::to_string(&h.views(&keys, &[])).unwrap();
        assert!(!json.contains(&fake_aws_secret()));
        // Both Bedrock hosts become reachable: inference and the model list.
        h.refresh_allowlist(&keys, &[]);
        assert!(
            h.client()
                .allowlist()
                .is_allowed("bedrock-runtime.us-east-1.amazonaws.com")
        );
        assert!(h.client().allowlist().is_allowed("bedrock.us-east-1.amazonaws.com"));
        // The adapter gets the resolved credentials as its one key.
        let ep = h.endpoint("bedrock", &keys).unwrap();
        let creds = crate::providers::creds::AwsCreds::parse(age::secrecy::ExposeSecret::expose_secret(
            ep.key.as_deref().unwrap(),
        ))
        .unwrap();
        assert_eq!(creds.secret_access_key(), fake_aws_secret());
    }

    #[test]
    fn bedrock_profile_file_counts_as_configured() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("credentials");
        std::fs::write(
            &file,
            format!(
                "[default]
aws_access_key_id = AKIAFAKEFILE0000
aws_secret_access_key = {}
",
                fake_aws_secret()
            ),
        )
        .unwrap();
        let h = bedrock_hub(&[("AWS_SHARED_CREDENTIALS_FILE", file.to_string_lossy().into_owned())]);
        let keys = memory_store();
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.configured);
        let KeyState::Set(p) = &v.key else {
            panic!("{:?}", v.key)
        };
        assert_eq!(p.source, crate::security::keys::KeySource::Profile);
        assert_eq!(p.masked, "AWS profile default");
        assert!(h.endpoint("bedrock", &keys).is_ok());
    }

    #[test]
    fn bedrock_saved_key_works_and_no_source_means_missing() {
        let dir = tempfile::tempdir().unwrap();
        let h = bedrock_hub(&[("HOME", dir.path().to_string_lossy().into_owned())]);
        let keys = memory_store();
        let v = h.views(&keys, &[]).remove(0);
        assert_eq!(v.key, KeyState::Missing);
        assert!(!v.configured);
        assert!(matches!(h.endpoint("bedrock", &keys), Err(ProviderError::NoKey(_))));

        let saved = serde_json::json!({"access_key_id": "AKIAFAKESAVD0000", "secret_access_key": fake_aws_secret()});
        keys.set("bedrock", SecretString::from(saved.to_string())).unwrap();
        let v = h.views(&keys, &[]).remove(0);
        assert!(v.configured);
        let KeyState::Set(p) = &v.key else {
            panic!("{:?}", v.key)
        };
        assert_eq!(p.source, crate::security::keys::KeySource::Keychain);
        assert!(!p.masked.contains(&fake_aws_secret()));
    }

    #[test]
    fn the_access_key_id_env_var_is_never_taken_for_the_saved_secret() {
        // `key_env` in a Bedrock preset must not make the key store hand the
        // bare access key id to the adapter as if it were the whole secret.
        let h = bedrock_hub(&[]);
        let keys = crate::security::keys::KeyStore::with_env(
            Box::new(crate::security::keys::tests_support::MemoryBackend::default()),
            crate::security::keys::AgeFile::new(std::env::temp_dir().join("lampcode-test-never-written.age")),
            Box::new(|n| (n == "AWS_ACCESS_KEY_ID").then(|| "AKIAFAKEONLYID00".to_string())),
        );
        h.register_env_vars(&keys);
        assert!(keys.get("bedrock").unwrap().is_none());
    }
}
