//! Many shops on one server.
//!
//! Every shop keeps its own database with the normal schema; an accounts database holds
//! shops, owners and sessions (quotient_core::accounts). This layer sits in front of the
//! normal API: it works out which shop a request belongs to, then hands the request to
//! that shop's router (built once per shop and cached). Business handlers are unchanged.
//!
//! POST /api/auth/signup  {shop_name, email, password, demo?}  new shop + owner, logged in
//! POST /api/auth/login   {email, password}
//! POST /api/auth/logout
//! GET  /api/auth/me      {user_id, email, shop_id, shop_name}
//!
//! Customers sign in with their phone and pick a shop from the portal:
//! POST /api/shopper/signup  {name, phone, password}   customer account, logged in
//! POST /api/shopper/login   {phone, password}
//! POST /api/shopper/logout
//! GET  /api/shopper/me      {id, phone, name}
//! GET  /api/portal/shops            every shop: {id, name, type, address, has_logo}
//! GET  /api/portal/shops/{id}/logo  the shop's logo (public)
//! POST /api/portal/shops/{id}/chat  {path}: the customer's chat link at that shop
//!
//! How a request finds its shop:
//! - /api/c/s{id}-{token}/...       customer chat links (no login; the token is checked)
//! - /api/s/{id}/whatsapp/...        WhatsApp webhooks (each checks its provider's signature)
//! - every other /api/... route      the signed-in owner's shop (session cookie)

