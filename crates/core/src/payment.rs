//! `create_payment_link` (docs/plan.md §3): a UPI deep link (`upi://pay?...`) for an
//! order's quote total, and the same link as a QR code (SVG) the customer can scan.
//! Read-only: it builds the link from stored data; sending it is a separate, approved step.

use qrcode::{QrCode, render::svg};
use serde::Serialize;
use serde_json::json;
use crate::db::SqlitePool;

use crate::DbError;
use crate::audit::{self, Actor};
use crate::order::Order;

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
    #[error("payment reference must be 1 to 64 printable characters")]
    BadReference,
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
    let (quote_id, status, payment_status, total): (i64, String, String, i64) = crate::db::query_as(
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

/// The owner saw the money arrive: mark the order `paid` and `confirmed`, and close its
/// enquiry. `reference` is the UPI transaction id (UTR) if the owner has it; it goes to the
/// audit log. Paying twice or paying a cancelled order is refused.
/// How a customer paid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    #[default]
    Upi,
    Cash,
    Card,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Upi => "upi",
            Method::Cash => "cash",
            Method::Card => "card",
        }
    }
}

/// Paid by UPI; see `mark_paid_by`.
pub async fn mark_paid(
    pool: &SqlitePool,
    order_id: i64,
    reference: Option<&str>,
) -> Result<Order, PaymentError> {
    mark_paid_by(pool, order_id, Method::Upi, reference).await
}

