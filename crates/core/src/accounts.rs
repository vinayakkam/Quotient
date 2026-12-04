//! Accounts for many shops on one Quotient (P1/T38): shops, their owners and login
//! sessions, in a small database of their own. Each shop's business data lives in a
//! separate shop database with the normal schema, so one shop can never read another's.
//!
//! Passwords are hashed with Argon2id. Session tokens are 32 random bytes; only their
//! SHA-256 is stored, so a leaked accounts database does not leak live sessions.

use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use rand_core::RngCore;
use serde::Serialize;
use sha2::{Digest, Sha256};
use crate::db::SqlitePool;

use crate::DbError;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS shops (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    -- Where this shop's own database lives, e.g. sqlite://shops/shop-2.db
    db_url      TEXT NOT NULL UNIQUE,
    created_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS users (
    id             INTEGER PRIMARY KEY,
    shop_id        INTEGER NOT NULL REFERENCES shops(id),
    email          TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash  TEXT NOT NULL,
    created_at     TEXT NOT NULL DEFAULT (datetime('now'))
);
-- Customers who sign in with their phone to reach any shop on this Quotient.
CREATE TABLE IF NOT EXISTS shoppers (
    id             INTEGER PRIMARY KEY,
    phone          TEXT NOT NULL UNIQUE,
    name           TEXT NOT NULL,
    password_hash  TEXT NOT NULL,
    created_at     TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS shopper_sessions (
    token_sha256  TEXT PRIMARY KEY,
    shopper_id    INTEGER NOT NULL REFERENCES shoppers(id) ON DELETE CASCADE,
    created_at    TEXT NOT NULL DEFAULT (datetime('now')),
    expires_at    TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_sha256  TEXT PRIMARY KEY,
    user_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at    TEXT NOT NULL DEFAULT (datetime('now')),
    expires_at    TEXT NOT NULL
);
";

/// How long a login lasts.
pub const SESSION_DAYS: i64 = 30;
pub const MIN_PASSWORD: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("enter a valid email address")]
    BadEmail,
    #[error("the password needs at least 8 characters")]
    WeakPassword,
    #[error("give the shop a name")]
    NoShopName,
    #[error("an account with this email already exists")]
    EmailTaken,
    #[error("wrong email or password")]
    BadLogin,
    #[error("enter a phone number with country code, e.g. +91 98200 11001")]
    BadPhone,
    #[error("an account with this phone number already exists")]
    PhoneTaken,
    #[error("wrong phone number or password")]
    BadShopperLogin,
    #[error("enter your name")]
    NoName,
    #[error("password hashing failed")]
    Hash,
    #[error(transparent)]
    Db(#[from] DbError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Shop {
    pub id: i64,
    pub name: String,
    #[serde(skip)]
    pub db_url: String,
}

/// Who a session belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Me {
    pub user_id: i64,
    pub email: String,
    pub shop_id: i64,
    pub shop_name: String,
}

pub async fn connect(url: &str) -> Result<SqlitePool, DbError> {
    let pool = crate::db::open(url).await?;
    crate::db::raw_sql(SCHEMA).execute(&pool).await?;
    Ok(pool)
}

fn normalize_email(email: &str) -> Result<String, AccountError> {
    let e = email.trim().to_ascii_lowercase();
    let ok = e.len() <= 254
        && e.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.')
        })
        && !e.contains(char::is_whitespace);
    if ok { Ok(e) } else { Err(AccountError::BadEmail) }
}

fn hash_password(password: &str) -> Result<String, AccountError> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(AccountError::WeakPassword);
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| AccountError::Hash)
}

fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// All shops, oldest first.
pub async fn shops(pool: &SqlitePool) -> Result<Vec<Shop>, DbError> {
    crate::db::query_as("SELECT id, name, db_url FROM shops ORDER BY id").fetch_all(pool).await
}

pub async fn shop(pool: &SqlitePool, id: i64) -> Result<Option<Shop>, DbError> {
    crate::db::query_as("SELECT id, name, db_url FROM shops WHERE id = ?").bind(id).fetch_optional(pool).await
}

