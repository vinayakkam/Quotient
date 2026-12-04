//! Domain and data layer: catalog, quotes, orders, approvals, audit log (owner: P2).

use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

pub use sqlx::Error as DbError;

const SCHEMA: &str = include_str!("../schema.sql");

/// Open (creating if missing) the SQLite database at `url` and apply the schema.
pub async fn connect(url: &str) -> Result<SqlitePool, DbError> {
    let opts = SqliteConnectOptions::from_str(url)?
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new().connect_with(opts).await?;
    sqlx::raw_sql(SCHEMA).execute(&pool).await?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn schema_applies_twice_and_enforces_constraints() {
        // File DB, not :memory: — each pooled connection would get its own empty memory DB.
        let path = std::env::temp_dir().join(format!("quotient-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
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
                "approvals", "audit_log", "customers", "enquiries", "followups", "orders",
                "products", "quotes"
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
}