use std::{collections::HashMap, net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    body::Body,
    extract::{ConnectInfo, Request, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use quotient_agent::Client;
use quotient_core::{
    SqlitePool,
    accounts::{self, AccountError},
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::RwLock;
use tower::ServiceExt;

use crate::ApiError;
use crate::access::{Authenticated, PublicPath, ShopTag, is_direct_local};
use crate::limit::RateLimit;

pub const COOKIE: &str = "quotient_session";
/// Customer login (separate from the owner's: neither cookie works as the other).
pub const SHOPPER_COOKIE: &str = "quotient_shopper";

#[derive(Clone)]
pub struct Tenants {
    pub accounts: SqlitePool,
    /// Database URL for a new shop; `{id}` becomes the shop id.
    shop_db_template: String,
    llm: Option<Client>,
    shops: Arc<RwLock<HashMap<i64, (SqlitePool, Router)>>>,
    login_limit: Arc<RateLimit>,
    /// Customer sign-ups, all together: cheap, and a demo crowd may sign up at once.
    shopper_signup_limit: Arc<RateLimit>,
    /// New shops get a Turso database instead of a file from the template.
    turso: Option<crate::turso::Turso>,
}

impl From<AccountError> for ApiError {
    fn from(e: AccountError) -> Self {
        let code = match &e {
            AccountError::BadEmail | AccountError::WeakPassword | AccountError::NoShopName => StatusCode::BAD_REQUEST,
            AccountError::EmailTaken => StatusCode::CONFLICT,
            AccountError::BadLogin | AccountError::BadShopperLogin => StatusCode::UNAUTHORIZED,
            AccountError::BadPhone | AccountError::NoName => StatusCode::BAD_REQUEST,
            AccountError::PhoneTaken => StatusCode::CONFLICT,
            AccountError::Hash => StatusCode::INTERNAL_SERVER_ERROR,
            AccountError::Db(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        match e {
            AccountError::Db(db) => db.into(),
            other => ApiError(code, other.to_string()),
        }
    }
}

impl Tenants {
    /// `legacy_db_url`: a shop database from before accounts. It is registered as the first
    /// shop (without an owner) so the first owner who signs up on this machine keeps its data.
    pub(crate) async fn new(
        accounts: SqlitePool,
        shop_db_template: String,
        legacy_db_url: Option<&str>,
        llm: Option<Client>,
    ) -> Result<Self, ApiError> {
        if let Some(url) = legacy_db_url
            && accounts::shops(&accounts).await?.is_empty()
        {
            let db = quotient_core::connect(url).await?;
            let name = quotient_core::settings::shop(&db).await?.name;
            accounts::add_shop(&accounts, &name, url).await?;
            tracing::info!("registered the existing database {url} as shop 1, waiting for its owner to sign up");
        }
        Ok(Tenants {
            accounts,
            shop_db_template,
            llm,
            shops: Arc::default(),
            login_limit: Arc::new(RateLimit::new(10)),
            shopper_signup_limit: Arc::new(RateLimit::new(60)),
            turso: None,
        })
    }

    /// Create each new shop's database on Turso (see turso.rs).
    pub(crate) fn with_turso(mut self, turso: Option<crate::turso::Turso>) -> Self {
        if let Some(t) = &turso {
            tracing::info!("new shops get a Turso database ({})", t.db_name(0).trim_end_matches('0'));
        }
        self.turso = turso;
        self
    }

    /// The shop's database and router, opened on first use.
    pub(crate) async fn shop(&self, id: i64) -> Result<(SqlitePool, Router), ApiError> {
        if let Some(hit) = self.shops.read().await.get(&id) {
            return Ok(hit.clone());
        }
        let shop = accounts::shop(&self.accounts, id)
            .await?
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "shop not found".into()))?;
        let db = quotient_core::connect(&shop.db_url).await?;
        let router = crate::shop_router(db.clone(), self.llm.clone());
        let mut shops = self.shops.write().await;
        let entry = shops.entry(id).or_insert((db, router));
        Ok(entry.clone())
    }

    /// Every shop's database, for background work (follow-up reminders).
    pub async fn all_dbs(&self) -> Vec<SqlitePool> {
        let mut out = Vec::new();
        for s in accounts::shops(&self.accounts).await.unwrap_or_default() {
            match self.shop(s.id).await {
                Ok((db, _)) => out.push(db),
                Err(e) => tracing::warn!("shop {}: {}", s.id, e.1),
            }
        }
        out
    }
}

pub fn app(t: Tenants) -> Router {
    Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route("/api/cron/followups", get(cron_followups))
        .route("/api/auth/signup", post(signup))
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
        .route("/api/shopper/signup", post(shopper_signup))
        .route("/api/shopper/login", post(shopper_login))
        .route("/api/shopper/logout", post(shopper_logout))
        .route("/api/shopper/me", get(shopper_me))
        .route("/api/portal/shops", get(portal_shops))
        .route("/api/portal/shops/{id}/logo", get(portal_logo))
        .route("/api/portal/shops/{id}/chat", post(portal_chat))
        .fallback(dispatch)
        .with_state(t)
}

fn cookie_named(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| kv.trim().strip_prefix(&format!("{name}=")).map(str::to_owned))
}

fn cookie_value(headers: &HeaderMap) -> Option<String> {
    cookie_named(headers, COOKIE)
}

/// HttpOnly, SameSite=Lax (no cross-site POSTs carry it), Secure over HTTPS.
fn named_cookie(headers: &HeaderMap, name: &str, token: &str, max_age: i64) -> HeaderValue {
    let https = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https");
    let secure = if https { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}"))
        .expect("cookie is ASCII")
}

fn session_cookie(headers: &HeaderMap, token: &str, max_age: i64) -> HeaderValue {
    named_cookie(headers, COOKIE, token, max_age)
}

fn json_error(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

#[derive(Deserialize)]
struct Signup {
    shop_name: String,
    email: String,
    password: String,
    /// Shop address for quotes and invoices.
    #[serde(default)]
    address: Option<String>,
    /// Shop GSTIN; optional for shops not registered for GST.
    #[serde(default)]
    gstin: Option<String>,
    /// demo::SHOP_TYPES key; picks the demo catalogue.
    #[serde(default)]
    shop_type: Option<String>,
    /// Start with the demo catalogue and customers.
    #[serde(default)]
    demo: bool,
}

async fn signup(
    State(t): State<Tenants>,
    peer: Result<ConnectInfo<SocketAddr>, axum::extract::rejection::ExtensionRejection>,
    headers: HeaderMap,
    body: Result<Json<Signup>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    // Check the shop details before creating anything.
    let gstin = match b.gstin.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => Some(quotient_core::gstin::normalize(g).ok_or_else(|| {
            ApiError(StatusCode::BAD_REQUEST, format!("`{g}` is not a valid GSTIN (15 characters, e.g. 27ABCDE1234F1Z0)"))
        })?),
        None => None,
    };
    let shop_type = b.shop_type.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("hardware");
    if !quotient_core::demo::is_shop_type(shop_type) {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("unknown shop type `{shop_type}`")));
    }
    let address = b.address.as_deref().map(str::trim).filter(|a| !a.is_empty());
    // Printed in every quote and invoice header: keep them to a line.
    if b.shop_name.trim().chars().count() > 120 || address.is_some_and(|a| a.chars().count() > 300) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "shop name up to 120 characters, address up to 300".into()));
    }
    if !t.login_limit.allow("signup") {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many sign-ups; wait a minute".into()));
    }
    // Refuse a bad email, a short password or a taken email before creating anything:
    // a refused sign-up must leave no shop, database file or renamed shop behind.
    accounts::check_new_owner(&t.accounts, &b.email, &b.password).await?;
    // The shop database from before accounts goes to the first owner who signs up on the
    // machine running the server; everyone else gets a new, empty shop.
    let local = is_direct_local(peer.ok().map(|ConnectInfo(p)| p), &headers);
    let claim = if local { accounts::unclaimed_shop(&t.accounts).await? } else { None };
    let (mut shop, created) = match claim {
        Some(s) => (s, false),
        None => (accounts::add_shop(&t.accounts, &b.shop_name, &t.shop_db_template).await?, true),
    };
    // On Turso the new shop's database is made now, before its owner exists, so a failure
    // here leaves nothing behind.
    if created && let Some(turso) = &t.turso {
        match turso.create(shop.id).await {
            Ok(url) => {
                accounts::set_shop_db_url(&t.accounts, shop.id, &url).await?;
                shop.db_url = url;
            }
            Err(e) => {
                tracing::error!("shop {}: {e}", shop.id);
                let _ = accounts::remove_shop(&t.accounts, shop.id).await;
                return Err(ApiError(StatusCode::BAD_GATEWAY, "the shop's database could not be created; try again in a minute".into()));
            }
        }
    }
    // The owner first: if this still fails (two sign-ups with one email at once), a new
    // shop is removed again and a claimed one is left as it was.
    let user = match accounts::add_owner(&t.accounts, shop.id, &b.email, &b.password).await {
        Ok(user) => user,
        Err(e) => {
            if created && let Err(rm) = accounts::remove_shop(&t.accounts, shop.id).await {
                tracing::warn!("sign-up failed and shop {} was not removed: {rm}", shop.id);
            }
            if created && let Some(turso) = &t.turso && let Err(rm) = turso.delete(shop.id).await {
                tracing::warn!("sign-up failed and its Turso database was not removed: {rm}");
            }
            return Err(e.into());
        }
    };
    if created {
        if let Some(dir) = shop.db_url.strip_prefix("sqlite://").and_then(|p| std::path::Path::new(p).parent()) {
            let _ = std::fs::create_dir_all(dir);
        }
        let db = connect_new(&shop.db_url).await?;
        if b.demo {
            quotient_core::demo::seed_for(&db, shop_type).await?;
        }
    } else {
        accounts::rename_shop(&t.accounts, shop.id, &b.shop_name).await?;
    }
    // Shop details go into the shop's own settings (also for a claimed existing shop).
    {
        use quotient_core::settings::{self, SHOP_ADDRESS, SHOP_GSTIN, SHOP_NAME, SHOP_TYPE};
        let db = quotient_core::connect(&shop.db_url).await?;
        settings::set_setting(&db, SHOP_NAME, Some(b.shop_name.trim())).await?;
        settings::set_setting(&db, SHOP_TYPE, Some(shop_type)).await?;
        if let Some(a) = address {
            settings::set_setting(&db, SHOP_ADDRESS, Some(a)).await?;
        }
        if let Some(g) = &gstin {
            settings::set_setting(&db, SHOP_GSTIN, Some(g)).await?;
        }
    }
    let token = accounts::new_session(&t.accounts, user).await?;
    let me = accounts::session(&t.accounts, &token).await?;
    let mut res = (StatusCode::CREATED, Json(json!(me))).into_response();
    res.headers_mut().insert(header::SET_COOKIE, session_cookie(&headers, &token, accounts::SESSION_DAYS * 86_400));
    // One role per device: signing in as the owner ends a customer session here.
    res.headers_mut().append(header::SET_COOKIE, named_cookie(&headers, SHOPPER_COOKIE, "", 0));
    Ok(res)
}

