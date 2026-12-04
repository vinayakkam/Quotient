//! Customer chat channel: one inbound message in, the shop's reply out.
//! Simulated chat for now; a WhatsApp webhook can call the same function later.

use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    chat::{self, Attachments, ChatMessage, Direction},
    customer, enquiry, order,
    payment::{self, Payee},
    quote,
};
use serde::Serialize;
use serde_json::json;

use crate::{Client, FlowError, Outcome, Resumed, draft_quote, resume};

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
    #[error("quote {0} was already sent")]
    AlreadySent(i64),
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

/// Continue after the owner decided on a quote approval: approve sends the quote to the
/// customer's chat, edit re-plans it into a new approval, reject closes the enquiry.
/// Returns what `resume` did and, for an approval, the message that was sent.
pub async fn on_decision(
    pool: &SqlitePool,
    approval_id: i64,
    payee: Option<&Payee>,
) -> Result<(Resumed, Option<ChatMessage>), ChannelError> {
    let resumed = resume(pool, approval_id).await?;
    let sent = match &resumed {
        Resumed::Send {
            enquiry_id,
            quote_id,
            customer_message,
        } => Some(deliver_quote(pool, *enquiry_id, *quote_id, customer_message, payee).await?),
        _ => None,
    };
    Ok((resumed, sent))
}

/// `send_message`: post an approved quote to the customer's chat with the quote PDF and,
/// when the shop's UPI id is configured, a UPI payment link and QR for its order.
/// A payment-link failure is logged and the quote still goes out without it.
pub async fn deliver_quote(
    pool: &SqlitePool,
    enquiry_id: i64,
    quote_id: i64,
    text: &str,
    payee: Option<&Payee>,
) -> Result<ChatMessage, ChannelError> {
    if quote::quote_status(pool, quote_id).await?.as_deref() == Some("sent") {
        return Err(ChannelError::AlreadySent(quote_id));
    }
    let enq = enquiry::get_enquiry(pool, enquiry_id)
        .await?
        .ok_or(FlowError::UnknownEnquiry(enquiry_id))?;

    let mut files = Attachments {
        pdf_url: Some(format!("/api/quotes/{quote_id}/pdf")),
        ..Default::default()
    };
    let mut payment_error = None;
    if let (Some(payee), Some(order)) = (payee, order::order_for_quote(pool, quote_id).await?) {
        match payment::create_payment_link(pool, order.id, payee).await {
            Ok(link) => {
                files.upi_url = Some(link.upi_url);
                files.qr_url = Some(format!("/api/orders/{}/payment-qr.svg", order.id));
            }
            Err(e) => payment_error = Some(e.to_string()),
        }
    }
    let body = if files.upi_url.is_some() {
        format!("{text}\nPay by UPI with the link or QR code below.")
    } else {
        text.to_owned()
    };

    let msg = chat::add_outbound(pool, enq.customer_id, &body, Some(enquiry_id), &files).await?;
    quote::set_quote_status(pool, quote_id, "sent").await?;
    let details = json!({
        "customer_id": enq.customer_id,
        "enquiry_id": enquiry_id,
        "quote_id": quote_id,
        "message_id": msg.id,
        "pdf_url": files.pdf_url,
        "upi_url": files.upi_url,
        "payment_link_error": payment_error,
    });
    audit::record(pool, Actor::Agent, "chat.sent", &details).await?;
    Ok(msg)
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

    /// Draft enquiry 1 directly (no model) and file it for approval, as draft_quote does.
    async fn pending_quote(pool: &SqlitePool) -> (i64, i64) {
        use quotient_core::approval::{self, ActionType};
        let line = quote::LineInput {
            product_id: 1,
            qty: 2,
            unit_price_paise: None,
        };
        let q = json!(quote::create_quote(pool, 1, &[line]).await.unwrap());
        let id = q["id"].as_i64().unwrap();
        quote::set_quote_status(pool, id, "pending_approval")
            .await
            .unwrap();
        let payload = json!({ "enquiry_id": 1, "quote_id": id, "quote": q,
            "customer_message": crate::flow::quote_message(&q) });
        let a = approval::request_approval(pool, ActionType::SendQuote, &payload)
            .await
            .unwrap();
        (id, a.id)
    }

    fn payee(vpa: &str) -> Payee {
        Payee {
            vpa: vpa.into(),
            name: "Demo Store".into(),
        }
    }

    #[tokio::test]
    async fn approval_sends_quote_with_pdf_and_upi_once() {
        use quotient_core::approval::{Decision, decide};
        let pool = seeded("deliver").await;
        let (q, a) = pending_quote(&pool).await;
        decide(&pool, a, Decision::Approve { note: None })
            .await
            .unwrap();

        let (resumed, sent) = on_decision(&pool, a, Some(&payee("demostore@okaxis")))
            .await
            .unwrap();
        assert!(matches!(resumed, Resumed::Send { quote_id, .. } if quote_id == q));
        let msg = sent.unwrap();
        assert_eq!((msg.customer_id, msg.direction.as_str()), (1, "out"));
        assert!(msg.text.contains("PVC Pipe 1/2 inch") && msg.text.contains("Pay by UPI"));
        assert_eq!(msg.pdf_url, Some(format!("/api/quotes/{q}/pdf")));
        let upi = msg.upi_url.unwrap();
        assert!(
            upi.starts_with("upi://pay?")
                && upi.contains("pa=demostore@okaxis")
                && upi.contains("am=424.80"),
            "{upi}"
        );
        assert!(msg.qr_url.unwrap().ends_with("/payment-qr.svg"));
        assert_eq!(
            quote::quote_status(&pool, q).await.unwrap().as_deref(),
            Some("sent")
        );

        // A second resume does not send again or move the quote back to approved.
        assert!(matches!(
            on_decision(&pool, a, None).await,
            Err(ChannelError::AlreadySent(_))
        ));
        assert_eq!(
            quote::quote_status(&pool, q).await.unwrap().as_deref(),
            Some("sent")
        );
        assert_eq!(chat::list_messages(&pool, 1).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn quote_still_sent_without_or_with_bad_upi_id_and_reject_sends_nothing() {
        use quotient_core::approval::{Decision, decide};
        let pool = seeded("deliver-nopay").await;

        let (_, a) = pending_quote(&pool).await;
        decide(&pool, a, Decision::Approve { note: None })
            .await
            .unwrap();
        let (_, sent) = on_decision(&pool, a, None).await.unwrap();
        let msg = sent.unwrap();
        assert!(msg.pdf_url.is_some() && msg.upi_url.is_none() && !msg.text.contains("UPI"));

        let (_, a) = pending_quote(&pool).await;
        decide(&pool, a, Decision::Approve { note: None })
            .await
            .unwrap();
        let (_, sent) = on_decision(&pool, a, Some(&payee("not a vpa")))
            .await
            .unwrap();
        assert!(sent.unwrap().upi_url.is_none());
        let log = audit::list(&pool, 1).await.unwrap();
        assert!(
            log[0].details["payment_link_error"]
                .as_str()
                .unwrap()
                .contains("VPA")
        );

        let (_, a) = pending_quote(&pool).await;
        decide(
            &pool,
            a,
            Decision::Reject {
                reason: "no".into(),
            },
        )
        .await
        .unwrap();
        let (resumed, sent) = on_decision(&pool, a, None).await.unwrap();
        assert!(matches!(resumed, Resumed::Rejected { .. }) && sent.is_none());
        assert_eq!(chat::list_messages(&pool, 1).await.unwrap().len(), 2);
    }
}
