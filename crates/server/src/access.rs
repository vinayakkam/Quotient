//! Who is calling, and markers the tenant layer (tenants.rs) puts on requests.
//!
//! A request counts as local only when it arrives on the loopback interface *and* carries
//! no proxy headers. Tunnels (ngrok, cloudflared) and reverse proxies connect from
//! 127.0.0.1 too, so the peer address alone would let anyone past a "local only" check.

use std::net::SocketAddr;

use axum::http::{HeaderMap, header};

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
        .is_none_or(|h| matches!(host_name(h).as_str(), "localhost" | "127.0.0.1" | "::1"));
    peer.is_some_and(|p| p.ip().is_loopback())
        && !PROXY_HEADERS.iter().any(|h| headers.contains_key(*h))
        && host_is_local
}

/// `example.com:3000` -> `example.com`, `[::1]:3000` -> `::1`, lowercased.
fn host_name(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or_default().to_owned();
    }
    match host.rsplit_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h.to_owned(),
        _ => host,
    }
}

/// Constant-time compare, so a secret cannot be guessed byte by byte.
pub(crate) fn same_secret(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Set on requests from a signed-in shop owner: the shop routers then skip their own
/// this-machine-only checks.
#[derive(Clone, Copy, Debug)]
pub struct Authenticated;

/// The shop a request belongs to. Public links and webhook URLs carry it
/// (`s{id}-<token>`, `/api/s/{id}/...`) so they reach the right shop.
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

    #[test]
    fn host_parsing() {
        assert_eq!(host_name("LocalHost:5173"), "localhost");
        assert_eq!(host_name("[::1]:3000"), "::1");
        assert_eq!(host_name("abc.ngrok.app"), "abc.ngrok.app");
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

    #[test]
    fn secrets_compare() {
        assert!(same_secret("abc123", "abc123"));
        assert!(!same_secret("abc124", "abc123"));
        assert!(!same_secret("abc", "abc123"));
    }
}
