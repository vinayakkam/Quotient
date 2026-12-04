//! Read-only view of the database for the owner's database page: which tables exist, how
//! many rows they hold, and a page of rows from one of them.
//!
//! Only the tables in `TABLES` can be read, and nothing here writes. `settings` is left
//! out because it holds the Groq key and the Twilio token. Changes go through the
//! validated, audited endpoints (products, approvals, orders), never through this view.

use serde::Serialize;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Column, Row, TypeInfo, ValueRef, sqlite::{SqlitePool, SqliteRow}};

use crate::DbError;

/// Readable tables. Table names are only ever taken from this list, which is what makes
/// the formatted SQL below safe.
pub const TABLES: [&str; 10] = [
    "products",
    "customers",
    "enquiries",
    "quotes",
    "orders",
    "approvals",
    "followups",
    "chat_messages",
    "audit_log",
    "settings_redacted",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TableInfo {
    pub name: &'static str,
    pub rows: i64,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page {
    pub table: &'static str,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// Rows matching the search, before `limit` and `offset`.
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
}

fn known(table: &str) -> Option<&'static str> {
    TABLES.iter().copied().find(|t| *t == table)
}

/// `settings_redacted` shows which settings are saved and when, never their values.
fn source(table: &'static str) -> &'static str {
    match table {
        "settings_redacted" => "(SELECT key, '(hidden)' AS value, updated_at FROM settings)",
        t => t,
    }
}

async fn columns(pool: &SqlitePool, table: &'static str) -> Result<Vec<String>, DbError> {
    let row = sqlx::query(AssertSqlSafe(format!("SELECT * FROM {} LIMIT 0", source(table))))
        .fetch_optional(pool)
        .await?;
    if let Some(r) = row {
        return Ok(r.columns().iter().map(|c| c.name().to_owned()).collect());
    }
    // No rows: ask SQLite for the declared columns instead.
    let base = if table == "settings_redacted" { "settings" } else { table };
    let cols: Vec<(String,)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT name FROM pragma_table_info('{base}') ORDER BY cid"
    )))
    .fetch_all(pool)
    .await?;
    let mut names: Vec<String> = cols.into_iter().map(|(n,)| n).collect();
    if table == "settings_redacted" {
        names.retain(|n| n != "value");
        names.insert(1, "value".into());
    }
    Ok(names)
}

/// Every readable table with its row count and columns.
pub async fn tables(pool: &SqlitePool) -> Result<Vec<TableInfo>, DbError> {
    let mut out = Vec::with_capacity(TABLES.len());
    for name in TABLES {
        let (rows,): (i64,) =
            sqlx::query_as(AssertSqlSafe(format!("SELECT COUNT(*) FROM {}", source(name))))
                .fetch_one(pool)
                .await?;
        out.push(TableInfo { name, rows, columns: columns(pool, name).await? });
    }
    Ok(out)
}

/// One page of `table`, newest first, optionally only rows where any column contains
/// `search`. `None` for an unknown table.
pub async fn rows(
    pool: &SqlitePool,
    table: &str,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Option<Page>, DbError> {
    let Some(table) = known(table) else {
        return Ok(None);
    };
    let (limit, offset) = (limit.clamp(1, 500), offset.max(0));
    let cols = columns(pool, table).await?;
    // Every column cast to text and joined, so one LIKE searches the whole row. Column
    // names come from SQLite itself, quoted as identifiers.
    let haystack = cols
        .iter()
        .map(|c| format!("COALESCE(CAST(\"{}\" AS TEXT), '')", c.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" || ' ' || ");
    let like = search.map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("%{s}%"));
    let filter = format!("WHERE (?1 IS NULL OR ({haystack}) LIKE ?1)");
    let order = if cols.iter().any(|c| c == "id") { "ORDER BY id DESC" } else { "" };

    let (total,): (i64,) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM {} {filter}",
        source(table)
    )))
    .bind(&like)
    .fetch_one(pool)
    .await?;
    let found: Vec<SqliteRow> = sqlx::query(AssertSqlSafe(format!(
        "SELECT * FROM {} {filter} {order} LIMIT ?2 OFFSET ?3",
        source(table)
    )))
    .bind(&like)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let rows = found.iter().map(|r| (0..r.len()).map(|i| cell(r, i)).collect()).collect();
    Ok(Some(Page { table, columns: cols, rows, total, limit, offset }))
}

/// A SQLite value as JSON: integers and reals as numbers, text as strings, NULL as null.
fn cell(row: &SqliteRow, i: usize) -> Value {
    let Ok(raw) = row.try_get_raw(i) else { return Value::Null };
    if raw.is_null() {
        return Value::Null;
    }
    match raw.type_info().name() {
        "INTEGER" => row.try_get::<i64, _>(i).map(Value::from).unwrap_or(Value::Null),
        "REAL" => row.try_get::<f64, _>(i).map(Value::from).unwrap_or(Value::Null),
        "BLOB" => Value::from("(binary)"),
        _ => row.try_get::<String, _>(i).map(Value::from).unwrap_or(Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed, settings};

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-dbview-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn lists_tables_with_counts_and_columns() {
        let pool = db("tables").await;
        let t = tables(&pool).await.unwrap();
        let products = t.iter().find(|t| t.name == "products").unwrap();
        assert_eq!(products.rows, 30);
        assert_eq!(products.columns[..3], ["id", "name", "sku"]);
        // Empty table still reports its columns.
        let orders = t.iter().find(|t| t.name == "orders").unwrap();
        assert_eq!((orders.rows, orders.columns.contains(&"payment_status".to_owned())), (0, true));
        assert!(t.iter().all(|t| t.name != "settings"));
    }

    #[tokio::test]
    async fn pages_search_types_and_unknown_tables() {
        let pool = db("rows").await;
        let page = rows(&pool, "products", None, 5, 0).await.unwrap().unwrap();
        assert_eq!((page.total, page.rows.len()), (30, 5));
        assert_eq!(page.rows[0][0], Value::from(30), "newest first");
        let price = page.columns.iter().position(|c| c == "price_paise").unwrap();
        assert!(page.rows[0][price].is_i64());

        let hits = rows(&pool, "products", Some("cement"), 50, 0).await.unwrap().unwrap();
        assert_eq!(hits.total, 3, "OPC, PPC and PVC solvent cement");
        let next = rows(&pool, "products", None, 5, 25).await.unwrap().unwrap();
        assert_eq!((next.rows.len(), next.rows[0][0].clone()), (5, Value::from(5)));

        // Only listed tables; a name that is not a table name is never put into SQL.
        assert!(rows(&pool, "settings", None, 5, 0).await.unwrap().is_none());
        assert!(rows(&pool, "products; DROP TABLE products", None, 5, 0).await.unwrap().is_none());
        assert_eq!(rows(&pool, "products", None, 1, 0).await.unwrap().unwrap().total, 30);
    }

    #[tokio::test]
    async fn settings_values_are_never_shown() {
        let pool = db("secret").await;
        settings::set_setting(&pool, settings::GROQ_API_KEY, Some("gsk_supersecret")).await.unwrap();
        let page = rows(&pool, "settings_redacted", None, 50, 0).await.unwrap().unwrap();
        assert_eq!(page.columns, ["key", "value", "updated_at"]);
        assert_eq!(page.rows[0][..2], [Value::from("groq_api_key"), Value::from("(hidden)")]);
        assert!(!serde_json::to_string(&page).unwrap().contains("supersecret"));
        assert!(rows(&pool, "settings_redacted", Some("supersecret"), 50, 0).await.unwrap().unwrap().rows.is_empty(), "values are not searchable");
    }
}
