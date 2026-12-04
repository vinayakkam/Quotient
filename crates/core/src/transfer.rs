//! Quick import and export of a shop's catalogue and customers as JSON (P1/T41).
//!
//! The file uses shop words, not database units: prices in rupees, GST in percent.
//!
//! ```json
//! {
//!   "products": [
//!     { "name": "PVC Pipe 1/2 inch, 3 m", "sku": "PIP-PVC-050", "unit": "pcs",
//!       "price": 180, "gst": 18, "stock": 120, "category": "pipes", "hsn": "3917" }
//!   ],
//!   "customers": [
//!     { "name": "Ramesh Patil", "phone": "+919820011001", "gstin": "27ABCDE1234F1Z0" }
//!   ]
//! }
//! ```
//!
//! Import adds new rows and updates existing ones: a product with a known SKU is updated
//! (stock set to the file's number, with an audit entry), a customer with a known phone
//! keeps its record (GSTIN updated). Each row is reported on its own; one bad row does
//! not stop the others. Export writes the same shape, so a file can round-trip.

use serde::{Deserialize, Serialize};
use crate::db::SqlitePool;

use crate::DbError;
use crate::{customer, gstin, inventory};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ImportFile {
    pub products: Vec<ImportProduct>,
    pub customers: Vec<ImportCustomer>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportProduct {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sku: Option<String>,
    #[serde(default = "default_unit")]
    pub unit: String,
    /// Rupees per unit, before GST.
    pub price: f64,
    /// Percent: 0, 5, 12, 18 or 28 (any value the catalogue accepts).
    #[serde(default = "default_gst")]
    pub gst: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock: Option<i64>,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsn: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportCustomer {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gstin: Option<String>,
}

fn default_unit() -> String {
    "pcs".into()
}
fn default_gst() -> f64 {
    18.0
}
fn default_category() -> String {
    "general".into()
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Created,
    Updated,
    Unchanged,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct RowResult {
    /// 1-based position in its list.
    pub row: usize,
    pub name: String,
    pub action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sku: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub products: Vec<RowResult>,
    pub customers: Vec<RowResult>,
}

impl Report {
    pub fn count(&self, action: &Action) -> usize {
        self.products.iter().chain(&self.customers).filter(|r| &r.action == action).count()
    }
}

/// Most rows per import, so one request cannot run for minutes.
pub const MAX_ROWS: usize = 2000;

/// A readable SKU from category and name: PIP-PVC-PIPE-1-2-INCH.
pub fn make_sku(category: &str, name: &str) -> String {
    let words = |t: &str| -> Vec<String> {
        t.to_ascii_uppercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let prefix: String = words(category).first().map_or("ITM".into(), |w| w.chars().take(3).collect());
    let mut sku = std::iter::once(prefix).chain(words(name)).collect::<Vec<_>>().join("-");
    sku.truncate(40);
    sku.trim_end_matches('-').to_owned()
}

fn paise(rupees: f64) -> Result<i64, String> {
    if !rupees.is_finite() || rupees < 0.0 || rupees > 1e9 {
        return Err(format!("price {rupees} is not a valid amount in rupees"));
    }
    Ok((rupees * 100.0).round() as i64)
}

fn bps(percent: f64) -> Result<i64, String> {
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return Err(format!("gst {percent} is not a percentage"));
    }
    Ok((percent * 100.0).round() as i64)
}

/// The SKU for a row that has none: made from category and name, then `-2`, `-3`... when
/// that SKU already belongs to a product with another name. Cut to 40 characters, long
/// names can share a SKU ("... White 20 litre" and "... White 10 litre"), and names
/// with no ASCII letters make none at all; without this the second row would overwrite
/// the first product. The same name finds its own product again, so re-importing a file
/// updates instead of adding copies.
async fn free_sku(pool: &SqlitePool, category: &str, name: &str) -> Result<String, String> {
    let base = make_sku(category, name);
    let wanted = name.trim().to_lowercase();
    for n in 1..=1000 {
        let candidate = if n == 1 {
            base.clone()
        } else {
            let suffix = format!("-{n}");
            let mut stem = base.clone();
            stem.truncate(40 - suffix.len());
            format!("{}{suffix}", stem.trim_end_matches('-'))
        };
        let owner: Option<(String,)> = crate::db::query_as("SELECT name FROM products WHERE sku = ?")
            .bind(&candidate)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;
        match owner {
            None => return Ok(candidate),
            Some((existing,)) if existing.trim().to_lowercase() == wanted => return Ok(candidate),
            Some(_) => continue,
        }
    }
    Err(format!("no free SKU for `{name}`; give it a sku"))
}

async fn import_product(pool: &SqlitePool, p: &ImportProduct) -> Result<(Action, String), String> {
    let sku = match p.sku.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(given) => given.to_ascii_uppercase(),
        None => free_sku(pool, &p.category, &p.name).await?,
    };
    let price_paise = paise(p.price)?;
    let gst_rate_bps = bps(p.gst)?;
    // Checked before any write: an update must not land when the stock count then fails.
    if let Some(n) = p.stock
        && !(0..=inventory::MAX_QTY).contains(&n)
    {
        return Err(format!("stock must be between 0 and {}", inventory::MAX_QTY));
    }
    let existing: Option<(i64, i64)> = crate::db::query_as("SELECT id, stock_qty FROM products WHERE sku = ?")
        .bind(&sku)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
    match existing {
        None => {
            let new = inventory::NewProduct {
                name: p.name.clone(),
                sku: sku.clone(),
                unit: p.unit.clone(),
                price_paise,
                gst_rate_bps,
                stock_qty: p.stock.unwrap_or(0),
                category: p.category.clone(),
                hsn: p.hsn.clone().filter(|h| !h.trim().is_empty()),
            };
            let created = inventory::create_product(pool, &new).await.map_err(|e| e.to_string())?;
            Ok((Action::Created, created.sku))
        }
        Some((id, stock)) => {
            let before = inventory::get_product(pool, id).await.map_err(|e| e.to_string())?;
            let patch = inventory::ProductPatch {
                name: Some(p.name.clone()),
                unit: Some(p.unit.clone()),
                price_paise: Some(price_paise),
                gst_rate_bps: Some(gst_rate_bps),
                category: Some(p.category.clone()),
                hsn: p.hsn.clone(),
            };
            let after = inventory::update_product(pool, id, &patch).await.map_err(|e| e.to_string())?;
            let mut changed = before.as_ref() != Some(&after);
            if let Some(n) = p.stock
                && n != stock
            {
                inventory::set_stock(pool, id, n, "JSON import").await.map_err(|e| e.to_string())?;
                changed = true;
            }
            Ok((if changed { Action::Updated } else { Action::Unchanged }, sku))
        }
    }
}

async fn import_customer(pool: &SqlitePool, c: &ImportCustomer) -> Result<Action, String> {
    let name = c.name.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err("name must be 1 to 120 characters".into());
    }
    let gstin = match c.gstin.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => Some(gstin::normalize(g).ok_or_else(|| format!("`{g}` is not a valid GSTIN"))?),
        None => None,
    };
    let (customer, created) = match c.phone.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        Some(phone) => customer::find_or_create_by_phone(pool, phone, Some(name))
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("`{phone}` is not a phone number"))?,
        None => {
            // No phone: match by exact name, so importing the same file twice adds nobody.
            let found: Option<(i64,)> = crate::db::query_as("SELECT id FROM customers WHERE name = ? AND phone IS NULL")
                .bind(name)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?;
            let id = match found {
                Some((id,)) => id,
                None => {
                    let (id,): (i64,) = crate::db::query_as("INSERT INTO customers (name, notes) VALUES (?, 'Imported') RETURNING id")
                        .bind(name)
                        .fetch_one(pool)
                        .await
                        .map_err(|e| e.to_string())?;
                    return finish_customer(pool, id, gstin.as_deref(), true).await;
                }
            };
            let c = customer::get_customer(pool, id).await.map_err(|e| e.to_string())?.ok_or("customer vanished")?;
            (c, false)
        }
    };
    finish_customer(pool, customer.id, gstin.as_deref().or(customer.gstin.as_deref()), created)
        .await
        .map(|a| if !created && gstin.is_some() && customer.gstin != gstin { Action::Updated } else { a })
}

