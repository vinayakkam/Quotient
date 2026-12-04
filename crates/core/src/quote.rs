//! `create_quote`: draft a quotation with line items, GST and totals (docs/plan.md §3).

use serde::{Deserialize, Serialize};
use crate::db::SqlitePool;

use crate::DbError;
use crate::catalog::Product;

/// One requested line. `unit_price_paise` overrides the catalog price (owner edit or
/// discount); `None` uses the catalog price.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineInput {
    pub product_id: i64,
    pub qty: i64,
    #[serde(default)]
    pub unit_price_paise: Option<i64>,
}

/// A priced line as stored in `quotes.lines_json`. `catalog_price_paise` is kept beside
/// the charged price so the approval step can see any change from the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteLine {
    pub product_id: i64,
    pub sku: String,
    pub name: String,
    pub unit: String,
    pub qty: i64,
    pub unit_price_paise: i64,
    pub catalog_price_paise: i64,
    pub gst_rate_bps: i64,
    pub amount_paise: i64,
    pub tax_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Quote {
    pub id: i64,
    pub enquiry_id: i64,
    pub lines: Vec<QuoteLine>,
    pub subtotal_paise: i64,
    pub tax_paise: i64,
    pub total_paise: i64,
    pub status: String,
}

#[derive(Debug, thiserror::Error)]
pub enum QuoteError {
    #[error("quote has no lines")]
    NoLines,
    #[error("enquiry {0} not found")]
    UnknownEnquiry(i64),
    #[error("product {0} not found")]
    UnknownProduct(i64),
    #[error("quantity for product {product_id} must be positive, got {qty}")]
    BadQty { product_id: i64, qty: i64 },
    #[error("price for product {product_id} must not be negative, got {price}")]
    BadPrice { product_id: i64, price: i64 },
    #[error("amount too large for product {0}")]
    Overflow(i64),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// GST on `amount` at `bps` basis points, rounded half up to the paisa. The product is
/// taken in i128 so only a tax that itself does not fit in i64 is rejected.
fn gst(amount: i64, bps: i64) -> Option<i64> {
    i64::try_from((i128::from(amount) * i128::from(bps) + 5_000) / 10_000).ok()
}

/// Price each line from the catalog (or its override), compute per-line GST and totals,
/// and store the quote as `draft`. Validates everything before writing anything.
pub async fn create_quote(
    pool: &SqlitePool,
    enquiry_id: i64,
    lines: &[LineInput],
) -> Result<Quote, QuoteError> {
    if lines.is_empty() {
        return Err(QuoteError::NoLines);
    }
    let mut tx = pool.begin().await?;

    let enquiry: Option<(i64,)> = crate::db::query_as("SELECT id FROM enquiries WHERE id = ?")
        .bind(enquiry_id)
        .fetch_optional(&mut *tx)
        .await?;
    if enquiry.is_none() {
        return Err(QuoteError::UnknownEnquiry(enquiry_id));
    }

    let mut priced = Vec::with_capacity(lines.len());
    let (mut subtotal, mut tax) = (0i64, 0i64);
    for line in lines {
        let id = line.product_id;
        if line.qty <= 0 {
            return Err(QuoteError::BadQty {
                product_id: id,
                qty: line.qty,
            });
        }
        let p: Product = crate::db::query_as("SELECT * FROM products WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(QuoteError::UnknownProduct(id))?;
        let unit_price = line.unit_price_paise.unwrap_or(p.price_paise);
        if unit_price < 0 {
            return Err(QuoteError::BadPrice {
                product_id: id,
                price: unit_price,
            });
        }
        let amount = unit_price
            .checked_mul(line.qty)
            .ok_or(QuoteError::Overflow(id))?;
        let line_tax = gst(amount, p.gst_rate_bps).ok_or(QuoteError::Overflow(id))?;
        subtotal = subtotal
            .checked_add(amount)
            .ok_or(QuoteError::Overflow(id))?;
        tax = tax.checked_add(line_tax).ok_or(QuoteError::Overflow(id))?;
        priced.push(QuoteLine {
            product_id: id,
            sku: p.sku,
            name: p.name,
            unit: p.unit,
            qty: line.qty,
            unit_price_paise: unit_price,
            catalog_price_paise: p.price_paise,
            gst_rate_bps: p.gst_rate_bps,
            amount_paise: amount,
            tax_paise: line_tax,
        });
    }
    let total = subtotal.checked_add(tax).ok_or(QuoteError::Overflow(0))?;

    let lines_json = serde_json::to_string(&priced).expect("QuoteLine serializes");
    let (id, status): (i64, String) = crate::db::query_as(
        "INSERT INTO quotes (enquiry_id, lines_json, subtotal_paise, tax_paise, total_paise)
         VALUES (?, ?, ?, ?, ?) RETURNING id, status",
    )
    .bind(enquiry_id)
    .bind(lines_json)
    .bind(subtotal)
    .bind(tax)
    .bind(total)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Quote {
        id,
        enquiry_id,
        lines: priced,
        subtotal_paise: subtotal,
        tax_paise: tax,
        total_paise: total,
        status,
    })
}

/// All quotes for an enquiry, oldest first (later ones supersede earlier ones).
pub async fn quotes_for_enquiry(pool: &SqlitePool, enquiry_id: i64) -> Result<Vec<Quote>, DbError> {
    let rows: Vec<(i64, String, i64, i64, i64, String)> = crate::db::query_as(
        "SELECT id, lines_json, subtotal_paise, tax_paise, total_paise, status
         FROM quotes WHERE enquiry_id = ? ORDER BY id",
    )
    .bind(enquiry_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, lines, subtotal_paise, tax_paise, total_paise, status)| Quote {
                id,
                enquiry_id,
                // Only create_quote writes lines_json, always from Vec<QuoteLine>.
                lines: serde_json::from_str(&lines).unwrap_or_default(),
                subtotal_paise,
                tax_paise,
                total_paise,
                status,
            },
        )
        .collect())
}

