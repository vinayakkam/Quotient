//! Owner view of enquiries, including those the assistant could not handle.
//!
//! GET  /api/enquiries?status=&limit=   newest first (`status=failed` is the follow-up list)
//! GET  /api/enquiries/{id}             the enquiry with its quotes
//! POST /api/enquiries/{id}/retry       run the assistant again on a `failed` enquiry
//! GET  /api/enquiries/{id}/history     audit entries for the enquiry, oldest first

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use quotient_agent::{Client, FlowError, Outcome, draft_quote, llm_client};
use quotient_core::{
    SqlitePool,
    audit::{self, AuditEntry},
    enquiry::{self, Enquiry},
    quote::{self, Quote},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ApiError;

#[derive(Clone)]
struct EnquiryState {
    db: SqlitePool,
    /// Fixed client for tests; `None` reads the Groq key from settings per request.
    llm: Option<Client>,
}

pub fn router(db: SqlitePool, llm: Option<Client>) -> Router {
    Router::new()
        .route("/api/enquiries", get(list))
        .route("/api/enquiries/{id}", get(detail))
        .route("/api/enquiries/{id}/retry", post(retry))
        .route("/api/enquiries/{id}/history", get(history))
        .with_state(EnquiryState { db, llm })
}

/// An enquiry as the owner sees it: `parsed` is the parsed JSON, not a string.
#[derive(Serialize)]
struct EnquiryView {
    id: i64,
    customer_id: i64,
    raw_text: String,
    parsed: Value,
    status: String,
}

impl From<Enquiry> for EnquiryView {
    fn from(e: Enquiry) -> Self {
        EnquiryView {
            id: e.id,
            customer_id: e.customer_id,
            raw_text: e.raw_text,
            parsed: e
                .parsed_json
                .and_then(|p| serde_json::from_str(&p).ok())
                .unwrap_or(Value::Null),
            status: e.status,
        }
    }
}

#[derive(Deserialize)]
struct ListQuery {
    status: Option<String>,
    limit: Option<i64>,
}

/// A list row: the enquiry as before plus customer, time and latest quote.
#[derive(Serialize)]
struct ListRow {
    #[serde(flatten)]
    enquiry: EnquiryView,
    customer: String,
    created_at: String,
    quotes: i64,
    latest_quote_id: Option<i64>,
    latest_quote_total_paise: Option<i64>,
    latest_quote_status: Option<String>,
}

async fn list(
    State(s): State<EnquiryState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<ListRow>>, ApiError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let rows = enquiry::list_summaries(&s.db, q.status.as_deref(), limit).await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| ListRow {
                enquiry: Enquiry {
                    id: r.id,
                    customer_id: r.customer_id,
                    raw_text: r.raw_text,
                    parsed_json: r.parsed_json,
                    status: r.status,
                }
                .into(),
                customer: r.customer,
                created_at: r.created_at,
                quotes: r.quotes,
                latest_quote_id: r.latest_quote_id,
                latest_quote_total_paise: r.latest_quote_total_paise,
                latest_quote_status: r.latest_quote_status,
            })
            .collect(),
    ))
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    enquiry: EnquiryView,
    quotes: Vec<Quote>,
}

async fn detail(
    State(s): State<EnquiryState>,
    Path(id): Path<i64>,
) -> Result<Json<Detail>, ApiError> {
    let e = enquiry::get_enquiry(&s.db, id)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("enquiry {id} not found")))?;
    let quotes = quote::quotes_for_enquiry(&s.db, id).await?;
    Ok(Json(Detail {
        enquiry: e.into(),
        quotes,
    }))
}