/// Open a shop database that may have only just been made: a new Turso database can
/// take a few seconds to answer.
async fn connect_new(url: &str) -> Result<SqlitePool, quotient_core::DbError> {
    let mut wait = std::time::Duration::from_millis(500);
    for _ in 0..5 {
        match quotient_core::connect(url).await {
            Ok(db) => return Ok(db),
            Err(e) if url.starts_with("libsql://") => {
                tracing::info!("new shop database not ready yet: {e}");
                tokio::time::sleep(wait).await;
                wait *= 2;
            }
            Err(e) => return Err(e),
        }
    }
    quotient_core::connect(url).await
}

#[derive(Deserialize)]
struct Login {
    email: String,
    password: String,
}

async fn login(
    State(t): State<Tenants>,
    headers: HeaderMap,
    body: Result<Json<Login>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    // Per email, so guessing one owner's password is slow without locking others out.
    if !t.login_limit.allow(&format!("login:{}", b.email.trim().to_ascii_lowercase())) {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many attempts; wait a minute".into()));
    }
    let user = accounts::verify_login(&t.accounts, &b.email, &b.password).await?;
    let token = accounts::new_session(&t.accounts, user).await?;
    let me = accounts::session(&t.accounts, &token).await?;
    let mut res = Json(json!(me)).into_response();
    res.headers_mut().insert(header::SET_COOKIE, session_cookie(&headers, &token, accounts::SESSION_DAYS * 86_400));
    // One role per device: signing in as the owner ends a customer session here.
    res.headers_mut().append(header::SET_COOKIE, named_cookie(&headers, SHOPPER_COOKIE, "", 0));
    Ok(res)
}

async fn logout(State(t): State<Tenants>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(token) = cookie_value(&headers) {
        accounts::end_session(&t.accounts, &token).await?;
    }
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert(header::SET_COOKIE, session_cookie(&headers, "", 0));
    Ok(res)
}

async fn me(State(t): State<Tenants>, headers: HeaderMap) -> Result<Response, ApiError> {
    match signed_in(&t, &headers).await? {
        Some(me) => Ok(Json(json!(me)).into_response()),
        None => Ok(json_error(StatusCode::UNAUTHORIZED, "login required")),
    }
}

async fn signed_in(t: &Tenants, headers: &HeaderMap) -> Result<Option<accounts::Me>, ApiError> {
    match cookie_value(headers) {
        Some(token) => Ok(accounts::session(&t.accounts, &token).await?),
        None => Ok(None),
    }
}

// ---- Customers: phone login and the shop portal ----

#[derive(Deserialize)]
struct ShopperSignup {
    name: String,
    phone: String,
    password: String,
}

#[derive(Deserialize)]
struct ShopperLogin {
    phone: String,
    password: String,
}

fn with_shopper_cookie(headers: &HeaderMap, mut res: Response, token: &str, max_age: i64) -> Response {
    res.headers_mut().insert(header::SET_COOKIE, named_cookie(headers, SHOPPER_COOKIE, token, max_age));
    // One role per device: signing in as a customer ends the owner's session here.
    if max_age > 0 {
        res.headers_mut().append(header::SET_COOKIE, session_cookie(headers, "", 0));
    }
    res
}

async fn shopper_signup(
    State(t): State<Tenants>,
    headers: HeaderMap,
    body: Result<Json<ShopperSignup>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    if !t.shopper_signup_limit.allow("shopper-signup") {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many sign-ups; wait a minute".into()));
    }
    let shopper = accounts::add_shopper(&t.accounts, &b.phone, &b.name, &b.password).await?;
    let token = accounts::new_shopper_session(&t.accounts, shopper.id).await?;
    let res = (StatusCode::CREATED, Json(json!(shopper))).into_response();
    Ok(with_shopper_cookie(&headers, res, &token, accounts::SESSION_DAYS * 86_400))
}

async fn shopper_login(
    State(t): State<Tenants>,
    headers: HeaderMap,
    body: Result<Json<ShopperLogin>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(b) = body.map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))?;
    // Per phone, so guessing one customer's password is slow without locking others out.
    let key = quotient_core::customer::normalize_phone(&b.phone).unwrap_or_else(|| b.phone.trim().to_owned());
    if !t.login_limit.allow(&format!("shopper-login:{key}")) {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many attempts; wait a minute".into()));
    }
    let id = accounts::verify_shopper(&t.accounts, &b.phone, &b.password).await?;
    let token = accounts::new_shopper_session(&t.accounts, id).await?;
    let me = accounts::shopper_session(&t.accounts, &token).await?;
    Ok(with_shopper_cookie(&headers, Json(json!(me)).into_response(), &token, accounts::SESSION_DAYS * 86_400))
}

async fn shopper_logout(State(t): State<Tenants>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(token) = cookie_named(&headers, SHOPPER_COOKIE) {
        accounts::end_shopper_session(&t.accounts, &token).await?;
    }
    Ok(with_shopper_cookie(&headers, StatusCode::NO_CONTENT.into_response(), "", 0))
}

