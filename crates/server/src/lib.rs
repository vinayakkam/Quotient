//! The Quotient API as a library: `serve` runs it on a laptop or container host
//! (src/main.rs), and the Vercel function (api/main.rs at the repository root) wraps
//! `app_from_env`.

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use quotient_core::{
    SqlitePool,
    approval::{self, Approval, ApprovalError, Decision},
    audit::{self, AuditEntry},
    activity::{self, Activity},
    dashboard::{self, Dashboard},
    search,
    metrics::{self, Metrics},
    payment::{self, Payee, PaymentError, PaymentLink},
    followup, invoice, pdf, settings,
    order::{self, Order, OrderError, OrderSummary},
};
use serde_json::json;

mod access;
mod chat;
mod customer_link;
mod data_api;
#[cfg(test)]
mod e2e;
mod enquiries;
mod inventory_api;
mod limit;
mod meta_whatsapp;
mod product_images;
mod settings_api;
mod shop_logo;
pub mod tenants;
mod turso;
mod whatsapp;
pub mod scheduler;

/// The whole API for many shops, from environment settings: accounts database, where
/// shop databases go, Turso, and (locally) the database from before accounts. Used by the
/// long-running server and by the Vercel function (api/main.rs at the repository root).
pub async fn app_from_env() -> Result<(Router, tenants::Tenants), String> {
    // Many shops: an accounts database plus one database per shop. The existing
    // DATABASE_URL database becomes the first shop, kept for its owner's first sign-up.
    let accounts_url = std::env::var("ACCOUNTS_DATABASE_URL").unwrap_or_else(|_| "sqlite://accounts.db".into());
    let accounts = quotient_core::accounts::connect(&accounts_url)
        .await
        .map_err(|e| format!("cannot open accounts database: {e}"))?;
    let legacy = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://quotient.db".into());
    let legacy_exists = legacy
        .strip_prefix("sqlite://")
        .is_some_and(|p| std::path::Path::new(p.split('?').next().unwrap_or(p)).exists());
    let template = std::env::var("SHOP_DATABASE_URL").unwrap_or_else(|_| "sqlite://shops/shop-{id}.db".into());
    let tenants = tenants::Tenants::new(accounts, template, legacy_exists.then_some(legacy.as_str()), None)
        .await
        .map_err(|e| format!("cannot start shops: {}", e.1))?
        .with_turso(turso::Turso::from_env());
    Ok((tenants::app(tenants.clone()), tenants))
}

/// The long-running server (laptop or a container host): the API plus the reminder timer.
pub async fn serve() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let port = std::env::var("PORT").unwrap_or_else(|_| "3000".into());
    // Only this machine by default; HOST=0.0.0.0 opens it to the network.
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let addr = format!("{host}:{port}");
    let (app, tenants) = app_from_env().await.unwrap_or_else(|e| panic!("{e}"));

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("cannot bind {addr}: {e}"));
    tracing::info!("listening on {addr}");
    tokio::spawn(tenants::run_scheduler(tenants, scheduler::Config::from_env()));
    // Peer addresses let the first sign-up on this machine keep the existing database.
    axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
        .await
        .expect("server error");
}

/// One shop's API: every business route over that shop's database. The tenant layer
/// (tenants.rs) decides who may call it. `llm` is a fixed model client for tests; `None`
/// reads the Groq key from the shop's settings on each request.
pub(crate) fn shop_router(db: SqlitePool, llm: Option<quotient_agent::Client>) -> Router {
    app(db.clone())
        .merge(payment_router(db.clone(), None))
        .merge(settings_api::router(db.clone()))
        .merge(inventory_api::router(db.clone()))
        .merge(enquiries::router(db.clone(), llm.clone()))
        .merge(whatsapp::router(db.clone(), llm.clone()))
        .merge(meta_whatsapp::router(db.clone(), llm.clone()))
        .merge(product_images::router(db.clone()))
        .merge(shop_logo::router(db.clone()))
        .merge(data_api::router(db.clone(), llm.clone()))
        .merge(customer_link::router(db.clone(), llm.clone()))
        .merge(chat::router(db, llm))
}


