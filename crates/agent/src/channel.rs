//! Customer chat channel: one inbound message in, the shop's reply out.
//! Simulated chat for now; a WhatsApp webhook can call the same function later.

use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    chat::{self, ChatMessage, Direction},
    customer, enquiry,
};
use serde::Serialize;
use serde_json::json;

use crate::{Client, FlowError, Outcome, draft_quote};

pub const ACK_TEXT: &str =
    "Thank you! We are preparing your quotation and will send it here shortly.";
pub const NO_MATCH_TEXT: &str = "Sorry, we could not find these items in our catalogue. \
Could you share more details, such as size, type or brand?";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatState {
    /// We asked the customer a question; their next message answers it.
    Clarifying,
    /// A draft quote is waiting for the owner.
    AwaitingApproval,
    /// Nothing in the catalogue matched.
    NoMatch,
}

#[derive(Debug, Serialize)]
pub struct ChatReply {
    pub enquiry_id: i64,
    pub reply: Option<ChatMessage>,
    pub state: ChatState,
}

#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("customer {0} not found")]
    UnknownCustomer(i64),
    #[error("message is empty")]
    EmptyMessage,
    #[error(transparent)]
    Flow(#[from] FlowError),
    #[error("database error: {0}")]
    Db(#[from] quotient_core::DbError),
}

/// Store the customer's message, quote it (or ask a question), and store the reply.
/// An answer to an open clarifying question is merged with that enquiry's text.
pub async fn handle_message(
    client: &Client,
    pool: &SqlitePool,
    customer_id: i64,
    text: &str,
) -> Result<ChatReply, ChannelError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ChannelError::EmptyMessage);
    }
    customer::get_customer(pool, customer_id)
        .await?
        .ok_or(ChannelError::UnknownCustomer(customer_id))?;

    let raw = match enquiry::open_clarifying(pool, customer_id).await? {
        Some(prev) => {
            enquiry::update_enquiry(pool, prev.id, "closed", None).await?;
            format!("{}\nCustomer answer: {text}", prev.raw_text)
        }
        None => text.to_owned(),
    };
    let enquiry_id = enquiry::create_enquiry(pool, customer_id, &raw).await?;
    chat::add_message(pool, customer_id, Direction::In, text, Some(enquiry_id)).await?;
    let details = json!({ "customer_id": customer_id, "enquiry_id": enquiry_id, "text": text });
    audit::record(pool, Actor::Customer, "chat.received", &details).await?;

    let (reply_text, state) = match draft_quote(client, pool, enquiry_id).await? {
        Outcome::Clarify { question } => (question, ChatState::Clarifying),
        Outcome::Quoted { .. } => (ACK_TEXT.to_owned(), ChatState::AwaitingApproval),
        Outcome::NoQuote { .. } => (NO_MATCH_TEXT.to_owned(), ChatState::NoMatch),
    };
    let reply = chat::add_message(
        pool,
        customer_id,
        Direction::Out,
        &reply_text,
        Some(enquiry_id),
    )
    .await?;
    Ok(ChatReply {
        enquiry_id,
        reply: Some(reply),
        state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{answer, mock_chat};
    use serde_json::Value;

    async fn seeded(name: &str) -> SqlitePool {
        let path =
            std::env::temp_dir().join(format!("quotient-channel-{name}-{}.db", std::process::id()));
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

    #[tokio::test]
    async fn vague_message_then_answer_becomes_a_quote() {
        let pool = seeded("clarify").await;
        let vague = r#"{"items":[],"notes":null,"clarification":"Which size of blue pipe?"}"#;
        let clear = r#"{"items":[{"description":"Garden hose 1/2 inch","quantity":10,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let (seen, client) = mock_chat(vec![
            answer(vague),
            answer(clear),
            call(
                "a",
                "create_quote",
                json!({ "enquiry_id": 8, "lines": [{ "product_id": 5, "qty": 10 }] }),
            ),
            answer("Quoted 10 garden hoses."),
        ])
        .await;

        let first = handle_message(&client, &pool, 3, "Bhaiya blue pipe chahiye, 10 piece")
            .await
            .unwrap();
        assert_eq!(first.state, ChatState::Clarifying);
        assert_eq!(first.reply.unwrap().text, "Which size of blue pipe?");

        // Seed has 6 enquiries, so the answer creates enquiry 8.
        let second = handle_message(&client, &pool, 3, "half inch garden hose")
            .await
            .unwrap();
        assert_eq!(
            (second.enquiry_id, second.state),
            (8, ChatState::AwaitingApproval)
        );
        assert_eq!(second.reply.unwrap().text, ACK_TEXT);

        let merged = enquiry::get_enquiry(&pool, 8).await.unwrap().unwrap();
        assert!(
            merged.raw_text.contains("blue pipe")
                && merged.raw_text.contains("Customer answer: half inch")
        );
        assert_eq!(
            enquiry::get_enquiry(&pool, 7)
                .await
                .unwrap()
                .unwrap()
                .status,
            "closed"
        );
        let parse_req = seen.lock().unwrap()[1]["messages"][1]["content"].clone();
        assert!(parse_req.as_str().unwrap().contains("Customer answer"));

        let thread = chat::list_messages(&pool, 3).await.unwrap();
        let dirs: Vec<_> = thread.iter().map(|m| m.direction.as_str()).collect();
        assert_eq!(dirs, ["in", "out", "in", "out"]);
    }

    #[tokio::test]
    async fn no_match_unknown_customer_and_empty_message() {
        let pool = seeded("nomatch").await;
        let parsed = r#"{"items":[{"description":"gold tap","quantity":1,"unit":null}],"notes":null,"clarification":null}"#;
        let (_, client) = mock_chat(vec![answer(parsed), answer("Nothing matches.")]).await;
        let r = handle_message(&client, &pool, 1, "1 gold tap")
            .await
            .unwrap();
        assert_eq!(r.state, ChatState::NoMatch);
        assert_eq!(r.reply.unwrap().text, NO_MATCH_TEXT);

        assert!(matches!(
            handle_message(&client, &pool, 999, "hi").await,
            Err(ChannelError::UnknownCustomer(999))
        ));
        assert!(matches!(
            handle_message(&client, &pool, 1, "   ").await,
            Err(ChannelError::EmptyMessage)
        ));
    }
}
