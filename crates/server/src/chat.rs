//! Customer chat API (simulated channel) and customer list.
//!
//! POST /api/chat                 {"customer_id": 1, "message": "..."} -> ChatReply
//! GET  /api/chat/{customer_id}   the customer's thread, oldest first
//! GET  /api/customers
//! PUT  /api/customers/{id}/gstin {"gstin": "27AAPFU0939F1ZV"}, "" clears it

use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, post, put},
};
use quotient_agent::{
    ChannelError, ChatReply, Client, FlowError, handle_message, llm_client, resolve_customer,
};
use quotient_core::{
    SqlitePool,
    chat::{self, ChatMessage},
    customer::{self, Customer},
};
use quotient_core::gstin;
use serde::Deserialize;

use std::sync::Arc;

use crate::ApiError;
use crate::limit::RateLimit;

#[derive(Clone)]
struct ChatState {
    db: SqlitePool,
    /// Fixed client for tests; `None` reads the Groq key from settings on every request,
    /// so a key saved in the settings panel works without a restart.
    llm: Option<Client>,
    /// Messages per customer per minute (each one runs the model).
    limit: Arc<RateLimit>,
}

pub fn router(db: SqlitePool, llm: Option<Client>) -> Router {
    Router::new()
        .route("/api/chat", post(send))
        .route("/api/chat/{customer_id}", get(thread))
        .route("/api/customers", get(customers))
        .route("/api/customers/summary", get(customers_summary))
        .route("/api/customers/{id}/history", get(customer_history))
        .route("/api/customers/{id}/gstin", put(set_gstin))
        .with_state(ChatState { db, llm, limit: Arc::new(RateLimit::from_env()) })
}

/// `customer_id`, or `phone` (+ optional `name`) for a customer who may be new.
#[derive(Deserialize)]
struct Inbound {
    customer_id: Option<i64>,
    phone: Option<String>,
    name: Option<String>,
    message: String,
}

impl From<ChannelError> for ApiError {
    fn from(e: ChannelError) -> Self {
        match e {
            ChannelError::UnknownCustomer(_) => ApiError(StatusCode::NOT_FOUND, e.to_string()),
            ChannelError::TooLong(_) => ApiError(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
            ChannelError::EmptyMessage
            | ChannelError::MissingCustomer
            | ChannelError::InvalidPhone(_) => ApiError(StatusCode::BAD_REQUEST, e.to_string()),
            ChannelError::AlreadySent(_) => ApiError(StatusCode::CONFLICT, e.to_string()),
            ChannelError::CannotAddTo(_) => ApiError(StatusCode::CONFLICT, e.to_string()),
            ChannelError::Db(db) => db.into(),
            ChannelError::Flow(FlowError::Db(db)) => db.into(),
            // Model or Groq failure: the customer's message is stored, the enquiry is `failed`.
            ChannelError::Flow(f) => {
                tracing::error!("chat flow failed: {f}");
                ApiError(
                    StatusCode::BAD_GATEWAY,
                    format!("assistant unavailable: {f}"),
                )
            }
        }
    }
}

async fn send(
    State(s): State<ChatState>,
    body: Result<Json<Inbound>, JsonRejection>,
) -> Result<Json<ChatReply>, ApiError> {
    let Json(m) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let llm = match s.llm.clone() {
        Some(c) => c,
        None => llm_client(&s.db).await?.ok_or_else(|| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "Groq API key is not set: add it in the settings panel".into(),
            )
        })?,
    };
    let customer_id =
        resolve_customer(&s.db, m.customer_id, m.phone.as_deref(), m.name.as_deref()).await?;
    if !s.limit.allow(&format!("customer:{customer_id}")) {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "too many messages from this customer; wait a minute".into(),
        ));
    }
    Ok(Json(
        handle_message(&llm, &s.db, customer_id, &m.message).await?,
    ))
}

async fn thread(
    State(s): State<ChatState>,
    Path(customer_id): Path<i64>,
) -> Result<Json<Vec<ChatMessage>>, ApiError> {
    if customer::get_customer(&s.db, customer_id).await?.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            format!("customer {customer_id} not found"),
        ));
    }
    Ok(Json(chat::list_messages(&s.db, customer_id).await?))
}

