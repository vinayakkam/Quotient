//! Customer chat links (docs/ui.md §3): a customer opens `/chat.html?c=<token>` on their
//! phone and talks to the shop without the owner token. The token only reaches that
//! customer's own thread, quotes and payment QR codes.
//!
//! Owner (owner token or this machine):
//! POST   /api/customers/{id}/link   new link token (the old one stops working)
//! DELETE /api/customers/{id}/link   turn the link off
//!
//! Customer (public, token in the path):
//! GET  /api/c/{token}                                  name, shop name, thread
//! POST /api/c/{token}/messages      {"message": "..."} -> ChatReply
//! GET  /api/c/{token}/quotes/{id}/pdf                  own quotes only
//! GET  /api/c/{token}/orders/{id}/payment-qr.svg       own orders only
//! GET  /api/c/{token}/orders/{id}/invoice.pdf          own paid orders only
//! GET  /api/c/{token}/manifest.webmanifest             installable app for this chat
//! GET  /api/c/{token}/quotes/{id}                      quote card data, once sent
//!
//! GET  /api/quotes/{id}   (owner) the same quote card data for any quote

use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use quotient_agent::{ChatReply, Client, add_to_quote, handle_message, llm_client};
use quotient_core::{
    SqlitePool,
    chat::{self, ChatMessage},
    customer::{self, Customer},
    invoice, order, payment, pdf, quote, settings,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiError;
use crate::access::ShopTag;
use crate::limit::RateLimit;

#[derive(Clone)]
struct LinkState {
    db: SqlitePool,
    llm: Option<Client>,
    limit: Arc<RateLimit>,
}

pub fn router(db: SqlitePool, llm: Option<Client>) -> Router {
    Router::new()
        .route("/api/customers/{id}/link", post(create).delete(revoke))
        .route("/api/c/{token}", get(me))
        .route("/api/c/{token}/messages", post(send))
        .route("/api/c/{token}/quotes/{id}/add", post(add_items))
        .route("/api/c/{token}/quotes/{id}/pdf", get(quote_pdf))
        .route("/api/c/{token}/orders/{id}/payment-qr.svg", get(payment_qr))
        .route("/api/c/{token}/orders/{id}/invoice.pdf", get(invoice_pdf))
        .route("/api/c/{token}/catalogue.pdf", get(catalogue_pdf))
        .route("/api/c/{token}/manifest.webmanifest", get(manifest))
        .route("/api/c/{token}/quotes/{id}", get(customer_quote))
        .route("/api/quotes/{id}", get(owner_quote))
        .with_state(LinkState {
            db,
            llm,
            limit: Arc::new(RateLimit::from_env()),
        })
}

fn not_found() -> ApiError {
    // Same answer for a wrong token and someone else's quote: nothing to probe.
    ApiError(StatusCode::NOT_FOUND, "link not found or turned off".into())
}

async fn customer_for(db: &SqlitePool, token: &str) -> Result<Customer, ApiError> {
    customer::by_link(db, token).await?.ok_or_else(not_found)
}

/// Owner-side attachment URLs become the customer's own token URLs.
fn rewrite(token: &str, mut m: ChatMessage) -> ChatMessage {
    let fix = |u: Option<String>| {
        u.map(|u| match u.strip_prefix("/api/") {
            Some(rest) if !rest.starts_with("c/") => format!("/api/c/{token}/{rest}"),
            _ => u,
        })
    };
    m.pdf_url = fix(m.pdf_url);
    m.qr_url = fix(m.qr_url);
    m
}

/// The token as customers see it: in multi-shop mode prefixed with the shop (`s3-<hex>`),
/// so the tenant layer can route the link to the right shop.
fn public_token(tag: &Option<Extension<ShopTag>>, token: &str) -> String {
    match tag {
        Some(Extension(t)) => t.link_token(token),
        None => token.to_owned(),
    }
}

async fn create(
    State(s): State<LinkState>,
    tag: Option<Extension<ShopTag>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let token = customer::new_link(&s.db, id)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("customer {id} not found")))?;
    let token = public_token(&tag, &token);
    let path = format!("/chat.html?c={token}");
    // Full link when the public web app address (Vercel) is set; else the page uses its own.
    let url = settings::lookup(&s.db, settings::PUBLIC_APP_URL, "PUBLIC_APP_URL")
        .await?
        .map(|(base, _)| format!("{}{path}", base.trim_end_matches('/')));
    Ok(Json(json!({ "token": token, "path": path, "url": url })))
}

