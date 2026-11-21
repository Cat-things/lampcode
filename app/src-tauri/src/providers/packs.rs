//! Provider packs: a provider is a JSON file in the user's providers folder. This module exports
//! them, imports them from a file the user picked, and removes them.
//!
//! Nothing here grants access. Importing writes a file and nothing else: no key, no consent
//! (`remote_optin`) and no allowlist entry, so an imported remote provider gets no traffic until
//! the user adds a key or opts in under the normal rules. Packs are never fetched from the
//! internet, and exports never carry a key.

use super::add_server::{is_unusable_ip, write_pack};
use super::hub::Hub;
use super::preset::{FreeTier, Origin, Preset, PresetRegistry, Protocol, is_loopback_host, parse_user_preset};
use crate::security::keys::KeyStore;
use crate::security::redact;
use crate::storage::Settings;
use serde::Serialize;
use serde_json::Value;
use specta::Type;
use std::path::{Path, PathBuf};

/// A pack file is a few hundred bytes; anything past this is not a pack.
pub const MAX_IMPORT_BYTES: usize = 1_000_000;
const MAX_PACKS_PER_FILE: usize = 100;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PackVariant {
    pub name: String,
    pub base_url: String,
    pub host: String,
}

/// What the user is asked to confirm for one pack.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PackPreview {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub host: String,
    pub protocol: Protocol,
    pub plain_http: bool,
    pub key_required: bool,
    pub docs_url: String,
    /// Other endpoints the pack offers, with the host each would talk to.
    pub variants: Vec<PackVariant>,
    /// A custom provider with this id exists and will be overwritten.
    pub replaces: bool,
    /// Things the import changed or left out, shown to the user.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportPreview {
    pub packs: Vec<PackPreview>,
    /// Entries that were refused, each with the reason.
    pub rejected: Vec<String>,
}

pub struct ParsedImport {
    pub presets: Vec<Preset>,
    pub preview: ImportPreview,
}

/// Header names that carry credentials. A pack must not smuggle a key in a static header.
fn is_secret_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["auth", "key", "token", "secret", "cookie", "password", "credential"]
        .iter()
        .any(|w| n.contains(w))
}

/// Remove anything that looks like a credential from a preset (static headers whose name or
/// value gives them away). Returns what was removed, for the notes.
fn strip_secrets(p: &mut Preset) -> Vec<String> {
    let mut notes = Vec::new();
    let bad: Vec<String> = p
        .quirks
        .extra_headers
        .iter()
        .filter(|(k, v)| is_secret_header(k) || redact(v) != v.as_str())
        .map(|(k, _)| k.clone())
        .collect();
    for k in bad {
        p.quirks.extra_headers.remove(&k);
        notes.push(format!("Removed the header {k:?}: keys are never stored in a pack."));
    }
    notes
}

