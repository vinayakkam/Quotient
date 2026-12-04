//! Build the Groq client from runtime settings (settings panel) with `.env` as fallback.

use std::time::Duration;

use quotient_core::{SqlitePool, settings};

use crate::Client;

/// `None` when no Groq API key is configured in settings or `GROQ_API_KEY`.
/// `GROQ_BASE_URL` (env only) points the client at another endpoint, e.g. a test server.
pub async fn llm_client(pool: &SqlitePool) -> Result<Option<Client>, quotient_core::DbError> {
    let Some((key, _)) = settings::lookup(pool, settings::GROQ_API_KEY, "GROQ_API_KEY").await?
    else {
        return Ok(None);
    };
    let Ok(mut client) = Client::new(key, Duration::from_secs(60)) else {
        return Ok(None);
    };
    if let Some((model, _)) = settings::lookup(pool, settings::GROQ_MODEL, "GROQ_MODEL").await? {
        client.model = model;
    }
    if let Ok(url) = std::env::var("GROQ_BASE_URL") {
        client = client.with_base_url(url);
    }
    Ok(Some(client))
}
