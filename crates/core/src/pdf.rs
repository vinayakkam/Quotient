//! Quote PDF (docs/plan.md §2): an A4 quotation built from the stored quote, its
//! enquiry's customer, the shop details and logo, in the shared layout of doclayout.rs.

use crate::db::SqlitePool;

use crate::DbError;
use crate::doclayout::{col, header, inr, nice_date, notes, parties, table, totals};
use crate::pdfdoc::Doc;
use crate::settings::Shop;
use crate::quote::QuoteLine;


#[derive(crate::db::FromRow)]
struct Row {
    lines_json: String,
    subtotal_paise: i64,
    tax_paise: i64,
    total_paise: i64,
    created_at: String,
    name: String,
    phone: Option<String>,
    gstin: Option<String>,
}

/// The quote as a PDF, or `None` if the quote does not exist.
pub async fn quote_pdf(
    pool: &SqlitePool,
    quote_id: i64,
    shop: &Shop,
) -> Result<Option<Vec<u8>>, DbError> {
    let row: Option<Row> = crate::db::query_as(
        "SELECT q.lines_json, q.subtotal_paise, q.tax_paise, q.total_paise, q.created_at,
                c.name, c.phone, c.gstin
         FROM quotes q
         JOIN enquiries e ON e.id = q.enquiry_id
         JOIN customers c ON c.id = e.customer_id
         WHERE q.id = ?",
    )
    .bind(quote_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Row { lines_json, created_at, name, phone, gstin, .. } = row;
    let (subtotal, tax, total) = (row.subtotal_paise, row.tax_paise, row.total_paise);
    let lines: Vec<QuoteLine> = serde_json::from_str(&lines_json)
        .map_err(|e| DbError::Decode(format!("quote {quote_id} lines_json: {e}").into()))?;

    let logo = crate::logo::get(pool).await?;
    let mut doc = Doc::new();
    let mut y = header(
        &mut doc,
        shop,
        logo.as_ref(),
        "QUOTATION",
        &[("Quote no.", format!("Q-{quote_id:05}")), ("Date", nice_date(&created_at))],
    );
    let mut bill = vec![name];
    bill.extend(phone);
    bill.push(match gstin {
        Some(g) => format!("GSTIN {g}"),
        None => "Unregistered (B2C)".into(),
    });
    y = parties(
        &mut doc,
        y,
        ("Quotation for", bill),
        (
            "Terms",
            vec![
                "Valid for 7 days".into(),
                "Prices in Indian Rupees, GST extra as shown".into(),
                "Stock is reserved when you confirm".into(),
            ],
        ),
    );
    let cols = [
        col("#", 22.0, true),
        col("Item", 223.0, false),
        col("Qty", 45.0, true),
        col("Unit", 40.0, false),
        col("Rate", 70.0, true),
        col("GST", 40.0, true),
        col("Amount", 75.0, true),
    ];
    let rows: Vec<Vec<String>> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            vec![
                (i + 1).to_string(),
                l.name.clone(),
                l.qty.to_string(),
                l.unit.clone(),
                inr(l.unit_price_paise),
                format!("{}%", percent(l.gst_rate_bps)),
                inr(l.amount_paise),
            ]
        })
        .collect();
    y = table(&mut doc, y, &cols, &rows, 9.0);
    y = totals(
        &mut doc,
        y,
        &[("Subtotal".into(), subtotal), ("GST".into(), tax), ("Total".into(), total)],
    );
    notes(
        &mut doc,
        y,
        "Notes",
        &[
            format!("Amount in words: {}", crate::invoice::amount_in_words(total)),
            "This is a quotation, not a tax invoice. The tax invoice is issued when the order is paid.".into(),
        ],
    );
    Ok(Some(doc.finish(|p, n| format!("Quotation Q-{quote_id:05}  |  Page {p} of {n}"))))
}