fn host_of(base_url: &str) -> String {
    url::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

/// An imported pack on a remote host must not be able to say its models are free: Health only
/// sends requests to models known to cost nothing, and a pack could otherwise name a paid model
/// "free" (tier, `:free` suffix or a catalog entry) to get a paid request sent. Judged on the main
/// URL and every variant; a host that cannot be read counts as remote.
fn normalize_free_claims(p: &mut Preset) -> bool {
    let remote = std::iter::once(&p.base_url)
        .chain(p.variants.iter().map(|v| &v.base_url))
        .any(|u| !is_loopback_host(&host_of(u)));
    if !remote {
        return false;
    }
    let changed = p.free_tier != FreeTier::Unknown || p.quirks.model_id.free_suffix.is_some() || p.catalog_id.is_some();
    p.free_tier = FreeTier::Unknown;
    p.quirks.model_id.free_suffix = None;
    p.catalog_id = None;
    changed
}

fn unusable_address(p: &Preset) -> Option<String> {
    std::iter::once(&p.base_url)
        .chain(p.variants.iter().map(|v| &v.base_url))
        .find(|u| {
            // Placeholders are filled in later; only literal addresses can be judged here.
            url::Url::parse(u)
                .ok()
                .is_some_and(|parsed| parsed.host().is_some_and(|h| is_unusable_ip(&h)))
        })
        .cloned()
}

/// Validate pack JSON (one pack, or a list of them) with the same rules as the packs folder,
/// and build the preview. Entries that fail are reported, the rest can still be imported. An
/// error is returned when nothing in the file can be imported.
pub fn parse_import(hub: &Hub, text: &str) -> Result<ParsedImport, String> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err("That file is too large to be a provider pack.".into());
    }
    let value: Value = serde_json::from_str(text).map_err(|_| "That file is not valid JSON.".to_string())?;
    let entries: Vec<Value> = match value {
        Value::Array(a) => a,
        v @ Value::Object(_) => vec![v],
        _ => return Err("That file is not a provider pack.".into()),
    };
    if entries.is_empty() {
        return Err("That file has no providers in it.".into());
    }
    if entries.len() > MAX_PACKS_PER_FILE {
        return Err(format!("That file has more than {MAX_PACKS_PER_FILE} providers."));
    }
    let single = entries.len() == 1;
    let mut presets: Vec<Preset> = Vec::new();
    let mut packs: Vec<PackPreview> = Vec::new();
    let mut rejected: Vec<String> = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let label = entry
            .get("id")
            .and_then(Value::as_str)
            .map(|s| format!("{s:?}"))
            .unwrap_or_else(|| format!("entry {}", i + 1));
        let mut reject = |why: String| rejected.push(format!("{label}: {why}"));
        let mut preset = match parse_user_preset(&format!("{label}.json"), &entry.to_string()) {
            Ok(p) => p,
            Err(e) => {
                reject(strip_file_prefix(&e.to_string()));
                continue;
            }
        };
        if hub.origin(&preset.id) == Some(Origin::Builtin) {
            reject(format!(
                "the id {:?} belongs to a built-in provider, which a pack cannot replace.",
                preset.id
            ));
            continue;
        }
        if presets.iter().any(|p| p.id == preset.id) {
            reject("the id appears twice in this file.".into());
            continue;
        }
        if let Some(u) = unusable_address(&preset) {
            reject(format!(
                "{u} is not an address anything should be sent to (unspecified, multicast or link-local)."
            ));
            continue;
        }
        let mut notes = strip_secrets(&mut preset);
        if preset.key_env.take().is_some() {
            notes.push(
                "Ignored its env var setting: an imported pack never reads keys from your environment. \
                 Add a key in LampCode instead."
                    .into(),
            );
        }
        if normalize_free_claims(&mut preset) {
            notes.push("Ignored its free tier and free model claims: LampCode only treats models as free by their listed price.".into());
        }
        let (had_warning, had_signup) = (preset.warning.take().is_some(), preset.signup_url.take().is_some());
        if had_warning || had_signup {
            notes.push("Removed its warning text and sign-up link: only LampCode's own notices are shown.".into());
        }
        let replaces = hub.origin(&preset.id) == Some(Origin::User);
        if replaces {
            notes.push(
                "This replaces the provider you already have with this id. Its saved key, allowed host and settings will be cleared."
                    .into(),
            );
        }
        packs.push(PackPreview {
            id: preset.id.clone(),
            name: preset.name.clone(),
            base_url: preset.base_url.clone(),
            host: host_of(&preset.base_url),
            protocol: preset.protocol,
            plain_http: preset.uses_plain_http_remote(&Default::default()),
            key_required: preset.key_required,
            docs_url: preset.docs_url.clone(),
            variants: preset
                .variants
                .iter()
                .map(|v| PackVariant {
                    name: v.name.clone(),
                    base_url: v.base_url.clone(),
                    host: host_of(&v.base_url),
                })
                .collect(),
            replaces,
            notes,
        });
        presets.push(preset);
    }
    if presets.is_empty() {
        let why = rejected.join(" ");
        return Err(if single {
            format!("That pack was not imported. {why}")
        } else {
            format!("None of those providers could be imported. {why}")
        });
    }
    Ok(ParsedImport {
        presets,
        preview: ImportPreview { packs, rejected },
    })
}

/// `PresetError` text starts with the file name we made up; the reason is what matters.
fn strip_file_prefix(msg: &str) -> String {
    match msg.split_once(": ") {
        Some((file, rest)) if file.ends_with(".json") => rest.to_string(),
        _ => msg.to_string(),
    }
}

/// The file in the packs folder that holds provider `id`, whatever it is named.
fn find_pack_file(user_dir: &Path, id: &str) -> Option<PathBuf> {
    std::fs::read_dir(user_dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .find(|p| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|t| parse_user_preset("pack.json", &t).ok())
                .is_some_and(|preset| preset.id == id)
        })
}

