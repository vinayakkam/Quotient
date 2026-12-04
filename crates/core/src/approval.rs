//! Owner approval queue (docs/plan.md §4): the agent files a request, the owner
//! approves, edits or rejects it, and the agent reads the decision back.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::sqlite::SqlitePool;

use crate::DbError;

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

/// The owner's decision. An edit replaces the payload; the agent re-plans from it.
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
    #[error(transparent)]
    Db(#[from] DbError),
}

#[derive(sqlx::FromRow)]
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
    let row: Row = sqlx::query_as(concat!(
        "INSERT INTO approvals (action_type, payload_json) VALUES (?, ?) RETURNING ",
        columns!()
    ))
    .bind(action_type.as_str())
    .bind(payload.to_string())
    .fetch_one(pool)
    .await?;
    Ok(row.into())
}

/// Pending approvals, oldest first.
pub async fn list_pending(pool: &SqlitePool) -> Result<Vec<Approval>, DbError> {
    let rows: Vec<Row> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM approvals WHERE status = 'pending' ORDER BY id"
    ))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub async fn get_approval(pool: &SqlitePool, id: i64) -> Result<Option<Approval>, DbError> {
    let row: Option<Row> = sqlx::query_as(concat!(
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
/// status check and the update are one statement, so two clicks cannot both win.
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

    let row: Option<Row> = sqlx::query_as(concat!(
        "UPDATE approvals
         SET status = ?, payload_json = COALESCE(?, payload_json), owner_note = ?,
             decided_at = datetime('now')
         WHERE id = ? AND status = 'pending'
         RETURNING ",
        columns!()
    ))
    .bind(status)
    .bind(payload)
    .bind(note)
    .bind(id)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(r) => Ok(r.into()),
        None => match get_approval(pool, id).await? {
            Some(a) => Err(ApprovalError::AlreadyDecided {
                id,
                status: a.status,
            }),
            None => Err(ApprovalError::NotFound(id)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect;
    use serde_json::json;

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn approve_edit_reject_and_pending_list() {
        let pool = db("approval-flow").await;
        let a = request_approval(&pool, ActionType::SendQuote, &json!({"quote_id": 1}))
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
}
