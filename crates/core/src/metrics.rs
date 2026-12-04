//! Demo metrics (docs/plan.md §10), read from the audit log and the order tables:
//! time per enquiry against a manual baseline, actions done automatically against actions
//! that needed the owner, and errors the system recovered from.

use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metrics {
    pub time: TimeMetrics,
    pub actions: ActionMetrics,
}

/// From the agent's `enquiry.timing` entries (P1/T13), one per drafted enquiry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimeMetrics {
    /// Enquiries the agent worked on, and how many ended in a quote for the owner.
    pub enquiries: i64,
    pub quoted: i64,
    pub avg_ms: i64,
    pub median_ms: i64,
    pub max_ms: i64,
    /// Manual time for one enquiry (read, check stock, price, write quote), in minutes.
    pub baseline_minutes: i64,
    /// `quoted * baseline` minus the agent's own time on those quotes, in minutes.
    pub saved_minutes: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActionMetrics {
    /// Done without the owner: agent parses and tool calls, scheduler drafts.
    pub automatic: i64,
    /// Put in the owner's approval queue, and what the owner did with them.
    pub needed_approval: i64,
    pub approved: i64,
    pub edited: i64,
    pub rejected: i64,
    pub pending: i64,
}

/// All metrics. `baseline_minutes` is the manual time per enquiry (plan: about 12).
pub async fn metrics(pool: &SqlitePool, baseline_minutes: i64) -> Result<Metrics, DbError> {
    Ok(Metrics {
        time: time_metrics(pool, baseline_minutes).await?,
        actions: action_metrics(pool).await?,
    })
}

async fn time_metrics(pool: &SqlitePool, baseline_minutes: i64) -> Result<TimeMetrics, DbError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT CAST(json_extract(details_json, '$.total_ms') AS INTEGER),
                COALESCE(json_extract(details_json, '$.outcome'), '')
         FROM audit_log WHERE action = 'enquiry.timing'",
    )
    .fetch_all(pool)
    .await?;
    let mut ms: Vec<i64> = rows.iter().map(|(t, _)| *t).collect();
    ms.sort_unstable();
    let quoted_ms: i64 = rows.iter().filter(|(_, o)| o == "quoted").map(|(t, _)| t).sum();
    let quoted = rows.iter().filter(|(_, o)| o == "quoted").count() as i64;
    let n = ms.len() as i64;
    let saved = (quoted * baseline_minutes * 60_000 - quoted_ms).max(0) as f64 / 60_000.0;
    Ok(TimeMetrics {
        enquiries: n,
        quoted,
        avg_ms: if n == 0 { 0 } else { ms.iter().sum::<i64>() / n },
        median_ms: median(&ms),
        max_ms: ms.last().copied().unwrap_or(0),
        baseline_minutes,
        saved_minutes: (saved * 10.0).round() / 10.0,
    })
}

/// Median of sorted values; the mean of the middle two for an even count.
fn median(sorted: &[i64]) -> i64 {
    match sorted.len() {
        0 => 0,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2,
    }
}

async fn action_metrics(pool: &SqlitePool) -> Result<ActionMetrics, DbError> {
    let (automatic,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM audit_log
         WHERE (actor = 'agent' AND (action LIKE 'tool.%' OR action = 'enquiry.parsed'))
            OR (actor = 'system' AND action = 'followup.drafted')",
    )
    .fetch_one(pool)
    .await?;
    let (needed, approved, edited, rejected, pending): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*),
                COALESCE(SUM(status = 'approved'), 0), COALESCE(SUM(status = 'edited'), 0),
                COALESCE(SUM(status = 'rejected'), 0), COALESCE(SUM(status = 'pending'), 0)
         FROM approvals",
    )
    .fetch_one(pool)
    .await?;
    Ok(ActionMetrics { automatic, needed_approval: needed, approved, edited, rejected, pending })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::approval::{ActionType, Decision, decide, request_approval};
    use crate::audit::{Actor, record};
    use crate::connect;
    use serde_json::json;

    pub(crate) async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        crate::seed(&pool).await.unwrap();
        pool
    }

    async fn timing(pool: &SqlitePool, ms: i64, outcome: &str) {
        let d = json!({ "enquiry_id": 1, "outcome": outcome, "total_ms": ms });
        record(pool, Actor::Agent, "enquiry.timing", &d).await.unwrap();
    }

    #[tokio::test]
    async fn empty_database_gives_zeroes() {
        let pool = db("metrics-empty").await;
        let m = metrics(&pool, 12).await.unwrap();
        assert_eq!((m.time.enquiries, m.time.avg_ms, m.time.median_ms), (0, 0, 0));
        assert_eq!(m.time.saved_minutes, 0.0);
        assert_eq!((m.actions.automatic, m.actions.needed_approval), (0, 0));
    }

    #[tokio::test]
    async fn time_and_actions_from_audit_and_approvals() {
        let pool = db("metrics-time").await;
        timing(&pool, 3_000, "quoted").await;
        timing(&pool, 9_000, "quoted").await;
        timing(&pool, 1_000, "clarifying").await;
        timing(&pool, 5_000, "failed").await;
        let m = metrics(&pool, 12).await.unwrap();
        let t = m.time;
        assert_eq!((t.enquiries, t.quoted), (4, 2));
        assert_eq!((t.avg_ms, t.median_ms, t.max_ms), (4_500, 4_000, 9_000));
        // 2 quotes x 12 min = 24 min manual, minus 12 s of agent time = 23.8 min.
        assert_eq!(t.saved_minutes, 23.8);

        for action in ["enquiry.parsed", "tool.search_products", "tool.create_quote"] {
            record(&pool, Actor::Agent, action, &json!({})).await.unwrap();
        }
        record(&pool, Actor::System, "followup.drafted", &json!({})).await.unwrap();
        record(&pool, Actor::Agent, "chat.sent", &json!({})).await.unwrap(); // not counted
        let a = request_approval(&pool, ActionType::Discount, &json!({})).await.unwrap();
        let b = request_approval(&pool, ActionType::PaymentLink, &json!({})).await.unwrap();
        request_approval(&pool, ActionType::Reminder, &json!({})).await.unwrap();
        decide(&pool, a.id, Decision::Edit { payload: json!({"pct": 5}), note: None }).await.unwrap();
        decide(&pool, b.id, Decision::Reject { reason: "no".into() }).await.unwrap();

        let a = metrics(&pool, 12).await.unwrap().actions;
        assert_eq!(a.automatic, 4);
        assert_eq!((a.needed_approval, a.approved, a.edited, a.rejected, a.pending), (3, 0, 1, 1, 1));
    }

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!((median(&[]), median(&[5]), median(&[1, 3, 9]), median(&[1, 3, 5, 9])), (0, 5, 3, 4));
    }
}
