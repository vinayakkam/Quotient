//! Quotient's API as a Vercel function (P2/T34). Vercel's Rust runtime builds this from
//! the repository-root Cargo.toml; `vercel.json` sends every `/api/...` request here.
//! Shop and accounts databases must be on Turso (no disk on Vercel), and payment
//! reminders run from Vercel Cron through `GET /api/cron/followups` (docs/vercel.md).

use tower::ServiceBuilder;
use vercel_runtime::{Error, axum::VercelLayer, run};

#[tokio::main]
async fn main() -> Result<(), Error> {
    tracing_subscriber::fmt().without_time().init();
    let (app, _tenants) = quotient_server::app_from_env().await?;
    run(ServiceBuilder::new().layer(VercelLayer::new()).service(app)).await
}
