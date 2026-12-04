//! "Make JSON with AI" (P1/T41): turns anything the owner pastes (a supplier price list,
//! CSV or spreadsheet rows, a WhatsApp message, notes) into the catalogue import file of
//! quotient_core::transfer. The model only fills the file; the owner reviews it before
//! importing, and the import validates every row again.

use quotient_core::transfer::{ImportFile, MAX_ROWS};
use serde_json::{Value, json};

use crate::Client;
use crate::parse::ParseError;

/// Longest text accepted (about 15 pages).
pub const MAX_INPUT: usize = 30_000;

const SYSTEM: &str = r#"You convert a shop owner's data into a JSON import file for a small shop in India (hardware, kirana or grocery, electronics, stationery, pharmacy, clothing or similar).
The input may be a price list, CSV or spreadsheet rows, a WhatsApp message or notes, in English, Hindi or Hinglish.
Reply with only a JSON object of this exact shape:
{"products": [{"name": string, "sku": string or null, "unit": string, "price": number, "gst": number, "stock": integer or null, "category": string, "hsn": string or null}],
 "customers": [{"name": string, "phone": string or null, "gstin": string or null}]}
Rules:
- One product per distinct item. Keep the item's size and variant in its name, e.g. "PVC Pipe 1/2 inch, 3 m".
- price is in rupees for one unit, before GST. If the text gives a price including GST, divide by (1 + gst/100) and round to 2 decimals.
- gst is a percent (0, 5, 12, 18 or 28). If the text does not say, use 18.
- unit is what one price buys: pcs, m, kg, litre, bag, coil, box, set, pair, tin. A pack priced as a whole (a 10 L paint tin, a 50 kg cement bag, a 90 m coil) is one unit (tin, bag, coil), with its size in the name, not litre, kg or m. Default pcs.
- category is one lowercase word that fits the shop, such as pipes, fittings, electrical, paint, tools, building, grocery, staples, snacks, beverages, phones, accessories, stationery, books, medicines, wellness, menswear, womenswear. Default general.
- stock only if the text gives a quantity in stock; otherwise null. sku and hsn only if the text gives them; never invent them.
- customers only for people or businesses the text names as customers, with phone numbers in international form (+91...) when given.
- Never invent products, prices or customers that are not in the text. Use empty lists when there are none."#;

fn validate(file: &ImportFile) -> Result<(), String> {
    if file.products.len() + file.customers.len() > MAX_ROWS {
        return Err(format!("more than {MAX_ROWS} rows"));
    }
    for (i, p) in file.products.iter().enumerate() {
        if p.name.trim().is_empty() {
            return Err(format!("products[{i}].name is empty"));
        }
        if !(p.price.is_finite() && p.price >= 0.0) {
            return Err(format!("products[{i}].price must be a number of rupees"));
        }
        if !(p.gst.is_finite() && (0.0..=100.0).contains(&p.gst)) {
            return Err(format!("products[{i}].gst must be a percent"));
        }
    }
    for (i, c) in file.customers.iter().enumerate() {
        if c.name.trim().is_empty() {
            return Err(format!("customers[{i}].name is empty"));
        }
    }
    Ok(())
}

/// Ask the model for the import file. One retry when its reply does not fit the shape.
pub async fn make_import_json(client: &Client, text: &str) -> Result<ImportFile, ParseError> {
    let text: String = text.chars().take(MAX_INPUT).collect();
    let mut messages = vec![json!({ "role": "system", "content": SYSTEM }), json!({ "role": "user", "content": text })];
    let mut last_err = String::new();
    for _ in 0..2 {
        let resp = client
            .chat(json!({ "messages": messages, "response_format": { "type": "json_object" }, "temperature": 0 }))
            .await?;
        let content = resp.pointer("/choices/0/message/content").and_then(Value::as_str).unwrap_or_default().to_owned();
        match serde_json::from_str::<ImportFile>(&content).map_err(|e| e.to_string()).and_then(|f| validate(&f).map(|()| f)) {
            Ok(file) => return Ok(file),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{answer, mock_chat};

    #[tokio::test]
    async fn retries_once_then_returns_the_file() {
        let good = r#"{"products":[{"name":"Ball Valve 1 inch","sku":null,"unit":"pcs","price":245.5,"gst":18,"stock":null,"category":"fittings","hsn":null}],"customers":[]}"#;
        let (seen, client) = mock_chat(vec![answer("{\"products\":[{\"name\":\"\"}]}"), answer(good)]).await;
        let file = make_import_json(&client, "Ball valve 1\" - 245.50 + GST").await.unwrap();
        assert_eq!(file.products[0].name, "Ball Valve 1 inch");
        assert_eq!(file.products[0].price, 245.5);
        let reqs = seen.lock().unwrap();
        assert_eq!(reqs.len(), 2, "one retry after the bad reply");
        assert_eq!(reqs[0]["response_format"]["type"], "json_object");
    }
}
