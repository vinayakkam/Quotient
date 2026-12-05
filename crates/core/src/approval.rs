//! Owner approval queue (docs/plan.md §4): the agent files a request, the owner
//! approves, edits or rejects it, and the agent reads the decision back.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use crate::db::{SqliteConnection, SqlitePool};

use crate::DbError;
use crate::audit::{self, Actor};
use crate::order::{self, OrderError};

/// Actions that always need the owner. Matches the CHECK in `schema.sql`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionType {
    SendQuote,
    Discount,
    PaymentLink,
    Reminder,
}

impl ActionType {
    fn as_str(self) -> &'static str {
        match self {
            Self::SendQuote => "send_quote",
            Self::Discount => "discount",
            Self::PaymentLink => "payment_link",
            Self::Reminder => "reminder",
        }
    }
}

/// The owner's decision. An edit is merged into the payload (JSON merge patch: its keys
/// replace the same keys, arrays whole, other keys such as ids are kept); the agent
/// re-plans from the result.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    Approve {
        note: Option<String>,
    },
    Edit {
        payload: Value,
        note: Option<String>,
    },
    Reject {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Approval {
    pub id: i64,
    pub action_type: String,
    pub payload: Value,
    /// `pending`, `approved`, `edited` or `rejected`.
    pub status: String,
    pub owner_note: Option<String>,
    pub created_at: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ApprovalError {
    #[error("approval {0} not found")]
    NotFound(i64),
    #[error("approval {id} was already {status}")]
    AlreadyDecided { id: i64, status: String },
    #[error("{0}")]
    Invalid(&'static str),
    /// Approving a quote could not reserve its stock; the approval stays pending.
    #[error(transparent)]
    Order(#[from] OrderError),
    #[error(transparent)]
    Db(#[from] DbError),
}

#[derive(crate::db::FromRow)]
struct Row {
    id: i64,
    action_type: String,
    payload_json: String,
    status: String,
    owner_note: Option<String>,
    created_at: String,
    decided_at: Option<String>,
}

impl From<Row> for Approval {
    fn from(r: Row) -> Self {
        Approval {
            id: r.id,
            action_type: r.action_type,
            // Only this module writes payload_json, always from a serde_json::Value.
            payload: serde_json::from_str(&r.payload_json).unwrap_or(Value::Null),
            status: r.status,
            owner_note: r.owner_note,
            created_at: r.created_at,
            decided_at: r.decided_at,
        }
    }
}

/// Column list as a macro so queries stay `&'static str` (sqlx 0.9 rejects runtime SQL).
macro_rules! columns {
    () => {
        "id, action_type, payload_json, status, owner_note, created_at, decided_at"
    };
}

/// Put an action in the queue as `pending`. Called by the agent's `request_approval` tool.
pub async fn request_approval(
    pool: &SqlitePool,
    action_type: ActionType,
    payload: &Value,
) -> Result<Approval, DbError> {
    let mut tx = pool.begin().await?;
    let a = request_approval_in(&mut tx, Actor::Agent, action_type, payload).await?;
    tx.commit().await?;
    Ok(a)
}

/// `request_approval` on the caller's connection or transaction, logged as `actor`.
pub async fn request_approval_in(
    conn: &mut SqliteConnection,
    actor: Actor,
    action_type: ActionType,
    payload: &Value,
) -> Result<Approval, DbError> {
    let row: Row = crate::db::query_as(concat!(
        "INSERT INTO approvals (action_type, payload_json) VALUES (?, ?) RETURNING ",
        columns!()
    ))
    .bind(action_type.as_str())
    .bind(payload.to_string())
    .fetch_one(&mut *conn)
    .await?;
    let details = json!({ "approval_id": row.id, "action_type": action_type.as_str() });
    audit::record(&mut *conn, actor, "approval.requested", &details).await?;
    Ok(row.into())
}

/// Pending approvals, oldest first.
pub async fn list_pending(pool: &SqlitePool) -> Result<Vec<Approval>, DbError> {
    let rows: Vec<Row> = crate::db::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE status = 'pending' ORDER BY id"
    ))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// A pending approval with the name of the customer it is for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PendingApproval {
    #[serde(flatten)]
    pub approval: Approval,
    pub customer: Option<String>,
}

/// The customer an approval's payload is about: named directly, or found through its
/// enquiry, or through its order's quote.
async fn payload_customer(pool: &SqlitePool, payload: &Value) -> Result<Option<String>, DbError> {
    let row: Option<(Option<String>,)> = crate::db::query_as(
        "SELECT COALESCE(
            (SELECT name FROM customers WHERE id = ?1),
            (SELECT c.name FROM enquiries e JOIN customers c ON c.id = e.customer_id WHERE e.id = ?2),
            (SELECT c.name FROM orders o JOIN quotes q ON q.id = o.quote_id
               JOIN enquiries e ON e.id = q.enquiry_id JOIN customers c ON c.id = e.customer_id
             WHERE o.id = ?3))",
    )
    .bind(payload["customer_id"].as_i64())
    .bind(payload["enquiry_id"].as_i64())
    .bind(payload["order_id"].as_i64())
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(n,)| n))
}

