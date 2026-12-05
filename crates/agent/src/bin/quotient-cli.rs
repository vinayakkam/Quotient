//! Command-line test of the enquiry-to-draft-quote flow.
//!
//! quotient-cli --enquiry <id>                  quote an existing enquiry
//! quotient-cli --customer <id> "<message>"     store a new enquiry and quote it
//! quotient-cli --resume <approval_id>          continue after the owner decided
//!
//! Groq key, model and shop UPI id come from the settings panel, falling back to
//! GROQ_API_KEY, GROQ_MODEL and SHOP_UPI_ID. DATABASE_URL defaults to sqlite://quotient.db.

use std::process::ExitCode;

use quotient_agent::{Outcome, Resumed, draft_quote, llm_client, on_decision};
use quotient_core::{enquiry, settings};

const USAGE: &str = "usage:\n  quotient-cli --enquiry <id>\n  quotient-cli --customer <id> \"<message>\"\n  quotient-cli --resume <approval_id>";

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

    let db_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://quotient.db".into());
    let pool = quotient_core::connect(&db_url)
        .await
        .map_err(|e| format!("cannot open {db_url}: {e}"))?;
    quotient_core::seed(&pool)
        .await
        .map_err(|e| e.to_string())?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    if let ["--resume", id] = args.as_slice() {
        let payee = settings::payee(&pool).await.map_err(|e| e.to_string())?;
        let (resumed, sent) = on_decision(&pool, id_arg(id)?, payee.as_ref())
            .await
            .map_err(|e| e.to_string())?;
        match resumed {
            Resumed::Send { quote_id, .. } => {
                let msg = sent.expect("approved quotes are sent");
                println!(
                    "quote {quote_id} approved and sent to customer {}:\n{}",
                    msg.customer_id, msg.text
                );
                for (label, url) in [
                    ("pdf", msg.pdf_url),
                    ("upi", msg.upi_url),
                    ("qr", msg.qr_url),
                ] {
                    if let Some(url) = url {
                        println!("  {label}: {url}");
                    }
                }
            }
            Resumed::Replanned {
                old_quote_id,
                quote,
                approval_id,
                error,
                ..
            } => match error {
                None => println!(
                    "quote {old_quote_id} edited by owner; rebuilt as quote {} (total {})\n\
                     waiting for owner approval {approval_id}",
                    quote["id"],
                    rupees(&quote["total_paise"])
                ),
                Some(e) => println!(
                    "owner edit could not be applied: {e}\n\
                     original quote {old_quote_id} is back in the queue as approval {approval_id}"
                ),
            },
            Resumed::Rejected {
                quote_id, reason, ..
            } => println!("quote {quote_id} rejected: {reason}\nnothing sent; enquiry closed"),
        }
        return Ok(());
    }

    let client = llm_client(&pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Groq API key is not set: add it in the settings panel or GROQ_API_KEY")?;
    let enquiry_id = match args.as_slice() {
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
        Outcome::NoQuote { summary, .. } => println!("no quote created:\n  {summary}"),
        Outcome::Catalogue => println!("customer asked for the catalogue; it is sent as a PDF"),
        Outcome::Quoted {
            quote,
            summary,
            approval_id,
        } => {
            println!(
                "draft quote {} waiting for owner approval {approval_id}",
                quote["id"]
            );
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
            println!(
                "next: owner decides via POST /api/approvals/{approval_id}/decision, then run \
                 quotient-cli --resume {approval_id}"
            );
        }
    }
    Ok(())
}