/// A shop with no owner account yet (the shop database that existed before accounts).
pub async fn unclaimed_shop(pool: &SqlitePool) -> Result<Option<Shop>, DbError> {
    crate::db::query_as(
        "SELECT id, name, db_url FROM shops s WHERE NOT EXISTS (SELECT 1 FROM users u WHERE u.shop_id = s.id)
         ORDER BY id LIMIT 1",
    )
    .fetch_optional(pool)
    .await
}

/// Register a shop database. `db_url` may contain `{id}`, filled with the new shop's id.
pub async fn add_shop(pool: &SqlitePool, name: &str, db_url: &str) -> Result<Shop, AccountError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AccountError::NoShopName);
    }
    let mut tx = pool.begin().await?;
    // A unique placeholder first, then the real URL once the id is known.
    let (id,): (i64,) = crate::db::query_as("INSERT INTO shops (name, db_url) VALUES (?, 'pending:' || hex(randomblob(8))) RETURNING id")
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
    let url = db_url.replace("{id}", &id.to_string());
    crate::db::query("UPDATE shops SET db_url = ? WHERE id = ?").bind(&url).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Shop { id, name: name.to_owned(), db_url: url })
}

/// Create the owner account of a shop.
pub async fn add_owner(pool: &SqlitePool, shop_id: i64, email: &str, password: &str) -> Result<i64, AccountError> {
    let email = normalize_email(email)?;
    let hash = hash_password(password)?;
    let row: Result<(i64,), DbError> =
        crate::db::query_as("INSERT INTO users (shop_id, email, password_hash) VALUES (?, ?, ?) RETURNING id")
            .bind(shop_id)
            .bind(&email)
            .bind(&hash)
            .fetch_one(pool)
            .await;
    match row {
        Ok((id,)) => Ok(id),
        Err(DbError::Database(e)) if e.is_unique_violation() => Err(AccountError::EmailTaken),
        Err(e) => Err(e.into()),
    }
}

