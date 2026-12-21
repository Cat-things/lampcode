//! Vault entries (names, scopes, hints) and the usage log. Values are in the key store.

use super::db::db_err;
use super::{Db, StorageError};
use crate::security::redact;
use crate::security::vault::{VaultAction, VaultEntry, VaultScope, VaultUse};
use crate::storage::sessions::now_ms;
use sqlx::Row;

const LOG_KEEP: i64 = 2_000;

fn action_name(a: VaultAction) -> &'static str {
    match a {
        VaultAction::Command => "command",
        VaultAction::Request => "request",
        VaultAction::Tool => "tool",
        VaultAction::Reveal => "reveal",
    }
}

impl Db {
    pub async fn vault_entries(&self) -> Result<Vec<VaultEntry>, StorageError> {
        let rows = sqlx::query("SELECT name, commands, hosts, hint FROM vault_entries ORDER BY name")
            .fetch_all(self.pool())
            .await
            .map_err(db_err)?;
        let list = |s: String| serde_json::from_str(&s).unwrap_or_default();
        Ok(rows
            .iter()
            .map(|r| VaultEntry {
                name: r.get("name"),
                scope: VaultScope {
                    commands: list(r.get("commands")),
                    hosts: list(r.get("hosts")),
                },
                hint: r.get("hint"),
            })
            .collect())
    }

    pub async fn put_vault_entry(&self, e: &VaultEntry) -> Result<(), StorageError> {
        let json = |v: &[String]| serde_json::to_string(v).map_err(|e| StorageError::Encode(e.to_string()));
        sqlx::query(
            "INSERT INTO vault_entries (name, commands, hosts, hint) VALUES (?, ?, ?, ?) \
             ON CONFLICT(name) DO UPDATE SET commands = excluded.commands, hosts = excluded.hosts, hint = excluded.hint",
        )
        .bind(&e.name)
        .bind(json(&e.scope.commands)?)
        .bind(json(&e.scope.hosts)?)
        .bind(&e.hint)
        .execute(self.pool())
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn delete_vault_entry(&self, name: &str) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM vault_entries WHERE name = ?")
            .bind(name)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn log_vault_use(
        &self,
        names: &[String],
        action: VaultAction,
        detail: &str,
        session_id: Option<&str>,
        allowed: bool,
    ) -> Result<(), StorageError> {
        let detail: String = redact(detail).chars().take(500).collect();
        for n in names {
            sqlx::query(
                "INSERT INTO vault_log (entry, action, detail, session_id, allowed, at) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(n)
            .bind(action_name(action))
            .bind(&detail)
            .bind(session_id)
            .bind(allowed)
            .bind(now_ms())
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        }
        sqlx::query("DELETE FROM vault_log WHERE id <= (SELECT MAX(id) FROM vault_log) - ?")
            .bind(LOG_KEEP)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Newest first.
    pub async fn vault_log(&self, limit: u32) -> Result<Vec<VaultUse>, StorageError> {
        let rows = sqlx::query(
            "SELECT l.entry, l.action, l.detail, l.allowed, l.at, s.title FROM vault_log l \
             LEFT JOIN sessions s ON s.id = l.session_id ORDER BY l.id DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(self.pool())
        .await
        .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| VaultUse {
                entry: r.get("entry"),
                action: match r.get::<String, _>("action").as_str() {
                    "command" => VaultAction::Command,
                    "request" => VaultAction::Request,
                    "tool" => VaultAction::Tool,
                    _ => VaultAction::Reveal,
                },
                detail: r.get("detail"),
                chat: r.get("title"),
                allowed: r.get("allowed"),
                at: r.get("at"),
            })
            .collect())
    }
}
