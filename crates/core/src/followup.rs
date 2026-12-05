//! Payment follow-ups (docs/plan.md §2): an open, unpaid order gets a reminder due a few
//! minutes after it was created; when it falls due, the reminder is drafted for the owner.

use serde::Serialize;
use serde_json::json;
use crate::db::SqlitePool;

use crate::DbError;
use crate::approval::{self, ActionType};
use crate::audit::{self, Actor};
use crate::chat::{self, Attachments, ChatMessage};
use crate::payment::{self, Payee};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Followup {
    pub id: i64,
    pub order_id: i64,
    /// UTC `YYYY-MM-DD HH:MM:SS`, comparable with `datetime('now')`.
    pub due_at: String,
    /// `scheduled`, `drafted`, `sent` or `cancelled`.
    pub status: String,
}

/// Queue a reminder for `order_id`, due `delay_minutes` from now. The agent's
/// `schedule_followup` tool. Fails if the order does not exist (foreign key).
pub async fn schedule_followup(
    pool: &SqlitePool,
    order_id: i64,
    delay_minutes: i64,
) -> Result<Followup, DbError> {
    crate::db::query_as(
        "INSERT INTO followups (order_id, due_at)
         VALUES (?, datetime('now', printf('%+d minutes', ?)))
         RETURNING id, order_id, due_at, status",
    )
    .bind(order_id)
    .bind(delay_minutes)
    .fetch_one(pool)
    .await
}

/// Give every open, unpaid order that has no follow-up yet one reminder, due
/// `delay_minutes` after the order was created. Returns how many were scheduled.
pub async fn schedule_unpaid(pool: &SqlitePool, delay_minutes: i64) -> Result<u64, DbError> {
    let done = crate::db::query(
        "INSERT INTO followups (order_id, due_at)
         SELECT o.id, datetime(o.created_at, printf('%+d minutes', ?))
         FROM orders o
         WHERE o.status = 'open' AND o.payment_status = 'unpaid'
           AND NOT EXISTS (SELECT 1 FROM followups f WHERE f.order_id = o.id)",
    )
    .bind(delay_minutes)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// What happened to one due follow-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Drafted {
    /// The reminder is waiting in the approval queue.
    Reminder { followup_id: i64, approval_id: i64 },
    /// The order was paid or cancelled before the reminder fell due.
    Cancelled { followup_id: i64 },
}

#[derive(crate::db::FromRow)]
struct Due {
    id: i64,
    order_id: i64,
    order_status: String,
    payment_status: String,
    quote_id: i64,
    enquiry_id: i64,
    total_paise: i64,
    customer_id: i64,
    customer_name: String,
}

/// Turn every follow-up that is due into a `reminder` approval for the owner, or cancel
/// it if the order no longer needs one. Each follow-up is handled in its own IMMEDIATE
/// transaction that re-checks `scheduled`, so two scheduler ticks cannot draft it twice.
pub async fn draft_due(pool: &SqlitePool) -> Result<Vec<Drafted>, DbError> {
    draft(pool, None).await
}

