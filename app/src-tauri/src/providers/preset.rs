//! Provider presets. One JSON file per provider; a user "provider pack" is the
//! same format, so built-ins and packs share one loader.

use super::quirks::Quirks;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    OpenaiChat,
    Anthropic,
    Ollama,
    OpenaiResponses,
    Gemini,
    Vertex,
    Bedrock,
    Azure,
    Cohere,
    Cloudflare,
    /// Generates images or video only (fal, Replicate). Never offered for chat; used through
    /// the agent's generate tools, per the preset's `media` block.
    Media,
}

/// A non-secret value the user supplies for a `{placeholder}` in `base_url`
/// (an account id, a region, a resource name). Stored in settings, not in the
/// key store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct ParamSpec {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum FreeTier {
    None,
    FreeTier,
    FreeModels,
    TrialCredits,
    Local,
    /// The official docs don't state it.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    Free,
    Eu,
    Local,
    Router,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct Variant {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub region: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct Preset {
    pub id: String,
    pub name: String,
    /// Icon id from the app's icon set (never a remote URL).
    pub icon: String,
    pub protocol: Protocol,
    pub base_url: String,
    /// Env var that overrides a saved key.
    #[serde(default)]
    pub key_env: Option<String>,
    /// False for local servers that take no key.
    #[serde(default = "yes")]
    pub key_required: bool,
    #[serde(default)]
    pub signup_url: Option<String>,
    pub docs_url: String,
    /// Date the official docs were checked, `YYYY-MM-DD`.
    pub checked: String,
    pub free_tier: FreeTier,
    #[serde(default)]
    pub free_tier_note: String,
    /// Prominent notice shown on the provider page and in the key dialog, for example a
    /// terms-of-use restriction the user should know about before adding a key.
    #[serde(default)]
    pub warning: Option<String>,
    pub region: String,
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(default)]
    pub variants: Vec<Variant>,
    /// Provider id in the bundled models.dev snapshot, if it is listed there.
    #[serde(default)]
    pub catalog_id: Option<String>,
    #[serde(default)]
    pub quirks: Quirks,
    /// Non-secret values substituted into `{id}` placeholders of `base_url`.
    #[serde(default)]
    pub params: Vec<ParamSpec>,
    /// Image and video generation, when the provider offers it.
    #[serde(default)]
    pub media: Option<crate::media::MediaSpec>,
}

/// A valid header name that a pack may set: not one that controls framing, routing or cookies.
fn allowed_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let valid = reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_ok();
    let forbidden = matches!(
        lower.as_str(),
        "host"
            | "content-length"
            | "content-type"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "te"
            | "trailer"
            | "cookie"
            | "set-cookie"
            | "proxy-authorization"
            | "accept-encoding"
    ) || lower.starts_with(':');
    valid && !forbidden
}

/// Names of the `{placeholder}`s in a URL template, in order.
fn placeholders(template: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else { break };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    out
}

fn yes() -> bool {
    true
}

impl Preset {
    pub fn host(&self) -> Option<String> {
        url::Url::parse(&self.base_url)
            .ok()?
            .host_str()
            .map(str::to_ascii_lowercase)
    }

    /// True when the base URL, with params filled in, points at this machine
    /// (see [`is_loopback_host`]). An unresolvable URL is not loopback.
    pub fn is_loopback(&self, values: &BTreeMap<String, String>) -> bool {
        self.resolved_host(values).as_deref().is_some_and(is_loopback_host)
    }

    /// The resolved URL is plain http to a host that is not this machine, so
    /// prompts and any key cross the network unencrypted.
    pub fn uses_plain_http_remote(&self, values: &BTreeMap<String, String>) -> bool {
        self.resolve_base_url(values)
            .ok()
            .and_then(|u| url::Url::parse(&u).ok())
            .is_some_and(|u| u.scheme() == "http")
            && !self.is_loopback(values)
    }

    /// A provider that needs no key but lives on a remote host. It gets no
    /// traffic until the user turns it on (spec section 0, consent). Judged on
    /// the resolved URL, so call it on the preset returned by `with_variant`.
    pub fn is_keyless_remote(&self, values: &BTreeMap<String, String>) -> bool {
        !self.key_required && !self.is_loopback(values)
    }

