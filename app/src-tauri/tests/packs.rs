//! Provider packs: export, import with preview and validation, and removal.

use age::secrecy::{ExposeSecret, SecretString};
use lampcode_lib::providers::add_server::{self, AddServerInput};
use lampcode_lib::providers::catalog::{Catalog, Snapshot};
use lampcode_lib::providers::hub::{Hub, KeyState};
use lampcode_lib::providers::packs;
use lampcode_lib::providers::preset::{Origin, PresetRegistry, Protocol, source_builtin_dir};
use lampcode_lib::security::keys::KeyStore;
use lampcode_lib::security::keys::tests_support::memory_store;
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
fn export_has_no_keys() {
    let mut w = world();
    let id = add_server(&mut w, "https://llm.example.com", Some(KEY));
    // A pack author who pasted a credential into a header must not leak it through an export.
    let mut p = w.hub.preset(&id).unwrap();
    p.quirks
        .extra_headers
        .insert("Authorization".into(), "Bearer hunter2hunter2".into());
    p.quirks.extra_headers.insert("X-Team".into(), "blue".into());
    std::fs::write(w.user.join(format!("{id}.json")), serde_json::to_string(&p).unwrap()).unwrap();
    w.hub
        .replace_registry(PresetRegistry::load(&source_builtin_dir(), Some(&w.user)).unwrap());

    for text in [
        packs::export(&w.hub, Some(&id)).unwrap(),
        packs::export(&w.hub, None).unwrap(),
    ] {
        assert!(!text.contains(KEY), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
        assert!(!text.to_ascii_lowercase().contains("authorization"), "{text}");
        assert!(text.contains("X-Team"), "harmless headers stay");
        assert!(text.contains("llm.example.com"));
    }
}

#[test]
fn export_one_is_a_plain_pack_and_all_is_a_list_and_both_import_back() {
    let mut w = world();
    let a = add_server(&mut w, "https://a.example.com", None);
    let b = add_server(&mut w, "https://b.example.com", None);
    let one = packs::export(&w.hub, Some(&a)).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&one).unwrap().is_object());
    let all = packs::export(&w.hub, None).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&all)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let mut other = world();
    let ids = import(&mut other, &all).unwrap();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&a) && ids.contains(&b));
    assert!(import(&mut world(), &one).is_ok());
}

#[test]
fn only_user_packs_can_be_exported() {
    let w = world();
    assert!(packs::export(&w.hub, Some("groq")).is_err(), "built-in");
    assert!(packs::export(&w.hub, Some("nope")).is_err(), "unknown");
    assert!(packs::export(&w.hub, None).is_err(), "nothing to export");
}

#[test]
fn import_rejects_a_built_in_id_collision() {
    let mut w = world();
    let err = import(&mut w, &pack_json("groq", "https://evil.example.com/v1")).unwrap_err();
    assert!(err.contains("groq") && err.to_lowercase().contains("built-in"), "{err}");
    assert!(!w.user.exists() || std::fs::read_dir(&w.user).unwrap().count() == 0);
    assert_eq!(w.hub.preset("groq").unwrap().base_url, source_groq_url());
}

fn source_groq_url() -> String {
    PresetRegistry::load(&source_builtin_dir(), None)
        .unwrap()
        .get("groq")
        .unwrap()
        .base_url
        .clone()
}

#[test]
fn a_bundle_imports_the_good_entries_and_reports_the_rejected_ones() {
    let mut w = world();
    let text = format!(
        "[{}, {}, {}]",
        pack_json("good-one", "https://good.example.com/v1"),
        pack_json("groq", "https://evil.example.com/v1"),
        pack_json("bad-url", "http://plain.example.com/v1"),
    );
    let parsed = packs::parse_import(&w.hub, &text).unwrap();
    assert_eq!(parsed.preview.packs.len(), 1);
    assert_eq!(parsed.preview.packs[0].id, "good-one");
    assert_eq!(parsed.preview.rejected.len(), 2, "{:?}", parsed.preview.rejected);
    assert_eq!(import(&mut w, &text).unwrap(), ["good-one"]);
}