/// Draft the due follow-ups, or only follow-up `only` whatever its due time.
async fn draft(pool: &SqlitePool, only: Option<i64>) -> Result<Vec<Drafted>, DbError> {
    let due: Vec<Due> = crate::db::query_as(
        "SELECT f.id, f.order_id, o.status AS order_status, o.payment_status,
                q.id AS quote_id, q.enquiry_id, q.total_paise,
                c.id AS customer_id, c.name AS customer_name
         FROM followups f
         JOIN orders o ON o.id = f.order_id
         JOIN quotes q ON q.id = o.quote_id
         JOIN enquiries e ON e.id = q.enquiry_id
         JOIN customers c ON c.id = e.customer_id
         WHERE f.status = 'scheduled'
           AND ((?1 IS NULL AND f.due_at <= datetime('now')) OR f.id = ?1)
         ORDER BY f.due_at, f.id",
    )
    .bind(only)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(due.len());
    for d in due {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let still_scheduled: Option<(i64,)> =
            crate::db::query_as("SELECT id FROM followups WHERE id = ? AND status = 'scheduled'")
                .bind(d.id)
                .fetch_optional(&mut *tx)
                .await?;
        if still_scheduled.is_none() {
            continue;
        }
        if d.payment_status == "paid" || d.order_status == "cancelled" {
            crate::db::query("UPDATE followups SET status = 'cancelled' WHERE id = ?")
                .bind(d.id)
                .execute(&mut *tx)
                .await?;
            let details = json!({ "followup_id": d.id, "order_id": d.order_id });
            audit::record(&mut *tx, Actor::System, "followup.cancelled", &details).await?;
            tx.commit().await?;
            out.push(Drafted::Cancelled { followup_id: d.id });
            continue;
        }

        let message = format!(
            "Hi {}, a gentle reminder that {} for quote {} is still pending. \
             Please pay using the UPI link below, or in cash or by card at the shop. Thank you!",
            d.customer_name,
            crate::activity::rupees(d.total_paise),
            d.quote_id
        );
        let payload = json!({
            "followup_id": d.id,
            "order_id": d.order_id,
            "quote_id": d.quote_id,
            "enquiry_id": d.enquiry_id,
            "customer_id": d.customer_id,
            "amount_paise": d.total_paise,
            "customer_message": message,
        });
        let a =
            approval::request_approval_in(&mut tx, Actor::System, ActionType::Reminder, &payload)
                .await?;
        crate::db::query("UPDATE followups SET status = 'drafted' WHERE id = ?")
            .bind(d.id)
            .execute(&mut *tx)
            .await?;
        let details = json!({ "followup_id": d.id, "order_id": d.order_id, "approval_id": a.id });
        audit::record(&mut *tx, Actor::System, "followup.drafted", &details).await?;
        tx.commit().await?;
        out.push(Drafted::Reminder { followup_id: d.id, approval_id: a.id });
    }
    Ok(out)
}