async fn revoke(State(s): State<LinkState>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if customer::revoke_link(&s.db, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(StatusCode::NOT_FOUND, format!("customer {id} not found")))
    }
}

async fn me(
    State(s): State<LinkState>,
    tag: Option<Extension<ShopTag>>,
    Path(token): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let c = customer_for(&s.db, &token).await?;
    let shop = settings::shop(&s.db).await?;
    let messages: Vec<ChatMessage> = chat::list_messages(&s.db, c.id)
        .await?
        .into_iter()
        .map(|m| rewrite(&public_token(&tag, &token), m))
        .collect();
    Ok(Json(json!({
        "customer": { "name": c.name },
        "shop": { "name": shop.name, "address": shop.address, "gstin": shop.gstin },
        "messages": messages,
        "quotes": customer::sent_quote_ids(&s.db, c.id).await?,
    })))
}

#[derive(Deserialize)]
struct Inbound {
    message: String,
}

async fn send(
    State(s): State<LinkState>,
    tag: Option<Extension<ShopTag>>,
    Path(token): Path<String>,
    body: Result<Json<Inbound>, JsonRejection>,
) -> Result<Json<ChatReply>, ApiError> {
    let Json(m) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let c = customer_for(&s.db, &token).await?;
    if !s.limit.allow(&format!("customer:{}", c.id)) {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "too many messages; wait a minute".into(),
        ));
    }
    let llm = assistant(&s).await?;
    let mut reply = handle_message(&llm, &s.db, c.id, &m.message).await?;
    reply.reply = reply.reply.map(|r| rewrite(&public_token(&tag, &token), r));
    Ok(Json(reply))
}

async fn assistant(s: &LinkState) -> Result<Client, ApiError> {
    match s.llm.clone() {
        Some(l) => Ok(l),
        None => llm_client(&s.db).await?.ok_or_else(|| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "the shop's assistant is offline; try again later".into(),
            )
        }),
    }
}

/// More items for an unpaid quotation: the shop gets one combined request, and approving
/// its quote replaces the old one.
async fn add_items(
    State(s): State<LinkState>,
    tag: Option<Extension<ShopTag>>,
    Path((token, id)): Path<(String, i64)>,
    body: Result<Json<Inbound>, JsonRejection>,
) -> Result<Json<ChatReply>, ApiError> {
    let Json(m) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let c = customer_for(&s.db, &token).await?;
    if !s.limit.allow(&format!("customer:{}", c.id)) {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many messages; wait a minute".into()));
    }
    let llm = assistant(&s).await?;
    let mut reply = add_to_quote(&llm, &s.db, c.id, id, &m.message).await?;
    reply.reply = reply.reply.map(|r| rewrite(&public_token(&tag, &token), r));
    Ok(Json(reply))
}

async fn quote_pdf(
    State(s): State<LinkState>,
    Path((token, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    let c = customer_for(&s.db, &token).await?;
    if customer::of_quote(&s.db, id).await? != Some(c.id) {
        return Err(not_found());
    }
    let shop = settings::shop(&s.db).await?;
    let bytes = pdf::quote_pdf(&s.db, id, &shop).await?.ok_or_else(not_found)?;
    let disposition = format!("inline; filename=\"quote-{id}.pdf\"");
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    )
        .into_response())
}

/// The shop's catalogue, for anyone holding a working customer link.
async fn catalogue_pdf(State(s): State<LinkState>, Path(token): Path<String>) -> Result<Response, ApiError> {
    customer_for(&s.db, &token).await?;
    let shop = settings::shop(&s.db).await?;
    let bytes = quotient_core::catalogue::catalogue_pdf(&s.db, &shop).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, "inline; filename=\"catalogue.pdf\"".to_string()),
        ],
        bytes,
    )
        .into_response())
}

/// The customer's own tax invoice; anyone else's order is a 404, an unpaid one a 409.
async fn invoice_pdf(
    State(s): State<LinkState>,
    Path((token, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    let c = customer_for(&s.db, &token).await?;
    if customer::of_order(&s.db, id).await? != Some(c.id) {
        return Err(not_found());
    }
    let shop = settings::shop(&s.db).await?;
    let bytes = invoice::invoice_pdf(&s.db, id, &shop).await?;
    let disposition = format!("inline; filename=\"invoice-{id}.pdf\"");
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        bytes,
    )
        .into_response())
}

