//! Product photos uploaded by the owner. One per product, stored in SQLite.
//! The type is taken from the file's first bytes, never from what the client claims,
//! and only PNG, JPEG and WebP are accepted (no SVG: it can carry scripts).

use serde::Serialize;
use crate::db::SqlitePool;

use crate::DbError;

/// Largest photo accepted. The web page shrinks photos to 800 px before upload.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("product {0} not found")]
    NoProduct(i64),
    #[error("only PNG, JPEG or WebP photos can be uploaded")]
    UnsupportedType,
    #[error("photo is larger than 2 MB")]
    TooLarge,
    #[error("photo is empty")]
    Empty,
    #[error(transparent)]
    Db(#[from] DbError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, crate::db::FromRow)]
pub struct ImageInfo {
    pub product_id: i64,
    pub content_type: String,
    pub updated_at: String,
}

/// The image type from its signature bytes.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Store (or replace) the product's photo.
pub async fn set(pool: &SqlitePool, product_id: i64, bytes: &[u8]) -> Result<ImageInfo, ImageError> {
    if bytes.is_empty() {
        return Err(ImageError::Empty);
    }
    if bytes.len() > MAX_BYTES {
        return Err(ImageError::TooLarge);
    }
    let content_type = sniff(bytes).ok_or(ImageError::UnsupportedType)?;
    let (exists,): (i64,) = crate::db::query_as("SELECT COUNT(*) FROM products WHERE id = ?")
        .bind(product_id)
        .fetch_one(pool)
        .await?;
    if exists == 0 {
        return Err(ImageError::NoProduct(product_id));
    }
    Ok(crate::db::query_as(
        "INSERT INTO product_images (product_id, content_type, bytes) VALUES (?, ?, ?)
         ON CONFLICT(product_id) DO UPDATE SET content_type = excluded.content_type,
             bytes = excluded.bytes, updated_at = datetime('now')
         RETURNING product_id, content_type, updated_at",
    )
    .bind(product_id)
    .bind(content_type)
    .bind(bytes)
    .fetch_one(pool)
    .await?)
}

/// The photo's type and bytes.
pub async fn get(pool: &SqlitePool, product_id: i64) -> Result<Option<(String, Vec<u8>)>, DbError> {
    crate::db::query_as("SELECT content_type, bytes FROM product_images WHERE product_id = ?")
        .bind(product_id)
        .fetch_optional(pool)
        .await
}

/// Remove the photo. Returns false if there was none.
pub async fn delete(pool: &SqlitePool, product_id: i64) -> Result<bool, DbError> {
    let done = crate::db::query("DELETE FROM product_images WHERE product_id = ?")
        .bind(product_id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

/// Which products have a photo, so a list page can show them without one call each.
pub async fn list(pool: &SqlitePool) -> Result<Vec<ImageInfo>, DbError> {
    crate::db::query_as("SELECT product_id, content_type, updated_at FROM product_images ORDER BY product_id")
        .fetch_all(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connect, seed};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn type_comes_from_the_bytes() {
        assert_eq!(sniff(PNG), Some("image/png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"<svg onload=alert(1)>"), None);
        assert_eq!(sniff(b"GIF89a"), None);
    }

    #[tokio::test]
    async fn set_replace_list_delete() {
        let path = std::env::temp_dir().join(format!("quotient-product-image-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pool = connect(&format!("sqlite://{}", path.display())).await.unwrap();
        seed(&pool).await.unwrap();

        let info = set(&pool, 1, PNG).await.unwrap();
        assert_eq!((info.product_id, info.content_type.as_str()), (1, "image/png"));
        set(&pool, 1, &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2]).await.unwrap();
        let (kind, bytes) = get(&pool, 1).await.unwrap().unwrap();
        assert_eq!((kind.as_str(), bytes.len()), ("image/jpeg", 6));
        assert_eq!(list(&pool).await.unwrap().len(), 1);

        assert!(matches!(set(&pool, 999, PNG).await, Err(ImageError::NoProduct(999))));
        assert!(matches!(set(&pool, 1, b"<svg/>").await, Err(ImageError::UnsupportedType)));
        assert!(matches!(set(&pool, 1, b"").await, Err(ImageError::Empty)));
        let big = [PNG, &vec![0u8; MAX_BYTES]].concat();
        assert!(matches!(set(&pool, 1, &big).await, Err(ImageError::TooLarge)));

        assert!(delete(&pool, 1).await.unwrap());
        assert!(!delete(&pool, 1).await.unwrap());
        assert!(get(&pool, 1).await.unwrap().is_none());
    }
}
