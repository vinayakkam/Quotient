//! Settings panel API: Groq key and model, shop UPI id and name, WhatsApp (Twilio).
//!
//! GET /api/settings  -> each setting's effective value and source; the key is masked
//! PUT /api/settings  any of the keys in `settings::KEYS`
//!                    a string saves it, "" clears it (the .env value applies again)
//!
//! Only requests made directly on this machine are served (not through a tunnel or
//! proxy): anyone else could otherwise swap the UPI id and redirect customer payments.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, State, rejection::{ExtensionRejection, JsonRejection}},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use quotient_core::{
    SqlitePool,
    gstin,
    payment::valid_vpa,
    settings::{self, KEYS, Source},
};
use serde::Serialize;
use serde_json::Value;

use crate::ApiError;
use crate::access::{Authenticated, is_direct_local};

pub fn router(db: SqlitePool) -> Router {
    Router::new()
        .route("/api/settings", get(read).put(write))
        .with_state(db)
}

#[derive(Serialize, PartialEq, Debug)]
struct Field {
    /// Effective value; the Groq key is masked to its last 4 characters.
    value: Option<String>,
    /// `settings`, `env`, `default`, or null when unset.
    source: Option<&'static str>,
}

/// Signed-in shop owners (multi-shop mode) or, in single-shop mode, this machine only.
fn local_only(
    peer: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    auth: Option<Extension<Authenticated>>,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if auth.is_some() || is_direct_local(peer.ok().map(|ConnectInfo(p)| p), headers) {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "settings can only be changed from the machine running the server".into(),
        ))
    }
}

async fn current(db: &SqlitePool) -> Result<BTreeMap<&'static str, Field>, ApiError> {
    let mut out = BTreeMap::new();
    for (key, env) in KEYS {
        let found = settings::lookup(db, key, env).await?;
        let source = found.as_ref().map(|(_, s)| match s {
            Source::Settings => "settings",
            Source::Env => "env",
        });
        let value = found.map(|(v, _)| {
            if settings::SECRETS.contains(&key) {
                let tail: String = v
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("…{tail}")
            } else {
                v
            }
        });
        let field = match (key, value) {
            (settings::GROQ_MODEL, None) => Field {
                value: Some(quotient_agent::client::DEFAULT_MODEL.into()),
                source: Some("default"),
            },
            (settings::SHOP_NAME, None) => Field {
                value: Some(settings::DEFAULT_SHOP_NAME.into()),
                source: Some("default"),
            },
            (_, value) => Field { value, source },
        };
        out.insert(key, field);
    }
    Ok(out)
}

async fn read(
    State(db): State<SqlitePool>,
    peer: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    auth: Option<Extension<Authenticated>>,
    headers: HeaderMap,
) -> Result<Json<BTreeMap<&'static str, Field>>, ApiError> {
    local_only(peer, auth, &headers)?;
    Ok(Json(current(&db).await?))
}

