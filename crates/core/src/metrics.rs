//! Demo metrics (docs/plan.md §10), read from the audit log and the order tables:
//! time per enquiry against a manual baseline, actions done automatically against actions
//! that needed the owner, and errors the system recovered from.

use serde::Serialize;
use crate::db::SqlitePool;

use crate::DbError;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metrics {
    pub time: TimeMetrics,
    pub actions: ActionMetrics,
    pub recovered: RecoveryMetrics,
    pub orders: OrderMetrics,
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
        recovered: recovery_metrics(pool).await?,
        orders: order_metrics(pool).await?,
    })
}

async fn time_metrics(pool: &SqlitePool, baseline_minutes: i64) -> Result<TimeMetrics, DbError> {
    let rows: Vec<(i64, String)> = crate::db::query_as(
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
    let (automatic,): (i64,) = crate::db::query_as(
        "SELECT COUNT(*) FROM audit_log
         WHERE (actor = 'agent' AND (action LIKE 'tool.%' OR action = 'enquiry.parsed'))
            OR (actor = 'system' AND action = 'followup.drafted')",
    )
    .fetch_one(pool)
    .await?;
    let (needed, approved, edited, rejected, pending): (i64, i64, i64, i64, i64) = crate::db::query_as(
        "SELECT COUNT(*),
                COALESCE(SUM(status = 'approved'), 0), COALESCE(SUM(status = 'edited'), 0),
                COALESCE(SUM(status = 'rejected'), 0), COALESCE(SUM(status = 'pending'), 0)
         FROM approvals",
    )
    .fetch_one(pool)
    .await?;
    Ok(ActionMetrics { automatic, needed_approval: needed, approved, edited, rejected, pending })
}

/// Error-recovery paths (plan §5) the audit log shows were taken.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecoveryMetrics {
    /// Out of stock: `find_substitute` returned at least one product.
    pub substitutes_offered: i64,
    /// Ambiguous message: the customer was asked a clarifying question.
    pub clarifications: i64,
    /// Unknown customer: a record was created from the message.
    pub new_customers: i64,
    /// Same message again: linked to the open enquiry instead of a new one.
    pub duplicates_linked: i64,
    /// The agent stopped without a quote and was nudged once.
    pub agent_nudged: i64,
    /// LLM or tool failure: the draft was handed to the owner.
    pub handed_to_owner: i64,
    /// Owner edited a quote and the agent re-planned it.
    pub replanned: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrderMetrics {
    pub total: i64,
    pub open: i64,
    pub confirmed: i64,
    pub cancelled: i64,
    pub paid: i64,
    /// Sum of quote totals of paid orders, and of open unpaid ones.
    pub paid_paise: i64,
    pub unpaid_paise: i64,
}

async fn recovery_metrics(pool: &SqlitePool) -> Result<RecoveryMetrics, DbError> {
    let count = |sql: &'static str| async move {
        crate::db::query_as::<(i64,)>(sql).fetch_one(pool).await.map(|(n,)| n)
    };
    let substitutes_offered = count(
        "SELECT COUNT(*) FROM audit_log WHERE action = 'tool.find_substitute'
           AND json_type(details_json, '$.result') = 'array'
           AND json_array_length(details_json, '$.result') > 0",
    )
    .await?;
    let clarifications = count(
        "SELECT COUNT(*) FROM audit_log WHERE action = 'enquiry.timing'
           AND json_extract(details_json, '$.outcome') = 'clarifying'",
    )
    .await?;
    let new_customers =
        count("SELECT COUNT(*) FROM audit_log WHERE action = 'customer.created'").await?;
    let duplicates_linked =
        count("SELECT COUNT(*) FROM audit_log WHERE action = 'recovery.duplicate_enquiry'").await?;
    let agent_nudged =
        count("SELECT COUNT(*) FROM audit_log WHERE action = 'recovery.nudged'").await?;
    let handed_to_owner =
        count("SELECT COUNT(*) FROM audit_log WHERE action = 'recovery.handoff'").await?;
    let replanned = count("SELECT COUNT(*) FROM audit_log WHERE action = 'quote.replanned'").await?;
    Ok(RecoveryMetrics {
        substitutes_offered,
        clarifications,
        new_customers,
        duplicates_linked,
        agent_nudged,
        handed_to_owner,
        replanned,
        total: substitutes_offered
            + clarifications
            + new_customers
            + duplicates_linked
            + agent_nudged
            + handed_to_owner
            + replanned,
    })
}

