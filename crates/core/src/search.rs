//! One search across enquiries, orders, customers and products (P2/T17), for the top
//! bar's search box. Text matches names, enquiry text, SKU, HSN, phone and GSTIN;
//! "ORD-21", "order 21", "Q-9", "ENQ-7" or "#7" also jump to that record by id.

use serde::Serialize;
use crate::db::SqlitePool;

use crate::DbError;
use crate::activity::rupees;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    /// `enquiry`, `order`, `customer` or `product`.
    pub kind: &'static str,
    pub id: i64,
    pub title: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Results {
    pub query: String,
    pub enquiries: Vec<Hit>,
    pub orders: Vec<Hit>,
    pub customers: Vec<Hit>,
    pub products: Vec<Hit>,
}

/// Shortest query searched as text; shorter ones only match an exact id.
const MIN_TEXT: usize = 2;

/// An id the user typed: "ORD-21", "order 21", "#7", "Q9", "enq 7" or plain "21".
/// The kind is `None` for a bare number (every kind is tried).
fn parse_ref(q: &str) -> Option<(Option<&'static str>, i64)> {
    let q = q.trim().to_ascii_lowercase();
    let digits_at = q.find(|c: char| c.is_ascii_digit())?;
    let (prefix, num) = q.split_at(digits_at);
    let id: i64 = num.parse().ok()?;
    let prefix = prefix.trim_end_matches(['-', '#', ' ', '.']);
    let kind = match prefix {
        "" => None,
        "enq" | "enquiry" | "e" => Some("enquiry"),
        "ord" | "order" | "o" => Some("order"),
        "q" | "quote" => Some("quote"),
        "c" | "cust" | "customer" => Some("customer"),
        "p" | "product" => Some("product"),
        _ => return None,
    };
    Some((kind, id))
}

/// `%text%` for LIKE, with the user's own `%`, `_` and `\` matched literally.
fn like(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("%{escaped}%")
}

fn snippet(text: &str, max: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max {
        return one_line;
    }
    format!("{}…", one_line.chars().take(max).collect::<String>())
}

