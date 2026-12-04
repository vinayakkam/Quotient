//! Runtime settings (Groq key and model, shop UPI id and name) edited from the settings
//! panel. A stored value overrides the environment variable of the same meaning, so the
//! server picks up changes without a restart or editing `.env`.

use crate::db::SqlitePool;

use crate::{DbError, payment::Payee};

pub const GROQ_API_KEY: &str = "groq_api_key";
pub const GROQ_MODEL: &str = "groq_model";
pub const SHOP_UPI_ID: &str = "shop_upi_id";
pub const SHOP_NAME: &str = "shop_name";
/// The shop's GSTIN, printed on quotes. Optional: small shops below the GST threshold have none.
pub const SHOP_GSTIN: &str = "shop_gstin";
/// Kind of shop (demo::SHOP_TYPES key), chosen at sign-up; shown to customers in the portal.
pub const SHOP_TYPE: &str = "shop_type";
/// One-line shop address for the quote header.
pub const SHOP_ADDRESS: &str = "shop_address";
pub const TWILIO_ACCOUNT_SID: &str = "twilio_account_sid";
pub const TWILIO_AUTH_TOKEN: &str = "twilio_auth_token";
/// Twilio WhatsApp sender, e.g. `whatsapp:+14155238886` (the sandbox number).
pub const TWILIO_WHATSAPP_FROM: &str = "twilio_whatsapp_from";
/// Public https URL of this server (e.g. an ngrok tunnel) that Twilio calls; needed to
/// check Twilio's request signature.
pub const PUBLIC_BASE_URL: &str = "public_base_url";
/// Meta WhatsApp Cloud API: an alternative to Twilio, used when all four are set.
/// Phone number ID of the WhatsApp sender (Meta App Dashboard, WhatsApp, API Setup).
pub const META_PHONE_NUMBER_ID: &str = "meta_phone_number_id";
/// Access token for sending (temporary from API Setup, or a system user token).
pub const META_ACCESS_TOKEN: &str = "meta_access_token";
/// App Secret (App settings, Basic): checks the X-Hub-Signature-256 of each webhook call.
pub const META_APP_SECRET: &str = "meta_app_secret";
/// Any string the owner picks and also types into the Meta webhook settings.
pub const META_VERIFY_TOKEN: &str = "meta_verify_token";
/// Public address of the web app (the Vercel URL), used in customer chat links.
pub const PUBLIC_APP_URL: &str = "public_app_url";

/// Every setting the panel edits, with the environment variable it overrides.
pub const KEYS: [(&str, &str); 16] = [
    (GROQ_API_KEY, "GROQ_API_KEY"),
    (GROQ_MODEL, "GROQ_MODEL"),
    (SHOP_UPI_ID, "SHOP_UPI_ID"),
    (SHOP_NAME, "SHOP_NAME"),
    (SHOP_GSTIN, "SHOP_GSTIN"),
    (SHOP_ADDRESS, "SHOP_ADDRESS"),
    (SHOP_TYPE, "SHOP_TYPE"),
    (TWILIO_ACCOUNT_SID, "TWILIO_ACCOUNT_SID"),
    (TWILIO_AUTH_TOKEN, "TWILIO_AUTH_TOKEN"),
    (TWILIO_WHATSAPP_FROM, "TWILIO_WHATSAPP_FROM"),
    (PUBLIC_BASE_URL, "PUBLIC_BASE_URL"),
    (PUBLIC_APP_URL, "PUBLIC_APP_URL"),
    (META_PHONE_NUMBER_ID, "META_PHONE_NUMBER_ID"),
    (META_ACCESS_TOKEN, "META_ACCESS_TOKEN"),
    (META_APP_SECRET, "META_APP_SECRET"),
    (META_VERIFY_TOKEN, "META_VERIFY_TOKEN"),
];

/// Settings never returned in full by the API (only their last 4 characters).
pub const SECRETS: [&str; 5] = [GROQ_API_KEY, TWILIO_AUTH_TOKEN, META_ACCESS_TOKEN, META_APP_SECRET, META_VERIFY_TOKEN];

/// WhatsApp through Twilio, when all of it is configured.
#[derive(Debug, Clone)]
pub struct Twilio {
    pub account_sid: String,
    pub auth_token: String,
    pub whatsapp_from: String,
    pub public_base_url: String,
}

pub async fn twilio(pool: &SqlitePool) -> Result<Option<Twilio>, DbError> {
    let get = |key, env| lookup(pool, key, env);
    let (Some(sid), Some(token), Some(from), Some(base)) = (
        get(TWILIO_ACCOUNT_SID, "TWILIO_ACCOUNT_SID").await?,
        get(TWILIO_AUTH_TOKEN, "TWILIO_AUTH_TOKEN").await?,
        get(TWILIO_WHATSAPP_FROM, "TWILIO_WHATSAPP_FROM").await?,
        get(PUBLIC_BASE_URL, "PUBLIC_BASE_URL").await?,
    ) else {
        return Ok(None);
    };
    Ok(Some(Twilio {
        account_sid: sid.0,
        auth_token: token.0,
        whatsapp_from: from.0,
        public_base_url: base.0,
    }))
}

/// WhatsApp through Meta's Cloud API, when all of it is configured.
#[derive(Debug, Clone)]
pub struct Meta {
    pub phone_number_id: String,
    pub access_token: String,
    pub app_secret: String,
    pub verify_token: String,
}

