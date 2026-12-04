//! Customer chat thread: messages in from the customer, replies out from the shop.

use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct ChatMessage {
    pub id: i64,
    pub customer_id: i64,
    /// `in` from the customer, `out` from the shop.
    pub direction: String,
    pub text: String,
    pub enquiry_id: Option<i64>,
    pub pdf_url: Option<String>,
    pub upi_url: Option<String>,
    pub qr_url: Option<String>,
    pub created_at: String,
}

/// Store one message. Fails if the customer does not exist.
pub async fn add_message(
    pool: &SqlitePool,
    customer_id: i64,
    direction: Direction,
    text: &str,
    enquiry_id: Option<i64>,
) -> Result<ChatMessage, DbError> {
    let dir = match direction {
        Direction::In => "in",
        Direction::Out => "out",
    };
    sqlx::query_as(
        "INSERT INTO chat_messages (customer_id, direction, text, enquiry_id) VALUES (?, ?, ?, ?)
         RETURNING id, customer_id, direction, text, enquiry_id, pdf_url, upi_url, qr_url, created_at",
    )
    .bind(customer_id)
    .bind(dir)
    .bind(text)
    .bind(enquiry_id)
    .fetch_one(pool)
    .await
}

/// Links sent with an outgoing message (quote PDF, UPI payment link and its QR image).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachments {
    pub pdf_url: Option<String>,
    pub upi_url: Option<String>,
    pub qr_url: Option<String>,
}

/// Store an outgoing message with attachments.
pub async fn add_outbound(
    pool: &SqlitePool,
    customer_id: i64,
    text: &str,
    enquiry_id: Option<i64>,
    attachments: &Attachments,
) -> Result<ChatMessage, DbError> {
    sqlx::query_as(
        "INSERT INTO chat_messages (customer_id, direction, text, enquiry_id, pdf_url, upi_url, qr_url)
         VALUES (?, 'out', ?, ?, ?, ?, ?)
         RETURNING id, customer_id, direction, text, enquiry_id, pdf_url, upi_url, qr_url, created_at",
    )
    .bind(customer_id)
    .bind(text)
    .bind(enquiry_id)
    .bind(&attachments.pdf_url)
    .bind(&attachments.upi_url)
    .bind(&attachments.qr_url)
    .fetch_one(pool)
    .await
}

/// A customer's thread, oldest first.
pub async fn list_messages(
    pool: &SqlitePool,
    customer_id: i64,
) -> Result<Vec<ChatMessage>, DbError> {
    sqlx::query_as(
        "SELECT id, customer_id, direction, text, enquiry_id, pdf_url, upi_url, qr_url, created_at
         FROM chat_messages WHERE customer_id = ? ORDER BY id",
    )
    .bind(customer_id)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, customer, seed};

    #[tokio::test]
    async fn thread_round_trip_and_customers() {
        let path = std::env::temp_dir().join(format!("quotient-chat-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();

        assert_eq!(customer::list_customers(&pool).await.unwrap().len(), 10);
        assert_eq!(
            customer::get_customer(&pool, 1).await.unwrap().unwrap().id,
            1
        );
        assert_eq!(customer::get_customer(&pool, 999).await.unwrap(), None);

        let a = add_message(&pool, 2, Direction::In, "Need 5 switches", Some(2))
            .await
            .unwrap();
        let b = add_message(&pool, 2, Direction::Out, "Which brand?", None)
            .await
            .unwrap();
        add_message(&pool, 3, Direction::In, "other customer", None)
            .await
            .unwrap();
        assert_eq!((a.direction.as_str(), b.direction.as_str()), ("in", "out"));
        let thread = list_messages(&pool, 2).await.unwrap();
        assert_eq!(
            thread.iter().map(|m| m.id).collect::<Vec<_>>(),
            [a.id, b.id]
        );
        assert!(
            add_message(&pool, 999, Direction::In, "x", None)
                .await
                .is_err(),
            "unknown customer"
        );
    }

    #[tokio::test]
    async fn outbound_message_with_attachments_and_order_lookup() {
        let path =
            std::env::temp_dir().join(format!("quotient-chat-out-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();

        let files = Attachments {
            pdf_url: Some("/api/quotes/1/pdf".into()),
            ..Default::default()
        };
        let sent = add_outbound(&pool, 2, "Your quote", Some(2), &files)
            .await
            .unwrap();
        assert_eq!(sent.direction, "out");
        assert_eq!(sent.pdf_url.as_deref(), Some("/api/quotes/1/pdf"));
        assert_eq!(sent.upi_url, None);

        let line = crate::quote::LineInput {
            product_id: 1,
            qty: 1,
            unit_price_paise: None,
        };
        let q = crate::quote::create_quote(&pool, 1, &[line]).await.unwrap();
        assert_eq!(
            crate::order::order_for_quote(&pool, q.id).await.unwrap(),
            None
        );
        let o = crate::order::create_order(&pool, q.id).await.unwrap();
        assert_eq!(
            crate::order::order_for_quote(&pool, q.id)
                .await
                .unwrap()
                .unwrap()
                .id,
            o.id
        );
    }
}