async fn shopper(t: &Tenants, headers: &HeaderMap) -> Result<Option<accounts::Shopper>, ApiError> {
    match cookie_named(headers, SHOPPER_COOKIE) {
        Some(token) => Ok(accounts::shopper_session(&t.accounts, &token).await?),
        None => Ok(None),
    }
}

const SHOPPER_REQUIRED: &str = "customer login required";

async fn shopper_me(State(t): State<Tenants>, headers: HeaderMap) -> Result<Response, ApiError> {
    Ok(match shopper(&t, &headers).await? {
        Some(s) => Json(json!(s)).into_response(),
        None => json_error(StatusCode::UNAUTHORIZED, SHOPPER_REQUIRED),
    })
}

/// Every shop, for the signed-in customer to choose from.
async fn portal_shops(State(t): State<Tenants>, headers: HeaderMap) -> Result<Response, ApiError> {
    if shopper(&t, &headers).await?.is_none() {
        return Ok(json_error(StatusCode::UNAUTHORIZED, SHOPPER_REQUIRED));
    }
    let mut out = Vec::new();
    for s in accounts::shops(&t.accounts).await? {
        let Ok((db, _)) = t.shop(s.id).await else { continue };
        let kind = quotient_core::settings::lookup(&db, quotient_core::settings::SHOP_TYPE, "SHOP_TYPE")
            .await?
            .map(|(v, _)| v);
        let address = quotient_core::settings::lookup(&db, quotient_core::settings::SHOP_ADDRESS, "SHOP_ADDRESS")
            .await?
            .map(|(v, _)| v);
        let has_logo = quotient_core::logo::version(&db).await?.is_some();
        out.push(json!({
            "id": s.id,
            "name": s.name,
            "type": kind.as_deref().map(quotient_core::demo::label),
            "address": address,
            "has_logo": has_logo,
        }));
    }
    Ok(Json(json!(out)).into_response())
}

/// A shop's logo for the portal; public like the shop's name.
async fn portal_logo(State(t): State<Tenants>, axum::extract::Path(id): axum::extract::Path<i64>) -> Response {
    let Ok((db, _)) = t.shop(id).await else {
        return json_error(StatusCode::NOT_FOUND, "no logo");
    };
    match quotient_core::logo::get(&db).await {
        Ok(Some(img)) => (
            [
                (header::CONTENT_TYPE, img.content_type),
                (header::CACHE_CONTROL, "private, no-cache"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            img.bytes,
        )
            .into_response(),
        _ => json_error(StatusCode::NOT_FOUND, "no logo"),
    }
}

/// The signed-in customer's chat link at shop `id`, on the shop's customer record for
/// this portal account (made on first use).
async fn portal_chat(
    State(t): State<Tenants>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Result<Response, ApiError> {
    let Some(me) = shopper(&t, &headers).await? else {
        return Ok(json_error(StatusCode::UNAUTHORIZED, SHOPPER_REQUIRED));
    };
    if accounts::shop(&t.accounts, id).await?.is_none() {
        return Err(ApiError(StatusCode::NOT_FOUND, "shop not found".into()));
    }
    let (db, _) = t.shop(id).await?;
    // The portal account's own record at this shop, never one found by phone (see
    // customer::portal_customer).
    let customer = quotient_core::customer::portal_customer(&db, me.id, &me.name).await?;
    let token = quotient_core::customer::link_or_new(&db, customer)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "customer not found".into()))?;
    let public = ShopTag(id).link_token(&token);
    Ok(Json(json!({ "path": format!("/chat.html?c={public}&from=portal") })).into_response())
}

/// `/api/c/s3-abc.../rest` -> (3, "/api/c/abc.../rest").
fn customer_route(path: &str) -> Option<(i64, String)> {
    let rest = path.strip_prefix("/api/c/s")?;
    let (id, after) = rest.split_once('-')?;
    let id: i64 = id.parse().ok()?;
    Some((id, format!("/api/c/{after}")))
}

/// `/api/s/3/whatsapp/meta` -> (3, "/api/whatsapp/meta"). Only the webhook routes.
fn webhook_route(path: &str) -> Option<(i64, String)> {
    let rest = path.strip_prefix("/api/s/")?;
    let (id, after) = rest.split_once('/')?;
    let id: i64 = id.parse().ok()?;
    let inner = format!("/{after}");
    matches!(inner.as_str(), "/whatsapp/webhook" | "/whatsapp/meta").then(|| (id, format!("/api{inner}")))
}

fn with_path(uri: &Uri, path: &str) -> Uri {
    let pq = match uri.query() {
        Some(q) => format!("{path}?{q}"),
        None => path.to_owned(),
    };
    pq.parse().expect("path from a valid URI")
}

async fn dispatch(State(t): State<Tenants>, mut req: Request) -> Response {
    let path = req.uri().path().to_owned();
    if !path.starts_with("/api/") {
        return json_error(StatusCode::NOT_FOUND, "not found");
    }
    let shop_id = if let Some((id, inner)) = customer_route(&path) {
        *req.uri_mut() = with_path(req.uri(), &inner);
        id
    } else if let Some((id, inner)) = webhook_route(&path) {
        req.extensions_mut().insert(PublicPath(path.clone()));
        *req.uri_mut() = with_path(req.uri(), &inner);
        id
    } else if path.starts_with("/api/c/") || matches!(path.as_str(), "/api/whatsapp/webhook" | "/api/whatsapp/meta") {
        // Old single-shop links and webhook URLs: say clearly they are not valid here.
        // The owner's own WhatsApp routes (status, test) go on to the signed-in shop.
        return json_error(StatusCode::NOT_FOUND, "link not found or turned off");
    } else {
        match signed_in(&t, req.headers()).await {
            Ok(Some(me)) => {
                req.extensions_mut().insert(Authenticated);
                me.shop_id
            }
            Ok(None) => return json_error(StatusCode::UNAUTHORIZED, "login required"),
            Err(e) => return e.into_response(),
        }
    };
    req.extensions_mut().insert(ShopTag(shop_id));
    let router = match t.shop(shop_id).await {
        Ok((db, r)) => {
            followups_if_due(shop_id, &db).await;
            r
        }
        // Same answer as a wrong token: a public link must not reveal which shops exist.
        Err(_) => return json_error(StatusCode::NOT_FOUND, "link not found or turned off"),
    };
    match router.oneshot(req.map(Body::new)).await {
        Ok(res) => res,
        Err(never) => match never {},
    }
}

/// On Vercel no timer runs between requests, so any request to a shop also runs its
/// follow-up pass, at most every 30 seconds per shop (per running instance).
async fn followups_if_due(shop_id: i64, db: &SqlitePool) {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST: Mutex<Option<HashMap<i64, Instant>>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let map = last.get_or_insert_with(HashMap::new);
        if map.get(&shop_id).is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
            return;
        }
        map.insert(shop_id, Instant::now());
    }
    let delay = crate::scheduler::Config::from_env().delay_minutes;
    if let Err(e) = crate::scheduler::run_once(db, delay).await {
        tracing::warn!("follow-up pass for shop {shop_id} failed: {e}");
    }
}

