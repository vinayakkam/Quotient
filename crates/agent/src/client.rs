//! Minimal Groq chat completions client (OpenAI-compatible API) over raw HTTP.

use std::time::Duration;

use reqwest::header::HeaderMap;
use serde_json::{Value, json};

/// Production Groq model with tool calling and JSON mode.
pub const DEFAULT_MODEL: &str = "openai/gpt-oss-120b";
const DEFAULT_BASE_URL: &str = "https://api.groq.com/openai/v1";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("GROQ_API_KEY is not set")]
    MissingApiKey,
    #[error("API error {status}: {body}")]
    Api { status: u16, body: String },
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
    pub model: String,
    pub max_retries: u32,
}

impl Client {
    /// Reads `GROQ_API_KEY`, and optionally `GROQ_BASE_URL` and `GROQ_MODEL`.
    pub fn from_env() -> Result<Self, Error> {
        let api_key = std::env::var("GROQ_API_KEY")
            .ok()
            .filter(|k| !k.is_empty())
            .ok_or(Error::MissingApiKey)?;
        let mut client = Self::new(api_key, Duration::from_secs(60))?;
        if let Ok(url) = std::env::var("GROQ_BASE_URL") {
            client.base_url = url;
        }
        if let Ok(model) = std::env::var("GROQ_MODEL") {
            client.model = model;
        }
        Ok(client)
    }

    /// `timeout` applies to each attempt; total wall time can reach `timeout * (max_retries + 1)`.
    pub fn new(api_key: String, timeout: Duration) -> Result<Self, Error> {
        Ok(Self {
            http: reqwest::Client::builder().timeout(timeout).build()?,
            api_key,
            base_url: DEFAULT_BASE_URL.into(),
            model: DEFAULT_MODEL.into(),
            max_retries: 2,
        })
    }

    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// POST /chat/completions. Fills `model` when absent.
    /// Retries 408/409/429/5xx and connection errors with backoff, honouring `retry-after`.
    pub async fn chat(&self, mut body: Value) -> Result<Value, Error> {
        if let Some(obj) = body.as_object_mut() {
            obj.entry("model").or_insert_with(|| json!(self.model));
            // gpt-oss thinks at length by default; quoting needs little. Fewer reasoning
            // tokens make each call faster and keep free-tier keys under their per-minute cap.
            let model = obj["model"].as_str().unwrap_or_default().to_owned();
            if model.starts_with("openai/gpt-oss") {
                obj.entry("reasoning_effort").or_insert_with(|| json!("low"));
            }
        }
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let mut attempt = 0;
        loop {
            let result = self
                .http
                .post(&url)
                .bearer_auth(&self.api_key)
                .json(&body)
                .send()
                .await;

            let wait = match result {
                Ok(resp) if resp.status().is_success() => {
                    let v: Value = resp.json().await?;
                    tracing::debug!("model usage: {}", v["usage"]);
                    return Ok(v);
                }
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let wait = backoff(attempt, retry_after(resp.headers()));
                    let err = Error::Api {
                        status,
                        body: resp.text().await.unwrap_or_default(),
                    };
                    if !is_retryable(status) || attempt >= self.max_retries {
                        return Err(err);
                    }
                    tracing::warn!("model API returned {status}; retrying in {wait:?}: {err}");
                    wait
                }
                Err(e) if (e.is_connect() || e.is_timeout()) && attempt < self.max_retries => {
                    backoff(attempt, None)
                }
                Err(e) => return Err(e.into()),
            };
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }
}

fn is_retryable(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || status >= 500
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s >= 0.0 && *s <= 60.0)
        .map(Duration::from_secs_f64)
}

/// 0.5s, 1s, 2s ... capped at 8s, unless the server gave `retry-after`.
fn backoff(attempt: u32, retry_after: Option<Duration>) -> Duration {
    retry_after.unwrap_or_else(|| Duration::from_millis(500 * 2u64.pow(attempt.min(4))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    use axum::{
        Json, Router,
        http::{HeaderMap as AxumHeaders, StatusCode},
        response::IntoResponse,
        routing::post,
    };

    /// Mock API: answers each call with the next status in `statuses`; returns hit counter and URL.
    async fn mock(statuses: Vec<u16>) -> (Arc<AtomicU32>, String) {
        let hits = Arc::new(AtomicU32::new(0));
        let h = hits.clone();
        let app = Router::new().route(
            "/chat/completions",
            post(move |headers: AxumHeaders, Json(body): Json<Value>| {
                let n = h.fetch_add(1, Ordering::SeqCst) as usize;
                let status = statuses[n.min(statuses.len() - 1)];
                let auth = headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_owned());
                async move {
                    let code = StatusCode::from_u16(status).unwrap();
                    let echo = json!({ "body": body, "auth": auth });
                    (code, [("retry-after", "0")], Json(echo)).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (hits, url)
    }

    fn client(url: &str) -> Client {
        Client::new("test-key".into(), Duration::from_secs(5))
            .unwrap()
            .with_base_url(url)
    }

    #[tokio::test]
    async fn retries_429_then_succeeds_and_fills_defaults() {
        let (hits, url) = mock(vec![429, 200]).await;
        let resp = client(&url).chat(json!({ "messages": [] })).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(resp["body"]["model"], DEFAULT_MODEL);
        assert_eq!(resp["auth"], "Bearer test-key");
    }

    #[tokio::test]
    async fn gives_up_after_max_retries() {
        let (hits, url) = mock(vec![503]).await;
        let err = client(&url).chat(json!({})).await.unwrap_err();
        assert!(matches!(err, Error::Api { status: 503, .. }));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn does_not_retry_400() {
        let (hits, url) = mock(vec![400]).await;
        let err = client(&url).chat(json!({})).await.unwrap_err();
        assert!(matches!(err, Error::Api { status: 400, .. }));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn retry_after_parses_seconds_and_rejects_junk() {
        let mut h = HeaderMap::new();
        h.insert("retry-after", "1.5".parse().unwrap());
        assert_eq!(retry_after(&h), Some(Duration::from_millis(1500)));
        h.insert("retry-after", "soon".parse().unwrap());
        assert_eq!(retry_after(&h), None);
    }
}