async fn payment_qr(
    State(s): State<LinkState>,
    Path((token, id)): Path<(String, i64)>,
) -> Result<Response, ApiError> {
    let c = customer_for(&s.db, &token).await?;
    if customer::of_order(&s.db, id).await? != Some(c.id) {
        return Err(not_found());
    }
    let payee = settings::payee(&s.db).await?.ok_or_else(|| {
        ApiError(StatusCode::SERVICE_UNAVAILABLE, "payments are not set up".into())
    })?;
    let link = payment::create_payment_link(&s.db, id, &payee).await?;
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], link.qr_svg).into_response())
}

/// A quote with its order's payment state, for the quote card in the chat.
async fn quote_card(db: &SqlitePool, id: i64) -> Result<Option<Value>, ApiError> {
    let Some(q) = quote::get_quote(db, id).await? else {
        return Ok(None);
    };
    let order = order::order_for_quote(db, id).await?;
    Ok(Some(json!({
        "id": q.id,
        "status": q.status,
        "lines": q.lines.iter().map(|l| json!({
            "name": l.name,
            "unit": l.unit,
            "qty": l.qty,
            "unit_price_paise": l.unit_price_paise,
            "gst_rate_bps": l.gst_rate_bps,
            "amount_paise": l.amount_paise,
        })).collect::<Vec<_>>(),
        "subtotal_paise": q.subtotal_paise,
        "tax_paise": q.tax_paise,
        "total_paise": q.total_paise,
        "order": order.map(|o| json!({
            "id": o.id,
            "status": o.status,
            "payment_status": o.payment_status,
            "paid_at": o.paid_at,
        })),
    })))
}

/// Only quotes already sent to this customer: drafts waiting for the owner stay private.
async fn customer_quote(
    State(s): State<LinkState>,
    Path((token, id)): Path<(String, i64)>,
) -> Result<Json<Value>, ApiError> {
    let c = customer_for(&s.db, &token).await?;
    if customer::of_quote(&s.db, id).await? != Some(c.id)
        || !matches!(quote::quote_status(&s.db, id).await?.as_deref(), Some("sent" | "superseded"))
    {
        return Err(not_found());
    }
    Ok(Json(quote_card(&s.db, id).await?.ok_or_else(not_found)?))
}

async fn owner_quote(State(s): State<LinkState>, Path(id): Path<i64>) -> Result<Json<Value>, ApiError> {
    let card = quote_card(&s.db, id).await?;
    Ok(Json(card.ok_or_else(|| {
        ApiError(StatusCode::NOT_FOUND, format!("quote {id} not found"))
    })?))
}

