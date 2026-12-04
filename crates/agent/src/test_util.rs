//! Test helpers: a local mock of the chat completions endpoint.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{Json, Router, routing::post};
use serde_json::{Value, json};

use crate::Client;

/// Mock API returning scripted responses in order (last one repeats); records every request body.
pub async fn mock_chat(responses: Vec<Value>) -> (Arc<Mutex<Vec<Value>>>, Client) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let app = Router::new().route(
        "/chat/completions",
        post(move |Json(body): Json<Value>| {
            let mut seen = s.lock().unwrap();
            let reply = responses[seen.len().min(responses.len() - 1)].clone();
            seen.push(body);
            async move { Json(reply) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new("k".into(), Duration::from_secs(5))
        .unwrap()
        .with_base_url(url);
    (seen, client)
}

/// A chat completion whose assistant message is plain text.
pub fn answer(text: &str) -> Value {
    json!({ "choices": [{ "message": { "role": "assistant", "content": text } }] })
}
