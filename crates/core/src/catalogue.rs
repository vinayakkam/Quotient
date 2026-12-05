//! The shop's catalogue as a PDF for customers: every product with its price, GST and
//! whether it is in stock, laid out like the quotation and tax invoice.

use crate::DbError;
use crate::db::SqlitePool;
use crate::doclayout::{col, header, inr, nice_date, notes, table};
use crate::pdf::percent;
use crate::settings::Shop;

/// (products, in stock, categories) for the chat message that carries the PDF.
pub async fn counts(pool: &SqlitePool) -> Result<(i64, i64, i64), DbError> {
    crate::db::query_as(
        "SELECT COUNT(*), COALESCE(SUM(stock_qty > 0), 0), COUNT(DISTINCT category) FROM products",
    )
    .fetch_one(pool)
    .await
}

pub async fn catalogue_pdf(pool: &SqlitePool, shop: &Shop) -> Result<Vec<u8>, DbError> {
    let products = crate::inventory::list_products(pool, None, None).await?;
    let (today,): (String,) = crate::db::query_as("SELECT date('now', '+330 minutes')").fetch_one(pool).await?;
    let logo = crate::logo::get(pool).await?;
    let mut doc = crate::pdfdoc::Doc::new();
    let in_stock = products.iter().filter(|p| p.stock_qty > 0).count();
    let mut y = header(
        &mut doc,
        shop,
        logo.as_ref(),
        "CATALOGUE",
        &[("Date", nice_date(&today)), ("Items", format!("{} ({in_stock} in stock)", products.len()))],
    );
    let cols = [
        col("#", 20.0, true),
        col("Item", 190.0, false),
        col("Category", 85.0, false),
        col("Unit", 40.0, false),
        col("Rate", 70.0, true),
        col("GST", 34.0, true),
        col("Availability", 80.0, false),
    ];
    let rows: Vec<Vec<String>> = products
        .iter()
        .enumerate()
        .map(|(i, p)| {
            vec![
                (i + 1).to_string(),
                p.name.clone(),
                p.category.clone(),
                p.unit.clone(),
                inr(p.price_paise),
                format!("{}%", percent(p.gst_rate_bps)),
                if p.stock_qty > 0 { "In stock".into() } else { "Out of stock".into() },
            ]
        })
        .collect();
    y = table(&mut doc, y, &cols, &rows, 8.0);
    notes(
        &mut doc,
        y,
        "How to order",
        &[
            "Rates are per unit in Indian Rupees; GST is added on the quotation.".into(),
            "Send the items and quantities you need in the chat to get a quotation.".into(),
            "Prices and stock can change; the quotation shows the current ones.".into(),
        ],
    );
    Ok(doc.finish(|p, n| format!("Catalogue  |  Page {p} of {n}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn catalogue_lists_every_product() {
        let path = std::env::temp_dir().join(format!("quotient-catalogue-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = crate::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        crate::seed(&pool).await.unwrap();
        let shop = crate::settings::shop(&pool).await.unwrap();
        let pdf = catalogue_pdf(&pool, &shop).await.unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let (n, stocked, cats) = counts(&pool).await.unwrap();
        assert!(n > 10 && stocked > 0 && cats > 1, "{n} {stocked} {cats}");
        let _ = std::fs::remove_file(&path);
    }
}
