//! WhatsApp through Twilio (sandbox or a real sender).
//!
//! POST /api/whatsapp/webhook   Twilio calls this for each incoming WhatsApp message.
//!                              The reply is TwiML, so the answer goes back on WhatsApp.
//! GET  /api/whatsapp/status     what is configured, the webhook URL to paste into
//!                              Twilio; `?check=true` also asks Twilio if the
//!                              account SID and auth token work.
//! POST /api/whatsapp/test      {"to": "+91..."} sends a test message (setup check).
//! `send`                        pushes an approved quote to the customer's WhatsApp.
//!
//! Every webhook request must carry a valid `X-Twilio-Signature` (HMAC-SHA1 of the public
//! URL plus the sorted form fields, keyed by the auth token). Without that check anyone
//! could post messages as any phone number. Until Twilio is configured in settings
//! (account SID, auth token, WhatsApp sender, public URL) the webhook answers 503.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Form, Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use quotient_agent::{Client, handle_message, llm_client, resolve_customer};
use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    customer,
    settings::{self, Twilio},
};
use serde_json::json;
use sha1::Sha1;

use crate::limit::RateLimit;

const PATH: &str = "/api/whatsapp/webhook";
const OFFLINE_TEXT: &str =
    "Thank you! We have received your message and our team will get back to you shortly.";

#[derive(Clone)]
struct WhatsAppState {
    db: SqlitePool,
    /// Fixed client for tests; `None` reads the Groq key from settings per request.
    llm: Option<Client>,
    /// Messages per phone number per minute: anyone can message the shop's number.
    limit: Arc<RateLimit>,
}

pub fn router(db: SqlitePool, llm: Option<Client>) -> Router {
    Router::new()
        .route(PATH, post(webhook))
        .route("/api/whatsapp/status", get(status))
        .route("/api/whatsapp/test", post(test_message))
        .with_state(WhatsAppState { db, llm, limit: Arc::new(RateLimit::from_env()) })
}

/// Twilio's signature: base64(HMAC-SHA1(auth_token, url + each sorted key and value)).
fn signature(auth_token: &str, url: &str, params: &BTreeMap<String, String>) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(auth_token.as_bytes()).expect("HMAC takes any key");
    mac.update(url.as_bytes());
    for (k, v) in params {
        mac.update(k.as_bytes());
        mac.update(v.as_bytes());
    }
    STANDARD.encode(mac.finalize().into_bytes())
}

fn valid_signature(
    twilio: &Twilio,
    headers: &HeaderMap,
    params: &BTreeMap<String, String>,
    path: &str,
) -> bool {
    let Some(given) = headers
        .get("x-twilio-signature")
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let url = format!("{}{path}", twilio.public_base_url.trim_end_matches('/'));
    let expected = signature(&twilio.auth_token, &url, params);
    // Constant-time compare, so the signature cannot be guessed byte by byte.
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn twiml(text: &str) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Message>{}</Message></Response>",
        xml_escape(text)
    );
    ([(header::CONTENT_TYPE, "text/xml")], body).into_response()
}

fn plain(code: StatusCode, text: &str) -> Response {
    (code, text.to_owned()).into_response()
}

