//! "Add server": a self-hosted model server the user types in (a host or URL, an
//! optional bearer token, a protocol). It is saved as a user provider pack, the
//! same JSON format as any other pack, so it loads through `PresetRegistry`.
//! Typing the address is the consent: it allowlists exactly that host.
//!
//! Plain http is accepted only for this machine or a private network IP address
//! (a homelab box on the LAN). Any other host must use https, because a name can
//! resolve anywhere and the token would cross the open internet in clear text.

use super::hub::Hub;
use super::preset::{
    FreeTier, Origin, Preset, PresetRegistry, Protocol, is_loopback_host, is_private_network_host, parse_user_preset,
};
use crate::security::keys::KeyStore;
use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AddServerInput {
    /// A host, `host:port` or a full URL.
    pub address: String,
    /// `openai_chat` or `ollama`.
    pub protocol: Protocol,
    /// Optional bearer token. Goes to the key store only.
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AddedServer {
    pub id: String,
    pub name: String,
    pub host: String,
    pub base_url: String,
    /// Plain http to another machine: the UI shows a warning.
    pub plain_http: bool,
}

/// Same rule as preset validation and keyless consent (see `is_loopback_host`).
fn is_this_machine(host: &url::Host<&str>) -> bool {
    is_loopback_host(&host.to_string())
}

/// Addresses nothing should ever be sent to: unspecified, multicast, broadcast
/// and link-local (which includes cloud metadata endpoints).
pub(crate) fn is_unusable_ip(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(ip) => ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() || ip.is_link_local(),
        url::Host::Ipv6(ip) => match ip.to_ipv4_mapped() {
            // ::ffff:a.b.c.d is judged as the IPv4 address it wraps.
            Some(v4) => is_unusable_ip(&url::Host::Ipv4(v4)),
            None => ip.is_unspecified() || ip.is_multicast() || ip.segments()[0] & 0xffc0 == 0xfe80,
        },
        url::Host::Domain(_) => false,
    }
}

pub(crate) fn parse_address(address: &str) -> Result<url::Url, String> {
    let a = address.trim();
    if a.is_empty() {
        return Err("Enter the host or URL of the server.".into());
    }
    let invalid = || "That is not a valid server address.".to_string();
    if a.chars().any(char::is_whitespace) {
        return Err(invalid());
    }
    let full = if a.contains("://") {
        a.to_string()
    } else {
        // No scheme typed: plain http only where it is allowed, https otherwise.
        let probe = url::Url::parse(&format!("http://{a}")).map_err(|_| invalid())?;
        let plain = probe
            .host()
            .is_some_and(|h| is_this_machine(&h) || is_private_network_host(&h));
        format!("{}://{a}", if plain { "http" } else { "https" })
    };
    let url = url::Url::parse(&full).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http and https addresses are supported.".into());
    }
    let host = url.host().ok_or_else(invalid)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave credentials out of the address; use the token field.".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("The address cannot contain a query or fragment.".into());
    }
    if url.scheme() == "http" && !is_this_machine(&host) && !is_private_network_host(&host) {
        return Err(
            "Plain http is only allowed for this machine or a private network IP address (such as 192.168.x.x). \
             Use https, or the IP address of the server."
                .into(),
        );
    }
    if is_unusable_ip(&host) {
        return Err("That address cannot be used (unspecified, multicast or link-local).".into());
    }
    Ok(url)
}

/// Provider id for a server: a readable slug plus 8 hex characters of the SHA-256 of the
/// full normalized authority. The slug alone is lossy (`a.b` and `a-b` agree, and long
/// hosts are cut), so the hash keeps ids from different hosts apart. A token is stored
/// under the id, so two hosts sharing an id would share a token.
fn server_id(authority: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, authority.as_bytes());
    let hex: String = digest.as_ref().iter().take(4).map(|b| format!("{b:02x}")).collect();
    let readable: String = slug(authority).chars().take(40).collect();
    let readable = readable.trim_end_matches('-');
    format!("server-{readable}-{hex}")
}

pub(crate) fn authority_of(base_url: &str) -> Option<String> {
    let u = url::Url::parse(base_url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    Some(match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    })
}

/// Lowercase letters, digits and dashes, for the provider id.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(60).collect()
}

