//! Pinning, temporary chats, branching and clearing out old chats.

use super::db::{Db, StorageError, db_err};
use super::sessions::{Compaction, SessionSummary, StoredMessage, new_id, now_ms};
use crate::agent::permissions::Mode;
use crate::providers::Role;
use sqlx::{Sqlite, Transaction};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Where a branch ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// Up to and including the message, with the results of the tools it called.
    After,
    /// Everything before the message.
    Before,
}

async fn index(
    tx: &mut Transaction<'_, Sqlite>,
    session_id: &str,
    messages: &[StoredMessage],
) -> Result<(), StorageError> {
    for m in messages.iter().filter(|m| !m.content.trim().is_empty()) {
        sqlx::query("INSERT INTO messages_fts (text, message_id, session_id) VALUES (?, ?, ?)")
            .bind(&m.content)
            .bind(&m.id)
            .bind(session_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
    }
    Ok(())
}

impl Db {
    pub async fn set_pinned(&self, id: &str, pinned: bool) -> Result<(), StorageError> {
        sqlx::query("UPDATE sessions SET pinned = ? WHERE id = ?")
            .bind(pinned)
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Only for a chat without messages: earlier ones would already be in the search index.
    pub async fn make_temporary(&self, id: &str) -> Result<(), StorageError> {
        sqlx::query("UPDATE sessions SET temporary = 1 WHERE id = ?")
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        Ok(())
    }

    /// Turn a temporary chat into an ordinary one, search included.
    pub async fn keep_session(&self, id: &str) -> Result<(), StorageError> {
        let mut tx = self.pool().begin().await.map_err(db_err)?;
        let changed = sqlx::query("UPDATE sessions SET temporary = 0 WHERE id = ? AND temporary = 1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?
            .rows_affected();
        if changed > 0 {
            // Read inside the transaction, so a message that arrives now is indexed exactly once.
            let rows: Vec<String> =
                sqlx::query_scalar("SELECT content_json FROM messages WHERE session_id = ? ORDER BY seq")
                    .bind(id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(db_err)?;
            let messages = rows
                .iter()
                .map(|j| serde_json::from_str(j).map_err(|e| StorageError::Encode(e.to_string())))
                .collect::<Result<Vec<StoredMessage>, _>>()?;
            index(&mut tx, id, &messages).await?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }

    /// Empty the write-ahead log: it keeps the text of a deleted chat until then. When another
    /// connection is busy this does nothing, and SQLite does it later.
    pub(super) async fn fold_log(&self) {
        let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(self.pool())
            .await;
    }

    /// Delete every temporary chat: at startup (left by a crash) and when the app closes.
    pub async fn delete_temporary_sessions(&self) -> Result<u64, StorageError> {
        let r = sqlx::query("DELETE FROM sessions WHERE temporary = 1")
            .execute(self.pool())
            .await
            .map_err(db_err)?;
        self.fold_log().await;
        Ok(r.rows_affected())
    }

    /// Chats without a new message for `days` days. Pinned ones never expire.
    pub async fn expired_sessions(&self, days: u32) -> Result<Vec<String>, StorageError> {
        sqlx::query_scalar("SELECT id FROM sessions WHERE pinned = 0 AND updated_at < ?")
            .bind(now_ms() - i64::from(days.max(1)) * DAY_MS)
            .fetch_all(self.pool())
            .await
            .map_err(db_err)
    }

    /// Copy the start of a chat into a new one. `None` when nothing comes before the cut.
    /// "Always allow" choices, undo history and Yolo mode stay with the original.
    pub async fn branch_session(
        &self,
        source: &SessionSummary,
        message_id: &str,
        cut: Cut,
    ) -> Result<Option<SessionSummary>, StorageError> {
        let mut messages = self.messages(&source.id).await?;
        let at = messages
            .iter()
            .position(|m| m.id == message_id)
            .ok_or_else(|| StorageError::Db("the message is gone".into()))?;
        let end = match cut {
            Cut::Before => at,
            // A tool call without its result is refused by several APIs.
            Cut::After => at + 1 + messages[at + 1..].iter().take_while(|m| m.role == Role::Tool).count(),
        };
        messages.truncate(end);
        if messages.is_empty() {
            return Ok(None);
        }
        let mut compaction = self.compaction(&source.id).await?;
        for m in &mut messages {
            let id = new_id();
            if let Some(c) = compaction.as_mut().filter(|c| c.keep_from == m.id) {
                c.keep_from = id.clone();
            }
            m.id = id;
        }
        // A summary of messages the branch doesn't have is dropped with them.
        let compaction: Option<Compaction> = compaction.filter(|c| messages.iter().any(|m| m.id == c.keep_from));

        let mode = if source.mode == Mode::Yolo {
            Mode::Ask
        } else {
            source.mode
        };
        let title: String = format!("{} (branch)", source.title.trim_end_matches(" (branch)"));
        let branch = self
            .create_session(source.project_id.as_deref(), source.model.as_ref())
            .await?;
        let mut tx = self.pool().begin().await.map_err(db_err)?;
        sqlx::query("UPDATE sessions SET compaction = ? WHERE id = ?")
            .bind(compaction.and_then(|c| serde_json::to_string(&c).ok()))
            .bind(&branch.id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        for (i, m) in messages.iter().enumerate() {
            let json = serde_json::to_string(m).map_err(|e| StorageError::Encode(e.to_string()))?;
            let role = serde_json::to_value(m.role)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            sqlx::query(
                "INSERT INTO messages (id, session_id, seq, role, content_json, created_at, copied)
                 VALUES (?, ?, ?, ?, ?, ?, 1)",
            )
            .bind(&m.id)
            .bind(&branch.id)
            .bind(i as i64 + 1)
            .bind(role)
            .bind(json)
            .bind(m.created_at)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        index(&mut tx, &branch.id, &messages).await?;
        tx.commit().await.map_err(db_err)?;
        self.rename_session(&branch.id, &title).await?;
        self.set_session_mode(&branch.id, mode).await?;
        self.session(&branch.id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ToolCall;

    async fn add(db: &Db, sid: &str, role: Role, text: &str) -> StoredMessage {
        db.append_message(sid, StoredMessage::new(role, text)).await.unwrap()
    }

    #[tokio::test]
    async fn a_branch_copies_the_start_and_leaves_the_original_alone() {
        let db = Db::open_in_memory().await.unwrap();
        let sid = db.create_session(None, None).await.unwrap().id;
        db.rename_session(&sid, "Router").await.unwrap();
        db.set_session_mode(&sid, Mode::Yolo).await.unwrap();
        add(&db, &sid, Role::User, "first question").await;
        let mut call = StoredMessage::new(Role::Assistant, "");
        call.tool_calls.push(ToolCall {
            id: "c1".into(),
            name: "grep".into(),
            arguments: "{}".into(),
        });
        let call = db.append_message(&sid, call).await.unwrap();
        add(&db, &sid, Role::Tool, "one hit").await;
        let answer = add(&db, &sid, Role::Assistant, "an answer").await;
        let last = add(&db, &sid, Role::User, "second question").await;
        let compaction = Compaction {
            summary: "s".into(),
            keep_from: answer.id.clone(),
            ..Default::default()
        };
        db.set_compaction(&sid, &compaction).await.unwrap();
        let source = db.session(&sid).await.unwrap().unwrap();

        let b = db
            .branch_session(&source, &last.id, Cut::Before)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(b.title, "Router (branch)");
        assert_eq!(b.mode, Mode::Ask, "Yolo is never inherited");
        let copied = db.messages(&b.id).await.unwrap();
        assert_eq!(copied.len(), 4);
        assert!(copied.iter().all(|m| m.id != answer.id), "ids are new");
        assert_eq!(db.compaction(&b.id).await.unwrap().unwrap().keep_from, copied[3].id);
        assert_eq!(db.messages(&sid).await.unwrap().len(), 5);

        // The tool result comes along; the summary of what was cut does not.
        let b = db.branch_session(&source, &call.id, Cut::After).await.unwrap().unwrap();
        assert_eq!(db.messages(&b.id).await.unwrap().last().unwrap().content, "one hit");
        assert!(db.compaction(&b.id).await.unwrap().is_none());

        let first = db.messages(&sid).await.unwrap()[0].id.clone();
        assert!(db.branch_session(&source, &first, Cut::Before).await.unwrap().is_none());
        assert!(db.branch_session(&source, "nope", Cut::After).await.is_err());

        // The recap counts the copied prompts once.
        use chrono::Datelike;
        let recap = db.recap(chrono::Local::now().year()).await.unwrap();
        assert_eq!((recap.chats, recap.prompts), (1, 2));
    }

    #[tokio::test]
    async fn temporary_chats_stay_out_of_search_until_kept_and_can_be_wiped() {
        let db = Db::open_in_memory().await.unwrap();
        let mut ids = vec![];
        for title in ["zebra kept", "zebra gone"] {
            let id = db.create_session(None, None).await.unwrap().id;
            db.make_temporary(&id).await.unwrap();
            db.rename_session(&id, title).await.unwrap();
            add(&db, &id, Role::User, "zebra crossing").await;
            ids.push(id);
        }
        assert!(db.search("zebra").await.unwrap().is_empty());
        db.keep_session(&ids[0]).await.unwrap();
        db.keep_session(&ids[0]).await.unwrap();
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages_fts")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(rows, 1, "indexed once");
        assert_eq!(db.search("crossing").await.unwrap()[0].session_id, ids[0]);
        assert_eq!(db.delete_temporary_sessions().await.unwrap(), 1);
        let left: Vec<_> = db.sessions().await.unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(left, ids[..1]);
        assert!(db.messages(&ids[1]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_old_unpinned_chats_expire() {
        let db = Db::open_in_memory().await.unwrap();
        let mut ids = vec![];
        for days_ago in [0, 31, 31] {
            let id = db.create_session(None, None).await.unwrap().id;
            sqlx::query("UPDATE sessions SET updated_at = ? WHERE id = ?")
                .bind(now_ms() - days_ago * DAY_MS)
                .bind(&id)
                .execute(db.pool())
                .await
                .unwrap();
            ids.push(id);
        }
        db.set_pinned(&ids[2], true).await.unwrap();
        assert_eq!(db.expired_sessions(30).await.unwrap(), ids[1..2]);
        assert!(db.expired_sessions(90).await.unwrap().is_empty());
        // Zero days would delete everything.
        assert_eq!(db.expired_sessions(0).await.unwrap(), ids[1..2]);
    }
}