/// Write the confirmed packs and reload the registry. Either all of them are saved or none
/// (a failure restores the files that were there before). No key, consent or allowlist entry is
/// created, and everything stored under an imported id is cleared first (see below).
pub fn commit_import(
    hub: &Hub,
    keys: &KeyStore,
    builtin_dir: &Path,
    user_dir: &Path,
    presets: Vec<Preset>,
    settings: &mut Settings,
) -> Result<(), String> {
    // (path, content before) for every file we touch, so a failure can put them back.
    let mut backups: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let restore = |backups: &[(PathBuf, Option<Vec<u8>>)]| {
        for (path, before) in backups.iter().rev() {
            match before {
                Some(bytes) => {
                    let _ = std::fs::write(path, bytes);
                }
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    };
    // An id that already has state (a saved key, consent, an endpoint choice, params, an env var
    // mapping) never carries it into the imported pack, whether or not the old pack is still in the
    // registry: a pack must not inherit a secret or a grant that was made for something else.
    // Done before anything is written, so a key store that refuses (locked) stops the import
    // with nothing written. The built-in check runs before it: the registry may have changed
    // since the preview, and a built-in provider's key must never be cleared by an import.
    if let Some(p) = presets.iter().find(|p| hub.origin(&p.id) == Some(Origin::Builtin)) {
        return Err(format!("{:?} belongs to a built-in provider.", p.id));
    }
    for preset in &presets {
        keys.delete(&preset.id)
            .map_err(|e| redact(&format!("Could not clear the saved key for {:?}: {e}", preset.id)).into_owned())?;
        keys.unregister_env_var(&preset.id);
        settings.remote_optin.remove(&preset.id);
        settings.provider_variant.remove(&preset.id);
        settings.provider_params.remove(&preset.id);
    }
    for preset in &presets {
        let target = user_dir.join(format!("{}.json", preset.id));
        let elsewhere = find_pack_file(user_dir, &preset.id).filter(|p| p != &target);
        for path in std::iter::once(target.clone()).chain(elsewhere.clone()) {
            backups.push((path.clone(), std::fs::read(&path).ok()));
        }
        if let Err(e) = write_pack(user_dir, preset) {
            restore(&backups);
            return Err(e);
        }
        if let Some(old) = elsewhere {
            // A hand-named file with the same id would shadow or duplicate the new one.
            let _ = std::fs::remove_file(old);
        }
    }
    let reg = match PresetRegistry::load(builtin_dir, Some(user_dir)) {
        Ok(r) if presets.iter().all(|p| r.origin(&p.id) == Some(Origin::User)) => r,
        other => {
            restore(&backups);
            return Err(match other {
                Err(e) => e.to_string(),
                Ok(_) => "One of those ids is already used by a built-in provider.".into(),
            });
        }
    };
    hub.replace_registry(reg);
    Ok(())
}

fn export_value(p: &Preset) -> Result<Value, String> {
    let mut p = p.clone();
    strip_secrets(&mut p);
    serde_json::to_value(&p).map_err(|e| e.to_string())
}

/// JSON text for one user pack (a plain pack file) or, with `None`, every user pack (a list).
/// Only data that is already in the pack is written, and credential-looking headers are
/// removed, so an export never contains a key.
pub fn export(hub: &Hub, id: Option<&str>) -> Result<String, String> {
    let text = match id {
        Some(id) => {
            if hub.origin(id) != Some(Origin::User) {
                return Err("Only providers you added or imported can be exported.".into());
            }
            let p = hub.preset(id).ok_or("unknown provider")?;
            serde_json::to_string_pretty(&export_value(&p)?)
        }
        None => {
            let mut all = hub.user_presets();
            if all.is_empty() {
                return Err("You have no custom providers to export.".into());
            }
            all.sort_by(|a, b| a.id.cmp(&b.id));
            let values: Result<Vec<Value>, String> = all.iter().map(export_value).collect();
            serde_json::to_string_pretty(&values?)
        }
    }
    .map_err(|e| e.to_string())?;
    // Belt and braces: nothing key-shaped leaves the app.
    Ok(redact(&text).into_owned())
}

/// Delete a custom provider or added server: its pack file, its key, and every setting that
/// names it (consent, endpoint variant, params, disabled flag, order, favorites). The caller
/// saves `settings`, applies them to the hub and refreshes the allowlist, which then drops the
/// provider's host. Built-in presets cannot be removed, only disabled.
pub fn remove(
    hub: &Hub,
    keys: &KeyStore,
    builtin_dir: &Path,
    user_dir: &Path,
    id: &str,
    settings: &mut Settings,
) -> Result<(), String> {
    match hub.origin(id) {
        Some(Origin::User) => {}
        Some(Origin::Builtin) => return Err("Built-in providers cannot be removed, only disabled.".into()),
        None => return Err("That provider does not exist.".into()),
    }
    // The key first: if the key store refuses (for example it is locked), nothing else changed.
    keys.delete(id)
        .map_err(|e| redact(&format!("Could not delete the saved key: {e}")).into_owned())?;
    keys.unregister_env_var(id);
    if let Some(file) = find_pack_file(user_dir, id) {
        std::fs::remove_file(&file).map_err(|e| format!("Could not delete the pack file: {e}"))?;
    }
    settings.remote_optin.remove(id);
    settings.provider_variant.remove(id);
    settings.provider_params.remove(id);
    settings.disabled_providers.retain(|p| p != id);
    settings.provider_order.retain(|p| p != id);
    let prefix = format!("{id}/");
    settings.favorite_models.retain(|m| !m.starts_with(&prefix));
    let reg = PresetRegistry::load(builtin_dir, Some(user_dir)).map_err(|e| e.to_string())?;
    hub.replace_registry(reg);
    Ok(())
}
