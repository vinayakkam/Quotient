//! Shop databases on Turso (P2/T33). When `TURSO_API_TOKEN` and `TURSO_ORG` are set, a
//! new shop gets its own Turso database through the Platform API instead of a local file:
//!
//! POST https://api.turso.tech/v1/organizations/{org}/databases
//!      {"name": "quotient-shop-{id}", "group": TURSO_GROUP}
//!
//! and the shop's `db_url` becomes `libsql://<Hostname>`. One group token in
//! `TURSO_AUTH_TOKEN` opens every database in the group (quotient_core::db reads it).
//! The accounts database moves to Turso by setting `ACCOUNTS_DATABASE_URL` to its
//! `libsql://` URL.

use std::time::Duration;

use serde_json::{Value, json};

#[derive(Clone)]
pub struct Turso {
    api: String,
    org: String,
    token: String,
    group: String,
    prefix: String,
    http: reqwest::Client,
}

impl Turso {
    /// From `TURSO_API_TOKEN` and `TURSO_ORG` (both needed), `TURSO_GROUP` (default
    /// `default`) and `TURSO_DB_PREFIX` (default `quotient-shop-`, so several servers
    /// can share one organisation without clashing).
    pub fn from_env() -> Option<Turso> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        Some(Turso::new(
            "https://api.turso.tech",
            &var("TURSO_ORG")?,
            &var("TURSO_API_TOKEN")?,
            &var("TURSO_GROUP").unwrap_or_else(|| "default".into()),
            &var("TURSO_DB_PREFIX").unwrap_or_else(|| "quotient-shop-".into()),
        ))
    }

    pub fn new(api: &str, org: &str, token: &str, group: &str, prefix: &str) -> Turso {
        Turso {
            api: api.trim_end_matches('/').to_owned(),
            org: org.to_owned(),
            token: token.to_owned(),
            group: group.to_owned(),
            prefix: prefix.to_owned(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .expect("HTTP client"),
        }
    }

    pub fn db_name(&self, shop_id: i64) -> String {
        format!("{}{shop_id}", self.prefix)
    }

    fn url(&self, rest: &str) -> String {
        format!("{}/v1/organizations/{}/databases{rest}", self.api, self.org)
    }

    /// Create the shop's database and return its `libsql://` URL.
    pub async fn create(&self, shop_id: i64) -> Result<String, String> {
        let name = self.db_name(shop_id);
        let res = self
            .http
            .post(self.url(""))
            .bearer_auth(&self.token)
            .json(&json!({ "name": name, "group": self.group }))
            .send()
            .await
            .map_err(|e| format!("Turso: {e}"))?;
        let status = res.status();
        let body: Value = res.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let why = body["error"].as_str().unwrap_or("no reason given");
            return Err(format!("Turso refused database {name} ({status}): {why}"));
        }
        let host = match body.pointer("/database/Hostname").and_then(Value::as_str) {
            Some(h) => h.to_owned(),
            // Not in every reply: read the database back.
            None => self.hostname(&name).await?,
        };
        Ok(format!("libsql://{host}"))
    }

    async fn hostname(&self, name: &str) -> Result<String, String> {
        let res = self
            .http
            .get(self.url(&format!("/{name}")))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| format!("Turso: {e}"))?;
        let body: Value = res.json().await.map_err(|e| format!("Turso: {e}"))?;
        body.pointer("/database/Hostname")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("Turso gave no hostname for {name}"))
    }

    /// Remove a database made for a sign-up that then failed.
    pub async fn delete(&self, shop_id: i64) -> Result<(), String> {
        let name = self.db_name(shop_id);
        let res = self
            .http
            .delete(self.url(&format!("/{name}")))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| format!("Turso: {e}"))?;
        if res.status().is_success() || res.status() == reqwest::StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(format!("Turso did not delete {name}: {}", res.status()))
        }
    }
}

/// A fake Platform API for tests: records requests, answers create with a hostname
/// (or `fail` with a 409), get with a hostname, delete with 200.
#[cfg(test)]
pub mod fake {
    use std::sync::{Arc, Mutex};

    use axum::{
        Json, Router,
        extract::Path,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use serde_json::{Value, json};

    pub type Log = Arc<Mutex<Vec<String>>>;

    pub async fn start(fail: bool, with_hostname: bool) -> (String, Log) {
        let log: Log = Arc::default();
        let (l1, l2, l3) = (log.clone(), log.clone(), log.clone());
        let app = Router::new()
            .route(
                "/v1/organizations/{org}/databases",
                post(move |Path(org): Path<String>, h: HeaderMap, Json(b): Json<Value>| async move {
                    l1.lock().unwrap().push(format!(
                        "create {org} {} {} {}",
                        b["name"].as_str().unwrap_or(""),
                        b["group"].as_str().unwrap_or(""),
                        h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("")
                    ));
                    if fail {
                        return (StatusCode::CONFLICT, Json(json!({ "error": "database already exists" })));
                    }
                    let name = b["name"].as_str().unwrap_or("").to_owned();
                    let db = if with_hostname {
                        json!({ "DbId": "x", "Name": name, "Hostname": format!("{name}-{org}.turso.io") })
                    } else {
                        json!({ "DbId": "x", "Name": name })
                    };
                    (StatusCode::OK, Json(json!({ "database": db })))
                }),
            )
            .route(
                "/v1/organizations/{org}/databases/{name}",
                get(move |Path((org, name)): Path<(String, String)>| async move {
                    l2.lock().unwrap().push(format!("get {name}"));
                    Json(json!({ "database": { "Name": name, "Hostname": format!("{name}-{org}.turso.io") } }))
                })
                .delete(move |Path((_, name)): Path<(String, String)>| async move {
                    l3.lock().unwrap().push(format!("delete {name}"));
                    Json(json!({ "database": name }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_reads_the_hostname_or_fetches_it() {
        let (api, log) = fake::start(false, true).await;
        let t = Turso::new(&api, "acme", "tok", "shops", "q-shop-");
        assert_eq!(t.create(7).await.unwrap(), "libsql://q-shop-7-acme.turso.io");
        assert_eq!(log.lock().unwrap()[0], "create acme q-shop-7 shops Bearer tok");

        let (api, log) = fake::start(false, false).await;
        let t = Turso::new(&api, "acme", "tok", "shops", "q-shop-");
        assert_eq!(t.create(8).await.unwrap(), "libsql://q-shop-8-acme.turso.io");
        assert_eq!(log.lock().unwrap()[1], "get q-shop-8");

        t.delete(8).await.unwrap();
        assert_eq!(log.lock().unwrap()[2], "delete q-shop-8");
    }

    #[tokio::test]
    async fn a_refusal_is_an_error_with_the_reason() {
        let (api, _) = fake::start(true, true).await;
        let err = Turso::new(&api, "acme", "tok", "default", "quotient-shop-").create(1).await.unwrap_err();
        assert!(err.contains("quotient-shop-1") && err.contains("already exists"), "{err}");
    }
}
