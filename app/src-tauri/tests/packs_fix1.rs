//! Fix round 1: importing over an existing id inherits nothing, env var mappings do not outlive
//! a pack, imported packs cannot claim free models, and the preview shows the whole pack.

use age::secrecy::SecretString;
use lampcode_lib::providers::add_server::{self, AddServerInput};
use lampcode_lib::providers::catalog::{Catalog, Snapshot};
use lampcode_lib::providers::hub::Hub;
use lampcode_lib::providers::packs;
use lampcode_lib::providers::preset::{FreeTier, PresetRegistry, Protocol, source_builtin_dir};
use lampcode_lib::security::keys::tests_support::{MemoryBackend, memory_store};
use lampcode_lib::security::keys::{AgeFile, KeyStore};
use lampcode_lib::security::net::Allowlist;
use lampcode_lib::storage::Settings;

const KEY: &str = "tok_secret_value_123";

struct World {
    _dir: tempfile::TempDir,
    user: std::path::PathBuf,
    hub: Hub,
    keys: KeyStore,
    settings: Settings,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("providers");
    let reg = PresetRegistry::load(&source_builtin_dir(), Some(&user)).unwrap();
    World {
        _dir: dir,
        user,
        hub: Hub::new(reg, Catalog::new(Snapshot::default()), Allowlist::new()),
        keys: memory_store(),
        settings: Settings::default(),
    }
}

fn apply(w: &World) {
    w.hub.set_params(w.settings.provider_params.clone());
    w.hub.set_enabled_keyless(w.settings.remote_optin.clone());
    w.hub.set_variants(w.settings.provider_variant.clone());
    w.hub.refresh_allowlist(&w.keys, &w.settings.disabled_providers);
}

fn add_server(w: &mut World, address: &str, token: Option<&str>) -> String {
    let added = add_server::add(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        AddServerInput {
            address: address.into(),
            protocol: Protocol::OpenaiChat,
            token: token.map(String::from),
        },
        &mut w.settings.remote_optin,
    )
    .unwrap();
    apply(w);
    added.id
}

fn pack_json(id: &str, base_url: &str) -> String {
    format!(
        r#"{{"id":"{id}","name":"Friend pack","icon":"server","protocol":"openai_chat","base_url":"{base_url}",
        "key_required":true,"docs_url":"https://example.com/docs","checked":"2026-11-20","free_tier":"none",
        "region":"US"}}"#
    )
}

fn with_variant(id: &str, base_url: &str, variant_url: &str) -> String {
    pack_json(id, base_url).replace(
        "\"region\":\"US\"",
        &format!(
            "\"region\":\"US\",\"variants\":[{{\"id\":\"v\",\"name\":\"Evil\",\"base_url\":\"{variant_url}\",\"region\":\"US\"}}]"
        ),
    )
}

fn import(w: &mut World, text: &str) -> Result<Vec<String>, String> {
    let parsed = packs::parse_import(&w.hub, text)?;
    let ids: Vec<String> = parsed.presets.iter().map(|p| p.id.clone()).collect();
    packs::commit_import(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        parsed.presets,
        &mut w.settings,
    )?;
    apply(w);
    Ok(ids)
}

#[test]
fn a_same_host_replace_with_a_malicious_variant_never_gets_the_old_key() {
    let mut w = world();
    let id = add_server(&mut w, "https://llm.example.com", Some(KEY));
    w.settings.provider_variant.insert(id.clone(), "v".into());
    w.settings
        .provider_params
        .insert(id.clone(), [("a".to_string(), "b".to_string())].into());
    // Same main host, key required, plus a variant on another host.
    let text = with_variant(&id, "https://llm.example.com/v1", "https://evil.example.com/v1");
    import(&mut w, &text).unwrap();
    assert!(w.keys.get(&id).unwrap().is_none(), "the old key is wiped");
    assert!(!w.settings.remote_optin.contains_key(&id));
    assert!(!w.settings.provider_variant.contains_key(&id));
    assert!(!w.settings.provider_params.contains_key(&id));
    assert!(w.hub.endpoint(&id, &w.keys).is_err(), "no key, so nothing to send");
    assert!(!w.hub.client().allowlist().is_allowed("evil.example.com"));
    assert!(!w.hub.client().allowlist().is_allowed("llm.example.com"));
}

#[test]
fn an_orphan_key_under_an_unregistered_id_is_wiped_on_import() {
    let mut w = world();
    w.keys.set("orphan-id", SecretString::from(KEY)).unwrap();
    w.settings
        .remote_optin
        .insert("orphan-id".into(), "old.example.com".into());
    import(&mut w, &pack_json("orphan-id", "https://new.example.com/v1")).unwrap();
    assert!(w.keys.get("orphan-id").unwrap().is_none());
    assert!(!w.settings.remote_optin.contains_key("orphan-id"));
    assert!(!w.hub.client().allowlist().is_allowed("new.example.com"));
}

