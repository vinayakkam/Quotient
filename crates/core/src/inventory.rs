//! Product and stock management for the owner: add products, edit price, unit, category
//! and GST, change GST for a whole category, restock, and correct a stock count.
//! Every change is validated, then written together with an owner audit entry.
//!
//! Quotes keep their own copy of each line's price and GST, so edits here change only
//! quotes drafted afterwards.

use serde::Deserialize;
use serde_json::{Value, json};
use crate::db::{SqliteConnection, SqlitePool};

use crate::DbError;
use crate::audit::{self, Actor};
use crate::catalog::Product;

const MAX_PRICE_PAISE: i64 = 10_000_000_000; // Rs 10 crore per unit
pub(crate) const MAX_QTY: i64 = 1_000_000;

#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    #[error("product {0} not found")]
    NotFound(i64),
    #[error("{0}")]
    Invalid(String),
    #[error("SKU {0} is already used by another product")]
    DuplicateSku(String),
    #[error(transparent)]
    Db(#[from] DbError),
}

fn invalid(msg: impl Into<String>) -> InventoryError {
    InventoryError::Invalid(msg.into())
}

/// A new catalog product. `stock_qty` defaults to 0.
#[derive(Debug, Clone, Deserialize)]
pub struct NewProduct {
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub price_paise: i64,
    pub gst_rate_bps: i64,
    #[serde(default)]
    pub stock_qty: i64,
    pub category: String,
    /// HSN code: 4, 6 or 8 digits. Optional.
    #[serde(default)]
    pub hsn: Option<String>,
}

/// Fields to change; absent ones stay as they are. Stock is changed only through
/// `restock` and `set_stock`, so every stock movement has its own audit entry.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductPatch {
    pub name: Option<String>,
    pub unit: Option<String>,
    pub price_paise: Option<i64>,
    pub gst_rate_bps: Option<i64>,
    pub category: Option<String>,
    /// New HSN code; `""` removes it.
    pub hsn: Option<String>,
}

fn text(field: &str, value: &str, max: usize) -> Result<String, InventoryError> {
    let v = value.trim();
    if v.is_empty() || v.chars().count() > max {
        return Err(invalid(format!("{field} must be 1 to {max} characters")));
    }
    if v.chars().any(char::is_control) {
        return Err(invalid(format!("{field} must not contain control characters")));
    }
    Ok(v.to_owned())
}

fn sku(value: &str) -> Result<String, InventoryError> {
    let v = text("sku", value, 40)?.to_ascii_uppercase();
    if !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(invalid("sku may only use letters, digits, - and _"));
    }
    Ok(v)
}

fn price(p: i64) -> Result<i64, InventoryError> {
    if !(0..=MAX_PRICE_PAISE).contains(&p) {
        return Err(invalid("price_paise must be between 0 and 10,000,000,000"));
    }
    Ok(p)
}

/// GST in basis points (1800 = 18%). Any rate from 0% to 100% is accepted, so a change in
/// the government's slabs needs no code change; the inventory page suggests common ones.
fn gst(bps: i64) -> Result<i64, InventoryError> {
    if !(0..=10_000).contains(&bps) {
        return Err(invalid("gst_rate_bps must be between 0 and 10000 (0% to 100%)"));
    }
    Ok(bps)
}

/// HSN codes are 4, 6 or 8 digits; blank means none.
fn hsn(code: &str) -> Result<Option<String>, InventoryError> {
    let c: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if c.is_empty() {
        return Ok(None);
    }
    if !(matches!(c.len(), 4 | 6 | 8) && c.chars().all(|ch| ch.is_ascii_digit())) {
        return Err(invalid("hsn must be 4, 6 or 8 digits"));
    }
    Ok(Some(c))
}

fn qty(field: &str, q: i64, min: i64) -> Result<i64, InventoryError> {
    if !(min..=MAX_QTY).contains(&q) {
        return Err(invalid(format!("{field} must be between {min} and {MAX_QTY}")));
    }
    Ok(q)
}

/// Products, by category then name. `search` matches name or SKU, `category` is exact.
pub async fn list_products(
    pool: &SqlitePool,
    search: Option<&str>,
    category: Option<&str>,
) -> Result<Vec<Product>, DbError> {
    let like = search.map(str::trim).filter(|s| !s.is_empty()).map(|s| format!("%{s}%"));
    crate::db::query_as(
        "SELECT id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn FROM products
         WHERE (?1 IS NULL OR name LIKE ?1 OR sku LIKE ?1)
           AND (?2 IS NULL OR category = ?2)
         ORDER BY category, name",
    )
    .bind(like)
    .bind(category.map(str::trim).filter(|c| !c.is_empty()))
    .fetch_all(pool)
    .await
}

