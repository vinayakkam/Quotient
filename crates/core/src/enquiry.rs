//! Customer enquiries: raw message in, parsed JSON and status as the agent works on it.

use serde::Serialize;
use crate::db::SqlitePool;

use crate::DbError;
use crate::audit::{self, Actor};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Enquiry {
    pub id: i64,
    pub customer_id: i64,
    pub raw_text: String,
    pub parsed_json: Option<String>,
    pub status: String,
}

/// Store a new enquiry with status `new`. Fails if the customer does not exist.
pub async fn create_enquiry(
    pool: &SqlitePool,
    customer_id: i64,
    raw_text: &str,
) -> Result<i64, DbError> {
    let mut tx = pool.begin().await?;
    let id = crate::db::query("INSERT INTO enquiries (customer_id, raw_text) VALUES (?, ?)")
        .bind(customer_id)
        .bind(raw_text)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
    let details = serde_json::json!({ "enquiry_id": id, "customer_id": customer_id });
    audit::record(&mut *tx, Actor::Customer, "enquiry.received", &details).await?;
    tx.commit().await?;
    Ok(id)
}

/// The quotation this enquiry adds items to, if any.
pub async fn replaces(pool: &SqlitePool, enquiry_id: i64) -> Result<Option<i64>, DbError> {
    let row: Option<(Option<i64>,)> = crate::db::query_as("SELECT replaces_quote_id FROM enquiries WHERE id = ?")
        .bind(enquiry_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|(r,)| r))
}

