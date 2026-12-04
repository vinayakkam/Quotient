//! Shop activity feed (P2/T17): the audit log turned into short events for the dashboard's
//! "Shop activity" card, newest first. Agent internals (tool calls, timings, parses) are
//! left out; each event says what happened, to whom, and points at the records involved.

use serde::Serialize;
use serde_json::Value;
use crate::db::SqlitePool;

use crate::DbError;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Activity {
    /// Audit entry id; pass the smallest one back as `before` for the next page.
    pub id: i64,
    pub at: String,
    pub actor: String,
    /// The audit action, e.g. `order.paid`.
    pub action: String,
    /// Short sentence, e.g. "Payment received".
    pub title: String,
    /// Second line: references and amounts, e.g. "Order #21 · Rs 5,144.80".
    pub detail: String,
    pub customer: Option<String>,
    pub enquiry_id: Option<i64>,
    pub quote_id: Option<i64>,
    pub order_id: Option<i64>,
    pub approval_id: Option<i64>,
    pub product_id: Option<i64>,
    /// Page to open for this event, when one exists.
    pub link: Option<String>,
}

/// Rupees with Indian grouping: 514480 paise -> "Rs 5,144.80".
pub fn rupees(paise: i64) -> String {
    let (sign, p) = if paise < 0 { ("-", -paise) } else { ("", paise) };
    let whole = (p / 100).to_string();
    let grouped = if whole.len() <= 3 {
        whole
    } else {
        let (head, last3) = whole.split_at(whole.len() - 3);
        let mut parts: Vec<&str> = Vec::new();
        let mut rest = head;
        while rest.len() > 2 {
            let (h, t) = rest.split_at(rest.len() - 2);
            parts.push(t);
            rest = h;
        }
        parts.push(rest);
        parts.reverse();
        format!("{},{last3}", parts.join(","))
    };
    format!("{sign}Rs {grouped}.{:02}", p % 100)
}

/// An id from the entry, or from the approval payload it carries (approval decisions keep
/// their order, quote and enquiry ids there).
fn id(d: &Value, key: &str) -> Option<i64> {
    d[key].as_i64().or_else(|| d["payload"][key].as_i64())
}

fn action_noun(action_type: &str) -> &'static str {
    match action_type {
        "send_quote" => "quote",
        "reminder" => "payment reminder",
        "discount" => "discount",
        "payment_link" => "payment link",
        _ => "request",
    }
}

