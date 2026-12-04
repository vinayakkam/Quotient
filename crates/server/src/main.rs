//! Quotient server for a laptop or a container host. On Vercel the same API runs as a
//! function (api/main.rs at the repository root).

#[tokio::main]
async fn main() {
    quotient_server::serve().await;
}
