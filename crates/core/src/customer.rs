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
}

pub async fn list_customers(pool: &SqlitePool) -> Result<Vec<Customer>, DbError> {
    sqlx::query_as("SELECT id, name, phone, notes FROM customers ORDER BY id")
        .fetch_all(pool)
        .await
}

pub async fn get_customer(pool: &SqlitePool, id: i64) -> Result<Option<Customer>, DbError> {
    sqlx::query_as("SELECT id, name, phone, notes FROM customers WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}
