//! What turns cost, counted on this computer, and the local caps that stop a provider.

use super::db::{Db, StorageError, db_err};
use super::settings::SpendCap;
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde::Serialize;
use specta::Type;
use sqlx::Row;
use std::collections::BTreeMap;

/// Spend of one chat.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SessionCost {
    pub cost_usd: f64,
    #[specta(type = f64)]
    pub input_tokens: i64,
    #[specta(type = f64)]
    pub output_tokens: i64,
    /// Answers and generations whose price is unknown, so not part of `cost_usd`.
    #[specta(type = f64)]
    pub unknown: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSpend {
    pub provider_id: String,
    pub today_usd: f64,
    pub month_usd: f64,
    /// Answers and generations this month whose price is unknown.
    #[specta(type = f64)]
    pub unknown: i64,
}

/// One model on one day.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsageRow {
    /// `YYYY-MM-DD`, local time.
    pub day: String,
    pub provider_id: String,
    pub model_id: String,
    #[specta(type = f64)]
    pub input_tokens: i64,
    #[specta(type = f64)]
    pub output_tokens: i64,
    pub cost_usd: f64,
    /// Answers and generations.
    #[specta(type = f64)]
    pub replies: i64,
    /// Those whose price is unknown, so not part of `cost_usd`.
    #[specta(type = f64)]
    pub unknown: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    /// Every day of the period, oldest first, also those without usage.
    pub days: Vec<String>,
    pub rows: Vec<UsageRow>,
}

fn start_ms(day: NaiveDate) -> i64 {
    let midnight = day.and_hms_opt(0, 0, 0).expect("midnight is a valid time");
    // Midnight can be skipped by a clock change: the first valid hour counts then.
    (0..3)
        .find_map(|h| {
            Local
                .from_local_datetime(&(midnight + chrono::Duration::hours(h)))
                .earliest()
        })
        .map(|t| t.timestamp_millis())
        .unwrap_or_else(|| midnight.and_utc().timestamp_millis())
}

/// Start of the user's local day and month, in epoch millis.
fn windows() -> (i64, i64) {
    let today = Local::now().date_naive();
    (start_ms(today), start_ms(today.with_day(1).unwrap_or(today)))
}

impl Db {
    /// Every provider with spend rows this month.
    pub async fn provider_spend(&self) -> Result<Vec<ProviderSpend>, StorageError> {
        let (day, month) = windows();
        let rows = sqlx::query(
            "SELECT provider_id,
                    COALESCE(SUM(CASE WHEN at >= ? THEN cost_usd ELSE 0.0 END), 0.0) AS today,
                    COALESCE(SUM(cost_usd), 0.0) AS month,
                    COALESCE(SUM(cost_known = 0), 0) AS unknown
             FROM spend WHERE at >= ? GROUP BY provider_id ORDER BY month DESC, provider_id",
        )
        .bind(day)
        .bind(month)
        .fetch_all(self.pool())
        .await
        .map_err(db_err)?;
        Ok(rows
            .iter()
            .map(|r| ProviderSpend {
                provider_id: r.get("provider_id"),
                today_usd: r.get("today"),
                month_usd: r.get("month"),
                unknown: r.get("unknown"),
            })
            .collect())
    }

    /// The last `days` days, today included.
    pub async fn usage(&self, days: u32) -> Result<UsageReport, StorageError> {
        let today = Local::now().date_naive();
        let first = today - chrono::Duration::days(i64::from(days.clamp(1, 366)) - 1);
        let rows = sqlx::query(
            "SELECT date(at / 1000, 'unixepoch', 'localtime') AS day, provider_id, model_id,
                    SUM(input_tokens) AS tin, SUM(output_tokens) AS tout, SUM(cost_usd) AS cost,
                    COUNT(*) AS replies, SUM(cost_known = 0) AS unknown
             FROM spend WHERE at >= ? GROUP BY day, provider_id, model_id ORDER BY day, provider_id, model_id",
        )
        .bind(start_ms(first))
        .fetch_all(self.pool())
        .await
        .map_err(db_err)?;
        Ok(UsageReport {
            days: first
                .iter_days()
                .take_while(|d| *d <= today)
                .map(|d| d.to_string())
                .collect(),
            rows: rows
                .iter()
                .map(|r| UsageRow {
                    day: r.get("day"),
                    provider_id: r.get("provider_id"),
                    model_id: r.get("model_id"),
                    input_tokens: r.get("tin"),
                    output_tokens: r.get("tout"),
                    cost_usd: r.get("cost"),
                    replies: r.get("replies"),
                    unknown: r.get("unknown"),
                })
                .collect(),
        })
    }

