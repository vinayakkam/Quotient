//! Customer enquiries: raw message in, parsed JSON and status as the agent works on it.

use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;
use crate::audit::{self, Actor};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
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
    let id = sqlx::query("INSERT INTO enquiries (customer_id, raw_text) VALUES (?, ?)")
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

pub async fn get_enquiry(pool: &SqlitePool, id: i64) -> Result<Option<Enquiry>, DbError> {
    sqlx::query_as(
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
    let done = sqlx::query(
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
    sqlx::query_as(
        "SELECT id, customer_id, raw_text, parsed_json, status FROM enquiries
         WHERE customer_id = ? AND status = 'clarifying' ORDER BY id DESC LIMIT 1",
    )
    .bind(customer_id)
    .fetch_optional(pool)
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
}
