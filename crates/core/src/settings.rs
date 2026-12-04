//! Runtime settings (Groq key and model, shop UPI id and name) edited from the settings
//! panel. A stored value overrides the environment variable of the same meaning, so the
//! server picks up changes without a restart or editing `.env`.

use sqlx::sqlite::SqlitePool;

use crate::{DbError, payment::Payee};

pub const GROQ_API_KEY: &str = "groq_api_key";
pub const GROQ_MODEL: &str = "groq_model";
pub const SHOP_UPI_ID: &str = "shop_upi_id";
pub const SHOP_NAME: &str = "shop_name";

/// Every setting the panel edits, with the environment variable it overrides.
pub const KEYS: [(&str, &str); 4] = [
    (GROQ_API_KEY, "GROQ_API_KEY"),
    (GROQ_MODEL, "GROQ_MODEL"),
    (SHOP_UPI_ID, "SHOP_UPI_ID"),
    (SHOP_NAME, "SHOP_NAME"),
];

pub const DEFAULT_SHOP_NAME: &str = "Quotient Demo Store";

pub async fn get_setting(pool: &SqlitePool, key: &str) -> Result<Option<String>, DbError> {
    let row: Option<(String,)> = sqlx::query_as("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(v,)| v))
}

/// Store `value` (trimmed); `None` or blank removes the setting so the env var applies again.
pub async fn set_setting(pool: &SqlitePool, key: &str, value: Option<&str>) -> Result<(), DbError> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => {
            sqlx::query(
                "INSERT INTO settings (key, value) VALUES (?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = datetime('now')",
            )
            .bind(key)
            .bind(v)
            .execute(pool)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM settings WHERE key = ?")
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
    }
}
