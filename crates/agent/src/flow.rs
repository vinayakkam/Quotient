//! Enquiry to draft quote: parse the message, then let the agent pick products and quote.
//! Shared by the CLI (P1/T6) and, later, the chat channel and approval flow.

use quotient_core::{SqlitePool, enquiry};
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
    #[error("database error: {0}")]
    Db(#[from] quotient_core::DbError),
}

#[derive(Debug)]
pub enum Outcome {
    /// Message too vague to quote; send this question to the customer.
    Clarify { question: String },
    /// A draft quote was stored; `quote` is `quotient_core::quote::Quote` as JSON and
    /// `summary` is the agent's note for the owner.
    Quoted { quote: Value, summary: String },
    /// The agent finished without creating a quote (nothing matched the catalog).
    NoQuote { summary: String },
}

/// Parse the enquiry, store the parse, and run the agent to draft a quote.
/// Enquiry status ends as `clarifying`, `quoted` or `failed`.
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
            return Err(e.into());
        }
    };
    let parsed_json = json!(parsed).to_string();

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
            return Err(e.into());
        }
    };

    let quote = run
        .tool_calls
        .iter()
        .rev()
        .filter(|(name, _, _)| name == "create_quote")
        .find_map(|(_, _, result)| result.as_ref().ok().cloned());
    Ok(match quote {
        Some(quote) => {
            enquiry::update_enquiry(pool, enquiry_id, "quoted", None).await?;
            Outcome::Quoted {
                quote,
                summary: run.reply,
            }
        }
        None => {
            enquiry::update_enquiry(pool, enquiry_id, "failed", None).await?;
            Outcome::NoQuote { summary: run.reply }
        }
    })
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
        let Outcome::Quoted { quote, summary } = out else {
            panic!("{out:?}")
        };
        assert_eq!(quote["lines"][0]["product_id"], 18);
        assert_eq!(quote["status"], "draft");
        assert_eq!(summary, "Quoted 10 x LED Bulb 9W.");
        assert_eq!(status(&pool, id).await, "quoted");
        let task = seen.lock().unwrap()[1]["messages"][1]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(task.contains(&format!("Enquiry id: {id}")) && task.contains("LED bulb 9W"));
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
}
