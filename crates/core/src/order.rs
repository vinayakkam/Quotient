//! `reserve_stock`: hold stock against an approved quote and open its order
//! (docs/plan.md §2, §3). Stock and order change together or not at all.

use serde::Serialize;
use crate::db::{SqliteConnection, SqlitePool};

use crate::DbError;
use crate::quote::QuoteLine;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Order {
    pub id: i64,
    pub quote_id: i64,
    /// `open`, `confirmed` or `cancelled`.
    pub status: String,
    /// `unpaid` or `paid`.
    pub payment_status: String,
    pub paid_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, thiserror::Error)]
pub enum OrderError {
    #[error("quote {0} not found")]
    QuoteNotFound(i64),
    #[error("quote {quote_id} is {status} and cannot be ordered")]
    QuoteClosed { quote_id: i64, status: String },
    #[error("quote {quote_id} already has order {order_id}")]
    AlreadyOrdered { quote_id: i64, order_id: i64 },
    #[error("quotation {0} was paid meanwhile, so it cannot be replaced; reject this one")]
    ReplacedPaid(i64),
    #[error("quotation {0} was already replaced by another one; reject this one")]
    AlreadyReplaced(i64),
    #[error("not enough stock for product {product_id}: need {requested}, have {available}")]
    InsufficientStock { product_id: i64, requested: i64, available: i64 },
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Reserve every line of `quote_id` and create its `open`, `unpaid` order; the quote
/// becomes `approved`. Runs on `conn` so callers can include it in their own
/// transaction; on error the caller must roll back (some lines may be reserved).
pub async fn reserve_stock(conn: &mut SqliteConnection, quote_id: i64) -> Result<Order, OrderError> {
    let (status, lines_json): (String, String) =
        crate::db::query_as("SELECT status, lines_json FROM quotes WHERE id = ?")
            .bind(quote_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(OrderError::QuoteNotFound(quote_id))?;
    if matches!(status.as_str(), "rejected" | "superseded") {
        return Err(OrderError::QuoteClosed { quote_id, status });
    }
    let existing: Option<(i64,)> = crate::db::query_as("SELECT id FROM orders WHERE quote_id = ?")
        .bind(quote_id)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some((order_id,)) = existing {
        return Err(OrderError::AlreadyOrdered { quote_id, order_id });
    }

    let lines: Vec<QuoteLine> = serde_json::from_str(&lines_json)
        .map_err(|e| DbError::Decode(format!("quote {quote_id} lines_json: {e}").into()))?;
    for line in &lines {
        // Check and decrement in one statement so concurrent reservations cannot oversell.
        let done = crate::db::query(
            "UPDATE products SET stock_qty = stock_qty - ?1 WHERE id = ?2 AND stock_qty >= ?1",
        )
        .bind(line.qty)
        .bind(line.product_id)
        .execute(&mut *conn)
        .await?;
        if done.rows_affected() == 0 {
            let available: Option<(i64,)> =
                crate::db::query_as("SELECT stock_qty FROM products WHERE id = ?")
                    .bind(line.product_id)
                    .fetch_optional(&mut *conn)
                    .await?;
            return Err(OrderError::InsufficientStock {
                product_id: line.product_id,
                requested: line.qty,
                available: available.map_or(0, |(q,)| q),
            });
        }
    }

    crate::db::query("UPDATE quotes SET status = 'approved' WHERE id = ?")
        .bind(quote_id)
        .execute(&mut *conn)
        .await?;
    let order = crate::db::query_as(
        "INSERT INTO orders (quote_id) VALUES (?)
         RETURNING id, quote_id, status, payment_status, paid_at, created_at",
    )
    .bind(quote_id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(order)
}

/// The customer added items to `quote_id` and the combined quote is being approved: the
/// old quote is `superseded`, its unpaid order `cancelled`, its stock given back and its
/// reminders closed. Returns the cancelled order. Runs inside the approval's transaction,
/// before the new quote reserves stock, so the same items are not held twice.
pub async fn cancel_for_replacement(conn: &mut SqliteConnection, quote_id: i64) -> Result<Option<i64>, OrderError> {
    // Two "add items" requests for one quote: only the first approved may replace it.
    let (quote_status,): (String,) = crate::db::query_as("SELECT status FROM quotes WHERE id = ?")
        .bind(quote_id)
        .fetch_one(&mut *conn)
        .await?;
    if quote_status == "superseded" {
        return Err(OrderError::AlreadyReplaced(quote_id));
    }
    let order: Option<(i64, String, String)> =
        crate::db::query_as("SELECT id, status, payment_status FROM orders WHERE quote_id = ?")
            .bind(quote_id)
            .fetch_optional(&mut *conn)
            .await?;
    crate::db::query("UPDATE quotes SET status = 'superseded' WHERE id = ?")
        .bind(quote_id)
        .execute(&mut *conn)
        .await?;
    let Some((order_id, status, payment)) = order else { return Ok(None) };
    if payment == "paid" {
        return Err(OrderError::ReplacedPaid(quote_id));
    }
    if status == "cancelled" {
        return Ok(None);
    }
    let (lines_json,): (String,) = crate::db::query_as("SELECT lines_json FROM quotes WHERE id = ?")
        .bind(quote_id)
        .fetch_one(&mut *conn)
        .await?;
    let lines: Vec<QuoteLine> = serde_json::from_str(&lines_json)
        .map_err(|e| DbError::Decode(format!("quote {quote_id} lines_json: {e}").into()))?;
    for line in &lines {
        crate::db::query("UPDATE products SET stock_qty = stock_qty + ? WHERE id = ?")
            .bind(line.qty)
            .bind(line.product_id)
            .execute(&mut *conn)
            .await?;
    }
    crate::db::query("UPDATE orders SET status = 'cancelled' WHERE id = ?")
        .bind(order_id)
        .execute(&mut *conn)
        .await?;
    crate::db::query("UPDATE followups SET status = 'cancelled' WHERE order_id = ? AND status IN ('scheduled', 'drafted')")
        .bind(order_id)
        .execute(&mut *conn)
        .await?;
    // A reminder already waiting for the owner would chase a cancelled order.
    crate::db::query(
        "UPDATE approvals
         SET status = 'rejected', owner_note = 'order replaced', decided_at = datetime('now')
         WHERE action_type = 'reminder' AND status = 'pending'
           AND json_extract(payload_json, '$.order_id') = ?",
    )
    .bind(order_id)
    .execute(&mut *conn)
    .await?;
    Ok(Some(order_id))
}

/// `reserve_stock` in its own transaction.
pub async fn create_order(pool: &SqlitePool, quote_id: i64) -> Result<Order, OrderError> {
    let mut tx = pool.begin().await?;
    let order = reserve_stock(&mut tx, quote_id).await?;
    tx.commit().await?;
    Ok(order)
}

pub async fn get_order(pool: &SqlitePool, id: i64) -> Result<Option<Order>, DbError> {
    crate::db::query_as(
        "SELECT id, quote_id, status, payment_status, paid_at, created_at FROM orders WHERE id = ?",
    )
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// The order opened for a quote (on approval), if any.
pub async fn order_for_quote(pool: &SqlitePool, quote_id: i64) -> Result<Option<Order>, DbError> {
    crate::db::query_as(
        "SELECT id, quote_id, status, payment_status, paid_at, created_at FROM orders WHERE quote_id = ?",
    )
    .bind(quote_id)
    .fetch_optional(pool)
    .await
}

/// An order with what the owner needs to see it at a glance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct OrderSummary {
    pub id: i64,
    pub quote_id: i64,
    pub enquiry_id: i64,
    pub customer_id: i64,
    pub customer_name: String,
    pub total_paise: i64,
    pub status: String,
    pub payment_status: String,
    pub paid_at: Option<String>,
    /// `upi`, `cash` or `card` once paid.
    pub payment_method: Option<String>,
    pub created_at: String,
    /// Reminders sent to the customer for this order.
    pub reminders_sent: i64,
}

/// Orders newest first, at most `limit`.
pub async fn list_orders(pool: &SqlitePool, limit: i64) -> Result<Vec<OrderSummary>, DbError> {
    list_orders_by_payment(pool, None, limit).await
}

/// Orders newest first; with `payment`, only `unpaid` or `paid` ones that are not cancelled.
pub async fn list_orders_by_payment(
    pool: &SqlitePool,
    payment: Option<&str>,
    limit: i64,
) -> Result<Vec<OrderSummary>, DbError> {
    crate::db::query_as(
        "SELECT o.id, o.quote_id, q.enquiry_id, c.id AS customer_id, c.name AS customer_name,
                q.total_paise, o.status, o.payment_status, o.paid_at, o.payment_method, o.created_at,
                (SELECT COUNT(*) FROM followups f WHERE f.order_id = o.id AND f.status = 'sent')
                    AS reminders_sent
         FROM orders o
         JOIN quotes q ON q.id = o.quote_id
         JOIN enquiries e ON e.id = q.enquiry_id
         JOIN customers c ON c.id = e.customer_id
         WHERE (?1 IS NULL OR (o.payment_status = ?1 AND o.status != 'cancelled'))
         ORDER BY o.id DESC LIMIT ?2",
    )
    .bind(payment)
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quote::{LineInput, create_quote};
    use crate::{catalog::check_stock, connect, seed};

    async fn seeded(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    fn line(product_id: i64, qty: i64) -> LineInput {
        LineInput { product_id, qty, unit_price_paise: None }
    }

    #[tokio::test]
    async fn reserves_stock_and_opens_order_once() {
        let pool = seeded("order-ok").await;
        // Seed stock: product 1 = 120, product 7 = 500.
        let q = create_quote(&pool, 1, &[line(1, 20), line(7, 30)]).await.unwrap();
        let order = create_order(&pool, q.id).await.unwrap();
        assert_eq!(
            (order.quote_id, order.status.as_str(), order.payment_status.as_str()),
            (q.id, "open", "unpaid")
        );
        assert_eq!(check_stock(&pool, 1).await.unwrap(), Some(100));
        assert_eq!(check_stock(&pool, 7).await.unwrap(), Some(470));
        assert_eq!(get_order(&pool, order.id).await.unwrap(), Some(order.clone()));
        let (status,): (String,) = crate::db::query_as("SELECT status FROM quotes WHERE id = ?")
            .bind(q.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "approved");

        let again = create_order(&pool, q.id).await;
        assert!(matches!(again, Err(OrderError::AlreadyOrdered { order_id, .. }) if order_id == order.id));
        assert_eq!(check_stock(&pool, 1).await.unwrap(), Some(100));
    }

    #[tokio::test]
    async fn list_orders_newest_first_with_customer_and_total() {
        let pool = seeded("order-list").await;
        let q1 = create_quote(&pool, 1, &[line(1, 20)]).await.unwrap();
        let q2 = create_quote(&pool, 5, &[line(7, 1)]).await.unwrap(); // enquiry 5: Harpreet Singh
        let o1 = create_order(&pool, q1.id).await.unwrap();
        let o2 = create_order(&pool, q2.id).await.unwrap();
        let list = list_orders(&pool, 10).await.unwrap();
        assert_eq!(list.iter().map(|o| o.id).collect::<Vec<_>>(), [o2.id, o1.id]);
        assert_eq!((list[0].customer_name.as_str(), list[0].total_paise), ("Harpreet Singh", 944));
        assert_eq!((list[1].customer_name.as_str(), list[1].total_paise), ("Ramesh Patil", 424_800));
        assert_eq!(list_orders(&pool, 1).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn short_stock_rolls_back_every_line() {
        let pool = seeded("order-short").await;
        // Line 1 fits (120 in stock); line 2 asks 11 of product 14, which has 10.
        let q = create_quote(&pool, 1, &[line(1, 20), line(14, 11)]).await.unwrap();
        let err = create_order(&pool, q.id).await.unwrap_err();
        assert!(matches!(
            err,
            OrderError::InsufficientStock { product_id: 14, requested: 11, available: 10 }
        ));
        // Product 1 was decremented inside the transaction, then rolled back.
        assert_eq!(check_stock(&pool, 1).await.unwrap(), Some(120));
        let (n,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM orders")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0);

        // The same product twice counts the total: 6 + 5 = 11 > 10.
        let q = create_quote(&pool, 1, &[line(14, 6), line(14, 5)]).await.unwrap();
        assert!(matches!(
            create_order(&pool, q.id).await,
            Err(OrderError::InsufficientStock { available: 4, .. })
        ));
        assert_eq!(check_stock(&pool, 14).await.unwrap(), Some(10));
    }

    #[tokio::test]
    async fn closed_or_missing_quote_is_refused() {
        let pool = seeded("order-closed").await;
        let q = create_quote(&pool, 1, &[line(1, 1)]).await.unwrap();
        crate::quote::set_quote_status(&pool, q.id, "rejected").await.unwrap();
        assert!(matches!(
            create_order(&pool, q.id).await,
            Err(OrderError::QuoteClosed { .. })
        ));
        assert!(matches!(create_order(&pool, 999).await, Err(OrderError::QuoteNotFound(999))));
        assert_eq!(check_stock(&pool, 1).await.unwrap(), Some(120));
    }

    #[tokio::test]
    async fn orders_filter_by_payment() {
        let pool = seeded("order-filter").await;
        let a = create_order(&pool, create_quote(&pool, 1, &[line(1, 1)]).await.unwrap().id).await.unwrap();
        let b = create_order(&pool, create_quote(&pool, 2, &[line(7, 1)]).await.unwrap().id).await.unwrap();
        crate::payment::mark_paid(&pool, a.id, None).await.unwrap();
        let ids = |v: Vec<OrderSummary>| v.into_iter().map(|o| o.id).collect::<Vec<_>>();
        assert_eq!(ids(list_orders_by_payment(&pool, Some("unpaid"), 10).await.unwrap()), [b.id]);
        assert_eq!(ids(list_orders_by_payment(&pool, Some("paid"), 10).await.unwrap()), [a.id]);
        assert_eq!(list_orders(&pool, 10).await.unwrap()[0].reminders_sent, 0);
    }
}
