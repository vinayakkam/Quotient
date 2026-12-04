//! Payment follow-ups (docs/plan.md §2): an open, unpaid order gets a reminder due a few
//! minutes after it was created; when it falls due, the reminder is drafted for the owner.

use serde::Serialize;
use serde_json::json;
use sqlx::sqlite::SqlitePool;

use crate::DbError;
use crate::approval::{self, ActionType};
use crate::audit::{self, Actor};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Followup {
    pub id: i64,
    pub order_id: i64,
    /// UTC `YYYY-MM-DD HH:MM:SS`, comparable with `datetime('now')`.
    pub due_at: String,
    /// `scheduled`, `drafted`, `sent` or `cancelled`.
    pub status: String,
}

/// Queue a reminder for `order_id`, due `delay_minutes` from now. The agent's
/// `schedule_followup` tool. Fails if the order does not exist (foreign key).
pub async fn schedule_followup(
    pool: &SqlitePool,
    order_id: i64,
    delay_minutes: i64,
) -> Result<Followup, DbError> {
    sqlx::query_as(
        "INSERT INTO followups (order_id, due_at)
         VALUES (?, datetime('now', printf('%+d minutes', ?)))
         RETURNING id, order_id, due_at, status",
    )
    .bind(order_id)
    .bind(delay_minutes)
    .fetch_one(pool)
    .await
}

/// Give every open, unpaid order that has no follow-up yet one reminder, due
/// `delay_minutes` after the order was created. Returns how many were scheduled.
pub async fn schedule_unpaid(pool: &SqlitePool, delay_minutes: i64) -> Result<u64, DbError> {
    let done = sqlx::query(
        "INSERT INTO followups (order_id, due_at)
         SELECT o.id, datetime(o.created_at, printf('%+d minutes', ?))
         FROM orders o
         WHERE o.status = 'open' AND o.payment_status = 'unpaid'
           AND NOT EXISTS (SELECT 1 FROM followups f WHERE f.order_id = o.id)",
    )
    .bind(delay_minutes)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// What happened to one due follow-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Drafted {
    /// The reminder is waiting in the approval queue.
    Reminder { followup_id: i64, approval_id: i64 },
    /// The order was paid or cancelled before the reminder fell due.
    Cancelled { followup_id: i64 },
}

#[derive(sqlx::FromRow)]
struct Due {
    id: i64,
    order_id: i64,
    order_status: String,
    payment_status: String,
    quote_id: i64,
    enquiry_id: i64,
    total_paise: i64,
    customer_id: i64,
    customer_name: String,
}

/// Turn every follow-up that is due into a `reminder` approval for the owner, or cancel
/// it if the order no longer needs one. Each follow-up is handled in its own IMMEDIATE
/// transaction that re-checks `scheduled`, so two scheduler ticks cannot draft it twice.
pub async fn draft_due(pool: &SqlitePool) -> Result<Vec<Drafted>, DbError> {
    let due: Vec<Due> = sqlx::query_as(
        "SELECT f.id, f.order_id, o.status AS order_status, o.payment_status,
                q.id AS quote_id, q.enquiry_id, q.total_paise,
                c.id AS customer_id, c.name AS customer_name
         FROM followups f
         JOIN orders o ON o.id = f.order_id
         JOIN quotes q ON q.id = o.quote_id
         JOIN enquiries e ON e.id = q.enquiry_id
         JOIN customers c ON c.id = e.customer_id
         WHERE f.status = 'scheduled' AND f.due_at <= datetime('now')
         ORDER BY f.due_at, f.id",
    )
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(due.len());
    for d in due {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let still_scheduled: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM followups WHERE id = ? AND status = 'scheduled'")
                .bind(d.id)
                .fetch_optional(&mut *tx)
                .await?;
        if still_scheduled.is_none() {
            continue;
        }
        if d.payment_status == "paid" || d.order_status == "cancelled" {
            sqlx::query("UPDATE followups SET status = 'cancelled' WHERE id = ?")
                .bind(d.id)
                .execute(&mut *tx)
                .await?;
            let details = json!({ "followup_id": d.id, "order_id": d.order_id });
            audit::record(&mut *tx, Actor::System, "followup.cancelled", &details).await?;
            tx.commit().await?;
            out.push(Drafted::Cancelled { followup_id: d.id });
            continue;
        }

        let message = format!(
            "Hi {}, a gentle reminder that Rs {}.{:02} for quote {} is still pending. \
             Please pay using the UPI link we shared. Thank you!",
            d.customer_name,
            d.total_paise / 100,
            d.total_paise % 100,
            d.quote_id
        );
        let payload = json!({
            "followup_id": d.id,
            "order_id": d.order_id,
            "quote_id": d.quote_id,
            "enquiry_id": d.enquiry_id,
            "customer_id": d.customer_id,
            "amount_paise": d.total_paise,
            "customer_message": message,
        });
        let a =
            approval::request_approval_in(&mut tx, Actor::System, ActionType::Reminder, &payload)
                .await?;
        sqlx::query("UPDATE followups SET status = 'drafted' WHERE id = ?")
            .bind(d.id)
            .execute(&mut *tx)
            .await?;
        let details = json!({ "followup_id": d.id, "order_id": d.order_id, "approval_id": a.id });
        audit::record(&mut *tx, Actor::System, "followup.drafted", &details).await?;
        tx.commit().await?;
        out.push(Drafted::Reminder { followup_id: d.id, approval_id: a.id });
    }
    Ok(out)
}

