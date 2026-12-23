//! Typed IPC surface. Every command and event the frontend can use is
//! registered here; `app/src/ipc/bindings.ts` is generated from this builder
//! and must never be edited by hand.

use crate::agent::permissions::{ApprovalAnswer, Mode};
use crate::agent::{
    AgentInput, Approvals, Route, SessionEvent, Steering, Step, TurnInput, instructions, record_refused,
    run_agent_turn, run_turn,
};
use crate::mcp::Manager as McpManager;
use crate::media::{MediaKind, MediaSet, MediaStore};
use crate::providers::adapters::agent_cli::{self, AgentCliInfo};
use crate::providers::add_server::{self, AddServerInput, AddedServer};
use crate::providers::catalog::{ModelEntry, SNAPSHOT_FILE, Snapshot};
use crate::providers::chain::{self, Chain, ChainContext};
use crate::providers::detect::DetectState;
use crate::providers::health::{self, HealthResult};
use crate::providers::hub::{Hub, ProviderView};
use crate::providers::packs::{self, ImportPreview};
use crate::providers::preset::{FreeTier, Preset};
use crate::providers::quirks::ImageSupport;
use crate::providers::wizard::{self, WizardChatInput, WizardInput, WizardProbe, WizardSaveInput};
use crate::providers::{ProviderError, RateLimitInfo, adapters};
use crate::pty::Shells;
use crate::security::danger::{self, DangerList, DangerRule};
use crate::security::keys::{self, KeyFile, KeyPreview, KeyStore, KeychainSelfTest, OsKeychain, SecretBackend};
use crate::security::net::BlockedAttempt;
use crate::security::vault::{UsedSecrets, VaultAccess};
use crate::storage::db::set_remote_optin;
use crate::storage::recap::Recap;
use crate::storage::sessions::{Project, SearchHit, SessionSummary, StoredMessage};
use crate::storage::spend::{ProviderSpend, SessionCost};
use crate::storage::{Db, ModelRef, Settings, SettingsEdit};
use crate::tools::checkpoint::Checkpoints;
use crate::tools::maker::Maker;
use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Runtime, State, Wry};
use tauri_specta::{Builder, collect_commands};
use tokio_util::sync::CancellationToken;

mod chats;
mod context;
mod mcp;
mod tools;
mod update;
mod vault;
mod web;
mod workspace;

pub use chats::{sessions_purge, wipe_temporary};
pub use context::Drafts;

/// Path of the generated bindings, relative to `src-tauri/`.
pub const BINDINGS_PATH: &str = "../src/ipc/bindings.ts";

pub const KEYCHAIN_SERVICE: &str = "LampCode";
const KEYCHAIN_SELFTEST_SERVICE: &str = "LampCode-selftest";

/// Running turns, so they can be cancelled. Each entry carries a registration number so a turn's
/// guard only ever removes its own entry.
#[derive(Default)]
pub struct Turns(Mutex<HashMap<String, (u64, CancellationToken)>>);

/// Agent state shared by every chat: approval cards waiting for an answer, and the shell
/// processes each session started (killed when the session is deleted or the app exits).
#[derive(Default)]
pub struct AgentState {
    pub approvals: Arc<Approvals>,
    shells: Mutex<HashMap<String, Arc<Shells>>>,
    /// Inbox of each chat's latest agent turn.
    steering: Mutex<HashMap<String, Arc<Steering>>>,
}

impl AgentState {
    fn shells(&self, session_id: &str) -> Arc<Shells> {
        Arc::clone(self.shells.lock().unwrap().entry(session_id.to_string()).or_default())
    }
    /// A fresh inbox for a turn that is about to start.
    fn new_steering(&self, session_id: &str) -> Arc<Steering> {
        let s = Arc::<Steering>::default();
        self.steering
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Arc::clone(&s));
        s
    }
    fn steer(&self, session_id: &str, text: String) -> bool {
        let s = self.steering.lock().unwrap().get(session_id).cloned();
        s.is_some_and(|s| s.push(text))
    }
    fn kill_session(&self, session_id: &str) {
        self.steering.lock().unwrap().remove(session_id);
        let s = self.shells.lock().unwrap().remove(session_id);
        if let Some(s) = s {
            s.kill_all();
        }
    }
    pub fn kill_all(&self) {
        let all: Vec<_> = self.shells.lock().unwrap().drain().map(|(_, s)| s).collect();
        for s in all {
            s.kill_all();
        }
    }
}

/// Removes a turn's registration when dropped, so every way out of `chat_send` (an error, an
/// early return, a panic) unblocks the chat.
struct TurnGuard<'a> {
    turns: &'a Turns,
    session_id: String,
    id: u64,
}

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        let mut map = self.turns.0.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&self.session_id).is_some_and(|(id, _)| *id == self.id) {
            map.remove(&self.session_id);
        }
    }
}

/// Register a turn for `session_id` (one per chat) and remember the model as the last used.
/// The registration is undone when the returned guard drops, including when this fails.
async fn begin_turn<'a>(
    turns: &'a Turns,
    db: &Db,
    session_id: &str,
    model: &ModelRef,
) -> Result<(TurnGuard<'a>, CancellationToken), String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let cancel = CancellationToken::new();
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    {
        let mut map = turns.0.lock().unwrap();
        if map.contains_key(session_id) {
            return Err("A reply is still running in this chat.".into());
        }
        map.insert(session_id.to_string(), (id, cancel.clone()));
    }
    let guard = TurnGuard {
        turns,
        session_id: session_id.to_string(),
        id,
    };
    // An unchanged model writes nothing: update_settings skips no-op writes.
    db.update_settings(|settings| {
        settings.last_model = Some(model.clone());
        Ok(())
    })
    .await?;
    Ok((guard, cancel))
}

/// Packs from a file the user picked, validated and waiting for their confirmation. Held here so
/// the frontend confirms by id and never hands the backend pack contents to write.
#[derive(Default)]
pub struct PendingImport(Mutex<Vec<Preset>>);

fn ui_err(e: impl std::fmt::Display) -> String {
    crate::security::redact(&e.to_string()).into_owned()
}

fn provider_err(e: ProviderError) -> String {
    e.display_redacted()
}

/// The provider's stored key, used only to scrub it from error text: a server that echoes the
/// key back in a shape the redactor does not know is still cleaned.
fn provider_secret(keys: &KeyStore, provider_id: &str) -> Option<SecretString> {
    keys.get(provider_id).ok().flatten()
}

fn scrubbed_err(e: ProviderError, secret: Option<&SecretString>) -> String {
    use age::secrecy::ExposeSecret;
    e.display_scrubbed(secret.map(|k| k.expose_secret()))
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub data_dir: String,
}

#[tauri::command]
#[specta::specta]
fn app_info<R: Runtime>(app: AppHandle<R>) -> Result<AppInfo, String> {
    let info = app.package_info();
    let data_dir = app.path().app_data_dir().map_err(ui_err)?;
    Ok(AppInfo {
        name: info.name.clone(),
        version: info.version.to_string(),
        data_dir: data_dir.display().to_string(),
    })
}

/// Recompute the allowlist from stored settings (after a key change). Read under the settings
/// lock, so it can not replace a newer writer's hub state with an older snapshot. A failed read
/// is an error: falling back to defaults would re-enable providers the user disabled.
async fn refresh_allowlist(hub: &Hub, keys: &KeyStore, db: &Db) -> Result<(), String> {
    db.with_settings(|s| apply_to_hub(hub, keys, s)).await.map_err(ui_err)
}

