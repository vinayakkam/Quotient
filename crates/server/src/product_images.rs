//! Product photos (owner only, behind the owner guard).
//!
//! GET    /api/product-images            which products have a photo: [{product_id, content_type, updated_at}]
//! GET    /api/products/{id}/image       the photo (`?v=<updated_at>` lets browsers cache it)
//! PUT    /api/products/{id}/image       raw PNG, JPEG or WebP body, at most 2 MB
//! DELETE /api/products/{id}/image       remove it; the page falls back to the category icon

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use quotient_core::{
    SqlitePool,
    audit::{self, Actor},
    product_image::{self, ImageError, ImageInfo, MAX_BYTES},
};
use serde_json::json;

use crate::ApiError;

pub fn router(db: SqlitePool) -> Router {
    Router::new()
        .route("/api/product-images", get(list))
        .route(
            "/api/products/{id}/image",
            get(read).put(upload).delete(remove),
        )
        // Room for the 2 MB photo; the core check gives the friendly error.
        .layer(DefaultBodyLimit::max(MAX_BYTES + 64 * 1024))
        .with_state(db)
}

impl From<ImageError> for ApiError {
    fn from(e: ImageError) -> Self {
        let code = match &e {
            ImageError::NoProduct(_) => StatusCode::NOT_FOUND,
            ImageError::UnsupportedType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ImageError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ImageError::Empty => StatusCode::BAD_REQUEST,
            ImageError::Db(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        match e {
            ImageError::Db(db) => db.into(),
            other => ApiError(code, other.to_string()),
        }
    }
}

async fn list(State(db): State<SqlitePool>) -> Result<Json<Vec<ImageInfo>>, ApiError> {
    Ok(Json(product_image::list(&db).await?))
}

async fn read(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<Response, ApiError> {
    let (kind, bytes) = product_image::get(&db, id)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("product {id} has no photo")))?;
    Ok((
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "private, max-age=86400".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        bytes,
    )
        .into_response())
}

async fn upload(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    body: Bytes,
) -> Result<Json<ImageInfo>, ApiError> {
    let info = product_image::set(&db, id, &body).await?;
    let details = json!({ "product_id": id, "content_type": info.content_type, "bytes": body.len() });
    audit::record(&db, Actor::Owner, "product.image_set", &details).await?;
    Ok(Json(info))
}

async fn remove(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    if !product_image::delete(&db, id).await? {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("product {id} has no photo")));
    }
    audit::record(&db, Actor::Owner, "product.image_removed", &json!({ "product_id": id })).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn call(app: &Router, method: &str, uri: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>, Option<String>) {
        let req = Request::builder().method(method).uri(uri).body(Body::from(body)).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let kind = res.headers().get(header::CONTENT_TYPE).map(|v| v.to_str().unwrap().to_owned());
        (status, to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec(), kind)
    }

    #[tokio::test]
    async fn upload_view_replace_and_remove() {
        let path = std::env::temp_dir().join(format!("quotient-api-images-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        quotient_core::seed(&db).await.unwrap();
        let app = router(db.clone());
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();

        let (s, _, _) = call(&app, "PUT", "/api/products/2/image", png.clone()).await;
        assert_eq!(s, StatusCode::OK);
        let (s, body, kind) = call(&app, "GET", "/api/products/2/image", vec![]).await;
        assert_eq!((s, body, kind.as_deref()), (StatusCode::OK, png, Some("image/png")));
        let (_, list, _) = call(&app, "GET", "/api/product-images", vec![]).await;
        assert!(String::from_utf8(list).unwrap().contains("\"product_id\":2"));

        let (s, _, _) = call(&app, "PUT", "/api/products/2/image", b"<svg onload=x>".to_vec()).await;
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let (s, _, _) = call(&app, "PUT", "/api/products/999/image", vec![0xFF, 0xD8, 0xFF]).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _, _) = call(&app, "PUT", "/api/products/2/image", vec![0xFF; MAX_BYTES + 10]).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);

        let (s, _, _) = call(&app, "DELETE", "/api/products/2/image", vec![]).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, _, _) = call(&app, "GET", "/api/products/2/image", vec![]).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert_eq!(audit::list(&db, 5).await.unwrap()[0].action, "product.image_removed");
    }
}
