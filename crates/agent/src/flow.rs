//! Enquiry to draft quote: parse the message, let the agent pick products and quote, then
//! pause for the owner (`approvals` queue) and resume on the decision.
//! Shared by the CLI and, later, the chat channel.

use quotient_core::{
    SqlitePool,
    approval::{self, ActionType},
    audit::{self, Actor},
    catalog, enquiry,
    quote::{self, LineInput},
};
use std::time::Instant;

use serde_json::{Value, json};

use crate::{Agent, AgentError, Client, ParseError, Run, parse_enquiry, shop_tools};

pub const SHOP_SYSTEM: &str = "You are the quoting assistant of a small Indian hardware and \
building-materials shop. You get an enquiry id and the items a customer asked for.
Be quick: start with ONE search_products call whose `queries` lists every item. Its results \
already include stock_qty, so do not call check_stock or get_price for those products. When a \
product's stock_qty is below the quantity asked, look at in_stock_alternatives_for_first (or call \
find_substitute) and quote a safe substitute if there is one. A substitute must be at least as capable as what was asked: the same or a larger \
size, gauge, thickness, amp or watt rating, grade or capacity, never smaller or lower-rated \
(thinner wire or a lower-rated MCB can be unsafe). If no safe substitute is in stock, quote the \
available quantity or leave the item out, and say so.
Then call create_quote once with all lines and a short note_for_owner naming any substitutes, \
reduced quantities or skipped items; that ends your work. Use only product ids returned by \
search_products; never guess ids or prices. Skip an item you cannot match and say so in the note. \
If nothing can be quoted, do not call create_quote: reply with one sentence saying why.";

/// Sent once when the agent ends without a quote although the customer asked for items.
const NUDGE: &str = "You have not created a quote yet. Call create_quote now with every \
product you matched. If no requested item is in the catalogue, reply with one sentence \
saying so instead.";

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
    #[error("approval {0} was already re-planned")]
    AlreadyReplanned(i64),
    #[error("database error: {0}")]
    Db(#[from] quotient_core::DbError),
}

