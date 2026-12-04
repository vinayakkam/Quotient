//! The shop logo printed on quotes and tax invoices. Stored as one JPEG in SQLite: PDF
//! embeds JPEG directly, so no image library is needed. The settings page converts any
//! picture to JPEG before upload.

use crate::db::SqlitePool;

use crate::DbError;
use crate::pdfdoc::Jpeg;

/// Largest logo accepted.
pub const MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum LogoError {
    #[error("the logo must be a JPEG (the settings page converts pictures for you)")]
    NotJpeg,
    #[error("the logo is larger than 512 KB")]
    TooLarge,
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Store (or replace) the logo. Returns its pixel size.
pub async fn set(pool: &SqlitePool, bytes: &[u8]) -> Result<(u32, u32), LogoError> {
    if bytes.len() > MAX_BYTES {
        return Err(LogoError::TooLarge);
    }
    let jpeg = Jpeg::parse(bytes.to_vec()).ok_or(LogoError::NotJpeg)?;
    crate::db::query(
        "INSERT INTO shop_logo (id, bytes) VALUES (1, ?)
         ON CONFLICT(id) DO UPDATE SET bytes = excluded.bytes, updated_at = datetime('now')",
    )
    .bind(bytes)
    .execute(pool)
    .await?;
    Ok((jpeg.width, jpeg.height))
}

pub async fn get(pool: &SqlitePool) -> Result<Option<Jpeg>, DbError> {
    let row: Option<(Vec<u8>,)> = crate::db::query_as("SELECT bytes FROM shop_logo WHERE id = 1")
        .fetch_optional(pool)
        .await?;
    Ok(row.and_then(|(b,)| Jpeg::parse(b)))
}

/// When the logo last changed, for cache busting; `None` without a logo.
pub async fn version(pool: &SqlitePool) -> Result<Option<String>, DbError> {
    let row: Option<(String,)> = crate::db::query_as("SELECT updated_at FROM shop_logo WHERE id = 1")
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|(v,)| v))
}

pub async fn delete(pool: &SqlitePool) -> Result<bool, DbError> {
    let done = crate::db::query("DELETE FROM shop_logo WHERE id = 1").execute(pool).await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::connect;

    pub(crate) fn tiny_jpeg() -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x20, 0x00, 0x40, 0x03];
        j.extend([0u8; 9]);
        j.extend([0xFF, 0xD9]);
        j
    }

    #[tokio::test]
    async fn set_get_replace_delete() {
        let path = std::env::temp_dir().join(format!("quotient-logo-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        assert!(get(&pool).await.unwrap().is_none());
        assert_eq!(set(&pool, &tiny_jpeg()).await.unwrap(), (64, 32));
        assert_eq!(get(&pool).await.unwrap().unwrap().width, 64);
        assert!(version(&pool).await.unwrap().is_some());
        assert!(matches!(set(&pool, b"\x89PNG\r\n").await, Err(LogoError::NotJpeg)));
        assert!(matches!(set(&pool, &vec![0xFF; MAX_BYTES + 1]).await, Err(LogoError::TooLarge)));
        assert!(delete(&pool).await.unwrap());
        assert!(get(&pool).await.unwrap().is_none());
    }
}
