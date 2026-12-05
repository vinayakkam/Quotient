//! Domain and data layer: catalog, quotes, orders, approvals, audit log (owner: P2).

// The FromRow derive names `::quotient_core`, which must also work inside this crate.
extern crate self as quotient_core;

pub mod accounts;
pub mod activity;
pub mod approval;
pub mod audit;
pub mod catalog;
pub mod catalogue;
pub mod chat;
pub mod customer;
pub mod dashboard;
pub mod db;
pub mod dbview;
pub mod demo;
pub mod doclayout;
pub mod enquiry;
pub mod followup;
pub mod gstin;
pub mod inventory;
pub mod metrics;
pub mod order;
pub mod payment;
pub mod invoice;
pub mod logo;
pub mod pdf;
pub mod pdfdoc;
pub mod product_image;
pub mod quote;
pub mod search;
pub mod settings;
pub mod transfer;

pub use crate::db::{DbError, SqlitePool};

const SCHEMA: &str = include_str!("../schema.sql");
const SEED: &str = include_str!("../seed.sql");

/// Open (creating a local file if missing) the database at `url` and apply the schema.
/// `sqlite://file.db` locally, `libsql://...turso.io` hosted (see db.rs).
pub async fn connect(url: &str) -> Result<SqlitePool, DbError> {
    let pool = crate::db::open(url).await?;
    crate::db::raw_sql(SCHEMA).execute(&pool).await?;
    migrate(&pool).await?;
    Ok(pool)
}

/// Columns added after the first release. `CREATE TABLE IF NOT EXISTS` leaves an existing
/// table as it is, so each new column is added here when it is missing.
async fn migrate(pool: &SqlitePool) -> Result<(), DbError> {
    let added = [
        (
            "customers",
            "gstin",
            "ALTER TABLE customers ADD COLUMN gstin TEXT",
        ),
        (
            "customers",
            "link_token",
            "ALTER TABLE customers ADD COLUMN link_token TEXT",
        ),
        ("products", "hsn", "ALTER TABLE products ADD COLUMN hsn TEXT"),
        (
            "orders",
            "payment_method",
            "ALTER TABLE orders ADD COLUMN payment_method TEXT",
        ),
        (
            "enquiries",
            "replaces_quote_id",
            "ALTER TABLE enquiries ADD COLUMN replaces_quote_id INTEGER REFERENCES quotes(id)",
        ),
        (
            "customers",
            "portal_shopper_id",
            "ALTER TABLE customers ADD COLUMN portal_shopper_id INTEGER",
        ),
    ];
    // One query for the columns already there, then one batch for what is missing plus
    // the indexes on added columns: each statement is a network round trip on Turso.
    let present: Vec<(String,)> = crate::db::query_as(
        "SELECT m.name || '.' || p.name FROM sqlite_master m JOIN pragma_table_info(m.name) p
         WHERE m.type = 'table' AND m.name IN ('customers', 'products', 'enquiries', 'orders')",
    )
    .fetch_all(pool)
    .await?;
    let mut batch = String::new();
    for (table, column, alter) in added {
        if !present.iter().any(|(c,)| *c == format!("{table}.{column}")) {
            batch += alter;
            batch += ";\n";
        }
    }
    batch += "CREATE UNIQUE INDEX IF NOT EXISTS customers_link_token ON customers(link_token);
         CREATE UNIQUE INDEX IF NOT EXISTS customers_portal_shopper ON customers(portal_shopper_id);";
    crate::db::raw_sql(&batch).execute(pool).await?;
    Ok(())
}

