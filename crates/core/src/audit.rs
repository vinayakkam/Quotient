//! Append-only audit log of agent actions and owner decisions (docs/plan.md §4).
//! `record` takes any executor, so a log line can join the transaction of the change
//! it describes: both are written, or neither.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Executor, Sqlite, sqlite::SqlitePool};

use crate::DbError;

/// Who acted. Matches the CHECK in `schema.sql`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    Agent,
    Owner,
    Customer,
    System,
}

impl Actor {
    fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Owner => "owner",
            Self::Customer => "customer",
            Self::System => "system",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditEntry {
    pub id: i64,
    pub actor: String,
    pub action: String,
    pub details: Value,
    pub created_at: String,
}

/// Append one entry. `action` is a dotted name such as `approval.approved`.
pub async fn record<'e, E>(
    exec: E,
    actor: Actor,
    action: &str,
    details: &Value,
) -> Result<(), DbError>
where
    E: Executor<'e, Database = Sqlite>,
{
    sqlx::query("INSERT INTO audit_log (actor, action, details_json) VALUES (?, ?, ?)")
        .bind(actor.as_str())
        .bind(action)
        .bind(details.to_string())
        .execute(exec)
        .await?;
    Ok(())
}

/// Everything that happened to one enquiry, oldest first: entries naming the enquiry and
/// entries for approvals filed for it (requests, decisions, follow-ups).
pub async fn for_enquiry(pool: &SqlitePool, enquiry_id: i64) -> Result<Vec<AuditEntry>, DbError> {
    let rows: Vec<(i64, String, String, String, String)> = sqlx::query_as(
        "SELECT id, actor, action, details_json, created_at FROM audit_log
         WHERE json_extract(details_json, '$.enquiry_id') = ?1
            OR json_extract(details_json, '$.approval_id') IN
               (SELECT id FROM approvals WHERE json_extract(payload_json, '$.enquiry_id') = ?1)
         ORDER BY id LIMIT 500",
    )
    .bind(enquiry_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, actor, action, details, created_at)| AuditEntry {
            id,
            actor,
            action,
            details: serde_json::from_str(&details).unwrap_or(Value::Null),
            created_at,
        })
        .collect())
}

/// Newest entries first, at most `limit`.
pub async fn list(pool: &SqlitePool, limit: i64) -> Result<Vec<AuditEntry>, DbError> {
    search(pool, &Filter { limit, ..Filter::default() }).await
}

/// What `search` keeps. Every field is optional except `limit`.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Only this actor: `agent`, `owner`, `customer` or `system`.
    pub actor: Option<String>,
    /// An action (`order.paid`) or a group of them (`tool` keeps every `tool.*`).
    pub action: Option<String>,
    /// Only entries older than this id: the next page after the last one shown.
    pub before_id: Option<i64>,
    pub limit: i64,
}

/// Newest first, filtered. The action group is matched with `substr`, not `LIKE`,
/// so `%` or `_` in the filter are plain characters.
pub async fn search(pool: &SqlitePool, f: &Filter) -> Result<Vec<AuditEntry>, DbError> {
    let rows: Vec<(i64, String, String, String, String)> = sqlx::query_as(
        "SELECT id, actor, action, details_json, created_at FROM audit_log
         WHERE (?1 IS NULL OR actor = ?1)
           AND (?2 IS NULL OR action = ?2
                OR substr(action, 1, length(?2) + 1) = ?2 || '.')
           AND (?3 IS NULL OR id < ?3)
         ORDER BY id DESC LIMIT ?4",
    )
    .bind(f.actor.as_deref())
    .bind(f.action.as_deref())
    .bind(f.before_id)
    .bind(f.limit)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, actor, action, details, created_at)| AuditEntry {
            id,
            actor,
            action,
            // Only `record` writes details_json, always from a serde_json::Value.
            details: serde_json::from_str(&details).unwrap_or(Value::Null),
            created_at,
        })
        .collect())
}

/// Every action in the log with how many times it happened, for the filter list.
pub async fn action_counts(pool: &SqlitePool) -> Result<Vec<(String, i64)>, DbError> {
    sqlx::query_as("SELECT action, COUNT(*) FROM audit_log GROUP BY action ORDER BY action")
        .fetch_all(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect;
    use serde_json::json;

    #[tokio::test]
    async fn record_and_list_newest_first() {
        let path = std::env::temp_dir().join(format!("quotient-audit-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();

        record(&pool, Actor::Agent, "tool.check_stock", &json!({"product_id": 1}))
            .await
            .unwrap();
        // Inside a transaction that rolls back: the entry disappears with it.
        let mut tx = pool.begin().await.unwrap();
        record(&mut *tx, Actor::Owner, "approval.approved", &json!({})).await.unwrap();
        tx.rollback().await.unwrap();
        record(&pool, Actor::Owner, "approval.rejected", &json!({"reason": "x"}))
            .await
            .unwrap();

        let entries = list(&pool, 10).await.unwrap();
        let actions: Vec<_> = entries.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(actions, ["approval.rejected", "tool.check_stock"]);
        assert_eq!(entries[0].actor, "owner");
        assert_eq!(entries[0].details, json!({"reason": "x"}));
        assert_eq!(list(&pool, 1).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn search_filters_by_actor_action_group_and_page() {
        let path = std::env::temp_dir().join(format!("quotient-audit-search-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        for (actor, action) in [
            (Actor::Agent, "tool.check_stock"),
            (Actor::Agent, "tool.create_quote"),
            (Actor::Owner, "order.paid"),
            (Actor::Agent, "toolbox.x"),
            (Actor::System, "followup.sent"),
        ] {
            record(&pool, actor, action, &json!({})).await.unwrap();
        }
        let actions = |v: Vec<AuditEntry>| v.into_iter().map(|e| e.action).collect::<Vec<_>>();
        let f = |actor: Option<&str>, action: Option<&str>, before_id: Option<i64>| Filter {
            actor: actor.map(Into::into),
            action: action.map(Into::into),
            before_id,
            limit: 10,
        };

        // A group keeps its own actions only, not a name that merely starts the same.
        assert_eq!(actions(search(&pool, &f(None, Some("tool"), None)).await.unwrap()), ["tool.create_quote", "tool.check_stock"]);
        assert_eq!(actions(search(&pool, &f(None, Some("order.paid"), None)).await.unwrap()), ["order.paid"]);
        assert_eq!(actions(search(&pool, &f(Some("agent"), None, None)).await.unwrap()).len(), 3);
        assert!(search(&pool, &f(None, Some("t%"), None)).await.unwrap().is_empty());

        // Paging: everything older than the second-newest entry.
        let all = search(&pool, &f(None, None, None)).await.unwrap();
        let older = search(&pool, &f(None, None, Some(all[1].id))).await.unwrap();
        assert_eq!(older.len(), 3);
        assert!(older.iter().all(|e| e.id < all[1].id));

        let counts = action_counts(&pool).await.unwrap();
        assert_eq!(counts.len(), 5);
        assert!(counts.contains(&("order.paid".to_string(), 1)));
    }
}
