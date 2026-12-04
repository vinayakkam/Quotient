//! Tax invoice PDF for a paid order (P2/T28). Same plain A4 layout as the quote PDF,
//! with what a GST tax invoice needs: invoice number and date, the shop's and (B2B) the
//! customer's GSTIN, place of supply, HSN per line, and the tax split as CGST + SGST when
//! the sale stays in the shop's state, or IGST when it crosses states.
//!
//! Place of supply comes from the customer's GSTIN (its first two digits are the state
//! code). Without one, the sale is taken as local: goods sold over the counter or
//! delivered nearby are supplied where the shop is.

use std::collections::BTreeMap;

use sqlx::sqlite::SqlitePool;

use crate::DbError;
use crate::pdf::{percent, render, rupees};
use crate::quote::QuoteLine;
use crate::settings::Shop;

const ITEM_WIDTH: usize = 22;

#[derive(Debug, thiserror::Error)]
pub enum InvoiceError {
    #[error("order {0} not found")]
    NotFound(i64),
    #[error("order {0} is not paid yet; the tax invoice is made on payment")]
    NotPaid(i64),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// How the GST on a sale is split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supply {
    /// Same state: half CGST, half SGST (or UTGST).
    IntraState,
    /// Different states: all IGST.
    InterState,
}

/// "27AAPFU0939F1ZV" -> "27".
fn state_code(gstin: &str) -> Option<&str> {
    gstin.get(..2).filter(|c| c.bytes().all(|b| b.is_ascii_digit()))
}

/// Intra-state unless both GSTINs are known and name different states.
pub fn supply(shop_gstin: Option<&str>, customer_gstin: Option<&str>) -> Supply {
    match (shop_gstin.and_then(state_code), customer_gstin.and_then(state_code)) {
        (Some(a), Some(b)) if a != b => Supply::InterState,
        _ => Supply::IntraState,
    }
}

/// GST state code to name (codes as on a GSTIN).
pub fn state_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "01" => "Jammu and Kashmir",
        "02" => "Himachal Pradesh",
        "03" => "Punjab",
        "04" => "Chandigarh",
        "05" => "Uttarakhand",
        "06" => "Haryana",
        "07" => "Delhi",
        "08" => "Rajasthan",
        "09" => "Uttar Pradesh",
        "10" => "Bihar",
        "11" => "Sikkim",
        "12" => "Arunachal Pradesh",
        "13" => "Nagaland",
        "14" => "Manipur",
        "15" => "Mizoram",
        "16" => "Tripura",
        "17" => "Meghalaya",
        "18" => "Assam",
        "19" => "West Bengal",
        "20" => "Jharkhand",
        "21" => "Odisha",
        "22" => "Chhattisgarh",
        "23" => "Madhya Pradesh",
        "24" => "Gujarat",
        "26" => "Dadra and Nagar Haveli and Daman and Diu",
        "27" => "Maharashtra",
        "29" => "Karnataka",
        "30" => "Goa",
        "31" => "Lakshadweep",
        "32" => "Kerala",
        "33" => "Tamil Nadu",
        "34" => "Puducherry",
        "35" => "Andaman and Nicobar Islands",
        "36" => "Telangana",
        "37" => "Andhra Pradesh",
        "38" => "Ladakh",
        "97" => "Other Territory",
        _ => return None,
    })
}

/// Tax of one line, split. CGST gets the lower half of an odd paisa, SGST the rest, so
/// the two always add up to the line's tax.
pub fn split(tax_paise: i64, s: Supply) -> (i64, i64, i64) {
    match s {
        Supply::IntraState => {
            let cgst = tax_paise / 2;
            (cgst, tax_paise - cgst, 0)
        }
        Supply::InterState => (0, 0, tax_paise),
    }
}

/// "2026-27" for a date in April 2026 to March 2027 (`date` is "YYYY-MM-DD...").
pub fn financial_year(date: &str) -> String {
    let y: i32 = date.get(..4).and_then(|y| y.parse().ok()).unwrap_or(2000);
    let m: u32 = date.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
    let start = if m >= 4 { y } else { y - 1 };
    format!("{start}-{:02}", (start + 1) % 100)
}

/// Invoice number: one per order, in the financial year it was paid (`date` in IST).
pub fn invoice_number(order_id: i64, paid_at: &str) -> String {
    format!("INV/{}/{order_id:05}", financial_year(paid_at))
}

const ONES: [&str; 20] = [
    "", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Ten", "Eleven",
    "Twelve", "Thirteen", "Fourteen", "Fifteen", "Sixteen", "Seventeen", "Eighteen", "Nineteen",
];
const TENS: [&str; 10] =
    ["", "", "Twenty", "Thirty", "Forty", "Fifty", "Sixty", "Seventy", "Eighty", "Ninety"];