fn app(db: SqlitePool) -> Router {
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/approvals", get(list_pending))
        .route("/api/approvals/{id}", get(get_approval))
        .route("/api/approvals/{id}/decision", post(decide))
        .route("/api/audit", get(audit_log))
        .route("/api/audit/actions", get(audit_actions))
        .route("/api/quotes/{id}/pdf", get(quote_pdf))
        .route("/api/orders/{id}/invoice.pdf", get(invoice_pdf))
        .route("/api/catalogue.pdf", get(catalogue_pdf))
        .route("/api/orders", get(list_orders))
        .route("/api/orders/{id}/paid", post(mark_paid))
        .route("/api/orders/{id}/remind", post(remind_order))
        .route("/api/metrics", get(get_metrics))
        .route("/api/dashboard", get(get_dashboard))
        .route("/api/metrics/daily", get(get_daily))
        .route("/api/activity", get(get_activity))
        .route("/api/chats", get(recent_chats))
        .route("/api/search", get(get_search))
        .with_state(db)
}

/// JSON error body `{"error": "..."}` with a status code.
struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<quotient_core::DbError> for ApiError {
    fn from(e: quotient_core::DbError) -> Self {
        tracing::error!("database error: {e}");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "database error".into())
    }
}

impl From<ApprovalError> for ApiError {
    fn from(e: ApprovalError) -> Self {
        let code = match &e {
            ApprovalError::NotFound(_) => StatusCode::NOT_FOUND,
            ApprovalError::Invalid(_) => StatusCode::BAD_REQUEST,
            ApprovalError::Order(OrderError::Db(_)) | ApprovalError::Db(_) => {
                tracing::error!("database error: {e}");
                return ApiError(StatusCode::INTERNAL_SERVER_ERROR, "database error".into());
            }
            // Short stock, closed quote, existing order: the approval stays pending.
            ApprovalError::AlreadyDecided { .. } | ApprovalError::Order(_) => StatusCode::CONFLICT,
        };
        ApiError(code, e.to_string())
    }
}

#[derive(serde::Deserialize)]
struct ApprovalsQuery {
    /// `pending` (default) or `decided`.
    status: Option<String>,
    limit: Option<i64>,
}

/// Pending approvals oldest first, or with `?status=decided` the latest decisions
/// (`?limit=`, default 50), each with the customer it is for.
async fn list_pending(
    State(db): State<SqlitePool>,
    Query(q): Query<ApprovalsQuery>,
) -> Result<Json<Vec<approval::PendingApproval>>, ApiError> {
    match q.status.as_deref() {
        None | Some("pending") => Ok(Json(approval::list_pending_with_customer(&db).await?)),
        Some("decided") => Ok(Json(approval::list_decided_with_customer(&db, q.limit.unwrap_or(50)).await?)),
        Some(other) => Err(ApiError(StatusCode::BAD_REQUEST, format!("unknown status {other:?}: use pending or decided"))),
    }
}

#[derive(serde::Deserialize)]
struct LimitQuery {
    limit: Option<i64>,
}

/// Conversations, most recent message first (dashboard chat preview). `?limit=` 1 to 50.
async fn recent_chats(
    State(db): State<SqlitePool>,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Vec<quotient_core::chat::ThreadSummary>>, ApiError> {
    Ok(Json(quotient_core::chat::recent_threads(&db, q.limit.unwrap_or(10)).await?))
}

async fn get_approval(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
) -> Result<Json<Approval>, ApiError> {
    approval::get_approval(&db, id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("approval {id} not found")))
}

#[derive(serde::Deserialize)]
struct AuditQuery {
    limit: Option<i64>,
    actor: Option<String>,
    action: Option<String>,
    before: Option<i64>,
}

/// Newest first. `?limit=` defaults to 100, capped at 500. `?actor=` one of agent, owner,
/// customer, system; `?action=` an action or group (`tool`); `?before=` an entry id for
/// the next page.
async fn audit_log(
    State(db): State<SqlitePool>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Vec<AuditEntry>>, ApiError> {
    let actor = q.actor.filter(|a| !a.is_empty());
    if let Some(a) = &actor
        && !matches!(a.as_str(), "agent" | "owner" | "customer" | "system")
    {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("actor must be agent, owner, customer or system, not {a:?}")));
    }
    let filter = audit::Filter {
        actor,
        action: q.action.filter(|a| !a.is_empty()),
        before_id: q.before,
        limit: q.limit.unwrap_or(100).clamp(1, 500),
    };
    Ok(Json(audit::search(&db, &filter).await?))
}