/// The owner records the payment: UPI (reference = UTR), cash, or card on the shop's
/// machine (reference = approval code or last digits).
pub async fn mark_paid_by(
    pool: &SqlitePool,
    order_id: i64,
    method: Method,
    reference: Option<&str>,
) -> Result<Order, PaymentError> {
    let reference = reference.map(str::trim).filter(|r| !r.is_empty());
    if reference.is_some_and(|r| r.len() > 64 || !r.chars().all(|c| c.is_ascii_graphic() || c == ' ')) {
        return Err(PaymentError::BadReference);
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let (status, payment_status, enquiry_id, total): (String, String, i64, i64) = crate::db::query_as(
        "SELECT o.status, o.payment_status, q.enquiry_id, q.total_paise
         FROM orders o JOIN quotes q ON q.id = o.quote_id WHERE o.id = ?",
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(PaymentError::OrderNotFound(order_id))?;
    if payment_status == "paid" {
        return Err(PaymentError::AlreadyPaid(order_id));
    }
    if status == "cancelled" {
        return Err(PaymentError::Cancelled(order_id));
    }

    let order: Order = crate::db::query_as(
        "UPDATE orders SET payment_status = 'paid', status = 'confirmed', paid_at = datetime('now'),
                payment_method = ?
         WHERE id = ?
         RETURNING id, quote_id, status, payment_status, paid_at, created_at",
    )
    .bind(method.as_str())
    .bind(order_id)
    .fetch_one(&mut *tx)
    .await?;
    crate::db::query("UPDATE enquiries SET status = 'closed' WHERE id = ?")
        .bind(enquiry_id)
        .execute(&mut *tx)
        .await?;
    let details = json!({ "order_id": order_id, "amount_paise": total, "method": method, "reference": reference });
    audit::record(&mut *tx, Actor::Owner, "order.paid", &details).await?;

    // Paid: nobody should be chased any more. Close waiting follow-ups and withdraw
    // reminders still in the approval queue.
    let followups = crate::db::query(
        "UPDATE followups SET status = 'cancelled'
         WHERE order_id = ? AND status IN ('scheduled', 'drafted')",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let withdrawn: Vec<(i64,)> = crate::db::query_as(
        "UPDATE approvals
         SET status = 'rejected', owner_note = 'order paid', decided_at = datetime('now')
         WHERE action_type = 'reminder' AND status = 'pending'
           AND json_extract(payload_json, '$.order_id') = ?
         RETURNING id",
    )
    .bind(order_id)
    .fetch_all(&mut *tx)
    .await?;
    if followups > 0 || !withdrawn.is_empty() {
        let ids: Vec<i64> = withdrawn.into_iter().map(|(id,)| id).collect();
        let details = json!({ "order_id": order_id, "followups": followups, "reminder_approvals": ids });
        audit::record(&mut *tx, Actor::System, "followup.cancelled", &details).await?;
    }
    tx.commit().await?;
    Ok(order)
}

/// After payment: thank the customer in their chat with the tax invoice attached.
/// The link is the owner path; a customer's link page rewrites it to their own.
pub async fn send_receipt(pool: &SqlitePool, order_id: i64) -> Result<crate::chat::ChatMessage, DbError> {
    let (customer_id, enquiry_id, total): (i64, i64, i64) = crate::db::query_as(
        "SELECT e.customer_id, e.id, q.total_paise
         FROM orders o JOIN quotes q ON q.id = o.quote_id JOIN enquiries e ON e.id = q.enquiry_id
         WHERE o.id = ?",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await?;
    let text = format!(
        "Payment of {} received for order #{order_id}. Thank you! Your tax invoice is attached.",
        crate::activity::rupees(total)
    );
    let files = crate::chat::Attachments {
        pdf_url: Some(format!("/api/orders/{order_id}/invoice.pdf")),
        ..Default::default()
    };
    let msg = crate::chat::add_outbound(pool, customer_id, &text, Some(enquiry_id), &files).await?;
    let details = json!({ "order_id": order_id, "customer_id": customer_id, "message_id": msg.id });
    audit::record(pool, Actor::System, "invoice.sent", &details).await?;
    Ok(msg)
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
        crate::db::query("UPDATE orders SET status = 'cancelled' WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(create_payment_link(&pool, id, &payee()).await, Err(PaymentError::Cancelled(_))));
        crate::db::query("UPDATE orders SET payment_status = 'paid' WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(create_payment_link(&pool, id, &payee()).await, Err(PaymentError::AlreadyPaid(_))));
    }

    #[tokio::test]
    async fn mark_paid_confirms_once_and_closes_enquiry() {
        let (pool, id) = order("pay-mark").await;
        let o = mark_paid(&pool, id, Some(" 412345678901 ")).await.unwrap();
        assert_eq!((o.status.as_str(), o.payment_status.as_str()), ("confirmed", "paid"));
        assert!(o.paid_at.is_some());
        let (enquiry,): (String,) = crate::db::query_as("SELECT status FROM enquiries WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(enquiry, "closed");
        let log = audit::list(&pool, 1).await.unwrap();
        assert_eq!((log[0].actor.as_str(), log[0].action.as_str()), ("owner", "order.paid"));
        assert_eq!(log[0].details["reference"], "412345678901");
        assert_eq!(log[0].details["amount_paise"], 424_800);

        assert!(matches!(mark_paid(&pool, id, None).await, Err(PaymentError::AlreadyPaid(_))));
        // No new link for a paid order either.
        assert!(matches!(
            create_payment_link(&pool, id, &payee()).await,
            Err(PaymentError::AlreadyPaid(_))
        ));
    }

    #[tokio::test]
    async fn mark_paid_cancels_followups_and_pending_reminders() {
        let (pool, id) = order("pay-mark-fu").await;
        let drafted = crate::followup::schedule_followup(&pool, id, 0).await.unwrap();
        let later = crate::followup::schedule_followup(&pool, id, 60).await.unwrap();
        crate::followup::draft_due(&pool).await.unwrap();
        let reminder = crate::approval::list_pending(&pool).await.unwrap().remove(0);
        assert_eq!(reminder.action_type, "reminder");

        mark_paid(&pool, id, None).await.unwrap();

        let states: Vec<_> = crate::followup::list_for_order(&pool, id)
            .await
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f.status))
            .collect();
        assert_eq!(states, [(drafted.id, "cancelled".into()), (later.id, "cancelled".into())]);
        let r = crate::approval::get_approval(&pool, reminder.id).await.unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.owner_note.as_deref()), ("rejected", Some("order paid")));
        let log = audit::list(&pool, 1).await.unwrap();
        assert_eq!(log[0].action, "followup.cancelled");
        assert_eq!(log[0].details["reminder_approvals"], json!([reminder.id]));
    }

    #[tokio::test]
    async fn cash_and_card_are_recorded() {
        let (pool, id) = order("pay-cash").await;
        mark_paid_by(&pool, id, Method::Cash, None).await.unwrap();
        let (m,): (Option<String>,) = crate::db::query_as("SELECT payment_method FROM orders WHERE id = ?")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(m.as_deref(), Some("cash"));
        assert_eq!(audit::list(&pool, 5).await.unwrap().iter().find(|e| e.action == "order.paid").unwrap().details["method"], json!("cash"));
        let listed = crate::order::list_orders(&pool, 10).await.unwrap();
        assert_eq!(listed.iter().find(|o| o.id == id).unwrap().payment_method.as_deref(), Some("cash"));
    }

    #[tokio::test]
    async fn mark_paid_refuses_missing_cancelled_and_bad_reference() {
        let (pool, id) = order("pay-mark-bad").await;
        assert!(matches!(mark_paid(&pool, 999, None).await, Err(PaymentError::OrderNotFound(999))));
        let long = "x".repeat(65);
        assert!(matches!(mark_paid(&pool, id, Some(&long)).await, Err(PaymentError::BadReference)));
        assert!(matches!(mark_paid(&pool, id, Some("ref\n1")).await, Err(PaymentError::BadReference)));
        crate::db::query("UPDATE orders SET status = 'cancelled' WHERE id = ?")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(mark_paid(&pool, id, None).await, Err(PaymentError::Cancelled(_))));
        let (paid,): (String,) = crate::db::query_as("SELECT payment_status FROM orders WHERE id = ?")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(paid, "unpaid");
    }

    #[test]
    fn vpa_and_encoding() {
        assert!(valid_vpa("shop.name-1@okaxis") && valid_vpa("98200@ybl"));
        assert!(!valid_vpa("shop") && !valid_vpa("a@b") && !valid_vpa("x y@upi") && !valid_vpa("ab@up1"));
        assert_eq!(encode("A b&c=d/é"), "A%20b%26c%3Dd%2F%C3%A9");
    }

    #[tokio::test]
    async fn receipt_goes_to_the_customer_with_the_invoice() {
        let path = std::env::temp_dir().join(format!("quotient-receipt-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = crate::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        crate::seed(&pool).await.unwrap();
        let q = crate::quote::create_quote(&pool, 1, &[crate::quote::LineInput { product_id: 1, qty: 20, unit_price_paise: None }])
            .await
            .unwrap();
        let o = crate::order::create_order(&pool, q.id).await.unwrap();
        mark_paid(&pool, o.id, None).await.unwrap();
        let m = send_receipt(&pool, o.id).await.unwrap();
        assert_eq!((m.customer_id, m.direction.as_str()), (1, "out"));
        assert_eq!(m.pdf_url, Some(format!("/api/orders/{}/invoice.pdf", o.id)));
        assert!(m.text.contains("Rs 4,248.00") && m.text.contains(&format!("order #{}", o.id)));
    }
}