/// Up to `limit` (1 to 20) hits of each kind, best matches first.
pub async fn search(pool: &SqlitePool, query: &str, limit: i64) -> Result<Results, DbError> {
    let q = query.trim();
    let limit = limit.clamp(1, 20);
    let mut out = Results { query: q.to_owned(), ..Default::default() };
    let reference = parse_ref(q);
    let text = (q.chars().count() >= MIN_TEXT).then(|| like(q));
    if reference.is_none() && text.is_none() {
        return Ok(out);
    }
    let id_for = |kind: &str| match reference {
        Some((None, id)) => Some(id),
        Some((Some(k), id)) if k == kind => Some(id),
        _ => None,
    };
    // Phone numbers are stored as +91…; match the digits the user typed in any format.
    let digits: String = q.chars().filter(char::is_ascii_digit).collect();
    let phone = (digits.len() >= 4).then(|| format!("%{digits}%"));

    // Enquiries: by id, enquiry text or customer name.
    let rows: Vec<(i64, String, String, String)> = crate::db::query_as(
        "SELECT e.id, c.name, e.raw_text, e.status FROM enquiries e JOIN customers c ON c.id = e.customer_id
         WHERE e.id = ?1 OR e.raw_text LIKE ?2 ESCAPE '\\' OR c.name LIKE ?2 ESCAPE '\\'
         ORDER BY (e.id = ?1) DESC, e.id DESC LIMIT ?3",
    )
    .bind(id_for("enquiry"))
    .bind(&text)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    out.enquiries = rows
        .into_iter()
        .map(|(id, name, raw, status)| Hit {
            kind: "enquiry",
            id,
            title: format!("Enquiry #{id} · {name}"),
            subtitle: format!("{status} · {}", snippet(&raw, 80)),
        })
        .collect();

    // Orders: by order id, quote id ("Q-9" finds its order) or customer name.
    let rows: Vec<(i64, i64, String, i64, String, String)> = crate::db::query_as(
        "SELECT o.id, q.id, c.name, q.total_paise, o.status, o.payment_status
         FROM orders o JOIN quotes q ON q.id = o.quote_id
         JOIN enquiries e ON e.id = q.enquiry_id JOIN customers c ON c.id = e.customer_id
         WHERE o.id = ?1 OR q.id = ?2 OR c.name LIKE ?3 ESCAPE '\\'
         ORDER BY (o.id = ?1 OR q.id = ?2) DESC, o.id DESC LIMIT ?4",
    )
    .bind(id_for("order"))
    .bind(id_for("quote"))
    .bind(&text)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    out.orders = rows
        .into_iter()
        .map(|(id, quote, name, total, status, paid)| Hit {
            kind: "order",
            id,
            title: format!("Order #{id} · {name}"),
            subtitle: format!("{} · {paid} · {status} · Quote #{quote}", rupees(total)),
        })
        .collect();

    // Customers: by id, name, phone digits or GSTIN. The customer link token is never read.
    let rows: Vec<(i64, String, Option<String>, Option<String>)> = crate::db::query_as(
        "SELECT id, name, phone, gstin FROM customers
         WHERE id = ?1 OR name LIKE ?2 ESCAPE '\\' OR gstin LIKE ?2 ESCAPE '\\'
            OR replace(replace(replace(phone, '+', ''), ' ', ''), '-', '') LIKE ?3
         ORDER BY (id = ?1) DESC, name LIMIT ?4",
    )
    .bind(id_for("customer"))
    .bind(&text)
    .bind(&phone)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    out.customers = rows
        .into_iter()
        .map(|(id, name, phone, gstin)| Hit {
            kind: "customer",
            id,
            title: name,
            subtitle: [phone, gstin.map(|g| format!("GSTIN {g}"))].into_iter().flatten().collect::<Vec<_>>().join(" · "),
        })
        .collect();

    // Products: by id, name, SKU or HSN.
    let rows: Vec<(i64, String, String, i64, i64, Option<String>)> = crate::db::query_as(
        "SELECT id, name, sku, price_paise, stock_qty, hsn FROM products
         WHERE id = ?1 OR name LIKE ?2 ESCAPE '\\' OR sku LIKE ?2 ESCAPE '\\' OR hsn LIKE ?2 ESCAPE '\\'
         ORDER BY (id = ?1) DESC, name LIMIT ?3",
    )
    .bind(id_for("product"))
    .bind(&text)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    out.products = rows
        .into_iter()
        .map(|(id, name, sku, price, stock, hsn)| Hit {
            kind: "product",
            id,
            title: name,
            subtitle: [Some(sku), Some(rupees(price)), Some(format!("{stock} in stock")), hsn.map(|h| format!("HSN {h}"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
        })
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-search-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    #[test]
    fn reference_parsing() {
        assert_eq!(parse_ref("ORD-21"), Some((Some("order"), 21)));
        assert_eq!(parse_ref("order 21"), Some((Some("order"), 21)));
        assert_eq!(parse_ref("Q-1047"), Some((Some("quote"), 1047)));
        assert_eq!(parse_ref("enq #7"), Some((Some("enquiry"), 7)));
        assert_eq!(parse_ref("#7"), Some((None, 7)));
        assert_eq!(parse_ref("21"), Some((None, 21)));
        assert_eq!(parse_ref("pvc 1"), None, "text with a number is a text search");
        assert_eq!(parse_ref("pipe"), None);
    }

    #[tokio::test]
    async fn text_finds_every_kind() {
        let pool = db("text").await;
        let line = crate::quote::LineInput { product_id: 1, qty: 20, unit_price_paise: None };
        let q = crate::quote::create_quote(&pool, 1, &[line]).await.unwrap();
        let order = crate::order::create_order(&pool, q.id).await.unwrap();

        // "ramesh": the customer, his enquiries (1 and 6) and his order.
        let r = search(&pool, "Ramesh", 5).await.unwrap();
        assert_eq!(r.customers.iter().map(|h| h.id).collect::<Vec<_>>(), [1]);
        assert_eq!(r.enquiries.iter().map(|h| h.id).collect::<Vec<_>>(), [6, 1]);
        assert_eq!(r.orders[0].title, format!("Order #{} · Ramesh Patil", order.id));
        assert!(r.orders[0].subtitle.starts_with("Rs 4,248.00 · unpaid"), "{}", r.orders[0].subtitle);

        // Products by name, SKU and HSN; enquiries by their text.
        let r = search(&pool, "cement", 5).await.unwrap();
        assert_eq!(r.products.len(), 3);
        assert!(r.products[0].subtitle.contains("HSN"));
        assert_eq!(search(&pool, "elec-wire", 5).await.unwrap().products.len(), 3);
        assert_eq!(search(&pool, "8544", 5).await.unwrap().products.len(), 3, "HSN for wire");
        assert_eq!(search(&pool, "PPC", 5).await.unwrap().enquiries.iter().map(|h| h.id).collect::<Vec<_>>(), [4]);

        // Phone digits in any format.
        assert_eq!(search(&pool, "98200 11005", 5).await.unwrap().customers[0].title, "Fatima Shaikh");
    }

    #[tokio::test]
    async fn references_short_queries_and_wildcards() {
        let pool = db("refs").await;
        let line = crate::quote::LineInput { product_id: 7, qty: 1, unit_price_paise: None };
        let q = crate::quote::create_quote(&pool, 4, &[line]).await.unwrap();
        let order = crate::order::create_order(&pool, q.id).await.unwrap();

        let r = search(&pool, &format!("ORD-{}", order.id), 5).await.unwrap();
        assert_eq!(r.orders[0].id, order.id);
        assert!(r.enquiries.is_empty() && r.products.is_empty(), "an order ref only searches orders");
        let r = search(&pool, &format!("Q-{}", q.id), 5).await.unwrap();
        assert_eq!(r.orders[0].id, order.id, "a quote ref finds its order");
        // A bare number tries every kind, exact ids first.
        let r = search(&pool, "4", 5).await.unwrap();
        assert_eq!((r.enquiries[0].id, r.customers[0].id, r.products[0].id), (4, 4, 4));

        assert_eq!(search(&pool, "a", 5).await.unwrap(), Results { query: "a".into(), ..Default::default() });
        assert_eq!(search(&pool, "  ", 5).await.unwrap().products.len(), 0);
        // % and _ are literal, not wildcards.
        assert!(search(&pool, "%%", 5).await.unwrap().products.is_empty());
        assert!(search(&pool, "__", 5).await.unwrap().customers.is_empty());
        assert_eq!(search(&pool, "pipe", 2).await.unwrap().products.len(), 2, "limit per kind");
    }

    #[tokio::test]
    async fn customer_link_tokens_never_appear() {
        let pool = db("token").await;
        crate::db::query("UPDATE customers SET link_token = 'tok-secret-123' WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        let r = search(&pool, "tok-secret", 5).await.unwrap();
        assert!(r.customers.is_empty(), "tokens are not searchable");
        let all = serde_json::to_string(&search(&pool, "Ramesh", 5).await.unwrap()).unwrap();
        assert!(!all.contains("tok-secret"));
    }
}
