//! Who is calling: a request counts as local only when it arrives on the loopback
//! interface *and* carries no proxy headers. Tunnels (ngrok, cloudflared) and reverse
//! proxies connect from 127.0.0.1 too, so the peer address alone would let anyone on
//! the internet past a "local only" check.

use std::net::SocketAddr;

use axum::{
    Json, RequestExt,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Headers a proxy or tunnel adds when it forwards someone else's request.
const PROXY_HEADERS: [&str; 6] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-real-ip",
    "cf-connecting-ip",
    "ngrok-trace-id",
];

/// True for a request made directly on this machine, not relayed by a proxy or tunnel.
pub fn is_direct_local(peer: Option<SocketAddr>, headers: &HeaderMap) -> bool {
    peer.is_some_and(|p| p.ip().is_loopback())
        && !PROXY_HEADERS.iter().any(|h| headers.contains_key(*h))
}

/// Routes anyone may call: the health check, and Twilio's webhook (it checks Twilio's
/// own signature instead).
const PUBLIC_PATHS: [&str; 2] = ["/api/health", "/api/whatsapp/webhook"];

/// Shortest owner token accepted, so a guessable one is not mistaken for protection.
const MIN_TOKEN_LEN: usize = 16;

#[derive(Clone, Default)]
pub struct Guard {
    /// `OWNER_TOKEN`: lets the owner use the API from another device. Without it the API
    /// answers only requests made on this machine.
    pub owner_token: Option<String>,
}

impl Guard {
    pub fn from_env() -> Self {
        let owner_token = std::env::var("OWNER_TOKEN").ok().map(|t| t.trim().to_owned());
        match owner_token {
            Some(t) if t.len() >= MIN_TOKEN_LEN => Self { owner_token: Some(t) },
            Some(t) if !t.is_empty() => {
                tracing::warn!("OWNER_TOKEN is shorter than {MIN_TOKEN_LEN} characters; ignored");
                Self::default()
            }
            _ => Self::default(),
        }
    }

    fn token_ok(&self, headers: &HeaderMap) -> bool {
        let (Some(expected), Some(given)) = (
            self.owner_token.as_deref(),
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer ")),
        ) else {
            return false;
        };
        // Constant-time compare, so the token cannot be guessed byte by byte.
        given.len() == expected.len()
            && given.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

/// Middleware for every API route: let the request through if it was made on this
/// machine or carries `Authorization: Bearer <OWNER_TOKEN>`; otherwise 401.
pub async fn require_owner(State(guard): State<Guard>, mut req: Request, next: Next) -> Response {
    // Same extractor the handlers use; no peer address means not local (fails closed).
    let peer = req.extract_parts::<ConnectInfo<SocketAddr>>().await.ok().map(|c| c.0);
    if PUBLIC_PATHS.contains(&req.uri().path())
        || is_direct_local(peer, req.headers())
        || guard.token_ok(req.headers())
    {
        return next.run(req).await;
    }
    let error = if guard.owner_token.is_some() {
        "owner token required: send Authorization: Bearer <OWNER_TOKEN>"
    } else {
        "this API only answers on the machine running the server (set OWNER_TOKEN to allow other devices)"
    };
    (StatusCode::UNAUTHORIZED, Json(json!({ "error": error }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    use axum::{
        Router,
        body::Body,
        extract::connect_info::MockConnectInfo,
        http::Request,
        middleware::from_fn_with_state,
        routing::{get, post},
    };
    use tower::ServiceExt;

    const TOKEN: &str = "0123456789abcdef-owner";

    fn app(guard: Guard, peer: &str) -> Router {
        Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .route("/api/whatsapp/webhook", post(|| async { "twiml" }))
            .route("/api/orders", get(|| async { "orders" }))
            .layer(from_fn_with_state(guard, require_owner))
            .layer(MockConnectInfo(peer.parse::<SocketAddr>().unwrap()))
    }

    async fn status(app: &Router, method: &str, uri: &str, extra: &[(&'static str, &str)]) -> StatusCode {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap().status()
    }

    #[tokio::test]
    async fn guard_allows_local_or_token_and_keeps_public_paths_open() {
        let with_token = Guard { owner_token: Some(TOKEN.into()) };
        let bearer = format!("Bearer {TOKEN}");

        // On this machine: no token needed.
        let local = app(Guard::default(), "127.0.0.1:5000");
        assert_eq!(status(&local, "GET", "/api/orders", &[]).await, StatusCode::OK);

        // From the network, or through a tunnel: refused without the token.
        let lan = app(with_token.clone(), "192.168.1.20:5000");
        let tunnel = app(with_token.clone(), "127.0.0.1:5000");
        let fwd = [("x-forwarded-for", "203.0.113.9")];
        assert_eq!(status(&lan, "GET", "/api/orders", &[]).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(&tunnel, "GET", "/api/orders", &fwd).await, StatusCode::UNAUTHORIZED);
        let wrong = [("authorization", "Bearer 0123456789abcdef-guess")];
        assert_eq!(status(&lan, "GET", "/api/orders", &wrong).await, StatusCode::UNAUTHORIZED);

        // With the token: allowed from anywhere.
        let auth = [("authorization", bearer.as_str())];
        assert_eq!(status(&lan, "GET", "/api/orders", &auth).await, StatusCode::OK);
        let both = [("authorization", bearer.as_str()), ("x-forwarded-for", "203.0.113.9")];
        assert_eq!(status(&tunnel, "GET", "/api/orders", &both).await, StatusCode::OK);

        // No token configured: other devices are refused whatever they send.
        let no_token = app(Guard::default(), "192.168.1.20:5000");
        assert_eq!(status(&no_token, "GET", "/api/orders", &auth).await, StatusCode::UNAUTHORIZED);

        // Health and the Twilio webhook stay reachable.
        assert_eq!(status(&lan, "GET", "/api/health", &[]).await, StatusCode::OK);
        assert_eq!(status(&tunnel, "POST", "/api/whatsapp/webhook", &fwd).await, StatusCode::OK);
    }

    #[test]
    fn loopback_without_proxy_headers_only() {
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let local6: SocketAddr = "[::1]:5000".parse().unwrap();
        let lan: SocketAddr = "192.168.1.20:5000".parse().unwrap();
        assert!(is_direct_local(Some(local), &headers(&[])));
        assert!(is_direct_local(Some(local6), &headers(&[])));
        assert!(!is_direct_local(Some(lan), &headers(&[])));
        assert!(!is_direct_local(None, &headers(&[])), "unknown peer fails closed");
        // ngrok and cloudflared reach us from 127.0.0.1 but add these.
        for h in PROXY_HEADERS {
            assert!(!is_direct_local(Some(local), &headers(&[(h, "203.0.113.9")])), "{h}");
        }
    }
}