/// 1800 bps -> "18", 25 bps -> "0.25".
pub(crate) fn percent(bps: i64) -> String {
    if bps % 100 == 0 {
        (bps / 100).to_string()
    } else {
        format!("{}", bps as f64 / 100.0)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::quote::{LineInput, create_quote};
    use crate::{connect, seed};

    async fn seeded(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    /// Every xref entry must point at the start of its `N 0 obj` line, and each content
    /// stream's /Length matches its bytes. Works on bytes: the logo stream is binary.
    pub(crate) fn assert_valid_pdf(pdf: &[u8]) {
        assert!(pdf.starts_with(b"%PDF-1.4\n") && pdf.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(pdf);
        let start: usize = text.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        assert!(pdf[start..].starts_with(b"xref\n"));
        let xref = String::from_utf8_lossy(&pdf[start..]);
        let entries: Vec<&str> = xref.lines().skip(3).take_while(|l| l.ends_with(" n ")).collect();
        for (i, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            assert!(pdf[off..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()), "object {}", i + 1);
        }
        let needle = b"<< /Length ";
        let mut i = 0;
        while let Some(pos) = pdf[i..].windows(needle.len()).position(|w| w == needle) {
            let at = i + pos + needle.len();
            let end = at + pdf[at..].iter().position(|b| *b == b' ').unwrap();
            let len: usize = std::str::from_utf8(&pdf[at..end]).unwrap().parse().unwrap();
            let body = end + " >>\nstream\n".len();
            assert!(pdf[body + len..].starts_with(b"\nendstream"), "stream length at {at}");
            i = body + len;
        }
    }

    #[tokio::test]
    async fn quote_pdf_has_customer_lines_and_totals() {
        let pool = seeded("pdf-ok").await;
        // Seed enquiry 1 belongs to Ramesh Patil. 20 x PVC pipe @ 180 + 30 x elbow @ 8, 18%.
        let line = |product_id, qty| LineInput { product_id, qty, unit_price_paise: None };
        let q = create_quote(&pool, 1, &[line(1, 20), line(7, 30)]).await.unwrap();
        crate::customer::set_gstin(&pool, 1, Some("29AAGCB7383J1Z4")).await.unwrap();
        let shop = Shop {
            name: "Shree Hardware (Pune)".into(),
            gstin: Some("27AAPFU0939F1ZV".into()),
            address: Some("MG Road, Pune".into()),
        };
        let pdf = quote_pdf(&pool, q.id, &shop).await.unwrap().unwrap();
        assert_valid_pdf(&pdf);
        // Kept for a manual look with a PDF reader: pdftotext <tmp>/quotient-sample-quote.pdf -
        std::fs::write(std::env::temp_dir().join("quotient-sample-quote.pdf"), &pdf).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        for part in [
            "(QUOTATION)",
            "(Shree Hardware \\(Pune\\))",
            "(Ramesh Patil)",
            "(+919820011001)",
            "(MG Road, Pune)",
            "(GSTIN 27AAPFU0939F1ZV)",
            "(GSTIN 29AAGCB7383J1Z4)",
            "(PVC Pipe 1/2 inch, 3 m, white)",
            "(Rs 3,840.00)",
            "(Rs 691.20)",
            "(Rs 4,531.20)",
            "/Count 1",
        ] {
            assert!(text.contains(part), "missing {part}");
        }
        assert!(!text.contains("/DCTDecode"), "no logo uploaded, no image");

        // With a logo, it is embedded once as a JPEG.
        crate::logo::set(&pool, &crate::logo::tests::tiny_jpeg()).await.unwrap();
        let pdf = quote_pdf(&pool, q.id, &shop).await.unwrap().unwrap();
        assert_valid_pdf(&pdf);
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Subtype /Image /Width 64 /Height 32") && text.contains("/Im1 Do"));

        assert!(quote_pdf(&pool, 999, &shop).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn long_quote_spans_pages() {
        let pool = seeded("pdf-long").await;
        let lines: Vec<LineInput> = (0..60)
            .map(|_| LineInput { product_id: 30, qty: 1, unit_price_paise: None })
            .collect();
        let q = create_quote(&pool, 1, &lines).await.unwrap();
        let shop = Shop { name: "Shop".into(), gstin: None, address: None };
        let pdf = quote_pdf(&pool, q.id, &shop).await.unwrap().unwrap();
        assert_valid_pdf(&pdf);
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("(GSTIN not registered)") && text.contains("(Unregistered \\(B2C\\))"));
        let pages: usize = text.split("/Count ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert!(pages >= 2 && text.contains(&format!("Page {pages} of {pages})")));
        // The table header is repeated on every page the table reaches.
        assert!(text.matches("(AMOUNT)").count() >= 2);
    }

    #[test]
    fn helpers() {
        assert_eq!((percent(1800), percent(25), percent(0)), ("18".into(), "0.25".into(), "0".into()));
    }
}
