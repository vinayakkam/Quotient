//! Per-sender message limit for the chat API and the WhatsApp webhook. Every customer
//! message runs the model, so an unlimited sender (anyone who can message the shop's
//! WhatsApp number) could run up the Groq bill. Fixed one-minute window per key.
//!
//! CHAT_MESSAGES_PER_MINUTE  messages one customer or phone may send per minute (default 10)

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(60);
/// Above this many tracked senders, expired windows are dropped so memory stays bounded.
const PRUNE_AT: usize = 1_000;

pub struct RateLimit {
    max: u32,
    hits: Mutex<HashMap<String, (Instant, u32)>>,
}

impl RateLimit {
    pub fn new(max: u32) -> Self {
        Self { max: max.max(1), hits: Mutex::new(HashMap::new()) }
    }

    pub fn from_env() -> Self {
        let max = std::env::var("CHAT_MESSAGES_PER_MINUTE")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(10);
        Self::new(max)
    }

    /// Count one message from `key`; false once it has sent `max` in the current minute.
    pub fn allow(&self, key: &str) -> bool {
        self.allow_at(key, Instant::now())
    }

    fn allow_at(&self, key: &str, now: Instant) -> bool {
        let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        if hits.len() > PRUNE_AT {
            hits.retain(|_, (start, _)| now.duration_since(*start) < WINDOW);
        }
        let entry = hits.entry(key.to_owned()).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        if entry.1 >= self.max {
            return false;
        }
        entry.1 += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_each_key_per_minute_then_resets() {
        let limit = RateLimit::new(3);
        let t0 = Instant::now();
        assert!((0..3).all(|_| limit.allow_at("phone:+91900", t0)));
        assert!(!limit.allow_at("phone:+91900", t0 + Duration::from_secs(30)));
        // Another sender has its own budget.
        assert!(limit.allow_at("phone:+91901", t0));
        // A new minute starts a new window.
        assert!(limit.allow_at("phone:+91900", t0 + Duration::from_secs(61)));
    }

    #[test]
    fn zero_is_treated_as_one() {
        let limit = RateLimit::new(0);
        let t0 = Instant::now();
        assert!(limit.allow_at("k", t0));
        assert!(!limit.allow_at("k", t0));
    }
}
