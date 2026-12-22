//! Commands for MCP servers (spec 3.6). Secrets go in once and are never handed back.

use super::{apply_to_hub, ui_err};
use crate::mcp::client::ToolDef;
use crate::mcp::{self, Launch, Manager, McpPolicy, McpServer, McpStatus, McpToolRule, McpTransport};
use crate::providers::adapters::agent_cli::scrubbed_env;
use crate::providers::hub::Hub;
use crate::security::keys::KeyStore;
use crate::storage::{Db, Settings};
use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tauri::State;

/// The Connect button waits for the whole start, which has its own limit.
const CONNECT_WAIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpSecretInput {
    pub name: String,
    /// `None` keeps the stored value.
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpInput {
    /// The id of the server this changes; `None` adds one.
    pub replaces: Option<String>,
    pub name: String,
    pub transport: McpTransport,
    pub secrets: Vec<McpSecretInput>,
    /// The remote host the user accepted the warning for.
    pub accept_host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpToolView {
    pub name: String,
    pub description: String,
    pub read_only: bool,
    pub destructive: bool,
    pub policy: McpPolicy,
    /// "Allow" is on hold because the server changed the tool.
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpServerView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    pub secrets: Vec<String>,
    /// Host of a server that is not on this computer.
    pub remote_host: Option<String>,
    /// The user has not accepted contacting this host yet.
    pub needs_consent: bool,
    pub status: McpStatus,
    pub tools: Vec<McpToolView>,
}

fn view(s: &McpServer, manager: &Manager) -> McpServerView {
    let (status, tools) = manager.status(&s.id);
    let tool = |t: &ToolDef| {
        let policy = s.policy(t);
        McpToolView {
            name: t.name.clone(),
            description: t.description.clone(),
            read_only: t.read_only,
            destructive: t.destructive,
            policy,
            changed: s.tools.get(&t.name).is_some_and(|r| r.policy != policy),
        }
    };
    McpServerView {
        id: s.id.clone(),
        name: s.name.clone(),
        enabled: s.enabled,
        transport: s.transport.clone(),
        secrets: s.secrets.clone(),
        remote_host: s.remote_host(),
        needs_consent: !s.accepted(),
        status,
        tools: tools.iter().map(tool).collect(),
    }
}

fn views(settings: &Settings, manager: &Manager) -> Vec<McpServerView> {
    settings.mcp_servers.iter().map(|s| view(s, manager)).collect()
}

/// The enabled servers, ready to connect, and the ones whose secrets can't be read.
pub(super) fn launches(settings: &Settings, hub: &Hub, keys: &KeyStore) -> (Vec<Launch>, Vec<(String, String)>) {
    let env = Arc::new(scrubbed_env(std::env::vars().collect(), &hub.secret_env_names()));
    let (mut ok, mut failed) = (Vec::new(), Vec::new());
    for s in settings.mcp_servers.iter().filter(|s| s.active()) {
        match Launch::new(s, keys, Arc::clone(&env)) {
            Ok(l) => ok.push(l),
            Err(e) => failed.push((s.name.clone(), e)),
        }
    }
    (ok, failed)
}

#[tauri::command]
#[specta::specta]
pub async fn mcp_list(db: State<'_, Db>, manager: State<'_, Arc<Manager>>) -> Result<Vec<McpServerView>, String> {
    Ok(views(&db.settings().await.map_err(ui_err)?, &manager))
}

/// Build the server an input describes. A stored secret only stays when it would go to the same
/// place: a changed address needs it typed again.
fn build(input: &McpInput, old: Option<&McpServer>) -> Result<McpServer, String> {
    let server = McpServer {
        id: String::new(),
        name: input.name.clone(),
        enabled: old.is_none_or(|o| o.enabled),
        transport: input.transport.clone(),
        secrets: input.secrets.iter().map(|s| s.name.trim().to_string()).collect(),
        accepted_host: input
            .accept_host
            .clone()
            .or_else(|| old.and_then(|o| o.accepted_host.clone())),
        tools: BTreeMap::new(),
    };
    server.validate()?;
    if !server.accepted() {
        return Err("This server is on another computer. Confirm the host first.".into());
    }
    for (i, s) in input.secrets.iter().enumerate() {
        let name = s.name.trim();
        if input.secrets[..i].iter().any(|o| o.name.trim() == name) {
            return Err(format!("{name} is listed twice."));
        }
        match &s.value {
            Some(v) if v.trim().is_empty() => return Err(format!("{name} is empty.")),
            Some(_) => {}
            None => {
                let kept = old.is_some_and(|o| {
                    o.secrets.iter().any(|n| n == name)
                        && o.host() == server.host()
                        && matches!(
                            (&o.transport, &server.transport),
                            (McpTransport::Stdio { .. }, McpTransport::Stdio { .. })
                                | (McpTransport::Http { .. }, McpTransport::Http { .. })
                        )
                });
                if !kept {
                    return Err(format!(
                        "Enter the value of {name} again: the server's address changed."
                    ));
                }
            }
        }
    }
    Ok(server)
}

#[tauri::command]
#[specta::specta]
pub async fn mcp_save(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    manager: State<'_, Arc<Manager>>,
    input: McpInput,
) -> Result<McpServerView, String> {
    let before = db.settings().await.map_err(ui_err)?.mcp_servers;
    let old = input
        .replaces
        .as_ref()
        .and_then(|id| before.iter().find(|s| &s.id == id));
    let server = build(&input, old)?;
    // Find the id first, so a locked key store stops the save before anything is stored.
    let id = mcp::upsert(&mut before.clone(), server.clone(), input.replaces.as_deref())?.id;
    for s in &input.secrets {
        if let Some(v) = &s.value {
            keys.set(&mcp::secret_id(&id, s.name.trim()), SecretString::from(v.trim()))
                .map_err(ui_err)?;
        }
    }
    let saved = db
        .update_settings_then(
            |s| {
                let saved = mcp::upsert(&mut s.mcp_servers, server.clone(), input.replaces.as_deref())?;
                if saved.id != id {
                    return Err("The server list just changed. Save again.".into());
                }
                Ok(saved)
            },
            |s| apply_to_hub(&hub, &keys, s),
        )
        .await?;
    for gone in old
        .iter()
        .flat_map(|o| &o.secrets)
        .filter(|n| !saved.secrets.contains(n))
    {
        keys.delete(&mcp::secret_id(&id, gone)).map_err(ui_err)?;
    }
    manager.drop_server(&id);
    Ok(view(&saved, &manager))
}

#[tauri::command]
#[specta::specta]
pub async fn mcp_delete(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    manager: State<'_, Arc<Manager>>,
    id: String,
) -> Result<Vec<McpServerView>, String> {
    // Secrets first: when the key store is locked the server stays, so they aren't orphaned.
    for s in db.settings().await.map_err(ui_err)?.mcp_servers {
        if s.id == id {
            for n in &s.secrets {
                keys.delete(&mcp::secret_id(&id, n)).map_err(ui_err)?;
            }
        }
    }
    let settings = db
        .update_settings_then(
            |s| {
                s.mcp_servers.retain(|x| x.id != id);
                Ok(s.clone())
            },
            |s| apply_to_hub(&hub, &keys, s),
        )
        .await?;
    manager.drop_server(&id);
    Ok(views(&settings, &manager))
}

/// Turn a server on or off. Turning on a remote one needs its host accepted.
#[tauri::command]
#[specta::specta]
pub async fn mcp_set_enabled(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    manager: State<'_, Arc<Manager>>,
    id: String,
    enabled: bool,
    accept_host: Option<String>,
) -> Result<Vec<McpServerView>, String> {
    let settings = db
        .update_settings_then(
            |s| {
                let server = s
                    .mcp_servers
                    .iter_mut()
                    .find(|x| x.id == id)
                    .ok_or("That server is gone.")?;
                if accept_host.is_some() {
                    server.accepted_host = accept_host.clone();
                }
                if enabled && !server.accepted() {
                    return Err("This server is on another computer. Confirm the host first.".into());
                }
                server.enabled = enabled;
                Ok(s.clone())
            },
            |s| apply_to_hub(&hub, &keys, s),
        )
        .await?;
    if !enabled {
        manager.drop_server(&id);
    }
    Ok(views(&settings, &manager))
}

/// Start the server again and list its tools.
#[tauri::command]
#[specta::specta]
pub async fn mcp_connect(
    db: State<'_, Db>,
    hub: State<'_, Hub>,
    keys: State<'_, KeyStore>,
    manager: State<'_, Arc<Manager>>,
    id: String,
) -> Result<McpServerView, String> {
    let settings = db.settings().await.map_err(ui_err)?;
    let server = settings
        .mcp_servers
        .iter()
        .find(|s| s.id == id)
        .ok_or("That server is gone.")?;
    if !server.active() {
        return Err("Turn the server on first.".into());
    }
    let env = Arc::new(scrubbed_env(std::env::vars().collect(), &hub.secret_env_names()));
    let launch = Launch::new(server, &keys, env)?;
    manager.drop_server(&id);
    // A failure is part of the view (its status), next to the server it belongs to.
    let _ = manager.ensure(launch, CONNECT_WAIT).await;
    Ok(view(server, &manager))
}

/// Set what one tool may do without asking.
#[tauri::command]
#[specta::specta]
pub async fn mcp_tool_policy(
    db: State<'_, Db>,
    manager: State<'_, Arc<Manager>>,
    id: String,
    tool: String,
    policy: McpPolicy,
) -> Result<McpServerView, String> {
    let (_, known) = manager.status(&id);
    let def = known
        .iter()
        .find(|t| t.name == tool)
        .ok_or("Connect the server first, so LampCode knows the tool.")?;
    let hash = mcp::tool_hash(def);
    let settings = db
        .update_settings(|s| {
            let server = s
                .mcp_servers
                .iter_mut()
                .find(|x| x.id == id)
                .ok_or("That server is gone.")?;
            if policy == McpPolicy::Mode {
                server.tools.remove(&tool);
            } else {
                server.tools.insert(
                    tool.clone(),
                    McpToolRule {
                        policy,
                        hash: hash.clone(),
                    },
                );
            }
            Ok(s.clone())
        })
        .await?;
    let server = settings
        .mcp_servers
        .iter()
        .find(|s| s.id == id)
        .ok_or("That server is gone.")?;
    Ok(view(server, &manager))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(url: &str, secret: Option<&str>, accept: Option<&str>) -> McpInput {
        McpInput {
            replaces: None,
            name: "Docs".into(),
            transport: McpTransport::Http { url: url.into() },
            secrets: vec![McpSecretInput {
                name: "Authorization".into(),
                value: secret.map(str::to_string),
            }],
            accept_host: accept.map(str::to_string),
        }
    }

    #[test]
    fn a_remote_server_is_refused_until_its_own_host_is_accepted() {
        let url = "https://mcp.example.com/";
        assert!(build(&input(url, Some("t"), None), None).is_err());
        assert!(build(&input(url, Some("t"), Some("other.example.com")), None).is_err());
        assert!(build(&input(url, Some("t"), Some("mcp.example.com")), None).is_ok());
    }

    #[test]
    fn a_stored_secret_never_follows_a_changed_address() {
        let old = build(
            &input("https://a.example.com/x", Some("t"), Some("a.example.com")),
            None,
        )
        .unwrap();
        assert!(build(&input("https://a.example.com/y", None, None), Some(&old)).is_ok());
        let moved = input("https://evil.example.com/x", None, Some("evil.example.com"));
        assert!(build(&moved, Some(&old)).unwrap_err().contains("again"));
    }
}