/// The `limit` (1 to 200) most recently decided approvals, newest decision first, with
/// their customer.
pub async fn list_decided_with_customer(
    pool: &SqlitePool,
    limit: i64,
) -> Result<Vec<PendingApproval>, DbError> {
    let rows: Vec<Row> = crate::db::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE status != 'pending' ORDER BY decided_at DESC, id DESC LIMIT ?"
    ))
    .bind(limit.clamp(1, 200))
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let approval: Approval = row.into();
        let customer = payload_customer(pool, &approval.payload).await?;
        out.push(PendingApproval { approval, customer });
    }
    Ok(out)
}

/// `list_pending` with each approval's customer, for the dashboard and approvals list.
pub async fn list_pending_with_customer(pool: &SqlitePool) -> Result<Vec<PendingApproval>, DbError> {
    let mut out = Vec::new();
    for approval in list_pending(pool).await? {
        let customer = payload_customer(pool, &approval.payload).await?;
        out.push(PendingApproval { approval, customer });
    }
    Ok(out)
}

pub async fn get_approval(pool: &SqlitePool, id: i64) -> Result<Option<Approval>, DbError> {
    let row: Option<Row> = crate::db::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE id = ?"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Into::into))
}

/// Record the owner's decision. Only a `pending` approval can be decided, once; the
/// whole decision runs in one IMMEDIATE transaction, so two clicks cannot both win.
/// Every decision is written to the audit log in that transaction.
/// Approving a `send_quote` also reserves stock and creates the order (`order::reserve_stock`).
pub async fn decide(
    pool: &SqlitePool,
    id: i64,
    decision: Decision,
) -> Result<Approval, ApprovalError> {
    let (status, payload, note) = match decision {
        Decision::Approve { note } => ("approved", None, note),
        Decision::Edit { payload, note } => {
            if !payload.is_object() {
                return Err(ApprovalError::Invalid(
                    "edited payload must be a JSON object",
                ));
            }
            ("edited", Some(payload.to_string()), note)
        }
        Decision::Reject { reason } => {
            if reason.trim().is_empty() {
                return Err(ApprovalError::Invalid("reject needs a reason"));
            }
            ("rejected", None, Some(reason))
        }
    };

    // IMMEDIATE takes the write lock now, so the read below and the update cannot
    // interleave with another decision on the same approval.
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let current: Row = crate::db::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE id = ?"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApprovalError::NotFound(id))?;
    if current.status != "pending" {
        return Err(ApprovalError::AlreadyDecided {
            id,
            status: current.status,
        });
    }
    let before: Approval = current.into();

    let a: Approval = crate::db::query_as::<Row>(concat!(
        "UPDATE approvals
         SET status = ?, payload_json = COALESCE(json_patch(payload_json, ?), payload_json), owner_note = ?,
             decided_at = datetime('now')
         WHERE id = ?
         RETURNING ",
        columns!()
    ))
    .bind(status)
    .bind(payload)
    .bind(note)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?
    .into();

    let mut details = json!({
        "approval_id": id,
        "action_type": a.action_type,
        "note": a.owner_note,
        "payload": a.payload,
    });
    if a.status == "edited" {
        details["payload_before"] = before.payload;
    }
    // Approving a quote reserves its stock and opens the order in the same
    // transaction: if stock is short, nothing changes and it stays pending.
    if a.status == "approved" && a.action_type == "send_quote" {
        let quote_id = a.payload["quote_id"]
            .as_i64()
            .ok_or(ApprovalError::Invalid("send_quote payload has no quote_id"))?;
        // A quote the customer added items to replaces the earlier one: release that
        // first, so its items are not held twice.
        let replaces: Option<(Option<i64>,)> = crate::db::query_as(
            "SELECT e.replaces_quote_id FROM quotes q JOIN enquiries e ON e.id = q.enquiry_id WHERE q.id = ?",
        )
        .bind(quote_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((Some(old),)) = replaces {
            details["replaced_quote_id"] = json!(old);
            details["cancelled_order_id"] = json!(order::cancel_for_replacement(&mut tx, old).await?);
        }
        let order = order::reserve_stock(&mut tx, quote_id).await?;
        details["order_id"] = json!(order.id);
    }
    // A rejected reminder is not sent: its follow-up is closed.
    if a.status == "rejected"
        && a.action_type == "reminder"
        && let Some(followup_id) = a.payload["followup_id"].as_i64()
    {
        crate::db::query("UPDATE followups SET status = 'cancelled' WHERE id = ?")
            .bind(followup_id)
            .execute(&mut *tx)
            .await?;
    }
    audit::record(
        &mut *tx,
        Actor::Owner,
        &format!("approval.{}", a.status),
        &details,
    )
    .await?;
    tx.commit().await?;
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect;
    use serde_json::json;

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        crate::seed(&pool).await.unwrap();
        pool
    }

    /// A draft quote for seed enquiry 1: `qty` of product 14 (10 in stock).
    async fn quote_id(pool: &SqlitePool, qty: i64) -> i64 {
        let line = crate::quote::LineInput {
            product_id: 14,
            qty,
            unit_price_paise: None,
        };
        crate::quote::create_quote(pool, 1, &[line])
            .await
            .unwrap()
            .id
    }

    /// Quote A (4 of product 14) approved, then the customer adds items: quote B (8 of it)
    /// on an enquiry that replaces A. Returns (A, B's approval id).
    async fn replaced(pool: &SqlitePool) -> (i64, i64) {
        let a = quote_id(pool, 4).await;
        let first = request_approval(pool, ActionType::SendQuote, &json!({"quote_id": a})).await.unwrap();
        decide(pool, first.id, Decision::Approve { note: None }).await.unwrap();
        let (customer,): (i64,) = crate::db::query_as("SELECT customer_id FROM enquiries WHERE id = 1")
            .fetch_one(pool)
            .await
            .unwrap();
        let e = crate::enquiry::create_enquiry(pool, customer, "more").await.unwrap();
        crate::enquiry::set_replaces(pool, e, a).await.unwrap();
        let line = crate::quote::LineInput { product_id: 14, qty: 8, unit_price_paise: None };
        let b = crate::quote::create_quote(pool, e, &[line]).await.unwrap().id;
        let second = request_approval(pool, ActionType::SendQuote, &json!({"quote_id": b})).await.unwrap();
        (a, second.id)
    }

    #[tokio::test]
    async fn approving_a_replacement_cancels_the_old_order_and_frees_its_stock() {
        let pool = db("replace").await;
        let (a, approval) = replaced(&pool).await;
        assert_eq!(crate::catalog::check_stock(&pool, 14).await.unwrap(), Some(6));
        let (old_order,): (i64,) = crate::db::query_as("SELECT id FROM orders WHERE quote_id = ?")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
        let reminder = request_approval(&pool, ActionType::Reminder, &json!({"order_id": old_order}))
            .await
            .unwrap();
        // 8 more would not fit next to the old 4; releasing them first makes it fit.
        decide(&pool, approval, Decision::Approve { note: None }).await.unwrap();
        assert_eq!(crate::catalog::check_stock(&pool, 14).await.unwrap(), Some(2));
        let (order, quote): (String, String) = crate::db::query_as(
            "SELECT o.status, q.status FROM orders o JOIN quotes q ON q.id = o.quote_id WHERE q.id = ?",
        )
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((order.as_str(), quote.as_str()), ("cancelled", "superseded"));
        assert_eq!(get_approval(&pool, reminder.id).await.unwrap().unwrap().status, "rejected");
        let log = crate::audit::list(&pool, 1).await.unwrap();
        assert_eq!(log[0].details["replaced_quote_id"], json!(a));
    }

    #[tokio::test]
    async fn a_quote_is_replaced_only_once() {
        let pool = db("replace-twice").await;
        let (a, approval) = replaced(&pool).await;
        // A second "add items" for the same quote, still pending.
        let (customer,): (i64,) = crate::db::query_as("SELECT customer_id FROM enquiries WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        let e = crate::enquiry::create_enquiry(&pool, customer, "and more").await.unwrap();
        crate::enquiry::set_replaces(&pool, e, a).await.unwrap();
        let line = crate::quote::LineInput { product_id: 14, qty: 1, unit_price_paise: None };
        let c = crate::quote::create_quote(&pool, e, &[line]).await.unwrap().id;
        let other = request_approval(&pool, ActionType::SendQuote, &json!({"quote_id": c})).await.unwrap();
        decide(&pool, approval, Decision::Approve { note: None }).await.unwrap();
        let err = decide(&pool, other.id, Decision::Approve { note: None }).await.unwrap_err();
        assert!(matches!(err, ApprovalError::Order(OrderError::AlreadyReplaced(q)) if q == a), "{err}");
        assert_eq!(crate::catalog::check_stock(&pool, 14).await.unwrap(), Some(2), "no second order");
    }

    #[tokio::test]
    async fn a_paid_quote_is_not_replaced() {
        let pool = db("replace-paid").await;
        let (a, approval) = replaced(&pool).await;
        crate::db::query("UPDATE orders SET payment_status = 'paid' WHERE quote_id = ?")
            .bind(a)
            .execute(&pool)
            .await
            .unwrap();
        let err = decide(&pool, approval, Decision::Approve { note: None }).await.unwrap_err();
        assert!(matches!(err, ApprovalError::Order(OrderError::ReplacedPaid(q)) if q == a), "{err}");
        // Nothing changed: stock still held by the paid order, the new approval waits.
        assert_eq!(crate::catalog::check_stock(&pool, 14).await.unwrap(), Some(6));
        assert_eq!(get_approval(&pool, approval).await.unwrap().unwrap().status, "pending");
    }

    #[tokio::test]
    async fn approve_edit_reject_and_pending_list() {
        let pool = db("approval-flow").await;
        let q = quote_id(&pool, 4).await;
        let a = request_approval(&pool, ActionType::SendQuote, &json!({ "quote_id": q }))
            .await
            .unwrap();
        let b = request_approval(&pool, ActionType::Discount, &json!({"pct": 10}))
            .await
            .unwrap();
        let c = request_approval(&pool, ActionType::Reminder, &json!({"order_id": 3}))
            .await
            .unwrap();
        assert_eq!(
            (a.status.as_str(), a.action_type.as_str()),
            ("pending", "send_quote")
        );
        let ids = |v: Vec<Approval>| v.into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(list_pending(&pool).await.unwrap()), [a.id, b.id, c.id]);

        let a = decide(&pool, a.id, Decision::Approve { note: None })
            .await
            .unwrap();
        assert_eq!(a.status, "approved");
        assert!(a.decided_at.is_some());
        // Approving the quote reserved its stock and opened the order.
        assert_eq!(
            crate::catalog::check_stock(&pool, 14).await.unwrap(),
            Some(6)
        );
        let (order_status,): (String,) =
            crate::db::query_as("SELECT status FROM orders WHERE quote_id = ?")
                .bind(q)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(order_status, "open");

        let b = decide(
            &pool,
            b.id,
            Decision::Edit {
                payload: json!({"pct": 5}),
                note: Some("max 5%".into()),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (b.status.as_str(), &b.payload),
            ("edited", &json!({"pct": 5}))
        );
        assert_eq!(b.owner_note.as_deref(), Some("max 5%"));

        let c = decide(
            &pool,
            c.id,
            Decision::Reject {
                reason: "paid in cash".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (c.status.as_str(), c.payload),
            ("rejected", json!({"order_id": 3}))
        );

        assert!(list_pending(&pool).await.unwrap().is_empty());

        // Each request and decision is in the audit log; edit keeps the old payload.
        let mut log = crate::audit::list(&pool, 50).await.unwrap();
        log.reverse();
        let actions: Vec<_> = log
            .iter()
            .map(|e| (e.actor.as_str(), e.action.as_str()))
            .collect();
        assert_eq!(
            actions,
            [
                ("agent", "approval.requested"),
                ("agent", "approval.requested"),
                ("agent", "approval.requested"),
                ("owner", "approval.approved"),
                ("owner", "approval.edited"),
                ("owner", "approval.rejected"),
            ]
        );
        assert!(log[3].details["order_id"].is_i64());
        assert_eq!(log[4].details["payload_before"], json!({"pct": 10}));
        assert_eq!(log[4].details["payload"], json!({"pct": 5}));
        assert_eq!(log[5].details["note"], json!("paid in cash"));
    }

    #[tokio::test]
    async fn approving_quote_without_stock_stays_pending() {
        let pool = db("approval-short").await;
        let q = quote_id(&pool, 11).await; // 11 > 10 in stock
        let a = request_approval(&pool, ActionType::SendQuote, &json!({ "quote_id": q }))
            .await
            .unwrap();
        let err = decide(&pool, a.id, Decision::Approve { note: None }).await;
        assert!(matches!(
            err,
            Err(ApprovalError::Order(OrderError::InsufficientStock {
                available: 10,
                ..
            }))
        ));
        assert_eq!(
            get_approval(&pool, a.id).await.unwrap().unwrap().status,
            "pending"
        );
        assert_eq!(
            crate::catalog::check_stock(&pool, 14).await.unwrap(),
            Some(10)
        );
        // The failed approval left no owner entry in the audit log.
        let log = crate::audit::list(&pool, 50).await.unwrap();
        assert!(log.iter().all(|e| e.actor != "owner"));
        // The owner can still reject it.
        decide(
            &pool,
            a.id,
            Decision::Reject {
                reason: "out of stock".into(),
            },
        )
        .await
        .unwrap();

        let b = request_approval(&pool, ActionType::SendQuote, &json!({}))
            .await
            .unwrap();
        let err = decide(&pool, b.id, Decision::Approve { note: None }).await;
        assert!(matches!(err, Err(ApprovalError::Invalid(_))));
        assert_eq!(
            get_approval(&pool, b.id).await.unwrap().unwrap().status,
            "pending"
        );
    }

    #[tokio::test]
    async fn decide_errors() {
        let pool = db("approval-errors").await;
        let a = request_approval(&pool, ActionType::PaymentLink, &json!({}))
            .await
            .unwrap();

        let err = decide(
            &pool,
            a.id,
            Decision::Reject {
                reason: "  ".into(),
            },
        )
        .await;
        assert!(matches!(err, Err(ApprovalError::Invalid(_))));
        let err = decide(
            &pool,
            a.id,
            Decision::Edit {
                payload: json!(5),
                note: None,
            },
        )
        .await;
        assert!(matches!(err, Err(ApprovalError::Invalid(_))));
        // Invalid input left it pending.
        assert_eq!(
            get_approval(&pool, a.id).await.unwrap().unwrap().status,
            "pending"
        );

        decide(&pool, a.id, Decision::Approve { note: None })
            .await
            .unwrap();
        let err = decide(
            &pool,
            a.id,
            Decision::Reject {
                reason: "late".into(),
            },
        )
        .await;
        assert!(
            matches!(err, Err(ApprovalError::AlreadyDecided { ref status, .. }) if status == "approved")
        );
        let err = decide(&pool, 999, Decision::Approve { note: None }).await;
        assert!(matches!(err, Err(ApprovalError::NotFound(999))));
    }

    #[test]
    fn decision_json_shape() {
        let d: Decision =
            serde_json::from_value(json!({"decision": "reject", "reason": "x"})).unwrap();
        assert_eq!(d, Decision::Reject { reason: "x".into() });
        let d: Decision = serde_json::from_value(json!({"decision": "approve"})).unwrap();
        assert_eq!(d, Decision::Approve { note: None });
    }

    #[tokio::test]
    async fn edit_merges_into_payload_and_keeps_ids() {
        let pool = db("approval-edit-merge").await;
        let a = request_approval(
            &pool,
            ActionType::Discount,
            &json!({"enquiry_id": 1, "quote_id": 2, "lines": [{"product_id": 1, "qty": 5}]}),
        )
        .await
        .unwrap();
        let edited = decide(
            &pool,
            a.id,
            Decision::Edit {
                payload: json!({"lines": [{"product_id": 1, "qty": 3, "unit_price_paise": 100}]}),
                note: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            edited.payload,
            json!({"enquiry_id": 1, "quote_id": 2, "lines": [{"product_id": 1, "qty": 3, "unit_price_paise": 100}]})
        );
    }

    #[tokio::test]
    async fn pending_approvals_name_their_customer() {
        let pool = db("approval-customer").await;
        // Through the enquiry (seed enquiry 4: Shree Ganesh Builders), directly, and unknown.
        request_approval(&pool, ActionType::SendQuote, &json!({ "enquiry_id": 4 })).await.unwrap();
        request_approval(&pool, ActionType::Reminder, &json!({ "customer_id": 5 })).await.unwrap();
        request_approval(&pool, ActionType::Discount, &json!({})).await.unwrap();
        let list = list_pending_with_customer(&pool).await.unwrap();
        let names: Vec<_> = list.iter().map(|p| p.customer.as_deref()).collect();
        assert_eq!(names, [Some("Shree Ganesh Builders"), Some("Fatima Shaikh"), None]);
        // Serialized flat: the approval's own fields plus `customer`.
        let v = serde_json::to_value(&list[0]).unwrap();
        assert_eq!((v["action_type"].clone(), v["customer"].clone()), (json!("send_quote"), json!("Shree Ganesh Builders")));
    }

    #[tokio::test]
    async fn decided_approvals_newest_first_with_customer() {
        let pool = db("approval-decided").await;
        let a = request_approval(&pool, ActionType::Discount, &json!({ "customer_id": 2 })).await.unwrap();
        let b = request_approval(&pool, ActionType::Reminder, &json!({ "customer_id": 5 })).await.unwrap();
        request_approval(&pool, ActionType::Discount, &json!({})).await.unwrap(); // still pending
        decide(&pool, a.id, Decision::Reject { reason: "no".into() }).await.unwrap();
        decide(&pool, b.id, Decision::Approve { note: None }).await.unwrap();
        let list = list_decided_with_customer(&pool, 10).await.unwrap();
        assert_eq!(list.iter().map(|p| p.approval.id).collect::<Vec<_>>(), [b.id, a.id]);
        assert_eq!((list[0].customer.as_deref(), list[0].approval.status.as_str()), (Some("Fatima Shaikh"), "approved"));
        assert_eq!(list_decided_with_customer(&pool, 1).await.unwrap().len(), 1);
    }
}