/// Push saved settings into the hub (params, consent, variants, allowlist). Call it only under
/// the settings lock (`update_settings_then`, `with_settings`), so applies happen in write order.
fn apply_to_hub(hub: &Hub, keys: &KeyStore, settings: &Settings) {
    hub.set_params(settings.provider_params.clone());
    hub.set_enabled_keyless(settings.remote_optin.clone());
    hub.set_variants(settings.provider_variant.clone());
    hub.refresh_allowlist(keys, &settings.disabled_providers);
    allow_extensions(hub, settings);
}

/// Put the hosts of the active MCP servers and the chosen search service on the allowlist, and
/// only those.
pub fn allow_extensions(hub: &Hub, settings: &Settings) {
    hub.client()
        .allowlist()
        .replace_source(crate::mcp::ALLOW_SOURCE, crate::mcp::hosts(&settings.mcp_servers));
    let search = settings.web_search.as_ref().and_then(|e| e.host());
    hub.client()
        .allowlist()
        .replace_source(crate::web::ALLOW_SOURCE, search);
}

// ---- keys ----

/// The frontend sends a key once, here; it never gets the full key back.
#[tauri::command]
#[specta::specta]
async fn key_set(
    keys: State<'_, KeyStore>,
    hub: State<'_, Hub>,
    db: State<'_, Db>,
    provider_id: String,
    key: String,
) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("The key is empty.".into());
    }
    keys.set(&provider_id, SecretString::from(key)).map_err(ui_err)?;
    refresh_allowlist(&hub, &keys, &db).await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