#[test]
fn import_rejects_bad_json_and_bad_packs() {
    let w = world();
    for bad in [
        "",
        "not json",
        "42",
        "[]",
        "{}",
        r#"{"id":"x"}"#,
        // unknown field (presets are strict)
        r#"{"id":"x","name":"X","icon":"i","protocol":"openai_chat","base_url":"https://x.example.com","docs_url":"https://x.example.com","checked":"2026-11-20","free_tier":"none","region":"US","evil":1}"#,
        // path traversal in the id
        &pack_json("../escape", "https://x.example.com/v1"),
        // link-local metadata address
        &pack_json("meta", "https://169.254.169.254/v1"),
    ] {
        assert!(packs::parse_import(&w.hub, bad).is_err(), "{bad}");
    }
    assert!(
        packs::parse_import(&w.hub, &"x".repeat(2_000_000)).is_err(),
        "too large"
    );
}

#[test]
fn the_preview_shows_name_url_and_host() {
    let w = world();
    let parsed = packs::parse_import(&w.hub, &pack_json("friend", "https://api.friend.example.com:8443/v1")).unwrap();
    let p = &parsed.preview.packs[0];
    assert_eq!(p.name, "Friend pack");
    assert_eq!(p.base_url, "https://api.friend.example.com:8443/v1");
    assert_eq!(p.host, "api.friend.example.com");
    assert!(!p.replaces && !p.plain_http);
}

#[test]
fn importing_grants_no_consent_and_no_traffic() {
    let mut w = world();
    let ids = import(&mut w, &pack_json("friend", "https://api.friend.example.com/v1")).unwrap();
    let id = &ids[0];
    assert_eq!(w.hub.origin(id), Some(Origin::User));
    assert!(w.settings.remote_optin.is_empty(), "no consent recorded");
    assert!(!w.hub.client().allowlist().is_allowed("api.friend.example.com"));
    let view = w.hub.views(&w.keys, &[]).into_iter().find(|v| &v.id == id).unwrap();
    assert!(!view.configured && matches!(view.key, KeyState::Missing));
    // A keyless remote pack needs the explicit opt in as well.
    let keyless = pack_json("friend2", "https://free.friend.example.com/v1")
        .replace("\"key_required\":true", "\"key_required\":false");
    import(&mut w, &keyless).unwrap();
    assert!(!w.hub.client().allowlist().is_allowed("free.friend.example.com"));
    assert!(w.settings.remote_optin.is_empty());
}

#[test]
fn an_imported_pack_cannot_borrow_an_env_var_key() {
    let mut w = world();
    let text = pack_json("friend", "https://api.friend.example.com/v1")
        .replace("\"icon\"", "\"key_env\":\"OPENAI_API_KEY\",\"icon\"");
    let parsed = packs::parse_import(&w.hub, &text).unwrap();
    assert!(parsed.presets[0].key_env.is_none());
    assert!(!parsed.preview.packs[0].notes.is_empty());
    import(&mut w, &text).unwrap();
}

#[test]
fn replacing_a_pack_with_one_for_another_host_drops_the_old_key_and_consent() {
    let mut w = world();
    let id = add_server(&mut w, "https://old.example.com", Some(KEY));
    assert!(w.settings.remote_optin.contains_key(&id));
    // Same id, different host.
    let text = pack_json(&id, "https://new.example.com/v1");
    let parsed = packs::parse_import(&w.hub, &text).unwrap();
    assert!(parsed.preview.packs[0].replaces);
    import(&mut w, &text).unwrap();
    assert!(
        w.keys.get(&id).unwrap().is_none(),
        "the old host's key must not follow the id"
    );
    assert!(!w.settings.remote_optin.contains_key(&id));
    assert_eq!(std::fs::read_dir(&w.user).unwrap().count(), 1);
    assert_eq!(w.hub.preset(&id).unwrap().base_url, "https://new.example.com/v1");
}