    pub async fn session_cost(&self, session_id: &str) -> Result<SessionCost, StorageError> {
        let r = sqlx::query(
            "SELECT COALESCE(SUM(cost_usd), 0.0) AS cost, COALESCE(SUM(input_tokens), 0) AS tin,
                    COALESCE(SUM(output_tokens), 0) AS tout, COALESCE(SUM(cost_known = 0), 0) AS unknown
             FROM spend WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_one(self.pool())
        .await
        .map_err(db_err)?;
        Ok(SessionCost {
            cost_usd: r.get("cost"),
            input_tokens: r.get("tin"),
            output_tokens: r.get("tout"),
            unknown: r.get("unknown"),
        })
    }

    /// Why each provider at its cap may not be used, by provider id.
    pub async fn caps_hit(&self, caps: &BTreeMap<String, SpendCap>) -> Result<BTreeMap<String, String>, StorageError> {
        if caps.is_empty() {
            return Ok(BTreeMap::new());
        }
        let hit = |s: &ProviderSpend| {
            let cap = caps.get(&s.provider_id)?;
            let over = |spent: f64, cap: Option<f64>| cap.filter(|c| spent >= *c);
            over(s.today_usd, cap.daily)
                .map(|c| format!("daily cap of ${c:.2} reached"))
                .or_else(|| over(s.month_usd, cap.monthly).map(|c| format!("monthly cap of ${c:.2} reached")))
        };
        Ok(self
            .provider_spend()
            .await?
            .iter()
            .filter_map(|s| hit(s).map(|why| (s.provider_id.clone(), why)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Usage;

    #[tokio::test]
    async fn caps_count_known_spend_in_the_local_day_and_month() {
        let db = Db::open_in_memory().await.unwrap();
        let s = db.create_session(None, None).await.unwrap().id;
        let u = Usage {
            input: 10,
            output: 5,
            cached: 0,
            cost: None,
        };
        db.record_spend("a", "m", Some(&s), &u, Some(0.6)).await.unwrap();
        db.record_spend("a", "m", Some(&s), &u, Some(0.5)).await.unwrap();
        db.record_spend("a", "m", Some(&s), &u, None).await.unwrap();
        // Long ago: in neither window.
        sqlx::query("INSERT INTO spend (provider_id, model_id, cost_usd, at) VALUES ('b', 'm', 99.0, 1000)")
            .execute(db.pool())
            .await
            .unwrap();
        let rows = db.provider_spend().await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!((rows[0].today_usd - 1.1).abs() < 1e-9 && (rows[0].month_usd - 1.1).abs() < 1e-9);
        assert_eq!(rows[0].unknown, 1);
        let c = db.session_cost(&s).await.unwrap();
        assert_eq!((c.input_tokens, c.output_tokens, c.unknown), (30, 15, 1));
        let u = db.usage(7).await.unwrap();
        assert_eq!((u.days.len(), u.rows.len()), (7, 1));
        assert_eq!(u.days.last(), Some(&u.rows[0].day));
        assert_eq!(
            (u.rows[0].replies, u.rows[0].unknown, u.rows[0].input_tokens),
            (3, 1, 30)
        );
        assert!((u.rows[0].cost_usd - 1.1).abs() < 1e-9);

        let caps = |daily, monthly| {
            let c = SpendCap { daily, monthly };
            BTreeMap::from([("a".to_string(), c), ("b".to_string(), c)])
        };
        assert!(db.caps_hit(&caps(Some(2.0), Some(5.0))).await.unwrap().is_empty());
        let hit = db.caps_hit(&caps(Some(1.0), None)).await.unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit["a"], "daily cap of $1.00 reached");
        assert_eq!(
            db.caps_hit(&caps(None, Some(1.0))).await.unwrap()["a"],
            "monthly cap of $1.00 reached"
        );
    }
}
