//! Catalog lookups behind the agent tools `check_stock`, `get_price` and `find_substitute`.
//! Unknown product ids are `Ok(None)` / empty, not errors, so the agent can tell the
//! customer instead of failing the run.

use serde::Serialize;
use crate::db::SqlitePool;

use crate::DbError;

/// Max candidates `find_substitute` returns; the agent picks one and the owner approves it.
const SUBSTITUTE_LIMIT: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Product {
    pub id: i64,
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub price_paise: i64,
    pub gst_rate_bps: i64,
    pub stock_qty: i64,
    pub category: String,
    /// HSN code for the GST invoice, if set.
    pub hsn: Option<String>,
}

/// Catalog price for one unit. Discounts are not in the catalog: any discount is an owner
/// decision made through the approval queue (docs/plan.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Price {
    pub unit_price_paise: i64,
    pub gst_rate_bps: i64,
}

/// Current available quantity, or `None` if the product does not exist.
pub async fn check_stock(pool: &SqlitePool, product_id: i64) -> Result<Option<i64>, DbError> {
    let row: Option<(i64,)> = crate::db::query_as("SELECT stock_qty FROM products WHERE id = ?")
        .bind(product_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(qty,)| qty))
}

/// Unit price and GST rate, or `None` if the product does not exist.
pub async fn get_price(pool: &SqlitePool, product_id: i64) -> Result<Option<Price>, DbError> {
    crate::db::query_as(
        "SELECT price_paise AS unit_price_paise, gst_rate_bps FROM products WHERE id = ?",
    )
    .bind(product_id)
    .fetch_optional(pool)
    .await
}

/// Up to 3 other products in the same category with at least `qty` in stock, closest in
/// price first. Empty if the product does not exist or nothing similar is in stock.
pub async fn find_substitute(
    pool: &SqlitePool,
    product_id: i64,
    qty: i64,
) -> Result<Vec<Product>, DbError> {
    crate::db::query_as(
        "SELECT p.id, p.name, p.sku, p.unit, p.price_paise, p.gst_rate_bps, p.stock_qty, p.category, p.hsn
         FROM products p
         JOIN products orig ON orig.id = ?1
         WHERE p.category = orig.category AND p.id != orig.id AND p.stock_qty >= ?2
         ORDER BY ABS(p.price_paise - orig.price_paise), p.id
         LIMIT ?3",
    )
    .bind(product_id)
    .bind(qty)
    .bind(SUBSTITUTE_LIMIT)
    .fetch_all(pool)
    .await
}

/// Products whose name, SKU or category contain words from `query`, best match first.
/// Lets the agent turn "PVC pipe 1/2 inch" into a product id. Empty if nothing matches.
// shortcut: scores the whole catalog in memory; fine for a few thousand products, move to FTS5 beyond that.
pub async fn search_products(
    pool: &SqlitePool,
    query: &str,
    limit: usize,
) -> Result<Vec<Product>, DbError> {
    let words: Vec<String> = query
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_owned())
        .filter(|w| !w.is_empty())
        .collect();
    let all: Vec<Product> = crate::db::query_as(
        "SELECT id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category, hsn FROM products",
    )
    .fetch_all(pool)
    .await?;
    let mut scored: Vec<(usize, Product)> = all
        .into_iter()
        .map(|p| {
            let hay = format!("{} {} {}", p.name, p.sku, p.category).to_lowercase();
            (words.iter().filter(|w| hay.contains(w.as_str())).count(), p)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    Ok(scored.into_iter().take(limit).map(|(_, p)| p).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

    async fn seeded(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn stock_and_price_for_known_and_unknown_products() {
        let pool = seeded("catalog-stock").await;
        // Seed: 1 = PVC Pipe 1/2 inch, 120 in stock, Rs 180.00 at 18% GST; 3 = out of stock.
        assert_eq!(check_stock(&pool, 1).await.unwrap(), Some(120));
        assert_eq!(check_stock(&pool, 3).await.unwrap(), Some(0));
        assert_eq!(check_stock(&pool, 999).await.unwrap(), None);

        assert_eq!(
            get_price(&pool, 1).await.unwrap(),
            Some(Price {
                unit_price_paise: 18000,
                gst_rate_bps: 1800
            })
        );
        // 18 = LED bulb, 12% slab.
        assert_eq!(
            get_price(&pool, 18).await.unwrap().unwrap().gst_rate_bps,
            1200
        );
        assert_eq!(get_price(&pool, 999).await.unwrap(), None);
    }

    #[tokio::test]
    async fn substitutes_same_category_in_stock_closest_price() {
        let pool = seeded("catalog-subst").await;
        let ids = |v: Vec<Product>| v.into_iter().map(|p| p.id).collect::<Vec<_>>();

        // 25 = PPC cement (out of stock) -> OPC cement (24) is the closest priced building item.
        let subs = find_substitute(&pool, 25, 40).await.unwrap();
        assert_eq!(subs[0].id, 24);
        assert!(
            subs.iter()
                .all(|p| p.category == "building" && p.stock_qty >= 40)
        );

        // 13 = 2.5 sq mm wire (out of stock): the 1.5 and 4.0 coils are closest in price,
        // then the MCB.
        assert_eq!(
            ids(find_substitute(&pool, 13, 10).await.unwrap()),
            [12, 14, 17]
        );
        // qty 11 drops the 4.0 coil (only 10 in stock).
        assert!(!ids(find_substitute(&pool, 13, 11).await.unwrap()).contains(&14));

        assert!(find_substitute(&pool, 999, 1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn search_ranks_best_word_match_first() {
        let pool = seeded("catalog-search").await;
        let hits = search_products(&pool, "PVC pipe half inch 1/2", 3)
            .await
            .unwrap();
        assert_eq!(
            hits[0].id, 1,
            "PVC Pipe 1/2 inch should rank first: {hits:?}"
        );
        assert_eq!(
            search_products(&pool, "solvent", 5).await.unwrap()[0].id,
            11
        );
        assert!(search_products(&pool, "zzzz", 5).await.unwrap().is_empty());
        assert!(search_products(&pool, "  ,, ", 5).await.unwrap().is_empty());
        assert_eq!(search_products(&pool, "pipe", 2).await.unwrap().len(), 2);
    }
}