/// Web app manifest for the customer's chat: installing it opens this customer's chat
/// directly, on Android and iPhone alike (no shared storage needed).
async fn manifest(
    State(s): State<LinkState>,
    tag: Option<Extension<ShopTag>>,
    Path(token): Path<String>,
) -> Result<Response, ApiError> {
    customer_for(&s.db, &token).await?;
    let shop = settings::shop(&s.db).await?;
    let start = format!("/chat.html?c={}", public_token(&tag, &token));
    let short: String = shop.name.chars().take(12).collect();
    let body = json!({
        "id": start,
        "name": format!("{} chat", shop.name),
        "short_name": short,
        "description": format!("Order from {} and get quotes on your phone.", shop.name),
        "start_url": start,
        "scope": "/chat.html",
        "display": "standalone",
        "background_color": "#ffffff",
        "theme_color": "#0a0a0a",
        "icons": [
            { "src": "/icons/icon-192.png", "sizes": "192x192", "type": "image/png" },
            { "src": "/icons/icon-512.png", "sizes": "512x512", "type": "image/png" },
            { "src": "/icons/maskable-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" }
        ]
    });
    Ok((
        [(header::CONTENT_TYPE, "application/manifest+json")],
        body.to_string(),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        (status, to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec())
    }

    fn json_of(b: &[u8]) -> Value {
        serde_json::from_slice(b).unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn link_reaches_only_its_own_customer() {
        let path = std::env::temp_dir().join(format!("quotient-api-link-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&db).await.unwrap();
        let app = router(db.clone(), None);

        let (s, b) = call(&app, "POST", "/api/customers/1/link", None).await;
        assert_eq!(s, StatusCode::OK);
        let token = json_of(&b)["token"].as_str().unwrap().to_owned();
        assert_eq!(json_of(&b)["path"], format!("/chat.html?c={token}"));
        assert_eq!(json_of(&b)["url"], Value::Null);
        settings::set_setting(&db, settings::PUBLIC_APP_URL, Some("https://shop.vercel.app/"))
            .await
            .unwrap();
        let (_, b) = call(&app, "POST", "/api/customers/1/link", None).await;
        let token = json_of(&b)["token"].as_str().unwrap().to_owned();
        assert_eq!(json_of(&b)["url"], format!("https://shop.vercel.app/chat.html?c={token}"));

        // A quote for customer 1 (seed enquiry 1) and one for customer 2 (seed enquiry 2).
        let line = |product_id| quotient_core::quote::LineInput { product_id, qty: 1, unit_price_paise: None };
        let own = quotient_core::quote::create_quote(&db, 1, &[line(1)]).await.unwrap();
        let other = quotient_core::quote::create_quote(&db, 2, &[line(1)]).await.unwrap();
        chat::add_outbound(
            &db,
            1,
            "Your quote",
            Some(1),
            &chat::Attachments { pdf_url: Some(format!("/api/quotes/{}/pdf", own.id)), ..Default::default() },
        )
        .await
        .unwrap();

        let (s, b) = call(&app, "GET", &format!("/api/c/{token}"), None).await;
        assert_eq!(s, StatusCode::OK);
        let me = json_of(&b);
        assert_eq!(me["customer"]["name"], "Ramesh Patil");
        assert!(me["customer"].get("phone").is_none(), "only the name is shared");
        assert_eq!(me["quotes"], json!([]), "a draft is not in the customer's orders");
        let pdf_url = me["messages"][0]["pdf_url"].as_str().unwrap();
        assert_eq!(pdf_url, format!("/api/c/{token}/quotes/{}/pdf", own.id));

        let (s, b) = call(&app, "GET", pdf_url, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.starts_with(b"%PDF"));
        // Card data: hidden while the quote is a draft, shown once sent.
        let card = format!("/api/c/{token}/quotes/{}", own.id);
        let (s, _) = call(&app, "GET", &card, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "draft stays private");
        quote::set_quote_status(&db, own.id, "sent").await.unwrap();
        let (s, b) = call(&app, "GET", &card, None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(json_of(&b)["lines"][0]["qty"], 1);
        assert_eq!(json_of(&b)["order"], Value::Null);
        let (_, b) = call(&app, "GET", &format!("/api/c/{token}"), None).await;
        assert_eq!(json_of(&b)["quotes"], json!([own.id]), "only this customer's sent quotes");
        let (s, b) = call(&app, "GET", &format!("/api/quotes/{}", other.id), None).await;
        assert_eq!((s, json_of(&b)["id"].clone()), (StatusCode::OK, json!(other.id)));

        let (s, _) = call(&app, "GET", &format!("/api/c/{token}/quotes/{}/pdf", other.id), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "another customer's quote");

        // Tax invoice: own paid order only.
        let own_order = order::create_order(&db, own.id).await.unwrap().id;
        let other_order = order::create_order(&db, other.id).await.unwrap().id;
        let invoice = format!("/api/c/{token}/orders/{own_order}/invoice.pdf");
        let (s, _) = call(&app, "GET", &invoice, None).await;
        assert_eq!(s, StatusCode::CONFLICT, "not paid yet");
        payment::mark_paid(&db, own_order, None).await.unwrap();
        payment::mark_paid(&db, other_order, None).await.unwrap();
        let (s, b) = call(&app, "GET", &invoice, None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(String::from_utf8_lossy(&b).contains("TAX INVOICE"));
        let (s, _) = call(&app, "GET", &format!("/api/c/{token}/orders/{other_order}/invoice.pdf"), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "another customer's invoice");

        let (s, _) = call(&app, "GET", &format!("/api/c/{}", "0".repeat(48)), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        let (s, b) = call(&app, "GET", &format!("/api/c/{token}/manifest.webmanifest"), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(json_of(&b)["start_url"], format!("/chat.html?c={token}"));

        let (s, _) = call(&app, "DELETE", "/api/customers/1/link", None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _) = call(&app, "GET", &format!("/api/c/{token}"), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "revoked");
        let (s, _) = call(&app, "POST", "/api/customers/999/link", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }
}
