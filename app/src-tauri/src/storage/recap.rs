//! The yearly recap: aggregates over tables the app already writes. Nothing here records
//! anything new, and nothing leaves the machine. Days and hours are in local time.

use super::db::{Db, StorageError, db_err};
use chrono::{Local, NaiveDate, TimeZone};
use serde::Serialize;
use specta::Type;
use sqlx::Row;

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RecapModel {
    pub provider_id: String,
    pub model_id: String,
    pub turns: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RecapProject {
    pub name: String,
    pub chats: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Recap {
    pub year: i32,
    /// Chats with at least one prompt sent this year.
    pub chats: u32,
    /// Messages the user sent.
    pub prompts: u32,
    /// Days with at least one prompt.
    pub active_days: u32,
    /// Longest run of consecutive active days.
    pub longest_streak: u32,
    /// `YYYY-MM-DD` of the day with the most prompts (the earliest on a tie).
    pub busiest_day: Option<String>,
    pub busiest_day_prompts: u32,
    /// Local hour (0 to 23) with the most prompts.
    pub favorite_hour: Option<u8>,
    #[specta(type = f64)]
    pub input_tokens: i64,
    #[specta(type = f64)]
    pub output_tokens: i64,
    pub cost_usd: f64,
    /// Model turns that cost nothing.
    pub free_turns: u32,
    pub paid_turns: u32,
    /// Most used models by turns, up to three.
    pub top_models: Vec<RecapModel>,
    pub providers_used: u32,
    pub top_project: Option<RecapProject>,
    /// Distinct files the agent changed (per project).
    pub files_changed: u32,
    /// Shell commands the agent ran.
    pub commands_run: u32,
    /// Agent turns that were undone or restored away.
    pub undos: u32,
}

/// Unix millis of local midnight on January 1 of `year`.
fn year_start_ms(year: i32) -> i64 {
    Local
        .with_ymd_and_hms(year, 1, 1, 0, 0, 0)
        .earliest()
        .map(|d| d.timestamp_millis())
        .unwrap_or_else(|| {
            NaiveDate::from_ymd_opt(year, 1, 1)
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|d| d.and_utc().timestamp_millis())
                .unwrap_or(0)
        })
}

/// Active days (sorted, distinct) to `(active days, longest streak)`.
fn streaks(days: &[NaiveDate]) -> (u32, u32) {
    let mut longest = 0u32;
    let mut run = 0u32;
    let mut prev: Option<NaiveDate> = None;
    for d in days {
        run = match prev {
            Some(p) if p.succ_opt() == Some(*d) => run + 1,
            _ => 1,
        };
        longest = longest.max(run);
        prev = Some(*d);
    }
    (days.len() as u32, longest)
}

impl Db {
    pub async fn recap(&self, year: i32) -> Result<Recap, StorageError> {
        let (from, to) = (year_start_ms(year), year_start_ms(year + 1));
        let pool = self.pool();
        let mut r = Recap {
            year,
            ..Default::default()
        };

        let row = sqlx::query(
            "SELECT COUNT(DISTINCT session_id) AS chats, COUNT(*) AS prompts FROM messages
             WHERE role = 'user' AND copied = 0 AND created_at >= ? AND created_at < ?",
        )
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        r.chats = row.get::<i64, _>("chats") as u32;
        r.prompts = row.get::<i64, _>("prompts") as u32;

        let per_day = sqlx::query(
            "SELECT date(created_at / 1000, 'unixepoch', 'localtime') AS d, COUNT(*) AS n FROM messages
             WHERE role = 'user' AND copied = 0 AND created_at >= ? AND created_at < ? GROUP BY d ORDER BY d",
        )
        .bind(from)
        .bind(to)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        let mut days = Vec::with_capacity(per_day.len());
        for row in &per_day {
            let d: String = row.get("d");
            let n = row.get::<i64, _>("n") as u32;
            if n > r.busiest_day_prompts {
                r.busiest_day_prompts = n;
                r.busiest_day = Some(d.clone());
            }
            if let Ok(day) = NaiveDate::parse_from_str(&d, "%Y-%m-%d") {
                days.push(day);
            }
        }
        (r.active_days, r.longest_streak) = streaks(&days);

        let hour: Option<i64> = sqlx::query_scalar(
            "SELECT CAST(strftime('%H', created_at / 1000, 'unixepoch', 'localtime') AS INTEGER) AS h
             FROM messages WHERE role = 'user' AND copied = 0 AND created_at >= ? AND created_at < ?
             GROUP BY h ORDER BY COUNT(*) DESC, h LIMIT 1",
        )
        .bind(from)
        .bind(to)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
        r.favorite_hour = hour.map(|h| h as u8);

        let row = sqlx::query(
            "SELECT COALESCE(SUM(input_tokens), 0) AS tin, COALESCE(SUM(output_tokens), 0) AS tout,
                    COALESCE(SUM(cost_usd), 0.0) AS cost,
                    COALESCE(SUM(kind = 'text' AND cost_usd <= 0), 0) AS free,
                    COALESCE(SUM(kind = 'text' AND cost_usd > 0), 0) AS paid,
                    COUNT(DISTINCT provider_id) AS providers
             FROM spend WHERE at >= ? AND at < ?",
        )
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        r.input_tokens = row.get("tin");
        r.output_tokens = row.get("tout");
        r.cost_usd = row.get("cost");
        r.free_turns = row.get::<i64, _>("free") as u32;
        r.paid_turns = row.get::<i64, _>("paid") as u32;
        r.providers_used = row.get::<i64, _>("providers") as u32;

        r.top_models = sqlx::query(
            "SELECT provider_id, model_id, COUNT(*) AS turns FROM spend WHERE at >= ? AND at < ? AND kind = 'text'
             GROUP BY provider_id, model_id ORDER BY turns DESC, provider_id, model_id LIMIT 3",
        )
        .bind(from)
        .bind(to)
        .fetch_all(pool)
        .await
        .map_err(db_err)?
        .iter()
        .map(|row| RecapModel {
            provider_id: row.get("provider_id"),
            model_id: row.get("model_id"),
            turns: row.get::<i64, _>("turns") as u32,
        })
        .collect();

        r.top_project = sqlx::query(
            "SELECT p.name AS name, COUNT(DISTINCT m.session_id) AS chats FROM messages m
             JOIN sessions s ON s.id = m.session_id JOIN projects p ON p.id = s.project_id
             WHERE m.role = 'user' AND m.copied = 0 AND m.created_at >= ? AND m.created_at < ?
             GROUP BY p.id ORDER BY chats DESC, p.name LIMIT 1",
        )
        .bind(from)
        .bind(to)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .map(|row| RecapProject {
            name: row.get("name"),
            chats: row.get::<i64, _>("chats") as u32,
        });

        let row = sqlx::query(
            "SELECT COUNT(DISTINCT COALESCE(s.project_id, '') || char(0) || f.path) AS files
             FROM checkpoint_files f JOIN checkpoints c ON c.id = f.checkpoint_id
             JOIN sessions s ON s.id = c.session_id WHERE c.created_at >= ? AND c.created_at < ?",
        )
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        r.files_changed = row.get::<i64, _>("files") as u32;

        let undos: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM checkpoints WHERE undone = 1 AND created_at >= ? AND created_at < ?",
        )
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        r.undos = undos as u32;

        let commands: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM messages WHERE role = 'tool' AND copied = 0 AND created_at >= ? AND created_at < ?
             AND json_extract(content_json, '$.tool.name') = 'shell'",
        )
        .bind(from)
        .bind(to)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        r.commands_run = commands as u32;

        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unix millis for a local date and time.
    fn at(y: i32, m: u32, d: u32, h: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, m, d, h, 0, 0)
            .earliest()
            .unwrap()
            .timestamp_millis()
    }

    async fn project(db: &Db, id: &str, name: &str) {
        sqlx::query("INSERT INTO projects (id, path, name, created_at, opened_at) VALUES (?, ?, ?, 0, 0)")
            .bind(id)
            .bind(format!("/p/{id}"))
            .bind(name)
            .execute(db.pool())
            .await
            .unwrap();
    }

    async fn session(db: &Db, id: &str, project: Option<&str>) {
        sqlx::query("INSERT INTO sessions (id, project_id, title, created_at, updated_at) VALUES (?, ?, '', 0, 0)")
            .bind(id)
            .bind(project)
            .execute(db.pool())
            .await
            .unwrap();
    }

    async fn msg(db: &Db, session: &str, role: &str, tool: Option<&str>, created_at: i64) {
        let seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE session_id = ?")
            .bind(session)
            .fetch_one(db.pool())
            .await
            .unwrap();
        let json = match tool {
            Some(t) => serde_json::json!({"tool": {"name": t, "isError": false}}),
            None => serde_json::json!({}),
        };
        sqlx::query(
            "INSERT INTO messages (id, session_id, seq, role, content_json, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(format!("{session}-{seq}"))
        .bind(session)
        .bind(seq)
        .bind(role)
        .bind(json.to_string())
        .bind(created_at)
        .execute(db.pool())
        .await
        .unwrap();
    }

    async fn spend(db: &Db, provider: &str, model: &str, tin: i64, tout: i64, cost: f64, at: i64) {
        sqlx::query(
            "INSERT INTO spend (provider_id, model_id, session_id, input_tokens, output_tokens, cost_usd, at) VALUES (?, ?, NULL, ?, ?, ?, ?)",
        )
        .bind(provider)
        .bind(model)
        .bind(tin)
        .bind(tout)
        .bind(cost)
        .bind(at)
        .execute(db.pool())
        .await
        .unwrap();
    }

    async fn checkpoint(db: &Db, id: &str, session: &str, undone: bool, files: &[&str], created_at: i64) {
        sqlx::query(
            "INSERT INTO checkpoints (id, session_id, turn_id, label, created_at, undone) VALUES (?, ?, 't', '', ?, ?)",
        )
        .bind(id)
        .bind(session)
        .bind(created_at)
        .bind(undone as i64)
        .execute(db.pool())
        .await
        .unwrap();
        for f in files {
            sqlx::query("INSERT INTO checkpoint_files (checkpoint_id, path) VALUES (?, ?)")
                .bind(id)
                .bind(f)
                .execute(db.pool())
                .await
                .unwrap();
        }
    }

    #[test]
    fn streaks_count_consecutive_days() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(streaks(&[]), (0, 0));
        assert_eq!(streaks(&[d(1, 1)]), (1, 1));
        assert_eq!(streaks(&[d(1, 1), d(1, 2), d(1, 3), d(1, 5), d(1, 6)]), (5, 3));
        assert_eq!(streaks(&[d(1, 31), d(2, 1)]), (2, 2), "across a month boundary");
    }

    #[tokio::test]
    async fn an_empty_database_gives_an_empty_recap() {
        let db = Db::open_in_memory().await.unwrap();
        let r = db.recap(2026).await.unwrap();
        assert_eq!(r.year, 2026);
        assert_eq!(r.chats, 0);
        assert_eq!(r.busiest_day, None);
        assert_eq!(r.favorite_hour, None);
        assert!(r.top_models.is_empty());
        assert_eq!(r.top_project, None);
    }

    #[tokio::test]
    async fn the_recap_aggregates_only_the_requested_year() {
        let db = Db::open_in_memory().await.unwrap();
        project(&db, "p1", "lampcode").await;
        project(&db, "p2", "side-quest").await;
        session(&db, "a", Some("p1")).await;
        session(&db, "b", Some("p1")).await;
        session(&db, "c", Some("p2")).await;
        session(&db, "old", Some("p2")).await;

        // Three days in a row (Mar 1 to 3), then a gap, then Mar 10. Mar 2 is the busiest.
        msg(&db, "a", "user", None, at(2026, 3, 1, 23)).await;
        msg(&db, "a", "assistant", None, at(2026, 3, 1, 23)).await;
        msg(&db, "a", "tool", Some("shell"), at(2026, 3, 1, 23)).await;
        msg(&db, "a", "tool", Some("read_file"), at(2026, 3, 1, 23)).await;
        msg(&db, "b", "user", None, at(2026, 3, 2, 23)).await;
        msg(&db, "b", "user", None, at(2026, 3, 2, 23)).await;
        msg(&db, "b", "user", None, at(2026, 3, 2, 10)).await;
        msg(&db, "b", "tool", Some("shell"), at(2026, 3, 2, 23)).await;
        msg(&db, "c", "user", None, at(2026, 3, 3, 12)).await;
        msg(&db, "c", "user", None, at(2026, 3, 10, 12)).await;
        // Another year: ignored everywhere.
        msg(&db, "old", "user", None, at(2025, 6, 1, 12)).await;
        msg(&db, "old", "tool", Some("shell"), at(2025, 6, 1, 12)).await;

        spend(&db, "groq", "llama", 100, 50, 0.0, at(2026, 3, 1, 23)).await;
        spend(&db, "groq", "llama", 200, 80, 0.0, at(2026, 3, 2, 23)).await;
        spend(&db, "openrouter", "big", 1000, 300, 0.25, at(2026, 3, 2, 23)).await;
        spend(&db, "anthropic", "claude", 10, 5, 0.5, at(2025, 6, 1, 12)).await;

        // Two checkpoints touch src/a.rs in p1 (one distinct file there); the same path in p2
        // counts separately. One checkpoint was undone.
        checkpoint(&db, "k1", "a", false, &["src/a.rs", "src/b.rs"], at(2026, 3, 1, 23)).await;
        checkpoint(&db, "k2", "b", true, &["src/a.rs"], at(2026, 3, 2, 23)).await;
        checkpoint(&db, "k3", "c", false, &["src/a.rs"], at(2026, 3, 3, 12)).await;
        checkpoint(&db, "k4", "old", true, &["x.rs"], at(2025, 6, 1, 12)).await;

        let r = db.recap(2026).await.unwrap();
        assert_eq!(r.chats, 3);
        assert_eq!(r.prompts, 6);
        assert_eq!(r.active_days, 4);
        assert_eq!(r.longest_streak, 3);
        assert_eq!(r.busiest_day.as_deref(), Some("2026-03-02"));
        assert_eq!(r.busiest_day_prompts, 3);
        assert_eq!(r.favorite_hour, Some(23));
        assert_eq!(r.input_tokens, 1300);
        assert_eq!(r.output_tokens, 430);
        assert!((r.cost_usd - 0.25).abs() < 1e-9);
        assert_eq!(r.free_turns, 2);
        assert_eq!(r.paid_turns, 1);
        assert_eq!(
            r.top_models,
            vec![
                RecapModel {
                    provider_id: "groq".into(),
                    model_id: "llama".into(),
                    turns: 2
                },
                RecapModel {
                    provider_id: "openrouter".into(),
                    model_id: "big".into(),
                    turns: 1
                },
            ]
        );
        assert_eq!(r.providers_used, 2);
        assert_eq!(
            r.top_project,
            Some(RecapProject {
                name: "lampcode".into(),
                chats: 2
            })
        );
        assert_eq!(r.files_changed, 3);
        assert_eq!(r.commands_run, 2);
        assert_eq!(r.undos, 1);
    }
}