#[derive(Debug, thiserror::Error)]
pub enum ReminderError {
    #[error("approval {0} not found")]
    NotFound(i64),
    #[error("approval {0} is not an approved payment reminder")]
    NotApprovedReminder(i64),
    #[error("reminder for follow-up {0} was already sent or closed")]
    Closed(i64),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Send an approved (or edited) reminder to the customer's chat, with the UPI link and
/// QR when the shop's UPI id is set, and mark its follow-up `sent`. Sends at most once.
pub async fn send_reminder(
    pool: &SqlitePool,
    approval_id: i64,
    payee: Option<&Payee>,
) -> Result<ChatMessage, ReminderError> {
    let a = approval::get_approval(pool, approval_id)
        .await?
        .ok_or(ReminderError::NotFound(approval_id))?;
    let p = &a.payload;
    let (Some(followup_id), Some(order_id), Some(customer_id), Some(text)) = (
        p["followup_id"].as_i64(),
        p["order_id"].as_i64(),
        p["customer_id"].as_i64(),
        p["customer_message"].as_str(),
    ) else {
        return Err(ReminderError::NotApprovedReminder(approval_id));
    };
    if a.action_type != "reminder" || !matches!(a.status.as_str(), "approved" | "edited") {
        return Err(ReminderError::NotApprovedReminder(approval_id));
    }
    // Claim the follow-up first so a double click cannot send twice.
    let claimed = crate::db::query("UPDATE followups SET status = 'sent' WHERE id = ? AND status = 'drafted'")
        .bind(followup_id)
        .execute(pool)
        .await?
        .rows_affected();
    if claimed == 0 {
        return Err(ReminderError::Closed(followup_id));
    }

    let mut files = Attachments::default();
    let mut body = text.to_owned();
    if let Some(payee) = payee
        && let Ok(link) = payment::create_payment_link(pool, order_id, payee).await
    {
        files.upi_url = Some(link.upi_url);
        files.qr_url = Some(format!("/api/orders/{order_id}/payment-qr.svg"));
        body.push_str("\nPay by UPI with the link or QR code below.");
    }
    let enquiry_id = p["enquiry_id"].as_i64();
    let msg = match chat::add_outbound(pool, customer_id, &body, enquiry_id, &files).await {
        Ok(m) => m,
        Err(e) => {
            // Not sent after all: put the follow-up back so it can be retried.
            crate::db::query("UPDATE followups SET status = 'drafted' WHERE id = ?")
                .bind(followup_id)
                .execute(pool)
                .await?;
            return Err(e.into());
        }
    };
    let details = json!({
        "followup_id": followup_id,
        "order_id": order_id,
        "approval_id": approval_id,
        "message_id": msg.id,
        "upi_url": files.upi_url,
    });
    audit::record(pool, Actor::System, "followup.sent", &details).await?;
    Ok(msg)
}

#[derive(Debug, thiserror::Error)]
pub enum RemindError {
    #[error("order {0} not found")]
    OrderNotFound(i64),
    #[error("order {0} is already paid")]
    AlreadyPaid(i64),
    #[error("order {0} is cancelled")]
    Cancelled(i64),
    #[error(transparent)]
    Approval(#[from] approval::ApprovalError),
    #[error(transparent)]
    Reminder(#[from] ReminderError),
    #[error(transparent)]
    Db(#[from] DbError),
}

/// The owner presses "Send reminder" on an unpaid order: the press is the approval. Reuses
/// a reminder already waiting for approval for this order, or drafts one now, then records
/// the owner's approval and sends it (with the UPI link when a payee is set), so the
/// audit trail and the send-once guarantees are the same as for a scheduled reminder.
pub async fn remind_now(
    pool: &SqlitePool,
    order_id: i64,
    payee: Option<&Payee>,
) -> Result<ChatMessage, RemindError> {
    let (status, payment): (String, String) =
        crate::db::query_as("SELECT status, payment_status FROM orders WHERE id = ?")
            .bind(order_id)
            .fetch_optional(pool)
            .await?
            .ok_or(RemindError::OrderNotFound(order_id))?;
    if payment == "paid" {
        return Err(RemindError::AlreadyPaid(order_id));
    }
    if status == "cancelled" {
        return Err(RemindError::Cancelled(order_id));
    }
    let waiting: Option<(i64,)> = crate::db::query_as(
        "SELECT id FROM approvals WHERE action_type = 'reminder' AND status = 'pending'
           AND json_extract(payload_json, '$.order_id') = ? ORDER BY id LIMIT 1",
    )
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    let approval_id = match waiting {
        Some((id,)) => id,
        None => {
            let f = schedule_followup(pool, order_id, 0).await?;
            match draft(pool, Some(f.id)).await?.as_slice() {
                [Drafted::Reminder { approval_id, .. }] => *approval_id,
                // Paid or cancelled between the check and the draft.
                _ => return Err(RemindError::AlreadyPaid(order_id)),
            }
        }
    };
    let note = Some("Sent from the Orders page".to_owned());
    approval::decide(pool, approval_id, approval::Decision::Approve { note }).await?;
    Ok(send_reminder(pool, approval_id, payee).await?)
}

/// Send a reminder that was just drafted without waiting for the owner: payment
/// reminders go straight to the customer's chat (with the UPI link when a payee is set).
pub async fn send_drafted(
    pool: &SqlitePool,
    approval_id: i64,
    payee: Option<&Payee>,
) -> Result<ChatMessage, RemindError> {
    let note = Some("Sent automatically when the payment fell due".to_owned());
    approval::decide(pool, approval_id, approval::Decision::Approve { note }).await?;
    Ok(send_reminder(pool, approval_id, payee).await?)
}

pub async fn list_for_order(pool: &SqlitePool, order_id: i64) -> Result<Vec<Followup>, DbError> {
    crate::db::query_as(
        "SELECT id, order_id, due_at, status FROM followups WHERE order_id = ? ORDER BY id",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::order::create_order;
    use crate::quote::{LineInput, create_quote};
    use crate::{connect, seed};

    /// Seeded DB with one open, unpaid order for seed enquiry 1 (Ramesh Patil).
    pub(crate) async fn with_order(name: &str) -> (SqlitePool, i64) {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        let line = LineInput { product_id: 1, qty: 20, unit_price_paise: None };
        let q = create_quote(&pool, 1, &[line]).await.unwrap();
        let o = create_order(&pool, q.id).await.unwrap();
        (pool, o.id)
    }

    #[tokio::test]
    async fn schedule_followup_sets_due_time() {
        let (pool, order) = with_order("fu-schedule").await;
        let f = schedule_followup(&pool, order, 5).await.unwrap();
        assert_eq!((f.order_id, f.status.as_str()), (order, "scheduled"));
        let (minutes,): (i64,) = crate::db::query_as(
            "SELECT CAST(round((julianday(?) - julianday('now')) * 1440) AS INTEGER)",
        )
        .bind(&f.due_at)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(minutes, 5);
        assert!(schedule_followup(&pool, 999, 5).await.is_err());
    }

    #[tokio::test]
    async fn schedule_unpaid_once_per_open_unpaid_order() {
        let (pool, order) = with_order("fu-unpaid").await;
        assert_eq!(schedule_unpaid(&pool, 3).await.unwrap(), 1);
        assert_eq!(schedule_unpaid(&pool, 3).await.unwrap(), 0, "already has one");
        assert_eq!(list_for_order(&pool, order).await.unwrap().len(), 1);

        // A paid order gets none.
        let line = LineInput { product_id: 7, qty: 1, unit_price_paise: None };
        let q = create_quote(&pool, 1, &[line]).await.unwrap();
        let paid = create_order(&pool, q.id).await.unwrap();
        crate::db::query("UPDATE orders SET payment_status = 'paid' WHERE id = ?")
            .bind(paid.id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(schedule_unpaid(&pool, 3).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn due_followup_becomes_reminder_approval_once() {
        let (pool, order) = with_order("fu-draft").await;
        let later = schedule_followup(&pool, order, 60).await.unwrap();
        let now = schedule_followup(&pool, order, 0).await.unwrap();

        let drafted = draft_due(&pool).await.unwrap();
        let [Drafted::Reminder { followup_id, approval_id }] = drafted[..] else {
            panic!("{drafted:?}")
        };
        assert_eq!(followup_id, now.id);
        let a = approval::get_approval(&pool, approval_id).await.unwrap().unwrap();
        assert_eq!((a.action_type.as_str(), a.status.as_str()), ("reminder", "pending"));
        assert_eq!(a.payload["order_id"], order);
        // 20 x Rs 180 + 18% GST = Rs 4,248.00, to seed customer Ramesh Patil.
        let msg = a.payload["customer_message"].as_str().unwrap();
        assert!(msg.starts_with("Hi Ramesh Patil,") && msg.contains("Rs 4,248.00"), "{msg}");

        let states: Vec<_> = list_for_order(&pool, order).await.unwrap();
        assert_eq!(
            states.iter().map(|f| (f.id, f.status.as_str())).collect::<Vec<_>>(),
            [(later.id, "scheduled"), (now.id, "drafted")]
        );
        assert!(draft_due(&pool).await.unwrap().is_empty(), "drafted only once");

        // Rejecting the reminder closes its follow-up.
        let reason = approval::Decision::Reject { reason: "paid in cash".into() };
        approval::decide(&pool, approval_id, reason).await.unwrap();
        let f = list_for_order(&pool, order).await.unwrap();
        assert_eq!(f[1].status, "cancelled");
    }

    #[tokio::test]
    async fn approved_reminder_is_sent_once_with_upi_link() {
        let (pool, order) = with_order("fu-send").await;
        schedule_followup(&pool, order, 0).await.unwrap();
        let [Drafted::Reminder { followup_id, approval_id }] = draft_due(&pool).await.unwrap()[..]
        else {
            panic!()
        };
        // Not approved yet.
        assert!(matches!(
            send_reminder(&pool, approval_id, None).await,
            Err(ReminderError::NotApprovedReminder(_))
        ));
        approval::decide(&pool, approval_id, approval::Decision::Approve { note: None })
            .await
            .unwrap();
        let payee = Payee { vpa: "shop@okaxis".into(), name: "Shop".into() };
        let msg = send_reminder(&pool, approval_id, Some(&payee)).await.unwrap();
        assert!(msg.text.starts_with("Hi Ramesh Patil,") && msg.text.contains("Pay by UPI"));
        assert!(msg.upi_url.as_deref().unwrap().starts_with("upi://pay?pa=shop@okaxis&"));
        assert_eq!(msg.qr_url.as_deref(), Some(format!("/api/orders/{order}/payment-qr.svg").as_str()));
        assert_eq!(list_for_order(&pool, order).await.unwrap()[0].status, "sent");
        assert_eq!(audit::list(&pool, 1).await.unwrap()[0].action, "followup.sent");

        assert!(matches!(
            send_reminder(&pool, approval_id, Some(&payee)).await,
            Err(ReminderError::Closed(f)) if f == followup_id
        ));
        assert!(matches!(send_reminder(&pool, 999, None).await, Err(ReminderError::NotFound(999))));
    }

    #[tokio::test]
    async fn due_followup_for_paid_order_is_cancelled() {
        let (pool, order) = with_order("fu-paid").await;
        schedule_followup(&pool, order, 0).await.unwrap();
        crate::db::query("UPDATE orders SET payment_status = 'paid' WHERE id = ?")
            .bind(order)
            .execute(&pool)
            .await
            .unwrap();
        let drafted = draft_due(&pool).await.unwrap();
        assert!(matches!(drafted[..], [Drafted::Cancelled { .. }]));
        assert!(approval::list_pending(&pool).await.unwrap().is_empty());
        let log = audit::list(&pool, 5).await.unwrap();
        assert_eq!((log[0].actor.as_str(), log[0].action.as_str()), ("system", "followup.cancelled"));
    }

    #[tokio::test]
    async fn remind_now_sends_once_per_press_and_reuses_a_waiting_draft() {
        let (pool, order) = with_order("fu-now").await;
        let payee = Payee { vpa: "shop@okaxis".into(), name: "Shop".into() };
        // No follow-up yet: drafts, approves and sends in one press.
        let msg = remind_now(&pool, order, Some(&payee)).await.unwrap();
        assert!(msg.text.starts_with("Hi Ramesh Patil,") && msg.upi_url.is_some());
        let f = list_for_order(&pool, order).await.unwrap();
        assert_eq!(f.iter().map(|f| f.status.as_str()).collect::<Vec<_>>(), ["sent"]);
        let log: Vec<String> = audit::list(&pool, 10).await.unwrap().into_iter().map(|e| e.action).collect();
        assert!(log.contains(&"approval.approved".to_owned()) && log.contains(&"followup.sent".to_owned()));

        // A scheduled reminder already waiting for approval is used, not a second one.
        schedule_followup(&pool, order, 0).await.unwrap();
        draft_due(&pool).await.unwrap();
        assert_eq!(approval::list_pending(&pool).await.unwrap().len(), 1);
        remind_now(&pool, order, None).await.unwrap();
        assert!(approval::list_pending(&pool).await.unwrap().is_empty());
        assert_eq!(list_for_order(&pool, order).await.unwrap().len(), 2, "no extra follow-up");

        // Paid or unknown orders are refused.
        crate::payment::mark_paid(&pool, order, None).await.unwrap();
        assert!(matches!(remind_now(&pool, order, None).await, Err(RemindError::AlreadyPaid(_))));
        assert!(matches!(remind_now(&pool, 999, None).await, Err(RemindError::OrderNotFound(999))));
    }
}