pub async fn meta(pool: &SqlitePool) -> Result<Option<Meta>, DbError> {
    let get = |key, env| lookup(pool, key, env);
    let (Some(id), Some(token), Some(secret), Some(verify)) = (
        get(META_PHONE_NUMBER_ID, "META_PHONE_NUMBER_ID").await?,
        get(META_ACCESS_TOKEN, "META_ACCESS_TOKEN").await?,
        get(META_APP_SECRET, "META_APP_SECRET").await?,
        get(META_VERIFY_TOKEN, "META_VERIFY_TOKEN").await?,
    ) else {
        return Ok(None);
    };
    Ok(Some(Meta {
        phone_number_id: id.0,
        access_token: token.0,
        app_secret: secret.0,
        verify_token: verify.0,
    }))
}

pub const DEFAULT_SHOP_NAME: &str = "Quotient Demo Store";

pub async fn get_setting(pool: &SqlitePool, key: &str) -> Result<Option<String>, DbError> {
    let row: Option<(String,)> = crate::db::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(v,)| v))
}

/// Store `value` (trimmed); `None` or blank removes the setting so the env var applies again.
pub async fn set_setting(pool: &SqlitePool, key: &str, value: Option<&str>) -> Result<(), DbError> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => {
            crate::db::query(
                "INSERT INTO settings (key, value) VALUES (?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')",
            )
            .bind(key)
            .bind(v)
            .execute(pool)
            .await?;
        }
        None => {
            crate::db::query("DELETE FROM settings WHERE key = ?")
                .bind(key)
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}

/// Where an effective value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Settings,
    Env,
}

/// The stored setting, else the non-empty environment variable.
pub async fn lookup(
    pool: &SqlitePool,
    key: &str,
    env_var: &str,
) -> Result<Option<(String, Source)>, DbError> {
    if let Some(v) = get_setting(pool, key).await? {
        return Ok(Some((v, Source::Settings)));
    }
    Ok(std::env::var(env_var)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| (v, Source::Env)))
}

/// What the quote header shows about the shop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shop {
    pub name: String,
    pub gstin: Option<String>,
    pub address: Option<String>,
}

pub async fn shop(pool: &SqlitePool) -> Result<Shop, DbError> {
    let name = lookup(pool, SHOP_NAME, "SHOP_NAME")
        .await?
        .map_or_else(|| DEFAULT_SHOP_NAME.to_owned(), |(n, _)| n);
    // A bad GSTIN in .env is left off the quote rather than printed.
    let gstin = lookup(pool, SHOP_GSTIN, "SHOP_GSTIN")
        .await?
        .and_then(|(g, _)| crate::gstin::normalize(&g));
    let address = lookup(pool, SHOP_ADDRESS, "SHOP_ADDRESS").await?.map(|(a, _)| a);
    Ok(Shop { name, gstin, address })
}

/// The shop's UPI payee, if a UPI id is configured.
pub async fn payee(pool: &SqlitePool) -> Result<Option<Payee>, DbError> {
    let Some((vpa, _)) = lookup(pool, SHOP_UPI_ID, "SHOP_UPI_ID").await? else {
        return Ok(None);
    };
    let name = lookup(pool, SHOP_NAME, "SHOP_NAME")
        .await?
        .map_or_else(|| DEFAULT_SHOP_NAME.to_owned(), |(n, _)| n);
    Ok(Some(Payee { vpa, name }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect;

    #[tokio::test]
    async fn set_get_clear_and_lookup() {
        let path =
            std::env::temp_dir().join(format!("quotient-settings-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();

        // Env var names unique to this test, so parallel tests are not affected.
        assert_eq!(
            lookup(&pool, "k", "QUOTIENT_TEST_UNSET_VAR").await.unwrap(),
            None
        );
        set_setting(&pool, "k", Some("  first ")).await.unwrap();
        set_setting(&pool, "k", Some("second")).await.unwrap();
        assert_eq!(
            get_setting(&pool, "k").await.unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(
            lookup(&pool, "k", "QUOTIENT_TEST_UNSET_VAR").await.unwrap(),
            Some(("second".into(), Source::Settings))
        );
        set_setting(&pool, "k", Some("   ")).await.unwrap();
        assert_eq!(get_setting(&pool, "k").await.unwrap(), None);
        // PATH is always set: env fallback once the stored value is gone.
        assert_eq!(
            lookup(&pool, "k", "PATH").await.unwrap().unwrap().1,
            Source::Env
        );

        set_setting(&pool, SHOP_UPI_ID, Some("shop@okaxis"))
            .await
            .unwrap();
        let p = payee(&pool).await.unwrap().unwrap();
        assert_eq!(p.vpa, "shop@okaxis");
        set_setting(&pool, SHOP_NAME, Some("Patil Hardware"))
            .await
            .unwrap();
        assert_eq!(payee(&pool).await.unwrap().unwrap().name, "Patil Hardware");

        set_setting(&pool, SHOP_GSTIN, Some("27aapfu0939f1zv")).await.unwrap();
        set_setting(&pool, SHOP_ADDRESS, Some("Shop 4, MG Road, Pune")).await.unwrap();
        let s = shop(&pool).await.unwrap();
        assert_eq!(s.gstin.as_deref(), Some("27AAPFU0939F1ZV"));
        assert_eq!(s.address.as_deref(), Some("Shop 4, MG Road, Pune"));
        set_setting(&pool, SHOP_GSTIN, Some("27AAPFU0939F1ZX")).await.unwrap();
        assert_eq!(shop(&pool).await.unwrap().gstin, None, "invalid GSTIN is not printed");
    }
}
