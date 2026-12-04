//! Dashboard numbers (P2/T16, docs/ui.md §1): enquiries, quotes sent, orders paid and time
//! saved for today, each against yesterday, plus the pending approvals count.
//!
//! "Today" is the shop's calendar day, not UTC: timestamps are stored in UTC and shifted
//! by the shop's offset (IST, +330 minutes, by default) before taking the date.

use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

/// India Standard Time, UTC+05:30.
pub const IST_OFFSET_MINUTES: i32 = 330;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dashboard {
    /// The shop's date for "today", `YYYY-MM-DD`.
    pub date: String,
    pub enquiries: Kpi,
    pub quotes_sent: Kpi,
    pub orders_paid: PaidKpi,
    pub time_saved: TimeSaved,
    /// Approvals waiting for the owner right now.
    pub pending_approvals: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Kpi {
    pub today: i64,
    pub yesterday: i64,
    /// Percent change from yesterday, rounded; `None` when yesterday was 0.
    pub change_pct: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PaidKpi {
    pub today: i64,
    pub yesterday: i64,
    pub change_pct: Option<i64>,
    /// Total of the quotes paid today, in paise.
    pub amount_paise_today: i64,
}

/// Owner time saved per quoted enquiry: the manual baseline minus the agent's own time.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimeSaved {
    pub baseline_minutes: i64,
    /// Average seconds saved per quoted enquiry today (`None` with no quoted enquiry).
    pub per_enquiry_seconds_today: Option<i64>,
    pub per_enquiry_seconds_yesterday: Option<i64>,
    /// Total minutes saved over today's quoted enquiries.
    pub total_minutes_today: f64,
    /// Percent change of the total saved from yesterday; `None` when yesterday was 0.
    pub change_pct: Option<i64>,
}

fn change(today: i64, yesterday: i64) -> Option<i64> {
    (yesterday != 0).then(|| ((today - yesterday) as f64 * 100.0 / yesterday as f64).round() as i64)
}

/// Dashboard for the shop day containing `now` (UTC `YYYY-MM-DD HH:MM:SS`, or SQLite's
/// `'now'`), with the day boundaries shifted by `offset_minutes`.
pub async fn dashboard(
    pool: &SqlitePool,
    now: &str,
    offset_minutes: i32,
    baseline_minutes: i64,
) -> Result<Dashboard, DbError> {
    let shift = format!("{offset_minutes:+} minutes");
    let (today, yesterday): (String, String) =
        sqlx::query_as("SELECT date(?1, ?2), date(?1, ?2, '-1 day')")
            .bind(now)
            .bind(&shift)
            .fetch_one(pool)
            .await?;

    // Rows per shop day for each KPI: (today, yesterday).
    let per_day = |sql: &'static str| {
        let (shift, today, yesterday) = (shift.clone(), today.clone(), yesterday.clone());
        async move {
            sqlx::query_as::<_, (i64, i64)>(sql)
                .bind(shift)
                .bind(today)
                .bind(yesterday)
                .fetch_one(pool)
                .await
        }
    };
    let (enq_t, enq_y) = per_day(
        "SELECT COALESCE(SUM(date(created_at, ?1) = ?2), 0), COALESCE(SUM(date(created_at, ?1) = ?3), 0)
         FROM enquiries",
    )
    .await?;
    // A quote counts once, on the day it first went to the customer.
    let (sent_t, sent_y) = per_day(
        "SELECT COALESCE(SUM(day = ?2), 0), COALESCE(SUM(day = ?3), 0) FROM (
             SELECT MIN(date(created_at, ?1)) AS day FROM audit_log
             WHERE action = 'chat.sent' AND json_extract(details_json, '$.quote_id') IS NOT NULL
             GROUP BY json_extract(details_json, '$.quote_id'))",
    )
    .await?;
    let (paid_t, paid_y) = per_day(
        "SELECT COALESCE(SUM(date(paid_at, ?1) = ?2), 0), COALESCE(SUM(date(paid_at, ?1) = ?3), 0)
         FROM orders WHERE payment_status = 'paid' AND paid_at IS NOT NULL",
    )
    .await?;
    let (amount_t,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(q.total_paise), 0) FROM orders o JOIN quotes q ON q.id = o.quote_id
         WHERE o.payment_status = 'paid' AND date(o.paid_at, ?1) = ?2",
    )
    .bind(&shift)
    .bind(&today)
    .fetch_one(pool)
    .await?;

    // Agent time of each quoted enquiry, by shop day.
    let timings: Vec<(String, i64)> = sqlx::query_as(
        "SELECT date(created_at, ?1), CAST(json_extract(details_json, '$.total_ms') AS INTEGER)
         FROM audit_log
         WHERE action = 'enquiry.timing' AND json_extract(details_json, '$.outcome') = 'quoted'
           AND date(created_at, ?1) IN (?2, ?3)",
    )
    .bind(&shift)
    .bind(&today)
    .bind(&yesterday)
    .fetch_all(pool)
    .await?;
    let baseline_ms = baseline_minutes * 60_000;
    let saved = |day: &str| -> (i64, i64) {
        let ms: Vec<i64> = timings.iter().filter(|(d, _)| d == day).map(|(_, ms)| *ms).collect();
        let total: i64 = ms.iter().map(|m| (baseline_ms - m).max(0)).sum();
        (total, ms.len() as i64)
    };
    let ((saved_t, n_t), (saved_y, n_y)) = (saved(&today), saved(&yesterday));
    let per = |total: i64, n: i64| (n > 0).then(|| (total as f64 / n as f64 / 1000.0).round() as i64);

    let (pending,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM approvals WHERE status = 'pending'")
            .fetch_one(pool)
            .await?;

    Ok(Dashboard {
        date: today,
        enquiries: Kpi { today: enq_t, yesterday: enq_y, change_pct: change(enq_t, enq_y) },
        quotes_sent: Kpi { today: sent_t, yesterday: sent_y, change_pct: change(sent_t, sent_y) },
        orders_paid: PaidKpi {
            today: paid_t,
            yesterday: paid_y,
            change_pct: change(paid_t, paid_y),
            amount_paise_today: amount_t,
        },
        time_saved: TimeSaved {
            baseline_minutes,
            per_enquiry_seconds_today: per(saved_t, n_t),
            per_enquiry_seconds_yesterday: per(saved_y, n_y),
            total_minutes_today: (saved_t as f64 / 6_000.0).round() / 10.0,
            change_pct: change(saved_t, saved_y),
        },
        pending_approvals: pending,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};
    use serde_json::{Value, json};

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-dash-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        // The seed's six enquiries were created "now"; move them out of the test days.
        sqlx::query("UPDATE enquiries SET created_at = '2026-01-01 00:00:00'")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    async fn audit_at(pool: &SqlitePool, at: &str, action: &str, details: Value) {
        sqlx::query("INSERT INTO audit_log (actor, action, details_json, created_at) VALUES ('agent', ?, ?, ?)")
            .bind(action)
            .bind(details.to_string())
            .bind(at)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn enquiry_at(pool: &SqlitePool, at: &str) {
        sqlx::query("INSERT INTO enquiries (customer_id, raw_text, created_at) VALUES (1, 'x', ?)")
            .bind(at)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Paid order for a fresh quote, paid at `at` (UTC).
    async fn paid_at(pool: &SqlitePool, at: &str, product: i64) {
        let line = crate::quote::LineInput { product_id: product, qty: 1, unit_price_paise: None };
        let q = crate::quote::create_quote(pool, 1, &[line]).await.unwrap();
        let o = crate::order::create_order(pool, q.id).await.unwrap();
        sqlx::query("UPDATE orders SET payment_status = 'paid', status = 'confirmed', paid_at = ? WHERE id = ?")
            .bind(at)
            .bind(o.id)
            .execute(pool)
            .await
            .unwrap();
    }

    // "Now" is 2026-12-04 10:00 IST = 04:30 UTC. Shop days in UTC:
    //   today     = 2026-12-03 18:30 .. 2026-12-04 18:30
    //   yesterday = 2026-12-02 18:30 .. 2026-12-03 18:30
    const NOW: &str = "2026-12-04 04:30:00";

    #[tokio::test]
    async fn counts_by_shop_day_with_change() {
        let pool = db("kpi").await;
        // Enquiries: 3 today (one at 23:00 UTC on the 3rd = 04:30 IST on the 4th), 2 yesterday.
        for at in ["2026-12-04 01:00:00", "2026-12-04 04:00:00", "2026-12-03 23:00:00"] {
            enquiry_at(&pool, at).await;
        }
        for at in ["2026-12-03 10:00:00", "2026-12-02 19:00:00"] {
            enquiry_at(&pool, at).await;
        }
        enquiry_at(&pool, "2026-12-02 17:00:00").await; // the day before yesterday in IST

        // Quotes sent: quote 1 today; quote 2 yesterday and re-logged today (counts once, yesterday).
        audit_at(&pool, "2026-12-04 02:00:00", "chat.sent", json!({ "quote_id": 1 })).await;
        audit_at(&pool, "2026-12-03 09:00:00", "chat.sent", json!({ "quote_id": 2 })).await;
        audit_at(&pool, "2026-12-04 03:00:00", "chat.sent", json!({ "quote_id": 2 })).await;
        audit_at(&pool, "2026-12-04 03:00:00", "chat.sent", json!({ "text": "hello" })).await; // not a quote

        // Paid: 2 today (Rs 180 + Rs 8 + 18% GST), 1 yesterday.
        paid_at(&pool, "2026-12-04 03:00:00", 1).await;
        paid_at(&pool, "2026-12-03 20:00:00", 7).await;
        paid_at(&pool, "2026-12-03 12:00:00", 7).await;

        let d = dashboard(&pool, NOW, IST_OFFSET_MINUTES, 12).await.unwrap();
        assert_eq!(d.date, "2026-12-04");
        assert_eq!(d.enquiries, Kpi { today: 3, yesterday: 2, change_pct: Some(50) });
        assert_eq!(d.quotes_sent, Kpi { today: 1, yesterday: 1, change_pct: Some(0) });
        assert_eq!((d.orders_paid.today, d.orders_paid.yesterday, d.orders_paid.change_pct), (2, 1, Some(100)));
        assert_eq!(d.orders_paid.amount_paise_today, 21_240 + 944);

        // UTC days would have said otherwise: shifting the offset to 0 changes "today".
        let utc = dashboard(&pool, NOW, 0, 12).await.unwrap();
        assert_eq!((utc.enquiries.today, utc.enquiries.yesterday), (2, 2));
    }

    #[tokio::test]
    async fn time_saved_per_quoted_enquiry() {
        let pool = db("time").await;
        // Today: two quoted enquiries, 18 s and 30 s of agent time; a clarifying one is ignored.
        audit_at(&pool, "2026-12-04 01:00:00", "enquiry.timing", json!({ "outcome": "quoted", "total_ms": 18_000 })).await;
        audit_at(&pool, "2026-12-04 02:00:00", "enquiry.timing", json!({ "outcome": "quoted", "total_ms": 30_000 })).await;
        audit_at(&pool, "2026-12-04 02:00:00", "enquiry.timing", json!({ "outcome": "clarifying", "total_ms": 1_000 })).await;
        // Yesterday: one, 60 s.
        audit_at(&pool, "2026-12-03 10:00:00", "enquiry.timing", json!({ "outcome": "quoted", "total_ms": 60_000 })).await;

        let t = dashboard(&pool, NOW, IST_OFFSET_MINUTES, 12).await.unwrap().time_saved;
        // 12 min = 720 s. Today: (702 + 690) / 2 = 696 s each, 1392 s = 23.2 min. Yesterday 660 s.
        assert_eq!((t.per_enquiry_seconds_today, t.per_enquiry_seconds_yesterday), (Some(696), Some(660)));
        assert_eq!(t.total_minutes_today, 23.2);
        assert_eq!(t.change_pct, Some(111)); // 1392 vs 660
        assert_eq!(t.baseline_minutes, 12);
    }

    #[tokio::test]
    async fn empty_day_and_pending_count() {
        let pool = db("empty").await;
        crate::approval::request_approval(&pool, crate::approval::ActionType::Discount, &json!({}))
            .await
            .unwrap();
        let d = dashboard(&pool, NOW, IST_OFFSET_MINUTES, 12).await.unwrap();
        assert_eq!(d.enquiries, Kpi { today: 0, yesterday: 0, change_pct: None });
        assert_eq!((d.time_saved.per_enquiry_seconds_today, d.time_saved.total_minutes_today), (None, 0.0));
        assert_eq!(d.pending_approvals, 1);
        // SQLite's 'now' works as the clock.
        assert_eq!(dashboard(&pool, "now", IST_OFFSET_MINUTES, 12).await.unwrap().date.len(), 10);
    }
}