async fn webhook(
    State(s): State<WhatsAppState>,
    public: Option<axum::Extension<crate::access::PublicPath>>,
    headers: HeaderMap,
    Form(params): Form<BTreeMap<String, String>>,
) -> Response {
    let twilio = match settings::twilio(&s.db).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            return plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "WhatsApp is not configured",
            );
        }
        Err(e) => {
            tracing::error!("settings: {e}");
            return plain(StatusCode::INTERNAL_SERVER_ERROR, "database error");
        }
    };
    // Twilio signs the URL it called; in multi-shop mode that is the shop's own path.
    let path = public.map_or_else(|| PATH.to_owned(), |axum::Extension(p)| p.0);
    if !valid_signature(&twilio, &headers, &params, &path) {
        tracing::warn!("rejected WhatsApp webhook with a bad or missing Twilio signature");
        return plain(StatusCode::FORBIDDEN, "invalid signature");
    }

    let from = params.get("From").map(String::as_str).unwrap_or_default();
    let phone = from.strip_prefix("whatsapp:").unwrap_or(from);
    let text = params.get("Body").map(|b| b.trim()).unwrap_or_default();
    let name = params.get("ProfileName").map(String::as_str);
    if text.is_empty() {
        return twiml("Please send your order as a text message.");
    }
    // Checked before the customer lookup, so a flood creates no records and no model calls.
    // A 200 with TwiML, so Twilio does not retry.
    if !s.limit.allow(&format!("phone:{phone}")) {
        tracing::warn!("WhatsApp rate limit hit for {phone}");
        return twiml("You are sending messages very fast. Please wait a minute and try again.");
    }

    let reply = async {
        let customer_id = resolve_customer(&s.db, None, Some(phone), name).await?;
        mark_inbound(&s.db, customer_id).await;
        let llm = match s.llm.clone() {
            Some(c) => c,
            None => match llm_client(&s.db).await? {
                Some(c) => c,
                None => return Ok::<_, quotient_agent::ChannelError>(OFFLINE_TEXT.to_owned()),
            },
        };
        let r = handle_message(&llm, &s.db, customer_id, text).await?;
        Ok(r.reply.map_or_else(|| OFFLINE_TEXT.to_owned(), |m| m.text))
    }
    .await;
    // Always answer 200 with a message: Twilio retries errors, which would repeat the order.
    match reply {
        Ok(text) => twiml(&text),
        Err(e) => {
            tracing::warn!("WhatsApp message from {phone} not handled: {e}");
            twiml(OFFLINE_TEXT)
        }
    }
}

fn twilio_base() -> String {
    std::env::var("TWILIO_API_BASE").unwrap_or_else(|_| "https://api.twilio.com".into())
}

/// Settings WhatsApp needs, in the order the setup guide fills them.
const NEEDED: [(&str, &str); 4] = [
    (settings::TWILIO_ACCOUNT_SID, "TWILIO_ACCOUNT_SID"),
    (settings::TWILIO_AUTH_TOKEN, "TWILIO_AUTH_TOKEN"),
    (settings::TWILIO_WHATSAPP_FROM, "TWILIO_WHATSAPP_FROM"),
    (settings::PUBLIC_BASE_URL, "PUBLIC_BASE_URL"),
];

#[derive(serde::Deserialize)]
struct StatusQuery {
    #[serde(default)]
    check: bool,
}

