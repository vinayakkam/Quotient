//! Who is calling: a request counts as local only when it arrives on the loopback
//! interface *and* carries no proxy headers. Tunnels (ngrok, cloudflared) and reverse
//! proxies connect from 127.0.0.1 too, so the peer address alone would let anyone on
//! the internet past a "local only" check.

use std::net::SocketAddr;

use axum::http::HeaderMap;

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
    peer.is_some_and(|p| p.ip().is_loopback()) && !PROXY_HEADERS.iter().any(|h| headers.contains_key(*h))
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
