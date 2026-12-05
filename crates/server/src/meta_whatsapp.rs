//! WhatsApp through Meta's Cloud API (Graph API v26.0), the alternative to Twilio.
//!
//! GET  /api/whatsapp/meta   Meta's webhook check: echoes `hub.challenge` when
//!                           `hub.verify_token` matches the saved verify token.
//! POST /api/whatsapp/meta   incoming messages. Each delivery must carry a valid
//!                           `X-Hub-Signature-256` (HMAC-SHA256 of the raw body, keyed by
//!                           the App Secret). Meta gets 200 at once; the assistant runs
//!                           in the background and the reply is sent with the Graph API.
//!
//! Meta redelivers webhooks, so message ids already seen are skipped.

use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use hmac::{Hmac, KeyInit, Mac};
use quotient_agent::{Client, handle_message, llm_client, resolve_customer};
use quotient_core::{SqlitePool, settings::{self, Meta}};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::limit::RateLimit;

pub const PATH: &str = "/api/whatsapp/meta";
const GRAPH_VERSION: &str = "v26.0";
const OFFLINE_TEXT: &str =
    "Thank you! We have received your message and our team will get back to you shortly.";
/// How many recent message ids to remember for de-duplication.
const SEEN_CAP: usize = 1000;

#[derive(Clone)]
struct MetaState {
    db: SqlitePool,
    llm: Option<Client>,
    limit: Arc<RateLimit>,
    seen: Arc<Mutex<Seen>>,
}

#[derive(Default)]
struct Seen {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl Seen {
    /// True the first time an id is offered.
    fn first(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_owned()) {
            return false;
        }
        self.order.push_back(id.to_owned());
        if self.order.len() > SEEN_CAP
            && let Some(old) = self.order.pop_front()
        {
            self.ids.remove(&old);
        }
        true
    }
}

pub fn router(db: SqlitePool, llm: Option<Client>) -> Router {
    Router::new()
        .route(PATH, get(verify).post(receive))
        .with_state(MetaState {
            db,
            llm,
            limit: Arc::new(RateLimit::from_env()),
            seen: Arc::default(),
        })
}

pub fn graph_base() -> String {
    std::env::var("META_GRAPH_BASE").unwrap_or_else(|_| "https://graph.facebook.com".into())
}