/// Check email and password; returns the user id. Same error for an unknown email and a
/// wrong password, and a hash is computed either way, so accounts cannot be probed.
pub async fn verify_login(pool: &SqlitePool, email: &str, password: &str) -> Result<i64, AccountError> {
    let email = email.trim().to_ascii_lowercase();
    let row: Option<(i64, String)> = crate::db::query_as("SELECT id, password_hash FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(pool)
        .await?;
    // A real hash for unknown emails, so both cases cost one Argon2 verification.
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let dummy = DUMMY.get_or_init(|| hash_password("placeholder password").unwrap_or_default());
    let (id, hash) = row.unwrap_or((0, dummy.clone()));
    let ok = PasswordHash::new(&hash)
        .map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
        .unwrap_or(false);
    if ok && id != 0 { Ok(id) } else { Err(AccountError::BadLogin) }
}

/// Start a session; returns the token for the cookie (shown once, stored only hashed).
pub async fn new_session(pool: &SqlitePool, user_id: i64) -> Result<String, DbError> {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    crate::db::query("INSERT INTO sessions (token_sha256, user_id, expires_at) VALUES (?, ?, datetime('now', ?))")
        .bind(sha256_hex(&token))
        .bind(user_id)
        .bind(format!("+{SESSION_DAYS} days"))
        .execute(pool)
        .await?;
    Ok(token)
}

/// The user and shop of a live session.
pub async fn session(pool: &SqlitePool, token: &str) -> Result<Option<Me>, DbError> {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    crate::db::query_as(
        "SELECT u.id AS user_id, u.email, s.id AS shop_id, s.name AS shop_name
         FROM sessions x JOIN users u ON u.id = x.user_id JOIN shops s ON s.id = u.shop_id
         WHERE x.token_sha256 = ? AND x.expires_at > datetime('now')",
    )
    .bind(sha256_hex(token))
    .fetch_optional(pool)
    .await
}

pub async fn end_session(pool: &SqlitePool, token: &str) -> Result<(), DbError> {
    crate::db::query("DELETE FROM sessions WHERE token_sha256 = ?").bind(sha256_hex(token)).execute(pool).await?;
    crate::db::query("DELETE FROM sessions WHERE expires_at <= datetime('now')").execute(pool).await?;
    Ok(())
}

/// Everything `add_owner` would refuse, checked before a sign-up creates its shop, so a
/// refused sign-up leaves nothing behind.
pub async fn check_new_owner(pool: &SqlitePool, email: &str, password: &str) -> Result<(), AccountError> {
    let email = normalize_email(email)?;
    if password.chars().count() < MIN_PASSWORD {
        return Err(AccountError::WeakPassword);
    }
    let taken: Option<(i64,)> = crate::db::query_as("SELECT id FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(pool)
        .await?;
    if taken.is_some() {
        return Err(AccountError::EmailTaken);
    }
    Ok(())
}

/// Undo `add_shop` for a sign-up that failed before its owner was added.
pub async fn remove_shop(pool: &SqlitePool, id: i64) -> Result<(), DbError> {
    crate::db::query("DELETE FROM shops WHERE id = ? AND NOT EXISTS (SELECT 1 FROM users WHERE shop_id = ?)")
        .bind(id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// A customer signed in with their phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct Shopper {
    pub id: i64,
    pub phone: String,
    pub name: String,
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn add_shopper(pool: &SqlitePool, phone: &str, name: &str, password: &str) -> Result<Shopper, AccountError> {
    let phone = crate::customer::normalize_phone(phone).filter(|p| p.starts_with('+')).ok_or(AccountError::BadPhone)?;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(AccountError::NoName);
    }
    let hash = hash_password(password)?;
    let row = crate::db::query_as::<Shopper>(
        "INSERT INTO shoppers (phone, name, password_hash) VALUES (?, ?, ?) RETURNING id, phone, name",
    )
    .bind(&phone)
    .bind(name)
    .bind(&hash)
    .fetch_one(pool)
    .await;
    match row {
        Ok(s) => Ok(s),
        Err(DbError::Database(e)) if e.is_unique_violation() => Err(AccountError::PhoneTaken),
        Err(e) => Err(e.into()),
    }
}

/// Same cost for an unknown phone as for a wrong password.
pub async fn verify_shopper(pool: &SqlitePool, phone: &str, password: &str) -> Result<i64, AccountError> {
    let phone = crate::customer::normalize_phone(phone).unwrap_or_default();
    let row: Option<(i64, String)> = crate::db::query_as("SELECT id, password_hash FROM shoppers WHERE phone = ?")
        .bind(&phone)
        .fetch_optional(pool)
        .await?;
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let dummy = DUMMY.get_or_init(|| hash_password("placeholder password").unwrap_or_default());
    let (id, hash) = row.unwrap_or((0, dummy.clone()));
    let ok = PasswordHash::new(&hash)
        .map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
        .unwrap_or(false);
    if ok && id != 0 { Ok(id) } else { Err(AccountError::BadShopperLogin) }
}

pub async fn new_shopper_session(pool: &SqlitePool, shopper_id: i64) -> Result<String, DbError> {
    let token = random_token();
    crate::db::query("INSERT INTO shopper_sessions (token_sha256, shopper_id, expires_at) VALUES (?, ?, datetime('now', ?))")
        .bind(sha256_hex(&token))
        .bind(shopper_id)
        .bind(format!("+{SESSION_DAYS} days"))
        .execute(pool)
        .await?;
    Ok(token)
}

pub async fn shopper_session(pool: &SqlitePool, token: &str) -> Result<Option<Shopper>, DbError> {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(None);
    }
    crate::db::query_as(
        "SELECT s.id, s.phone, s.name FROM shopper_sessions x JOIN shoppers s ON s.id = x.shopper_id
         WHERE x.token_sha256 = ? AND x.expires_at > datetime('now')",
    )
    .bind(sha256_hex(token))
    .fetch_optional(pool)
    .await
}

pub async fn end_shopper_session(pool: &SqlitePool, token: &str) -> Result<(), DbError> {
    crate::db::query("DELETE FROM shopper_sessions WHERE token_sha256 = ? OR expires_at <= datetime('now')")
        .bind(sha256_hex(token))
        .execute(pool)
        .await?;
    Ok(())
}

/// Point a shop at its database, for one made after the shop row (a Turso database).
pub async fn set_shop_db_url(pool: &SqlitePool, id: i64, db_url: &str) -> Result<(), DbError> {
    crate::db::query("UPDATE shops SET db_url = ? WHERE id = ?").bind(db_url).bind(id).execute(pool).await?;
    Ok(())
}

pub async fn rename_shop(pool: &SqlitePool, id: i64, name: &str) -> Result<(), DbError> {
    crate::db::query("UPDATE shops SET name = ? WHERE id = ?").bind(name.trim()).bind(id).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool(name: &str) -> SqlitePool {
        let path = std::env::temp_dir().join(format!("quotient-accounts-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        connect(&format!("sqlite://{}", path.display())).await.unwrap()
    }

    #[tokio::test]
    async fn signup_login_session_logout() {
        let db = pool("flow").await;
        let shop = add_shop(&db, " Patil Hardware ", "sqlite://shops/shop-{id}.db").await.unwrap();
        assert_eq!((shop.name.as_str(), shop.db_url.as_str()), ("Patil Hardware", "sqlite://shops/shop-1.db"));
        assert!(unclaimed_shop(&db).await.unwrap().is_some());

        let user = add_owner(&db, shop.id, " Owner@Shop.in ", "long enough").await.unwrap();
        assert!(unclaimed_shop(&db).await.unwrap().is_none());
        assert!(matches!(add_owner(&db, shop.id, "owner@shop.in", "long enough").await, Err(AccountError::EmailTaken)));
        assert!(matches!(add_owner(&db, shop.id, "x@y.in", "short").await, Err(AccountError::WeakPassword)));
        assert!(matches!(add_owner(&db, shop.id, "not-an-email", "long enough").await, Err(AccountError::BadEmail)));

        assert_eq!(verify_login(&db, "OWNER@shop.in", "long enough").await.unwrap(), user);
        assert!(matches!(verify_login(&db, "owner@shop.in", "wrong pass").await, Err(AccountError::BadLogin)));
        assert!(matches!(verify_login(&db, "nobody@shop.in", "long enough").await, Err(AccountError::BadLogin)));
        assert!(matches!(verify_login(&db, "nobody@shop.in", "placeholder password").await, Err(AccountError::BadLogin)));

        let token = new_session(&db, user).await.unwrap();
        let me = session(&db, &token).await.unwrap().unwrap();
        assert_eq!((me.email.as_str(), me.shop_id), ("owner@shop.in", shop.id));
        let (stored,): (String,) = crate::db::query_as("SELECT token_sha256 FROM sessions").fetch_one(&db).await.unwrap();
        assert_ne!(stored, token, "only the hash is stored");
        assert!(session(&db, &"0".repeat(64)).await.unwrap().is_none());
        end_session(&db, &token).await.unwrap();
        assert!(session(&db, &token).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn shoppers_sign_up_and_in_with_their_phone() {
        let db = pool("shoppers").await;
        let s = add_shopper(&db, "+91 98200 11001", " Ramesh ", "long enough").await.unwrap();
        assert_eq!((s.phone.as_str(), s.name.as_str()), ("+919820011001", "Ramesh"));
        assert!(matches!(add_shopper(&db, "+919820011001", "Again", "long enough").await, Err(AccountError::PhoneTaken)));
        assert!(matches!(add_shopper(&db, "98200 11001", "No code", "long enough").await, Err(AccountError::BadPhone)));
        assert_eq!(verify_shopper(&db, "+91-98200-11001", "long enough").await.unwrap(), s.id);
        assert!(matches!(verify_shopper(&db, "+919820011001", "wrong one!").await, Err(AccountError::BadShopperLogin)));
        let token = new_shopper_session(&db, s.id).await.unwrap();
        assert_eq!(shopper_session(&db, &token).await.unwrap().unwrap().id, s.id);
        // A shopper token is not an owner session.
        assert!(session(&db, &token).await.unwrap().is_none());
        end_shopper_session(&db, &token).await.unwrap();
        assert!(shopper_session(&db, &token).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn expired_sessions_do_not_count() {
        let db = pool("expiry").await;
        let shop = add_shop(&db, "Shop", "sqlite://x-{id}.db").await.unwrap();
        let user = add_owner(&db, shop.id, "a@b.in", "long enough").await.unwrap();
        let token = new_session(&db, user).await.unwrap();
        crate::db::query("UPDATE sessions SET expires_at = datetime('now', '-1 minute')").execute(&db).await.unwrap();
        assert!(session(&db, &token).await.unwrap().is_none());
    }
}