async fn customers(State(s): State<ChatState>) -> Result<Json<Vec<Customer>>, ApiError> {
    Ok(Json(customer::list_customers(&s.db).await?))
}

/// Customers with enquiry and order counts, paid and unpaid totals, most recent first.
async fn customers_summary(
    State(s): State<ChatState>,
) -> Result<Json<Vec<customer::CustomerStats>>, ApiError> {
    Ok(Json(customer::list_with_stats(&s.db).await?))
}

/// One customer's enquiries with their latest quote and order, newest first.
async fn customer_history(
    State(s): State<ChatState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<customer::HistoryLine>>, ApiError> {
    if customer::get_customer(&s.db, id).await?.is_none() {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("customer {id} not found")));
    }
    Ok(Json(customer::history(&s.db, id).await?))
}

#[derive(Deserialize)]
struct GstinBody {
    gstin: String,
}

async fn set_gstin(
    State(s): State<ChatState>,
    Path(id): Path<i64>,
    body: Result<Json<GstinBody>, JsonRejection>,
) -> Result<Json<Customer>, ApiError> {
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let value = match b.gstin.trim() {
        "" => None,
        given => Some(gstin::normalize(given).ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                format!("`{given}` is not a valid GSTIN"),
            )
        })?),
    };
    if !customer::set_gstin(&s.db, id, value.as_deref()).await? {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("customer {id} not found")));
    }
    let c = customer::get_customer(&s.db, id).await?;
    Ok(Json(c.expect("customer was just updated")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tower::ServiceExt;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!(
            "quotient-api-chat-{name}-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&db).await.unwrap();
        db
    }

    /// Fake Groq that always asks the customer a clarifying question.
    async fn fake_groq() -> Client {
        let reply = json!({ "choices": [{ "message": { "role": "assistant",
            "content": r#"{"items":[],"notes":null,"clarification":"Which size do you need?"}"# } }] });
        let app = Router::new().route(
            "/chat/completions",
            post(move || async move { Json(reply) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Client::new("k".into(), Duration::from_secs(5))
            .unwrap()
            .with_base_url(url)
    }

    #[tokio::test]
    async fn chat_round_trip() {
        let app = router(db("round-trip").await, Some(fake_groq().await));

        let (s, summary) = call(&app, "GET", "/api/customers/summary", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(summary[0]["enquiries"].is_i64() && summary[0].get("link_token").is_none());
        let (s, hist) = call(&app, "GET", "/api/customers/1/history", None).await;
        assert_eq!((s, hist.is_array()), (StatusCode::OK, true));
        assert_eq!(call(&app, "GET", "/api/customers/999/history", None).await.0, StatusCode::NOT_FOUND);
        let (s, list) = call(&app, "GET", "/api/customers", None).await;
        assert_eq!((s, list.as_array().unwrap().len()), (StatusCode::OK, 10));

        let msg = json!({ "customer_id": 3, "message": "blue pipe chahiye" });
        let (s, r) = call(&app, "POST", "/api/chat", Some(msg)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(r["state"], "clarifying");
        assert_eq!(r["reply"]["text"], "Which size do you need?");
        assert_eq!(r["reply"]["direction"], "out");

        let (s, thread) = call(&app, "GET", "/api/chat/3", None).await;
        assert_eq!(s, StatusCode::OK);
        let texts: Vec<_> = thread
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["text"].clone())
            .collect();
        assert_eq!(
            texts,
            [json!("blue pipe chahiye"), json!("Which size do you need?")]
        );
    }

    #[tokio::test]
    async fn customer_gstin_set_validate_clear() {
        let app = router(db("gstin").await, None);
        let set = |g: &str| json!({ "gstin": g });
        let (s, c) = call(&app, "PUT", "/api/customers/2/gstin", Some(set(" 29aagcb7383j1z4"))).await;
        assert_eq!((s, c["gstin"].clone()), (StatusCode::OK, json!("29AAGCB7383J1Z4")));
        let (s, e) = call(&app, "PUT", "/api/customers/2/gstin", Some(set("29AAGCB7383J1Z5"))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
        let (s, _) = call(&app, "PUT", "/api/customers/999/gstin", Some(set(""))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, c) = call(&app, "PUT", "/api/customers/2/gstin", Some(set(""))).await;
        assert_eq!((s, c["gstin"].clone()), (StatusCode::OK, Value::Null));
    }

    #[tokio::test]
    async fn chat_errors() {
        let app = router(db("errors").await, Some(fake_groq().await));
        let (s, _) = call(
            &app,
            "POST",
            "/api/chat",
            Some(json!({ "customer_id": 999, "message": "hi" })),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = call(
            &app,
            "POST",
            "/api/chat",
            Some(json!({ "customer_id": 1, "message": " " })),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, body) = call(
            &app,
            "POST",
            "/api/chat",
            Some(json!({ "message": "no id" })),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
        let (s, _) = call(&app, "GET", "/api/chat/999", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        let no_llm = router(db("no-llm").await, None);
        let (s, body) = call(
            &no_llm,
            "POST",
            "/api/chat",
            Some(json!({ "customer_id": 1, "message": "hi" })),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body["error"].as_str().unwrap().contains("settings panel"));
    }

    #[tokio::test]
    async fn approving_a_quote_delivers_it_to_the_customer_chat() {
        use quotient_core::approval::{ActionType, request_approval};
        use quotient_core::quote::{LineInput, create_quote};
        let db = db("deliver").await;
        let line = LineInput {
            product_id: 1,
            qty: 2,
            unit_price_paise: None,
        };
        let q = json!(create_quote(&db, 1, &[line]).await.unwrap());
        let payload = json!({ "enquiry_id": 1, "quote_id": q["id"], "quote": q,
            "customer_message": "Quotation #1" });
        let a = request_approval(&db, ActionType::SendQuote, &payload)
            .await
            .unwrap();
        let app = crate::app(db.clone()).merge(router(db, None));

        let uri = format!("/api/approvals/{}/decision", a.id);
        let (s, body) = call(&app, "POST", &uri, Some(json!({ "decision": "approve" }))).await;
        assert_eq!(
            (s, body["status"].clone()),
            (StatusCode::OK, json!("approved"))
        );

        let (_, thread) = call(&app, "GET", "/api/chat/1", None).await;
        let msgs = thread.as_array().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["text"], "Quotation #1");
        assert_eq!(msgs[0]["pdf_url"], format!("/api/quotes/{}/pdf", q["id"]));
    }

    #[tokio::test]
    async fn chat_by_phone_creates_the_customer() {
        let app = router(db("phone").await, Some(fake_groq().await));
        let msg = json!({ "phone": "+91 90000 55555", "name": "Asha", "message": "blue pipe" });
        let (s, r) = call(&app, "POST", "/api/chat", Some(msg)).await;
        assert_eq!(
            (s, r["state"].clone()),
            (StatusCode::OK, json!("clarifying"))
        );
        let id = r["reply"]["customer_id"].as_i64().unwrap();
        assert!(id > 10, "new customer after the 10 seeded ones");

        let again = json!({ "phone": "+919000055555", "message": "half inch" });
        let (_, r) = call(&app, "POST", "/api/chat", Some(again)).await;
        assert_eq!(r["reply"]["customer_id"], id);

        let (s, _) = call(
            &app,
            "POST",
            "/api/chat",
            Some(json!({ "phone": "12", "message": "hi" })),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call(&app, "POST", "/api/chat", Some(json!({ "message": "hi" }))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn chat_is_limited_per_customer() {
        let app = router(db("limit").await, Some(fake_groq().await));
        // Ten messages a minute per customer; each runs the model.
        for _ in 0..10 {
            let (s, _) = call(&app, "POST", "/api/chat", Some(json!({ "customer_id": 2, "message": "need wire" }))).await;
            assert_eq!(s, StatusCode::OK);
        }
        let (s, body) = call(&app, "POST", "/api/chat", Some(json!({ "customer_id": 2, "message": "need wire" }))).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert!(body["error"].as_str().unwrap().contains("too many messages"));
        // Another customer still gets through.
        let (s, _) = call(&app, "POST", "/api/chat", Some(json!({ "customer_id": 3, "message": "need wire" }))).await;
        assert_eq!(s, StatusCode::OK);
    }
}