/// Setup state for the settings page. Never returns the auth token.
async fn status(
    State(s): State<WhatsAppState>,
    tag: Option<axum::Extension<crate::access::ShopTag>>,
    Query(q): Query<StatusQuery>,
) -> Result<Json<serde_json::Value>, crate::ApiError> {
    let mut missing = Vec::new();
    for (key, env) in NEEDED {
        if settings::lookup(&s.db, key, env).await?.is_none() {
            missing.push(key);
        }
    }
    let base = settings::lookup(&s.db, settings::PUBLIC_BASE_URL, "PUBLIC_BASE_URL")
        .await?
        .map(|(u, _)| u);
    // In multi-shop mode each shop has its own webhook paths under /api/s/{id}.
    let (twilio_path, meta_path) = match &tag {
        Some(axum::Extension(t)) => (format!("{}/whatsapp/webhook", t.api_prefix()), format!("{}/whatsapp/meta", t.api_prefix())),
        None => (PATH.to_owned(), crate::meta_whatsapp::PATH.to_owned()),
    };
    let webhook_url = base
        .as_deref()
        .map(|b| format!("{}{twilio_path}", b.trim_end_matches('/')));
    let https = base.as_deref().is_none_or(|b| b.starts_with("https://"));
    let twilio = settings::twilio(&s.db).await?;
    let meta_now = settings::meta(&s.db).await?;
    let account = match (&meta_now, &twilio, q.check) {
        (Some(m), _, true) => Some(match crate::meta_whatsapp::phone_check(&crate::meta_whatsapp::graph_base(), m).await {
            Ok(name) => json!({ "ok": true, "name": format!("Meta, {name}") }),
            Err(e) => json!({ "ok": false, "error": e }),
        }),
        (None, Some(t), true) => Some(match account_check(&twilio_base(), t).await {
            Ok(name) => json!({ "ok": true, "name": name }),
            Err(e) => json!({ "ok": false, "error": e }),
        }),
        _ => None,
    };
    let meta = settings::meta(&s.db).await?;
    let mut meta_missing = Vec::new();
    for (key, env) in [
        (settings::META_PHONE_NUMBER_ID, "META_PHONE_NUMBER_ID"),
        (settings::META_ACCESS_TOKEN, "META_ACCESS_TOKEN"),
        (settings::META_APP_SECRET, "META_APP_SECRET"),
        (settings::META_VERIFY_TOKEN, "META_VERIFY_TOKEN"),
    ] {
        if settings::lookup(&s.db, key, env).await?.is_none() {
            meta_missing.push(key);
        }
    }
    let provider = if meta.is_some() { Some("meta") } else if twilio.is_some() { Some("twilio") } else { None };
    Ok(Json(json!({
        "configured": twilio.is_some() || meta.is_some(),
        "provider": provider,
        "meta": {
            "configured": meta.is_some(),
            "missing": meta_missing,
            "webhook_url": base.as_deref().map(|b| format!("{}{meta_path}", b.trim_end_matches('/'))),
        },
        "missing": missing,
        "webhook_url": webhook_url,
        "public_url_is_https": https,
        "sender": twilio.as_ref().map(|t| t.whatsapp_from.clone()),
        "account": account,
    })))
}

/// Ask Twilio for the account: proves the SID and auth token. Returns its friendly name.
async fn account_check(base: &str, t: &Twilio) -> Result<String, String> {
    let url = format!("{base}/2010-04-01/Accounts/{}.json", t.account_sid);
    let res = reqwest::Client::new()
        .get(url)
        .basic_auth(&t.account_sid, Some(&t.auth_token))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("cannot reach Twilio: {e}"))?;
    match res.status() {
        s if s.is_success() => {
            let body: serde_json::Value = res.json().await.unwrap_or_default();
            Ok(body["friendly_name"].as_str().unwrap_or("Twilio account").to_owned())
        }
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND => {
            Err("Twilio refused the account SID or auth token".into())
        }
        s => Err(format!("Twilio answered {s}")),
    }
}

#[derive(serde::Deserialize)]
struct TestBody {
    to: String,
}

/// Send one test message. In the sandbox the number must have sent `join <code>` first.
async fn test_message(
    State(s): State<WhatsAppState>,
    body: Result<Json<TestBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<serde_json::Value>, crate::ApiError> {
    use crate::ApiError;
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    let to = customer::normalize_phone(&b.to)
        .filter(|p| p.starts_with('+'))
        .ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "give the number with country code, e.g. +919820011001".into(),
            )
        })?;
    let text = "Quotient test message: WhatsApp is connected.";
    let sent = match (settings::meta(&s.db).await?, settings::twilio(&s.db).await?) {
        (Some(meta), _) => crate::meta_whatsapp::deliver(&crate::meta_whatsapp::graph_base(), &meta, &to, text).await,
        (None, Some(twilio)) => deliver(&twilio_base(), &twilio, &to, text).await,
        (None, None) => {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "WhatsApp is not configured: fill in the Meta or the Twilio settings".into(),
            ));
        }
    };
    sent.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "sent": true, "to": format!("whatsapp:{to}") })))
}

/// POST one message through Twilio's Messages API.
async fn deliver(base: &str, twilio: &Twilio, phone: &str, text: &str) -> Result<String, String> {
    let url = format!("{base}/2010-04-01/Accounts/{}/Messages.json", twilio.account_sid);
    let to = format!("whatsapp:{phone}");
    let res = reqwest::Client::new()
        .post(url)
        .basic_auth(&twilio.account_sid, Some(&twilio.auth_token))
        .form(&[("From", twilio.whatsapp_from.as_str()), ("To", to.as_str()), ("Body", text)])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if status.is_success() {
        Ok(to)
    } else {
        Err(format!("Twilio {status}: {body}"))
    }
}


