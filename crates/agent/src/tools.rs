//! Agent tools backed by the shop database (`quotient-core`).
//!
//! Money is in paise and GST in basis points, as stored. Unknown ids come back as tool
//! errors so the model can recover (ask the customer, search again, offer a substitute).

use quotient_core::{
    SqlitePool, catalog,
    quote::{self, LineInput},
};
use serde_json::{Value, json};

use crate::agent::Tool;

const SEARCH_LIMIT: usize = 5;

/// The catalog and quoting tools, all sharing one database pool.
pub fn shop_tools(pool: SqlitePool) -> Vec<Tool> {
    vec![
        search_products(pool.clone()),
        check_stock(pool.clone()),
        get_price(pool.clone()),
        find_substitute(pool.clone()),
        create_quote(pool),
    ]
}

fn int_arg(args: &Value, key: &str) -> Result<i64, String> {
    args[key]
        .as_i64()
        .ok_or_else(|| format!("`{key}` must be an integer"))
}

fn db_err(e: impl std::fmt::Display) -> String {
    format!("database error: {e}")
}

fn search_products(pool: SqlitePool) -> Tool {
    Tool::new(
        "search_products",
        "Find catalog products for one or more descriptions (name, size, material). Pass every \
         item of the enquiry at once in `queries`. Returns, per query, up to 5 products with id, \
         name, unit, price_paise, gst_rate_bps and stock_qty. Use the id in other tools. An empty \
         list means no match: ask the customer instead of guessing.",
        json!({
            "type": "object",
            "properties": {
                "queries": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 30,
                    "items": { "type": "string" },
                    "description": "e.g. [\"PVC pipe 1/2 inch\", \"MCB 32A\"]"
                },
                "query": { "type": "string", "description": "a single description (older form)" }
            },
            "additionalProperties": false
        }),
        move |args| {
            let pool = pool.clone();
            async move {
                // One query: the plain list, as before. Several: a list per query.
                if let Some(query) = args["query"].as_str() {
                    let hits = catalog::search_products(&pool, query, SEARCH_LIMIT).await.map_err(db_err)?;
                    return Ok(json!(hits));
                }
                let queries = args["queries"]
                    .as_array()
                    .filter(|q| !q.is_empty() && q.len() <= 30)
                    .ok_or("`queries` must be a list of 1 to 30 descriptions")?;
                let mut out = Vec::with_capacity(queries.len());
                for q in queries {
                    let query = q.as_str().ok_or("every query must be a string")?;
                    let hits = catalog::search_products(&pool, query, SEARCH_LIMIT).await.map_err(db_err)?;
                    // The best match is out of stock: show in-stock alternatives now, which
                    // saves the model a find_substitute round.
                    let mut entry = json!({ "query": query, "products": hits });
                    if let Some(best) = hits.first()
                        && best.stock_qty <= 0
                    {
                        let subs = catalog::find_substitute(&pool, best.id, 1).await.map_err(db_err)?;
                        entry["in_stock_alternatives_for_first"] = json!(subs);
                    }
                    out.push(entry);
                }
                Ok(json!(out))
            }
        },
    )
}

fn check_stock(pool: SqlitePool) -> Tool {
    Tool::new(
        "check_stock",
        "Current available quantity of a product.",
        json!({
            "type": "object",
            "properties": { "product_id": { "type": "integer" } },
            "required": ["product_id"],
            "additionalProperties": false
        }),
        move |args| {
            let pool = pool.clone();
            async move {
                let id = int_arg(&args, "product_id")?;
                match catalog::check_stock(&pool, id).await.map_err(db_err)? {
                    Some(qty) => Ok(json!({ "product_id": id, "stock_qty": qty })),
                    None => Err(format!("product {id} not found")),
                }
            }
        },
    )
}

fn get_price(pool: SqlitePool) -> Tool {
    Tool::new(
        "get_price",
        "Catalog unit price (paise) and GST rate (basis points) of a product. Discounts are not \
         yours to give: the owner decides them during approval.",
        json!({
            "type": "object",
            "properties": { "product_id": { "type": "integer" } },
            "required": ["product_id"],
            "additionalProperties": false
        }),
        move |args| {
            let pool = pool.clone();
            async move {
                let id = int_arg(&args, "product_id")?;
                match catalog::get_price(&pool, id).await.map_err(db_err)? {
                    Some(price) => Ok(json!(price)),
                    None => Err(format!("product {id} not found")),
                }
            }
        },
    )
}

fn find_substitute(pool: SqlitePool) -> Tool {
    Tool::new(
        "find_substitute",
        "Up to 3 similar in-stock products (same category, closest price) when a product is out \
         of stock or short. Only use one that is the same or higher size, gauge or rating than \
         what was asked, never lower. Offer it to the customer; never swap silently.",
        json!({
            "type": "object",
            "properties": {
                "product_id": { "type": "integer" },
                "quantity": { "type": "integer", "description": "quantity the customer needs" }
            },
            "required": ["product_id", "quantity"],
            "additionalProperties": false
        }),
        move |args| {
            let pool = pool.clone();
            async move {
                let id = int_arg(&args, "product_id")?;
                let qty = int_arg(&args, "quantity")?;
                let subs = catalog::find_substitute(&pool, id, qty)
                    .await
                    .map_err(db_err)?;
                Ok(json!(subs))
            }
        },
    )
}

