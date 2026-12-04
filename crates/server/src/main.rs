use axum::{Router, routing::get};

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".into());
    let addr = format!("0.0.0.0:{port}");

    let db_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://quotient.db".into());
    let db = quotient_core::connect(&db_url)
        .await
        .unwrap_or_else(|e| panic!("cannot open database {db_url}: {e}"));
    if quotient_core::seed(&db).await.expect("seeding failed") {
        tracing::info!("seeded empty database with demo data");
    }

    let app = Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .with_state(db);

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("cannot bind {addr}: {e}"));
    tracing::info!("listening on {addr}");
    axum::serve(listener, app).await.expect("server error");
}