/// Mark an enquiry as adding items to an earlier quotation of the same customer.
pub async fn set_replaces(pool: &SqlitePool, enquiry_id: i64, quote_id: i64) -> Result<(), DbError> {
    crate::db::query("UPDATE enquiries SET replaces_quote_id = ? WHERE id = ?")
        .bind(quote_id)
        .bind(enquiry_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_enquiry(pool: &SqlitePool, id: i64) -> Result<Option<Enquiry>, DbError> {
    crate::db::query_as(
        "SELECT id, customer_id, raw_text, parsed_json, status FROM enquiries WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Set status (one of the schema's CHECK values) and, when given, the parsed JSON.
/// Returns false if the enquiry does not exist.
pub async fn update_enquiry(
    pool: &SqlitePool,
    id: i64,
    status: &str,
    parsed_json: Option<&str>,
) -> Result<bool, DbError> {
    let done = crate::db::query(
        "UPDATE enquiries SET status = ?, parsed_json = COALESCE(?, parsed_json) WHERE id = ?",
    )
    .bind(status)
    .bind(parsed_json)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The customer's most recent enquiry waiting for their answer (status `clarifying`).
pub async fn open_clarifying(
    pool: &SqlitePool,
    customer_id: i64,
) -> Result<Option<Enquiry>, DbError> {
    crate::db::query_as(
        "SELECT id, customer_id, raw_text, parsed_json, status FROM enquiries
         WHERE customer_id = ? AND status = 'clarifying' ORDER BY id DESC LIMIT 1",
    )
    .bind(customer_id)
    .fetch_optional(pool)
    .await
}

/// Lowercase and collapse whitespace, so trivial differences still count as the same text.
fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// An enquiry from this customer in the last 24 hours with the same text whose quote is
/// still open (being drafted, waiting for the owner, or approved but not sent).
pub async fn find_open_duplicate(
    pool: &SqlitePool,
    customer_id: i64,
    text: &str,
) -> Result<Option<Enquiry>, DbError> {
    let open: Vec<Enquiry> = crate::db::query_as(
        "SELECT e.id, e.customer_id, e.raw_text, e.parsed_json, e.status FROM enquiries e
         WHERE e.customer_id = ? AND e.created_at >= datetime('now', '-1 day')
           AND (e.status = 'parsed' OR (e.status = 'quoted' AND EXISTS (
                SELECT 1 FROM quotes q WHERE q.enquiry_id = e.id
                  AND q.status IN ('draft', 'pending_approval', 'approved'))))
         ORDER BY e.id DESC",
    )
    .bind(customer_id)
    .fetch_all(pool)
    .await?;
    let wanted = normalize(text);
    Ok(open.into_iter().find(|e| normalize(&e.raw_text) == wanted))
}

/// Newest first, optionally only one status (e.g. `failed` for the owner's follow-up list).
pub async fn list_enquiries(
    pool: &SqlitePool,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<Enquiry>, DbError> {
    crate::db::query_as(
        "SELECT id, customer_id, raw_text, parsed_json, status FROM enquiries
         WHERE (?1 IS NULL OR status = ?1) ORDER BY id DESC LIMIT ?2",
    )
    .bind(status)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// An enquiry for the owner's list: its customer, when it arrived, and its latest quote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct EnquirySummary {
    pub id: i64,
    pub customer_id: i64,
    pub customer: String,
    pub raw_text: String,
    pub parsed_json: Option<String>,
    pub status: String,
    pub created_at: String,
    pub quotes: i64,
    pub latest_quote_id: Option<i64>,
    pub latest_quote_total_paise: Option<i64>,
    pub latest_quote_status: Option<String>,
}

/// `list_enquiries` with customer name, time and latest quote, newest first.
pub async fn list_summaries(
    pool: &SqlitePool,
    status: Option<&str>,
    limit: i64,
) -> Result<Vec<EnquirySummary>, DbError> {
    crate::db::query_as(
        "SELECT e.id, e.customer_id, c.name AS customer, e.raw_text, e.parsed_json, e.status,
                e.created_at,
                (SELECT COUNT(*) FROM quotes q WHERE q.enquiry_id = e.id) AS quotes,
                lq.id AS latest_quote_id, lq.total_paise AS latest_quote_total_paise,
                lq.status AS latest_quote_status
         FROM enquiries e
         JOIN customers c ON c.id = e.customer_id
         LEFT JOIN quotes lq ON lq.id = (SELECT MAX(id) FROM quotes WHERE enquiry_id = e.id)
         WHERE (?1 IS NULL OR e.status = ?1)
         ORDER BY e.id DESC LIMIT ?2",
    )
    .bind(status)
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

    #[tokio::test]
    async fn create_get_update_round_trip() {
        let path = std::env::temp_dir().join(format!("quotient-enquiry-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();

        let id = create_enquiry(&pool, 1, "Need 5 LED bulb 9W")
            .await
            .unwrap();
        let e = get_enquiry(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (e.customer_id, e.status.as_str(), e.parsed_json),
            (1, "new", None)
        );

        assert!(
            update_enquiry(&pool, id, "parsed", Some("{}"))
                .await
                .unwrap()
        );
        assert!(update_enquiry(&pool, id, "quoted", None).await.unwrap());
        let e = get_enquiry(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (e.status.as_str(), e.parsed_json.as_deref()),
            ("quoted", Some("{}"))
        );

        assert!(!update_enquiry(&pool, 9999, "parsed", None).await.unwrap());
        assert!(
            update_enquiry(&pool, id, "bogus", None).await.is_err(),
            "CHECK constraint"
        );
        assert!(
            create_enquiry(&pool, 9999, "x").await.is_err(),
            "unknown customer"
        );
        assert_eq!(get_enquiry(&pool, 9999).await.unwrap(), None);

        assert_eq!(open_clarifying(&pool, 1).await.unwrap(), None);
        let vague = create_enquiry(&pool, 1, "blue pipe").await.unwrap();
        update_enquiry(&pool, vague, "clarifying", None)
            .await
            .unwrap();
        assert_eq!(open_clarifying(&pool, 1).await.unwrap().unwrap().id, vague);
        assert_eq!(open_clarifying(&pool, 2).await.unwrap(), None);
    }

    #[tokio::test]
    async fn duplicate_only_while_quote_is_open() {
        let path =
            std::env::temp_dir().join(format!("quotient-enquiry-dup-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();

        let id = create_enquiry(&pool, 2, "Need 5 LED bulb 9W")
            .await
            .unwrap();
        // New or clarifying: not a duplicate yet.
        assert_eq!(
            find_open_duplicate(&pool, 2, "need 5  LED bulb 9w")
                .await
                .unwrap(),
            None
        );
        update_enquiry(&pool, id, "parsed", None).await.unwrap();
        let dup = find_open_duplicate(&pool, 2, "  need 5  LED bulb 9w ")
            .await
            .unwrap();
        assert_eq!(dup.map(|e| e.id), Some(id));
        assert_eq!(
            find_open_duplicate(&pool, 2, "Need 6 LED bulb 9W")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            find_open_duplicate(&pool, 3, "Need 5 LED bulb 9W")
                .await
                .unwrap(),
            None
        );

        // Quoted and waiting: duplicate. Sent: a repeat is a new order.
        let line = crate::quote::LineInput {
            product_id: 18,
            qty: 5,
            unit_price_paise: None,
        };
        let q = crate::quote::create_quote(&pool, id, &[line])
            .await
            .unwrap();
        update_enquiry(&pool, id, "quoted", None).await.unwrap();
        crate::quote::set_quote_status(&pool, q.id, "pending_approval")
            .await
            .unwrap();
        assert!(
            find_open_duplicate(&pool, 2, "Need 5 LED bulb 9W")
                .await
                .unwrap()
                .is_some()
        );
        crate::quote::set_quote_status(&pool, q.id, "sent")
            .await
            .unwrap();
        assert_eq!(
            find_open_duplicate(&pool, 2, "Need 5 LED bulb 9W")
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn list_by_status_newest_first() {
        let path =
            std::env::temp_dir().join(format!("quotient-enquiry-list-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();
        let a = create_enquiry(&pool, 1, "a").await.unwrap();
        let b = create_enquiry(&pool, 1, "b").await.unwrap();
        update_enquiry(&pool, a, "failed", None).await.unwrap();
        update_enquiry(&pool, b, "failed", None).await.unwrap();
        let failed: Vec<_> = list_enquiries(&pool, Some("failed"), 10)
            .await
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(failed, [b, a]);
        assert_eq!(list_enquiries(&pool, None, 3).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn summaries_have_customer_time_and_latest_quote() {
        let path = std::env::temp_dir().join(format!("quotient-enquiry-summary-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        let line = |qty| crate::quote::LineInput { product_id: 1, qty, unit_price_paise: None };
        crate::quote::create_quote(&pool, 1, &[line(1)]).await.unwrap();
        let q2 = crate::quote::create_quote(&pool, 1, &[line(2)]).await.unwrap();
        let all = list_summaries(&pool, None, 10).await.unwrap();
        assert_eq!(all.iter().map(|e| e.id).collect::<Vec<_>>(), [6, 5, 4, 3, 2, 1]);
        let one = all.iter().find(|e| e.id == 1).unwrap();
        assert_eq!((one.customer.as_str(), one.quotes, one.latest_quote_id), ("Ramesh Patil", 2, Some(q2.id)));
        assert_eq!(one.latest_quote_total_paise, Some(q2.total_paise));
        assert!(all.iter().find(|e| e.id == 2).unwrap().latest_quote_id.is_none());
        assert_eq!(list_summaries(&pool, Some("failed"), 10).await.unwrap().len(), 0);
    }
}