/// Note that the customer just wrote on WhatsApp (opens the 24-hour reply window).
pub async fn mark_inbound(db: &SqlitePool, customer_id: i64) {
    let details = json!({ "customer_id": customer_id });
    if let Err(e) = audit::record(db, Actor::Customer, "whatsapp.received", &details).await {
        tracing::warn!("audit whatsapp.received: {e}");
    }
}

/// Did the customer write on WhatsApp in the last 24 hours?
async fn wrote_recently(db: &SqlitePool, customer_id: i64) -> Result<bool, quotient_core::DbError> {
    let (n,): (i64,) = quotient_core::db::query_as(
        "SELECT COUNT(*) FROM audit_log
         WHERE action = 'whatsapp.received' AND created_at >= datetime('now', '-24 hours')
           AND json_extract(details_json, '$.customer_id') = ?",
    )
    .bind(customer_id)
    .fetch_one(db)
    .await?;
    Ok(n > 0)
}

/// Send `text` to the customer's WhatsApp, if Meta or Twilio is configured and the customer has a
/// phone number. Failures are audited, not returned: the quote already went to the chat.
/// Only customers who wrote on WhatsApp in the last 24 hours are tried.
pub async fn send(db: &SqlitePool, customer_id: i64, text: &str) {
    let result = async {
        let meta = settings::meta(db).await.map_err(|e| e.to_string())?;
        let twilio = settings::twilio(db).await.map_err(|e| e.to_string())?;
        if meta.is_none() && twilio.is_none() {
            return Ok(None);
        }
        // WhatsApp lets a business write freely only within 24 hours of the customer's
        // last message there. Customers of the web chat never wrote on WhatsApp: trying
        // them only fails, and makes every approval wait for the round trip.
        if !wrote_recently(db, customer_id).await.map_err(|e| e.to_string())? {
            return Ok(None);
        }
        let Some(phone) = customer::get_customer(db, customer_id)
            .await
            .map_err(|e| e.to_string())?
            .and_then(|c| c.phone)
        else {
            return Ok(None);
        };
        // Meta's Cloud API when it is set up, else Twilio.
        match (meta, twilio) {
            (Some(meta), _) => crate::meta_whatsapp::deliver(&crate::meta_whatsapp::graph_base(), &meta, &phone, text).await.map(Some),
            (None, Some(twilio)) => deliver(&twilio_base(), &twilio, &phone, text).await.map(Some),
            (None, None) => Ok(None),
        }
    }
    .await;
    let (action, details) = match result {
        Ok(None) => return,
        Ok(Some(to)) => (
            "whatsapp.sent",
            json!({ "customer_id": customer_id, "to": to }),
        ),
        Err(e) => (
            "whatsapp.failed",
            json!({ "customer_id": customer_id, "error": e }),
        ),
    };
    if let Err(e) = audit::record(db, Actor::Agent, action, &details).await {
        tracing::warn!("audit {action}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use quotient_core::settings::set_setting;
    use std::time::Duration;
    use tower::ServiceExt;

    const BASE: &str = "https://shop.example.ngrok.app";

    async fn configured(name: &str) -> SqlitePool {
        let path =
            std::env::temp_dir().join(format!("quotient-wa-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&db).await.unwrap();
        for (k, v) in [
            (settings::TWILIO_ACCOUNT_SID, "AC123"),
            (settings::TWILIO_AUTH_TOKEN, "secret-token"),
            (settings::TWILIO_WHATSAPP_FROM, "whatsapp:+14155238886"),
            (settings::PUBLIC_BASE_URL, BASE),
        ] {
            set_setting(&db, k, Some(v)).await.unwrap();
        }
        db
    }

    /// Fake Groq that asks a clarifying question.
    async fn fake_groq() -> Client {
        let reply = json!({ "choices": [{ "message": { "role": "assistant",
            "content": r#"{"items":[],"notes":null,"clarification":"Which size & type?"}"# } }] });
        let app = Router::new().route(
            "/chat/completions",
            post(move || async move { axum::Json(reply) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Client::new("k".into(), Duration::from_secs(5))
            .unwrap()
            .with_base_url(url)
    }

    fn form(params: &BTreeMap<String, String>) -> String {
        params
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k}={}",
                    v.replace('+', "%2B").replace(' ', "+").replace(':', "%3A")
                )
            })
            .collect::<Vec<_>>()
            .join("&")
    }

    async fn post_webhook(
        app: &Router,
        params: &BTreeMap<String, String>,
        sig: &str,
    ) -> (StatusCode, String) {
        let req = Request::post(PATH)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-twilio-signature", sig)
            .body(Body::from(form(params)))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    fn params(from: &str, body: &str) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("From".to_owned(), format!("whatsapp:{from}")),
            ("Body".to_owned(), body.to_owned()),
            ("ProfileName".to_owned(), "Asha".to_owned()),
        ])
    }

    #[test]
    fn signature_depends_on_token_url_and_every_field() {
        let p = params("+919000000001", "hi");
        let url = format!("{BASE}{PATH}");
        let sig = signature("secret-token", &url, &p);
        assert_eq!(sig.len(), 28, "base64 of a 20-byte SHA1 HMAC");
        assert_ne!(sig, signature("other-token", &url, &p));
        assert_ne!(sig, signature("secret-token", "https://evil.example/x", &p));
        assert_ne!(
            sig,
            signature("secret-token", &url, &params("+919000000002", "hi"))
        );
    }

    #[tokio::test]
    async fn signed_message_is_answered_and_creates_the_customer() {
        let db = configured("ok").await;
        let app = router(db.clone(), Some(fake_groq().await));
        let p = params("+919000000001", "blue pipe chahiye");
        let sig = signature("secret-token", &format!("{BASE}{PATH}"), &p);

        let (s, body) = post_webhook(&app, &p, &sig).await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            body.contains("<Message>Which size &amp; type?</Message>"),
            "{body}"
        );
        let c = customer::find_or_create_by_phone(&db, "+919000000001", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((c.0.name.as_str(), c.1), ("Asha", false));
    }

    #[tokio::test]
    async fn a_flooding_phone_is_slowed_down_per_number() {
        let db = configured("flood").await;
        let app = router(db.clone(), Some(fake_groq().await));
        let url = format!("{BASE}{PATH}");
        let send = |from: &'static str| {
            let app = app.clone();
            let url = url.clone();
            async move {
                let p = params(from, "blue pipe chahiye");
                post_webhook(&app, &p, &signature("secret-token", &url, &p)).await
            }
        };
        // Unsigned junk does not use up the real customer's budget.
        for _ in 0..20 {
            post_webhook(&app, &params("+919000000005", "spam"), "forged").await;
        }
        for _ in 0..10 {
            let (s, body) = send("+919000000005").await;
            assert!(s == StatusCode::OK && body.contains("Which size"), "{body}");
        }
        let (s, body) = send("+919000000005").await;
        assert_eq!(s, StatusCode::OK, "200 so Twilio does not retry");
        assert!(body.contains("very fast"), "{body}");
        // Another number is unaffected.
        assert!(send("+919000000006").await.1.contains("Which size"));
    }

    #[tokio::test]
    async fn unsigned_or_forged_or_unconfigured_requests_are_refused() {
        let db = configured("forged").await;
        let app = router(db.clone(), Some(fake_groq().await));
        let p = params("+919820011001", "Need 5 bulbs");
        let (s, _) = post_webhook(&app, &p, "").await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let forged = signature("guessed-token", &format!("{BASE}{PATH}"), &p);
        let (s, _) = post_webhook(&app, &p, &forged).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert!(
            quotient_core::chat::list_messages(&db, 1)
                .await
                .unwrap()
                .is_empty(),
            "nothing stored"
        );

        set_setting(&db, settings::TWILIO_AUTH_TOKEN, None)
            .await
            .unwrap();
        let (s, _) = post_webhook(&app, &p, "x").await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn send_posts_to_twilio_and_audits() {
        use std::sync::{Arc, Mutex};
        let db = configured("send").await;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s = seen.clone();
        let app = Router::new().route(
            "/2010-04-01/Accounts/AC123/Messages.json",
            post(move |body: String| {
                s.lock().unwrap().push(body);
                async { (StatusCode::CREATED, "{}") }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        // Only this test sets TWILIO_API_BASE; the webhook tests never call Twilio.
        unsafe { std::env::set_var("TWILIO_API_BASE", &url) };

        // Customer 2 never wrote on WhatsApp: not tried, nothing logged.
        send(&db, 2, "Quotation #2").await;
        assert!(seen.lock().unwrap().is_empty());
        assert_ne!(audit::list(&db, 1).await.unwrap().first().map(|e| e.action.clone()).as_deref(), Some("whatsapp.failed"));

        // Seed customer 1 has +919820011001 and just wrote on WhatsApp.
        mark_inbound(&db, 1).await;
        send(&db, 1, "Quotation #1").await;
        let body = seen.lock().unwrap()[0].clone();
        assert!(body.contains("To=whatsapp%3A%2B919820011001"), "{body}");
        assert!(body.contains("Body=Quotation+%231"), "{body}");
        let log = audit::list(&db, 1).await.unwrap();
        assert_eq!(log[0].action, "whatsapp.sent");

        // Not configured: nothing is sent or logged.
        set_setting(&db, settings::TWILIO_ACCOUNT_SID, None)
            .await
            .unwrap();
        send(&db, 1, "again").await;
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use quotient_core::settings::set_setting;
    use serde_json::Value;
    use tower::ServiceExt;

    async fn db(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!(
            "quotient-wa-setup-{name}-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&db).await.unwrap();
        db
    }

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
    async fn status_lists_what_is_missing_and_the_webhook_url() {
        let db = db("status").await;
        let app = router(db.clone(), None);
        let (s, st) = call(&app, "GET", "/api/whatsapp/status", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(st["configured"], false);
        assert_eq!(st["webhook_url"], Value::Null);

        set_setting(&db, settings::PUBLIC_BASE_URL, Some("https://shop.ngrok.app/"))
            .await
            .unwrap();
        set_setting(&db, settings::TWILIO_ACCOUNT_SID, Some("AC1")).await.unwrap();
        let (_, st) = call(&app, "GET", "/api/whatsapp/status", None).await;
        assert_eq!(st["webhook_url"], "https://shop.ngrok.app/api/whatsapp/webhook");
        assert_eq!(st["public_url_is_https"], true);
        let missing: Vec<&str> = st["missing"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(missing.contains(&"twilio_auth_token") && !missing.contains(&"twilio_account_sid"));

        let (s, _) = call(&app, "POST", "/api/whatsapp/test", Some(json!({ "to": "98200" }))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) =
            call(&app, "POST", "/api/whatsapp/test", Some(json!({ "to": "+919820011001" }))).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "not fully configured yet");
    }

    #[tokio::test]
    async fn account_check_reports_good_and_bad_credentials() {
        let fake = Router::new()
            .route(
                "/2010-04-01/Accounts/ACgood.json",
                get(|| async { axum::Json(json!({ "friendly_name": "My shop" })) }),
            )
            .route(
                "/2010-04-01/Accounts/ACbad.json",
                get(|| async { StatusCode::UNAUTHORIZED }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
        let t = |sid: &str| Twilio {
            account_sid: sid.into(),
            auth_token: "t".into(),
            whatsapp_from: "whatsapp:+14155238886".into(),
            public_base_url: "https://x".into(),
        };
        assert_eq!(account_check(&base, &t("ACgood")).await.unwrap(), "My shop");
        assert!(account_check(&base, &t("ACbad")).await.unwrap_err().contains("refused"));
    }
}
