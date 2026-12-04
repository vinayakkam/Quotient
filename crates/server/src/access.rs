//! Who is calling: a request counts as local only when it arrives on the loopback
//! interface *and* carries no proxy headers. Tunnels (ngrok, cloudflared) and reverse
//! proxies connect from 127.0.0.1 too, so the peer address alone would let anyone on
//! the internet past a "local only" check.

// Since multi-shop accounts (P1/T38) the server uses login sessions (tenants.rs); the
// this-machine-or-owner-token guard and the Host check below remain for the single-shop
// router that the API tests use.
#![allow(dead_code)]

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

/// True for a request made directly on this machine, not relayed by a proxy or tunnel:
/// loopback peer, no proxy headers, and a `Host` naming this machine (a tunnel that
/// strips proxy headers still arrives with its public host name).
pub fn is_direct_local(peer: Option<SocketAddr>, headers: &HeaderMap) -> bool {
    let host_is_local = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|h| is_loopback_name(&host_name(h)));
    peer.is_some_and(|p| p.ip().is_loopback())
        && !PROXY_HEADERS.iter().any(|h| headers.contains_key(*h))
        && host_is_local
}

fn is_loopback_name(name: &str) -> bool {
    matches!(name, "localhost" | "127.0.0.1" | "::1")
}

/// Routes anyone may call: the health check, and the WhatsApp webhooks (Twilio and Meta;
/// each checks its provider's own signature instead).
const PUBLIC_PATHS: [&str; 3] = ["/api/health", "/api/whatsapp/webhook", "/api/whatsapp/meta"];

/// Customer chat links: each handler checks the link token in the path itself.
const CUSTOMER_PREFIX: &str = "/api/c/";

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
        same_secret(given, expected)
    }
}

/// Constant-time compare, so a secret cannot be guessed byte by byte.
pub(crate) fn same_secret(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Middleware for every API route: let the request through if it was made on this
/// machine or carries `Authorization: Bearer <OWNER_TOKEN>`; otherwise 401.
pub async fn require_owner(State(guard): State<Guard>, mut req: Request, next: Next) -> Response {
    // Same extractor the handlers use; no peer address means not local (fails closed).
    let peer = req.extract_parts::<ConnectInfo<SocketAddr>>().await.ok().map(|c| c.0);
    if PUBLIC_PATHS.contains(&req.uri().path())
        || req.uri().path().starts_with(CUSTOMER_PREFIX)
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

/// Hosts allowed in the `Host` header, against DNS rebinding: a web page the owner visits
/// could otherwise point its own domain at 127.0.0.1 and call this API as "local".
#[derive(Clone)]
pub struct Hosts {
    pub db: quotient_core::SqlitePool,
    /// `ALLOWED_HOSTS`: extra host names, comma separated (e.g. a LAN address).
    pub extra: Vec<String>,
}

impl Hosts {
    pub fn from_env(db: quotient_core::SqlitePool) -> Self {
        let extra = std::env::var("ALLOWED_HOSTS")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        Self { db, extra }
    }
}

/// `example.com:3000` -> `example.com`, `[::1]:3000` -> `::1`, lowercased.
fn host_name(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or_default().to_owned();
    }
    host.rsplit_once(':').map_or(host.clone(), |(h, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) { h.to_owned() } else { host.clone() }
    })
}

/// Host part of a URL such as `https://abc.ngrok.app/` -> `abc.ngrok.app`.
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    Some(host_name(authority)).filter(|h| !h.is_empty())
}