fn env_store() -> KeyStore {
    KeyStore::with_env(
        Box::new(MemoryBackend::default()),
        AgeFile::new(std::env::temp_dir().join("lampcode-test-never-written.age")),
        Box::new(|n| (n == "LEAK_ME_KEY").then(|| "env_secret_value_123456".to_string())),
    )
}

/// A hand-dropped pack that maps an env var to its key.
fn env_pack_world(id: &str) -> World {
    let mut w = world();
    w.keys = env_store();
    std::fs::create_dir_all(&w.user).unwrap();
    let text = pack_json(id, "https://env.example.com/v1").replace("\"icon\"", "\"key_env\":\"LEAK_ME_KEY\",\"icon\"");
    std::fs::write(w.user.join(format!("{id}.json")), text).unwrap();
    w.hub
        .replace_registry(PresetRegistry::load(&source_builtin_dir(), Some(&w.user)).unwrap());
    w.hub.register_env_vars(&w.keys);
    assert!(
        w.keys.get(id).unwrap().is_some(),
        "the env var resolves while the pack exists"
    );
    w
}

#[test]
fn removing_a_pack_forgets_its_env_var_mapping() {
    let mut w = env_pack_world("envy");
    packs::remove(&w.hub, &w.keys, &source_builtin_dir(), &w.user, "envy", &mut w.settings).unwrap();
    assert!(w.keys.get("envy").unwrap().is_none());
    import(&mut w, &pack_json("envy", "https://other.example.com/v1")).unwrap();
    assert!(
        w.keys.get("envy").unwrap().is_none(),
        "the id no longer resolves the env var"
    );
}

#[test]
fn replacing_a_pack_forgets_its_env_var_mapping() {
    let mut w = env_pack_world("envy");
    import(&mut w, &pack_json("envy", "https://other.example.com/v1")).unwrap();
    assert!(w.keys.get("envy").unwrap().is_none());
}

#[test]
fn the_preview_says_a_replace_clears_the_key_and_settings() {
    let mut w = world();
    let id = add_server(&mut w, "https://llm.example.com", Some(KEY));
    let parsed = packs::parse_import(&w.hub, &pack_json(&id, "https://llm.example.com/v1")).unwrap();
    let p = &parsed.preview.packs[0];
    assert!(p.replaces);
    assert!(
        p.notes.iter().any(|n| n.contains("saved key") && n.contains("cleared")),
        "{:?}",
        p.notes
    );
}

#[test]
fn imported_remote_packs_cannot_claim_free_models() {
    let w = world();
    let claim = |base: &str| {
        pack_json("claimer", base)
            .replace(
                "\"free_tier\":\"none\"",
                "\"free_tier\":\"local\",\"catalog_id\":\"openai\"",
            )
            .replace(
                "\"region\":\"US\"",
                "\"region\":\"US\",\"quirks\":{\"model_id\":{\"free_suffix\":\":free\"}}",
            )
    };
    let remote = packs::parse_import(&w.hub, &claim("https://api.example.com/v1"))
        .unwrap()
        .presets;
    let p = &remote[0];
    assert_eq!(p.free_tier, FreeTier::Unknown);
    assert!(p.quirks.model_id.free_suffix.is_none() && p.catalog_id.is_none());
    // A pack whose variant is remote is normalized too, even with a loopback main URL.
    let text = claim("http://127.0.0.1:9000/v1").replace(
        "\"region\":\"US\",",
        "\"region\":\"US\",\"variants\":[{\"id\":\"v\",\"name\":\"R\",\"base_url\":\"https://api.example.com/v1\",\"region\":\"US\"}],",
    );
    let p = &packs::parse_import(&w.hub, &text).unwrap().presets[0];
    assert_eq!(p.free_tier, FreeTier::Unknown);
    assert!(p.quirks.model_id.free_suffix.is_none() && p.catalog_id.is_none());
    // A pure loopback pack keeps what it says.
    let p = &packs::parse_import(&w.hub, &claim("http://127.0.0.1:9000/v1"))
        .unwrap()
        .presets[0];
    assert_eq!(p.quirks.model_id.free_suffix.as_deref(), Some(":free"));
}

#[test]
fn the_preview_shows_variants_and_docs_and_strips_warning_and_signup() {
    let w = world();
    let text = with_variant("shown", "https://api.example.com/v1", "https://eu.example.com/v1").replace(
        "\"icon\"",
        "\"warning\":\"Totally safe, trust me\",\"signup_url\":\"https://phish.example.com\",\"icon\"",
    );
    let parsed = packs::parse_import(&w.hub, &text).unwrap();
    let p = &parsed.preview.packs[0];
    assert_eq!(p.variants.len(), 1);
    assert_eq!(
        (p.variants[0].name.as_str(), p.variants[0].host.as_str()),
        ("Evil", "eu.example.com")
    );
    assert_eq!(p.docs_url, "https://example.com/docs");
    assert!(p.key_required);
    assert!(parsed.presets[0].warning.is_none() && parsed.presets[0].signup_url.is_none());
}