/// Which flow saves the pack: "Add server" (a self-hosted box) or the custom provider wizard.
#[derive(Debug, Clone)]
pub(crate) enum Flavor {
    Server,
    Custom { name: Option<String> },
}

/// The user pack for a typed address, and the host that consent applies to.
pub fn build_preset(input: &AddServerInput) -> Result<(Preset, String), String> {
    build_flavored(input, &Flavor::Server)
}

/// The pack the wizard would save for this address (no name given), without saving anything.
pub(crate) fn build_custom_preset(address: &str, protocol: Protocol) -> Result<(Preset, String), String> {
    let input = AddServerInput {
        address: address.into(),
        protocol,
        token: None,
    };
    build_flavored(&input, &Flavor::Custom { name: None })
}

fn build_flavored(input: &AddServerInput, flavor: &Flavor) -> Result<(Preset, String), String> {
    let custom = matches!(flavor, Flavor::Custom { .. });
    let (docs_url, kind) = match input.protocol {
        Protocol::OpenaiChat => (
            "https://platform.openai.com/docs/api-reference/chat",
            "OpenAI-compatible",
        ),
        Protocol::Ollama if !custom => ("https://docs.ollama.com/faq", "Ollama"),
        Protocol::Anthropic if custom => ("https://docs.anthropic.com/en/api/overview", "Anthropic-compatible"),
        _ if custom => return Err("Choose OpenAI-compatible or Anthropic.".into()),
        _ => return Err("Choose OpenAI-compatible or Ollama.".into()),
    };
    let url = parse_address(&input.address)?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let authority = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let path = url.path().trim_end_matches('/');
    // "Add server" fills in the usual /v1. The wizard already probed the exact base, so it keeps it.
    let path = if path.is_empty() && input.protocol == Protocol::OpenaiChat && !custom {
        "/v1"
    } else {
        path
    };
    let base_url = format!("{}://{authority}{path}", url.scheme());
    let (name, note) = match flavor {
        Flavor::Server => (
            format!("Self-hosted {authority}"),
            format!("A {kind} server you added. Requests go only to {authority}."),
        ),
        Flavor::Custom { name } => (
            name.as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(|n| n.chars().filter(|c| !c.is_control()).take(60).collect::<String>())
                .unwrap_or_else(|| format!("Custom {authority}")),
            format!("A {kind} provider you added. Requests go only to {authority}."),
        ),
    };
    let preset = Preset {
        id: server_id(&authority),
        name,
        icon: "server".into(),
        protocol: input.protocol,
        base_url,
        key_env: None,
        // The token is optional (a server with auth turned off needs none).
        key_required: false,
        signup_url: None,
        docs_url: docs_url.into(),
        checked: chrono::Utc::now().format("%Y-%m-%d").to_string(),
        free_tier: FreeTier::Unknown,
        free_tier_note: note,
        warning: None,
        region: if custom { "Custom".into() } else { "Self-hosted".into() },
        tags: vec![],
        variants: vec![],
        catalog_id: None,
        quirks: Default::default(),
        params: vec![],
        media: None,
    };
    Ok((preset, host))
}

pub(crate) fn write_pack(user_dir: &Path, preset: &Preset) -> Result<(), String> {
    std::fs::create_dir_all(user_dir).map_err(|e| format!("could not create the packs folder: {e}"))?;
    let json = serde_json::to_string_pretty(preset).map_err(|e| e.to_string())?;
    let file = user_dir.join(format!("{}.json", preset.id));
    let tmp = user_dir.join(format!("{}.json.tmp", preset.id));
    std::fs::write(&tmp, json)
        .and_then(|_| std::fs::rename(&tmp, &file))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("could not save the server: {e}")
        })
}

/// Validate, save the pack, store the token, reload the registry and record
/// consent for the typed host (in `optin`, a mirror of the app settings, which
/// the caller persists). Nothing is left behind when a step fails.
pub fn add(
    hub: &Hub,
    keys: &KeyStore,
    builtin_dir: &Path,
    user_dir: &Path,
    input: AddServerInput,
    optin: &mut BTreeMap<String, String>,
) -> Result<AddedServer, String> {
    add_flavored(hub, keys, builtin_dir, user_dir, input, &Flavor::Server, optin)
}