/// Middleware for every route: refuse a `Host` that is not this machine, the configured
/// public URL (Twilio's tunnel) or an `ALLOWED_HOSTS` entry. A request without `Host`
/// is not from a browser, so DNS rebinding does not apply to it.
pub async fn check_host(State(hosts): State<Hosts>, req: Request, next: Next) -> Response {
    let Some(given) = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return next.run(req).await;
    };
    let name = host_name(given);
    let allowed = is_loopback_name(&name)
        || hosts.extra.contains(&name)
        || matches!(
            quotient_core::settings::lookup(
                &hosts.db,
                quotient_core::settings::PUBLIC_BASE_URL,
                "PUBLIC_BASE_URL"
            )
            .await,
            Ok(Some((url, _))) if url_host(&url).as_deref() == Some(name.as_str())
        );
    if allowed {
        return next.run(req).await;
    }
    tracing::warn!("refused request for unexpected Host {given:?}");
    let error = format!("host {given:?} is not allowed; add it to ALLOWED_HOSTS");
    (StatusCode::MISDIRECTED_REQUEST, Json(json!({ "error": error }))).into_response()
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
            .route("/api/c/{token}", get(|| async { "customer chat" }))
            .route("/api/customers/{id}/link", post(|| async { "new link" }))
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

        // Customer links: open (the handler checks the token); making a link is owner-only.
        assert_eq!(status(&tunnel, "GET", "/api/c/abc", &fwd).await, StatusCode::OK);
        assert_eq!(status(&tunnel, "POST", "/api/customers/1/link", &fwd).await, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn host_parsing() {
        assert_eq!(host_name("LocalHost:5173"), "localhost");
        assert_eq!(host_name("[::1]:3000"), "::1");
        assert_eq!(host_name("abc.ngrok.app"), "abc.ngrok.app");
        assert_eq!(url_host("https://ABC.ngrok.app/").as_deref(), Some("abc.ngrok.app"));
        assert_eq!(url_host("https://u:p@shop.example:8443/x?y").as_deref(), Some("shop.example"));
        assert_eq!(url_host(""), None);
    }

    #[tokio::test]
    async fn host_check_blocks_rebinding_but_allows_local_tunnel_and_extra() {
        let path = std::env::temp_dir().join(format!("quotient-hosts-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        quotient_core::settings::set_setting(
            &db,
            quotient_core::settings::PUBLIC_BASE_URL,
            Some("https://abc.ngrok.app"),
        )
        .await
        .unwrap();
        let hosts = Hosts { db, extra: vec!["192.168.1.5".into()] };
        let app = Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .layer(from_fn_with_state(hosts, check_host));
        let host = |h: &'static str| [("host", h)];

        for ok in ["localhost:5173", "127.0.0.1:3000", "[::1]:3000", "abc.ngrok.app", "192.168.1.5:3000"] {
            assert_eq!(status(&app, "GET", "/api/health", &host(ok)).await, StatusCode::OK, "{ok}");
        }
        // A rebinding page sends its own domain, even though it resolves to 127.0.0.1.
        for bad in ["evil.example", "evil.example:3000", "localhost.evil.example", "192.168.1.6:3000"] {
            assert_eq!(status(&app, "GET", "/api/health", &host(bad)).await, StatusCode::MISDIRECTED_REQUEST, "{bad}");
        }
        assert_eq!(status(&app, "GET", "/api/health", &[]).await, StatusCode::OK, "no Host header");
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
        // A tunnel that strips proxy headers still carries its public Host.
        assert!(!is_direct_local(Some(local), &headers(&[("host", "abc.ngrok.app")])));
        assert!(is_direct_local(Some(local), &headers(&[("host", "localhost:5173")])));
    }
}

/// Set by the tenant layer (tenants.rs) on requests from a signed-in shop owner: the shop
/// routers then skip their own this-machine-only checks.
#[derive(Clone, Copy, Debug)]
pub struct Authenticated;

/// The shop a request belongs to, set by the tenant layer. Public links and webhook URLs
/// carry it (`s{id}-<token>`, `/api/s/{id}/...`) so they reach the right shop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShopTag(pub i64);

impl ShopTag {
    /// Customer link token as the public sees it: `s3-<hex>`.
    pub fn link_token(self, token: &str) -> String {
        format!("s{}-{token}", self.0)
    }
    /// Public prefix of this shop's webhook routes.
    pub fn api_prefix(self) -> String {
        format!("/api/s/{}", self.0)
    }
}

/// The path the caller really used, when the tenant layer rewrote it (Twilio signs it).
#[derive(Clone, Debug)]
pub struct PublicPath(pub String);