#[derive(serde::Serialize)]
struct ActionCount {
    action: String,
    count: i64,
}

/// Every action in the log with its count, for the audit page's filter.
async fn audit_actions(State(db): State<SqlitePool>) -> Result<Json<Vec<ActionCount>>, ApiError> {
    let rows = audit::action_counts(&db).await?;
    Ok(Json(rows.into_iter().map(|(action, count)| ActionCount { action, count }).collect()))
}

/// Payment routes need the shop's UPI id, so they get their own state.
fn payment_router(db: SqlitePool, payee: Option<Payee>) -> Router {
    Router::new()
        .route("/api/orders/{id}/payment-link", get(payment_link))
        .route("/api/orders/{id}/payment-qr.svg", get(payment_qr))
        .with_state((db, payee))
}

impl From<PaymentError> for ApiError {
    fn from(e: PaymentError) -> Self {
        let code = match &e {
            PaymentError::OrderNotFound(_) => StatusCode::NOT_FOUND,
            PaymentError::AlreadyPaid(_) | PaymentError::Cancelled(_) => StatusCode::CONFLICT,
            PaymentError::BadReference => StatusCode::BAD_REQUEST,
            // A bad SHOP_UPI_ID is server configuration, not the caller's fault.
            PaymentError::InvalidVpa(_) => StatusCode::SERVICE_UNAVAILABLE,
            PaymentError::Db(_) => {
                tracing::error!("database error: {e}");
                return ApiError(StatusCode::INTERNAL_SERVER_ERROR, "database error".into());
            }
        };
        ApiError(code, e.to_string())
    }
}

/// `payee` is a fixed payee for tests; `None` reads it from settings on every request.
async fn link_for(db: &SqlitePool, payee: &Option<Payee>, id: i64) -> Result<PaymentLink, ApiError> {
    let payee = match payee {
        Some(p) => p.clone(),
        None => settings::payee(db).await?.ok_or_else(|| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "shop UPI id is not set: add it in the settings panel or SHOP_UPI_ID".into(),
            )
        })?,
    };
    Ok(payment::create_payment_link(db, id, &payee).await?)
}

/// `{order_id, amount_paise, upi_url, qr_svg}` for an open, unpaid order.
async fn payment_link(
    State((db, payee)): State<(SqlitePool, Option<Payee>)>,
    Path(id): Path<i64>,
) -> Result<Json<PaymentLink>, ApiError> {
    Ok(Json(link_for(&db, &payee, id).await?))
}

/// The UPI QR code alone, as `image/svg+xml`, for an `<img src>`.
async fn payment_qr(
    State((db, payee)): State<(SqlitePool, Option<Payee>)>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let link = link_for(&db, &payee, id).await?;
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], link.qr_svg).into_response())
}

#[derive(serde::Deserialize)]
struct OrdersQuery {
    limit: Option<i64>,
    /// `unpaid` or `paid`; all orders when absent.
    payment: Option<String>,
}

/// Orders newest first. `?payment=unpaid|paid`, `?limit=` defaults to 100, capped at 500.
async fn list_orders(
    State(db): State<SqlitePool>,
    Query(q): Query<OrdersQuery>,
) -> Result<Json<Vec<OrderSummary>>, ApiError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let payment = match q.payment.as_deref() {
        None | Some("") => None,
        Some(p @ ("unpaid" | "paid")) => Some(p),
        Some(other) => return Err(ApiError(StatusCode::BAD_REQUEST, format!("payment must be unpaid or paid, not {other:?}"))),
    };
    Ok(Json(order::list_orders_by_payment(&db, payment, limit).await?))
}

/// Owner sends a payment reminder now; the press is the approval. Returns the chat message.
async fn catalogue_pdf(State(db): State<SqlitePool>) -> Result<Response, ApiError> {
    let shop = settings::shop(&db).await?;
    let bytes = quotient_core::catalogue::catalogue_pdf(&db, &shop).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, "inline; filename=\"catalogue.pdf\"".to_string()),
        ],
        bytes,
    )
        .into_response())
}

