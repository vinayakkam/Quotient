//! Customer chat channel: one inbound message in, the shop's reply out.
//! Simulated chat for now; a WhatsApp webhook can call the same function later.

use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    chat::{self, Attachments, ChatMessage, Direction},
    customer, enquiry, order,
    payment::{self, Payee},
    quote, settings,
};
use serde::Serialize;
use serde_json::json;

use crate::{Client, FlowError, Outcome, Resumed, draft_quote, resume};

pub const ACK_TEXT: &str =
    "Thank you! We are preparing your quotation and will send it here shortly.";
pub const DUPLICATE_TEXT: &str = "We already have this request and your quotation is being \
prepared. We will send it here shortly.";
pub const HANDOFF_TEXT: &str = "Thank you! We have received your request and our team \
will get back to you shortly.";
pub const OUT_OF_STOCK_TEXT: &str = "Sorry, these items are out of stock right now. Our team \
will contact you about availability or a suitable alternative.";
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
    /// The items exist but none could be quoted (out of stock, no safe substitute).
    OutOfStock,
    /// The assistant failed; the enquiry is `failed` and waits for the owner.
    NeedsOwner,
    /// The customer asked what the shop has and got the catalogue.
    Catalogue,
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
    #[error("message is too long ({0} characters, at most {MAX_MESSAGE_CHARS})")]
    TooLong(usize),
    #[error("give customer_id or phone")]
    MissingCustomer,
    #[error("phone number {0:?} is not valid (8 to 15 digits)")]
    InvalidPhone(String),
    #[error("quotation {0} cannot take more items (not yours, not sent, paid or cancelled)")]
    CannotAddTo(i64),
    #[error("quote {0} was already sent")]
    AlreadySent(i64),
    #[error(transparent)]
    Flow(#[from] FlowError),
    #[error("database error: {0}")]
    Db(#[from] quotient_core::DbError),
}

/// Longest customer message accepted, in characters. An order with many lines fits.
pub const MAX_MESSAGE_CHARS: usize = 2000;

/// Store the customer's message, quote it (or ask a question), and store the reply.
/// An answer to an open clarifying question is merged with that enquiry's text.
pub async fn handle_message(
    client: &Client,
    pool: &SqlitePool,
    customer_id: i64,
    text: &str,
) -> Result<ChatReply, ChannelError> {
    receive(client, pool, customer_id, text, None).await
}

/// The customer adds items to an unpaid quotation they already have: one new enquiry
/// carries the earlier items plus the new ones, and approving its quote replaces the
/// old one (its order is cancelled and its stock released in the same step).
pub async fn add_to_quote(
    client: &Client,
    pool: &SqlitePool,
    customer_id: i64,
    quote_id: i64,
    text: &str,
) -> Result<ChatReply, ChannelError> {
    let open = customer::of_quote(pool, quote_id).await? == Some(customer_id)
        && quote::quote_status(pool, quote_id).await?.as_deref() == Some("sent")
        && order::order_for_quote(pool, quote_id)
            .await?
            .is_none_or(|o| o.payment_status == "unpaid" && o.status != "cancelled");
    let Some(q) = quote::get_quote(pool, quote_id).await?.filter(|_| open) else {
        return Err(ChannelError::CannotAddTo(quote_id));
    };
    let earlier: Vec<String> = q.lines.iter().map(|l| format!("{} {} {}", l.qty, l.unit, l.name)).collect();
    receive(client, pool, customer_id, text, Some((quote_id, earlier.join(", ")))).await
}

async fn receive(
    client: &Client,
    pool: &SqlitePool,
    customer_id: i64,
    text: &str,
    adds_to: Option<(i64, String)>,
) -> Result<ChatReply, ChannelError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ChannelError::EmptyMessage);
    }
    // Every message goes to the model, and answers are merged into the enquiry: a cap
    // keeps one customer from sending megabytes through a public link.
    let chars = text.chars().count();
    if chars > MAX_MESSAGE_CHARS {
        return Err(ChannelError::TooLong(chars));
    }
    customer::get_customer(pool, customer_id)
        .await?
        .ok_or(ChannelError::UnknownCustomer(customer_id))?;

    if let Some((quote_id, earlier)) = adds_to {
        let shown = format!("Add to quotation #{quote_id}: {text}");
        let raw = format!("{earlier}, and also {text}");
        return quote_enquiry(client, pool, customer_id, &shown, &raw, Some(quote_id)).await;
    }
    let clarifying = enquiry::open_clarifying(pool, customer_id).await?;
    // Same request again while its quote is still open: point to it instead of quoting twice.
    if clarifying.is_none()
        && let Some(dup) = enquiry::find_open_duplicate(pool, customer_id, text).await?
    {
        chat::add_message(pool, customer_id, Direction::In, text, Some(dup.id)).await?;
        let details = json!({ "customer_id": customer_id, "enquiry_id": dup.id, "text": text });
        audit::record(pool, Actor::Agent, "recovery.duplicate_enquiry", &details).await?;
        let reply = chat::add_message(
            pool,
            customer_id,
            Direction::Out,
            DUPLICATE_TEXT,
            Some(dup.id),
        )
        .await?;
        return Ok(ChatReply {
            enquiry_id: dup.id,
            reply: Some(reply),
            state: ChatState::AwaitingApproval,
        });
    }
    let (raw, replaces) = match clarifying {
        Some(prev) => {
            enquiry::update_enquiry(pool, prev.id, "closed", None).await?;
            // An answer to a question about added items still replaces that quotation.
            let replaces = enquiry::replaces(pool, prev.id).await?;
            (format!("{}\nCustomer answer: {text}", prev.raw_text), replaces)
        }
        None => (text.to_owned(), None),
    };
    quote_enquiry(client, pool, customer_id, text, &raw, replaces).await
}

