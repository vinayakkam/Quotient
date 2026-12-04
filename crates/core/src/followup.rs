//! Payment follow-ups (docs/plan.md §2): an open, unpaid order gets a reminder due a few
//! minutes after it was created; when it falls due, the reminder is drafted for the owner.

use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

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
}
