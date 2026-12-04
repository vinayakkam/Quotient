//! Shop customers.

use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    pub phone: Option<String>,
    pub notes: Option<String>,
    /// GST number for business customers (B2B), printed on their quotes.
    pub gstin: Option<String>,
}

pub async fn list_customers(pool: &SqlitePool) -> Result<Vec<Customer>, DbError> {
    sqlx::query_as("SELECT id, name, phone, notes, gstin FROM customers ORDER BY id")
        .fetch_all(pool)
        .await
}

pub async fn get_customer(pool: &SqlitePool, id: i64) -> Result<Option<Customer>, DbError> {
    sqlx::query_as("SELECT id, name, phone, notes, gstin FROM customers WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Set or clear (`None`) a customer's GSTIN. The caller validates it first.
/// Returns false if there is no such customer.
pub async fn set_gstin(pool: &SqlitePool, id: i64, gstin: Option<&str>) -> Result<bool, DbError> {
    let done = sqlx::query("UPDATE customers SET gstin = ? WHERE id = ?")
        .bind(gstin)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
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
        sqlx::query_as("SELECT id, name, phone, notes, gstin FROM customers WHERE phone = ?")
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
    let created: Customer = sqlx::query_as(
        "INSERT INTO customers (name, phone, notes) VALUES (?, ?, 'Added from chat')
         ON CONFLICT(phone) DO UPDATE SET phone = excluded.phone
         RETURNING id, name, phone, notes, gstin",
    )
    .bind(name)
    .bind(&phone)
    .fetch_one(pool)
    .await?;
    Ok(Some((created, true)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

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
}