async fn write(
    State(db): State<SqlitePool>,
    peer: Result<ConnectInfo<SocketAddr>, ExtensionRejection>,
    auth: Option<Extension<Authenticated>>,
    headers: HeaderMap,
    body: Result<Json<BTreeMap<String, Value>>, JsonRejection>,
) -> Result<Json<BTreeMap<&'static str, Field>>, ApiError> {
    local_only(peer, auth, &headers)?;
    let Json(body) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;

    // Validate everything before saving anything.
    let mut updates = Vec::new();
    for (name, value) in &body {
        let Some((key, _)) = KEYS.iter().find(|(k, _)| k == name) else {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("unknown setting `{name}`"),
            ));
        };
        let Some(text) = value.as_str() else {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("`{name}` must be a string"),
            ));
        };
        let text = text.trim();
        if *key == settings::SHOP_UPI_ID && !text.is_empty() && !valid_vpa(text) {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                format!("`{text}` is not a valid UPI id (name@bank)"),
            ));
        }
        if *key == settings::PUBLIC_APP_URL && !text.is_empty() && !text.starts_with("https://") {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "the public web app URL must start with https://".into(),
            ));
        }
        let text = if *key == settings::SHOP_GSTIN && !text.is_empty() {
            gstin::normalize(text).ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_REQUEST,
                    format!("`{text}` is not a valid GSTIN (15 characters, e.g. 27AAPFU0939F1ZV)"),
                )
            })?
        } else {
            text.to_owned()
        };
        updates.push((*key, text));
    }
    for (key, text) in &updates {
        settings::set_setting(&db, key, Some(text)).await?;
    }
    Ok(Json(current(&db).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::extract::connect_info::MockConnectInfo;
    use axum::http::Request;
    use serde_json::json;
    use tower::ServiceExt;

    async fn call(app: &Router, method: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri("/api/settings")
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
            "quotient-api-settings-{name}-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn save_mask_clear_and_validate() {
        let db = db("save").await;
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let app = router(db.clone()).layer(MockConnectInfo(local));

        let body = json!({ "groq_api_key": "gsk_secret_value_1234", "shop_upi_id": " shop@okaxis ",
            "shop_name": "Patil Hardware", "groq_model": "llama-3.3-70b-versatile" });
        let (s, out) = call(&app, "PUT", Some(body)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            out["groq_api_key"],
            json!({ "value": "…1234", "source": "settings" })
        );
        assert!(
            !out.to_string().contains("gsk_secret_value"),
            "key must never be returned"
        );
        assert_eq!(out["shop_upi_id"]["value"], "shop@okaxis");
        assert_eq!(
            settings::payee(&db).await.unwrap().unwrap().name,
            "Patil Hardware"
        );
        let client = quotient_agent::llm_client(&db).await.unwrap().unwrap();
        assert_eq!(client.model, "llama-3.3-70b-versatile");

        // Clearing the model falls back to the default.
        let (_, out) = call(&app, "PUT", Some(json!({ "groq_model": "" }))).await;
        assert_eq!(out["groq_model"]["source"], "default");

        // Invalid input changes nothing.
        let bad = json!({ "shop_name": "New Name", "shop_upi_id": "not-a-vpa" });
        let (s, out) = call(&app, "PUT", Some(bad)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(
            out["error"]
                .as_str()
                .unwrap()
                .contains("not a valid UPI id")
        );
        assert_eq!(
            settings::payee(&db).await.unwrap().unwrap().name,
            "Patil Hardware"
        );
        let (s, _) = call(&app, "PUT", Some(json!({ "admin": "x" }))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = call(&app, "PUT", Some(json!({ "shop_name": 5 }))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);

        let (s, _) = call(&app, "PUT", Some(json!({ "shop_gstin": "27AAPFU0939F1ZX" }))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (_, out) = call(&app, "PUT", Some(json!({ "shop_gstin": "27aapfu0939f1zv" }))).await;
        assert_eq!(out["shop_gstin"]["value"], "27AAPFU0939F1ZV");

        let (s, out) = call(&app, "GET", None).await;
        assert_eq!(
            (s, out["shop_name"]["value"].clone()),
            (StatusCode::OK, json!("Patil Hardware"))
        );
    }

    #[tokio::test]
    async fn other_machines_are_refused() {
        let remote: SocketAddr = "192.168.1.20:5000".parse().unwrap();
        let app = router(db("remote").await).layer(MockConnectInfo(remote));
        let (s, _) = call(&app, "GET", None).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = call(&app, "PUT", Some(json!({ "shop_upi_id": "thief@okaxis" }))).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn tunnelled_requests_are_refused_even_from_loopback() {
        // ngrok forwards internet traffic from 127.0.0.1 with X-Forwarded-For set.
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let app = router(db("tunnel").await).layer(MockConnectInfo(local));
        let req = Request::builder()
            .method("PUT")
            .uri("/api/settings")
            .header("content-type", "application/json")
            .header("x-forwarded-for", "203.0.113.9")
            .body(Body::from(json!({ "shop_upi_id": "thief@okaxis" }).to_string()))
            .unwrap();
        assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn twilio_token_is_masked_like_the_groq_key() {
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let app = router(db("twilio").await).layer(MockConnectInfo(local));
        let body =
            json!({ "twilio_auth_token": "twilio_token_abcd9876", "twilio_account_sid": "AC123" });
        let (s, out) = call(&app, "PUT", Some(body)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(out["twilio_auth_token"]["value"], "…9876");
        assert_eq!(out["twilio_account_sid"]["value"], "AC123");
        assert!(
            !out.to_string().contains("twilio_token"),
            "token must never be returned"
        );
    }
}