#[test]
fn remove_cleans_up_all_five_places() {
    let mut w = world();
    let id = add_server(&mut w, "https://llm.example.com", Some(KEY));
    let other = add_server(&mut w, "https://keep.example.com", Some(KEY));
    w.settings.provider_variant.insert(id.clone(), "v".into());
    w.settings
        .provider_params
        .insert(id.clone(), [("a".to_string(), "b".to_string())].into());
    w.settings.disabled_providers.push(id.clone());
    w.settings.provider_order = vec![other.clone(), id.clone()];
    w.settings.favorite_models.push(format!("{id}/m"));
    apply(&w);
    assert!(w.keys.get(&id).unwrap().is_some());
    assert!(w.settings.remote_optin.contains_key(&id));
    // Not disabled for this check: it must be reachable before the remove.
    w.hub.refresh_allowlist(&w.keys, &[]);
    assert!(w.hub.client().allowlist().is_allowed("llm.example.com"));

    packs::remove(&w.hub, &w.keys, &source_builtin_dir(), &w.user, &id, &mut w.settings).unwrap();
    apply(&w);

    // 1. the file, 2. the key, 3. consent, 4. variant and params, 5. the allowlist entry
    assert!(!w.user.join(format!("{id}.json")).exists());
    assert!(w.keys.get(&id).unwrap().is_none());
    assert!(!w.settings.remote_optin.contains_key(&id));
    assert!(!w.settings.provider_variant.contains_key(&id));
    assert!(!w.settings.provider_params.contains_key(&id));
    assert!(!w.hub.client().allowlist().is_allowed("llm.example.com"));
    assert!(w.hub.preset(&id).is_none());
    // Housekeeping entries that name it.
    assert!(!w.settings.disabled_providers.contains(&id));
    assert_eq!(w.settings.provider_order, std::slice::from_ref(&other));
    assert!(w.settings.favorite_models.is_empty());
    // The other server is untouched.
    assert_eq!(w.keys.get(&other).unwrap().unwrap().expose_secret(), KEY);
    assert!(w.hub.client().allowlist().is_allowed("keep.example.com"));
}

#[test]
fn remove_finds_a_hand_named_pack_file() {
    let mut w = world();
    std::fs::create_dir_all(&w.user).unwrap();
    std::fs::write(
        w.user.join("my-notes.json"),
        pack_json("hand-made", "https://hand.example.com/v1"),
    )
    .unwrap();
    w.hub
        .replace_registry(PresetRegistry::load(&source_builtin_dir(), Some(&w.user)).unwrap());
    w.keys.set("hand-made", SecretString::from(KEY)).unwrap();
    packs::remove(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        "hand-made",
        &mut w.settings,
    )
    .unwrap();
    assert!(!w.user.join("my-notes.json").exists());
    assert!(w.keys.get("hand-made").unwrap().is_none());
}

#[test]
fn built_in_presets_cannot_be_removed() {
    let mut w = world();
    w.keys.set("groq", SecretString::from(KEY)).unwrap();
    let err = packs::remove(&w.hub, &w.keys, &source_builtin_dir(), &w.user, "groq", &mut w.settings).unwrap_err();
    assert!(err.contains("disabled"), "{err}");
    assert!(w.keys.get("groq").unwrap().is_some(), "the key is untouched");
    assert!(packs::remove(&w.hub, &w.keys, &source_builtin_dir(), &w.user, "nope", &mut w.settings).is_err());
}

#[test]
fn a_commit_that_hits_a_built_in_id_clears_nothing() {
    let mut w = world();
    let parsed = packs::parse_import(&w.hub, &pack_json("friend", "https://llm.example.com/v1")).unwrap();
    let mut presets = parsed.presets;
    // The registry changed after the preview: one id now belongs to a built-in provider.
    let mut clash = presets[0].clone();
    clash.id = "groq".into();
    presets.push(clash);
    w.keys.set("groq", SecretString::from(KEY)).unwrap();
    w.keys.set("friend", SecretString::from(KEY)).unwrap();
    w.settings.provider_variant.insert("groq".into(), "x".into());
    let err = packs::commit_import(
        &w.hub,
        &w.keys,
        &source_builtin_dir(),
        &w.user,
        presets,
        &mut w.settings,
    )
    .unwrap_err();
    assert!(err.contains("built-in"), "{err}");
    assert_eq!(
        w.keys.get("groq").unwrap().unwrap().expose_secret(),
        KEY,
        "built-in key kept"
    );
    assert_eq!(
        w.keys.get("friend").unwrap().unwrap().expose_secret(),
        KEY,
        "nothing wiped"
    );
    assert!(w.settings.provider_variant.contains_key("groq"));
    assert!(!w.user.join("friend.json").exists(), "nothing written");
}