/// Title and detail for one audit entry, or `None` for entries the feed leaves out.
fn describe(action: &str, d: &Value) -> Option<(String, String)> {
    let enq = id(d, "enquiry_id").map(|e| format!("Enquiry #{e}"));
    let order = id(d, "order_id").map(|o| format!("Order #{o}"));
    let quote = id(d, "quote_id").map(|q| format!("Quote #{q}"));
    let join = |parts: Vec<Option<String>>| parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let noun = d["action_type"].as_str().map(action_noun).unwrap_or("request");
    Some(match action {
        "enquiry.received" => ("New enquiry".into(), join(vec![enq])),
        "approval.requested" => (
            format!("{} waiting for approval", capitalise(noun)),
            join(vec![id(d, "approval_id").map(|a| format!("Approval #{a}"))]),
        ),
        "approval.approved" if d["action_type"] == "send_quote" => (
            "Quote approved".into(),
            join(vec![order, d["order_id"].is_i64().then(|| "payment pending".into())]),
        ),
        "approval.approved" if d["action_type"] == "reminder" => ("Payment reminder approved".into(), join(vec![order])),
        "approval.approved" => (format!("{} approved", capitalise(noun)), join(vec![order])),
        "approval.edited" => (
            format!("{} edited by owner", capitalise(noun)),
            join(vec![d["note"].as_str().map(|n| format!("\"{n}\""))]),
        ),
        "approval.rejected" => (
            format!("{} rejected", capitalise(noun)),
            join(vec![d["note"].as_str().map(|n| format!("\"{n}\""))]),
        ),
        "quote.replanned" => ("Quote re-planned after edit".into(), join(vec![enq])),
        "chat.sent" if d["quote_id"].is_i64() => ("Quote sent to customer".into(), join(vec![quote, enq])),
        "whatsapp.sent" => ("Sent on WhatsApp".into(), String::new()),
        "order.paid" => (
            "Payment received".into(),
            join(vec![
                order,
                id(d, "amount_paise").map(rupees),
                d["reference"].as_str().map(|r| format!("UPI ref {r}")),
            ]),
        ),
        "followup.drafted" => ("Reminder drafted".into(), join(vec![order, Some("awaiting approval".into())])),
        "followup.sent" => ("Reminder sent".into(), join(vec![order])),
        "followup.cancelled" => ("Reminders stopped".into(), join(vec![order])),
        "enquiry.failed" | "recovery.handoff" => ("Assistant needs you".into(), join(vec![enq])),
        "recovery.duplicate_enquiry" => ("Repeat message linked to open enquiry".into(), join(vec![enq])),
        "customer.created" => ("New customer".into(), d["phone"].as_str().unwrap_or_default().to_owned()),
        "product.created" => (
            "Product added".into(),
            d["product"]["name"].as_str().unwrap_or_default().to_owned(),
        ),
        "product.updated" => (
            "Product updated".into(),
            join(vec![
                d["sku"].as_str().map(str::to_owned),
                d["changes"].as_object().map(|c| c.keys().cloned().collect::<Vec<_>>().join(", ")),
            ]),
        ),
        "product.restocked" => (
            "Restocked".into(),
            join(vec![
                d["sku"].as_str().map(str::to_owned),
                id(d, "added").map(|n| format!("+{n}, now {}", id(d, "to").unwrap_or_default())),
            ]),
        ),
        "product.stock_set" => (
            "Stock counted".into(),
            join(vec![
                d["sku"].as_str().map(str::to_owned),
                id(d, "to").map(|n| format!("now {n}")),
                d["reason"].as_str().map(|r| format!("\"{r}\"")),
            ]),
        ),
        "product.gst_set" => (
            "GST changed".into(),
            format!(
                "{} to {}%",
                d["category"].as_str().unwrap_or_default(),
                id(d, "gst_rate_bps").unwrap_or_default() as f64 / 100.0
            ),
        ),
        _ => return None,
    })
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Actions the feed shows. `describe` drops the few that are noise in some cases
/// (a `chat.sent` without a quote).
const SHOWN: &str = "'enquiry.received','approval.requested','approval.approved','approval.edited',
    'approval.rejected','quote.replanned','chat.sent','whatsapp.sent','order.paid',
    'followup.drafted','followup.sent','followup.cancelled','enquiry.failed','recovery.handoff',
    'recovery.duplicate_enquiry','customer.created','product.created','product.updated',
    'product.restocked','product.stock_set','product.gst_set'";

/// Newest events first, at most `limit` (1 to 100), older than audit id `before` if given.
pub async fn activity(
    pool: &SqlitePool,
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<Activity>, DbError> {
    let limit = limit.clamp(1, 100);
    let sql = format!(
        "SELECT a.id, a.created_at, a.actor, a.action, a.details_json,
                COALESCE(c.name, ce.name, co.name) AS customer
         FROM audit_log a
         LEFT JOIN customers c ON c.id = COALESCE(json_extract(a.details_json, '$.customer_id'),
                                                  json_extract(a.details_json, '$.payload.customer_id'))
         -- Approval requests log only the approval id; its payload names the enquiry.
         LEFT JOIN approvals ap ON ap.id = json_extract(a.details_json, '$.approval_id')
         LEFT JOIN enquiries e ON e.id = COALESCE(json_extract(a.details_json, '$.enquiry_id'),
                                                  json_extract(a.details_json, '$.payload.enquiry_id'),
                                                  json_extract(ap.payload_json, '$.enquiry_id'))
         LEFT JOIN customers ce ON ce.id = e.customer_id
         -- Order events: the customer is the one whose enquiry the order's quote answered.
         LEFT JOIN orders o ON o.id = COALESCE(json_extract(a.details_json, '$.order_id'),
                                               json_extract(a.details_json, '$.payload.order_id'))
         LEFT JOIN quotes oq ON oq.id = o.quote_id
         LEFT JOIN enquiries oe ON oe.id = oq.enquiry_id
         LEFT JOIN customers co ON co.id = oe.customer_id
         WHERE a.action IN ({SHOWN})
           AND NOT (a.action = 'chat.sent' AND json_extract(a.details_json, '$.quote_id') IS NULL)
           -- A reminder appears as \"Reminder drafted\"; its approval request would repeat it.
           AND NOT (a.action = 'approval.requested'
                    AND json_extract(a.details_json, '$.action_type') = 'reminder')
           AND (?1 IS NULL OR a.id < ?1)
         ORDER BY a.id DESC LIMIT ?2"
    );
    let rows: Vec<(i64, String, String, String, String, Option<String>)> =
        crate::db::query_as(crate::db::AssertSqlSafe(sql)).bind(before).bind(limit).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id_, at, actor, action, details, customer)| {
            let d: Value = serde_json::from_str(&details).unwrap_or(Value::Null);
            let (title, detail) = describe(&action, &d)?;
            let approval_id = id(&d, "approval_id");
            Some(Activity {
                id: id_,
                at,
                actor,
                title,
                detail,
                customer,
                enquiry_id: id(&d, "enquiry_id"),
                quote_id: id(&d, "quote_id"),
                order_id: id(&d, "order_id"),
                approval_id,
                product_id: id(&d, "product_id").or_else(|| id(&d["product"], "id")),
                link: approval_id
                    .filter(|_| action.starts_with("approval."))
                    .map(|a| format!("/approval.html?id={a}")),
                action,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{Actor, record};
    use crate::{connect, seed};
    use serde_json::json;

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-activity-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();
        pool
    }

    #[test]
    fn rupees_use_indian_grouping() {
        assert_eq!(rupees(514_480), "Rs 5,144.80");
        assert_eq!(rupees(4_253_120), "Rs 42,531.20");
        assert_eq!(rupees(1_234_567_890), "Rs 1,23,45,678.90");
        assert_eq!((rupees(5), rupees(99_900)), ("Rs 0.05".into(), "Rs 999.00".into()));
    }

    #[tokio::test]
    async fn readable_events_with_customer_and_links() {
        let pool = db("feed").await;
        // Seed enquiry 1 belongs to Ramesh Patil.
        record(&pool, Actor::Customer, "enquiry.received", &json!({ "enquiry_id": 1, "customer_id": 1 })).await.unwrap();
        record(&pool, Actor::Agent, "tool.search_products", &json!({ "enquiry_id": 1 })).await.unwrap(); // hidden
        record(&pool, Actor::Agent, "enquiry.timing", &json!({ "enquiry_id": 1 })).await.unwrap(); // hidden
        record(&pool, Actor::Agent, "approval.requested", &json!({ "approval_id": 4, "action_type": "send_quote" })).await.unwrap();
        record(&pool, Actor::Owner, "approval.approved", &json!({ "approval_id": 4, "action_type": "send_quote", "order_id": 21 })).await.unwrap();
        record(&pool, Actor::Agent, "chat.sent", &json!({ "customer_id": 1, "enquiry_id": 1, "quote_id": 9 })).await.unwrap();
        record(&pool, Actor::Agent, "chat.sent", &json!({ "customer_id": 1, "text": "hi" })).await.unwrap(); // not a quote
        record(&pool, Actor::System, "approval.requested", &json!({ "approval_id": 5, "action_type": "reminder" })).await.unwrap(); // shown as followup.drafted
        record(&pool, Actor::System, "followup.drafted", &json!({ "order_id": 21, "approval_id": 5 })).await.unwrap();
        record(&pool, Actor::Owner, "order.paid", &json!({ "order_id": 21, "amount_paise": 514_480, "reference": "4123" })).await.unwrap();

        let feed = activity(&pool, 50, None).await.unwrap();
        let lines: Vec<(&str, &str)> = feed.iter().map(|a| (a.title.as_str(), a.detail.as_str())).collect();
        assert_eq!(lines, [
            ("Payment received", "Order #21 · Rs 5,144.80 · UPI ref 4123"),
            ("Reminder drafted", "Order #21 · awaiting approval"),
            ("Quote sent to customer", "Quote #9 · Enquiry #1"),
            ("Quote approved", "Order #21 · payment pending"),
            ("Quote waiting for approval", "Approval #4"),
            ("New enquiry", "Enquiry #1"),
        ]);
        assert_eq!(feed[2].customer.as_deref(), Some("Ramesh Patil"));
        assert_eq!(feed[5].customer.as_deref(), Some("Ramesh Patil"), "found through the enquiry");
        assert_eq!(feed[3].link.as_deref(), Some("/approval.html?id=4"));
        assert_eq!((feed[0].order_id, feed[0].link.clone()), (Some(21), None));

        // Paging: the next page starts below the oldest id of this one.
        let first = activity(&pool, 2, None).await.unwrap();
        let next = activity(&pool, 2, Some(first[1].id)).await.unwrap();
        assert_eq!(next.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Quote sent to customer", "Quote approved"]);
    }

    #[tokio::test]
    async fn order_and_payload_events_find_the_customer() {
        let pool = db("order").await;
        // An order for seed enquiry 4 (Shree Ganesh Builders).
        let line = crate::quote::LineInput { product_id: 7, qty: 1, unit_price_paise: None };
        let q = crate::quote::create_quote(&pool, 4, &[line]).await.unwrap();
        let o = crate::order::create_order(&pool, q.id).await.unwrap();
        record(&pool, Actor::Owner, "order.paid", &json!({ "order_id": o.id, "amount_paise": 944 })).await.unwrap();
        // A reminder approval: ids only inside the payload.
        let payload = json!({ "order_id": o.id, "customer_id": 4 });
        record(&pool, Actor::Owner, "approval.approved", &json!({ "approval_id": 9, "action_type": "reminder", "payload": payload })).await.unwrap();

        // A quote approval request: only the approval id is logged.
        let a = crate::approval::request_approval(&pool, crate::approval::ActionType::SendQuote, &json!({ "enquiry_id": 4, "quote_id": q.id }))
            .await
            .unwrap();
        let feed = activity(&pool, 10, None).await.unwrap();
        assert_eq!((feed[0].title.as_str(), feed[0].approval_id), ("Quote waiting for approval", Some(a.id)));
        assert_eq!(feed[0].customer.as_deref(), Some("Shree Ganesh Builders"), "through the approval");
        let feed = &feed[1..];
        let o_ref = format!("Order #{}", o.id);
        assert_eq!((feed[0].title.as_str(), feed[0].detail.as_str()), ("Payment reminder approved", o_ref.as_str()));
        assert_eq!((feed[0].order_id, feed[0].customer.as_deref()), (Some(o.id), Some("Shree Ganesh Builders")));
        assert_eq!(feed[1].customer.as_deref(), Some("Shree Ganesh Builders"), "through the order");
    }

    #[tokio::test]
    async fn catalog_events_read_well() {
        let pool = db("catalog").await;
        crate::inventory::restock(&pool, 25, 40, Some("truck")).await.unwrap();
        crate::inventory::set_category_gst(&pool, "paint", 2800).await.unwrap();
        let feed = activity(&pool, 10, None).await.unwrap();
        assert_eq!((feed[0].title.as_str(), feed[0].detail.as_str()), ("GST changed", "paint to 28%"));
        assert_eq!((feed[1].title.as_str(), feed[1].detail.as_str()), ("Restocked", "BLD-CEM-PPC · +40, now 40"));
        assert_eq!(feed[1].product_id, Some(25));
    }
}
