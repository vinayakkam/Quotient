//! Domain and data layer: catalog, quotes, orders, approvals, audit log (owner: P2).

use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

pub mod approval;
pub mod audit;
pub mod catalog;
pub mod chat;
pub mod customer;
pub mod enquiry;
pub mod followup;
pub mod metrics;
pub mod order;
pub mod payment;
pub mod pdf;
pub mod quote;
pub mod settings;

pub use sqlx::Error as DbError;
pub use sqlx::sqlite::SqlitePool;

const SCHEMA: &str = include_str!("../schema.sql");
const SEED: &str = include_str!("../seed.sql");

/// Open (creating if missing) the SQLite database at `url` and apply the schema.
pub async fn connect(url: &str) -> Result<SqlitePool, DbError> {
    let opts = SqliteConnectOptions::from_str(url)?
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new().connect_with(opts).await?;
    sqlx::raw_sql(SCHEMA).execute(&pool).await?;
    Ok(pool)
}

/// Load the demo catalog, customers and enquiries. No-op unless both `products` and
/// `customers` are empty (enquiries need customers, so they are covered too), so seeding
/// never collides with real rows. Returns whether seed data was inserted.
pub async fn seed(pool: &SqlitePool) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let (count,): (i64,) =
        sqlx::query_as("SELECT (SELECT COUNT(*) FROM products) + (SELECT COUNT(*) FROM customers)")
            .fetch_one(&mut *tx)
            .await?;
    if count > 0 {
        return Ok(false);
    }
    sqlx::raw_sql(SEED).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn schema_applies_twice_and_enforces_constraints() {
        // File DB, not :memory: — each pooled connection would get its own empty memory DB.
        let path = std::env::temp_dir().join(format!("quotient-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        // Idempotent: second run must not fail.
        sqlx::raw_sql(SCHEMA).execute(&pool).await.unwrap();

        let tables: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .fetch_all(&pool)
                .await
                .unwrap();
        let names: Vec<_> = tables.into_iter().map(|(n,)| n).collect();
        assert_eq!(
            names,
            [
                "approvals",
                "audit_log",
                "chat_messages",
                "customers",
                "enquiries",
                "followups",
                "orders",
                "products",
                "quotes",
                "settings"
            ]
        );

        // Foreign key enforced: enquiry for a missing customer is rejected.
        let fk = sqlx::query("INSERT INTO enquiries (customer_id, raw_text) VALUES (999, 'x')")
            .execute(&pool)
            .await;
        assert!(fk.is_err());

        // CHECK enforced: negative stock is rejected.
        let neg = sqlx::query(
            "INSERT INTO products (name, sku, unit, price_paise, gst_rate_bps, stock_qty, category)
             VALUES ('p', 's', 'pcs', 100, 1800, -1, 'c')",
        )
        .execute(&pool)
        .await;
        assert!(neg.is_err());
    }

    #[tokio::test]
    async fn seed_loads_once_with_demo_hooks() {
        let path = std::env::temp_dir().join(format!("quotient-seed-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();

        assert!(seed(&pool).await.unwrap());
        assert!(!seed(&pool).await.unwrap(), "second seed must be a no-op");

        let count = |sql: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (i64,)>(sql)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
                    .0
            }
        };
        assert_eq!(count("SELECT COUNT(*) FROM products").await, 30);
        assert_eq!(count("SELECT COUNT(*) FROM customers").await, 10);
        assert_eq!(count("SELECT COUNT(*) FROM enquiries").await, 6);
        // Out-of-stock items exist for the substitute scenario.
        assert!(count("SELECT COUNT(*) FROM products WHERE stock_qty = 0").await >= 3);
    }

    #[tokio::test]
    async fn seed_skips_when_customers_exist_without_products() {
        let path =
            std::env::temp_dir().join(format!("quotient-seed-cust-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        // Same id and phone as seed customer 1: seeding would hit UNIQUE constraints.
        sqlx::query("INSERT INTO customers (id, name, phone) VALUES (1, 'Real', '+919820011001')")
            .execute(&pool)
            .await
            .unwrap();

        assert!(!seed(&pool).await.unwrap());
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM customers")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }
}
