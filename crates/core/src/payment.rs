//! `create_payment_link` (docs/plan.md §3): a UPI deep link (`upi://pay?...`) for an
//! order's quote total, and the same link as a QR code (SVG) the customer can scan.
//! Read-only: it builds the link from stored data; sending it is a separate, approved step.

use qrcode::{QrCode, render::svg};
use serde::Serialize;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

/// Who gets paid: the shop's UPI id (VPA) and display name.
#[derive(Debug, Clone)]
pub struct Payee {
    pub vpa: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaymentLink {
    pub order_id: i64,
    pub amount_paise: i64,
    pub upi_url: String,
    pub qr_svg: String,
}

#[derive(Debug, thiserror::Error)]
pub enum PaymentError {
    #[error("order {0} not found")]
    OrderNotFound(i64),
    #[error("order {0} is already paid")]
    AlreadyPaid(i64),
    #[error("order {0} is cancelled")]
    Cancelled(i64),
    #[error("shop UPI id {0:?} is not a valid VPA (name@bank)")]
    InvalidVpa(String),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// A VPA is `handle@provider`: handle of letters, digits and `. _ -`; provider of letters.
pub fn valid_vpa(vpa: &str) -> bool {
    let Some((handle, provider)) = vpa.split_once('@') else {
        return false;
    };
    (2..=256).contains(&handle.len())
        && handle.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && (2..=64).contains(&provider.len())
        && provider.chars().all(|c| c.is_ascii_alphabetic())
}

/// Percent-encode a query value: keep RFC 3986 unreserved characters, encode the rest.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// UPI link and QR for an open, unpaid order, for its quote total.
pub async fn create_payment_link(
    pool: &SqlitePool,
    order_id: i64,
    payee: &Payee,
) -> Result<PaymentLink, PaymentError> {
    if !valid_vpa(&payee.vpa) {
        return Err(PaymentError::InvalidVpa(payee.vpa.clone()));
    }
    let (quote_id, status, payment_status, total): (i64, String, String, i64) = sqlx::query_as(
        "SELECT o.quote_id, o.status, o.payment_status, q.total_paise
         FROM orders o JOIN quotes q ON q.id = o.quote_id WHERE o.id = ?",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?
    .ok_or(PaymentError::OrderNotFound(order_id))?;
    if payment_status == "paid" {
        return Err(PaymentError::AlreadyPaid(order_id));
    }
    if status == "cancelled" {
        return Err(PaymentError::Cancelled(order_id));
    }

    // NPCI UPI linking spec: pa payee VPA, pn payee name, am amount in rupees with two
    // decimals, cu currency, tn note shown to the payer, tr our reference for matching.
    // '@' stays literal in pa, as UPI apps expect.
    let upi_url = format!(
        "upi://pay?pa={}&pn={}&am={}.{:02}&cu=INR&tn={}&tr={}",
        payee.vpa,
        encode(&payee.name),
        total / 100,
        total % 100,
        encode(&format!("Quote {quote_id}")),
        encode(&format!("QTN-ORD-{order_id}")),
    );
    let qr_svg = QrCode::new(upi_url.as_bytes())
        .expect("a UPI link is far below QR capacity")
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .build();
    Ok(PaymentLink { order_id, amount_paise: total, upi_url, qr_svg })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order::create_order;
    use crate::quote::{LineInput, create_quote};
    use crate::{connect, seed};

    async fn order(name: &str) -> (SqlitePool, i64) {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        // 20 x PVC pipe @ Rs 180 at 18%: 3600.00 + 648.00 = 4248.00
        let line = LineInput { product_id: 1, qty: 20, unit_price_paise: None };
        let q = create_quote(&pool, 1, &[line]).await.unwrap();
        let o = create_order(&pool, q.id).await.unwrap();
        (pool, o.id)
    }

    fn payee() -> Payee {
        Payee { vpa: "shreehardware@okicici".into(), name: "Shree Hardware & Sons".into() }
    }

    #[tokio::test]
    async fn link_and_qr_for_open_order() {
        let (pool, id) = order("pay-ok").await;
        let link = create_payment_link(&pool, id, &payee()).await.unwrap();
        assert_eq!(link.amount_paise, 424_800);
        assert_eq!(
            link.upi_url,
            format!(
                "upi://pay?pa=shreehardware@okicici&pn=Shree%20Hardware%20%26%20Sons&am=4248.00\
                 &cu=INR&tn=Quote%201&tr=QTN-ORD-{id}"
            )
        );
        assert!(link.qr_svg.contains("<svg") && link.qr_svg.contains("</svg>"));
        // Kept for a manual scan check: zbarimg after rendering <tmp>/quotient-sample-upi.svg
        std::fs::write(std::env::temp_dir().join("quotient-sample-upi.svg"), &link.qr_svg).unwrap();
    }

    #[tokio::test]
    async fn refuses_paid_cancelled_missing_and_bad_vpa() {
        let (pool, id) = order("pay-bad").await;
        let bad = Payee { vpa: "not a vpa".into(), name: "x".into() };
        assert!(matches!(
            create_payment_link(&pool, id, &bad).await,
            Err(PaymentError::InvalidVpa(_))
        ));
        assert!(matches!(
            create_payment_link(&pool, 999, &payee()).await,
            Err(PaymentError::OrderNotFound(999))
        ));
        sqlx::query("UPDATE orders SET status = 'cancelled' WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(create_payment_link(&pool, id, &payee()).await, Err(PaymentError::Cancelled(_))));
        sqlx::query("UPDATE orders SET payment_status = 'paid' WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(create_payment_link(&pool, id, &payee()).await, Err(PaymentError::AlreadyPaid(_))));
    }

    #[test]
    fn vpa_and_encoding() {
        assert!(valid_vpa("shop.name-1@okaxis") && valid_vpa("98200@ybl"));
        assert!(!valid_vpa("shop") && !valid_vpa("a@b") && !valid_vpa("x y@upi") && !valid_vpa("ab@up1"));
        assert_eq!(encode("A b&c=d/é"), "A%20b%26c%3Dd%2F%C3%A9");
    }
}
