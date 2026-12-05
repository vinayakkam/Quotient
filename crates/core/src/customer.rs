//! Shop customers.

use serde::Serialize;
use crate::db::SqlitePool;

use crate::DbError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
    /// GST number for business customers (B2B), printed on their quotes.
    pub gstin: Option<String>,
    /// Secret for the customer's chat link (`/chat.html?c=<token>`); `None` when no link
    /// is active. Only the owner API returns it.
    pub link_token: Option<String>,
}

pub async fn list_customers(pool: &SqlitePool) -> Result<Vec<Customer>, DbError> {
    crate::db::query_as("SELECT id, name, phone, notes, gstin, link_token FROM customers ORDER BY id")
        .fetch_all(pool)
        .await
}

pub async fn get_customer(pool: &SqlitePool, id: i64) -> Result<Option<Customer>, DbError> {
    crate::db::query_as("SELECT id, name, phone, notes, gstin, link_token FROM customers WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Set or clear (`None`) a customer's GSTIN. The caller validates it first.
/// Returns false if there is no such customer.
pub async fn set_gstin(pool: &SqlitePool, id: i64, gstin: Option<&str>) -> Result<bool, DbError> {
    let done = crate::db::query("UPDATE customers SET gstin = ? WHERE id = ?")
        .bind(gstin)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// Shortest token accepted, so a guessed or truncated token never matches.
const MIN_TOKEN_LEN: usize = 32;

/// Give the customer a new chat link token, replacing (and so revoking) any old one.
/// 24 random bytes from SQLite's randomness source, hex encoded. `None` if no such customer.
pub async fn new_link(pool: &SqlitePool, id: i64) -> Result<Option<String>, DbError> {
    let row: Option<(String,)> = crate::db::query_as(
        "UPDATE customers SET link_token = lower(hex(randomblob(24))) WHERE id = ?
         RETURNING link_token",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(t,)| t))
}

/// The shop's customer record for a portal account, made on first use. It is matched by
/// the portal account only, never by phone: phone numbers at sign-up are not verified,
/// so matching by phone would hand anyone who types a number that person's chats.
pub async fn portal_customer(pool: &SqlitePool, shopper_id: i64, name: &str) -> Result<i64, DbError> {
    let found: Option<(i64,)> = crate::db::query_as("SELECT id FROM customers WHERE portal_shopper_id = ?")
        .bind(shopper_id)
        .fetch_optional(pool)
        .await?;
    if let Some((id,)) = found {
        return Ok(id);
    }
    let (id,): (i64,) = crate::db::query_as(
        "INSERT INTO customers (name, notes, portal_shopper_id) VALUES (?, 'Signed up in the customer portal', ?)
         ON CONFLICT(portal_shopper_id) DO UPDATE SET name = customers.name
         RETURNING id",
    )
    .bind(name.trim())
    .bind(shopper_id)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// The customer's current chat link token, making one only if none exists (so a link the
/// owner already shared keeps working).
pub async fn link_or_new(pool: &SqlitePool, id: i64) -> Result<Option<String>, DbError> {
    let row: Option<(Option<String>,)> = crate::db::query_as("SELECT link_token FROM customers WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    match row {
        None => Ok(None),
        Some((Some(t),)) => Ok(Some(t)),
        Some((None,)) => new_link(pool, id).await,
    }
}

/// Turn the customer's chat link off. Returns false if there is no such customer.
pub async fn revoke_link(pool: &SqlitePool, id: i64) -> Result<bool, DbError> {
    let done = crate::db::query("UPDATE customers SET link_token = NULL WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// The customer a chat link token belongs to.
pub async fn by_link(pool: &SqlitePool, token: &str) -> Result<Option<Customer>, DbError> {
    if token.len() < MIN_TOKEN_LEN || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    crate::db::query_as(
        "SELECT id, name, phone, notes, gstin, link_token FROM customers WHERE link_token = ?",
    )
    .bind(token)
    .fetch_optional(pool)
    .await
}

/// The customer a quote was made for.
pub async fn of_quote(pool: &SqlitePool, quote_id: i64) -> Result<Option<i64>, DbError> {
    let row: Option<(i64,)> = crate::db::query_as(
        "SELECT e.customer_id FROM quotes q JOIN enquiries e ON e.id = q.enquiry_id WHERE q.id = ?",
    )
    .bind(quote_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(c,)| c))
}

/// Quotes sent to this customer (and ones they replaced), newest first; drafts waiting for
/// the owner are left out.
pub async fn sent_quote_ids(pool: &SqlitePool, customer_id: i64) -> Result<Vec<i64>, DbError> {
    let rows: Vec<(i64,)> = crate::db::query_as(
        "SELECT q.id FROM quotes q JOIN enquiries e ON e.id = q.enquiry_id
         WHERE e.customer_id = ? AND q.status IN ('sent', 'superseded') ORDER BY q.id DESC",
    )
    .bind(customer_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// The customer an order belongs to.
pub async fn of_order(pool: &SqlitePool, order_id: i64) -> Result<Option<i64>, DbError> {
    let row: Option<(i64,)> = crate::db::query_as(
        "SELECT e.customer_id FROM orders o JOIN quotes q ON q.id = o.quote_id
         JOIN enquiries e ON e.id = q.enquiry_id WHERE o.id = ?",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(c,)| c))
}

/// Keep `+` and digits; a usable number has 8 to 15 digits.
pub fn normalize_phone(phone: &str) -> Option<String> {
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if !(8..=15).contains(&digits.len()) {
        return None;
    }
    Some(if phone.trim_start().starts_with('+') {
        format!("+{digits}")
    } else {
        digits
    })
}

/// The customer with this phone number, created if new. `Ok(None)` if the number is invalid.
/// Returns the customer and whether it was created.
pub async fn find_or_create_by_phone(
    pool: &SqlitePool,
    phone: &str,
    name: Option<&str>,
) -> Result<Option<(Customer, bool)>, DbError> {
    let Some(phone) = normalize_phone(phone) else {
        return Ok(None);
    };
    let existing: Option<Customer> =
        crate::db::query_as("SELECT id, name, phone, notes, gstin, link_token FROM customers WHERE phone = ?")
            .bind(&phone)
            .fetch_optional(pool)
            .await?;
    if let Some(c) = existing {
        return Ok(Some((c, false)));
    }
    let name = name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(&phone);
    let created: Customer = crate::db::query_as(
        "INSERT INTO customers (name, phone, notes) VALUES (?, ?, 'Added from chat')
         ON CONFLICT(phone) DO UPDATE SET phone = excluded.phone
         RETURNING id, name, phone, notes, gstin, link_token",
    )
    .bind(name)
    .bind(&phone)
    .fetch_one(pool)
    .await?;
    Ok(Some((created, true)))
}

/// A new customer with only a name: a walk-in who left no phone number.
pub async fn create_walk_in(pool: &SqlitePool, name: &str) -> Result<Customer, DbError> {
    crate::db::query_as(
        "INSERT INTO customers (name, notes) VALUES (?, 'Walk-in, added by the owner')
         RETURNING id, name, phone, notes, gstin, link_token",
    )
    .bind(name.trim())
    .fetch_one(pool)
    .await
}

/// A customer with their totals, for the owner's customer list. `has_link` says whether
/// a chat link is active; the token itself is not included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct CustomerStats {
    pub id: i64,
    pub name: String,
    pub phone: Option<String>,
    pub gstin: Option<String>,
    pub has_link: bool,
    pub enquiries: i64,
    pub orders: i64,
    pub paid_paise: i64,
    pub unpaid_paise: i64,
    /// Newest of their enquiries and chat messages, if any.
    pub last_seen: Option<String>,
}

/// Every customer with totals, most recently active first.
pub async fn list_with_stats(pool: &SqlitePool) -> Result<Vec<CustomerStats>, DbError> {
    crate::db::query_as(
        "SELECT c.id, c.name, c.phone, c.gstin, c.link_token IS NOT NULL AS has_link,
                (SELECT COUNT(*) FROM enquiries e WHERE e.customer_id = c.id) AS enquiries,
                COUNT(o.id) AS orders,
                COALESCE(SUM(CASE WHEN o.payment_status = 'paid' THEN q.total_paise END), 0) AS paid_paise,
                COALESCE(SUM(CASE WHEN o.payment_status = 'unpaid' AND o.status = 'open'
                                  THEN q.total_paise END), 0) AS unpaid_paise,
                -- Two-argument MAX is NULL if either side is; compare as text instead.
                NULLIF(MAX(COALESCE((SELECT MAX(created_at) FROM enquiries WHERE customer_id = c.id), ''),
                           COALESCE((SELECT MAX(created_at) FROM chat_messages WHERE customer_id = c.id), '')),
                       '') AS last_seen
         FROM customers c
         LEFT JOIN enquiries e2 ON e2.customer_id = c.id
         LEFT JOIN quotes q ON q.enquiry_id = e2.id
         LEFT JOIN orders o ON o.quote_id = q.id
         GROUP BY c.id
         ORDER BY last_seen IS NULL, last_seen DESC, c.name",
    )
    .fetch_all(pool)
    .await
}

/// One line of a customer's history: an enquiry, its latest quote and the order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct HistoryLine {
    pub enquiry_id: i64,
    pub raw_text: String,
    pub enquiry_status: String,
    pub created_at: String,
    pub quote_id: Option<i64>,
    pub total_paise: Option<i64>,
    pub quote_status: Option<String>,
    pub order_id: Option<i64>,
    pub payment_status: Option<String>,
    pub paid_at: Option<String>,
}

/// A customer's enquiries, newest first, each with its latest quote and order.
pub async fn history(pool: &SqlitePool, customer_id: i64) -> Result<Vec<HistoryLine>, DbError> {
    crate::db::query_as(
        "SELECT e.id AS enquiry_id, e.raw_text, e.status AS enquiry_status, e.created_at,
                q.id AS quote_id, q.total_paise, q.status AS quote_status,
                o.id AS order_id, o.payment_status, o.paid_at
         FROM enquiries e
         LEFT JOIN quotes q ON q.id = (SELECT MAX(id) FROM quotes WHERE enquiry_id = e.id)
         LEFT JOIN orders o ON o.quote_id = q.id
         WHERE e.customer_id = ?
         ORDER BY e.id DESC LIMIT 200",
    )
    .bind(customer_id)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

    #[tokio::test]
    async fn chat_links_rotate_and_revoke() {
        let path =
            std::env::temp_dir().join(format!("quotient-customer-link-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();

        let first = new_link(&pool, 2).await.unwrap().unwrap();
        assert_eq!(first.len(), 48);
        assert_eq!(by_link(&pool, &first).await.unwrap().unwrap().id, 2);
        let second = new_link(&pool, 2).await.unwrap().unwrap();
        assert_ne!(first, second);
        assert!(by_link(&pool, &first).await.unwrap().is_none(), "old link stops working");
        assert!(by_link(&pool, &second[..20]).await.unwrap().is_none(), "too short");
        assert!(by_link(&pool, "").await.unwrap().is_none());
        assert!(revoke_link(&pool, 2).await.unwrap());
        assert!(by_link(&pool, &second).await.unwrap().is_none());
        assert!(new_link(&pool, 999).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn phone_lookup_creates_once() {
        let path =
            std::env::temp_dir().join(format!("quotient-customer-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();

        assert_eq!(
            normalize_phone("+91 98200 11001").as_deref(),
            Some("+919820011001")
        );
        assert_eq!(normalize_phone("12-34"), None);

        // Seed customer 1 has +919820011001.
        let (c, created) = find_or_create_by_phone(&pool, "+91 98200-11001", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((c.id, created), (1, false));

        let (c, created) = find_or_create_by_phone(&pool, "+91 90000 00001", Some(" Asha "))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((c.name.as_str(), created), ("Asha", true));
        let (again, created) = find_or_create_by_phone(&pool, "+919000000001", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((again.id, created), (c.id, false));
        assert!(
            find_or_create_by_phone(&pool, "abc", None)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn stats_and_history() {
        let path = std::env::temp_dir().join(format!("quotient-customer-stats-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = crate::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        crate::seed(&pool).await.unwrap();
        // Ramesh (enquiries 1 and 6): one paid order Rs 212.40, one unpaid Rs 9.44.
        let line = |p, qty| crate::quote::LineInput { product_id: p, qty, unit_price_paise: None };
        let q1 = crate::quote::create_quote(&pool, 1, &[line(1, 1)]).await.unwrap();
        let q2 = crate::quote::create_quote(&pool, 6, &[line(7, 1)]).await.unwrap();
        let o1 = crate::order::create_order(&pool, q1.id).await.unwrap();
        crate::order::create_order(&pool, q2.id).await.unwrap();
        crate::payment::mark_paid(&pool, o1.id, None).await.unwrap();
        new_link(&pool, 1).await.unwrap();

        let all = list_with_stats(&pool).await.unwrap();
        assert_eq!(all.len(), 10);
        let r = all.iter().find(|c| c.id == 1).unwrap();
        assert_eq!((r.enquiries, r.orders, r.paid_paise, r.unpaid_paise, r.has_link), (2, 2, 21_240, 944, true));
        assert!(r.last_seen.is_some());
        let none = all.iter().find(|c| c.id == 3).unwrap();
        assert_eq!((none.orders, none.paid_paise, none.has_link), (0, 0, false));
        assert!(!serde_json::to_string(&all).unwrap().contains("link_token"), "token never listed");

        let h = history(&pool, 1).await.unwrap();
        assert_eq!(h.iter().map(|l| l.enquiry_id).collect::<Vec<_>>(), [6, 1]);
        assert_eq!((h[1].order_id, h[1].payment_status.as_deref()), (Some(o1.id), Some("paid")));
        assert!(history(&pool, 999).await.unwrap().is_empty());
    }
}