/// Load the demo catalog, customers and enquiries. No-op unless both `products` and
/// `customers` are empty (enquiries need customers, so they are covered too), so seeding
/// never collides with real rows. Returns whether seed data was inserted.
pub async fn seed(pool: &SqlitePool) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let (count,): (i64,) =
        crate::db::query_as("SELECT (SELECT COUNT(*) FROM products) + (SELECT COUNT(*) FROM customers)")
            .fetch_one(&mut *tx)
            .await?;
    if count > 0 {
        return Ok(false);
    }
    crate::db::raw_sql(SEED).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn old_database_gets_the_added_columns() {
        let path = std::env::temp_dir().join(format!("quotient-old-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        // Today's schema without the columns added after the first release.
        let old = connect(&url).await.unwrap();
        crate::db::raw_sql(
            "DROP INDEX customers_link_token; DROP INDEX customers_portal_shopper;
             ALTER TABLE customers DROP COLUMN gstin; ALTER TABLE customers DROP COLUMN link_token;
             ALTER TABLE customers DROP COLUMN portal_shopper_id; ALTER TABLE products DROP COLUMN hsn;
             ALTER TABLE enquiries DROP COLUMN replaces_quote_id;
             INSERT INTO customers (name, phone) VALUES ('Old', '+919800000000');",
        )
        .execute(&old)
        .await
        .unwrap();
        drop(old);
        let pool = connect(&url).await.unwrap();
        let (n,): (i64,) = crate::db::query_as(
            "SELECT COUNT(*) FROM pragma_table_info('customers') WHERE name IN ('gstin', 'link_token', 'portal_shopper_id')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(n, 3);
        let (hsn,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM pragma_table_info('products') WHERE name = 'hsn'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(hsn, 1);
        // Running again adds nothing and keeps the data.
        let pool = connect(&url).await.unwrap();
        let (rows,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM customers").fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn schema_applies_twice_and_enforces_constraints() {
        // File DB, not :memory: — each pooled connection would get its own empty memory DB.
        let path = std::env::temp_dir().join(format!("quotient-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        // Idempotent: second run must not fail.
        crate::db::raw_sql(SCHEMA).execute(&pool).await.unwrap();

        let tables: Vec<(String,)> =
            crate::db::query_as("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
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
                "product_images",
                "products",
                "quotes",
                "settings",
                "shop_logo"
            ]
        );

        // Foreign key enforced: enquiry for a missing customer is rejected.
        let fk = crate::db::query("INSERT INTO enquiries (customer_id, raw_text) VALUES (999, 'x')")
            .execute(&pool)
            .await;
        assert!(fk.is_err());

        // CHECK enforced: negative stock is rejected.
        let neg = crate::db::query(
            "INSERT INTO products (name, sku, unit, price_paise, gst_rate_bps, stock_qty, category)
             VALUES ('p', 's', 'pcs', 100, 1800, -1, 'c')",
        )
        .execute(&pool)
        .await;
        assert!(neg.is_err());
    }

    #[tokio::test]
    async fn adds_new_columns_to_an_existing_database() {
        let path = std::env::temp_dir().join(format!("quotient-migrate-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite://{}", path.display());
        {
            let old = crate::db::open(&url).await.unwrap();
            crate::db::raw_sql(
                "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
                 phone TEXT UNIQUE, notes TEXT);
                 INSERT INTO customers (name) VALUES ('Old');
                 CREATE TABLE products (id INTEGER PRIMARY KEY, name TEXT NOT NULL,
                 sku TEXT NOT NULL UNIQUE, unit TEXT NOT NULL, price_paise INTEGER NOT NULL,
                 gst_rate_bps INTEGER NOT NULL, stock_qty INTEGER NOT NULL DEFAULT 0,
                 category TEXT NOT NULL);
                 INSERT INTO products (name, sku, unit, price_paise, gst_rate_bps, category)
                 VALUES ('Old pipe', 'OLD-1', 'pcs', 100, 1800, 'pipes');",
            )
            .execute(&old)
            .await
            .unwrap();
            old.close().await;
        }
        let pool = connect(&url).await.unwrap();
        assert!(customer::set_gstin(&pool, 1, Some("27AAPFU0939F1ZV")).await.unwrap());
        let c = customer::get_customer(&pool, 1).await.unwrap().unwrap();
        assert_eq!(c.gstin.as_deref(), Some("27AAPFU0939F1ZV"));
        // Products from before HSN codes get the column, empty, and keep their data.
        let p = inventory::get_product(&pool, 1).await.unwrap().unwrap();
        assert_eq!((p.sku.as_str(), p.hsn), ("OLD-1", None));
        let patch = inventory::ProductPatch { hsn: Some("3917".into()), ..Default::default() };
        assert_eq!(inventory::update_product(&pool, 1, &patch).await.unwrap().hsn.as_deref(), Some("3917"));
        // Running it again changes nothing.
        migrate(&pool).await.unwrap();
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
                crate::db::query_as::<(i64,)>(sql)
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
        crate::db::query("INSERT INTO customers (id, name, phone) VALUES (1, 'Real', '+919820011001')")
            .execute(&pool)
            .await
            .unwrap();

        assert!(!seed(&pool).await.unwrap());
        let (n,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM customers")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }
}