/// One quote by id.
pub async fn get_quote(pool: &SqlitePool, id: i64) -> Result<Option<Quote>, DbError> {
    let row: Option<(i64,)> = crate::db::query_as("SELECT enquiry_id FROM quotes WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some((enquiry_id,)) = row else {
        return Ok(None);
    };
    Ok(quotes_for_enquiry(pool, enquiry_id)
        .await?
        .into_iter()
        .find(|q| q.id == id))
}

/// Units of `product_id` in other quotes still waiting for the owner (draft or pending
/// approval). Stock is only reserved on approval, so these compete for the same stock.
pub async fn pending_demand(
    pool: &SqlitePool,
    product_id: i64,
    exclude_quote_id: i64,
) -> Result<i64, DbError> {
    let rows: Vec<(String,)> = crate::db::query_as(
        "SELECT lines_json FROM quotes
         WHERE status IN ('draft', 'pending_approval') AND id != ?",
    )
    .bind(exclude_quote_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|(json,)| serde_json::from_str::<Vec<QuoteLine>>(json).ok())
        .flatten()
        .filter(|l| l.product_id == product_id)
        .map(|l| l.qty)
        .sum())
}

/// Current status of a quote, or `None` if it does not exist.
pub async fn quote_status(pool: &SqlitePool, id: i64) -> Result<Option<String>, DbError> {
    let row: Option<(String,)> = crate::db::query_as("SELECT status FROM quotes WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(s,)| s))
}

/// Move a quote to `status` (a schema CHECK value: draft, pending_approval, approved, sent,
/// rejected, superseded). Returns false if the quote does not exist.
pub async fn set_quote_status(pool: &SqlitePool, id: i64, status: &str) -> Result<bool, DbError> {
    let done = crate::db::query("UPDATE quotes SET status = ? WHERE id = ?")
        .bind(status)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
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

    fn line(product_id: i64, qty: i64) -> LineInput {
        LineInput {
            product_id,
            qty,
            unit_price_paise: None,
        }
    }

    #[test]
    fn gst_rounds_half_up_to_paisa() {
        assert_eq!(gst(18000, 1800), Some(3240));
        assert_eq!(gst(1, 5000), Some(1)); // 0.5 paise -> 1
        assert_eq!(gst(1, 4999), Some(0));
        // amount * bps overflows i64, but the tax fits.
        assert_eq!(gst(i64::MAX, 1800), Some(1_660_206_966_633_859_645));
        assert_eq!(gst(i64::MAX, 20_000), None);
    }

    #[tokio::test]
    async fn quote_for_seed_enquiry_1_totals_and_is_stored() {
        let pool = seeded("quote-ok").await;
        // Enquiry 1: 20 x PVC pipe 1/2" (Rs 180), 30 x elbow 1/2" (Rs 8), 2 x solvent (Rs 90), all 18%.
        let q = create_quote(&pool, 1, &[line(1, 20), line(7, 30), line(11, 2)])
            .await
            .unwrap();
        assert_eq!(q.subtotal_paise, 360_000 + 24_000 + 18_000);
        assert_eq!(q.tax_paise, 64_800 + 4_320 + 3_240);
        assert_eq!(q.total_paise, 402_000 + 72_360);
        assert_eq!(q.status, "draft");

        let (json, total): (String, i64) =
            crate::db::query_as("SELECT lines_json, total_paise FROM quotes WHERE id = ?")
                .bind(q.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(total, q.total_paise);
        assert_eq!(
            serde_json::from_str::<Vec<QuoteLine>>(&json).unwrap(),
            q.lines
        );
    }

    #[tokio::test]
    async fn price_override_keeps_catalog_price_and_uses_line_gst_rate() {
        let pool = seeded("quote-override").await;
        // 10 x LED 9W (12% GST) at Rs 90 instead of Rs 99.
        let q = create_quote(
            &pool,
            5,
            &[LineInput {
                product_id: 18,
                qty: 10,
                unit_price_paise: Some(9000),
            }],
        )
        .await
        .unwrap();
        let l = &q.lines[0];
        assert_eq!((l.unit_price_paise, l.catalog_price_paise), (9000, 9900));
        assert_eq!((l.amount_paise, l.tax_paise), (90_000, 10_800));
    }

    #[tokio::test]
    async fn invalid_input_writes_nothing() {
        let pool = seeded("quote-bad").await;
        let bad = [
            create_quote(&pool, 1, &[]).await.unwrap_err(),
            create_quote(&pool, 999, &[line(1, 1)]).await.unwrap_err(),
            create_quote(&pool, 1, &[line(1, 1), line(999, 1)])
                .await
                .unwrap_err(),
            create_quote(&pool, 1, &[line(1, 0)]).await.unwrap_err(),
            create_quote(
                &pool,
                1,
                &[LineInput {
                    product_id: 1,
                    qty: 1,
                    unit_price_paise: Some(-1),
                }],
            )
            .await
            .unwrap_err(),
            create_quote(
                &pool,
                1,
                &[LineInput {
                    product_id: 1,
                    qty: 2,
                    unit_price_paise: Some(i64::MAX),
                }],
            )
            .await
            .unwrap_err(),
        ];
        assert!(matches!(bad[0], QuoteError::NoLines));
        assert!(matches!(bad[1], QuoteError::UnknownEnquiry(999)));
        assert!(matches!(bad[2], QuoteError::UnknownProduct(999)));
        assert!(matches!(bad[3], QuoteError::BadQty { qty: 0, .. }));
        assert!(matches!(bad[4], QuoteError::BadPrice { price: -1, .. }));
        assert!(matches!(bad[5], QuoteError::Overflow(1)));

        let (n,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM quotes")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
    }

    #[tokio::test]
    async fn set_quote_status_updates_and_validates() {
        let pool = seeded("quote-status").await;
        let q = create_quote(&pool, 1, &[line(1, 1)]).await.unwrap();
        assert!(
            set_quote_status(&pool, q.id, "pending_approval")
                .await
                .unwrap()
        );
        let (status,): (String,) = crate::db::query_as("SELECT status FROM quotes WHERE id = ?")
            .bind(q.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(status, "pending_approval");
        assert!(!set_quote_status(&pool, 9999, "approved").await.unwrap());
        assert!(
            set_quote_status(&pool, q.id, "bogus").await.is_err(),
            "CHECK constraint"
        );
    }

    #[tokio::test]
    async fn quotes_for_enquiry_round_trip() {
        let pool = seeded("quotes-for-enquiry").await;
        let a = create_quote(&pool, 2, &[line(1, 2)]).await.unwrap();
        let b = create_quote(&pool, 2, &[line(7, 3)]).await.unwrap();
        let qs = quotes_for_enquiry(&pool, 2).await.unwrap();
        assert_eq!(qs, vec![a, b]);
        assert!(quotes_for_enquiry(&pool, 999).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn pending_demand_counts_other_open_quotes_only() {
        let pool = seeded("pending-demand").await;
        let a = create_quote(&pool, 1, &[line(14, 8)]).await.unwrap();
        let b = create_quote(&pool, 2, &[line(14, 7), line(1, 1)]).await.unwrap();
        let c = create_quote(&pool, 3, &[line(14, 5)]).await.unwrap();
        set_quote_status(&pool, a.id, "pending_approval").await.unwrap();
        set_quote_status(&pool, c.id, "superseded").await.unwrap();
        assert_eq!(pending_demand(&pool, 14, b.id).await.unwrap(), 8, "a counts, c does not");
        assert_eq!(pending_demand(&pool, 14, a.id).await.unwrap(), 7, "b is a draft");
        assert_eq!(pending_demand(&pool, 99, a.id).await.unwrap(), 0);
    }
}