pub async fn get_product(pool: &SqlitePool, id: i64) -> Result<Option<Product>, DbError> {
    crate::db::query_as(
        "SELECT id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn
         FROM products WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

async fn load(conn: &mut SqliteConnection, id: i64) -> Result<Product, InventoryError> {
    crate::db::query_as(
        "SELECT id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn
         FROM products WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(InventoryError::NotFound(id))
}

fn is_unique_violation(e: &DbError) -> bool {
    matches!(e, DbError::Database(d) if d.is_unique_violation())
}

pub async fn create_product(pool: &SqlitePool, p: &NewProduct) -> Result<Product, InventoryError> {
    let name = text("name", &p.name, 120)?;
    let sku = sku(&p.sku)?;
    let unit = text("unit", &p.unit, 16)?;
    let category = text("category", &p.category, 40)?.to_lowercase();
    let (price, gst, stock) = (price(p.price_paise)?, gst(p.gst_rate_bps)?, qty("stock_qty", p.stock_qty, 0)?);
    let hsn = p.hsn.as_deref().map(hsn).transpose()?.flatten();

    let mut tx = pool.begin().await?;
    let product: Product = crate::db::query_as(
        "INSERT INTO products (name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         RETURNING id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn",
    )
    .bind(&name)
    .bind(&sku)
    .bind(&unit)
    .bind(price)
    .bind(gst)
    .bind(stock)
    .bind(&category)
    .bind(&hsn)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| if is_unique_violation(&e) { InventoryError::DuplicateSku(sku.clone()) } else { e.into() })?;
    audit::record(&mut *tx, Actor::Owner, "product.created", &json!({ "product": product })).await?;
    tx.commit().await?;
    Ok(product)
}

/// Change name, unit, price, GST or category. The audit entry lists each changed field
/// with its old and new value.
pub async fn update_product(
    pool: &SqlitePool,
    id: i64,
    patch: &ProductPatch,
) -> Result<Product, InventoryError> {
    let name = patch.name.as_deref().map(|v| text("name", v, 120)).transpose()?;
    let unit = patch.unit.as_deref().map(|v| text("unit", v, 16)).transpose()?;
    let category = patch
        .category
        .as_deref()
        .map(|v| text("category", v, 40).map(|c| c.to_lowercase()))
        .transpose()?;
    let new_price = patch.price_paise.map(price).transpose()?;
    let new_gst = patch.gst_rate_bps.map(gst).transpose()?;
    // Some(None) clears the HSN code, None leaves it.
    let new_hsn = patch.hsn.as_deref().map(hsn).transpose()?;

    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let before = load(&mut tx, id).await?;
    let after: Product = crate::db::query_as(
        "UPDATE products SET name = COALESCE(?, name), unit = COALESCE(?, unit),
                price_paise = COALESCE(?, price_paise), gst_rate_bps = COALESCE(?, gst_rate_bps),
                category = COALESCE(?, category),
                hsn = CASE WHEN ? THEN ? ELSE hsn END
         WHERE id = ?
         RETURNING id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn",
    )
    .bind(name)
    .bind(unit)
    .bind(new_price)
    .bind(new_gst)
    .bind(category)
    .bind(new_hsn.is_some())
    .bind(new_hsn.flatten())
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;

    let mut changes = serde_json::Map::new();
    let (b, a) = (json!(before), json!(after));
    for field in ["name", "unit", "price_paise", "gst_rate_bps", "category", "hsn"] {
        if b[field] != a[field] {
            changes.insert(field.into(), json!({ "from": b[field], "to": a[field] }));
        }
    }
    if !changes.is_empty() {
        let details = json!({ "product_id": id, "sku": after.sku, "changes": Value::Object(changes) });
        audit::record(&mut *tx, Actor::Owner, "product.updated", &details).await?;
    }
    tx.commit().await?;
    Ok(after)
}

/// Set GST for every product in a category (a slab change usually applies to a whole
/// category). Returns how many products changed.
pub async fn set_category_gst(
    pool: &SqlitePool,
    category: &str,
    gst_rate_bps: i64,
) -> Result<u64, InventoryError> {
    let category = text("category", category, 40)?.to_lowercase();
    let bps = gst(gst_rate_bps)?;
    let mut tx = pool.begin().await?;
    let changed = crate::db::query(
        "UPDATE products SET gst_rate_bps = ? WHERE category = ? AND gst_rate_bps != ?",
    )
    .bind(bps)
    .bind(&category)
    .bind(bps)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let (exists,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM products WHERE category = ?")
        .bind(&category)
        .fetch_one(&mut *tx)
        .await?;
    if exists == 0 {
        return Err(invalid(format!("no products in category {category}")));
    }
    if changed > 0 {
        let details = json!({ "category": category, "gst_rate_bps": bps, "products": changed });
        audit::record(&mut *tx, Actor::Owner, "product.gst_set", &details).await?;
    }
    tx.commit().await?;
    Ok(changed)
}

/// Goods arrived: add `qty` (at least 1) to stock.
pub async fn restock(
    pool: &SqlitePool,
    id: i64,
    add: i64,
    note: Option<&str>,
) -> Result<Product, InventoryError> {
    let add = qty("qty", add, 1)?;
    let note = note.map(|n| text("note", n, 200)).transpose()?;
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let before = load(&mut tx, id).await?;
    if before.stock_qty + add > MAX_QTY {
        return Err(invalid(format!("stock would exceed {MAX_QTY}")));
    }
    let after = set_qty(&mut tx, id, before.stock_qty + add).await?;
    let details = json!({
        "product_id": id, "sku": after.sku, "added": add,
        "from": before.stock_qty, "to": after.stock_qty, "note": note,
    });
    audit::record(&mut *tx, Actor::Owner, "product.restocked", &details).await?;
    tx.commit().await?;
    Ok(after)
}

/// Correct the stock count after a physical count, damage or loss. Needs a reason.
pub async fn set_stock(
    pool: &SqlitePool,
    id: i64,
    stock_qty: i64,
    reason: &str,
) -> Result<Product, InventoryError> {
    let stock_qty = qty("stock_qty", stock_qty, 0)?;
    let reason = text("reason", reason, 200)?;
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let before = load(&mut tx, id).await?;
    let after = set_qty(&mut tx, id, stock_qty).await?;
    if before.stock_qty != after.stock_qty {
        let details = json!({
            "product_id": id, "sku": after.sku,
            "from": before.stock_qty, "to": after.stock_qty, "reason": reason,
        });
        audit::record(&mut *tx, Actor::Owner, "product.stock_set", &details).await?;
    }
    tx.commit().await?;
    Ok(after)
}

async fn set_qty(conn: &mut SqliteConnection, id: i64, qty: i64) -> Result<Product, InventoryError> {
    Ok(crate::db::query_as(
        "UPDATE products SET stock_qty = ? WHERE id = ?
         RETURNING id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn",
    )
    .bind(qty)
    .bind(id)
    .fetch_one(&mut *conn)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-inv-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    fn tap() -> NewProduct {
        NewProduct {
            name: "Bib Tap 1/2 inch, brass".into(),
            sku: "fit-tap-050".into(),
            unit: "pcs".into(),
            price_paise: 35_000,
            gst_rate_bps: 1800,
            stock_qty: 12,
            category: "Fittings".into(),
            hsn: Some("8481 80".into()),
        }
    }

    async fn last_action(pool: &SqlitePool) -> (String, Value) {
        let e = audit::list(pool, 1).await.unwrap().remove(0);
        (e.action, e.details)
    }

    #[tokio::test]
    async fn create_list_and_duplicate_sku() {
        let pool = db("create").await;
        let p = create_product(&pool, &tap()).await.unwrap();
        assert_eq!((p.sku.as_str(), p.category.as_str(), p.stock_qty), ("FIT-TAP-050", "fittings", 12));
        assert_eq!(p.hsn.as_deref(), Some("848180"), "spaces dropped");
        assert_eq!(last_action(&pool).await.0, "product.created");
        let found = list_products(&pool, Some("bib tap"), None).await.unwrap();
        assert_eq!(found.iter().map(|p| p.id).collect::<Vec<_>>(), [p.id]);
        assert_eq!(list_products(&pool, None, Some("fittings")).await.unwrap().len(), 6);
        assert_eq!(list_products(&pool, None, None).await.unwrap().len(), 31);
        assert!(matches!(create_product(&pool, &tap()).await, Err(InventoryError::DuplicateSku(s)) if s == "FIT-TAP-050"));
    }

    #[tokio::test]
    async fn create_rejects_bad_input() {
        let pool = db("bad").await;
        for bad in [
            NewProduct { name: " ".into(), ..tap() },
            NewProduct { sku: "has space".into(), ..tap() },
            NewProduct { price_paise: -1, ..tap() },
            NewProduct { gst_rate_bps: 10_001, ..tap() },
            NewProduct { stock_qty: -5, ..tap() },
            NewProduct { unit: "x".repeat(17), ..tap() },
            NewProduct { hsn: Some("12345".into()), ..tap() },
            NewProduct { hsn: Some("39AB".into()), ..tap() },
        ] {
            assert!(matches!(create_product(&pool, &bad).await, Err(InventoryError::Invalid(_))), "{bad:?}");
        }
        assert_eq!(list_products(&pool, None, None).await.unwrap().len(), 30, "nothing written");
    }

    #[tokio::test]
    async fn update_logs_only_changed_fields() {
        let pool = db("update").await;
        // Seed product 1: PVC pipe, Rs 180, 18%.
        let patch = ProductPatch { price_paise: Some(19_500), gst_rate_bps: Some(1200), unit: Some("pcs".into()), ..Default::default() };
        let p = update_product(&pool, 1, &patch).await.unwrap();
        assert_eq!((p.price_paise, p.gst_rate_bps, p.stock_qty), (19_500, 1200, 120));
        let (action, d) = last_action(&pool).await;
        assert_eq!(action, "product.updated");
        assert_eq!(d["changes"], json!({
            "price_paise": { "from": 18_000, "to": 19_500 },
            "gst_rate_bps": { "from": 1800, "to": 1200 },
        }));
        assert!(matches!(update_product(&pool, 999, &patch).await, Err(InventoryError::NotFound(999))));

        // HSN: seed has 3917; set, keep when absent, clear with "".
        assert_eq!(get_product(&pool, 1).await.unwrap().unwrap().hsn.as_deref(), Some("3917"));
        let set = ProductPatch { hsn: Some("39172310".into()), ..Default::default() };
        assert_eq!(update_product(&pool, 1, &set).await.unwrap().hsn.as_deref(), Some("39172310"));
        let other = ProductPatch { name: Some("PVC Pipe 1/2 inch".into()), ..Default::default() };
        assert_eq!(update_product(&pool, 1, &other).await.unwrap().hsn.as_deref(), Some("39172310"));
        let clear = ProductPatch { hsn: Some(String::new()), ..Default::default() };
        assert_eq!(update_product(&pool, 1, &clear).await.unwrap().hsn, None);
        let bad_hsn = ProductPatch { hsn: Some("1".into()), ..Default::default() };
        assert!(matches!(update_product(&pool, 1, &bad_hsn).await, Err(InventoryError::Invalid(_))));
        let bad = ProductPatch { gst_rate_bps: Some(-1), ..Default::default() };
        assert!(matches!(update_product(&pool, 1, &bad).await, Err(InventoryError::Invalid(_))));
    }

    #[tokio::test]
    async fn category_gst_restock_and_stock_count() {
        let pool = db("stock").await;
        // Seed: 4 paint products at 18%.
        assert_eq!(set_category_gst(&pool, "Paint", 2800).await.unwrap(), 4);
        assert_eq!(set_category_gst(&pool, "paint", 2800).await.unwrap(), 0, "already set");
        assert!(matches!(set_category_gst(&pool, "toys", 500).await, Err(InventoryError::Invalid(_))));
        assert_eq!(get_product(&pool, 21).await.unwrap().unwrap().gst_rate_bps, 2800);

        // Product 25 (PPC cement) is out of stock in the seed.
        let p = restock(&pool, 25, 100, Some("truck from supplier")).await.unwrap();
        assert_eq!(p.stock_qty, 100);
        let (action, d) = last_action(&pool).await;
        assert_eq!((action.as_str(), d["from"].clone(), d["to"].clone()), ("product.restocked", json!(0), json!(100)));
        assert!(matches!(restock(&pool, 25, 0, None).await, Err(InventoryError::Invalid(_))));

        let p = set_stock(&pool, 25, 97, "3 bags damaged").await.unwrap();
        assert_eq!(p.stock_qty, 97);
        assert_eq!(last_action(&pool).await.0, "product.stock_set");
        assert!(matches!(set_stock(&pool, 25, 90, " ").await, Err(InventoryError::Invalid(_))), "reason required");
        assert!(matches!(set_stock(&pool, 25, -1, "x").await, Err(InventoryError::Invalid(_))));
    }
}
