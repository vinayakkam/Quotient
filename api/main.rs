//! Quotient's API as a Vercel function (P2/T34). Vercel's Rust runtime builds this from
//! the repository-root Cargo.toml; `vercel.json` sends every `/api/...` request here.
//! Shop and accounts databases must be on Turso (no disk on Vercel), and payment
//! reminders run from Vercel Cron through `GET /api/cron/followups` (docs/vercel.md).

use axum::{Json, Router, http::StatusCode};
use serde_json::json;
use tower::ServiceBuilder;
use vercel_runtime::{Error, axum::VercelLayer, run};

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt().without_time().init();
    let app = match quotient_server::app_from_env().await {
        Ok((app, _tenants)) => app,
        // A setup problem (database URL, token, Turso unreachable) would otherwise crash
        // the function on every call with no reason shown. Answer 503 with the reason
        // instead, so it can be read from /api/health. The reason never holds a token.
        Err(reason) => {
            eprintln!("Quotient could not start: {reason}");
            Router::new().fallback(move || {
                let reason = reason.clone();
                async move {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "error": format!("Quotient could not start: {reason}"), "help": "docs/vercel.md, step 3: environment variables" })),
                    )
                }
            })
        }
    };
    run(ServiceBuilder::new().layer(VercelLayer::new()).service(app)).await
}
