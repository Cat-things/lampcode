//! Approvals, versions and counters of custom tools (Milestone 7.5).

use super::db::db_err;
use super::{Db, StorageError};
use crate::security::redact;
use crate::storage::sessions::now_ms;
use sqlx::Row;
use std::collections::BTreeMap;

/// What LampCode knows about a tool the user approved.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolRecord {
    pub root: String,
    pub name: String,
    pub hash: String,
    pub version: u32,
    pub enabled: bool,
    pub calls: u32,
    pub last_error: Option<String>,
    /// Variable name to vault entry.
    pub env: BTreeMap<String, String>,
}

impl Db {
    pub async fn tool_records(&self) -> Result<Vec<ToolRecord>, StorageError> {
        let rows = sqlx::query("SELECT * FROM custom_tools")
            .fetch_all(self.pool())
            .await
            .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| ToolRecord {
                root: r.get("root"),
                name: r.get("name"),
                hash: r.get("hash"),
                version: r.get("version"),
                enabled: r.get("enabled"),
                calls: r.get("calls"),
                last_error: r.get("last_error"),
                env: serde_json::from_str(&r.get::<String, _>("env")).unwrap_or_default(),
            })
            .collect())
    }

    /// Approve one exact version. The counters and the variables stay.
    pub async fn approve_tool(&self, root: &str, name: &str, hash: &str, version: u32) -> Result<(), StorageError> {
        let mut tx = self.pool().begin().await.map_err(db_err)?;
        sqlx::query(
            "INSERT INTO custom_tools (root, name, hash, version) VALUES (?, ?, ?, ?) \
             ON CONFLICT(root, name) DO UPDATE SET hash = excluded.hash, version = excluded.version, last_error = NULL",
        )
        .bind(root)
        .bind(name)
        .bind(hash)
        .bind(version)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query(
            "INSERT OR REPLACE INTO custom_tool_versions (root, name, version, hash, approved_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(root)
        .bind(name)
        .bind(version)
        .bind(hash)
        .bind(now_ms())
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)
    }

    /// Approved versions, newest first: number, hash and time.
    pub async fn tool_versions(&self, root: &str, name: &str) -> Result<Vec<(u32, String, i64)>, StorageError> {
        let rows = sqlx::query(
            "SELECT version, hash, approved_at FROM custom_tool_versions WHERE root = ? AND name = ? ORDER BY version DESC",
        )
        .bind(root)
        .bind(name)
        .fetch_all(self.pool())
        .await
        .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| (r.get("version"), r.get("hash"), r.get("approved_at")))
            .collect())
    }

    /// Hashes any tool can still be rolled back to.
    pub async fn tool_hashes(&self) -> Result<Vec<String>, StorageError> {
        sqlx::query_scalar("SELECT DISTINCT hash FROM custom_tool_versions")
            .fetch_all(self.pool())
            .await
            .map_err(db_err)
    }

    pub async fn set_tool_enabled(&self, root: &str, name: &str, on: bool) -> Result<(), StorageError> {
        sqlx::query("UPDATE custom_tools SET enabled = ? WHERE root = ? AND name = ?")
            .bind(on)
            .bind(root)
            .bind(name)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn set_tool_env(
        &self,
        root: &str,
        name: &str,
        env: &BTreeMap<String, String>,
    ) -> Result<(), StorageError> {
        let json = serde_json::to_string(env).map_err(|e| StorageError::Encode(e.to_string()))?;
        sqlx::query("UPDATE custom_tools SET env = ? WHERE root = ? AND name = ?")
            .bind(json)
            .bind(root)
            .bind(name)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn count_tool_call(&self, root: &str, name: &str, error: Option<&str>) -> Result<(), StorageError> {
        let error: Option<String> = error.map(|e| redact(e).chars().take(500).collect());
        sqlx::query("UPDATE custom_tools SET calls = calls + 1, last_error = ? WHERE root = ? AND name = ?")
            .bind(error)
            .bind(root)
            .bind(name)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub async fn forget_tool(&self, root: &str, name: &str) -> Result<(), StorageError> {
        for table in ["custom_tools", "custom_tool_versions"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE root = ? AND name = ?"
            )))
            .bind(root)
            .bind(name)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        }
        Ok(())
    }
}
