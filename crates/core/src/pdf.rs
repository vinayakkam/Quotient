//! Quote PDF (docs/plan.md §2): a plain A4 quotation built from the stored quote, its
//! enquiry's customer and the shop name. Hand-written PDF 1.4 with the built-in Courier
//! font, so there is no font file or PDF dependency and columns line up.

use sqlx::sqlite::SqlitePool;

use crate::DbError;
use crate::settings::Shop;
use crate::quote::QuoteLine;

const LINES_PER_PAGE: usize = 52;
const ITEM_WIDTH: usize = 32;

#[derive(sqlx::FromRow)]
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
    let row: Option<Row> = sqlx::query_as(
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

    let customer = match phone {
        Some(p) => format!("{name} ({p})"),
        None => name,
    };
    let mut text = vec![format!("QUOTATION - {}", shop.name)];
    if let Some(address) = &shop.address {
        text.push(address.clone());
    }
    if let Some(g) = &shop.gstin {
        text.push(format!("GSTIN: {g}"));
    }
    text.extend([
        String::new(),
        format!("Quote no: {quote_id}"),
        format!("Date:     {created_at} UTC"),
        format!("Customer: {customer}"),
    ]);
    if let Some(g) = gstin {
        text.push(format!("Customer GSTIN: {g}"));
    }
    text.extend([
        String::new(),
        format!(
            "{:>3}  {:<ITEM_WIDTH$} {:>6} {:<5} {:>10} {:>5} {:>11}",
            "#", "Item", "Qty", "Unit", "Rate", "GST", "Amount"
        ),
        "-".repeat(80),
    ]);
    for (i, l) in lines.iter().enumerate() {
        let item: String = l.name.chars().take(ITEM_WIDTH).collect();
        text.push(format!(
            "{:>3}  {:<ITEM_WIDTH$} {:>6} {:<5} {:>10} {:>4}% {:>11}",
            i + 1,
            item,
            l.qty,
            l.unit,
            rupees(l.unit_price_paise),
            percent(l.gst_rate_bps),
            rupees(l.amount_paise)
        ));
    }
    text.push("-".repeat(80));
    for (label, paise) in [("Subtotal", subtotal), ("GST", tax), ("Total (Rs)", total)] {
        text.push(format!("{label:>66} {:>13}", rupees(paise)));
    }
    text.push(String::new());
    text.push("Amounts in Indian Rupees. GST is charged per line at the rate shown.".into());
    Ok(Some(render(&text)))
}

/// 123456 paise -> "1234.56".
pub(crate) fn rupees(paise: i64) -> String {
    format!("{}.{:02}", paise / 100, (paise % 100).abs())
}

/// 1800 bps -> "18", 25 bps -> "0.25".
pub(crate) fn percent(bps: i64) -> String {
    if bps % 100 == 0 {
        (bps / 100).to_string()
    } else {
        format!("{}", bps as f64 / 100.0)
    }
}

/// Text in a PDF string literal: escape `\ ( )`; Courier here is ASCII-only, so other
/// characters become `?`.
fn pdf_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '(' | ')' => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

/// Lay `lines` out on A4 pages and serialize a PDF with a correct xref table.
pub(crate) fn render(lines: &[String]) -> Vec<u8> {
    let pages: Vec<&[String]> = lines.chunks(LINES_PER_PAGE).collect();
    // Objects: 1 catalog, 2 pages, 3 font, then (page, content) pairs.
    let page_ids: Vec<usize> = (0..pages.len()).map(|i| 4 + 2 * i).collect();
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            page_ids.iter().map(|id| format!("{id} 0 R")).collect::<Vec<_>>().join(" "),
            pages.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".into(),
    ];
    for (i, page) in pages.iter().enumerate() {
        let mut stream = String::from("BT /F1 9 Tf 40 800 Td 14 TL\n");
        for line in *page {
            stream.push_str(&format!("({}) Tj T*\n", pdf_string(line)));
        }
        stream.push_str(&format!("0 -14 Td (Page {} of {}) Tj\nET", i + 1, pages.len()));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            page_ids[i] + 1
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
    }

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1)
            .as_bytes(),
    );
    out
}

#[cfg(test)]
mod tests {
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

    /// Every xref entry must point at the start of its `N 0 obj` line.
    fn assert_valid_xref(pdf: &[u8]) {
        let text = String::from_utf8(pdf.to_vec()).unwrap();
        assert!(text.starts_with("%PDF-1.4\n") && text.ends_with("%%EOF\n"));
        let start: usize = text.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        assert!(text[start..].starts_with("xref\n"));
        let entries: Vec<&str> = text[start..].lines().skip(3).take_while(|l| l.ends_with(" n ")).collect();
        for (i, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            assert!(text[off..].starts_with(&format!("{} 0 obj\n", i + 1)), "object {}", i + 1);
        }
        // Each stream's /Length matches its bytes.
        for part in text.split("<< /Length ").skip(1) {
            let (len, rest) = part.split_once(" >>\nstream\n").unwrap();
            let body = rest.split("\nendstream").next().unwrap();
            assert_eq!(len.parse::<usize>().unwrap(), body.len());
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
        assert_valid_xref(&pdf);
        // Kept for a manual look with a PDF reader: pdftotext <tmp>/quotient-sample-quote.pdf -
        std::fs::write(std::env::temp_dir().join("quotient-sample-quote.pdf"), &pdf).unwrap();
        let text = String::from_utf8(pdf).unwrap();
        assert!(text.contains("QUOTATION - Shree Hardware \\(Pune\\)"));
        assert!(text.contains("Ramesh Patil \\(+919820011001\\)"));
        assert!(text.contains("(MG Road, Pune)") && text.contains("(GSTIN: 27AAPFU0939F1ZV)"));
        assert!(text.contains("(Customer GSTIN: 29AAGCB7383J1Z4)"));
        assert!(text.contains("PVC Pipe 1/2 inch, 3 m, white"));
        assert!(text.contains("3840.00") && text.contains("691.20") && text.contains("4531.20"));
        assert!(text.contains("/Count 1"));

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
        assert!(!String::from_utf8_lossy(&pdf).contains("GSTIN"));
        assert_valid_xref(&pdf);
        let text = String::from_utf8(pdf).unwrap();
        assert!(text.contains("/Count 2") && text.contains("(Page 2 of 2)"));
    }

    #[test]
    fn helpers() {
        assert_eq!(rupees(123456), "1234.56");
        assert_eq!(rupees(5), "0.05");
        assert_eq!((percent(1800), percent(25), percent(0)), ("18".into(), "0.25".into(), "0".into()));
        assert_eq!(pdf_string("a(b)\\c ₹"), "a\\(b\\)\\\\c ?");
    }
}