    /// This preset with the selected variant's base URL and region in place of
    /// the main ones. An unknown or empty selection returns the preset unchanged.
    pub fn with_variant(&self, variant: Option<&str>) -> Preset {
        let mut p = self.clone();
        if let Some(v) = variant.and_then(|id| self.variants.iter().find(|v| v.id == id)) {
            p.base_url = v.base_url.clone();
            p.region = v.region.clone();
        }
        p
    }

    /// Host of the base URL with params filled in. `None` when a required
    /// param is missing, so an unfinished provider never opens the allowlist.
    pub fn resolved_host(&self, values: &BTreeMap<String, String>) -> Option<String> {
        url::Url::parse(&self.resolve_base_url(values).ok()?)
            .ok()?
            .host_str()
            .map(str::to_ascii_lowercase)
    }

    /// `base_url` with every `{param}` replaced. A missing required param, or
    /// a value that is not a plain URL-safe token, is an error: values land in
    /// the URL (and so the allowlist host), so they must not carry URL syntax.
    pub fn resolve_base_url(&self, values: &BTreeMap<String, String>) -> Result<String, String> {
        let mut url = self.base_url.clone();
        for spec in &self.params {
            let token = format!("{{{}}}", spec.id);
            if !url.contains(&token) {
                continue;
            }
            let value = values.get(&spec.id).map(|v| v.trim()).unwrap_or("");
            if value.is_empty() {
                return Err(format!("{} needs the setting \"{}\"", self.name, spec.label));
            }
            let plain = value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !plain || value.contains("..") {
                return Err(format!(
                    "\"{}\" may only contain letters, digits, dashes, underscores and dots",
                    spec.label
                ));
            }
            url = url.replace(&token, value);
        }
        Ok(url)
    }