async fn finish_customer(pool: &SqlitePool, id: i64, gstin: Option<&str>, created: bool) -> Result<Action, String> {
    if gstin.is_some() {
        customer::set_gstin(pool, id, gstin).await.map_err(|e| e.to_string())?;
    }
    Ok(if created { Action::Created } else { Action::Unchanged })
}

/// Import everything in the file. Errors are per row.
pub async fn import(pool: &SqlitePool, file: &ImportFile) -> Result<Report, String> {
    if file.products.len() + file.customers.len() > MAX_ROWS {
        return Err(format!("at most {MAX_ROWS} rows per import; split the file"));
    }
    let mut report = Report::default();
    for (i, p) in file.products.iter().enumerate() {
        report.products.push(match import_product(pool, p).await {
            Ok((action, sku)) => RowResult { row: i + 1, name: p.name.clone(), action, sku: Some(sku), error: None },
            Err(e) => RowResult { row: i + 1, name: p.name.clone(), action: Action::Failed, sku: p.sku.clone(), error: Some(e) },
        });
    }
    for (i, c) in file.customers.iter().enumerate() {
        report.customers.push(match import_customer(pool, c).await {
            Ok(action) => RowResult { row: i + 1, name: c.name.clone(), action, sku: None, error: None },
            Err(e) => RowResult { row: i + 1, name: c.name.clone(), action: Action::Failed, sku: None, error: Some(e) },
        });
    }
    Ok(report)
}

