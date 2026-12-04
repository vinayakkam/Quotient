//! Quick JSON import and export of the catalogue and customers (P1/T41), owner only.
//!
//! GET  /api/data/export    the shop's products and customers as a downloadable JSON file
//! POST /api/data/import    the same JSON shape; adds new rows, updates known ones; per-row report
//! POST /api/data/convert   {"text": "..."} -> {"file": {...}}: the assistant turns pasted data
//!                          (price list, CSV, notes) into that JSON, for review before importing

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use quotient_agent::{Client, llm_client, make_import_json};
use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    transfer::{self, Action, ImportFile},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiError;

#[derive(Clone)]
struct DataState {
    db: SqlitePool,
    llm: Option<Client>,
}

pub fn router(db: SqlitePool, llm: Option<Client>) -> Router {
    Router::new()
        .route("/api/data/export", get(export))
        .route("/api/data/import", post(import))
        .route("/api/data/convert", post(convert))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .with_state(DataState { db, llm })
}

async fn export(State(s): State<DataState>) -> Result<Response, ApiError> {
    let file = transfer::export(&s.db).await?;
    let body = serde_json::to_string_pretty(&file).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"quotient-data.json\""),
        ],
        body,
    )
        .into_response())
}

async fn import(
    State(s): State<DataState>,
    body: Result<Json<ImportFile>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(file) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("not an import file: {}", e.body_text())))?;
    let report = transfer::import(&s.db, &file).await.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e))?;
    let summary = json!({
        "created": report.count(&Action::Created),
        "updated": report.count(&Action::Updated),
        "unchanged": report.count(&Action::Unchanged),
        "failed": report.count(&Action::Failed),
    });
    audit::record(&s.db, Actor::Owner, "data.imported", &summary).await?;
    Ok(Json(json!({ "summary": summary, "report": report })))
}

#[derive(Deserialize)]
struct ConvertBody {
    text: String,
}

async fn convert(
    State(s): State<DataState>,
    body: Result<Json<ConvertBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    if b.text.trim().is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "paste some data first".into()));
    }
    // The assistant reads at most this much; cutting the rest off silently would drop
    // products from the file without the owner noticing.
    let max = quotient_agent::import_ai::MAX_INPUT;
    if b.text.chars().count() > max {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            format!("that is more than {max} characters; paste the list in parts"),
        ));
    }
    let llm = match s.llm.clone() {
        Some(c) => c,
        None => llm_client(&s.db).await?.ok_or_else(|| {
            ApiError(StatusCode::SERVICE_UNAVAILABLE, "add a Groq API key in Settings to use the assistant".into())
        })?,
    };
    let file = make_import_json(&llm, &b.text)
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("the assistant could not read this data: {e}")))?;
    Ok(Json(json!({ "file": file })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn export_import_and_bad_files() {
        let path = std::env::temp_dir().join(format!("quotient-api-data-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        quotient_core::seed(&db).await.unwrap();
        let app = router(db, None);
        let call = |m: &str, uri: &str, body: String| {
            let app = app.clone();
            let req = Request::builder().method(m).uri(uri).header("content-type", "application/json").body(Body::from(body)).unwrap();
            async move {
                let res = app.oneshot(req).await.unwrap();
                let s = res.status();
                (s, String::from_utf8(to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap())
            }
        };
        let (s, exported) = call("GET", "/api/data/export", String::new()).await;
        assert_eq!(s, StatusCode::OK);
        let (s, out) = call("POST", "/api/data/import", exported).await;
        assert_eq!(s, StatusCode::OK, "{out}");
        let out: Value = serde_json::from_str(&out).unwrap();
        assert_eq!((out["summary"]["created"].clone(), out["summary"]["failed"].clone()), (json!(0), json!(0)));
        let (s, _) = call("POST", "/api/data/import", "{\"products\": 5}".into()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call("POST", "/api/data/convert", "{\"text\": \"  \"}".into()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // Too long: refused before any model call, instead of quietly cut.
        let long = json!({ "text": "x".repeat(quotient_agent::import_ai::MAX_INPUT + 1) }).to_string();
        let (s, body) = call("POST", "/api/data/convert", long).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("in parts"));
    }
}