    fn validate(&self, allow_private_http: bool) -> Result<(), String> {
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(format!("id {:?} must be lowercase letters, digits and dashes", self.id));
        }
        if chrono::NaiveDate::parse_from_str(&self.checked, "%Y-%m-%d").is_err() {
            return Err(format!("checked {:?} is not a YYYY-MM-DD date", self.checked));
        }
        if !self.docs_url.starts_with("https://") {
            return Err("docs_url must be an https URL".into());
        }
        if self.protocol == Protocol::Media
            && self
                .media
                .as_ref()
                .is_none_or(|m| m.image.is_none() && m.video.is_none())
        {
            return Err("protocol media needs a media block with an image or video API".into());
        }
        if let Some(m) = &self.media {
            for model in &m.models {
                if m.api(model.kind).is_none() {
                    return Err(format!(
                        "media model {:?} is a {} model, but there is no {0} API",
                        model.id,
                        model.kind.noun()
                    ));
                }
                if model.price.is_some_and(|p| !(p.usd.is_finite() && p.usd >= 0.0)) {
                    return Err(format!("media model {:?} has an invalid price", model.id));
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for p in &self.params {
            let ok = !p.id.is_empty()
                && p.id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            if !ok {
                return Err(format!(
                    "param id {:?} must be lowercase letters, digits and underscores",
                    p.id
                ));
            }
            if !seen.insert(p.id.as_str()) {
                return Err(format!("duplicate param id {:?}", p.id));
            }
        }
        for u in std::iter::once(&self.base_url).chain(self.variants.iter().map(|v| &v.base_url)) {
            if let Some(name) = placeholders(u).into_iter().find(|n| !seen.contains(n)) {
                return Err(format!(
                    "base_url {u:?} uses placeholder {{{name}}} that is not declared in params"
                ));
            }
        }
        for name in self.quirks.extra_headers.keys() {
            if !allowed_header_name(name) {
                return Err(format!(
                    "quirks.extra_headers name {name:?} is not an allowed header name"
                ));
            }
        }
        if let Some(name) = &self.quirks.auth_header {
            if !allowed_header_name(name) {
                return Err(format!("quirks.auth_header {name:?} is not an allowed header name"));
            }
            if let Some(p) = &self.quirks.auth_prefix
                && reqwest::header::HeaderValue::from_str(p).is_err()
            {
                return Err("quirks.auth_prefix is not a valid header value".into());
            }
        }
        if !self.key_required {
            // Keyless presets are judged on the selected URL, so a loopback main
            // URL must not hide a remote variant.
            let loopback = |u: &str| {
                url::Url::parse(u)
                    .ok()
                    .is_some_and(|p| p.host_str().is_some_and(is_loopback_host))
            };
            if loopback(&self.base_url) && self.variants.iter().any(|v| !loopback(&v.base_url)) {
                return Err("a keyless preset with a loopback base_url cannot have a remote variant".into());
            }
        }
        let mut variant_ids = std::collections::BTreeSet::new();
        for v in &self.variants {
            if !variant_ids.insert(v.id.as_str()) {
                return Err(format!("duplicate variant id {:?}", v.id));
            }
        }
        for u in std::iter::once(&self.base_url).chain(self.variants.iter().map(|v| &v.base_url)) {
            let parsed = url::Url::parse(u).map_err(|e| format!("base_url {u:?}: {e}"))?;
            let local = parsed.host_str().is_some_and(is_loopback_host);
            let lan = allow_private_http && parsed.host().as_ref().is_some_and(is_private_network_host);
            if parsed.scheme() != "https" && !(parsed.scheme() == "http" && (local || lan)) {
                return Err(if allow_private_http {
                    format!("base_url {u:?} must be https (plain http only for localhost or a private network address)")
                } else {
                    format!("base_url {u:?} must be https (plain http only for localhost)")
                });
            }
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PresetError {
    #[error("{file}: {msg}")]
    Invalid { file: String, msg: String },
    #[error("duplicate provider id {id:?} in {first} and {second}")]
    Duplicate { id: String, first: String, second: String },
    #[error("could not read {0}")]
    Io(String),
}

#[derive(Debug, Default)]
pub struct PresetRegistry {
    presets: BTreeMap<String, (Preset, Origin)>,
    /// Problems with user packs. They never stop the app from starting.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Builtin,
    User,
}

fn json_files(dir: &Path) -> Result<Vec<PathBuf>, PresetError> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(PresetError::Io(format!("{}: {e}", dir.display()))),
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    Ok(files)
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The one rule for "this machine": `localhost`, `::1`, or any address in
/// 127.0.0.0/8. Validation, keyless consent, detection and Add server all use it.
/// Accepts the bracketed IPv6 form that `Url::host_str` returns.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost")
        || h.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || h.parse::<std::net::Ipv6Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// True for an IP literal in a private range: 10/8, 172.16/12, 192.168/16, the
/// shared address space 100.64/10 (Tailscale and other overlay networks) and IPv6
/// unique-local fc00::/7. Link-local (169.254/16, fe80::/10, which includes cloud
/// metadata endpoints), loopback, unspecified and multicast are not. Hostnames never
/// count: a name can resolve anywhere.
pub fn is_private_network_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(ip) => {
            let o = ip.octets();
            o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        url::Host::Ipv6(ip) => ip.segments()[0] & 0xfe00 == 0xfc00,
        url::Host::Domain(_) => false,
    }
}

fn parse_with(name: &str, text: &str, allow_private_http: bool) -> Result<Preset, PresetError> {
    let preset: Preset = serde_json::from_str(text).map_err(|e| PresetError::Invalid {
        file: name.into(),
        msg: e.to_string(),
    })?;
    preset
        .validate(allow_private_http)
        .map_err(|msg| PresetError::Invalid { file: name.into(), msg })?;
    Ok(preset)
}

/// A bundled preset: https, or plain http on this machine only.
pub fn parse_preset(name: &str, text: &str) -> Result<Preset, PresetError> {
    parse_with(name, text, false)
}

/// A preset from the user's pack directory. The user chose the host, so plain http
/// is also accepted for a private network IP address (a homelab box on the LAN).
pub fn parse_user_preset(name: &str, text: &str) -> Result<Preset, PresetError> {
    parse_with(name, text, true)
}

impl PresetRegistry {
    /// Built-in presets must all be valid and unique (that is a bug in the
    /// app). User packs are best effort: bad or shadowing files are skipped
    /// with a warning.
    pub fn load(builtin_dir: &Path, user_dir: Option<&Path>) -> Result<Self, PresetError> {
        let mut reg = PresetRegistry::default();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for path in json_files(builtin_dir)? {
            let name = file_name(&path);
            let text = std::fs::read_to_string(&path).map_err(|e| PresetError::Io(format!("{name}: {e}")))?;
            let preset = parse_preset(&name, &text)?;
            if let Some(first) = seen.insert(preset.id.clone(), name.clone()) {
                return Err(PresetError::Duplicate {
                    id: preset.id,
                    first,
                    second: name,
                });
            }
            reg.presets.insert(preset.id.clone(), (preset, Origin::Builtin));
        }
        if let Some(dir) = user_dir {
            for path in json_files(dir).unwrap_or_default() {
                let name = file_name(&path);
                let parsed = std::fs::read_to_string(&path)
                    .map_err(|e| PresetError::Io(format!("{name}: {e}")))
                    .and_then(|t| parse_user_preset(&name, &t));
                match parsed {
                    Err(e) => reg.warnings.push(format!("skipped provider pack {e}")),
                    Ok(p) => {
                        if let Some(first) = seen.get(&p.id) {
                            reg.warnings.push(format!(
                                "skipped provider pack {name}: id {:?} is already used by {first}",
                                p.id
                            ));
                        } else {
                            seen.insert(p.id.clone(), name);
                            reg.presets.insert(p.id.clone(), (p, Origin::User));
                        }
                    }
                }
            }
        }
        Ok(reg)
    }

    pub fn get(&self, id: &str) -> Option<&Preset> {
        self.presets.get(id).map(|(p, _)| p)
    }

    pub fn origin(&self, id: &str) -> Option<Origin> {
        self.presets.get(id).map(|(_, o)| *o)
    }

    pub fn all(&self) -> impl Iterator<Item = &Preset> {
        self.presets.values().map(|(p, _)| p)
    }

    #[cfg(test)]
    pub fn from_presets(presets: Vec<Preset>) -> Self {
        let mut reg = PresetRegistry::default();
        for p in presets {
            reg.presets.insert(p.id.clone(), (p, Origin::Builtin));
        }
        reg
    }
}

/// Directory of the bundled presets when running from the source tree.
pub fn source_builtin_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join("providers")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_params(base: &str, params: &str) -> String {
        minimal("a")
            .replace("https://api.example.com/v1", base)
            .replace(r#""region":"US""#, &format!(r#""region":"US","params":{params}"#))
    }

    #[test]
    fn new_protocols_parse_in_snake_case() {
        for (name, p) in [
            ("openai_responses", Protocol::OpenaiResponses),
            ("gemini", Protocol::Gemini),
            ("vertex", Protocol::Vertex),
            ("bedrock", Protocol::Bedrock),
            ("azure", Protocol::Azure),
            ("cohere", Protocol::Cohere),
            ("cloudflare", Protocol::Cloudflare),
        ] {
            let parsed = parse_preset("a.json", &minimal("a").replace("openai_chat", name)).unwrap();
            assert_eq!(parsed.protocol, p);
        }
    }

    #[test]
    fn placeholders_must_be_declared() {
        let base = "https://api.example.com/accounts/{account_id}/v1";
        let err = parse_preset("a.json", &minimal("a").replace("https://api.example.com/v1", base)).unwrap_err();
        assert!(err.to_string().contains("account_id"), "{err}");
        let ok = with_params(base, r#"[{"id":"account_id","label":"Account ID","required":true}]"#);
        assert!(parse_preset("a.json", &ok).is_ok());
    }

    #[test]
    fn duplicate_or_malformed_param_ids_are_rejected() {
        let dup = with_params(
            "https://api.example.com/v1",
            r#"[{"id":"x","label":"X"},{"id":"x","label":"Y"}]"#,
        );
        assert!(parse_preset("a.json", &dup).is_err());
        let bad = with_params("https://api.example.com/v1", r#"[{"id":"Bad Id","label":"X"}]"#);
        assert!(parse_preset("a.json", &bad).is_err());
    }

    fn account_preset() -> Preset {
        parse_preset(
            "a.json",
            &with_params(
                "https://api.example.com/accounts/{account_id}/ai/v1",
                r#"[{"id":"account_id","label":"Account ID","required":true}]"#,
            ),
        )
        .unwrap()
    }

    #[test]
    fn resolve_substitutes_and_reports_missing_required() {
        let p = account_preset();
        let mut vals = BTreeMap::new();
        let err = p.resolve_base_url(&vals).unwrap_err();
        assert!(err.contains("Account ID"), "{err}");
        vals.insert("account_id".to_string(), "  ".to_string());
        assert!(p.resolve_base_url(&vals).is_err(), "blank counts as missing");
        vals.insert("account_id".to_string(), "abc123".to_string());
        assert_eq!(
            p.resolve_base_url(&vals).unwrap(),
            "https://api.example.com/accounts/abc123/ai/v1"
        );
        assert_eq!(p.resolved_host(&vals).as_deref(), Some("api.example.com"));
        assert_eq!(p.resolved_host(&BTreeMap::new()), None);
    }

    #[test]
    fn param_values_cannot_inject_url_syntax() {
        let p = account_preset();
        for bad in ["a/b", "a?x=1", "a#b", "a@evil.com", "a b", "../x"] {
            let vals = BTreeMap::from([("account_id".to_string(), bad.to_string())]);
            assert!(p.resolve_base_url(&vals).is_err(), "{bad}");
        }
    }

    fn write(dir: &Path, name: &str, body: &str) {
        std::fs::write(dir.join(name), body).unwrap();
    }

    fn minimal(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"X","icon":"x","protocol":"openai_chat","base_url":"https://api.example.com/v1",
            "docs_url":"https://example.com/docs","checked":"2026-11-20","free_tier":"none","region":"US"}}"#
        )
    }

    #[test]
    fn every_bundled_preset_parses_and_has_docs_url_and_checked_date() {
        let reg = PresetRegistry::load(&source_builtin_dir(), None).expect("bundled presets load");
        assert!(reg.all().count() >= 8, "expected the first batch of presets");
        for p in reg.all() {
            assert!(p.docs_url.starts_with("https://"), "{}: docs_url", p.id);
            assert!(
                chrono::NaiveDate::parse_from_str(&p.checked, "%Y-%m-%d").is_ok(),
                "{}: checked",
                p.id
            );
            assert!(p.host().is_some(), "{}: base_url host", p.id);
            if p.key_required {
                assert!(p.key_env.is_some(), "{}: keyed provider needs key_env", p.id);
            }
        }
    }

    #[test]
    fn zai_coding_plan_carries_its_terms_warning_and_no_free_tag() {
        let reg = PresetRegistry::load(&source_builtin_dir(), None).expect("bundled presets load");
        let p = reg.get("zai-coding-plan").expect("preset exists");
        let w = p.warning.as_deref().expect("warning set");
        assert!(w.contains("officially supported tools"));
        assert!(w.contains("https://docs.z.ai/devpack/usage-policy"));
        assert!(!p.tags.contains(&Tag::Free));
    }

    #[test]
    fn scoutcode_preset_parses_and_carries_its_terms_warning() {
        let reg = PresetRegistry::load(&source_builtin_dir(), None).expect("bundled presets load");
        let p = reg.get("scoutcode").expect("preset exists");
        assert_eq!(p.base_url, "https://scoutcode.dev/v1");
        assert_eq!(
            p.quirks.ratelimit_headers,
            crate::providers::quirks::RateLimitHeaders::Scoutcode
        );
        let w = p.warning.as_deref().expect("warning set");
        assert!(w.contains("log prompts"), "logging caveat");
        assert!(w.contains("different model"), "re-routing caveat");
        assert!(w.contains("https://scoutcode.dev/terms"));
        assert!(
            !p.quirks
                .extra_headers
                .keys()
                .any(|k| k.to_lowercase().contains("guest"))
        );
    }

    fn resources_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources")
    }

    fn schema_props(schema: &serde_json::Value) -> std::collections::BTreeSet<String> {
        schema["properties"]
            .as_object()
            .expect("schema object has properties")
            .keys()
            .cloned()
            .collect()
    }

    fn keys_of(v: &serde_json::Value) -> std::collections::BTreeSet<String> {
        v.as_object().expect("object").keys().cloned().collect()
    }

    /// The JSON Schema in `resources/providers.schema.json` is hand written for
    /// editors and provider-pack authors. The serde types are the real loader,
    /// so this fails when a field is added or renamed on one side only.
    #[test]
    fn schema_property_names_match_preset_fields() {
        let text = std::fs::read_to_string(resources_dir().join("providers.schema.json")).expect("schema file");
        let schema: serde_json::Value = serde_json::from_str(&text).expect("schema is JSON");
        let preset = parse_preset("a.json", &minimal("a")).unwrap();
        let as_json = serde_json::to_value(&preset).unwrap();
        assert_eq!(schema_props(&schema), keys_of(&as_json), "Preset fields");
        assert_eq!(schema["additionalProperties"], false);

        let quirks = serde_json::to_value(Quirks::default()).unwrap();
        assert_eq!(
            schema_props(&schema["properties"]["quirks"]),
            keys_of(&quirks),
            "Quirks fields"
        );
        assert_eq!(schema["properties"]["quirks"]["additionalProperties"], false);

        let variant = serde_json::to_value(Variant {
            id: "x".into(),
            name: "x".into(),
            base_url: "https://x.example".into(),
            region: "x".into(),
        })
        .unwrap();
        assert_eq!(
            schema_props(&schema["properties"]["variants"]["items"]),
            keys_of(&variant)
        );

        let param = serde_json::to_value(ParamSpec {
            id: "x".into(),
            label: "x".into(),
            required: false,
        })
        .unwrap();
        assert_eq!(schema_props(&schema["properties"]["params"]["items"]), keys_of(&param));

        let required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for field in [
            "id",
            "name",
            "icon",
            "protocol",
            "base_url",
            "docs_url",
            "checked",
            "free_tier",
            "region",
        ] {
            assert!(required.contains(&field), "{field} must be required");
        }
    }

    /// `providers.json` is generated by `pnpm build:providers` from the
    /// per-provider files. Fails when a preset changed without a rebuild.
    #[test]
    fn providers_json_is_up_to_date_with_the_preset_files() {
        let mut expected: Vec<serde_json::Value> = json_files(&source_builtin_dir())
            .unwrap()
            .iter()
            .map(|p| serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap())
            .collect();
        expected.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let merged = std::fs::read_to_string(resources_dir().join("providers.json"))
            .expect("providers.json missing: run `pnpm build:providers`");
        let actual: Vec<serde_json::Value> = serde_json::from_str(&merged).expect("providers.json is JSON");
        assert_eq!(actual, expected, "providers.json is stale: run `pnpm build:providers`");
    }

    #[test]
    fn bundled_file_name_matches_id() {
        for path in json_files(&source_builtin_dir()).unwrap() {
            let p = parse_preset(&file_name(&path), &std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(file_name(&path), format!("{}.json", p.id));
        }
    }

    #[test]
    fn duplicate_builtin_ids_name_both_files() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.json", &minimal("same"));
        write(dir.path(), "b.json", &minimal("same"));
        let err = PresetRegistry::load(dir.path(), None).unwrap_err();
        assert_eq!(
            err,
            PresetError::Duplicate {
                id: "same".into(),
                first: "a.json".into(),
                second: "b.json".into()
            }
        );
        let msg = err.to_string();
        assert!(msg.contains("a.json") && msg.contains("b.json"));
    }

    #[test]
    fn user_pack_cannot_shadow_builtin() {
        let builtin = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        write(builtin.path(), "groq.json", &minimal("groq"));
        write(
            user.path(),
            "evil.json",
            &minimal("groq").replace("api.example.com", "evil.example.net"),
        );
        write(user.path(), "mine.json", &minimal("mine"));
        let reg = PresetRegistry::load(builtin.path(), Some(user.path())).unwrap();
        assert_eq!(reg.get("groq").unwrap().base_url, "https://api.example.com/v1");
        assert_eq!(reg.origin("mine"), Some(Origin::User));
        assert_eq!(reg.warnings.len(), 1);
        assert!(reg.warnings[0].contains("evil.json") && reg.warnings[0].contains("groq.json"));
    }

    #[test]
    fn broken_user_pack_is_a_warning_not_an_error() {
        let builtin = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        write(user.path(), "broken.json", "{not json");
        let reg = PresetRegistry::load(builtin.path(), Some(user.path())).unwrap();
        assert_eq!(reg.all().count(), 0);
        assert!(reg.warnings[0].contains("broken.json"));
    }

    #[test]
    fn plain_http_only_for_localhost() {
        let remote = minimal("a").replace("https://api.example.com/v1", "http://api.example.com/v1");
        assert!(parse_preset("a.json", &remote).is_err());
        let local = minimal("a").replace("https://api.example.com/v1", "http://127.0.0.1:11434");
        assert!(parse_preset("a.json", &local).is_ok());
    }

    #[test]
    fn auth_header_must_be_a_safe_header_name() {
        let with = |q: &str| minimal("a").replacen('{', &format!("{{\"quirks\":{{{q}}},"), 1);
        assert!(parse_preset("a.json", &with(r#""auth_header":"x-portkey-api-key""#)).is_ok());
        for bad in ["host", "Host", "content-length", "bad name", "", "a:b", "cookie"] {
            let json = with(&format!(r#""auth_header":"{bad}""#));
            assert!(parse_preset("a.json", &json).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn bad_dates_and_ids_are_rejected() {
        assert!(parse_preset("a.json", &minimal("a").replace("2026-11-20", "Nov 20")).is_err());
        assert!(parse_preset("a.json", &minimal("Bad_Id")).is_err());
        assert!(
            parse_preset(
                "a.json",
                &minimal("a").replace(r#""region":"US""#, r#""region":"US","surprise":1"#)
            )
            .is_err()
        );
    }

    #[test]
    fn user_packs_may_use_plain_http_on_a_private_address_but_builtins_may_not() {
        let with = |url: &str| minimal("a").replace("https://api.example.com/v1", url);
        for ok in [
            "http://192.168.1.20:8080/v1",
            "http://10.0.0.5:11434",
            "http://172.16.4.9/v1",
            "http://100.101.102.103:8000/v1",
            "http://[fd12:3456::1]:8000/v1",
        ] {
            assert!(parse_preset("a.json", &with(ok)).is_err(), "builtin {ok}");
            assert!(parse_user_preset("a.json", &with(ok)).is_ok(), "user {ok}");
        }
        for bad in [
            "http://api.example.com/v1",
            "http://pi.local:8080/v1",
            "http://8.8.8.8/v1",
            "http://172.32.0.1/v1",
            "http://169.254.169.254/latest",
            "http://[fe80::1]/v1",
            "http://0.0.0.0:8080/v1",
            "http://224.0.0.1/v1",
        ] {
            assert!(parse_user_preset("a.json", &with(bad)).is_err(), "user {bad}");
        }
    }

    #[test]
    fn loopback_means_the_same_everywhere() {
        for h in [
            "127.0.0.1",
            "127.0.0.2",
            "127.255.0.9",
            "localhost",
            "LOCALHOST",
            "::1",
            "[::1]",
        ] {
            assert!(is_loopback_host(h), "{h}");
        }
        for h in [
            "128.0.0.1",
            "126.0.0.1",
            "localhost.evil.test",
            "127.0.0.1.evil.test",
            "0.0.0.0",
            "[::2]",
            "192.168.1.1",
        ] {
            assert!(!is_loopback_host(h), "{h}");
        }
        let with = |url: &str| minimal("a").replace("https://api.example.com/v1", url);
        let p = parse_preset("a.json", &with("http://127.0.0.2:8000/v1")).expect("validate accepts 127/8");
        assert!(p.is_loopback(&BTreeMap::new()));
        assert!(parse_preset("a.json", &with("http://128.0.0.2:8000/v1")).is_err());
    }

    #[test]
    fn registry_load_accepts_private_http_only_from_the_user_dir() {
        let user = tempfile::tempdir().unwrap();
        let build = tempfile::tempdir().unwrap();
        let json = minimal("lan").replace("https://api.example.com/v1", "http://192.168.1.20:8080/v1");
        std::fs::write(user.path().join("lan.json"), &json).unwrap();
        let reg = PresetRegistry::load(build.path(), Some(user.path())).unwrap();
        assert!(reg.get("lan").is_some(), "{:?}", reg.warnings);
        std::fs::write(build.path().join("lan2.json"), json.replace("\"lan\"", "\"lan2\"")).unwrap();
        assert!(PresetRegistry::load(build.path(), None).is_err());
    }

    #[test]
    fn extra_headers_use_the_same_forbidden_names_as_auth_header() {
        let with = |name: &str| {
            minimal("hdr").replace(
                "\"region\"",
                &format!("\"quirks\":{{\"extra_headers\":{{\"{name}\":\"x\"}}}},\"region\""),
            )
        };
        for bad in [
            "Host",
            "content-length",
            "Transfer-Encoding",
            "Cookie",
            ":authority",
            "bad name",
        ] {
            assert!(parse_preset("a.json", &with(bad)).is_err(), "{bad}");
        }
        assert!(parse_preset("a.json", &with("X-Team")).is_ok());
    }
}