/// One follow-up pass over every shop, for Vercel Cron: on Vercel no timer runs
/// between requests. Needs `Authorization: Bearer $CRON_SECRET`, which Vercel sends
/// itself when CRON_SECRET is set; without CRON_SECRET the route does not exist.
async fn cron_followups(State(t): State<Tenants>, headers: HeaderMap) -> Response {
    let Some(secret) = std::env::var("CRON_SECRET").ok().filter(|s| s.len() >= 16) else {
        return json_error(StatusCode::NOT_FOUND, "not found");
    };
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !crate::access::same_secret(given, &secret) {
        return json_error(StatusCode::UNAUTHORIZED, "bad cron secret");
    }
    let delay = crate::scheduler::Config::from_env().delay_minutes;
    let (mut shops, mut drafted, mut failed) = (0, 0, 0);
    for db in t.all_dbs().await {
        shops += 1;
        match crate::scheduler::run_once(&db, delay).await {
            Ok(d) => drafted += d.len(),
            Err(e) => {
                failed += 1;
                tracing::warn!("follow-up pass failed: {e}");
            }
        }
    }
    Json(json!({ "shops": shops, "drafted": drafted, "failed": failed })).into_response()
}

/// Follow-up reminders for every shop, on one timer.
pub async fn run_scheduler(t: Tenants, config: crate::scheduler::Config) {
    tracing::info!("multi-shop follow-up scheduler: every {:?}", config.tick);
    loop {
        for db in t.all_dbs().await {
            if let Err(e) = crate::scheduler::run_once(&db, config.delay_minutes).await {
                tracing::warn!("follow-up pass failed: {e}");
            }
        }
        tokio::time::sleep(config.tick).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::extract::connect_info::MockConnectInfo;
    use serde_json::Value;

    struct Setup {
        app: Router,
        dir: std::path::PathBuf,
    }

    async fn setup(name: &str, legacy: bool) -> Setup {
        let dir = std::env::temp_dir().join(format!("quotient-tenants-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let accounts = accounts::connect(&format!("sqlite://{}/accounts.db", dir.display())).await.unwrap();
        let legacy_url = format!("sqlite://{}/legacy.db", dir.display());
        if legacy {
            let db = quotient_core::connect(&legacy_url).await.unwrap();
            quotient_core::seed(&db).await.unwrap();
        }
        let t = Tenants::new(
            accounts,
            format!("sqlite://{}/shop-{{id}}.db", dir.display()),
            legacy.then_some(legacy_url.as_str()),
            None,
        )
        .await
        .unwrap_or_else(|e| panic!("{}", e.1));
        Setup { app: app(t), dir }
    }

    async fn call(app: &Router, peer: &str, method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, format!("{COOKIE}={c}"));
        }
        let app = app.clone().layer(MockConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        let res = app.oneshot(req.body(body.map_or(Body::empty(), |b| Body::from(b.to_string()))).unwrap()).await.unwrap();
        let status = res.status();
        let set = res.headers().get(header::SET_COOKIE).map(|v| v.to_str().unwrap().to_owned());
        let token = set.and_then(|c| c.split(';').next().unwrap().strip_prefix(&format!("{COOKIE}=")).map(str::to_owned));
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), token)
    }

    const REMOTE: &str = "203.0.113.9:5000";
    const LOCAL: &str = "127.0.0.1:5000";

    fn signup_body(shop: &str, email: &str, demo: bool) -> Option<Value> {
        Some(json!({ "shop_name": shop, "email": email, "password": "long enough pw", "demo": demo }))
    }

    #[tokio::test]
    async fn shops_are_separate_and_login_is_required() {
        let s = setup("separate", false).await;
        let (st, _, _) = call(&s.app, REMOTE, "GET", "/api/orders", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        let (st, me_a, a) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Shop A", "a@a.in", true)).await;
        assert_eq!(st, StatusCode::CREATED, "{me_a}");
        let a = a.unwrap();
        let (_, _, b) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Shop B", "b@b.in", false)).await;
        let b = b.unwrap();
        assert!(s.dir.join("shop-1.db").exists() && s.dir.join("shop-2.db").exists());

        let (st, list_a, _) = call(&s.app, REMOTE, "GET", "/api/customers", Some(&a), None).await;
        assert_eq!((st, list_a.as_array().unwrap().len()), (StatusCode::OK, 10), "demo data in shop A");
        let (_, list_b, _) = call(&s.app, REMOTE, "GET", "/api/customers", Some(&b), None).await;
        assert_eq!(list_b.as_array().unwrap().len(), 0, "shop B sees none of shop A's customers");

        // The settings page's WhatsApp card: the owner's status route reaches the shop;
        // only the old single-shop webhook URLs are refused.
        let (st, wa, _) = call(&s.app, REMOTE, "GET", "/api/whatsapp/status", Some(&b), None).await;
        assert_eq!((st, wa["configured"].clone()), (StatusCode::OK, json!(false)), "{wa}");
        let (st, _, _) = call(&s.app, REMOTE, "GET", "/api/whatsapp/status", None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/whatsapp/webhook", None, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Settings work for the signed-in owner even though the request is not local.
        let (st, set, _) = call(&s.app, REMOTE, "GET", "/api/settings", Some(&b), None).await;
        assert_eq!((st, set["shop_name"]["value"].clone()), (StatusCode::OK, json!("Shop B")));

        // Address, GSTIN and shop type at sign-up land in that shop's settings; a bad GSTIN creates nothing.
        let bad = json!({ "shop_name": "C", "email": "c@c.in", "password": "long enough pw", "gstin": "27ABCDE1234F1Z1" });
        let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let good = json!({ "shop_name": "Kirana C", "email": "c@c.in", "password": "long enough pw", "gstin": "27abcde1234f1z0",
            "address": "MG Road, Mangalore", "shop_type": "grocery", "demo": true });
        let (st, _, c) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, Some(good)).await;
        assert_eq!(st, StatusCode::CREATED);
        let c = c.unwrap();
        let (_, set, _) = call(&s.app, REMOTE, "GET", "/api/settings", Some(&c), None).await;
        assert_eq!(set["shop_gstin"]["value"], "27ABCDE1234F1Z0");
        assert_eq!(set["shop_address"]["value"], "MG Road, Mangalore");
        assert_eq!(set["shop_type"]["value"], "grocery");
        let (_, prods, _) = call(&s.app, REMOTE, "GET", "/api/products", Some(&c), None).await;
        assert_eq!(prods.as_array().unwrap().len(), 12, "grocery demo catalogue");

        let (st, me, _) = call(&s.app, REMOTE, "GET", "/api/auth/me", Some(&a), None).await;
        assert_eq!((st, me["shop_name"].clone()), (StatusCode::OK, json!("Shop A")));
        let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/logout", Some(&a), None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (st, _, _) = call(&s.app, REMOTE, "GET", "/api/customers", Some(&a), None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "logged out");

        let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/login", None, Some(json!({ "email": "a@a.in", "password": "nope nope" }))).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _, again) = call(&s.app, REMOTE, "POST", "/api/auth/login", None, Some(json!({ "email": "A@A.in", "password": "long enough pw" }))).await;
        assert_eq!(st, StatusCode::OK);
        assert!(again.is_some());
        let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Again", "a@a.in", false)).await;
        assert_eq!(st, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn customer_links_reach_only_their_shop() {
        let s = setup("links", false).await;
        let (_, _, a) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Shop A", "a@a.in", true)).await;
        let a = a.unwrap();
        let (_, _, b) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Shop B", "b@b.in", true)).await;
        let b = b.unwrap();
        let (st, link, _) = call(&s.app, REMOTE, "POST", "/api/customers/1/link", Some(&a), None).await;
        assert_eq!(st, StatusCode::OK);
        let token = link["token"].as_str().unwrap().to_owned();
        assert!(token.starts_with("s1-") && link["path"] == format!("/chat.html?c={token}"));

        let (st, chat, _) = call(&s.app, REMOTE, "GET", &format!("/api/c/{token}"), None, None).await;
        assert_eq!((st, chat["shop"]["name"].clone()), (StatusCode::OK, json!("Shop A")));
        // The same secret under another shop's prefix finds nothing.
        let forged = token.replacen("s1-", "s2-", 1);
        let (st, _, _) = call(&s.app, REMOTE, "GET", &format!("/api/c/{forged}"), None, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, _, _) = call(&s.app, REMOTE, "GET", "/api/c/s99-abc", None, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (st, _, _) = call(&s.app, REMOTE, "GET", &format!("/api/c/{}", &token[3..]), None, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "a token without its shop");
        let _ = b;
    }

    #[tokio::test]
    async fn first_local_signup_keeps_the_existing_database() {
        let s = setup("legacy", true).await;
        // A remote sign-up never takes over the existing data.
        let (_, _, r) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Stranger", "x@x.in", false)).await;
        let (_, list, _) = call(&s.app, REMOTE, "GET", "/api/customers", Some(&r.unwrap()), None).await;
        assert_eq!(list.as_array().unwrap().len(), 0);
        // The owner on the laptop gets it, renamed.
        let (st, me, l) = call(&s.app, LOCAL, "POST", "/api/auth/signup", None, signup_body("Patil Hardware", "owner@patil.in", false)).await;
        assert_eq!((st, me["shop_id"].clone()), (StatusCode::CREATED, json!(1)));
        let (_, list, _) = call(&s.app, LOCAL, "GET", "/api/customers", Some(&l.unwrap()), None).await;
        assert_eq!(list.as_array().unwrap().len(), 10, "existing customers kept");
    }

    #[test]
    fn route_parsing() {
        assert_eq!(customer_route("/api/c/s12-abc/quotes/3/pdf"), Some((12, "/api/c/abc/quotes/3/pdf".into())));
        assert_eq!(customer_route("/api/c/abc"), None);
        assert_eq!(webhook_route("/api/s/4/whatsapp/meta"), Some((4, "/api/whatsapp/meta".into())));
        assert_eq!(webhook_route("/api/s/4/orders"), None, "only webhooks are public");
    }

    #[tokio::test]
    async fn failed_signup_creates_no_shop_and_leaves_the_old_one_alone() {
        let s = setup("signup-fail", true).await;
        let shop_files = |dir: &std::path::Path| {
            std::fs::read_dir(dir).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("shop-")).count()
        };
        // A remote owner signs up: one new shop.
        let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Shop A", "a@a.in", true)).await;
        assert_eq!(st, StatusCode::CREATED);
        let files = shop_files(&s.dir);
        // The same email again, a weak password, a bad email: refused, and no new shop.
        for body in [
            signup_body("Shop B", "a@a.in", true),
            Some(json!({ "shop_name": "Shop C", "email": "c@c.in", "password": "short", "demo": true })),
            Some(json!({ "shop_name": "Shop D", "email": "nope", "password": "long enough pw", "demo": true })),
            Some(json!({ "shop_name": "x".repeat(121), "email": "e@e.in", "password": "long enough pw" })),
            Some(json!({ "shop_name": "Shop F", "email": "f@f.in", "password": "long enough pw", "address": "y".repeat(301) })),
        ] {
            let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, body).await;
            assert!(st.is_client_error(), "{st}");
        }
        assert_eq!(shop_files(&s.dir), files, "no database file for a refused sign-up");

        // A refused local sign-up must not rename or rewrite the shop waiting for its owner.
        let bad = json!({ "shop_name": "Hijacked", "email": "a@a.in", "password": "long enough pw", "address": "Elsewhere" });
        let (st, _, _) = call(&s.app, LOCAL, "POST", "/api/auth/signup", None, Some(bad)).await;
        assert_eq!(st, StatusCode::CONFLICT);
        let (st, _, owner) = call(&s.app, LOCAL, "POST", "/api/auth/signup", None, signup_body("Patil Hardware", "p@p.in", false)).await;
        assert_eq!(st, StatusCode::CREATED);
        let (_, set, _) = call(&s.app, LOCAL, "GET", "/api/settings", owner.as_deref(), None).await;
        assert_eq!(set["shop_name"]["value"], "Patil Hardware");
        assert_ne!(set["shop_address"]["value"], "Elsewhere");
    }

    /// Like `call`, with a raw Cookie header; returns the customer cookie a response sets.
    async fn scall(app: &Router, method: &str, uri: &str, cookie: Option<String>, body: Option<Value>) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let app = app.clone().layer(MockConnectInfo(REMOTE.parse::<SocketAddr>().unwrap()));
        let res = app.oneshot(req.body(body.map_or(Body::empty(), |b| Body::from(b.to_string()))).unwrap()).await.unwrap();
        let status = res.status();
        let token = res
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|c| c.split(';').next())
            .and_then(|kv| kv.strip_prefix(&format!("{SHOPPER_COOKIE}=")))
            .map(str::to_owned);
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), token)
    }

    #[tokio::test]
    async fn customer_portal_login_shops_and_chat_links() {
        let s = setup("portal", false).await;
        let (st, _, owner) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, Some(json!({
            "shop_name": "Patil Hardware", "email": "o@o.in", "password": "long enough pw", "demo": true, "shop_type": "hardware",
        }))).await;
        assert_eq!(st, StatusCode::CREATED);
        let owner = format!("{COOKIE}={}", owner.unwrap());

        // Sign-up: bad phone, short password, then a good one; the same phone again is a 409.
        let body = |phone: &str, pw: &str| Some(json!({ "name": "Asha", "phone": phone, "password": pw }));
        assert_eq!(scall(&s.app, "POST", "/api/shopper/signup", None, body("12", "long enough pw")).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(scall(&s.app, "POST", "/api/shopper/signup", None, body("+919900011122", "short")).await.0, StatusCode::BAD_REQUEST);
        let (st, me, tok) = scall(&s.app, "POST", "/api/shopper/signup", None, body("+91 99000 11122", "long enough pw")).await;
        assert_eq!((st, me["phone"].clone()), (StatusCode::CREATED, json!("+919900011122")));
        let shopper = format!("{SHOPPER_COOKIE}={}", tok.unwrap());
        assert_eq!(scall(&s.app, "POST", "/api/shopper/signup", None, body("+919900011122", "long enough pw")).await.0, StatusCode::CONFLICT);

        // Login: wrong password 401, right one sets a new cookie.
        let login = |pw: &str| Some(json!({ "phone": "+919900011122", "password": pw }));
        assert_eq!(scall(&s.app, "POST", "/api/shopper/login", None, login("wrong password")).await.0, StatusCode::UNAUTHORIZED);
        let (st, _, tok2) = scall(&s.app, "POST", "/api/shopper/login", None, login("long enough pw")).await;
        assert_eq!(st, StatusCode::OK);
        assert!(tok2.is_some());

        // The two logins never stand in for each other.
        assert_eq!(scall(&s.app, "GET", "/api/portal/shops", None, None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(scall(&s.app, "GET", "/api/portal/shops", Some(owner.clone()), None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(scall(&s.app, "GET", "/api/shopper/me", Some(owner.clone()), None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(scall(&s.app, "GET", "/api/orders", Some(shopper.clone()), None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(scall(&s.app, "GET", "/api/auth/me", Some(shopper.clone()), None).await.0, StatusCode::UNAUTHORIZED);

        // The portal lists the shop with its type.
        let (st, shops, _) = scall(&s.app, "GET", "/api/portal/shops", Some(shopper.clone()), None).await;
        assert_eq!(st, StatusCode::OK);
        let shop = shops.as_array().unwrap().iter().find(|x| x["name"] == "Patil Hardware").unwrap().clone();
        let id = shop["id"].as_i64().unwrap();
        assert_eq!(shop["type"], "Hardware and building materials");

        // Chat link: the same one each time, routed to that shop, on the customer's own record.
        let chat = format!("/api/portal/shops/{id}/chat");
        let (st, a, _) = scall(&s.app, "POST", &chat, Some(shopper.clone()), None).await;
        assert_eq!(st, StatusCode::OK);
        let (_, b, _) = scall(&s.app, "POST", &chat, Some(shopper.clone()), None).await;
        assert_eq!(a["path"], b["path"]);
        let path = a["path"].as_str().unwrap();
        let token = path.strip_prefix("/chat.html?c=").unwrap().split('&').next().unwrap();
        assert!(token.starts_with(&format!("s{id}-")));
        let (st, thread, _) = scall(&s.app, "GET", &format!("/api/c/{token}"), None, None).await;
        assert_eq!((st, thread["customer"]["name"].clone()), (StatusCode::OK, json!("Asha")));
        assert_eq!(scall(&s.app, "POST", "/api/portal/shops/999/chat", Some(shopper.clone()), None).await.0, StatusCode::NOT_FOUND);

        // Someone who signs up with an existing customer's phone (Ramesh Patil in the demo
        // data) gets a record of their own, not Ramesh's chats.
        let (st, _, tok) = scall(&s.app, "POST", "/api/shopper/signup", None, Some(json!({
            "name": "Not Ramesh", "phone": "+919820011001", "password": "long enough pw",
        }))).await;
        assert_eq!(st, StatusCode::CREATED);
        let other = format!("{SHOPPER_COOKIE}={}", tok.unwrap());
        let (_, c, _) = scall(&s.app, "POST", &chat, Some(other), None).await;
        let token = c["path"].as_str().unwrap().strip_prefix("/chat.html?c=").unwrap().split('&').next().unwrap().to_owned();
        let (_, thread, _) = scall(&s.app, "GET", &format!("/api/c/{token}"), None, None).await;
        assert_eq!(thread["customer"]["name"], "Not Ramesh");
        assert!(thread["messages"].as_array().unwrap().is_empty());

        // Logout ends the customer session.
        let (st, _, _) = scall(&s.app, "POST", "/api/shopper/logout", Some(shopper.clone()), None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert_eq!(scall(&s.app, "GET", "/api/shopper/me", Some(shopper), None).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn turso_refusal_creates_no_shop() {
        let (api, log) = crate::turso::fake::start(true, true).await;
        let dir = std::env::temp_dir().join(format!("quotient-tenants-turso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let accounts = accounts::connect(&format!("sqlite://{}/accounts.db", dir.display())).await.unwrap();
        let t = Tenants::new(accounts.clone(), format!("sqlite://{}/shop-{{id}}.db", dir.display()), None, None)
            .await
            .unwrap_or_else(|e| panic!("{}", e.1))
            .with_turso(Some(crate::turso::Turso::new(&api, "acme", "tok", "default", "quotient-shop-")));
        let app = app(t);
        let (st, body, cookie) = call(&app, REMOTE, "POST", "/api/auth/signup", None, signup_body("Turso Shop", "t@t.in", true)).await;
        assert_eq!(st, StatusCode::BAD_GATEWAY, "{body}");
        assert!(cookie.is_none());
        assert_eq!(log.lock().unwrap().len(), 1, "one create call");
        assert!(accounts::shops(&accounts).await.unwrap().is_empty(), "the shop row is removed");
        // The email is still free for a retry.
        assert!(accounts::check_new_owner(&accounts, "t@t.in", "long enough pw").await.is_ok());
    }

    #[tokio::test]
    async fn cron_runs_followups_for_every_shop_with_the_secret_only() {
        let s = setup("cron", false).await;
        for (shop, email) in [("Shop A", "a@a.in"), ("Shop B", "b@b.in")] {
            let (st, _, _) = call(&s.app, REMOTE, "POST", "/api/auth/signup", None, signup_body(shop, email, true)).await;
            assert_eq!(st, StatusCode::CREATED);
        }
        let bearer = |v: &str| Some(format!("Bearer {v}"));
        let cron = |auth: Option<String>| {
            let app = s.app.clone().layer(MockConnectInfo(REMOTE.parse::<SocketAddr>().unwrap()));
            async move {
                let mut req = Request::builder().uri("/api/cron/followups");
                if let Some(a) = auth {
                    req = req.header(header::AUTHORIZATION, a);
                }
                let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
                let st = res.status();
                let b = to_bytes(res.into_body(), usize::MAX).await.unwrap();
                (st, serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null))
            }
        };
        // SAFETY: only this test reads CRON_SECRET.
        unsafe { std::env::set_var("CRON_SECRET", "test-cron-secret-123456") };
        assert_eq!(cron(None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(cron(bearer("wrong-secret-0000000000")).await.0, StatusCode::UNAUTHORIZED);
        let (st, body) = cron(bearer("test-cron-secret-123456")).await;
        assert_eq!((st, body["shops"].clone(), body["failed"].clone()), (StatusCode::OK, json!(2), json!(0)));
        unsafe { std::env::remove_var("CRON_SECRET") };
        assert_eq!(cron(bearer("test-cron-secret-123456")).await.0, StatusCode::NOT_FOUND, "off without a secret");
    }

    /// DNS rebinding: a web page whose own name resolves to 127.0.0.1 sends the request
    /// from the owner's browser, so the peer is local but the Host is the page's name.
    /// That sign-up must get a new shop, never the database waiting for its owner.
    #[tokio::test]
    async fn rebinding_signup_cannot_claim_the_existing_shop() {
        let s = setup("rebind", true).await;
        let app = s.app.clone().layer(MockConnectInfo(LOCAL.parse::<SocketAddr>().unwrap()));
        let body = json!({ "shop_name": "Attacker", "email": "x@evil.example", "password": "long enough pw" });
        let req = Request::builder()
            .method("POST")
            .uri("/api/auth/signup")
            .header("content-type", "application/json")
            .header(header::HOST, "evil.example:3000")
            .body(Body::from(body.to_string()))
            .unwrap();
        assert_eq!(app.oneshot(req).await.unwrap().status(), StatusCode::CREATED);
        // The old shop still waits for its owner: a real local sign-up gets its data.
        let (st, _, owner) = call(&s.app, LOCAL, "POST", "/api/auth/signup", None, signup_body("Patil Hardware", "p@p.in", false)).await;
        assert_eq!(st, StatusCode::CREATED);
        let (_, products, _) = call(&s.app, LOCAL, "GET", "/api/products", owner.as_deref(), None).await;
        assert_eq!(products.as_array().unwrap().len(), 30, "the existing catalogue");
    }
}
