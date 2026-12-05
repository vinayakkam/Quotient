//! `parse_enquiry`: free-text customer message to validated structured items (JSON mode).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{self, Client};

/// One product line the customer asked for, as they described it (not yet matched to the catalog).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestedItem {
    /// Product described in plain English, including size/spec (e.g. "PVC pipe 1/2 inch").
    pub description: String,
    pub quantity: f64,
    /// Unit as stated (pcs, kg, bag, coil, m ...), if any.
    pub unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParsedEnquiry {
    pub items: Vec<RequestedItem>,
    /// Delivery date, place, or other request details.
    pub notes: Option<String>,
    /// Set when an item is too vague to quote; a question to send the customer.
    pub clarification: Option<String>,
    /// The customer asked what the shop has: send the catalogue.
    #[serde(default)]
    pub browse: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error(transparent)]
    Client(#[from] client::Error),
    #[error("model returned invalid enquiry JSON after retry: {0}")]
    Invalid(String),
}

const SYSTEM: &str = r#"You extract product orders from messages sent to a small Indian shop (hardware, building materials, kirana or grocery, electronics, stationery, pharmacy, clothing or similar).
Messages may be in English, Hindi, Hinglish, Kannada (Kannada script or written in Latin letters) or a mix, with typos.
Reply with only a JSON object of this exact shape:
{"items": [{"description": string, "quantity": number, "unit": string or null}], "notes": string or null, "clarification": string or null, "browse": boolean}
Rules:
- description: the product in plain English with size or spec, e.g. "PVC pipe 1/2 inch", "copper wire 2.5 sq mm".
- quantity: a positive number. If no quantity is given, use 1 and mention it in clarification.
- unit: as the customer stated it (pcs, kg, bag, coil, m, box), else null.
- notes: delivery date, place or other details, else null.
- clarification: if any item is too vague to price (missing size, type or material), a short polite question to the customer; else null. Write it in English when the message is in English (Indian product names, units or a polite "bhaiya" do not make it Hindi). Only when the message itself is mostly Hindi or Hinglish, reply in simple Hinglish in Latin script, never Devanagari. When the message is mostly Kannada, reply in simple Kannada in the same script the customer used.
- browse: true when the customer asks what the shop sells or has in stock, or for a list, price list or catalogue of items; then "items": [] and "clarification": null. Else false.
- If the message asks for no products and is not a browse request, return "items": [] and put a question in clarification.
- Never invent products, sizes or quantities that are not in the message."#;

/// Parse one customer message. Sends JSON mode, validates the result, and re-prompts once on failure.
pub async fn parse_enquiry(client: &Client, text: &str) -> Result<ParsedEnquiry, ParseError> {
    let mut messages = vec![
        json!({ "role": "system", "content": SYSTEM }),
        json!({ "role": "user", "content": text }),
    ];
    let mut last_err = String::new();
    for _ in 0..2 {
        let resp = client
            .chat(json!({
                "messages": messages,
                "response_format": { "type": "json_object" },
                "temperature": 0,
            }))
            .await?;
        let content = resp
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match serde_json::from_str::<ParsedEnquiry>(&content)
            .map_err(|e| e.to_string())
            .and_then(validate)
        {
            Ok(parsed) => return Ok(parsed),
            Err(e) => {
                last_err = e;
                messages.push(json!({ "role": "assistant", "content": content }));
                messages.push(json!({ "role": "user", "content": format!(
                    "That reply was rejected: {last_err}. Reply again with only the JSON object in the required shape."
                ) }));
            }
        }
    }
    Err(ParseError::Invalid(last_err))
}

fn validate(mut p: ParsedEnquiry) -> Result<ParsedEnquiry, String> {
    for (i, item) in p.items.iter_mut().enumerate() {
        item.description = item.description.trim().to_owned();
        if item.description.is_empty() {
            return Err(format!("items[{i}].description is empty"));
        }
        if !(item.quantity.is_finite() && item.quantity > 0.0) {
            return Err(format!("items[{i}].quantity must be a positive number"));
        }
        if item.unit.as_deref().is_some_and(|u| u.trim().is_empty()) {
            item.unit = None;
        }
    }
    let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
    if blank(&p.notes) {
        p.notes = None;
    }
    if blank(&p.clarification) {
        p.clarification = None;
    }
    if p.browse && p.items.is_empty() {
        p.clarification = None;
        return Ok(p);
    }
    p.browse = false;
    if p.items.is_empty() && p.clarification.is_none() {
        return Err("no items and no clarification question".into());
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{answer, mock_chat};

    const GOOD: &str = r#"{"items":[{"description":"PVC pipe 1/2 inch","quantity":20,"unit":"pcs"},
        {"description":"solvent cement","quantity":2,"unit":null}],"notes":"deliver tomorrow","clarification":null}"#;

    #[tokio::test]
    async fn parses_valid_json_in_json_mode() {
        let (seen, client) = mock_chat(vec![answer(GOOD)]).await;
        let p = parse_enquiry(&client, "Need 20 PVC pipe half inch, 2 solvent cement")
            .await
            .unwrap();
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.items[0].description, "PVC pipe 1/2 inch");
        assert_eq!(p.items[0].quantity, 20.0);
        assert_eq!(p.notes.as_deref(), Some("deliver tomorrow"));
        let req = &seen.lock().unwrap()[0];
        assert_eq!(req["response_format"]["type"], "json_object");
        assert_eq!(
            req["messages"][1]["content"],
            "Need 20 PVC pipe half inch, 2 solvent cement"
        );
    }

    #[tokio::test]
    async fn reprompts_once_with_the_error_then_succeeds() {
        let (seen, client) = mock_chat(vec![answer("not json"), answer(GOOD)]).await;
        let p = parse_enquiry(&client, "x").await.unwrap();
        assert_eq!(p.items.len(), 2);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let retry = seen[1]["messages"].as_array().unwrap();
        assert_eq!(retry[2]["content"], "not json");
        assert!(retry[3]["content"].as_str().unwrap().contains("rejected"));
    }

    #[tokio::test]
    async fn rejects_bad_quantity_and_extra_fields_then_gives_up() {
        let zero = r#"{"items":[{"description":"pipe","quantity":0,"unit":null}],"notes":null,"clarification":null}"#;
        let extra = r#"{"items":[],"notes":null,"clarification":"Which pipe?","price":5}"#;
        let (seen, client) = mock_chat(vec![answer(zero), answer(extra)]).await;
        let err = parse_enquiry(&client, "x").await.unwrap_err();
        assert!(matches!(err, ParseError::Invalid(ref e) if e.contains("unknown field")));
        let first_retry = &seen.lock().unwrap()[1]["messages"][3]["content"];
        assert!(
            first_retry
                .as_str()
                .unwrap()
                .contains("quantity must be a positive number")
        );
    }

    #[tokio::test]
    async fn vague_message_returns_clarification() {
        let vague = r#"{"items":[{"description":"blue pipe","quantity":10,"unit":"pcs"}],"notes":"",
            "clarification":"Which size and type of blue pipe do you need?"}"#;
        let (_, client) = mock_chat(vec![answer(vague)]).await;
        let p = parse_enquiry(&client, "Bhaiya blue pipe chahiye, 10 piece")
            .await
            .unwrap();
        assert_eq!(p.notes, None);
        assert!(p.clarification.unwrap().contains("size"));
    }

    #[test]
    fn empty_items_need_a_question() {
        let p = ParsedEnquiry {
            items: vec![],
            notes: None,
            clarification: Some("  ".into()),
            browse: false,
        };
        assert!(validate(p).is_err());
    }
}