/// New enquiry from `raw`, the customer's message `shown` in the chat, then a draft quote
/// (or a question) and the reply.
async fn quote_enquiry(
    client: &Client,
    pool: &SqlitePool,
    customer_id: i64,
    text: &str,
    raw: &str,
    replaces: Option<i64>,
) -> Result<ChatReply, ChannelError> {
    let enquiry_id = enquiry::create_enquiry(pool, customer_id, raw).await?;
    if let Some(old) = replaces {
        enquiry::set_replaces(pool, enquiry_id, old).await?;
    }
    chat::add_message(pool, customer_id, Direction::In, text, Some(enquiry_id)).await?;
    let details = json!({ "customer_id": customer_id, "enquiry_id": enquiry_id, "text": text });
    audit::record(pool, Actor::Customer, "chat.received", &details).await?;

    let (reply_text, state) = match draft_quote(client, pool, enquiry_id).await {
        Ok(Outcome::Catalogue) => {
            let (n, stocked, cats) = quotient_core::catalogue::counts(pool).await?;
            let text = format!(
                "Here is our catalogue: {n} items in {cats} categories, {stocked} in stock now, with rates and GST. \
                 Tell us the items and quantities you need and we will send a quotation."
            );
            let files = chat::Attachments { pdf_url: Some("/api/catalogue.pdf".into()), ..Default::default() };
            let reply = chat::add_outbound(pool, customer_id, &text, Some(enquiry_id), &files).await?;
            return Ok(ChatReply { enquiry_id, reply: Some(reply), state: ChatState::Catalogue });
        }
        Ok(Outcome::Clarify { question }) => (question, ChatState::Clarifying),
        Ok(Outcome::Quoted { .. }) => (ACK_TEXT.to_owned(), ChatState::AwaitingApproval),
        Ok(Outcome::NoQuote {
            in_catalogue: true, ..
        }) => (OUT_OF_STOCK_TEXT.to_owned(), ChatState::OutOfStock),
        Ok(Outcome::NoQuote { .. }) => (NO_MATCH_TEXT.to_owned(), ChatState::NoMatch),
        // The model or Groq failed even after retries: the enquiry is already `failed` and
        // logged; the customer is told a person will follow up instead of getting nothing.
        Err(e @ (FlowError::Parse(_) | FlowError::Agent(_))) => {
            let details = json!({ "enquiry_id": enquiry_id, "error": e.to_string() });
            audit::record(pool, Actor::Agent, "recovery.handoff", &details).await?;
            (HANDOFF_TEXT.to_owned(), ChatState::NeedsOwner)
        }
        Err(e) => return Err(e.into()),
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

/// Who sent a chat message: an existing `customer_id`, or a phone number (WhatsApp style).
/// An unknown phone number becomes a new customer, named `name` or the number.
pub async fn resolve_customer(
    pool: &SqlitePool,
    customer_id: Option<i64>,
    phone: Option<&str>,
    name: Option<&str>,
) -> Result<i64, ChannelError> {
    match (customer_id, phone) {
        (Some(id), _) => Ok(id),
        (None, Some(phone)) => {
            let (c, created) = customer::find_or_create_by_phone(pool, phone, name)
                .await?
                .ok_or_else(|| ChannelError::InvalidPhone(phone.to_owned()))?;
            if created {
                let details = json!({ "customer_id": c.id, "phone": c.phone, "name": c.name });
                audit::record(pool, Actor::Agent, "customer.created", &details).await?;
            }
            Ok(c.id)
        }
        (None, None) => Err(ChannelError::MissingCustomer),
    }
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
    let mut body = text.to_owned();
    if let Some(g) = settings::shop(pool).await?.gstin {
        body += &format!("\nOur GSTIN: {g}");
    }
    if let Some(g) = customer::get_customer(pool, enq.customer_id)
        .await?
        .and_then(|c| c.gstin)
    {
        body += &format!("\nYour GSTIN on this quote: {g}");
    }
    if files.upi_url.is_some() {
        body += "\nPay by UPI with the link or QR code below.";
    }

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
    async fn adding_items_to_a_sent_quote_asks_for_the_whole_order() {
        let pool = seeded("add-to").await;
        let e = enquiry::create_enquiry(&pool, 3, "2 garden hose").await.unwrap(); // enquiry 7
        let line = quotient_core::quote::LineInput { product_id: 5, qty: 2, unit_price_paise: None };
        let q = quote::create_quote(&pool, e, &[line]).await.unwrap().id;
        // Not sent yet, or someone else's: refused before any model call.
        let (_, idle) = mock_chat(vec![]).await;
        assert!(matches!(add_to_quote(&idle, &pool, 3, q, "1 tap").await, Err(ChannelError::CannotAddTo(_))));
        quote::set_quote_status(&pool, q, "sent").await.unwrap();
        assert!(matches!(add_to_quote(&idle, &pool, 1, q, "1 tap").await, Err(ChannelError::CannotAddTo(_))));

        let parsed = r#"{"items":[{"description":"Garden hose","quantity":7,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let (_, client) = mock_chat(vec![
            answer(parsed),
            call("a", "create_quote", json!({ "enquiry_id": 8, "lines": [{ "product_id": 5, "qty": 7 }] })),
            answer("Quoted."),
        ])
        .await;
        let r = add_to_quote(&client, &pool, 3, q, "5 more garden hose").await.unwrap();
        assert_eq!((r.enquiry_id, r.state), (8, ChatState::AwaitingApproval));
        let (raw,): (String,) = quotient_core::db::query_as("SELECT raw_text FROM enquiries WHERE id = 8")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(raw.contains("2 ") && raw.ends_with("and also 5 more garden hose"), "{raw}");
        assert_eq!(enquiry::replaces(&pool, 8).await.unwrap(), Some(q));
        let shown = chat::list_messages(&pool, 3).await.unwrap();
        assert!(shown.iter().any(|m| m.text == format!("Add to quotation #{q}: 5 more garden hose")));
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
        let before = chat::list_messages(&pool, 1).await.unwrap().len();
        let long = "pipe ".repeat(MAX_MESSAGE_CHARS / 5 + 1);
        assert!(matches!(
            handle_message(&client, &pool, 1, &long).await,
            Err(ChannelError::TooLong(n)) if n > MAX_MESSAGE_CHARS
        ));
        assert_eq!(chat::list_messages(&pool, 1).await.unwrap().len(), before, "nothing stored");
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
        settings::set_setting(&pool, settings::SHOP_GSTIN, Some("27AAPFU0939F1ZV"))
            .await
            .unwrap();
        customer::set_gstin(&pool, 1, Some("29AAGCB7383J1Z4"))
            .await
            .unwrap();

        let (resumed, sent) = on_decision(&pool, a, Some(&payee("demostore@okaxis")))
            .await
            .unwrap();
        assert!(matches!(resumed, Resumed::Send { quote_id, .. } if quote_id == q));
        let msg = sent.unwrap();
        assert_eq!((msg.customer_id, msg.direction.as_str()), (1, "out"));
        assert!(msg.text.contains("PVC Pipe 1/2 inch") && msg.text.contains("Pay by UPI"));
        assert!(
            msg.text.contains("Our GSTIN: 27AAPFU0939F1ZV"),
            "{}",
            msg.text
        );
        assert!(
            msg.text
                .contains("Your GSTIN on this quote: 29AAGCB7383J1Z4")
        );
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

    #[tokio::test]
    async fn repeated_request_is_not_quoted_twice() {
        let pool = seeded("duplicate").await;
        let parsed = r#"{"items":[{"description":"LED bulb 9W","quantity":10,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        let (seen, client) = mock_chat(vec![
            answer(parsed),
            call(
                "a",
                "create_quote",
                json!({ "enquiry_id": 7, "lines": [{ "product_id": 18, "qty": 10 }] }),
            ),
            answer("Quoted."),
        ])
        .await;
        let first = handle_message(&client, &pool, 5, "Need 10 LED bulb 9W")
            .await
            .unwrap();
        assert_eq!(first.state, ChatState::AwaitingApproval);
        let calls = seen.lock().unwrap().len();

        let again = handle_message(&client, &pool, 5, "need 10  LED bulb 9w")
            .await
            .unwrap();
        assert_eq!(
            (again.enquiry_id, again.state),
            (first.enquiry_id, ChatState::AwaitingApproval)
        );
        assert_eq!(again.reply.unwrap().text, DUPLICATE_TEXT);
        assert_eq!(
            seen.lock().unwrap().len(),
            calls,
            "no model call for a duplicate"
        );
        let pending = quotient_core::approval::list_pending(&pool).await.unwrap();
        assert_eq!(pending.len(), 1);
    }

    #[tokio::test]
    async fn owner_is_warned_about_short_stock_and_skipped_items() {
        let pool = seeded("warnings").await;
        let parsed = r#"{"items":[{"description":"PVC pipe 1 inch","quantity":5,"unit":"pcs"},{"description":"gold tap","quantity":1,"unit":null}],"notes":null,"clarification":null}"#;
        // Seed product 3 (PVC Pipe 1 inch) has 0 in stock; the agent skips the gold tap.
        let (_, client) = mock_chat(vec![
            answer(parsed),
            call(
                "a",
                "create_quote",
                json!({ "enquiry_id": 7, "lines": [{ "product_id": 3, "qty": 5 }] }),
            ),
            answer("Quoted the pipe; no gold tap in the catalogue."),
        ])
        .await;
        handle_message(&client, &pool, 1, "5 PVC pipe 1 inch and 1 gold tap")
            .await
            .unwrap();
        let a = &quotient_core::approval::list_pending(&pool).await.unwrap()[0];
        let warnings = a.payload["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0]
                .as_str()
                .unwrap()
                .starts_with("Only 0 of PVC Pipe 1 inch")
        );
        assert!(
            warnings[1]
                .as_str()
                .unwrap()
                .contains("asked for 2 items but the quote has 1")
        );
        assert!(
            a.payload["summary"]
                .as_str()
                .unwrap()
                .starts_with("CHECK BEFORE APPROVING")
        );
    }

    #[tokio::test]
    async fn customers_resolved_by_id_or_phone() {
        let pool = seeded("resolve").await;
        assert_eq!(
            resolve_customer(&pool, Some(4), None, None).await.unwrap(),
            4
        );
        // Seed customer 2 has +919820011002.
        assert_eq!(
            resolve_customer(&pool, None, Some("+91 98200 11002"), None)
                .await
                .unwrap(),
            2
        );
        let new = resolve_customer(&pool, None, Some("+91 90000 12345"), Some("Asha"))
            .await
            .unwrap();
        assert_eq!(
            customer::get_customer(&pool, new)
                .await
                .unwrap()
                .unwrap()
                .name,
            "Asha"
        );
        assert_eq!(
            audit::list(&pool, 1).await.unwrap()[0].action,
            "customer.created"
        );
        assert!(matches!(
            resolve_customer(&pool, None, Some("12"), None).await,
            Err(ChannelError::InvalidPhone(_))
        ));
        assert!(matches!(
            resolve_customer(&pool, None, None, None).await,
            Err(ChannelError::MissingCustomer)
        ));
    }

    #[tokio::test]
    async fn assistant_failure_hands_off_to_the_owner() {
        use crate::test_util::status;
        let pool = seeded("handoff").await;
        let (_, client) = mock_chat(vec![status(503, "service_unavailable")]).await;
        let r = handle_message(&client, &pool, 1, "Need 10 LED bulb 9W")
            .await
            .unwrap();
        assert_eq!(r.state, ChatState::NeedsOwner);
        assert_eq!(r.reply.unwrap().text, HANDOFF_TEXT);
        let e = enquiry::get_enquiry(&pool, r.enquiry_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(e.status, "failed");
        let actions: Vec<_> = audit::list(&pool, 5)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert!(
            actions.contains(&"recovery.handoff".to_owned()),
            "{actions:?}"
        );
    }

    #[tokio::test]
    async fn out_of_stock_items_get_an_honest_reply() {
        let pool = seeded("oos").await;
        let parsed = r#"{"items":[{"description":"LED bulb 12W","quantity":20,"unit":"pcs"}],"notes":null,"clarification":null}"#;
        // The agent finds the 12W bulb (0 in stock) and declines the lower-rated 9W.
        let (_, client) = mock_chat(vec![
            answer(parsed),
            call("a", "search_products", json!({ "query": "LED bulb 12W" })),
            answer("LED Bulb 12W is out of stock and 9W is lower rated, so nothing quoted."),
        ])
        .await;
        let r = handle_message(&client, &pool, 6, "Need 20 LED bulb 12W")
            .await
            .unwrap();
        assert_eq!(r.state, ChatState::OutOfStock);
        assert_eq!(r.reply.unwrap().text, OUT_OF_STOCK_TEXT);
        let e = enquiry::get_enquiry(&pool, r.enquiry_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(e.status, "failed", "stays on the owner's follow-up list");
    }
}