async fn history(
    State(s): State<EnquiryState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<AuditEntry>>, ApiError> {
    Ok(Json(audit::for_enquiry(&s.db, id).await?))
}

/// Only `failed` enquiries, so a retry never creates a second quote for a live one.
async fn retry(
    State(s): State<EnquiryState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let e = enquiry::get_enquiry(&s.db, id)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("enquiry {id} not found")))?;
    if e.status != "failed" {
        return Err(ApiError(
            StatusCode::CONFLICT,
            format!(
                "enquiry {id} is {}, only failed enquiries can be retried",
                e.status
            ),
        ));
    }
    let llm = match s.llm.clone() {
        Some(c) => c,
        None => llm_client(&s.db).await?.ok_or_else(|| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "Groq API key is not set: add it in the settings panel".into(),
            )
        })?,
    };
    let out = draft_quote(&llm, &s.db, id).await.map_err(|e| match e {
        FlowError::Db(db) => db.into(),
        other => ApiError(
            StatusCode::BAD_GATEWAY,
            format!("assistant failed again: {other}"),
        ),
    })?;
    Ok(Json(match out {
        Outcome::Clarify { question } => json!({ "state": "clarifying", "question": question }),
        Outcome::Quoted { approval_id, .. } => {
            json!({ "state": "awaiting_approval", "approval_id": approval_id })
        }
        Outcome::NoQuote { summary, .. } => json!({ "state": "no_match", "summary": summary }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use axum::routing::post as route_post;
    use std::time::Duration;
    use tower::ServiceExt;

    async fn call(app: &Router, method: &str, uri: &str) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Fake Groq: parse finds one LED bulb line, then the agent quotes it.
    async fn fake_groq() -> Client {
        let parsed = json!({ "choices": [{ "message": { "role": "assistant",
            "content": r#"{"items":[{"description":"LED bulb 9W","quantity":2,"unit":"pcs"}],"notes":null,"clarification":null}"# } }] });
        let quote = |enquiry: i64| {
            json!({ "choices": [{ "message": { "role": "assistant", "content": null,
            "tool_calls": [{ "id": "a", "type": "function", "function": { "name": "create_quote",
                "arguments": json!({ "enquiry_id": enquiry, "lines": [{ "product_id": 18, "qty": 2 }] }).to_string() } }] } }] })
        };
        let done =
            json!({ "choices": [{ "message": { "role": "assistant", "content": "Quoted." } }] });
        let script = std::sync::Arc::new(std::sync::Mutex::new(vec![done, quote(7), parsed]));
        let app = Router::new().route(
            "/chat/completions",
            route_post(move || {
                let next = script.lock().unwrap().pop().unwrap_or(json!({}));
                async move { Json(next) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Client::new("k".into(), Duration::from_secs(5))
            .unwrap()
            .with_base_url(url)
    }

    #[tokio::test]
    async fn failed_list_detail_and_retry() {
        let path =
            std::env::temp_dir().join(format!("quotient-api-enquiries-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&db).await.unwrap();
        // Seed has 6 enquiries; this one is 7.
        let id = enquiry::create_enquiry(&db, 5, "Need 2 LED bulb 9W")
            .await
            .unwrap();
        enquiry::update_enquiry(&db, id, "failed", None)
            .await
            .unwrap();
        let app = router(db.clone(), Some(fake_groq().await));

        let (s, all) = call(&app, "GET", "/api/enquiries").await;
        assert_eq!(s, StatusCode::OK);
        assert!(all[0]["customer"].is_string() && all[0]["created_at"].is_string() && all[0]["quotes"].is_i64());
        let (s, list) = call(&app, "GET", "/api/enquiries?status=failed").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["id"], id);

        let (s, body) = call(&app, "POST", "/api/enquiries/1/retry").await;
        assert_eq!(s, StatusCode::CONFLICT, "{body}");

        let (s, body) = call(&app, "POST", &format!("/api/enquiries/{id}/retry")).await;
        assert_eq!(
            (s, body["state"].clone()),
            (StatusCode::OK, json!("awaiting_approval"))
        );

        let (s, d) = call(&app, "GET", &format!("/api/enquiries/{id}")).await;
        assert_eq!((s, d["status"].clone()), (StatusCode::OK, json!("quoted")));
        assert_eq!(d["parsed"]["items"][0]["description"], "LED bulb 9W");
        assert_eq!(d["quotes"][0]["lines"][0]["product_id"], 18);
        let (s, h) = call(&app, "GET", &format!("/api/enquiries/{id}/history")).await;
        assert_eq!(s, StatusCode::OK);
        let actions: Vec<&str> = h.as_array().unwrap().iter().filter_map(|e| e["action"].as_str()).collect();
        assert!(actions.contains(&"tool.create_quote"), "{actions:?}");
        assert!(actions.contains(&"approval.requested"), "{actions:?}");
        let (s, _) = call(&app, "GET", "/api/enquiries/999").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }
}