async fn order_metrics(pool: &SqlitePool) -> Result<OrderMetrics, DbError> {
    #[derive(crate::db::FromRow)]
    struct Row {
        total: i64,
        open: i64,
        confirmed: i64,
        cancelled: i64,
        paid: i64,
        paid_paise: i64,
        unpaid_paise: i64,
    }
    let r: Row = crate::db::query_as(
        "SELECT COUNT(*) AS total,
                COALESCE(SUM(o.status = 'open'), 0) AS open,
                COALESCE(SUM(o.status = 'confirmed'), 0) AS confirmed,
                COALESCE(SUM(o.status = 'cancelled'), 0) AS cancelled,
                COALESCE(SUM(o.payment_status = 'paid'), 0) AS paid,
                COALESCE(SUM(CASE WHEN o.payment_status = 'paid' THEN q.total_paise END), 0)
                    AS paid_paise,
                COALESCE(SUM(CASE WHEN o.payment_status = 'unpaid' AND o.status = 'open'
                                  THEN q.total_paise END), 0) AS unpaid_paise
         FROM orders o JOIN quotes q ON q.id = o.quote_id",
    )
    .fetch_one(pool)
    .await?;
    Ok(OrderMetrics {
        total: r.total,
        open: r.open,
        confirmed: r.confirmed,
        cancelled: r.cancelled,
        paid: r.paid,
        paid_paise: r.paid_paise,
        unpaid_paise: r.unpaid_paise,
    })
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

    #[tokio::test]
    async fn recovery_paths_and_orders() {
        let pool = db("metrics-recovery").await;
        let ok = json!({ "result": [{ "id": 24 }] });
        record(&pool, Actor::Agent, "tool.find_substitute", &ok).await.unwrap();
        // Empty or failed substitute searches are not a recovery.
        record(&pool, Actor::Agent, "tool.find_substitute", &json!({ "result": [] })).await.unwrap();
        record(&pool, Actor::Agent, "tool.find_substitute", &json!({ "error": "x" })).await.unwrap();
        timing(&pool, 1_000, "clarifying").await;
        for action in [
            "customer.created",
            "recovery.duplicate_enquiry",
            "recovery.nudged",
            "recovery.handoff",
            "quote.replanned",
        ] {
            record(&pool, Actor::Agent, action, &json!({})).await.unwrap();
        }
        let r = metrics(&pool, 12).await.unwrap().recovered;
        assert_eq!((r.substitutes_offered, r.clarifications), (1, 1));
        assert_eq!(
            (r.new_customers, r.duplicates_linked, r.agent_nudged, r.handed_to_owner, r.replanned),
            (1, 1, 1, 1, 1)
        );
        assert_eq!(r.total, 7);

        // Two orders: one paid (Rs 4248.00), one open (Rs 9.44).
        let line = |product_id, qty| crate::quote::LineInput { product_id, qty, unit_price_paise: None };
        let q1 = crate::quote::create_quote(&pool, 1, &[line(1, 20)]).await.unwrap();
        let q2 = crate::quote::create_quote(&pool, 1, &[line(7, 1)]).await.unwrap();
        let o1 = crate::order::create_order(&pool, q1.id).await.unwrap();
        crate::order::create_order(&pool, q2.id).await.unwrap();
        crate::payment::mark_paid(&pool, o1.id, None).await.unwrap();
        let o = metrics(&pool, 12).await.unwrap().orders;
        assert_eq!((o.total, o.open, o.confirmed, o.cancelled, o.paid), (2, 1, 1, 0, 1));
        assert_eq!((o.paid_paise, o.unpaid_paise), (424_800, 944));
    }

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!((median(&[]), median(&[5]), median(&[1, 3, 9]), median(&[1, 3, 5, 9])), (0, 5, 3, 4));
    }
}