async fn key_delete(
    keys: State<'_, KeyStore>,
    hub: State<'_, Hub>,
    db: State<'_, Db>,
    provider_id: String,
) -> Result<(), String> {
    keys.delete(&provider_id).map_err(ui_err)?;
    refresh_allowlist(&hub, &keys, &db).await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
fn key_preview(keys: State<'_, KeyStore>, provider_id: String) -> Result<Option<KeyPreview>, String> {
    keys.preview(&provider_id).map_err(ui_err)
}

/// Unlock the encrypted key file (only used when there is no OS keychain).
/// The passphrase stays in memory until the app quits.
#[tauri::command]
#[specta::specta]
async fn age_unlock(
    keys: State<'_, KeyStore>,
    hub: State<'_, Hub>,
    db: State<'_, Db>,
    passphrase: String,
) -> Result<(), String> {
    if passphrase.is_empty() {
        return Err("The passphrase is empty.".into());
    }
    keys.age().unlock(SecretString::from(passphrase));
    if keys.age().exists() {
        // Fail fast on a wrong passphrase instead of on the next key lookup.
        if let Err(e) = keys.age().get("__probe__") {
            // A wrong passphrase must not count as entered.
            keys.age().lock();
            return Err(ui_err(e));
        }
    }
    refresh_allowlist(&hub, &keys, &db).await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
fn keychain_self_test() -> KeychainSelfTest {
    keys::self_test(&OsKeychain::new(KEYCHAIN_SELFTEST_SERVICE))
}

// ---- settings ----

#[tauri::command]
#[specta::specta]
async fn settings_get(db: State<'_, Db>) -> Result<Settings, String> {
    db.settings().await.map_err(ui_err)
}

/// Change some settings: `patch` is a JSON object with only the keys to change (camelCase, as in
/// `Settings`). Applied under the settings lock to what is stored now, so a window holding an
/// older copy cannot overwrite what backend commands wrote. Backend-owned and per-entry keys are
/// ignored here (see `settings_edit` and `remote_optin_set`). Returns the settings now in force.
#[tauri::command]
#[specta::specta]
async fn settings_patch(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    patch: String,
) -> Result<Settings, String> {
    db.patch_settings_then(&patch, |s| apply_to_hub(&hub, &keys, s)).await
}

/// Change one entry of a per-provider or per-model setting (variant, param, disabled, favorite),
/// leaving every other entry as stored. Returns the settings now in force.
#[tauri::command]
#[specta::specta]
async fn settings_edit(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    edit: SettingsEdit,
) -> Result<Settings, String> {
    db.update_settings_then(
        |s| {
            edit.apply(s);
            Ok(s.clone())
        },
        |s| apply_to_hub(&hub, &keys, s),
    )
    .await
}

/// Allow (`host` set) or block (`None`) one keyless remote provider. Only that provider's consent
/// entry changes, so consent another command stored meanwhile is kept. Returns the settings now
/// in force.
#[tauri::command]
#[specta::specta]
async fn remote_optin_set(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    provider_id: String,
    host: Option<String>,
) -> Result<Settings, String> {
    if hub.preset(&provider_id).is_none() {
        return Err("unknown provider".into());
    }
    db.update_settings_then(
        |s| {
            // Consent is stored for the host the hub resolves now, never for a host the caller
            // names: the argument only has to agree with it, so a stale window cannot consent
            // for an endpoint the user is no longer looking at.
            let host = consent_host_for(&hub, &provider_id, host.as_deref())?;
            set_remote_optin(s, &provider_id, host);
            Ok(s.clone())
        },
        |s| apply_to_hub(&hub, &keys, s),
    )
    .await
}

/// The host to store consent for: `None` when the caller blocks, else the hub's resolved host
/// for the provider, which the caller's host must match.
fn consent_host_for(hub: &Hub, provider_id: &str, asked: Option<&str>) -> Result<Option<String>, String> {
    let Some(asked) = asked else {
        return Ok(None);
    };
    let actual = hub
        .consent_host(provider_id)
        .ok_or("This provider does not need permission to contact a remote host.")?;
    if !asked.trim().eq_ignore_ascii_case(&actual) {
        return Err("This provider's endpoint changed. Reload the page and try again.".into());
    }
    Ok(Some(actual))
}

/// True once after stored settings could not be read and were reset to defaults (a copy of the
/// original is kept in the database).
#[tauri::command]
#[specta::specta]
async fn settings_reset_notice(db: State<'_, Db>) -> Result<bool, String> {
    db.take_settings_reset_notice().await.map_err(ui_err)
}

// ---- providers and models ----

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersState {
    pub providers: Vec<ProviderView>,
    /// Problems with user provider packs.
    pub warnings: Vec<String>,
    pub key_file: KeyFile,
}

#[tauri::command]
#[specta::specta]
async fn providers_list(
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    db: State<'_, Db>,
) -> Result<ProvidersState, String> {
    let disabled = db
        .with_settings(|s| {
            hub.set_enabled_keyless(s.remote_optin.clone());
            hub.set_variants(s.provider_variant.clone());
            s.disabled_providers.clone()
        })
        .await
        .map_err(ui_err)?;
    let providers = hub.views(&keys, &disabled);
    Ok(ProvidersState {
        providers,
        warnings: hub.warnings(),
        key_file: keys.key_file(),
    })
}

/// Models for one provider: the live list if it was fetched, else the snapshot.
#[tauri::command]
#[specta::specta]
fn models_list(hub: State<'_, Hub>, provider_id: String) -> Result<Vec<ModelEntry>, String> {
    let preset = hub.preset(&provider_id).ok_or("unknown provider")?;
    Ok(hub.catalog.models(&preset))
}

/// Fetch the provider's live `/models` list.
#[tauri::command]
#[specta::specta]
async fn models_refresh(
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    provider_id: String,
) -> Result<Vec<ModelEntry>, String> {
    let secret = provider_secret(&keys, &provider_id);
    let scrub = |e: ProviderError| scrubbed_err(e, secret.as_ref());
    let provider = hub.provider(&provider_id, &keys).map_err(scrub)?;
    let live = provider.list_models().await.map_err(scrub)?;
    hub.catalog.set_live(&provider_id, live);
    let preset = hub.preset(&provider_id).ok_or("unknown provider")?;
    Ok(hub.catalog.models(&preset))
}

/// Date of the model catalog snapshot in use.
#[tauri::command]
#[specta::specta]
fn catalog_info(hub: State<'_, Hub>) -> String {
    hub.catalog.snapshot_date()
}

/// Manual, user-initiated download of fresh models.dev data. models.dev is
/// allowed for this one request only.
#[tauri::command]
#[specta::specta]
async fn catalog_refresh<R: Runtime>(app: AppHandle<R>, hub: State<'_, Hub>) -> Result<String, String> {
    let rb = hub
        .client()
        .request_once_to(reqwest::Method::GET, "https://models.dev/api.json", "models.dev")
        .map_err(ui_err)?;
    let resp = rb
        .send()
        .await
        .map_err(|e| provider_err(ProviderError::from_reqwest(e)))?;
    if !resp.status().is_success() {
        return Err(format!("models.dev returned {}", resp.status()));
    }
    let raw: serde_json::Value = resp.json().await.map_err(ui_err)?;
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let snap = Snapshot::from_models_dev(&raw, &today)?;
    let dir = app.path().app_data_dir().map_err(ui_err)?;
    std::fs::create_dir_all(&dir).map_err(ui_err)?;
    std::fs::write(dir.join(SNAPSHOT_FILE), serde_json::to_string(&snap).map_err(ui_err)?).map_err(ui_err)?;
    hub.catalog.replace_snapshot(snap);
    Ok(today)
}

/// Last rate-limit info seen per provider (feeds the headroom bars).
#[tauri::command]
#[specta::specta]
fn ratelimits(hub: State<'_, Hub>) -> HashMap<String, RateLimitInfo> {
    hub.ratelimits()
}

#[tauri::command]
#[specta::specta]
async fn ollama_pull(hub: State<'_, Hub>, keys: State<'_, KeyStore>, model: String) -> Result<(), String> {
    let ep = hub.endpoint("ollama", &keys).map_err(provider_err)?;
    adapters::ollama::Ollama(ep).pull(&model).await.map_err(provider_err)
}

#[tauri::command]
#[specta::specta]
async fn ollama_delete(hub: State<'_, Hub>, keys: State<'_, KeyStore>, model: String) -> Result<(), String> {
    let ep = hub.endpoint("ollama", &keys).map_err(provider_err)?;
    adapters::ollama::Ollama(ep).delete(&model).await.map_err(provider_err)
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AllowedHost {
    pub host: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NetworkStatus {
    pub allowed: Vec<AllowedHost>,
    pub blocked: Vec<BlockedAttempt>,
}

#[tauri::command]
#[specta::specta]
fn network_status(hub: State<'_, Hub>) -> NetworkStatus {
    let list = hub.client().allowlist();
    NetworkStatus {
        allowed: list
            .entries()
            .into_iter()
            .map(|(host, reason)| AllowedHost { host, reason })
            .collect(),
        blocked: list.blocked(),
    }
}

// ---- local server detection and "Add server" ----

/// What the last local scan found. `scanning` is true while one runs.
#[tauri::command]
#[specta::specta]
fn detect_list(hub: State<'_, Hub>) -> DetectState {
    hub.detect_state()
}

/// Manual rescan of 127.0.0.1 (the only other scan runs once at startup).
#[tauri::command]
#[specta::specta]
async fn detect_rescan(hub: State<'_, Hub>) -> Result<DetectState, String> {
    if hub.start_scan() {
        hub.scan_now().await;
    }
    Ok(hub.detect_state())
}

/// Bundled and user provider folders.
fn provider_dirs<R: Runtime>(app: &AppHandle<R>) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    let builtin = app
        .path()
        .resource_dir()
        .map_err(ui_err)?
        .join("resources")
        .join("providers");
    let user = app.path().app_data_dir().map_err(ui_err)?.join("providers");
    Ok((builtin, user))
}

/// Save a self-hosted server as a user provider pack. Typing the address is
/// the consent for that one host. The token goes to the key store.
#[tauri::command]
#[specta::specta]
async fn server_add<R: Runtime>(
    app: AppHandle<R>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    db: State<'_, Db>,
    input: AddServerInput,
) -> Result<AddedServer, String> {
    let (builtin, user) = provider_dirs(&app)?;
    db.update_settings_then(
        |settings| {
            let mut optin = settings.remote_optin.clone();
            let added = add_server::add(&hub, &keys, &builtin, &user, input, &mut optin).map_err(ui_err)?;
            settings.remote_optin = optin;
            Ok(added)
        },
        |s| apply_to_hub(&hub, &keys, s),
    )
    .await
}

// ---- custom provider wizard ----

/// Detect the protocol of a pasted base URL and list its models. The URL and key are used for
/// this call only: nothing is saved and the allowlist does not change.
#[tauri::command]
#[specta::specta]
async fn wizard_probe(input: WizardInput) -> Result<WizardProbe, String> {
    wizard::probe(&input).await
}

/// One short streamed chat. Each piece of the reply goes to `on_delta`; the full reply is returned.
#[tauri::command]
#[specta::specta]
async fn wizard_test_chat(input: WizardChatInput, on_delta: Channel<String>) -> Result<String, String> {
    wizard::test_chat(&input, |d| {
        let _ = on_delta.send(d.to_string());
    })
    .await
}

/// Save the wizard's provider as a user pack, with the key in the key store and consent for that host.
#[tauri::command]
#[specta::specta]
async fn wizard_save<R: Runtime>(
    app: AppHandle<R>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    db: State<'_, Db>,
    input: WizardSaveInput,
) -> Result<AddedServer, String> {
    let (builtin, user) = provider_dirs(&app)?;
    db.update_settings_then(
        |settings| {
            let mut optin = settings.remote_optin.clone();
            let added = wizard::save(&hub, &keys, &builtin, &user, input, &mut optin).map_err(ui_err)?;
            settings.remote_optin = optin;
            Ok(added)
        },
        |s| apply_to_hub(&hub, &keys, s),
    )
    .await
}

// ---- provider packs ----

/// Export one custom provider (or all of them) to a file the user picks. Returns the path, or
/// `None` if they cancel. Exports never contain keys.
#[tauri::command]
#[specta::specta]
async fn packs_export<R: Runtime>(
    app: AppHandle<R>,
    hub: State<'_, Hub>,
    provider_id: Option<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let text = packs::export(&hub, provider_id.as_deref())?;
    let name = match &provider_id {
        Some(id) => format!("lampcode-provider-{id}.json"),
        None => "lampcode-providers.json".to_string(),
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export provider pack")
        .set_file_name(name)
        .add_filter("Provider pack", &["json"])
        .save_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(file) = rx.await.map_err(ui_err)? else {
        return Ok(None);
    };
    let path = file.into_path().map_err(ui_err)?;
    std::fs::write(&path, text).map_err(|e| ui_err(format!("Could not write the file: {e}")))?;
    Ok(Some(path.display().to_string()))
}

/// Pick a pack file and validate it. Nothing is written: the result is a preview for the user
/// to confirm. Returns `None` if they cancel.
#[tauri::command]
#[specta::specta]
async fn packs_import_pick<R: Runtime>(
    app: AppHandle<R>,
    hub: State<'_, Hub>,
    pending: State<'_, PendingImport>,
) -> Result<Option<ImportPreview>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Import provider pack")
        .add_filter("Provider pack", &["json"])
        .pick_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(file) = rx.await.map_err(ui_err)? else {
        return Ok(None);
    };
    let path = file.into_path().map_err(ui_err)?;
    let size = std::fs::metadata(&path)
        .map_err(|e| ui_err(format!("Could not read the file: {e}")))?
        .len();
    if size > packs::MAX_IMPORT_BYTES as u64 {
        return Err("That file is too large to be a provider pack.".into());
    }
    let text = std::fs::read_to_string(&path).map_err(|_| "Could not read that file as text.".to_string())?;
    let parsed = packs::parse_import(&hub, &text)?;
    *pending.0.lock().unwrap() = parsed.presets;
    Ok(Some(parsed.preview))
}

/// Write the packs the user confirmed (by id) from the last picked file. Grants no key and no consent.
#[tauri::command]
#[specta::specta]
async fn packs_import_confirm<R: Runtime>(
    app: AppHandle<R>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    db: State<'_, Db>,
    pending: State<'_, PendingImport>,
    ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let presets: Vec<Preset> = std::mem::take(&mut *pending.0.lock().unwrap())
        .into_iter()
        .filter(|p| ids.contains(&p.id))
        .collect();
    if presets.is_empty() {
        return Err("Nothing to import. Pick the file again.".into());
    }
    let imported: Vec<String> = presets.iter().map(|p| p.id.clone()).collect();
    let (builtin, user) = provider_dirs(&app)?;
    db.update_settings_then(
        |settings| packs::commit_import(&hub, &keys, &builtin, &user, presets, settings),
        |s| apply_to_hub(&hub, &keys, s),
    )
    .await?;
    Ok(imported)
}

#[tauri::command]
#[specta::specta]
fn packs_import_cancel(pending: State<'_, PendingImport>) {
    pending.0.lock().unwrap().clear();
}

/// Delete a custom provider or added server: pack file, key, consent, variant, params and its
/// allowlist entry. Built-in providers can only be disabled.
#[tauri::command]
#[specta::specta]
async fn pack_remove<R: Runtime>(
    app: AppHandle<R>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    db: State<'_, Db>,
    provider_id: String,
) -> Result<(), String> {
    let (builtin, user) = provider_dirs(&app)?;
    db.update_settings_then(
        |settings| packs::remove(&hub, &keys, &builtin, &user, &provider_id, settings),
        |s| apply_to_hub(&hub, &keys, s),
    )
    .await?;
    Ok(())
}

// ---- health check ----

/// Ping every configured, enabled provider: list models, plus a 1-token request on a free model
/// when there is one. Never contacts an unconfigured provider and never spends money.
#[tauri::command]
#[specta::specta]
async fn health_check(
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    db: State<'_, Db>,
) -> Result<Vec<HealthResult>, String> {
    let disabled = db
        .with_settings(|s| {
            hub.set_enabled_keyless(s.remote_optin.clone());
            hub.set_variants(s.provider_variant.clone());
            s.disabled_providers.clone()
        })
        .await
        .map_err(ui_err)?;
    Ok(health::check_all(&hub, &keys, &disabled, health::DEFAULT_TIMEOUT).await)
}

// ---- projects and sessions ----

#[tauri::command]
#[specta::specta]
async fn projects_list(db: State<'_, Db>) -> Result<Vec<Project>, String> {
    db.projects().await.map_err(ui_err)
}

/// Opens the OS folder picker. Returns `None` if the user cancels.
#[tauri::command]
#[specta::specta]
async fn project_pick<R: Runtime>(app: AppHandle<R>, db: State<'_, Db>) -> Result<Option<Project>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Open a project folder")
        .pick_folder(move |f| {
            let _ = tx.send(f);
        });
    let Some(folder) = rx.await.map_err(ui_err)? else {
        return Ok(None);
    };
    let path = folder.into_path().map_err(ui_err)?;
    db.upsert_project(&path.display().to_string())
        .await
        .map(Some)
        .map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
async fn project_remove(
    db: State<'_, Db>,
    media: State<'_, Arc<MediaStore>>,
    project_id: String,
) -> Result<(), String> {
    db.remove_project(&project_id).await.map_err(ui_err)?;
    // Its sessions went with it; so do their generated files.
    let live: std::collections::HashSet<String> =
        db.sessions().await.map_err(ui_err)?.into_iter().map(|s| s.id).collect();
    media.retain(&live).map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
async fn sessions_list(db: State<'_, Db>) -> Result<Vec<SessionSummary>, String> {
    db.sessions().await.map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
async fn session_create(
    db: State<'_, Db>,
    project_id: Option<String>,
    model: Option<ModelRef>,
    temporary: bool,
) -> Result<SessionSummary, String> {
    let mut s = db
        .create_session(project_id.as_deref(), model.as_ref())
        .await
        .map_err(ui_err)?;
    if temporary {
        db.make_temporary(&s.id).await.map_err(ui_err)?;
        s.temporary = true;
    }
    Ok(s)
}

#[tauri::command]
#[specta::specta]
async fn session_rename(db: State<'_, Db>, session_id: String, title: String) -> Result<(), String> {
    db.rename_session(&session_id, &title).await.map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
async fn session_delete(
    db: State<'_, Db>,
    turns: State<'_, Turns>,
    agent: State<'_, AgentState>,
    cps: State<'_, Arc<Checkpoints>>,
    media: State<'_, Arc<MediaStore>>,
    session_id: String,
) -> Result<(), String> {
    let running = turns.0.lock().unwrap().remove(&session_id);
    if let Some((_, t)) = running {
        t.cancel();
    }
    agent.kill_session(&session_id);
    db.delete_session(&session_id).await.map_err(ui_err)?;
    // The session's checkpoints went with it; drop the file copies only they referred to.
    let _ = cps.collect_garbage().await;
    media.delete_session(&session_id).map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
async fn session_messages(db: State<'_, Db>, session_id: String) -> Result<Vec<StoredMessage>, String> {
    db.messages(&session_id).await.map_err(ui_err)
}

#[tauri::command]
#[specta::specta]
async fn sessions_search(db: State<'_, Db>, query: String) -> Result<Vec<SearchHit>, String> {
    db.search(&query).await.map_err(ui_err)
}

// ---- agent CLIs and chains ----

/// Look for agent CLIs on PATH and read their versions. Runs each found binary's `--version`
/// (with a timeout), so it only happens when the user presses Detect.
#[tauri::command]
#[specta::specta]
async fn agent_cli_detect(hub: State<'_, Hub>, db: State<'_, Db>) -> Result<Vec<AgentCliInfo>, String> {
    let settings = db.settings().await.map_err(ui_err)?;
    let mut found = agent_cli::detect(
        &agent_cli::path_dirs(),
        &hub.secret_env_names(),
        agent_cli::VERSION_TIMEOUT,
    )
    .await;
    agent_cli::annotate(&mut found, &settings.agent_cli_confirmed).await;
    Ok(found)
}

/// Record that the user agreed to run this binary. The backend re-reads the installed file,
/// so a stale dialog cannot confirm something else; the file's SHA-256 and size are stored with
/// the path and version. `env_allow` lists the CLI's own auth variables the user opted in to.
#[tauri::command]
#[specta::specta]
async fn agent_cli_confirm(
    hub: State<'_, Hub>,
    db: State<'_, Db>,
    id: String,
    path: String,
    version: String,
    env_allow: Vec<String>,
) -> Result<(), String> {
    let (key, record) =
        agent_cli::build_confirmation(&id, &path, &version, &env_allow, &hub.secret_env_names()).await?;
    db.update_settings(|settings| {
        settings.agent_cli_confirmed.insert(key, record);
        Ok(())
    })
    .await
}

/// Forget a confirmation: the CLI must be confirmed again before it runs.
#[tauri::command]
#[specta::specta]
async fn agent_cli_revoke(db: State<'_, Db>, path: String) -> Result<(), String> {
    db.update_settings(|settings| {
        agent_cli::revoke(&mut settings.agent_cli_confirmed, &path);
        Ok(())
    })
    .await
}

fn check_chain(hub: &Hub, chain: &Chain) -> Result<(), String> {
    let bases = hub.base_urls();
    let ctx = ChainContext {
        lampcode_endpoints: vec![],
        base_url_of: Box::new(move |id| bases.get(id).cloned()),
    };
    chain::check_savable(chain)?;
    chain::validate_with(chain, &ctx).map_err(ui_err)
}

/// Check a fallback chain before it is saved: it must not route back into itself.
#[tauri::command]
#[specta::specta]
fn chain_validate(hub: State<'_, Hub>, chain: Chain) -> Result<(), String> {
    check_chain(&hub, &chain)
}

/// The built-in free chain for the providers that are set up right now. No steps when none of
/// them has a free model.
fn free_default_chain(hub: &Hub, keys: &KeyStore, disabled: &[String]) -> Chain {
    let ready = hub
        .views(keys, disabled)
        .into_iter()
        .filter(|v| v.configured && !v.disabled)
        .filter_map(|v| hub.preset(&v.id))
        .map(|p| (p.free_tier == FreeTier::Local, hub.catalog.models(&p)))
        .collect();
    chain::free_default(ready)
}

/// The built-in chain first, then the user's.
#[tauri::command]
#[specta::specta]
async fn chains_list(db: State<'_, Db>, hub: State<'_, Hub>, keys: State<'_, KeyStore>) -> Result<Vec<Chain>, String> {
    let s = db.settings().await.map_err(ui_err)?;
    let mut all = vec![free_default_chain(&hub, &keys, &s.disabled_providers)];
    all.extend(s.chains);
    Ok(all)
}

/// Save a chain. `replaces` is the name it had before, when an existing one was edited.
#[tauri::command]
#[specta::specta]
async fn chain_save(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    chain: Chain,
    replaces: Option<String>,
) -> Result<Settings, String> {
    check_chain(&hub, &chain)?;
    db.update_settings(|s| {
        let at = s.chains.iter().position(|c| Some(&c.name) == replaces.as_ref());
        if s.chains
            .iter()
            .enumerate()
            .any(|(i, c)| c.name == chain.name && Some(i) != at)
        {
            return Err(format!("There is already a chain called {}.", chain.name));
        }
        match at {
            Some(i) => s.chains[i] = chain,
            None => s.chains.push(chain),
        }
        Ok(s.clone())
    })
    .await
}

#[tauri::command]
#[specta::specta]
async fn chain_delete(db: State<'_, Db>, name: String) -> Result<Settings, String> {
    db.update_settings(|s| {
        s.chains.retain(|c| c.name != name);
        Ok(s.clone())
    })
    .await
}

/// `/cost` and the Providers page: what this chat and each provider cost so far.
#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CostSummary {
    pub session: Option<SessionCost>,
    pub providers: Vec<ProviderSpend>,
}

#[tauri::command]
#[specta::specta]
async fn cost_summary(db: State<'_, Db>, session_id: Option<String>) -> Result<CostSummary, String> {
    let session = match session_id {
        Some(id) => Some(db.session_cost(&id).await.map_err(ui_err)?),
        None => None,
    };
    Ok(CostSummary {
        session,
        providers: db.provider_spend().await.map_err(ui_err)?,
    })
}

// ---- chat ----

/// The image and video models of every configured, enabled provider whose preset has a `media`
/// block, for one agent turn. Catalog models count only when their output is images or video
/// alone (chat models that can also draw are not served by the media endpoints). Providers at
/// their spend cap (`capped`) are left out.
fn media_set(
    hub: &Hub,
    keys: &KeyStore,
    disabled: &[String],
    capped: &BTreeMap<String, String>,
    store: Arc<MediaStore>,
) -> Arc<MediaSet> {
    let mut set = MediaSet::new(store, Default::default());
    for v in hub
        .views(keys, disabled)
        .into_iter()
        .filter(|v| v.configured && !v.disabled && !capped.contains_key(&v.id))
    {
        let Some(preset) = hub.preset(&v.id) else { continue };
        let Some(spec) = preset.media.clone() else { continue };
        let Ok(endpoint) = hub.endpoint(&v.id, keys) else {
            continue;
        };
        let catalog: Vec<(String, MediaKind)> = hub
            .catalog
            .models(&preset)
            .into_iter()
            .filter_map(|m| {
                let out = m.output_modalities?;
                let has = |k: &str| out.iter().any(|o| o == k);
                if has("text") {
                    None
                } else if has("video") {
                    Some((m.id, MediaKind::Video))
                } else if has("image") {
                    Some((m.id, MediaKind::Image))
                } else {
                    None
                }
            })
            .collect();
        set.add_provider(&v.id, &preset.name, spec, endpoint, &catalog);
    }
    Arc::new(set)
}

/// A generated file for the chat's viewer: base64 bytes and the format.
#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MediaBlob {
    pub mime: String,
    pub data: String,
}

/// Read a generated file. Bytes come from the local store only; nothing is loaded from the web.
#[tauri::command]
#[specta::specta]
fn media_read(media: State<'_, Arc<MediaStore>>, session_id: String, file: String) -> Result<MediaBlob, String> {
    use base64::Engine as _;
    let (bytes, mime) = media.read(&session_id, &file)?;
    Ok(MediaBlob {
        mime: mime.into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// Save a generated file into the session's project folder ("Save to project" in the viewer).
/// Inside the project only, never over an existing file or one that looks like it holds secrets.
#[tauri::command]
#[specta::specta]
async fn media_save(
    db: State<'_, Db>,
    media: State<'_, Arc<MediaStore>>,
    session_id: String,
    file: String,
    path: String,
) -> Result<String, String> {
    let project = session_dir(&db, &session_id)
        .await
        .ok_or("This chat has no project folder to save into.")?;
    let settings = db.settings().await.map_err(ui_err)?;
    let guard = crate::security::guard::Guard::new(&project, &settings.deny_patterns)?;
    let (bytes, _) = media.read(&session_id, &file)?;
    let rel = path.trim();
    if rel.is_empty() {
        return Err("Enter a path in the project.".into());
    }
    let check = guard.check_path(std::path::Path::new(rel))?;
    if !check.inside {
        return Err("Files can only be saved inside the project folder.".into());
    }
    if check.secret.is_some() {
        return Err(format!("{} looks like a secrets file.", check.display));
    }
    if check.path.exists() {
        return Err(format!("{} already exists.", check.display));
    }
    if let Some(dir) = check.path.parent() {
        std::fs::create_dir_all(dir).map_err(ui_err)?;
    }
    std::fs::write(&check.path, bytes).map_err(ui_err)?;
    Ok(check.display)
}

/// The project folder of a session, where an agent CLI should work.
async fn session_dir(db: &Db, session_id: &str) -> Option<std::path::PathBuf> {
    let project_id = db.session(session_id).await.ok().flatten()?.project_id?;
    let project = db.projects().await.ok()?.into_iter().find(|p| p.id == project_id)?;
    let dir = std::path::PathBuf::from(project.path);
    dir.is_dir().then_some(dir)
}

/// One provider model, ready to call. Refuses models that don't write text.
fn model_step(hub: &Hub, keys: &KeyStore, model: &ModelRef) -> Result<Step, String> {
    let secret = provider_secret(keys, &model.provider_id);
    let provider = hub
        .provider(&model.provider_id, keys)
        .map_err(|e| scrubbed_err(e, secret.as_ref()))?;
    let preset = hub.preset(&model.provider_id);
    let entry = preset
        .as_ref()
        .and_then(|p| hub.catalog.models(p).into_iter().find(|m| m.id == model.model_id));
    if let Some(m) = entry.as_ref().filter(|m| !m.text_output()) {
        return Err(format!(
            "{} generates {}, not text, so it can not answer a chat.",
            m.name,
            m.output_modalities.as_deref().unwrap_or_default().join(" and ")
        ));
    }
    let images = preset.as_ref().is_some_and(|p| p.quirks.images == ImageSupport::Native);
    Ok(Step {
        provider,
        provider_name: preset.map(|p| p.name).unwrap_or_else(|| model.provider_id.clone()),
        model: model.clone(),
        prices: entry.as_ref().and_then(|m| m.price_in.zip(m.price_out)),
        secret,
        context: entry.as_ref().and_then(|m| m.context),
        // The provider's API must take images, and the model must not be known to refuse them.
        images: images && entry.and_then(|m| m.vision) != Some(false),
    })
}

/// The steps of a chain that can be called now. Steps whose provider has no key or is turned off
/// are left out; an error only when nothing is left.
fn chain_steps(hub: &Hub, keys: &KeyStore, settings: &Settings, name: &str) -> Result<Vec<Step>, String> {
    let chain = if name == chain::FREE_DEFAULT {
        free_default_chain(hub, keys, &settings.disabled_providers)
    } else {
        settings
            .chains
            .iter()
            .find(|c| c.name == name)
            .cloned()
            .ok_or_else(|| format!("The chain {name} no longer exists. Pick another model."))?
    };
    if chain.steps.is_empty() {
        return Err(
            "None of your providers has a free model. Add a key for one that does, or start a local server.".into(),
        );
    }
    let mut steps = Vec::new();
    let mut problems = Vec::new();
    for m in &chain.steps {
        if settings.disabled_providers.contains(&m.provider_id) {
            problems.push(format!("{} is turned off", m.provider_id));
            continue;
        }
        match model_step(hub, keys, m) {
            Ok(s) => steps.push(s),
            Err(e) => problems.push(e),
        }
    }
    if steps.is_empty() {
        problems.dedup();
        return Err(format!(
            "No step of the chain {name} can be used: {}.",
            problems.join("; ")
        ));
    }
    Ok(steps)
}

/// The model or chain a chat uses, ready to answer. Not for agent CLIs.
fn build_route(hub: &Hub, keys: &KeyStore, settings: &Settings, model: &ModelRef) -> Result<Route, String> {
    let steps = if model.provider_id == chain::CHAIN_PROVIDER {
        chain_steps(hub, keys, settings, &model.model_id)?
    } else {
        vec![model_step(hub, keys, model)?]
    };
    Ok(Route::new(
        model.clone(),
        steps,
        Arc::clone(&hub.limits),
        settings.spend_caps.clone(),
    ))
}

/// A message on its way out.
#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    pub text: String,
    /// Draft ids from the attach commands.
    pub attachments: Vec<String>,
}

/// Run one chat turn. Progress streams through `on_event` (errors too); the
/// command returns when the turn is over.
#[tauri::command]
#[specta::specta]
#[allow(clippy::too_many_arguments)]
async fn chat_send(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    turns: State<'_, Turns>,
    agent: State<'_, AgentState>,
    // Checkpoints and the media store, read from here: a command takes at most ten arguments.
    app: AppHandle,
    session_id: String,
    model: ModelRef,
    message: Outgoing,
    on_event: Channel<SessionEvent>,
) -> Result<(), String> {
    let Outgoing { text, attachments } = message;
    let drafts = app.state::<Drafts>();
    let cps = app.state::<Arc<Checkpoints>>();
    let media = app.state::<Arc<MediaStore>>();
    if text.trim().is_empty() && attachments.is_empty() {
        return Err("The message is empty.".into());
    }
    let has_image = drafts.check(&attachments)?;
    let settings = db.settings().await.map_err(ui_err)?;
    let is_agent = model.provider_id.starts_with(agent_cli::PROVIDER_PREFIX);
    let route = if is_agent {
        let cwd = session_dir(&db, &session_id).await;
        match agent_cli::prepare(
            &model.provider_id,
            &settings.agent_cli_confirmed,
            cwd,
            &hub.secret_env_names(),
        )
        .await
        {
            Ok(p) => Route::single(Step {
                provider: Box::new(p),
                provider_name: model.provider_id.clone(),
                model: model.clone(),
                prices: None,
                secret: None,
                context: None,
                images: false,
            }),
            Err(ProviderError::Ception(c)) => {
                // Keep what the user typed: the message is saved before the card is shown.
                let _ = record_refused(&db, &session_id, &text, &|e| {
                    let _ = on_event.send(e);
                })
                .await;
                let _ = on_event.send(SessionEvent::ProviderCeption {
                    kind: c.kind,
                    hops: c.hops,
                });
                return Ok(());
            }
            Err(e) => return Err(provider_err(e)),
        }
    } else {
        build_route(&hub, &keys, &settings, &model)?
    };
    if has_image && !route.sees_images() {
        return Err(format!(
            "{} can't see images here. Remove the image or pick a model that can.",
            model.model_id
        ));
    }
    // Unregistered when `_turn` drops, on every path out of here.
    let (_turn, cancel) = begin_turn(&turns, &db, &session_id, &model).await?;
    let attachments = drafts.take(&attachments, &session_id, &media)?;
    let files = Some(Arc::clone(&*media));
    let global_dir = instructions::global_dir();
    let flash = !settings.attention_disabled;
    let emit = |ev: SessionEvent| {
        let waiting = matches!(ev, SessionEvent::ApprovalRequested { .. });
        let _ = on_event.send(ev);
        if waiting && flash {
            chats::call_for_attention(&app);
        }
    };
    // Sessions in a project folder get the agent with tools; agent CLIs are agents themselves,
    // and chats without a folder stay plain chat.
    let project = if is_agent {
        None
    } else {
        session_dir(&db, &session_id).await
    };
    // Failures were already sent as an `Error` event.
    match project {
        Some(project) => {
            let capped = db.caps_hit(&settings.spend_caps).await.map_err(ui_err)?;
            let (launches, missing) = mcp::launches(&settings, &hub, &keys);
            for (server, message) in missing {
                emit(SessionEvent::McpFailed { server, message });
            }
            let web = web::access(&settings, &hub, &keys);
            let danger = DangerList::new(&settings.danger_disabled, &settings.danger_extra).map_err(ui_err)?;
            let input = AgentInput {
                db: &db,
                route,
                session_id: &session_id,
                user_text: text,
                attachments,
                files,
                global_dir,
                cancel,
                project,
                deny_patterns: settings.deny_patterns,
                danger,
                env: agent_cli::scrubbed_env(std::env::vars().collect(), &hub.secret_env_names()),
                shells: agent.shells(&session_id),
                approvals: Arc::clone(&agent.approvals),
                steer: agent.new_steering(&session_id),
                checkpoints: Arc::clone(&cps),
                media: Some(media_set(
                    &hub,
                    &keys,
                    &settings.disabled_providers,
                    &capped,
                    Arc::clone(&*media),
                )),
                mcp: Some((Arc::clone(&*app.state::<Arc<McpManager>>()), launches)),
                web,
                maker: Some(Arc::clone(&*app.state::<Arc<Maker>>())),
                vault: Some(VaultAccess {
                    keys: &keys,
                    used: Arc::clone(&*app.state::<Arc<UsedSecrets>>()),
                    client: hub.client().clone(),
                }),
            };
            let _ = run_agent_turn(input, &emit).await;
        }
        None => {
            let input = TurnInput {
                db: &db,
                route,
                session_id: &session_id,
                user_text: text,
                attachments,
                files,
                global_dir,
                cancel,
            };
            let _ = run_turn(input, &emit).await;
        }
    }
    if flash {
        chats::call_for_attention(&app);
    }
    Ok(())
}

/// Switch a session's permission mode. Takes effect from the next tool call, even mid-turn.
#[tauri::command]
#[specta::specta]
async fn session_set_mode(db: State<'_, Db>, session_id: String, mode: Mode) -> Result<(), String> {
    db.set_session_mode(&session_id, mode).await.map_err(ui_err)
}

/// The user's answer to an approval card. False when the card is no longer waiting.
#[tauri::command]
#[specta::specta]
fn approval_respond(agent: State<'_, AgentState>, approval_id: String, answer: ApprovalAnswer) -> bool {
    agent.approvals.answer(&approval_id, answer)
}

/// Built-in danger rules and sensitive file patterns, for Settings.
#[tauri::command]
#[specta::specta]
fn security_defaults() -> SecurityDefaults {
    SecurityDefaults {
        danger: danger::default_rules(),
        deny: crate::security::guard::DEFAULT_DENY
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SecurityDefaults {
    danger: Vec<DangerRule>,
    deny: Vec<String>,
}

fn stop_everything(turns: &Turns, agent: &AgentState) {
    let running: Vec<_> = turns.0.lock().unwrap().drain().map(|(_, (_, t))| t).collect();
    for t in running {
        t.cancel();
    }
    agent.kill_all();
}

/// Settings > Privacy > "Delete all sessions".
#[tauri::command]
#[specta::specta]
async fn sessions_delete_all(
    db: State<'_, Db>,
    turns: State<'_, Turns>,
    agent: State<'_, AgentState>,
    cps: State<'_, Arc<Checkpoints>>,
    media: State<'_, Arc<MediaStore>>,
) -> Result<(), String> {
    stop_everything(&turns, &agent);
    db.delete_all_sessions().await.map_err(ui_err)?;
    let _ = cps.collect_garbage().await;
    media.destroy().map_err(ui_err)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportedSession {
    #[serde(flatten)]
    summary: SessionSummary,
    messages: Vec<StoredMessage>,
}

/// Settings > Privacy > "Export all data": settings, projects and every session as one JSON
/// file. Keys are never included, and the whole file goes through `redact()`.
#[tauri::command]
#[specta::specta]
async fn data_export<R: Runtime>(app: AppHandle<R>, db: State<'_, Db>) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let mut sessions = Vec::new();
    let all = db.sessions().await.map_err(ui_err)?;
    for summary in all.into_iter().filter(|s| !s.temporary) {
        let messages = db.messages(&summary.id).await.map_err(ui_err)?;
        sessions.push(ExportedSession { summary, messages });
    }
    let doc = serde_json::json!({
        "app": "LampCode",
        "version": env!("CARGO_PKG_VERSION"),
        "exportedAt": chrono::Utc::now().to_rfc3339(),
        "settings": db.settings().await.map_err(ui_err)?,
        "projects": db.projects().await.map_err(ui_err)?,
        "sessions": sessions,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(ui_err)?;
    let text = crate::security::redact(&text).into_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export all data")
        .set_file_name("lampcode-export.json")
        .add_filter("JSON", &["json"])
        .save_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(file) = rx.await.map_err(ui_err)? else {
        return Ok(None);
    };
    let path = file.into_path().map_err(ui_err)?;
    std::fs::write(&path, text).map_err(|e| ui_err(format!("Could not write the file: {e}")))?;
    Ok(Some(path.display().to_string()))
}

// ---- yearly recap ----

/// The yearly recap, aggregated from the local database. Nothing is sent anywhere.
#[tauri::command]
#[specta::specta]
async fn recap_get(db: State<'_, Db>, year: i32) -> Result<Recap, String> {
    db.recap(year).await.map_err(ui_err)
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// A 1080 x 1350 share card is far below this; anything larger is not ours.
const RECAP_PNG_MAX: usize = 20 * 1024 * 1024;

/// Accept only a PNG of sane size from the webview.
fn check_recap_png(png: &[u8]) -> Result<(), String> {
    if png.len() > RECAP_PNG_MAX {
        return Err("The image is too large.".into());
    }
    if !png.starts_with(PNG_SIGNATURE) {
        return Err("The image is not a PNG.".into());
    }
    Ok(())
}

/// Save the recap share card where the user picks. Returns the path, or `None` if cancelled.
#[tauri::command]
#[specta::specta]
async fn recap_save_png<R: Runtime>(app: AppHandle<R>, png: Vec<u8>, year: i32) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    check_recap_png(&png)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Save your recap")
        .set_file_name(format!("lampcode-{year}-recap.png"))
        .add_filter("PNG image", &["png"])
        .save_file(move |f| {
            let _ = tx.send(f);
        });
    let Some(file) = rx.await.map_err(ui_err)? else {
        return Ok(None);
    };
    let path = file.into_path().map_err(ui_err)?;
    std::fs::write(&path, png).map_err(|e| ui_err(format!("Could not write the file: {e}")))?;
    Ok(Some(path.display().to_string()))
}

/// Settings > Privacy > "Delete everything (keys included)": stops every turn and command,
/// removes every saved key and the encrypted key file, and empties the database.
#[tauri::command]
#[specta::specta]
#[allow(clippy::too_many_arguments)]
async fn delete_everything(
    db: State<'_, Db>,
    keys: State<'_, KeyStore>,
    hub: State<'_, Hub>,
    turns: State<'_, Turns>,
    agent: State<'_, AgentState>,
    cps: State<'_, Arc<Checkpoints>>,
    media: State<'_, Arc<MediaStore>>,
    mcp: State<'_, Arc<McpManager>>,
    used: State<'_, Arc<UsedSecrets>>,
    maker: State<'_, Arc<Maker>>,
) -> Result<(), String> {
    stop_everything(&turns, &agent);
    mcp.shutdown();
    used.clear();
    let mut ids = hub.provider_ids();
    // Unreadable settings must not stop the deletion.
    ids.extend(crate::mcp::secret_ids(
        &db.settings().await.map(|s| s.mcp_servers).unwrap_or_default(),
    ));
    let entries = db.vault_entries().await.unwrap_or_default();
    ids.extend(entries.iter().map(|e| crate::security::vault::key_id(&e.name)));
    ids.extend(crate::web::search::KEY_IDS.iter().map(|k| k.to_string()));
    let key_result = keys.wipe(&ids);
    db.wipe_all().await.map_err(ui_err)?;
    cps.destroy().map_err(ui_err)?;
    media.destroy().map_err(ui_err)?;
    maker.store.destroy().map_err(ui_err)?;
    hub.set_params(Default::default());
    hub.set_enabled_keyless(Default::default());
    hub.set_variants(Default::default());
    hub.refresh_allowlist(&keys, &[]);
    allow_extensions(&hub, &Settings::default());
    key_result.map_err(|e| ui_err(format!("The data was deleted, but some keys could not be removed: {e}")))
}

#[tauri::command]
#[specta::specta]
fn chat_cancel(turns: State<'_, Turns>, session_id: String) {
    if let Some((_, t)) = turns.0.lock().unwrap().get(&session_id) {
        t.cancel();
    }
}

pub fn builder() -> Builder<Wry> {
    Builder::<Wry>::new().commands(collect_commands![
        app_info::<Wry>,
        media_read,
        media_save,
        workspace::checkpoints_list,
        workspace::checkpoint_undo,
        workspace::checkpoint_restore,
        workspace::changes_list,
        workspace::change_revert,
        workspace::session_todos,
        workspace::shells_list,
        workspace::shell_read,
        workspace::shell_stop,
        workspace::project_files,
        workspace::project_file_read,
        workspace::project_file_write,
        workspace::panel_pop_out::<Wry>,
        key_set,
        key_delete,
        key_preview,
        age_unlock,
        keychain_self_test,
        settings_get,
        settings_patch,
        settings_edit,
        remote_optin_set,
        settings_reset_notice,
        providers_list,
        models_list,
        models_refresh,
        catalog_info,
        catalog_refresh::<Wry>,
        ratelimits,
        ollama_pull,
        ollama_delete,
        network_status,
        detect_list,
        detect_rescan,
        server_add::<Wry>,
        wizard_probe,
        wizard_test_chat,
        wizard_save::<Wry>,
        packs_export::<Wry>,
        packs_import_pick::<Wry>,
        packs_import_confirm::<Wry>,
        packs_import_cancel,
        pack_remove::<Wry>,
        health_check,
        agent_cli_detect,
        agent_cli_confirm,
        agent_cli_revoke,
        chain_validate,
        chains_list,
        chain_save,
        chain_delete,
        cost_summary,
        chats::session_pin,
        chats::session_keep,
        chats::session_branch,
        chats::sessions_expired,
        chats::sessions_purge,
        chats::project_paths,
        chats::usage_report,
        mcp::mcp_list,
        mcp::mcp_save,
        mcp::mcp_delete,
        mcp::mcp_set_enabled,
        mcp::mcp_connect,
        mcp::mcp_tool_policy,
        web::web_search_keys,
        tools::custom_tools,
        tools::custom_tools_waiting,
        tools::custom_tool_detail,
        tools::custom_tool_approve,
        tools::custom_tool_enable,
        tools::custom_tool_env,
        tools::custom_tool_save,
        tools::custom_tool_test,
        tools::custom_tool_rollback,
        tools::custom_tool_move,
        tools::custom_tool_delete,
        tools::custom_tool_export,
        tools::custom_tool_import,
        tools::custom_tools_export_mcp,
        update::update_check,
        update::update_install,
        vault::vault_list,
        vault::vault_save,
        vault::vault_delete,
        vault::vault_reveal,
        vault::vault_log,
        web::web_search_key_set,
        web::skills_list,
        web::agent_clis_ready,
        context::attach_pick::<Wry>,
        context::attach_dropped,
        context::attach_image,
        context::attach_remove,
        context::chat_steer,
        context::chat_compact,
        context::context_info,
        context::memory_add,
        context::custom_commands,
        context::tools_list,
        context::session_export::<Wry>,
        projects_list,
        project_pick::<Wry>,
        project_remove,
        sessions_list,
        session_create,
        session_rename,
        session_delete,
        session_messages,
        sessions_search,
        chat_send,
        chat_cancel,
        session_set_mode,
        approval_respond,
        security_defaults,
        sessions_delete_all,
        data_export::<Wry>,
        delete_everything,
        recap_get,
        recap_save_png::<Wry>,
    ])
}

#[cfg(test)]
fn export_to(path: &std::path::Path) {
    builder()
        .export(
            specta_typescript::Typescript::default()
                .header("// GENERATED by tauri-specta from src-tauri/src/ipc.rs. Do not edit.\n// Regenerate with `pnpm gen:ipc`.\n"),
            path,
        )
        .expect("failed to export typescript bindings");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn committed() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(BINDINGS_PATH)
    }

    fn normalize(s: &str) -> String {
        s.replace("\r\n", "\n")
    }

    fn model() -> ModelRef {
        ModelRef {
            provider_id: "groq".into(),
            model_id: "m".into(),
        }
    }

    #[tokio::test]
    async fn a_failed_settings_write_leaves_no_turn_registered() {
        let db = Db::open_in_memory().await.unwrap();
        let turns = Turns::default();
        db.close_for_test().await;
        assert!(begin_turn(&turns, &db, "s1", &model()).await.is_err());
        assert!(turns.0.lock().unwrap().is_empty(), "the chat is not left blocked");
    }

    #[tokio::test]
    async fn a_turn_is_registered_until_its_guard_drops() {
        let db = Db::open_in_memory().await.unwrap();
        let turns = Turns::default();
        let (guard, _cancel) = begin_turn(&turns, &db, "s1", &model()).await.unwrap();
        let again = begin_turn(&turns, &db, "s1", &model()).await;
        assert!(again.is_err(), "one reply per chat");
        assert_eq!(db.settings().await.unwrap().last_model, Some(model()));
        // The chat was deleted and a new turn started under the same id: the old guard must not
        // remove the new turn.
        turns.0.lock().unwrap().remove("s1");
        let (newer, _c) = begin_turn(&turns, &db, "s1", &model()).await.unwrap();
        drop(guard);
        assert!(turns.0.lock().unwrap().contains_key("s1"));
        drop(newer);
        assert!(turns.0.lock().unwrap().is_empty());
    }

    #[test]
    fn consent_is_stored_for_the_hub_host_not_the_callers() {
        use crate::providers::catalog::Catalog;
        use crate::providers::preset::{PresetRegistry, parse_preset};
        use crate::security::net::Allowlist;
        let preset = parse_preset(
            "kr.json",
            r#"{"id":"kr","name":"K","icon":"x","protocol":"openai_chat","base_url":"https://Remote.Example.com/v1",
            "key_required":false,"docs_url":"https://example.com","checked":"2026-11-20","free_tier":"none","region":"US"}"#,
        )
        .unwrap();
        let hub = Hub::new(
            PresetRegistry::from_presets(vec![preset]),
            Catalog::new(Snapshot::default()),
            Allowlist::new(),
        );
        assert_eq!(consent_host_for(&hub, "kr", None), Ok(None), "blocking needs no host");
        assert_eq!(
            consent_host_for(&hub, "kr", Some("REMOTE.example.com")),
            Ok(Some("remote.example.com".into()))
        );
        assert!(consent_host_for(&hub, "kr", Some("evil.example.com")).is_err());
        assert!(consent_host_for(&hub, "kr", Some("")).is_err());
        assert!(consent_host_for(&hub, "nope", Some("remote.example.com")).is_err());
    }

    #[test]
    fn the_recap_card_must_be_a_png() {
        let mut png = PNG_SIGNATURE.to_vec();
        png.extend_from_slice(b"rest");
        assert!(check_recap_png(&png).is_ok());
        assert!(check_recap_png(b"GIF89a....").is_err());
        assert!(check_recap_png(b"").is_err());
        let mut huge = PNG_SIGNATURE.to_vec();
        huge.resize(RECAP_PNG_MAX + 1, 0);
        assert!(check_recap_png(&huge).is_err());
    }

    /// Writes the real bindings file. Run via `pnpm gen:ipc`.
    #[test]
    #[ignore]
    fn export_bindings() {
        let path = committed();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        export_to(&path);
    }

    #[test]
    fn bindings_are_up_to_date() {
        let tmp = std::env::temp_dir().join(format!("lampcode-bindings-{}.ts", std::process::id()));
        export_to(&tmp);
        let fresh = normalize(&std::fs::read_to_string(&tmp).unwrap());
        let _ = std::fs::remove_file(&tmp);
        let on_disk = std::fs::read_to_string(committed())
            .map(|s| normalize(&s))
            .unwrap_or_default();
        assert!(
            fresh == on_disk,
            "app/src/ipc/bindings.ts is stale or missing; run `pnpm gen:ipc` and commit it"
        );
    }
}