async fn remind_order(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
) -> Result<Json<quotient_core::chat::ChatMessage>, ApiError> {
    let payee = settings::payee(&db).await?;
    followup::remind_now(&db, id, payee.as_ref()).await.map(Json).map_err(|e| {
        use followup::{ReminderError, RemindError};
        match e {
            RemindError::OrderNotFound(_) => ApiError(StatusCode::NOT_FOUND, e.to_string()),
            RemindError::AlreadyPaid(_) | RemindError::Cancelled(_) => ApiError(StatusCode::CONFLICT, e.to_string()),
            RemindError::Reminder(ReminderError::Closed(_)) => ApiError(StatusCode::CONFLICT, e.to_string()),
            RemindError::Db(db) | RemindError::Reminder(ReminderError::Db(db)) => db.into(),
            other => {
                tracing::error!("reminder for order {id}: {other}");
                ApiError(StatusCode::INTERNAL_SERVER_ERROR, "could not send the reminder".into())
            }
        }
    })
}

#[derive(serde::Deserialize)]
struct PaidBody {
    /// `upi` (default), `cash` or `card`.
    #[serde(default)]
    method: payment::Method,
    /// UPI transaction id (UTR) or card approval code, if the owner has it.
    #[serde(default)]
    reference: Option<String>,
}

/// Owner marks the order paid. Body `{}`, `{"method": "cash"}` or
/// `{"method": "upi", "reference": "<UTR>"}`; returns the order.
async fn mark_paid(
    State(db): State<SqlitePool>,
    tag: Option<Extension<access::ShopTag>>,
    Path(id): Path<i64>,
    body: Result<Json<PaidBody>, JsonRejection>,
) -> Result<Json<Order>, ApiError> {
    let Json(body) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let reference = if body.method == payment::Method::Cash { None } else { body.reference.as_deref() };
    let order = payment::mark_paid_by(&db, id, body.method, reference).await?;
    // The payment stands even if the thank-you message cannot be stored.
    match payment::send_receipt(&db, id).await {
        // Also on WhatsApp. Twilio cannot fetch the PDF from this laptop, so the message
        // points to the customer's chat link, where the invoice is attached.
        Ok(msg) => {
            let shop = tag.map(|Extension(t)| t);
            let text = match invoice_link(&db, msg.customer_id, shop).await {
                Some(link) => format!("{}\nDownload it from your chat: {link}", msg.text.replace(" is attached.", " is ready.")),
                None => msg.text.replace(" is attached.", " is in your chat with the shop."),
            };
            whatsapp::send(&db, msg.customer_id, &text).await;
        }
        Err(e) => tracing::error!("order {id} paid, but the receipt was not sent: {e}"),
    }
    Ok(Json(order))
}

/// The customer's chat link on the public web app, when both exist.
async fn invoice_link(db: &SqlitePool, customer_id: i64, shop: Option<access::ShopTag>) -> Option<String> {
    let app = settings::lookup(db, settings::PUBLIC_APP_URL, "PUBLIC_APP_URL").await.ok()??.0;
    let token = quotient_core::customer::get_customer(db, customer_id).await.ok()??.link_token?;
    Some(chat_link(&app, &token, shop))
}

/// `https://app/chat.html?c=<token>`. With many shops the token carries its shop
/// (`s3-<hex>`), as on the link the owner shares; a bare token would not find the shop.
fn chat_link(app: &str, token: &str, shop: Option<access::ShopTag>) -> String {
    let token = shop.map_or_else(|| token.to_owned(), |t| t.link_token(token));
    format!("{}/chat.html?c={token}", app.trim_end_matches('/'))
}

/// Demo metrics. Manual minutes per enquiry from `METRICS_BASELINE_MINUTES` (default 12).
/// Manual minutes per enquiry from `METRICS_BASELINE_MINUTES` (default 12).
fn baseline_minutes() -> i64 {
    std::env::var("METRICS_BASELINE_MINUTES")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|m| *m > 0)
        .unwrap_or(12)
}

async fn get_metrics(State(db): State<SqlitePool>) -> Result<Json<Metrics>, ApiError> {
    Ok(Json(metrics::metrics(&db, baseline_minutes()).await?))
}

#[derive(serde::Deserialize)]
struct DashboardQuery {
    /// The shop's UTC offset in minutes; IST (330) by default.
    tz_offset_minutes: Option<i32>,
}

#[derive(serde::Deserialize)]
struct ActivityQuery {
    limit: Option<i64>,
    /// Audit id cursor: events older than this one.
    before: Option<i64>,
}