fn create_quote(pool: SqlitePool) -> Tool {
    Tool::new(
        "create_quote",
        "Create a draft quotation for an enquiry at catalog prices. GST and totals are computed \
         for you. The draft goes to the owner for approval before the customer sees it.",
        json!({
            "type": "object",
            "properties": {
                "enquiry_id": { "type": "integer" },
                "lines": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "product_id": { "type": "integer" },
                            "qty": { "type": "integer", "minimum": 1 }
                        },
                        "required": ["product_id", "qty"],
                        "additionalProperties": false
                    }
                },
                "note_for_owner": {
                    "type": "string",
                    "description": "One or two sentences for the owner: substitutes, reduced quantities or skipped items. Empty if everything matched."
                }
            },
            "required": ["enquiry_id", "lines"],
            "additionalProperties": false
        }),
        move |args| {
            let pool = pool.clone();
            async move {
                let enquiry_id = int_arg(&args, "enquiry_id")?;
                let lines = args["lines"]
                    .as_array()
                    .ok_or("`lines` must be an array")?
                    .iter()
                    .map(|l| {
                        Ok(LineInput {
                            product_id: int_arg(l, "product_id")?,
                            qty: int_arg(l, "qty")?,
                            // The model never sets prices; overrides are owner edits.
                            unit_price_paise: None,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                let q = quote::create_quote(&pool, enquiry_id, &lines)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!(q))
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Agent,
        test_util::{answer, mock_chat},
    };

    async fn seeded(name: &str) -> SqlitePool {
        let path =
            std::env::temp_dir().join(format!("quotient-agent-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&pool).await.unwrap();
        pool
    }

    fn tool(pool: &SqlitePool, name: &str) -> Tool {
        shop_tools(pool.clone())
            .into_iter()
            .find(|t| t.name == name)
            .unwrap()
    }

    #[tokio::test]
    async fn catalog_tools_return_data_or_errors() {
        let pool = seeded("tools-catalog").await;
        let hits = tool(&pool, "search_products")
            .call(json!({ "query": "PVC pipe 1/2 inch" }))
            .await
            .unwrap();
        assert_eq!(hits[0]["id"], 1);

        let stock = tool(&pool, "check_stock")
            .call(json!({ "product_id": 1 }))
            .await;
        assert_eq!(stock, Ok(json!({ "product_id": 1, "stock_qty": 120 })));
        let missing = tool(&pool, "get_price")
            .call(json!({ "product_id": 999 }))
            .await;
        assert_eq!(missing, Err("product 999 not found".into()));
        let bad = tool(&pool, "check_stock")
            .call(json!({ "product_id": "1" }))
            .await;
        assert_eq!(bad, Err("`product_id` must be an integer".into()));

        // 3 = PVC Pipe 1 inch, out of stock.
        let subs = tool(&pool, "find_substitute")
            .call(json!({ "product_id": 3, "quantity": 5 }))
            .await
            .unwrap();
        assert!(!subs.as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn create_quote_ignores_model_prices_and_reports_errors() {
        let pool = seeded("tools-quote").await;
        let q = tool(&pool, "create_quote")
            .call(json!({ "enquiry_id": 1, "lines": [{ "product_id": 1, "qty": 2, "unit_price_paise": 1 }] }))
            .await
            .unwrap();
        assert_eq!(q["lines"][0]["unit_price_paise"], 18000);
        assert_eq!(q["status"], "draft");

        let err = tool(&pool, "create_quote")
            .call(json!({ "enquiry_id": 1, "lines": [{ "product_id": 999, "qty": 1 }] }))
            .await
            .unwrap_err();
        assert!(err.contains("999"), "{err}");
    }

    #[tokio::test]
    async fn agent_drives_tools_end_to_end_into_a_stored_quote() {
        let pool = seeded("tools-e2e").await;
        let call = |id: &str, name: &str, args: Value| {
            json!({ "choices": [{ "message": { "role": "assistant", "content": null, "tool_calls": [
                { "id": id, "type": "function", "function": { "name": name, "arguments": args.to_string() } }
            ] } }] })
        };
        let (seen, client) = mock_chat(vec![
            call(
                "a",
                "search_products",
                json!({ "query": "PVC pipe 1/2 inch" }),
            ),
            call("b", "check_stock", json!({ "product_id": 1 })),
            call(
                "c",
                "create_quote",
                json!({ "enquiry_id": 1, "lines": [{ "product_id": 1, "qty": 20 }] }),
            ),
            answer("Draft quote ready for approval."),
        ])
        .await;
        let agent = Agent::new(
            client,
            "You are the shop assistant.",
            shop_tools(pool.clone()),
        );
        let run = agent
            .run("Enquiry 1: Need 20 PVC pipe half inch")
            .await
            .unwrap();

        assert_eq!(run.reply, "Draft quote ready for approval.");
        assert!(
            run.tool_calls.iter().all(|(_, _, r)| r.is_ok()),
            "{:?}",
            run.tool_calls
        );
        let names: Vec<_> = seen.lock().unwrap()[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names.len(), 5);

        let (count, total): (i64, i64) =
            quotient_core::db::query_as("SELECT COUNT(*), MAX(total_paise) FROM quotes WHERE enquiry_id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        // 20 x Rs 180 = Rs 3600 + 18% GST = Rs 4248.
        assert_eq!((count, total), (1, 424_800));
    }
}
