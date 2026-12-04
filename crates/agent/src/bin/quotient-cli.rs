//! Command-line test of the enquiry-to-draft-quote flow (P1/T6).
//!
//! quotient-cli --enquiry <id>                  quote an existing enquiry
//! quotient-cli --customer <id> "<message>"     store a new enquiry and quote it
//!
//! Reads GROQ_API_KEY (required) and DATABASE_URL (default sqlite://quotient.db) from env or .env.

use std::process::ExitCode;

use quotient_agent::{Client, Outcome, draft_quote};
use quotient_core::enquiry;

const USAGE: &str =
    "usage:\n  quotient-cli --enquiry <id>\n  quotient-cli --customer <id> \"<message>\"";

fn rupees(paise: &serde_json::Value) -> String {
    let p = paise.as_i64().unwrap_or(0);
    format!("Rs {}.{:02}", p / 100, p % 100)
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    dotenvy::dotenv().ok();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let id_arg = |s: &str| {
        s.parse::<i64>()
            .map_err(|_| format!("not an id: {s}\n{USAGE}"))
    };

    let client = Client::from_env().map_err(|e| e.to_string())?;
    let db_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://quotient.db".into());
    let pool = quotient_core::connect(&db_url)
        .await
        .map_err(|e| format!("cannot open {db_url}: {e}"))?;
    quotient_core::seed(&pool)
        .await
        .map_err(|e| e.to_string())?;

    let enquiry_id = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--enquiry", id] => id_arg(id)?,
        ["--customer", id, message] => enquiry::create_enquiry(&pool, id_arg(id)?, message)
            .await
            .map_err(|e| format!("cannot store enquiry: {e}"))?,
        _ => return Err(USAGE.into()),
    };
    println!("enquiry {enquiry_id}");

    match draft_quote(&client, &pool, enquiry_id)
        .await
        .map_err(|e| e.to_string())?
    {
        Outcome::Clarify { question } => {
            println!("needs clarification, ask customer:\n  {question}")
        }
        Outcome::NoQuote { summary } => println!("no quote created:\n  {summary}"),
        Outcome::Quoted { quote, summary } => {
            println!("draft quote {} (awaiting owner approval)", quote["id"]);
            for l in quote["lines"].as_array().into_iter().flatten() {
                println!(
                    "  {:>5} {:<5} {:<40} {:>14}",
                    l["qty"],
                    l["unit"].as_str().unwrap_or(""),
                    l["name"].as_str().unwrap_or(""),
                    rupees(&l["amount_paise"])
                );
            }
            println!(
                "  subtotal {}  GST {}  total {}",
                rupees(&quote["subtotal_paise"]),
                rupees(&quote["tax_paise"]),
                rupees(&quote["total_paise"])
            );
            println!("agent note:\n  {summary}");
        }
    }
    Ok(())
}