/// The shop's catalogue and customers in the import format.
pub async fn export(pool: &SqlitePool) -> Result<ImportFile, DbError> {
    let products = inventory::list_products(pool, None, None)
        .await?
        .into_iter()
        .map(|p| ImportProduct {
            name: p.name,
            sku: Some(p.sku),
            unit: p.unit,
            price: p.price_paise as f64 / 100.0,
            gst: p.gst_rate_bps as f64 / 100.0,
            stock: Some(p.stock_qty),
            category: p.category,
            hsn: p.hsn,
        })
        .collect();
    let customers = customer::list_customers(pool)
        .await?
        .into_iter()
        .map(|c| ImportCustomer { name: c.name, phone: c.phone, gstin: c.gstin })
        .collect();
    Ok(ImportFile { products, customers })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};
    use serde_json::json;

    async fn pool(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-transfer-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn import_creates_updates_and_reports_bad_rows() {
        let db = pool("import").await;
        let file: ImportFile = serde_json::from_value(json!({
            "products": [
                { "name": "Ball Valve 1 inch", "price": 245.5, "gst": 18, "stock": 40, "category": "fittings" },
                { "name": "PVC Pipe 1/2 inch, 3 m, white", "sku": "PIP-PVC-050", "price": 190, "stock": 99, "category": "pipes" },
                { "name": "", "price": 10 },
                { "name": "Bad price", "price": -5 }
            ],
            "customers": [
                { "name": "New Builder", "phone": "+91 90000 12345", "gstin": "29PQRST5678K1ZY" },
                { "name": "Walk-in Ravi" },
                { "name": "Bad GSTIN", "gstin": "27ABCDE1234F1Z1" }
            ]
        }))
        .unwrap();
        let r = import(&db, &file).await.unwrap();
        assert_eq!(r.products[0].action, Action::Created);
        assert_eq!(r.products[0].sku.as_deref(), Some("FIT-BALL-VALVE-1-INCH"));
        assert_eq!(r.products[2].action, Action::Failed);
        assert_eq!(r.products[3].action, Action::Failed);
        assert_eq!(r.customers[0].action, Action::Created);
        assert_eq!(r.customers[1].action, Action::Created);
        assert!(r.customers[2].error.as_deref().unwrap().contains("not a valid GSTIN"));

        // Importing the same file again adds nothing new.
        let again = import(&db, &file).await.unwrap();
        assert_eq!(again.count(&Action::Created), 0, "{again:?}");
        assert_eq!(again.products[0].action, Action::Unchanged);
    }

    #[tokio::test]
    async fn export_round_trips() {
        let db = pool("export").await;
        let file = export(&db).await.unwrap();
        assert_eq!((file.products.len(), file.customers.len()), (30, 10));
        let text = serde_json::to_string(&file).unwrap();
        let back: ImportFile = serde_json::from_str(&text).unwrap();
        let r = import(&db, &back).await.unwrap();
        assert_eq!(r.count(&Action::Failed), 0, "{r:?}");
        assert_eq!(r.count(&Action::Created), 0);
    }

    #[test]
    fn sku_from_name() {
        assert_eq!(make_sku("pipes", "PVC Pipe 3 inch, 3 m, white"), "PIP-PVC-PIPE-3-INCH-3-M-WHITE");
        assert_eq!(make_sku("", "Tap"), "ITM-TAP");
        assert!(make_sku("x", &"long word ".repeat(20)).len() <= 40);
    }

    #[tokio::test]
    async fn generated_skus_never_overwrite_a_different_product() {
        let db = pool("collide").await;
        let file: ImportFile = serde_json::from_value(json!({
            "products": [
                // Same first 40 characters of SKU: only the pack size differs at the end.
                { "name": "Asian Paints Apex Exterior Emulsion White 20 litre", "price": 5000, "category": "paint" },
                { "name": "Asian Paints Apex Exterior Emulsion White 10 litre", "price": 2600, "category": "paint" },
                // Names with no ASCII letters make no words for the SKU.
                { "name": "सीमेंट", "price": 400, "category": "building" },
                { "name": "रेत", "price": 50, "category": "building" }
            ]
        }))
        .unwrap();
        let r = import(&db, &file).await.unwrap();
        assert_eq!(r.count(&Action::Created), 4, "{r:?}");
        let skus: std::collections::HashSet<_> = r.products.iter().map(|p| p.sku.clone().unwrap()).collect();
        assert_eq!(skus.len(), 4, "{skus:?}");
        // The same file again finds each product again instead of adding copies.
        let again = import(&db, &file).await.unwrap();
        assert_eq!((again.count(&Action::Created), again.count(&Action::Unchanged)), (0, 4), "{again:?}");
    }

    #[tokio::test]
    async fn a_failed_row_changes_nothing() {
        let db = pool("atomic-row").await;
        let before = inventory::get_product(&db, 1).await.unwrap().unwrap();
        let file: ImportFile = serde_json::from_value(json!({
            "products": [{ "name": "Renamed", "sku": before.sku, "price": 1, "stock": -3, "category": "pipes" }]
        }))
        .unwrap();
        let r = import(&db, &file).await.unwrap();
        assert_eq!(r.products[0].action, Action::Failed);
        assert_eq!(inventory::get_product(&db, 1).await.unwrap().unwrap(), before);
    }
}