#[derive(Debug)]
pub enum Outcome {
    /// Message too vague to quote; send this question to the customer.
    Clarify { question: String },
    /// The customer asked what the shop has; send the catalogue PDF.
    Catalogue,
    /// A draft quote was stored and is waiting in the approval queue. `quote` is
    /// `quotient_core::quote::Quote` as JSON; `summary` is the agent's note for the owner.
    Quoted {
        quote: Value,
        summary: String,
        approval_id: i64,
    },
    /// The agent finished without creating a quote (nothing matched the catalog).
    NoQuote {
        summary: String,
        /// The agent found matching products but quoted none (out of stock, or no safe
        /// substitute), as opposed to nothing in the catalogue matching.
        in_catalogue: bool,
    },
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
    /// Owner edited the quote. The quote was rebuilt from the edit and filed as a new
    /// pending approval (`approval_id`). If the edit could not be applied, `error` says
    /// why and the original quote is back in the queue unchanged.
    Replanned {
        enquiry_id: i64,
        old_quote_id: i64,
        quote: Value,
        approval_id: i64,
        error: Option<String>,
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
    let started = Instant::now();
    let mut t = Timing::default();
    let result = draft_quote_timed(client, pool, enquiry_id, &mut t).await;
    let outcome = match &result {
        Ok(Outcome::Clarify { .. }) => "clarifying",
        Ok(Outcome::Catalogue) => "catalogue",
        Ok(Outcome::Quoted { .. }) => "quoted",
        Ok(Outcome::NoQuote { in_catalogue: true, .. }) => "out_of_stock",
        Ok(Outcome::NoQuote { .. }) => "no_match",
        Err(FlowError::UnknownEnquiry(_)) => return result,
        Err(_) => "failed",
    };
    let details = json!({
        "enquiry_id": enquiry_id,
        "outcome": outcome,
        "total_ms": started.elapsed().as_millis() as u64,
        "parse_ms": t.parse_ms,
        "agent_ms": t.model_ms + t.tool_ms,
        "model_ms": t.model_ms,
        "tool_ms": t.tool_ms,
        "model_calls": t.model_calls,
        "tool_calls": t.tool_calls,
    });
    // Timing is for metrics only: a failed write must not change the result or hide an error.
    let _ = audit::record(pool, Actor::Agent, "enquiry.timing", &details).await;
    result
}

/// Where the time of one `draft_quote` went, for the time-saved metric.
#[derive(Debug, Default)]
struct Timing {
    parse_ms: u64,
    model_calls: u32,
    model_ms: u64,
    tool_ms: u64,
    tool_calls: usize,
}

async fn draft_quote_timed(
    client: &Client,
    pool: &SqlitePool,
    enquiry_id: i64,
    t: &mut Timing,
) -> Result<Outcome, FlowError> {
    let enq = enquiry::get_enquiry(pool, enquiry_id)
        .await?
        .ok_or(FlowError::UnknownEnquiry(enquiry_id))?;

    let parse_started = Instant::now();
    let parsed = parse_enquiry(client, &enq.raw_text).await;
    t.parse_ms = parse_started.elapsed().as_millis() as u64;
    let parsed = match parsed {
        Ok(p) => p,
        Err(e) => {
            enquiry::update_enquiry(pool, enquiry_id, "failed", None).await?;
            let details =
                json!({ "enquiry_id": enquiry_id, "stage": "parse", "error": e.to_string() });
            audit::record(pool, Actor::Agent, "enquiry.failed", &details).await?;
            return Err(e.into());
        }
    };
    let parsed_json = json!(parsed).to_string();
    let details = json!({ "enquiry_id": enquiry_id, "parsed": parsed });
    audit::record(pool, Actor::Agent, "enquiry.parsed", &details).await?;

    if parsed.browse {
        enquiry::update_enquiry(pool, enquiry_id, "closed", Some(&parsed_json)).await?;
        return Ok(Outcome::Catalogue);
    }
    if let Some(question) = parsed.clarification.clone() {
        enquiry::update_enquiry(pool, enquiry_id, "clarifying", Some(&parsed_json)).await?;
        return Ok(Outcome::Clarify { question });
    }
    enquiry::update_enquiry(pool, enquiry_id, "parsed", Some(&parsed_json)).await?;

    let mut agent = Agent::new(client.clone(), SHOP_SYSTEM, shop_tools(pool.clone()));
    agent.finish_on = Some("create_quote");
    let task = format!(
        "Enquiry id: {enquiry_id}\nCustomer message: {}\nRequested items: {}",
        enq.raw_text,
        json!(parsed.items)
    );
    let mut run = match agent.run(&task).await {
        Ok(run) => run,
        Err(e) => {
            enquiry::update_enquiry(pool, enquiry_id, "failed", None).await?;
            let details =
                json!({ "enquiry_id": enquiry_id, "stage": "agent", "error": e.to_string() });
            audit::record(pool, Actor::Agent, "enquiry.failed", &details).await?;
            return Err(e.into());
        }
    };
    // The model sometimes stops without quoting although items were found: nudge it once.
    let quoted = |r: &Run| {
        r.tool_calls
            .iter()
            .any(|(name, _, result)| name == "create_quote" && result.is_ok())
    };
    if !quoted(&run) && !parsed.items.is_empty() {
        let mut messages = run.messages.clone();
        messages.push(json!({ "role": "user", "content": NUDGE }));
        let details = json!({ "enquiry_id": enquiry_id, "first_reply": run.reply });
        audit::record(pool, Actor::Agent, "recovery.nudged", &details).await?;
        if let Ok(next) = agent.continue_run(messages).await {
            run.tool_calls.extend(next.tool_calls);
            run.reply = next.reply;
            run.messages = next.messages;
            run.model_calls += next.model_calls;
            run.model_ms += next.model_ms;
            run.tool_ms += next.tool_ms;
        }
    }
    t.model_calls = run.model_calls;
    t.model_ms = run.model_ms;
    t.tool_ms = run.tool_ms;
    t.tool_calls = run.tool_calls.len();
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
            // The model's note covers substitutes and skipped items; the lines and total
            // come from the quote itself.
            run.reply = owner_summary(&quote, &run.reply);
            let warnings = owner_warnings(pool, &quote, Some(parsed.items.len())).await?;
            let request = approval::request_approval(
                pool,
                ActionType::SendQuote,
                &json!({
                    "enquiry_id": enquiry_id,
                    "quote_id": quote_id,
                    "quote": quote,
                    "summary": with_warnings(&run.reply, &warnings),
                    "warnings": warnings,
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
            let in_catalogue = run.tool_calls.iter().any(|(name, _, result)| {
                name == "search_products" && result.as_ref().is_ok_and(found_products)
            });
            Outcome::NoQuote {
                summary: run.reply,
                in_catalogue,
            }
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
            // Only the first resume moves it on; a sent quote stays sent.
            if quote::quote_status(pool, quote_id).await?.as_deref() == Some("pending_approval") {
                quote::set_quote_status(pool, quote_id, "approved").await?;
            }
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
        "edited" => {
            replan(
                pool,
                approval_id,
                enquiry_id,
                quote_id,
                &a.payload,
                a.owner_note,
            )
            .await?
        }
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

/// Rebuild an edited quote and send it back to the owner as a new approval.
async fn replan(
    pool: &SqlitePool,
    approval_id: i64,
    enquiry_id: i64,
    old_quote_id: i64,
    payload: &Value,
    owner_note: Option<String>,
) -> Result<Resumed, FlowError> {
    // shortcut: only catches repeats while the follow-up approval is still pending or the
    // old quote is superseded; store a replanned_into link on the approval if that matters.
    let replanned = |p: &Value| p["replanned_from"].as_i64() == Some(approval_id);
    if quote::quote_status(pool, old_quote_id).await?.as_deref() == Some("superseded")
        || approval::list_pending(pool)
            .await?
            .iter()
            .any(|a| replanned(&a.payload))
    {
        return Err(FlowError::AlreadyReplanned(approval_id));
    }

    // The owner's lines win; without them keep the old lines (prices included).
    let source = if payload["lines"].is_array() {
        &payload["lines"]
    } else {
        &payload["quote"]["lines"]
    };
    let lines: Result<Vec<LineInput>, String> = source
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| {
            let int = |k: &str| {
                l[k].as_i64()
                    .ok_or(format!("line `{k}` must be an integer"))
            };
            Ok(LineInput {
                product_id: int("product_id")?,
                qty: int("qty")?,
                unit_price_paise: match &l["unit_price_paise"] {
                    Value::Null => None,
                    v => Some(
                        v.as_i64()
                            .ok_or("line `unit_price_paise` must be an integer")?,
                    ),
                },
            })
        })
        .collect();
    let rebuilt = match lines {
        Ok(lines) => quote::create_quote(pool, enquiry_id, &lines)
            .await
            .map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };

    let old_quote = payload["quote"].clone();
    let (mut new_quote, summary, error) = match rebuilt {
        Ok(q) => {
            quote::set_quote_status(pool, old_quote_id, "superseded").await?;
            let q = json!(q);
            let summary = format!(
                "Owner edit applied{}. Total was {}, now {}.",
                owner_note.map(|n| format!(" ({n})")).unwrap_or_default(),
                rupees(&old_quote["total_paise"]),
                rupees(&q["total_paise"])
            );
            (q, summary, None)
        }
        Err(e) => {
            let summary =
                format!("Your edit could not be applied: {e}. The original quote is unchanged.");
            (old_quote.clone(), summary, Some(e))
        }
    };
    let new_quote_id = new_quote["id"].as_i64().unwrap_or(old_quote_id);
    new_quote["status"] = json!("pending_approval");
    let warnings = owner_warnings(pool, &new_quote, None).await?;
    let request = approval::request_approval(
        pool,
        ActionType::SendQuote,
        &json!({
            "enquiry_id": enquiry_id,
            "quote_id": new_quote_id,
            "quote": new_quote,
            "summary": with_warnings(&summary, &warnings),
            "warnings": warnings,
            "customer_message": customer_message_after_edit(&old_quote, &new_quote),
            "replanned_from": approval_id,
        }),
    )
    .await?;
    quote::set_quote_status(pool, new_quote_id, "pending_approval").await?;
    let details = json!({
        "approval_id": approval_id,
        "new_approval_id": request.id,
        "old_quote_id": old_quote_id,
        "new_quote_id": new_quote_id,
        "error": error,
    });
    audit::record(pool, Actor::Agent, "quote.replanned", &details).await?;
    Ok(Resumed::Replanned {
        enquiry_id,
        old_quote_id,
        quote: new_quote,
        approval_id: request.id,
        error,
    })
}

/// Problems the owner should see before approving: lines short of stock (approving would
/// fail) and requested items missing from the quote (the agent skipped what it could not
/// match). Checked in code, not left to the model's note.
async fn owner_warnings(
    pool: &SqlitePool,
    quote: &Value,
    requested_items: Option<usize>,
) -> Result<Vec<String>, FlowError> {
    let lines = quote["lines"].as_array().cloned().unwrap_or_default();
    let mut warnings = Vec::new();
    // Items added to an earlier quotation: approving replaces it, and the stock its
    // unpaid order holds comes back first, so it counts as available here.
    let replaced = match quote["enquiry_id"].as_i64() {
        Some(e) => enquiry::replaces(pool, e).await?,
        None => None,
    };
    let mut released: std::collections::HashMap<i64, i64> = Default::default();
    if let Some(old) = replaced {
        warnings.push(format!(
            "The customer added items to quotation #{old}. Approving this replaces it: its unpaid order is cancelled and its stock released."
        ));
        let holds = quotient_core::order::order_for_quote(pool, old)
            .await?
            .is_some_and(|o| o.status != "cancelled" && o.payment_status == "unpaid");
        if holds && let Some(q) = quote::get_quote(pool, old).await? {
            for l in q.lines {
                *released.entry(l.product_id).or_default() += l.qty;
            }
        }
    }
    for l in &lines {
        let (Some(id), Some(qty)) = (l["product_id"].as_i64(), l["qty"].as_i64()) else {
            continue;
        };
        let stock = catalog::check_stock(pool, id).await?.unwrap_or(0) + released.get(&id).copied().unwrap_or(0);
        let name = l["name"].as_str().unwrap_or("item");
        if stock < qty {
            warnings.push(format!(
                "Only {stock} of {name} in stock, quote has {qty}: reduce the quantity or offer a substitute."
            ));
            continue;
        }
        let quote_id = quote["id"].as_i64().unwrap_or_default();
        let others = quote::pending_demand(pool, id, quote_id).await?;
        if qty + others > stock {
            warnings.push(format!(
                "{name}: {stock} in stock, but other quotes waiting for approval already need \
                 {others}. Approving all of them needs {}; whichever is approved later will be \
                 short.",
                qty + others
            ));
        }
    }
    if let Some(asked) = requested_items
        && lines.len() < asked
    {
        warnings.push(format!(
            "Customer asked for {asked} items but the quote has {} lines: check the note for skipped items.",
            lines.len()
        ));
    }
    Ok(warnings)
}

/// The quote message plus a plain note for each requested product the owner reduced or
/// removed, so the customer is not surprised. Built from the quotes only: the owner's
/// private note is never shown to the customer.
fn customer_message_after_edit(old: &Value, new: &Value) -> String {
    let lines = |q: &Value| q["lines"].as_array().cloned().unwrap_or_default();
    let new_lines = lines(new);
    let mut notes = Vec::new();
    for o in lines(old) {
        let (id, asked) = (o["product_id"].as_i64(), o["qty"].as_i64().unwrap_or(0));
        let name = o["name"].as_str().unwrap_or("item");
        match new_lines.iter().find(|n| n["product_id"].as_i64() == id) {
            Some(n) => {
                let quoted = n["qty"].as_i64().unwrap_or(0);
                if quoted < asked {
                    notes.push(format!(
                        "We have quoted {quoted} of {name} instead of the {asked} you asked for."
                    ));
                }
            }
            None => notes.push(format!("{name} is not included in this quotation.")),
        }
    }
    let message = quote_message(new);
    if notes.is_empty() {
        message
    } else {
        format!("{}\n\n{message}", notes.join("\n"))
    }
}

fn with_warnings(summary: &str, warnings: &[String]) -> String {
    if warnings.is_empty() {
        return summary.to_owned();
    }
    format!(
        "CHECK BEFORE APPROVING:\n- {}\n\n{summary}",
        warnings.join("\n- ")
    )
}

/// "Rs 1,23,456.78", Indian digit grouping.
fn rupees(paise: &Value) -> String {
    quotient_core::activity::rupees(paise.as_i64().unwrap_or(0))
}

/// Customer-facing quote text, built from stored numbers only (no model output).
pub fn quote_message(quote: &Value) -> String {
    let mut text = format!("Quotation #{}\n", quote["id"]);
    for l in quote["lines"].as_array().into_iter().flatten() {
        // "- 10 kg Binding Wire: Rs 900.00"
        text += &format!(
            "- {} {} {}: {}\n",
            l["qty"],
            l["unit"].as_str().unwrap_or(""),
            l["name"].as_str().unwrap_or(""),
            rupees(&l["amount_paise"])
        );
    }
    text += &format!(
        "Subtotal {}, GST {}, Total {}.",
        rupees(&quote["subtotal_paise"]),
        rupees(&quote["tax_paise"]),
        rupees(&quote["total_paise"])
    );
    text
}

/// "Quoted 6 kg Binding Wire and 2 bag OPC Cement, total Rs 1,234.00." plus the model's note.
fn owner_summary(quote: &Value, note: &str) -> String {
    let lines: Vec<String> = quote["lines"]
        .as_array()
        .map(|l| {
            l.iter()
                .map(|l| format!("{} {} {}", l["qty"], l["unit"].as_str().unwrap_or(""), l["name"].as_str().unwrap_or("")))
                .collect()
        })
        .unwrap_or_default();
    let total = quotient_core::activity::rupees(quote["total_paise"].as_i64().unwrap_or(0));
    let base = format!("Quoted {}, total {total}.", lines.join(", "));
    if note.trim().is_empty() { base } else { format!("{base} {}", note.trim()) }
}

/// A search result with at least one product: a plain list of products (one query), or
/// a list of `{query, products}` (several queries).
fn found_products(r: &Value) -> bool {
    r.as_array().is_some_and(|a| {
        a.iter().any(|x| match x.get("products") {
            Some(p) => p.as_array().is_some_and(|p| !p.is_empty()),
            None => true,
        })
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn found_products_reads_both_search_shapes() {
        use serde_json::json;
        assert!(super::found_products(&json!([{ "id": 1 }])));
        assert!(!super::found_products(&json!([])));
        assert!(super::found_products(&json!([{ "query": "a", "products": [] }, { "query": "b", "products": [{ "id": 2 }] }])));
        assert!(!super::found_products(&json!([{ "query": "a", "products": [] }])));
    }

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
        // Written from the quote: the run ends at create_quote, without a summary call.
        assert_eq!(summary, "Quoted 10 pcs LED Bulb 9W, total Rs 1,108.80.");
        assert_eq!(status(&pool, id).await, "quoted");
        let task = seen.lock().unwrap()[1]["messages"][1]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(task.contains(&format!("Enquiry id: {id}")) && task.contains("LED bulb 9W"));

        // Audit trail, oldest first: customer message, parse, each tool call, approval request.
        let mut log = audit::list(&pool, 50).await.unwrap();
        log.reverse();
        let actions: Vec<_> = log
            .iter()
            .map(|e| (e.actor.as_str(), e.action.as_str()))
            .collect();
        assert_eq!(
            actions,
            [
                ("customer", "enquiry.received"),
                ("agent", "enquiry.parsed"),
                ("agent", "tool.search_products"),
                ("agent", "tool.create_quote"),
                ("agent", "approval.requested"),
                ("agent", "enquiry.timing"),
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
        let (s,): (String,) = quotient_core::db::query_as("SELECT status FROM quotes WHERE id = ?")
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

        // Edit: only the changed lines are sent; ids come from the merged payload.
        let (q, a) = pending_quote(&pool).await;
        let edit = json!({ "lines": [{ "product_id": 1, "qty": 3, "unit_price_paise": 17000 }] });
        decide(
            &pool,
            a,
            Decision::Edit {
                payload: edit,
                note: Some("loyal customer".into()),
            },
        )
        .await
        .unwrap();
        let Resumed::Replanned {
            old_quote_id,
            quote,
            approval_id,
            error,
            ..
        } = resume(&pool, a).await.unwrap()
        else {
            panic!()
        };
        assert_eq!((old_quote_id, error), (q, None));
        // 3 x Rs 170 = Rs 510 + 18% GST = Rs 601.80, at the owner's price.
        assert_eq!(quote["total_paise"], 60_180);
        assert_eq!(quote["lines"][0]["catalog_price_paise"], 18_000);
        assert_eq!(quote_status(&pool, q).await, "superseded");
        let new_id = quote["id"].as_i64().unwrap();
        assert_eq!(quote_status(&pool, new_id).await, "pending_approval");
        let next = approval::get_approval(&pool, approval_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.status, "pending");
        assert_eq!(next.payload["replanned_from"], a);
        assert!(
            next.payload["summary"]
                .as_str()
                .unwrap()
                .contains("loyal customer")
        );
        assert!(
            next.payload["customer_message"]
                .as_str()
                .unwrap()
                .contains("Rs 601.80")
        );
        assert!(matches!(
            resume(&pool, a).await,
            Err(FlowError::AlreadyReplanned(_))
        ));

        // Bad edit: the original quote goes back to the owner with the reason.
        let (q, a) = pending_quote(&pool).await;
        let bad = json!({ "lines": [{ "product_id": 999, "qty": 1 }] });
        decide(
            &pool,
            a,
            Decision::Edit {
                payload: bad,
                note: None,
            },
        )
        .await
        .unwrap();
        let Resumed::Replanned {
            quote,
            approval_id,
            error,
            ..
        } = resume(&pool, a).await.unwrap()
        else {
            panic!()
        };
        assert!(error.unwrap().contains("999"));
        assert_eq!(quote["id"], q);
        assert_eq!(quote_status(&pool, q).await, "pending_approval");
        let next = approval::get_approval(&pool, approval_id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            next.payload["summary"]
                .as_str()
                .unwrap()
                .contains("could not be applied")
        );
        assert!(matches!(
            resume(&pool, a).await,
            Err(FlowError::AlreadyReplanned(_))
        ));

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
        // Two create_quote calls in one reply: both quotes exist, only the last is sent.
        let args = json!({ "enquiry_id": 5, "lines": [{ "product_id": 18, "qty": 10 }] }).to_string();
        let twice = json!({ "choices": [{ "message": { "role": "assistant", "content": null, "tool_calls": [
            { "id": "a", "type": "function", "function": { "name": "create_quote", "arguments": args } },
            { "id": "b", "type": "function", "function": { "name": "create_quote", "arguments": args } }
        ] } }] });
        let (_, client) = mock_chat(vec![answer(parsed), twice]).await;
        let Outcome::Quoted { quote, .. } = draft_quote(&client, &pool, 5).await.unwrap() else {
            panic!()
        };
        let last = quote["id"].as_i64().unwrap();
        assert_eq!(quote_status(&pool, last).await, "pending_approval");
        assert_eq!(quote_status(&pool, last - 1).await, "superseded");
        assert_eq!(approval::list_pending(&pool).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn agent_that_forgets_to_quote_is_nudged_once() {
        let pool = seeded("nudge").await;
        let parsed = r#"{"items":[{"description":"LED bulb 9W","quantity":10,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let (seen, client) = mock_chat(vec![
            answer(parsed),
            answer("The LED bulb 9W is in stock."),
            call(
                "a",
                "create_quote",
                json!({ "enquiry_id": 5, "lines": [{ "product_id": 18, "qty": 10 }] }),
            ),
            answer("Quoted."),
        ])
        .await;
        let out = draft_quote(&client, &pool, 5).await.unwrap();
        assert!(matches!(out, Outcome::Quoted { .. }), "{out:?}");
        let nudge = seen.lock().unwrap()[2]["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        assert_eq!(nudge["content"], NUDGE);
        let log = audit::list(&pool, 50).await.unwrap();
        assert!(log.iter().any(|e| e.action == "recovery.nudged"));
    }

    #[tokio::test]
    async fn every_draft_records_one_timing_entry() {
        let pool = seeded("timing").await;
        let parsed = r#"{"items":[{"description":"LED bulb 9W","quantity":10,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let (_, client) = mock_chat(vec![
            answer(parsed),
            call("a", "search_products", json!({ "query": "LED bulb 9W" })),
            call(
                "b",
                "create_quote",
                json!({ "enquiry_id": 5, "lines": [{ "product_id": 18, "qty": 10 }] }),
            ),
            answer("Quoted."),
        ])
        .await;
        draft_quote(&client, &pool, 5).await.unwrap();
        let vague = r#"{"items":[],"notes":null,"clarification":"Which size?"}"#;
        let (_, client) = mock_chat(vec![answer(vague)]).await;
        draft_quote(&client, &pool, 3).await.unwrap();
        assert!(draft_quote(&client, &pool, 999).await.is_err());

        let timings: Vec<_> = audit::list(&pool, 100)
            .await
            .unwrap()
            .into_iter()
            .filter(|e| e.action == "enquiry.timing")
            .map(|e| e.details)
            .collect();
        assert_eq!(timings.len(), 2, "no entry for an unknown enquiry");
        let (clarify, quoted) = (&timings[0], &timings[1]);
        assert_eq!(
            (clarify["outcome"].clone(), clarify["model_calls"].clone()),
            (json!("clarifying"), json!(0))
        );
        assert_eq!(quoted["outcome"], "quoted");
        assert_eq!(
            (quoted["model_calls"].clone(), quoted["tool_calls"].clone()),
            (json!(2), json!(2))
        );
        let total = quoted["total_ms"].as_u64().unwrap();
        let parts = quoted["parse_ms"].as_u64().unwrap() + quoted["agent_ms"].as_u64().unwrap();
        assert!(total >= parts, "total {total} < parse + agent {parts}");
    }

    #[tokio::test]
    async fn competing_open_quotes_are_flagged_before_approval() {
        let pool = seeded("competing").await;
        // Customer A's quote for 8 of the 10 coils (product 14) is waiting for the owner.
        let line = |qty| quote::LineInput {
            product_id: 14,
            qty,
            unit_price_paise: None,
        };
        let a = quote::create_quote(&pool, 1, &[line(8)]).await.unwrap();
        quote::set_quote_status(&pool, a.id, "pending_approval")
            .await
            .unwrap();

        // Customer B asks for 7 at the same time.
        let parsed = r#"{"items":[{"description":"copper wire 4 sq mm","quantity":7,"unit":"coil"}],"notes":null,"clarification":null}"#;
        let (_, client) = mock_chat(vec![
            answer(parsed),
            call(
                "a",
                "create_quote",
                json!({ "enquiry_id": 2, "lines": [{ "product_id": 14, "qty": 7 }] }),
            ),
            answer("Quoted."),
        ])
        .await;
        let Outcome::Quoted { approval_id, .. } = draft_quote(&client, &pool, 2).await.unwrap()
        else {
            panic!()
        };
        let b = approval::get_approval(&pool, approval_id)
            .await
            .unwrap()
            .unwrap();
        let warning = b.payload["warnings"][0].as_str().unwrap();
        assert!(
            warning.contains("10 in stock") && warning.contains("already need 8"),
            "{warning}"
        );
        assert!(
            b.payload["summary"]
                .as_str()
                .unwrap()
                .starts_with("CHECK BEFORE APPROVING")
        );
    }

    #[tokio::test]
    async fn customer_is_told_what_the_owner_reduced_or_removed() {
        use approval::{Decision, decide};
        let pool = seeded("edit-notes").await;
        let lines = [
            quote::LineInput {
                product_id: 14,
                qty: 7,
                unit_price_paise: None,
            },
            quote::LineInput {
                product_id: 1,
                qty: 1,
                unit_price_paise: None,
            },
        ];
        let q = json!(quote::create_quote(&pool, 1, &lines).await.unwrap());
        let a = approval::request_approval(
            &pool,
            ActionType::SendQuote,
            &json!({ "enquiry_id": 1, "quote_id": q["id"], "quote": q, "customer_message": quote_message(&q) }),
        )
        .await
        .unwrap();
        let edit = json!({ "lines": [{ "product_id": 14, "qty": 2 }] });
        decide(
            &pool,
            a.id,
            Decision::Edit {
                payload: edit,
                note: Some("customer owes money".into()),
            },
        )
        .await
        .unwrap();
        let Resumed::Replanned { approval_id, .. } = resume(&pool, a.id).await.unwrap() else {
            panic!()
        };
        let next = approval::get_approval(&pool, approval_id)
            .await
            .unwrap()
            .unwrap();
        let msg = next.payload["customer_message"].as_str().unwrap();
        assert!(
            msg.starts_with(
                "We have quoted 2 of Copper Wire 4 sq mm, 90 m coil instead of the 7 you asked for."
            ),
            "{msg}"
        );
        assert!(
            msg.contains("PVC Pipe 1/2 inch, 3 m, white is not included in this quotation."),
            "{msg}"
        );
        assert!(!msg.contains("owes money"), "owner note must stay private");

        // A price-only edit adds no note.
        let old = json!({ "lines": [{ "product_id": 1, "qty": 2, "name": "Pipe" }] });
        let new = json!({ "id": 9, "lines": [{ "product_id": 1, "qty": 2, "name": "Pipe" }] });
        assert_eq!(customer_message_after_edit(&old, &new), quote_message(&new));
    }
}