#[derive(Deserialize)]
struct Handshake {
    #[serde(rename = "hub.mode")]
    mode: Option<String>,
    #[serde(rename = "hub.verify_token")]
    verify_token: Option<String>,
    #[serde(rename = "hub.challenge")]
    challenge: Option<String>,
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn verify(State(s): State<MetaState>, Query(q): Query<Handshake>) -> Response {
    let Ok(Some(meta)) = settings::meta(&s.db).await else {
        return (StatusCode::SERVICE_UNAVAILABLE, "Meta WhatsApp is not configured").into_response();
    };
    match (q.mode.as_deref(), q.verify_token, q.challenge) {
        (Some("subscribe"), Some(token), Some(challenge))
            if same(token.as_bytes(), meta.verify_token.as_bytes()) =>
        {
            (StatusCode::OK, challenge).into_response()
        }
        _ => (StatusCode::FORBIDDEN, "verify token does not match").into_response(),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `sha256=<hex>` of the raw body, keyed by the App Secret.
pub fn signature(app_secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(app_secret.as_bytes()).expect("HMAC takes any key");
    mac.update(body);
    format!("sha256={}", hex(&mac.finalize().into_bytes()))
}

fn valid_signature(meta: &Meta, headers: &HeaderMap, body: &[u8]) -> bool {
    let Some(given) = headers.get("x-hub-signature-256").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    !meta.app_secret.is_empty() && same(given.as_bytes(), signature(&meta.app_secret, body).as_bytes())
}

/// One incoming customer message from a webhook delivery.
#[derive(Debug, PartialEq)]
struct Incoming {
    id: String,
    /// International number without `+`, as Meta sends it.
    from: String,
    name: Option<String>,
    /// `None` for voice notes, images and other non-text messages.
    text: Option<String>,
}

fn messages(payload: &Value) -> Vec<Incoming> {
    let mut out = Vec::new();
    for change in payload["entry"].as_array().into_iter().flatten().flat_map(|e| e["changes"].as_array().into_iter().flatten()) {
        let value = &change["value"];
        let name_of = |wa: &str| {
            value["contacts"].as_array().into_iter().flatten()
                .find(|c| c["wa_id"].as_str() == Some(wa))
                .and_then(|c| c["profile"]["name"].as_str())
                .map(str::to_owned)
        };
        for m in value["messages"].as_array().into_iter().flatten() {
            let (Some(id), Some(from)) = (m["id"].as_str(), m["from"].as_str()) else { continue };
            out.push(Incoming {
                id: id.to_owned(),
                from: from.to_owned(),
                name: name_of(from),
                text: (m["type"] == "text").then(|| m["text"]["body"].as_str().unwrap_or_default().trim().to_owned()),
            });
        }
    }
    out
}

async fn receive(State(s): State<MetaState>, headers: HeaderMap, body: Bytes) -> Response {
    let meta = match settings::meta(&s.db).await {
        Ok(Some(m)) => m,
        Ok(None) => return (StatusCode::SERVICE_UNAVAILABLE, "Meta WhatsApp is not configured").into_response(),
        Err(e) => {
            tracing::error!("settings: {e}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    if !valid_signature(&meta, &headers, &body) {
        tracing::warn!("rejected Meta webhook with a bad or missing signature");
        return (StatusCode::UNAUTHORIZED, "invalid signature").into_response();
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "not JSON").into_response();
    };
    for m in messages(&payload) {
        if !s.seen.lock().unwrap().first(&m.id) {
            continue;
        }
        // On a long-running server: answer Meta now and reply in the background, since
        // the model takes seconds and Meta retries slow webhooks. On Vercel nothing runs
        // after the response is sent, so the reply is made before answering (within the
        // function's maxDuration); the seen-message check above stops Meta's retries from
        // answering twice.
        if on_serverless() {
            reply(s.clone(), meta.clone(), m).await;
        } else {
            let s = s.clone();
            let meta = meta.clone();
            tokio::spawn(async move { reply(s, meta, m).await });
        }
    }
    StatusCode::OK.into_response()
}

/// Vercel sets `VERCEL=1` in its functions.
fn on_serverless() -> bool {
    std::env::var("VERCEL").is_ok_and(|v| !v.is_empty() && v != "0")
}

async fn reply(s: MetaState, meta: Meta, m: Incoming) {
    let phone = format!("+{}", m.from);
    let text = match m.text.as_deref() {
        None | Some("") => "Please send your order as a text message.".to_owned(),
        Some(_) if !s.limit.allow(&format!("phone:{phone}")) => {
            "You are sending messages very fast. Please wait a minute and try again.".to_owned()
        }
        Some(body) => {
            let answer = async {
                let customer_id = resolve_customer(&s.db, None, Some(&phone), m.name.as_deref()).await?;
                crate::whatsapp::mark_inbound(&s.db, customer_id).await;
                let llm = match s.llm.clone() {
                    Some(c) => c,
                    None => match llm_client(&s.db).await? {
                        Some(c) => c,
                        None => return Ok::<_, quotient_agent::ChannelError>(OFFLINE_TEXT.to_owned()),
                    },
                };
                let r = handle_message(&llm, &s.db, customer_id, body).await?;
                Ok(r.reply.map_or_else(|| OFFLINE_TEXT.to_owned(), |msg| msg.text))
            }
            .await;
            answer.unwrap_or_else(|e| {
                tracing::warn!("Meta WhatsApp message from {phone} not handled: {e}");
                OFFLINE_TEXT.to_owned()
            })
        }
    };
    if let Err(e) = deliver(&graph_base(), &meta, &phone, &text).await {
        tracing::warn!("Meta WhatsApp reply to {phone} failed: {e}");
    }
}

/// Send one text message through the Graph API. `phone` may start with `+`.
pub async fn deliver(base: &str, meta: &Meta, phone: &str, text: &str) -> Result<String, String> {
    let to = phone.trim_start_matches('+').to_owned();
    let url = format!("{base}/{GRAPH_VERSION}/{}/messages", meta.phone_number_id);
    let res = reqwest::Client::new()
        .post(url)
        .bearer_auth(&meta.access_token)
        .timeout(std::time::Duration::from_secs(20))
        .json(&json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "to": to,
            "type": "text",
            "text": { "preview_url": false, "body": text },
        }))
        .send()
        .await
        .map_err(|e| format!("cannot reach Meta: {e}"))?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if status.is_success() {
        Ok(format!("whatsapp:+{to}"))
    } else {
        // 131047: more than 24 hours since the customer's last message (template needed).
        Err(format!("Meta {status}: {body}"))
    }
}

/// Ask Meta about the sender's phone number: proves the phone number ID and the access
/// token. Returns the number as WhatsApp shows it.
pub async fn phone_check(base: &str, meta: &Meta) -> Result<String, String> {
    let url = format!(
        "{base}/{GRAPH_VERSION}/{}?fields=display_phone_number,verified_name",
        meta.phone_number_id
    );
    let res = reqwest::Client::new()
        .get(url)
        .bearer_auth(&meta.access_token)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("cannot reach Meta: {e}"))?;
    let status = res.status();
    let body: Value = res.json().await.unwrap_or_default();
    if status.is_success() {
        let number = body["display_phone_number"].as_str().unwrap_or("number");
        let name = body["verified_name"].as_str().unwrap_or("");
        Ok(format!("{number} {name}").trim().to_owned())
    } else {
        let msg = body["error"]["message"].as_str().unwrap_or("request refused");
        Err(format!("Meta refused the phone number ID or access token: {msg}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use quotient_core::settings::set_setting;
    use tower::ServiceExt;

    async fn configured(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-meta-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        quotient_core::seed(&db).await.unwrap();
        for (k, v) in [
            (settings::META_PHONE_NUMBER_ID, "1234567890"),
            (settings::META_ACCESS_TOKEN, "EAAtoken"),
            (settings::META_APP_SECRET, "app-secret"),
            (settings::META_VERIFY_TOKEN, "shop-verify-123"),
        ] {
            set_setting(&db, k, Some(v)).await.unwrap();
        }
        db
    }

    async fn status(app: &Router, req: Request<Body>) -> (StatusCode, String) {
        let res = app.clone().oneshot(req).await.unwrap();
        let s = res.status();
        let b = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (s, String::from_utf8_lossy(&b).into_owned())
    }

    #[tokio::test]
    async fn handshake_echoes_challenge_only_for_the_right_token() {
        let app = router(configured("verify").await, None);
        let get = |q: &str| Request::get(format!("{PATH}?{q}")).body(Body::empty()).unwrap();
        let (s, b) = status(&app, get("hub.mode=subscribe&hub.verify_token=shop-verify-123&hub.challenge=987")).await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "987"));
        let (s, _) = status(&app, get("hub.mode=subscribe&hub.verify_token=wrong&hub.challenge=987")).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn deliveries_need_the_app_secret_signature() {
        let app = router(configured("sig").await, None);
        // A status update (no messages): valid signature, nothing to do, 200.
        let body = r#"{"object":"whatsapp_business_account","entry":[{"changes":[{"value":{"statuses":[]}}]}]}"#;
        let post = |sig: Option<String>| {
            let mut r = Request::post(PATH).header("content-type", "application/json");
            if let Some(sig) = sig {
                r = r.header("x-hub-signature-256", sig);
            }
            r.body(Body::from(body)).unwrap()
        };
        let (s, _) = status(&app, post(Some(signature("app-secret", body.as_bytes())))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = status(&app, post(Some(signature("guess", body.as_bytes())))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _) = status(&app, post(None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn phone_check_reports_number_or_refusal() {
        use axum::{Json, routing::get as route_get};
        let fake = Router::new()
            .route(
                "/v26.0/111",
                route_get(|| async { Json(json!({ "display_phone_number": "+1 555 0100", "verified_name": "Test Shop" })) }),
            )
            .route(
                "/v26.0/222",
                route_get(|| async { (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "Invalid OAuth access token" } }))) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
        let m = |id: &str| Meta { phone_number_id: id.into(), access_token: "t".into(), app_secret: "s".into(), verify_token: "v".into() };
        assert_eq!(phone_check(&base, &m("111")).await.unwrap(), "+1 555 0100 Test Shop");
        assert!(phone_check(&base, &m("222")).await.unwrap_err().contains("Invalid OAuth"));
    }

    #[test]
    fn reads_text_and_flags_other_messages() {
        let payload = json!({ "entry": [{ "changes": [{ "value": {
            "contacts": [{ "wa_id": "919820011001", "profile": { "name": "Ramesh" } }],
            "messages": [
                { "id": "wamid.1", "from": "919820011001", "type": "text", "text": { "body": " Need 20 PVC pipe " } },
                { "id": "wamid.2", "from": "919820011001", "type": "audio", "audio": {} }
            ]
        } }] }] });
        let m = messages(&payload);
        assert_eq!(m[0], Incoming { id: "wamid.1".into(), from: "919820011001".into(), name: Some("Ramesh".into()), text: Some("Need 20 PVC pipe".into()) });
        assert_eq!(m[1].text, None);
        let mut seen = Seen::default();
        assert!(seen.first("wamid.1") && !seen.first("wamid.1"));
    }

    #[test]
    fn signature_matches_metas_format() {
        // HMAC-SHA256("app-secret", "{}") computed independently.
        assert_eq!(signature("app-secret", b"{}"), "sha256=bd9549eb87a414d3df28b5a60ea86d4a11e2f1c6258edbd18f56d3c23c0f908d");
    }
}
