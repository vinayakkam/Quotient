//! Enquiry to draft quote: parse the message, let the agent pick products and quote, then
//! pause for the owner (`approvals` queue) and resume on the decision.
//! Shared by the CLI and, later, the chat channel.

use quotient_core::{
    SqlitePool,
    approval::{self, ActionType},
    audit::{self, Actor},
    enquiry, quote,
};
use serde_json::{Value, json};

use crate::{Agent, AgentError, Client, ParseError, parse_enquiry, shop_tools};

pub const SHOP_SYSTEM: &str = "You are the quoting assistant of a small Indian hardware and \
building-materials shop. You get an enquiry id and the items a customer asked for.
For every item: search_products to find it, then check_stock. If stock is short or zero, call \
find_substitute and pick the closest in-stock product, or quote the available quantity.
Then call create_quote once with all lines. Use only product ids returned by search_products; \
never guess ids or prices. Skip an item you cannot match and say so.
Finish with a short summary for the shop owner: what was quoted, any substitutes or skipped \
items, and the total in rupees. The owner reviews the draft before the customer sees it.";

#[derive(Debug, thiserror::Error)]
pub enum FlowError {
    #[error("enquiry {0} not found")]
    UnknownEnquiry(i64),
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error(transparent)]
    Agent(#[from] AgentError),
    #[error("approval {0} not found")]
    UnknownApproval(i64),
    #[error("approval {0} is still pending")]
    StillPending(i64),
    #[error("approval {0} is not a quote approval")]
    NotQuoteApproval(i64),
    #[error("database error: {0}")]
    Db(#[from] quotient_core::DbError),
}

#[derive(Debug)]
pub enum Outcome {
    /// Message too vague to quote; send this question to the customer.
    Clarify { question: String },
    /// A draft quote was stored and is waiting in the approval queue. `quote` is
    /// `quotient_core::quote::Quote` as JSON; `summary` is the agent's note for the owner.
    Quoted {
        quote: Value,
        summary: String,
        approval_id: i64,
    },
    /// The agent finished without creating a quote (nothing matched the catalog).
    NoQuote { summary: String },
}

/// What happens after the owner decided on a quote approval.
#[derive(Debug, PartialEq)]
pub enum Resumed {
    /// Approved: send `customer_message` (with the quote) to the customer.
    Send {
        enquiry_id: i64,
        quote_id: i64,
        customer_message: String,
    },
    /// Owner edited the quote; `payload` holds the edit to re-plan from (P1/T8).
    Edited {
        enquiry_id: i64,
        quote_id: i64,
        payload: Value,
    },
    /// Rejected: nothing goes to the customer; the enquiry is closed.
    Rejected {
        enquiry_id: i64,
        quote_id: i64,
        reason: String,
    },
}

/// Parse the enquiry, store the parse, run the agent to draft a quote, and file it for
/// owner approval. Enquiry status ends as `clarifying`, `quoted` or `failed`.
pub async fn draft_quote(
    client: &Client,
    pool: &SqlitePool,
    enquiry_id: i64,
) -> Result<Outcome, FlowError> {
    let enq = enquiry::get_enquiry(pool, enquiry_id)
        .await?
        .ok_or(FlowError::UnknownEnquiry(enquiry_id))?;

    let parsed = match parse_enquiry(client, &enq.raw_text).await {
        Ok(p) => p,
        Err(e) => {
            enquiry::update_enquiry(pool, enquiry_id, "failed", None).await?;
            let details = json!({ "enquiry_id": enquiry_id, "stage": "parse", "error": e.to_string() });
            audit::record(pool, Actor::Agent, "enquiry.failed", &details).await?;
            return Err(e.into());
        }
    };
    let parsed_json = json!(parsed).to_string();
    let details = json!({ "enquiry_id": enquiry_id, "parsed": parsed });
    audit::record(pool, Actor::Agent, "enquiry.parsed", &details).await?;

    if let Some(question) = parsed.clarification.clone() {
        enquiry::update_enquiry(pool, enquiry_id, "clarifying", Some(&parsed_json)).await?;
        return Ok(Outcome::Clarify { question });
    }
    enquiry::update_enquiry(pool, enquiry_id, "parsed", Some(&parsed_json)).await?;

    let agent = Agent::new(client.clone(), SHOP_SYSTEM, shop_tools(pool.clone()));
    let task = format!(
        "Enquiry id: {enquiry_id}\nCustomer message: {}\nRequested items: {}",
        enq.raw_text,
        json!(parsed.items)
    );
    let run = match agent.run(&task).await {
        Ok(run) => run,
        Err(e) => {
            enquiry::update_enquiry(pool, enquiry_id, "failed", None).await?;
            let details = json!({ "enquiry_id": enquiry_id, "stage": "agent", "error": e.to_string() });
            audit::record(pool, Actor::Agent, "enquiry.failed", &details).await?;
            return Err(e.into());
        }
    };
    for (name, args, result) in &run.tool_calls {
        let details = match result {
            Ok(out) => json!({ "enquiry_id": enquiry_id, "args": args, "result": out }),
            Err(err) => json!({ "enquiry_id": enquiry_id, "args": args, "error": err }),
        };
        audit::record(pool, Actor::Agent, &format!("tool.{name}"), &details).await?;
    }

    let mut quotes: Vec<Value> = run
        .tool_calls
        .iter()
        .filter(|(name, _, _)| name == "create_quote")
        .filter_map(|(_, _, result)| result.as_ref().ok().cloned())
        .collect();
    let latest = quotes.pop();
    // Only the agent's last quote goes to the owner; earlier attempts are superseded.
    for old in &quotes {
        if let Some(id) = old["id"].as_i64() {
            quote::set_quote_status(pool, id, "superseded").await?;
        }
    }
    Ok(match latest {
        Some(mut quote) => {
            let quote_id = quote["id"].as_i64().unwrap_or_default();
            quote["status"] = json!("pending_approval");
            let request = approval::request_approval(
                pool,
                ActionType::SendQuote,
                &json!({
                    "enquiry_id": enquiry_id,
                    "quote_id": quote_id,
                    "quote": quote,
                    "summary": run.reply,
                    "customer_message": quote_message(&quote),
                }),
            )
            .await?;
            quote::set_quote_status(pool, quote_id, "pending_approval").await?;
            enquiry::update_enquiry(pool, enquiry_id, "quoted", None).await?;
            Outcome::Quoted {
                quote,
                summary: run.reply,
                approval_id: request.id,
            }
        }
        None => {
            enquiry::update_enquiry(pool, enquiry_id, "failed", None).await?;
            Outcome::NoQuote { summary: run.reply }
        }
    })
}

/// Continue after the owner decided on a `send_quote` approval.
pub async fn resume(pool: &SqlitePool, approval_id: i64) -> Result<Resumed, FlowError> {
    let a = approval::get_approval(pool, approval_id)
        .await?
        .ok_or(FlowError::UnknownApproval(approval_id))?;
    if a.action_type != "send_quote" {
        return Err(FlowError::NotQuoteApproval(approval_id));
    }
    let ids = (
        a.payload["enquiry_id"].as_i64(),
        a.payload["quote_id"].as_i64(),
    );
    let (Some(enquiry_id), Some(quote_id)) = ids else {
        return Err(FlowError::NotQuoteApproval(approval_id));
    };
    Ok(match a.status.as_str() {
        "approved" => {
            quote::set_quote_status(pool, quote_id, "approved").await?;
            let customer_message = a.payload["customer_message"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| quote_message(&a.payload["quote"]));
            Resumed::Send {
                enquiry_id,
                quote_id,
                customer_message,
            }
        }
        "edited" => Resumed::Edited {
            enquiry_id,
            quote_id,
            payload: a.payload,
        },
        "rejected" => {
            quote::set_quote_status(pool, quote_id, "rejected").await?;
            enquiry::update_enquiry(pool, enquiry_id, "closed", None).await?;
            Resumed::Rejected {
                enquiry_id,
                quote_id,
                reason: a.owner_note.unwrap_or_default(),
            }
        }
        _ => return Err(FlowError::StillPending(approval_id)),
    })
}

fn rupees(paise: &Value) -> String {
    let p = paise.as_i64().unwrap_or(0);
    format!("Rs {}.{:02}", p / 100, p % 100)
}

/// Customer-facing quote text, built from stored numbers only (no model output).
pub fn quote_message(quote: &Value) -> String {
    let mut text = format!("Quotation #{}\n", quote["id"]);
    for l in quote["lines"].as_array().into_iter().flatten() {
        text += &format!(
            "- {} x {} {}: {}\n",
            l["qty"],
            l["name"].as_str().unwrap_or(""),
            l["unit"].as_str().unwrap_or(""),
            rupees(&l["amount_paise"])
        );
    }
    text += &format!(
        "Subtotal {}, GST {}, Total {}.\nReply YES to confirm the order.",
        rupees(&quote["subtotal_paise"]),
        rupees(&quote["tax_paise"]),
        rupees(&quote["total_paise"])
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{answer, mock_chat};

    async fn seeded(name: &str) -> SqlitePool {
        let path =
            std::env::temp_dir().join(format!("quotient-flow-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&pool).await.unwrap();
        pool
    }

    fn call(id: &str, name: &str, args: Value) -> Value {
        json!({ "choices": [{ "message": { "role": "assistant", "content": null, "tool_calls": [
            { "id": id, "type": "function", "function": { "name": name, "arguments": args.to_string() } }
        ] } }] })
    }

    async fn status(pool: &SqlitePool, id: i64) -> String {
        enquiry::get_enquiry(pool, id)
            .await
            .unwrap()
            .unwrap()
            .status
    }

    #[tokio::test]
    async fn clear_enquiry_becomes_a_stored_draft_quote() {
        let pool = seeded("quoted").await;
        let id = enquiry::create_enquiry(&pool, 5, "Need 10 LED bulb 9W")
            .await
            .unwrap();
        let parsed = r#"{"items":[{"description":"LED bulb 9W","quantity":10,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let (seen, client) = mock_chat(vec![
            answer(parsed),
            call("a", "search_products", json!({ "query": "LED bulb 9W" })),
            call(
                "b",
                "create_quote",
                json!({ "enquiry_id": id, "lines": [{ "product_id": 18, "qty": 10 }] }),
            ),
            answer("Quoted 10 x LED Bulb 9W."),
        ])
        .await;

        let out = draft_quote(&client, &pool, id).await.unwrap();
        let Outcome::Quoted {
            quote,
            summary,
            approval_id,
        } = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(quote["lines"][0]["product_id"], 18);
        assert_eq!(quote["status"], "pending_approval");
        let a = approval::get_approval(&pool, approval_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (a.status.as_str(), a.action_type.as_str()),
            ("pending", "send_quote")
        );
        assert_eq!(a.payload["enquiry_id"], id);
        assert!(
            a.payload["customer_message"]
                .as_str()
                .unwrap()
                .contains("LED Bulb 9W")
        );
        assert_eq!(summary, "Quoted 10 x LED Bulb 9W.");
        assert_eq!(status(&pool, id).await, "quoted");
        let task = seen.lock().unwrap()[1]["messages"][1]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(task.contains(&format!("Enquiry id: {id}")) && task.contains("LED bulb 9W"));

        // Audit trail, oldest first: customer message, parse, each tool call, approval request.
        let mut log = audit::list(&pool, 50).await.unwrap();
        log.reverse();
        let actions: Vec<_> = log.iter().map(|e| (e.actor.as_str(), e.action.as_str())).collect();
        assert_eq!(
            actions,
            [
                ("customer", "enquiry.received"),
                ("agent", "enquiry.parsed"),
                ("agent", "tool.search_products"),
                ("agent", "tool.create_quote"),
                ("agent", "approval.requested"),
            ]
        );
        assert_eq!(log[3].details["enquiry_id"], id);
        assert_eq!(log[3].details["result"]["id"], quote["id"]);
    }

    #[tokio::test]
    async fn vague_enquiry_asks_customer_and_skips_agent() {
        let pool = seeded("clarify").await;
        let parsed = r#"{"items":[],"notes":null,"clarification":"Which size of blue pipe?"}"#;
        let (seen, client) = mock_chat(vec![answer(parsed)]).await;
        // Seed enquiry 3: "Bhaiya blue pipe chahiye, 10 piece".
        let out = draft_quote(&client, &pool, 3).await.unwrap();
        assert!(matches!(out, Outcome::Clarify { ref question } if question.contains("size")));
        assert_eq!(status(&pool, 3).await, "clarifying");
        assert_eq!(seen.lock().unwrap().len(), 1, "agent must not run");
    }

    #[tokio::test]
    async fn no_quote_and_unknown_enquiry() {
        let pool = seeded("noquote").await;
        let parsed = r#"{"items":[{"description":"gold tap","quantity":1,"unit":null}],"notes":null,"clarification":null}"#;
        let (_, client) = mock_chat(vec![
            answer(parsed),
            answer("Nothing in the catalog matches."),
        ])
        .await;
        let out = draft_quote(&client, &pool, 5).await.unwrap();
        assert!(matches!(out, Outcome::NoQuote { .. }));
        assert_eq!(status(&pool, 5).await, "failed");
        assert!(matches!(
            draft_quote(&client, &pool, 999).await,
            Err(FlowError::UnknownEnquiry(999))
        ));
    }

    /// Quote enquiry 1 directly (no model) and file it for approval, as draft_quote does.
    async fn pending_quote(pool: &SqlitePool) -> (i64, i64) {
        let q = quote::create_quote(
            pool,
            1,
            &[quote::LineInput {
                product_id: 1,
                qty: 2,
                unit_price_paise: None,
            }],
        )
        .await
        .unwrap();
        let q = json!(q);
        let a = approval::request_approval(
            pool,
            ActionType::SendQuote,
            &json!({ "enquiry_id": 1, "quote_id": q["id"], "quote": q, "customer_message": quote_message(&q) }),
        )
        .await
        .unwrap();
        (q["id"].as_i64().unwrap(), a.id)
    }

    async fn quote_status(pool: &SqlitePool, id: i64) -> String {
        let (s,): (String,) = sqlx::query_as("SELECT status FROM quotes WHERE id = ?")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
        s
    }

    #[tokio::test]
    async fn resume_follows_each_owner_decision() {
        use approval::{Decision, decide};
        let pool = seeded("resume").await;

        let (q, a) = pending_quote(&pool).await;
        assert!(matches!(
            resume(&pool, a).await,
            Err(FlowError::StillPending(_))
        ));
        decide(&pool, a, Decision::Approve { note: None })
            .await
            .unwrap();
        let Resumed::Send {
            quote_id,
            customer_message,
            ..
        } = resume(&pool, a).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(quote_id, q);
        assert!(
            customer_message.contains("PVC Pipe 1/2 inch")
                && customer_message.contains("Rs 424.80")
        );
        assert_eq!(quote_status(&pool, q).await, "approved");

        let (q, a) = pending_quote(&pool).await;
        decide(
            &pool,
            a,
            Decision::Reject {
                reason: "customer owes money".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            resume(&pool, a).await.unwrap(),
            Resumed::Rejected {
                enquiry_id: 1,
                quote_id: q,
                reason: "customer owes money".into()
            }
        );
        assert_eq!(quote_status(&pool, q).await, "rejected");
        assert_eq!(status(&pool, 1).await, "closed");

        let (q, a) = pending_quote(&pool).await;
        let edit = json!({ "enquiry_id": 1, "quote_id": q, "lines": [{ "product_id": 1, "qty": 2, "unit_price_paise": 17000 }] });
        decide(
            &pool,
            a,
            Decision::Edit {
                payload: edit.clone(),
                note: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            resume(&pool, a).await.unwrap(),
            Resumed::Edited {
                enquiry_id: 1,
                quote_id: q,
                payload: edit
            }
        );

        assert!(matches!(
            resume(&pool, 999).await,
            Err(FlowError::UnknownApproval(999))
        ));
        let other = approval::request_approval(&pool, ActionType::Reminder, &json!({}))
            .await
            .unwrap();
        assert!(matches!(
            resume(&pool, other.id).await,
            Err(FlowError::NotQuoteApproval(_))
        ));
    }

    #[tokio::test]
    async fn agent_retries_leave_only_the_last_quote_for_approval() {
        let pool = seeded("supersede").await;
        let parsed = r#"{"items":[{"description":"LED bulb 9W","quantity":10,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let quote = |id| {
            call(
                id,
                "create_quote",
                json!({ "enquiry_id": 5, "lines": [{ "product_id": 18, "qty": 10 }] }),
            )
        };
        let (_, client) =
            mock_chat(vec![answer(parsed), quote("a"), quote("b"), answer("done")]).await;
        let Outcome::Quoted { quote, .. } = draft_quote(&client, &pool, 5).await.unwrap() else {
            panic!()
        };
        let last = quote["id"].as_i64().unwrap();
        assert_eq!(quote_status(&pool, last).await, "pending_approval");
        assert_eq!(quote_status(&pool, last - 1).await, "superseded");
        assert_eq!(approval::list_pending(&pool).await.unwrap().len(), 1);
    }
}