/// The wizard's save step: the same validation, pack writer, key store and consent as
/// [`add`], for an OpenAI-compatible or Anthropic provider with a chosen name.
pub(crate) fn add_custom(
    hub: &Hub,
    keys: &KeyStore,
    builtin_dir: &Path,
    user_dir: &Path,
    input: AddServerInput,
    name: Option<String>,
    optin: &mut BTreeMap<String, String>,
) -> Result<AddedServer, String> {
    add_flavored(hub, keys, builtin_dir, user_dir, input, &Flavor::Custom { name }, optin)
}

fn add_flavored(
    hub: &Hub,
    keys: &KeyStore,
    builtin_dir: &Path,
    user_dir: &Path,
    input: AddServerInput,
    flavor: &Flavor,
    optin: &mut BTreeMap<String, String>,
) -> Result<AddedServer, String> {
    let (preset, host) = build_flavored(&input, flavor)?;
    let json = serde_json::to_string(&preset).map_err(|e| e.to_string())?;
    parse_user_preset(&format!("{}.json", preset.id), &json).map_err(|e| e.to_string())?;
    let none = BTreeMap::new();

    // A token saved under this id belongs to whatever host the id pointed at before. If this
    // add points it at another host, drop that token so it cannot follow the id.
    if let Some(prev) = hub.preset(&preset.id)
        && authority_of(&prev.base_url) != authority_of(&preset.base_url)
    {
        let _ = keys.delete(&preset.id);
    }

    let token = input.token.as_deref().map(str::trim).filter(|t| !t.is_empty());
    if let Some(t) = token {
        keys.set(&preset.id, SecretString::from(t)).map_err(|e| e.to_string())?;
    }
    let undo_key = |keys: &KeyStore| {
        if token.is_some() {
            let _ = keys.delete(&preset.id);
        }
    };
    if let Err(e) = write_pack(user_dir, &preset) {
        undo_key(keys);
        return Err(e);
    }
    let reg = match PresetRegistry::load(builtin_dir, Some(user_dir)) {
        Ok(r) if r.origin(&preset.id) == Some(Origin::User) => r,
        other => {
            let _ = std::fs::remove_file(user_dir.join(format!("{}.json", preset.id)));
            undo_key(keys);
            return Err(match other {
                Err(e) => e.to_string(),
                Ok(_) => "That id is already used by a built-in provider.".into(),
            });
        }
    };
    hub.replace_registry(reg);
    if !preset.is_loopback(&none) {
        // Typing the address is the consent, for this host only.
        optin.insert(preset.id.clone(), host.clone());
    }
    Ok(AddedServer {
        plain_http: preset.uses_plain_http_remote(&none),
        id: preset.id,
        name: preset.name,
        host,
        base_url: preset.base_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::catalog::{Catalog, Snapshot};
    use crate::providers::hub::{ALLOW_SOURCE, Hub};
    use crate::providers::preset::source_builtin_dir;
    use crate::security::keys::tests_support::memory_store;
    use crate::security::net::Allowlist;
    use std::collections::BTreeSet;

    fn input(address: &str, protocol: Protocol, token: Option<&str>) -> AddServerInput {
        AddServerInput {
            address: address.into(),
            protocol,
            token: token.map(String::from),
        }
    }

    fn built(address: &str, protocol: Protocol) -> Result<(Preset, String), String> {
        build_preset(&input(address, protocol, None))
    }

    #[test]
    fn addresses_normalize_to_a_base_url() {
        let url = |a: &str, p: Protocol| built(a, p).unwrap().0.base_url;
        assert_eq!(
            url("192.168.1.20:8080", Protocol::OpenaiChat),
            "http://192.168.1.20:8080/v1"
        );
        assert_eq!(
            url("http://10.0.0.5:8000/v1/", Protocol::OpenaiChat),
            "http://10.0.0.5:8000/v1"
        );
        assert_eq!(
            url("http://10.0.0.5:8000/api/v1", Protocol::OpenaiChat),
            "http://10.0.0.5:8000/api/v1"
        );
        assert_eq!(
            url("llm.example.com", Protocol::OpenaiChat),
            "https://llm.example.com/v1"
        );
        assert_eq!(
            url("https://llm.example.com/openai", Protocol::OpenaiChat),
            "https://llm.example.com/openai"
        );
        assert_eq!(url("192.168.1.20", Protocol::Ollama), "http://192.168.1.20");
        assert_eq!(
            url("192.168.1.20:11434/", Protocol::Ollama),
            "http://192.168.1.20:11434"
        );
        assert_eq!(url("localhost:1234", Protocol::OpenaiChat), "http://localhost:1234/v1");
        assert_eq!(
            url("  https://LLM.Example.com  ", Protocol::Ollama),
            "https://llm.example.com"
        );
    }

    #[test]
    fn plain_http_is_for_loopback_and_private_ips_only() {
        for ok in [
            "http://192.168.1.20:8080",
            "http://10.1.2.3",
            "http://172.20.0.4:9",
            "http://100.64.0.7:8000",
            "http://[fd00::5]:8000",
            "http://127.0.0.1:8080",
            "http://localhost:8080",
        ] {
            assert!(built(ok, Protocol::OpenaiChat).is_ok(), "{ok}");
        }
        for bad in [
            "http://llm.example.com",
            "http://pi.local:8080",
            "http://8.8.8.8",
            "http://169.254.169.254",
            "http://0.0.0.0:8080",
            "http://[fe80::1]",
        ] {
            let e = built(bad, Protocol::OpenaiChat).unwrap_err();
            assert!(e.contains("https") && !e.contains("panicked"), "{bad}: {e}");
        }
    }

    #[test]
    fn junk_and_unsafe_input_is_rejected() {
        for bad in [
            "",
            "   ",
            "ftp://192.168.1.2",
            "https://user:pass@llm.example.com",
            "https://llm.example.com/v1?key=1",
            "https://llm.example.com/v1#x",
            "not a host",
            "https://",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(built(bad, Protocol::OpenaiChat).is_err(), "{bad:?}");
        }
        for p in [Protocol::Anthropic, Protocol::Gemini, Protocol::Bedrock] {
            assert!(built("192.168.1.2", p).is_err(), "{p:?}");
        }
    }

    #[test]
    fn the_preset_carries_no_secret_and_needs_no_key() {
        let (p, host) = build_preset(&input(
            "192.168.1.20:8080",
            Protocol::OpenaiChat,
            Some("tok_secret_value"),
        ))
        .unwrap();
        assert!(!p.key_required && p.key_env.is_none());
        assert_eq!(host, "192.168.1.20");
        assert!(p.id.starts_with("server-192-168-1-20-8080-"), "{}", p.id);
        assert_eq!(p.protocol, Protocol::OpenaiChat);
        assert!(!serde_json::to_string(&p).unwrap().contains("tok_secret_value"));
        let json = serde_json::to_string_pretty(&p).unwrap();
        assert!(
            crate::providers::preset::parse_user_preset("x.json", &json).is_ok(),
            "round trips"
        );
    }

    struct World {
        _dir: tempfile::TempDir,
        user: std::path::PathBuf,
        hub: Hub,
        keys: crate::security::keys::KeyStore,
        optin: BTreeMap<String, String>,
    }

    fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("providers");
        let reg = PresetRegistry::load(&source_builtin_dir(), Some(&user)).unwrap();
        let hub = Hub::new(reg, Catalog::new(Snapshot::default()), Allowlist::new());
        World {
            _dir: dir,
            user,
            hub,
            keys: memory_store(),
            optin: BTreeMap::new(),
        }
    }

    fn allowed(w: &World) -> BTreeSet<String> {
        w.hub
            .client()
            .allowlist()
            .entries()
            .into_iter()
            .map(|(h, _)| h)
            .collect()
    }

    fn apply(w: &World) {
        w.hub.set_enabled_keyless(w.optin.clone());
        w.hub.refresh_allowlist(&w.keys, &[]);
    }

    #[test]
    fn adding_a_lan_server_allowlists_exactly_that_host() {
        let mut w = world();
        apply(&w);
        let before = allowed(&w);
        assert!(!before.contains("192.168.1.20"));

        let added = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("192.168.1.20:8080", Protocol::OpenaiChat, Some("tok_secret_value_123")),
            &mut w.optin,
        )
        .unwrap();
        assert_eq!(added.host, "192.168.1.20");
        assert!(added.plain_http);
        assert_eq!(w.optin.get(&added.id).map(String::as_str), Some("192.168.1.20"));
        apply(&w);

        let after = allowed(&w);
        let new: Vec<_> = after.difference(&before).cloned().collect();
        assert_eq!(new, ["192.168.1.20"], "only the typed host");
        assert_eq!(
            w.hub
                .client()
                .allowlist()
                .entries()
                .into_iter()
                .find(|(h, _)| h == "192.168.1.20")
                .unwrap()
                .1,
            ALLOW_SOURCE
        );
        let ep = w.hub.endpoint(&added.id, &w.keys).unwrap();
        assert_eq!(ep.base_url, "http://192.168.1.20:8080/v1");
        assert!(ep.key.is_some(), "the token is attached once the host is allowed");
        let v = w
            .hub
            .views(&w.keys, &[])
            .into_iter()
            .find(|v| v.id == added.id)
            .unwrap();
        assert!(v.configured && v.user_pack && v.keyless_enabled);
        assert!(v.warning.unwrap().contains("plain http"));
    }

    #[test]
    fn the_token_lives_in_the_key_store_only() {
        let mut w = world();
        let secret = "tok_secret_value_123";
        let added = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("https://llm.example.com", Protocol::OpenaiChat, Some(secret)),
            &mut w.optin,
        )
        .unwrap();
        use age::secrecy::ExposeSecret;
        assert_eq!(w.keys.get(&added.id).unwrap().unwrap().expose_secret(), secret);
        for entry in std::fs::read_dir(&w.user).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains(secret), "pack file must not hold the token");
        }
        assert!(!serde_json::to_string(&w.optin).unwrap().contains(secret));
        assert!(!serde_json::to_string(&added).unwrap().contains(secret));
        let views = serde_json::to_string(&w.hub.views(&w.keys, &[])).unwrap();
        assert!(!views.contains(secret));
    }

    #[test]
    fn the_server_is_a_normal_user_pack_that_reloads() {
        let mut w = world();
        let added = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("10.0.0.9:11434", Protocol::Ollama, None),
            &mut w.optin,
        )
        .unwrap();
        let reg = PresetRegistry::load(&source_builtin_dir(), Some(&w.user)).unwrap();
        assert!(reg.warnings.is_empty(), "{:?}", reg.warnings);
        let p = reg.get(&added.id).unwrap();
        assert_eq!(
            (p.protocol, p.base_url.as_str()),
            (Protocol::Ollama, "http://10.0.0.9:11434")
        );
        assert_eq!(reg.origin(&added.id), Some(crate::providers::preset::Origin::User));
        assert!(w.keys.get(&added.id).unwrap().is_none(), "no token, none stored");
        // Adding it again updates in place instead of duplicating.
        add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("10.0.0.9:11434", Protocol::OpenaiChat, None),
            &mut w.optin,
        )
        .unwrap();
        assert_eq!(std::fs::read_dir(&w.user).unwrap().count(), 1);
    }

    #[test]
    fn a_loopback_server_needs_no_consent_entry() {
        let mut w = world();
        let added = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("localhost:9000", Protocol::OpenaiChat, None),
            &mut w.optin,
        )
        .unwrap();
        assert!(w.optin.is_empty());
        assert!(!added.plain_http);
    }

    #[test]
    fn a_failed_add_leaves_nothing_behind() {
        let mut w = world();
        let err = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input(
                "http://evil.example.com",
                Protocol::OpenaiChat,
                Some("tok_secret_value_123"),
            ),
            &mut w.optin,
        )
        .unwrap_err();
        assert!(err.contains("https"));
        assert!(!w.user.exists() || std::fs::read_dir(&w.user).unwrap().count() == 0);
        assert!(w.optin.is_empty());
        assert!(w.keys.get("server-evil-example-com").unwrap().is_none());
    }

    #[test]
    fn ids_are_injective_across_hosts() {
        let id = |a: &str| built(a, Protocol::OpenaiChat).unwrap().0.id;
        assert_ne!(id("https://llm.example.com"), id("https://llm-example.com"));
        assert_ne!(id("https://a.example.com:8080"), id("https://a.example.com:8081"));
        let long_a = format!("https://{}a.example.com", "x".repeat(70));
        let long_b = format!("https://{}b.example.com", "x".repeat(70));
        assert_ne!(
            id(&long_a),
            id(&long_b),
            "hosts that differ only past the readable part"
        );
        assert_eq!(
            id("https://llm.example.com"),
            id("HTTPS://LLM.example.com/"),
            "same host, same id"
        );
        assert!(id(&long_a).len() < 80);
        assert!(
            id("llm.example.com")
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
    }

    #[test]
    fn a_blank_token_re_add_to_a_different_host_never_sends_the_old_token() {
        let mut w = world();
        let old = "tok_for_the_first_host_123";
        let first = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("https://llm.example.com", Protocol::OpenaiChat, Some(old)),
            &mut w.optin,
        )
        .unwrap();
        let second = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("https://llm-example.com", Protocol::OpenaiChat, None),
            &mut w.optin,
        )
        .unwrap();
        assert_ne!(first.id, second.id);
        apply(&w);
        assert!(w.keys.get(&second.id).unwrap().is_none());
        assert!(w.hub.endpoint(&second.id, &w.keys).unwrap().key.is_none());
        // The first server keeps its own token.
        assert!(w.hub.endpoint(&first.id, &w.keys).unwrap().key.is_some());
    }

    #[test]
    fn a_blank_token_re_add_to_the_same_host_keeps_the_token() {
        let mut w = world();
        let a = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input(
                "https://llm.example.com",
                Protocol::OpenaiChat,
                Some("tok_keep_me_123456"),
            ),
            &mut w.optin,
        )
        .unwrap();
        add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("https://llm.example.com", Protocol::Ollama, None),
            &mut w.optin,
        )
        .unwrap();
        assert!(w.keys.get(&a.id).unwrap().is_some());
    }

    #[test]
    fn a_stored_key_is_dropped_when_the_pack_with_that_id_points_elsewhere() {
        let mut w = world();
        let (preset, _) = build_preset(&input("https://new.example.com", Protocol::OpenaiChat, None)).unwrap();
        // A hand-made pack that already uses this id for another host, with a token saved for it.
        let mut old = preset.clone();
        old.base_url = "https://old.example.com/v1".into();
        std::fs::create_dir_all(&w.user).unwrap();
        std::fs::write(
            w.user.join(format!("{}.json", old.id)),
            serde_json::to_string(&old).unwrap(),
        )
        .unwrap();
        w.hub
            .replace_registry(PresetRegistry::load(&source_builtin_dir(), Some(&w.user)).unwrap());
        w.keys
            .set(&old.id, SecretString::from("tok_for_the_old_host_123"))
            .unwrap();

        let added = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("https://new.example.com", Protocol::OpenaiChat, None),
            &mut w.optin,
        )
        .unwrap();
        assert_eq!(added.id, old.id);
        assert!(
            w.keys.get(&added.id).unwrap().is_none(),
            "the old host token must not follow the id"
        );
    }

    #[test]
    fn ipv4_mapped_ipv6_cannot_smuggle_an_unusable_address() {
        for bad in [
            "https://[::ffff:169.254.169.254]",
            "https://[::ffff:0.0.0.0]",
            "https://[::ffff:224.0.0.1]",
            "https://169.254.169.254",
        ] {
            assert!(built(bad, Protocol::OpenaiChat).is_err(), "{bad}");
        }
        assert!(built("https://[::ffff:8.8.8.8]", Protocol::OpenaiChat).is_ok());
    }

    #[test]
    fn loopback_is_the_whole_127_block_everywhere() {
        let (p, _) = built("http://127.0.0.2:8000", Protocol::OpenaiChat).unwrap();
        let json = serde_json::to_string(&p).unwrap();
        assert!(
            crate::providers::preset::parse_user_preset("x.json", &json).is_ok(),
            "pack validates"
        );
        assert!(p.is_loopback(&BTreeMap::new()));
        let mut w = world();
        let added = add(
            &w.hub,
            &w.keys,
            &source_builtin_dir(),
            &w.user,
            input("127.0.0.2:8000", Protocol::OpenaiChat, None),
            &mut w.optin,
        )
        .unwrap();
        assert!(!added.plain_http && w.optin.is_empty());
    }
}
