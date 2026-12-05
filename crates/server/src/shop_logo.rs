//! Shop logo for quotes and tax invoices (owner only, behind the owner guard).
//!
//! GET    /api/shop/logo   the logo JPEG (404 when none)
//! PUT    /api/shop/logo   raw JPEG body, at most 512 KB
//! DELETE /api/shop/logo   remove it

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    logo::{self, LogoError, MAX_BYTES},
};
use serde_json::{Value, json};

use crate::ApiError;

pub fn router(db: SqlitePool) -> Router {
    Router::new()
        .route("/api/shop/logo", get(read).put(upload).delete(remove))
        .layer(DefaultBodyLimit::max(MAX_BYTES + 16 * 1024))
        .with_state(db)
}

impl From<LogoError> for ApiError {
    fn from(e: LogoError) -> Self {
        match e {
            LogoError::NotImage => ApiError(StatusCode::UNSUPPORTED_MEDIA_TYPE, e.to_string()),
            LogoError::TooLarge => ApiError(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
            LogoError::Db(db) => db.into(),
        }
    }
}

/// The logo, or 204 when none is uploaded (a normal state, not an error).
async fn read(State(db): State<SqlitePool>) -> Result<Response, ApiError> {
    let Some(img) = logo::get(&db).await? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    Ok((
        [
            (header::CONTENT_TYPE, img.content_type),
            (header::CACHE_CONTROL, "private, no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        img.bytes,
    )
        .into_response())
}

async fn upload(State(db): State<SqlitePool>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let (w, h) = logo::set(&db, &body).await?;
    audit::record(&db, Actor::Owner, "shop.logo_set", &json!({ "width": w, "height": h, "bytes": body.len() })).await?;
    Ok(Json(json!({ "width": w, "height": h })))
}

async fn remove(State(db): State<SqlitePool>) -> Result<StatusCode, ApiError> {
    if !logo::delete(&db).await? {
        return Err(ApiError(StatusCode::NOT_FOUND, "no logo uploaded".into()));
    }
    audit::record(&db, Actor::Owner, "shop.logo_removed", &json!({})).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn upload_read_and_remove() {
        let path = std::env::temp_dir().join(format!("quotient-api-logo-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        let app = router(db);
        let call = |m: &str, body: Vec<u8>| {
            let app = app.clone();
            let req = Request::builder().method(m).uri("/api/shop/logo").body(Body::from(body)).unwrap();
            async move { app.oneshot(req).await.unwrap().status() }
        };
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x20, 0x00, 0x40, 0x03];
        jpeg.extend([0u8; 9]);
        assert_eq!(call("GET", vec![]).await, StatusCode::NO_CONTENT);
        assert_eq!(call("PUT", b"\x89PNG\r\n\x1a\n".to_vec()).await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(call("PUT", jpeg).await, StatusCode::OK);
        assert_eq!(call("GET", vec![]).await, StatusCode::OK);
        assert_eq!(call("DELETE", vec![]).await, StatusCode::NO_CONTENT);
        assert_eq!(call("DELETE", vec![]).await, StatusCode::NOT_FOUND);
    }
}