/// Shop activity, newest first. `?limit=` 1 to 100 (default 20), `?before=` for the next page.
async fn get_activity(
    State(db): State<SqlitePool>,
    Query(q): Query<ActivityQuery>,
) -> Result<Json<Vec<Activity>>, ApiError> {
    Ok(Json(activity::activity(&db, q.limit.unwrap_or(20), q.before).await?))
}

#[derive(serde::Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    limit: Option<i64>,
}

/// Search enquiries, orders, customers and products. `?limit=` per kind, 1 to 20 (default 5).
async fn get_search(
    State(db): State<SqlitePool>,
    Query(q): Query<SearchQuery>,
) -> Result<Json<search::Results>, ApiError> {
    if q.q.chars().count() > 100 {
        return Err(ApiError(StatusCode::BAD_REQUEST, "search is limited to 100 characters".into()));
    }
    Ok(Json(search::search(&db, &q.q, q.limit.unwrap_or(5)).await?))
}

#[derive(serde::Deserialize)]
struct DailyQuery {
    days: Option<i64>,
    tz_offset_minutes: Option<i32>,
}

/// One row per shop day (oldest first, zeros on quiet days) for the metrics charts.
/// `?days=` 1 to 90 (default 14).
async fn get_daily(
    State(db): State<SqlitePool>,
    Query(q): Query<DailyQuery>,
) -> Result<Json<Vec<dashboard::Day>>, ApiError> {
    let offset = q.tz_offset_minutes.unwrap_or(dashboard::IST_OFFSET_MINUTES);
    if !(-720..=840).contains(&offset) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "tz_offset_minutes must be between -720 and 840".into()));
    }
    Ok(Json(dashboard::daily(&db, "now", offset, baseline_minutes(), q.days.unwrap_or(14)).await?))
}

/// Today's KPIs against yesterday, and the pending approvals count.
async fn get_dashboard(
    State(db): State<SqlitePool>,
    Query(q): Query<DashboardQuery>,
) -> Result<Json<Dashboard>, ApiError> {
    let offset = q.tz_offset_minutes.unwrap_or(dashboard::IST_OFFSET_MINUTES);
    if !(-720..=840).contains(&offset) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "tz_offset_minutes must be between -720 and 840".into(),
        ));
    }
    Ok(Json(dashboard::dashboard(&db, "now", offset, baseline_minutes()).await?))
}

/// The quote as `application/pdf`. Shop name, address and GSTIN from settings.
async fn quote_pdf(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<Response, ApiError> {
    let shop = settings::shop(&db).await?;
    let pdf = pdf::quote_pdf(&db, id, &shop)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("quote {id} not found")))?;
    let disposition = format!("inline; filename=\"quote-{id}.pdf\"");
    Ok((
        [(header::CONTENT_TYPE, "application/pdf".to_string()), (header::CONTENT_DISPOSITION, disposition)],
        pdf,
    )
        .into_response())
}

impl From<invoice::InvoiceError> for ApiError {
    fn from(e: invoice::InvoiceError) -> Self {
        match e {
            invoice::InvoiceError::NotFound(_) => ApiError(StatusCode::NOT_FOUND, e.to_string()),
            invoice::InvoiceError::NotPaid(_) => ApiError(StatusCode::CONFLICT, e.to_string()),
            invoice::InvoiceError::Db(db) => db.into(),
        }
    }
}