fn below_hundred(n: i64) -> String {
    let n = n as usize;
    if n < 20 {
        ONES[n].to_owned()
    } else if n.is_multiple_of(10) {
        TENS[n / 10].to_owned()
    } else {
        format!("{} {}", TENS[n / 10], ONES[n % 10])
    }
}

/// Whole number in Indian words (crore, lakh, thousand, hundred).
fn words(mut n: i64) -> String {
    if n == 0 {
        return "Zero".into();
    }
    let mut parts = Vec::new();
    for (unit, name) in [(10_000_000, "Crore"), (100_000, "Lakh"), (1_000, "Thousand"), (100, "Hundred")] {
        if n >= unit {
            // Crores can exceed 99: say them in words too ("One Hundred Twenty Crore").
            let count = n / unit;
            let count = if count < 100 { below_hundred(count) } else { words(count) };
            parts.push(format!("{count} {name}"));
            n %= unit;
        }
    }
    if n > 0 {
        parts.push(below_hundred(n));
    }
    parts.join(" ")
}

/// 453120 -> "Rupees Four Thousand Five Hundred Thirty One and Twenty Paise Only".
pub fn amount_in_words(paise: i64) -> String {
    let (r, p) = (paise / 100, paise % 100);
    if p == 0 {
        format!("Rupees {} Only", words(r))
    } else {
        format!("Rupees {} and {} Paise Only", words(r), below_hundred(p))
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    payment_status: String,
    paid_at: Option<String>,
    /// The payment date in India (IST), which dates the invoice.
    paid_date: Option<String>,
    quote_id: i64,
    lines_json: String,
    subtotal_paise: i64,
    tax_paise: i64,
    total_paise: i64,
    name: String,
    phone: Option<String>,
    gstin: Option<String>,
}

/// The tax invoice of a paid order as a PDF.
pub async fn invoice_pdf(pool: &SqlitePool, order_id: i64, shop: &Shop) -> Result<Vec<u8>, InvoiceError> {
    let row: Row = sqlx::query_as(
        "SELECT o.payment_status, o.paid_at, date(o.paid_at, '+330 minutes') AS paid_date, q.id AS quote_id, q.lines_json, q.subtotal_paise,
                q.tax_paise, q.total_paise, c.name, c.phone, c.gstin
         FROM orders o
         JOIN quotes q ON q.id = o.quote_id
         JOIN enquiries e ON e.id = q.enquiry_id
         JOIN customers c ON c.id = e.customer_id
         WHERE o.id = ?",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?
    .ok_or(InvoiceError::NotFound(order_id))?;
    let (Some(paid_at), Some(paid_date), "paid") =
        (row.paid_at.clone(), row.paid_date.clone(), row.payment_status.as_str())
    else {
        return Err(InvoiceError::NotPaid(order_id));
    };
    let lines: Vec<QuoteLine> = serde_json::from_str(&row.lines_json)
        .map_err(|e| DbError::Decode(format!("quote {} lines_json: {e}", row.quote_id).into()))?;
    // HSN lives on the product; quotes made before it was set print it blank.
    let mut hsn: BTreeMap<i64, String> = BTreeMap::new();
    for l in &lines {
        if let std::collections::btree_map::Entry::Vacant(slot) = hsn.entry(l.product_id) {
            let h: Option<(Option<String>,)> = sqlx::query_as("SELECT hsn FROM products WHERE id = ?")
                .bind(l.product_id)
                .fetch_optional(pool)
                .await?;
            slot.insert(h.and_then(|(h,)| h).unwrap_or_default());
        }
    }
    // The UPI reference the owner typed when marking it paid, if any.
    let reference: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT json_extract(details_json, '$.reference') FROM audit_log
         WHERE action = 'order.paid' AND json_extract(details_json, '$.order_id') = ?
         ORDER BY id DESC LIMIT 1",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    let reference = reference.and_then(|(r,)| r);

    let s = supply(shop.gstin.as_deref(), row.gstin.as_deref());
    let place = row
        .gstin
        .as_deref()
        .and_then(state_code)
        .or_else(|| shop.gstin.as_deref().and_then(state_code));
    let place = match place {
        Some(code) => format!("{code} - {}", state_name(code).unwrap_or("Unknown state")),
        None => "Shop's own state (set the shop GSTIN to print it)".into(),
    };

    let mut text = vec![format!("TAX INVOICE - {}", shop.name)];
    if let Some(a) = &shop.address {
        text.push(a.clone());
    }
    text.push(match &shop.gstin {
        Some(g) => format!("GSTIN: {g}"),
        None => "GSTIN: not set. Add it in settings before giving this to a customer.".into(),
    });
    let customer = match &row.phone {
        Some(p) => format!("{} ({p})", row.name),
        None => row.name.clone(),
    };
    text.extend([
        String::new(),
        format!("Invoice no:      {}", invoice_number(order_id, &paid_date)),
        format!("Invoice date:    {paid_date}"),
        format!("Order / Quote:   {order_id} / {}", row.quote_id),
        format!("Bill to:         {customer}"),
        format!("Customer GSTIN:  {}", row.gstin.as_deref().unwrap_or("Unregistered (B2C)")),
        format!("Place of supply: {place}"),
        format!(
            "Tax:             {}",
            match s {
                Supply::IntraState => "CGST + SGST (sale within the state)",
                Supply::InterState => "IGST (sale to another state)",
            }
        ),
        String::new(),
        format!(
            "{:>2} {:<ITEM_WIDTH$} {:<8} {:>5} {:<4} {:>9} {:>11} {:>5} {:>10} {:>11}",
            "#", "Item", "HSN", "Qty", "Unit", "Rate", "Taxable", "GST", "Tax", "Amount"
        ),
        "-".repeat(96),
    ]);
    // Per rate: taxable, CGST, SGST, IGST.
    let mut by_rate: BTreeMap<i64, (i64, i64, i64, i64)> = BTreeMap::new();
    for (i, l) in lines.iter().enumerate() {
        let item: String = l.name.chars().take(ITEM_WIDTH).collect();
        let unit: String = l.unit.chars().take(4).collect();
        text.push(format!(
            "{:>2} {:<ITEM_WIDTH$} {:<8} {:>5} {:<4} {:>9} {:>11} {:>4}% {:>10} {:>11}",
            i + 1,
            item,
            hsn.get(&l.product_id).map_or("", String::as_str),
            l.qty,
            unit,
            rupees(l.unit_price_paise),
            rupees(l.amount_paise),
            percent(l.gst_rate_bps),
            rupees(l.tax_paise),
            rupees(l.amount_paise + l.tax_paise),
        ));
        let (c, sg, ig) = split(l.tax_paise, s);
        let e = by_rate.entry(l.gst_rate_bps).or_default();
        *e = (e.0 + l.amount_paise, e.1 + c, e.2 + sg, e.3 + ig);
    }
    text.push("-".repeat(96));
    text.push(String::new());
    text.push("Tax summary".into());
    match s {
        Supply::IntraState => {
            text.push(format!("{:>6} {:>13} {:>7} {:>11} {:>7} {:>11}", "GST", "Taxable", "CGST", "", "SGST", ""));
            for (bps, (taxable, c, sg, _)) in &by_rate {
                text.push(format!(
                    "{:>5}% {:>13} {:>6}% {:>11} {:>6}% {:>11}",
                    percent(*bps),
                    rupees(*taxable),
                    percent(bps / 2),
                    rupees(*c),
                    percent(bps - bps / 2),
                    rupees(*sg)
                ));
            }
        }
        Supply::InterState => {
            text.push(format!("{:>6} {:>13} {:>7} {:>11}", "GST", "Taxable", "IGST", ""));
            for (bps, (taxable, _, _, ig)) in &by_rate {
                text.push(format!("{:>5}% {:>13} {:>6}% {:>11}", percent(*bps), rupees(*taxable), percent(*bps), rupees(*ig)));
            }
        }
    }
    let (cgst, sgst, igst) = by_rate.values().fold((0, 0, 0), |a, v| (a.0 + v.1, a.1 + v.2, a.2 + v.3));
    text.push(String::new());
    let mut totals = vec![("Taxable value", row.subtotal_paise)];
    match s {
        Supply::IntraState => totals.extend([("CGST", cgst), ("SGST", sgst)]),
        Supply::InterState => totals.push(("IGST", igst)),
    }
    totals.push(("Invoice total (Rs)", row.total_paise));
    for (label, paise) in totals {
        text.push(format!("{label:>82} {:>13}", rupees(paise)));
    }
    debug_assert_eq!(cgst + sgst + igst, row.tax_paise);
    text.extend([
        String::new(),
        format!("Amount in words: {}", amount_in_words(row.total_paise)),
        String::new(),
        match &reference {
            Some(r) => format!("Paid in full by UPI, reference {r}, on {paid_at} UTC."),
            None => format!("Paid in full on {paid_at} UTC."),
        },
        "Tax is not payable on reverse charge.".into(),
        "This is a computer-generated invoice.".into(),
    ]);
    Ok(render(&text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order::create_order;
    use crate::payment::mark_paid;
    use crate::quote::{LineInput, create_quote};
    use crate::{connect, seed};

    #[test]
    fn supply_follows_state_codes() {
        assert_eq!(supply(Some("27AAPFU0939F1ZV"), Some("27AAGCB7383J1Z4")), Supply::IntraState);
        assert_eq!(supply(Some("27AAPFU0939F1ZV"), Some("29AAGCB7383J1Z4")), Supply::InterState);
        // Unregistered buyer or no shop GSTIN: a local sale.
        assert_eq!(supply(Some("27AAPFU0939F1ZV"), None), Supply::IntraState);
        assert_eq!(supply(None, Some("29AAGCB7383J1Z4")), Supply::IntraState);
    }

    #[test]
    fn split_always_adds_up() {
        assert_eq!(split(69_121, Supply::IntraState), (34_560, 34_561, 0));
        assert_eq!(split(100, Supply::InterState), (0, 0, 100));
        for t in 0..50 {
            let (c, s, i) = split(t, Supply::IntraState);
            assert_eq!(c + s + i, t);
        }
    }

    #[test]
    fn numbers_and_words() {
        assert_eq!(financial_year("2026-04-01 00:00:00"), "2026-27");
        assert_eq!(financial_year("2027-03-31 23:59:59"), "2026-27");
        assert_eq!(financial_year("2000-01-05"), "1999-00");
        assert_eq!(invoice_number(7, "2026-12-04 10:00:00"), "INV/2026-27/00007");
        assert_eq!(amount_in_words(453_120), "Rupees Four Thousand Five Hundred Thirty One and Twenty Paise Only");
        assert_eq!(amount_in_words(12_345_678_900), "Rupees Twelve Crore Thirty Four Lakh Fifty Six Thousand Seven Hundred Eighty Nine Only");
        assert_eq!(amount_in_words(5), "Rupees Zero and Five Paise Only");
        assert_eq!(amount_in_words(1_000_000_000_000), "Rupees One Thousand Crore Only");
        assert_eq!(state_name("27"), Some("Maharashtra"));
    }

    async fn paid_order(name: &str) -> (SqlitePool, i64) {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        let line = |product_id, qty| LineInput { product_id, qty, unit_price_paise: None };
        // Enquiry 1 is Ramesh Patil: 20 PVC pipes @ 180 and 30 elbows @ 8, 18% GST.
        let q = create_quote(&pool, 1, &[line(1, 20), line(7, 30)]).await.unwrap();
        let o = create_order(&pool, q.id).await.unwrap();
        (pool, o.id)
    }

    fn shop() -> Shop {
        Shop { name: "Shree Hardware".into(), gstin: Some("27AAPFU0939F1ZV".into()), address: Some("MG Road, Pune".into()) }
    }

    #[tokio::test]
    async fn invoice_only_after_payment() {
        let (pool, order) = paid_order("invoice-unpaid").await;
        assert!(matches!(invoice_pdf(&pool, order, &shop()).await, Err(InvoiceError::NotPaid(_))));
        assert!(matches!(invoice_pdf(&pool, 999, &shop()).await, Err(InvoiceError::NotFound(999))));
    }

    #[tokio::test]
    async fn local_sale_splits_cgst_and_sgst() {
        let (pool, order) = paid_order("invoice-local").await;
        sqlx::query("UPDATE products SET hsn = '3917' WHERE id IN (1, 7)").execute(&pool).await.unwrap();
        mark_paid(&pool, order, Some("412345678901")).await.unwrap();
        let pdf = invoice_pdf(&pool, order, &shop()).await.unwrap();
        std::fs::write(std::env::temp_dir().join("quotient-sample-invoice.pdf"), &pdf).unwrap();
        let text = String::from_utf8(pdf).unwrap();
        assert!(text.contains("TAX INVOICE - Shree Hardware"));
        let (ist,): (String,) = sqlx::query_as("SELECT date(paid_at, '+330 minutes') FROM orders WHERE id = ?")
            .bind(order)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(text.contains(&invoice_number(order, &ist)) && text.contains(&format!("Invoice date:    {ist}")));
        assert!(text.contains("Unregistered \\(B2C\\)"));
        assert!(text.contains("27 - Maharashtra"));
        assert!(text.contains("3917"));
        // 691.20 GST = 345.60 CGST + 345.60 SGST, no IGST.
        assert!(text.contains("345.60") && text.contains("4531.20"));
        assert!(text.contains("CGST") && !text.contains("(IGST"));
        assert!(text.contains("reference 412345678901"));
        assert!(text.contains("Four Thousand Five Hundred Thirty One and Twenty Paise"));
    }

    #[tokio::test]
    async fn other_state_buyer_pays_igst() {
        let (pool, order) = paid_order("invoice-igst").await;
        crate::customer::set_gstin(&pool, 1, Some("29AAGCB7383J1Z4")).await.unwrap();
        mark_paid(&pool, order, None).await.unwrap();
        let text = String::from_utf8(invoice_pdf(&pool, order, &shop()).await.unwrap()).unwrap();
        assert!(text.contains("29 - Karnataka") && text.contains("29AAGCB7383J1Z4"));
        assert!(text.contains("IGST \\(sale to another state\\)"));
        assert!(!text.contains("CGST"));
        assert!(text.contains("691.20"));
    }

}