pub async fn list_for_order(pool: &SqlitePool, order_id: i64) -> Result<Vec<Followup>, DbError> {
    sqlx::query_as(
        "SELECT id, order_id, due_at, status FROM followups WHERE order_id = ? ORDER BY id",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::order::create_order;
    use crate::quote::{LineInput, create_quote};
    use crate::{connect, seed};

    /// Seeded DB with one open, unpaid order for seed enquiry 1 (Ramesh Patil).
    pub(crate) async fn with_order(name: &str) -> (SqlitePool, i64) {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        let line = LineInput { product_id: 1, qty: 20, unit_price_paise: None };
        let q = create_quote(&pool, 1, &[line]).await.unwrap();
        let o = create_order(&pool, q.id).await.unwrap();
        (pool, o.id)
    }

    #[tokio::test]
    async fn schedule_followup_sets_due_time() {
        let (pool, order) = with_order("fu-schedule").await;
        let f = schedule_followup(&pool, order, 5).await.unwrap();
        assert_eq!((f.order_id, f.status.as_str()), (order, "scheduled"));
        let (minutes,): (i64,) = sqlx::query_as(
            "SELECT CAST(round((julianday(?) - julianday('now')) * 1440) AS INTEGER)",
        )
        .bind(&f.due_at)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(minutes, 5);
        assert!(schedule_followup(&pool, 999, 5).await.is_err());
    }

    #[tokio::test]
    async fn schedule_unpaid_once_per_open_unpaid_order() {
        let (pool, order) = with_order("fu-unpaid").await;
        assert_eq!(schedule_unpaid(&pool, 3).await.unwrap(), 1);
        assert_eq!(schedule_unpaid(&pool, 3).await.unwrap(), 0, "already has one");
        assert_eq!(list_for_order(&pool, order).await.unwrap().len(), 1);

        // A paid order gets none.
        let line = LineInput { product_id: 7, qty: 1, unit_price_paise: None };
        let q = create_quote(&pool, 1, &[line]).await.unwrap();
        let paid = create_order(&pool, q.id).await.unwrap();
        sqlx::query("UPDATE orders SET payment_status = 'paid' WHERE id = ?")
            .bind(paid.id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(schedule_unpaid(&pool, 3).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn due_followup_becomes_reminder_approval_once() {
        let (pool, order) = with_order("fu-draft").await;
        let later = schedule_followup(&pool, order, 60).await.unwrap();
        let now = schedule_followup(&pool, order, 0).await.unwrap();

        let drafted = draft_due(&pool).await.unwrap();
        let [Drafted::Reminder { followup_id, approval_id }] = drafted[..] else {
            panic!("{drafted:?}")
        };
        assert_eq!(followup_id, now.id);
        let a = approval::get_approval(&pool, approval_id).await.unwrap().unwrap();
        assert_eq!((a.action_type.as_str(), a.status.as_str()), ("reminder", "pending"));
        assert_eq!(a.payload["order_id"], order);
        // 20 x Rs 180 + 18% GST = Rs 4248.00, to seed customer Ramesh Patil.
        let msg = a.payload["customer_message"].as_str().unwrap();
        assert!(msg.starts_with("Hi Ramesh Patil,") && msg.contains("Rs 4248.00"), "{msg}");

        let states: Vec<_> = list_for_order(&pool, order).await.unwrap();
        assert_eq!(
            states.iter().map(|f| (f.id, f.status.as_str())).collect::<Vec<_>>(),
            [(later.id, "scheduled"), (now.id, "drafted")]
        );
        assert!(draft_due(&pool).await.unwrap().is_empty(), "drafted only once");

        // Rejecting the reminder closes its follow-up.
        let reason = approval::Decision::Reject { reason: "paid in cash".into() };
        approval::decide(&pool, approval_id, reason).await.unwrap();
        let f = list_for_order(&pool, order).await.unwrap();
        assert_eq!(f[1].status, "cancelled");
    }

    #[tokio::test]
    async fn due_followup_for_paid_order_is_cancelled() {
        let (pool, order) = with_order("fu-paid").await;
        schedule_followup(&pool, order, 0).await.unwrap();
        sqlx::query("UPDATE orders SET payment_status = 'paid' WHERE id = ?")
            .bind(order)
            .execute(&pool)
            .await
            .unwrap();
        let drafted = draft_due(&pool).await.unwrap();
        assert!(matches!(drafted[..], [Drafted::Cancelled { .. }]));
        assert!(approval::list_pending(&pool).await.unwrap().is_empty());
        let log = audit::list(&pool, 5).await.unwrap();
        assert_eq!((log[0].actor.as_str(), log[0].action.as_str()), ("system", "followup.cancelled"));
    }
}