/// The GST tax invoice of a paid order as `application/pdf`; 409 while unpaid.
async fn invoice_pdf(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<Response, ApiError> {
    let shop = settings::shop(&db).await?;
    let pdf = invoice::invoice_pdf(&db, id, &shop).await?;
    let disposition = format!("inline; filename=\"invoice-{id}.pdf\"");
    Ok((
        [(header::CONTENT_TYPE, "application/pdf".to_string()), (header::CONTENT_DISPOSITION, disposition)],
        pdf,
    )
        .into_response())
}

/// Body: `{"decision": "approve", "note"?}`, `{"decision": "edit", "payload": {...}, "note"?}`
/// or `{"decision": "reject", "reason": "..."}`.
async fn decide(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    body: Result<Json<Decision>, JsonRejection>,
) -> Result<Json<Approval>, ApiError> {
    // Bad body gets the same JSON error shape as every other failure.
    let Json(decision) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let decided = approval::decide(&db, id, decision).await?;
    // Carry the decision through: approve sends the quote to the customer, edit re-plans it,
    // reject closes the enquiry. The decision is already saved, so a failure here is
    // logged, not returned; `quotient-cli --resume` can retry it.
    if decided.action_type == "send_quote" {
        match quotient_agent::on_decision(&db, id, settings::payee(&db).await?.as_ref()).await {
            // The quote is in the customer's chat; also push it to their WhatsApp if
            // Twilio is configured.
            Ok((_, Some(msg))) => {
                let text = match &msg.upi_url {
                    Some(upi) => format!("{}\n{upi}", msg.text),
                    None => msg.text.clone(),
                };
                whatsapp::send(&db, msg.customer_id, &text).await;
            }
            Ok((_, None)) => {}
            Err(e) => tracing::warn!("approval {id}: follow-up after decision failed: {e}"),
        }
    }
    // An approved or edited payment reminder goes to the customer's chat and, when
    // Twilio is configured, to their WhatsApp with the UPI link.
    if decided.action_type == "reminder" && matches!(decided.status.as_str(), "approved" | "edited") {
        match followup::send_reminder(&db, id, settings::payee(&db).await?.as_ref()).await {
            Ok(msg) => {
                let text = match &msg.upi_url {
                    Some(upi) => format!("{}\n{upi}", msg.text),
                    None => msg.text.clone(),
                };
                whatsapp::send(&db, msg.customer_id, &text).await;
            }
            Err(e) => tracing::warn!("approval {id}: sending the reminder failed: {e}"),
        }
    }
    Ok(Json(decided))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use quotient_core::approval::{ActionType, request_approval};
    use quotient_core::quote::{LineInput, create_quote};
    use serde_json::Value;
    use tower::ServiceExt;

    async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn approvals_api_round_trip() {
        let path = std::env::temp_dir().join(format!("quotient-api-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        quotient_core::seed(&db).await.unwrap();
        // 4 of product 14 (10 in stock) fits; 11 does not.
        let line = |qty| LineInput { product_id: 14, qty, unit_price_paise: None };
        let fits = create_quote(&db, 1, &[line(4)]).await.unwrap().id;
        let short = create_quote(&db, 1, &[line(11)]).await.unwrap().id;
        let a = request_approval(&db, ActionType::SendQuote, &json!({ "quote_id": fits })).await.unwrap();
        let b = request_approval(&db, ActionType::Discount, &json!({"pct": 10})).await.unwrap();
        let c = request_approval(&db, ActionType::SendQuote, &json!({ "quote_id": short })).await.unwrap();
        let app = app(db.clone());

        // Approving a quote without enough stock: 409, approval still pending.
        let uri = format!("/api/approvals/{}/decision", c.id);
        let (s, body) = call(&app, "POST", &uri, Some(json!({"decision": "approve"}))).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(body["error"].as_str().unwrap().contains("not enough stock"));
        let (_, body) = call(&app, "POST", &uri, Some(json!({"decision": "reject", "reason": "short"}))).await;
        assert_eq!(body["status"], json!("rejected"));

        let (s, list) = call(&app, "GET", "/api/approvals", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 2);
        assert!(list.as_array().unwrap().iter().all(|a| a.get("customer").is_some()));
        let (s, decided) = call(&app, "GET", "/api/approvals?status=decided", None).await;
        assert_eq!((s, decided.as_array().map(Vec::len)), (StatusCode::OK, Some(1)), "the short-stock quote was rejected");
        assert_eq!(call(&app, "GET", "/api/approvals?status=maybe", None).await.0, StatusCode::BAD_REQUEST);
        let (s, chats) = call(&app, "GET", "/api/chats?limit=5", None).await;
        assert_eq!((s, chats.as_array().map(Vec::len)), (StatusCode::OK, Some(0)));

        let uri = format!("/api/approvals/{}/decision", a.id);
        let (s, body) = call(&app, "POST", &uri, Some(json!({"decision": "approve"}))).await;
        assert_eq!((s, body["status"].as_str()), (StatusCode::OK, Some("approved")));
        // Second decision on the same approval conflicts.
        let (s, body) = call(&app, "POST", &uri, Some(json!({"decision": "reject", "reason": "x"}))).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert!(body["error"].as_str().unwrap().contains("already approved"));

        let uri = format!("/api/approvals/{}/decision", b.id);
        let (s, _) = call(&app, "POST", &uri, Some(json!({"decision": "reject", "reason": ""}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, body) = call(
            &app,
            "POST",
            &uri,
            Some(json!({"decision": "edit", "payload": {"pct": 5}, "note": "max 5%"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((body["status"].clone(), body["payload"].clone()), (json!("edited"), json!({"pct": 5})));

        let (s, list) = call(&app, "GET", "/api/approvals", None).await;
        assert_eq!((s, list), (StatusCode::OK, json!([])));
        let (s, body) = call(&app, "GET", &format!("/api/approvals/{}", b.id), None).await;
        assert_eq!((s, body["owner_note"].clone()), (StatusCode::OK, json!("max 5%")));
        let (s, _) = call(&app, "GET", "/api/approvals/999", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = call(&app, "POST", "/api/approvals/999/decision", Some(json!({"decision": "approve"}))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let res = app
            .clone()
            .oneshot(Request::get(format!("/api/quotes/{fits}/pdf")).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/pdf");
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4"));
        let (s, _) = call(&app, "GET", "/api/quotes/999/pdf", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);

        // Payment link for the order opened by approving quote `fits`.
        let log = audit::list(&db, 50).await.unwrap();
        let approved = log.iter().find(|e| e.action == "approval.approved").unwrap();
        let order_id = approved.details["order_id"].as_i64().unwrap();
        let payee = Payee { vpa: "shop@okaxis".into(), name: "Shop".into() };
        let pay = payment_router(db.clone(), Some(payee));
        let (s, body) = call(&pay, "GET", &format!("/api/orders/{order_id}/payment-link"), None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body["upi_url"].as_str().unwrap().starts_with("upi://pay?pa=shop@okaxis&"));
        let res = pay
            .clone()
            .oneshot(Request::get(format!("/api/orders/{order_id}/payment-qr.svg")).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/svg+xml");
        let (s, _) = call(&pay, "GET", "/api/orders/999/payment-link", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // No tax invoice before payment.
        let invoice = format!("/api/orders/{order_id}/invoice.pdf");
        let (s, _) = call(&app, "GET", &invoice, None).await;
        assert_eq!(s, StatusCode::CONFLICT);
        // Owner marks it paid: confirmed once, then 409; no new link after that.
        let paid = format!("/api/orders/{order_id}/paid");
        let (s, body) = call(&app, "POST", &paid, Some(json!({"reference": "412345678901"}))).await;
        assert_eq!((s, body["status"].clone(), body["payment_status"].clone()), (StatusCode::OK, json!("confirmed"), json!("paid")));
        // Now the invoice exists, and the customer was thanked with it attached.
        let res = app.clone().oneshot(Request::get(&invoice).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!((res.status(), res.headers()[header::CONTENT_TYPE].to_str().unwrap()), (StatusCode::OK, "application/pdf"));
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&bytes).contains("TAX INVOICE"));
        let (s, _) = call(&app, "GET", "/api/orders/999/invoice.pdf", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let customer = quotient_core::customer::of_order(&db, order_id).await.unwrap().unwrap();
        let thread = quotient_core::chat::list_messages(&db, customer).await.unwrap();
        let last = thread.last().unwrap();
        assert_eq!(last.pdf_url.as_deref(), Some(invoice.as_str()));
        assert!(last.text.starts_with("Payment of Rs "));
        let (s, _) = call(&app, "POST", &paid, Some(json!({}))).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = call(&pay, "GET", &format!("/api/orders/{order_id}/payment-link"), None).await;
        assert_eq!(s, StatusCode::CONFLICT);
        let (s, _) = call(&app, "POST", "/api/orders/999/paid", Some(json!({}))).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, body) = call(&app, "POST", &paid, Some(json!({"reference": 5}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
        let (s, _) = call(&app, "POST", &paid, Some(json!({"method": "cheque"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "only upi, cash or card");

        // The order was just paid: it is in the paid list, and a reminder is refused.
        let (s, unpaid) = call(&app, "GET", "/api/orders?payment=unpaid", None).await;
        assert_eq!((s, unpaid.as_array().map(Vec::len)), (StatusCode::OK, Some(0)));
        let (_, paid_list) = call(&app, "GET", "/api/orders?payment=paid", None).await;
        assert_eq!(paid_list[0]["id"], json!(order_id));
        assert_eq!(paid_list[0]["payment_method"], json!("upi"));
        let (s, _) = call(&app, "POST", &format!("/api/orders/{order_id}/remind"), None).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(call(&app, "GET", "/api/orders?payment=maybe", None).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "POST", "/api/orders/999/remind", None).await.0, StatusCode::NOT_FOUND);
        let (s, orders) = call(&app, "GET", "/api/orders?limit=5", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((orders[0]["id"].clone(), orders[0]["payment_status"].clone()), (json!(order_id), json!("paid")));

        // Metrics reflect this run: one paid order, approvals decided.
        // Activity: the payment is the newest shop event; search finds the order by reference.
        let (s, feed) = call(&app, "GET", "/api/activity?limit=3", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(feed.as_array().unwrap().len(), 3);
        assert!(feed.as_array().unwrap().iter().any(|e| e["title"] == "Payment received"));
        let (s, found) = call(&app, "GET", &format!("/api/search?q=ORD-{order_id}"), None).await;
        assert_eq!((s, found["orders"][0]["id"].clone()), (StatusCode::OK, json!(order_id)));
        let (s, found) = call(&app, "GET", "/api/search?q=ramesh", None).await;
        assert_eq!((s, found["customers"][0]["title"].clone()), (StatusCode::OK, json!("Ramesh Patil")));
        let long = "x".repeat(101);
        assert_eq!(call(&app, "GET", &format!("/api/search?q={long}"), None).await.0, StatusCode::BAD_REQUEST);

        // Dashboard: one paid order today, nothing yesterday, so no percent change.
        let (s, d) = call(&app, "GET", "/api/dashboard", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((d["orders_paid"]["today"].clone(), d["orders_paid"]["change_pct"].clone()), (json!(1), json!(null)));
        assert_eq!(d["time_saved"]["baseline_minutes"], 12);
        assert!(d["pending_approvals"].is_i64());
        let (s, days) = call(&app, "GET", "/api/metrics/daily?days=7", None).await;
        assert_eq!((s, days.as_array().map(Vec::len)), (StatusCode::OK, Some(7)));
        assert_eq!(days[6]["orders_paid"], 1, "today is the last row");
        let (s, _) = call(&app, "GET", "/api/dashboard?tz_offset_minutes=9999", None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        let (s, m) = call(&app, "GET", "/api/metrics", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((m["orders"]["paid"].clone(), m["time"]["baseline_minutes"].clone()), (json!(1), json!(12)));
        assert!(m["actions"]["needed_approval"].as_i64().unwrap() >= 3);

        let unset = payment_router(db.clone(), None);
        let (s, body) = call(&unset, "GET", &format!("/api/orders/{order_id}/payment-link"), None).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body["error"].as_str().unwrap().contains("SHOP_UPI_ID"));

        let (s, log) = call(&app, "GET", "/api/audit?limit=2", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(log.as_array().unwrap().len(), 2);
        assert_eq!((log[0]["action"].clone(), log[1]["action"].clone()), (json!("invoice.sent"), json!("order.paid")));
        let (s, log) = call(&app, "GET", "/api/audit?actor=owner&action=approval", None).await;
        assert_eq!(s, StatusCode::OK);
        let log = log.as_array().unwrap();
        assert!(!log.is_empty());
        assert!(log.iter().all(|e| e["actor"] == "owner" && e["action"].as_str().unwrap().starts_with("approval.")));
        let first = log[0]["id"].as_i64().unwrap();
        let (_, older) = call(&app, "GET", &format!("/api/audit?actor=owner&action=approval&before={first}"), None).await;
        assert_eq!(older.as_array().unwrap().len(), log.len() - 1);
        let (s, _) = call(&app, "GET", "/api/audit?actor=robot", None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, actions) = call(&app, "GET", "/api/audit/actions", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(actions.as_array().unwrap().iter().any(|a| a["action"] == "order.paid" && a["count"] == 1));

        // Unknown decision kind: 400 with the usual JSON error body.
        let (s, body) = call(&app, "POST", &uri, Some(json!({"decision": "maybe"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
    }

    #[test]
    fn chat_link_carries_the_shop_in_multi_shop_mode() {
        assert_eq!(chat_link("https://a.vercel.app/", "abc", None), "https://a.vercel.app/chat.html?c=abc");
        assert_eq!(
            chat_link("https://a.vercel.app", "abc", Some(access::ShopTag(3))),
            "https://a.vercel.app/chat.html?c=s3-abc"
        );
    }
}
