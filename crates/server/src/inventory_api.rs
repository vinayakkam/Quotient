//! Product, GST and stock management endpoints for the owner (behind the owner guard).
//!
//! GET   /api/products?q=&category=          list, search by name or SKU
//! POST  /api/products                       add {name, sku, unit, price_paise, gst_rate_bps, stock_qty?, category, hsn?} -> 201
//! GET   /api/products/{id}                  one product
//! PATCH /api/products/{id}                  change any of {name, unit, price_paise, gst_rate_bps, category, hsn ("" clears)}
//! POST  /api/products/{id}/restock          {qty, note?}: goods arrived, add to stock
//! PUT   /api/products/{id}/stock            {stock_qty, reason}: correct the count
//! PUT   /api/categories/{category}/gst      {gst_rate_bps}: GST for every product in a category
//! GET   /api/db                             read-only: tables, row counts, columns
//! GET   /api/db/{table}?q=&limit=&offset=   read-only: one page of rows, newest first

use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, post, put},
};
use quotient_core::{
    SqlitePool,
    catalog::Product,
    dbview,
    inventory::{self, InventoryError, NewProduct, ProductPatch},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ApiError;

pub fn router(db: SqlitePool) -> Router {
    Router::new()
        .route("/api/products", get(list).post(create))
        .route("/api/products/{id}", get(one).patch(update))
        .route("/api/products/{id}/restock", post(restock))
        .route("/api/products/{id}/stock", put(set_stock))
        .route("/api/categories/{category}/gst", put(category_gst))
        .route("/api/db", get(db_tables))
        .route("/api/db/{table}", get(db_rows))
        .with_state(db)
}

/// Read-only database browser: readable tables with row counts and columns.
async fn db_tables(State(db): State<SqlitePool>) -> Result<Json<Vec<dbview::TableInfo>>, ApiError> {
    Ok(Json(dbview::tables(&db).await?))
}

#[derive(Deserialize)]
struct PageQuery {
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// One page of a table, newest first. `?q=` searches every column; `limit` max 500.
async fn db_rows(
    State(db): State<SqlitePool>,
    Path(table): Path<String>,
    Query(p): Query<PageQuery>,
) -> Result<Json<dbview::Page>, ApiError> {
    dbview::rows(&db, &table, p.q.as_deref(), p.limit.unwrap_or(50), p.offset.unwrap_or(0))
        .await?
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no readable table {table:?}")))
}

impl From<InventoryError> for ApiError {
    fn from(e: InventoryError) -> Self {
        match e {
            InventoryError::NotFound(_) => ApiError(StatusCode::NOT_FOUND, e.to_string()),
            InventoryError::Invalid(_) => ApiError(StatusCode::BAD_REQUEST, e.to_string()),
            InventoryError::DuplicateSku(_) => ApiError(StatusCode::CONFLICT, e.to_string()),
            InventoryError::Db(db) => db.into(),
        }
    }
}

/// A JSON body or a 400 with the usual `{"error"}` shape.
fn body<T>(b: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    b.map(|Json(v)| v).map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.body_text()))
}

#[derive(Deserialize)]
struct Filter {
    q: Option<String>,
    category: Option<String>,
}

async fn list(State(db): State<SqlitePool>, Query(f): Query<Filter>) -> Result<Json<Vec<Product>>, ApiError> {
    Ok(Json(inventory::list_products(&db, f.q.as_deref(), f.category.as_deref()).await?))
}

async fn one(State(db): State<SqlitePool>, Path(id): Path<i64>) -> Result<Json<Product>, ApiError> {
    inventory::get_product(&db, id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("product {id} not found")))
}

async fn create(
    State(db): State<SqlitePool>,
    b: Result<Json<NewProduct>, JsonRejection>,
) -> Result<(StatusCode, Json<Product>), ApiError> {
    Ok((StatusCode::CREATED, Json(inventory::create_product(&db, &body(b)?).await?)))
}

async fn update(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    b: Result<Json<ProductPatch>, JsonRejection>,
) -> Result<Json<Product>, ApiError> {
    Ok(Json(inventory::update_product(&db, id, &body(b)?).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restock {
    qty: i64,
    note: Option<String>,
}

async fn restock(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    b: Result<Json<Restock>, JsonRejection>,
) -> Result<Json<Product>, ApiError> {
    let r = body(b)?;
    Ok(Json(inventory::restock(&db, id, r.qty, r.note.as_deref()).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StockCount {
    stock_qty: i64,
    reason: String,
}

async fn set_stock(
    State(db): State<SqlitePool>,
    Path(id): Path<i64>,
    b: Result<Json<StockCount>, JsonRejection>,
) -> Result<Json<Product>, ApiError> {
    let s = body(b)?;
    Ok(Json(inventory::set_stock(&db, id, s.stock_qty, &s.reason).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gst {
    gst_rate_bps: i64,
}

async fn category_gst(
    State(db): State<SqlitePool>,
    Path(category): Path<String>,
    b: Result<Json<Gst>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let g = body(b)?;
    let changed = inventory::set_category_gst(&db, &category, g.gst_rate_bps).await?;
    Ok(Json(json!({ "category": category.trim().to_lowercase(), "gst_rate_bps": g.gst_rate_bps, "changed": changed })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn app(name: &str) -> Router {
        let path = std::env::temp_dir().join(format!("quotient-inv-api-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
        quotient_core::seed(&db).await.unwrap();
        router(db)
    }

    async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn product_crud_restock_stock_and_gst() {
        let app = app("crud").await;
        let new = json!({ "name": "Bib Tap 1/2 inch", "sku": "fit-tap-050", "unit": "pcs",
                          "price_paise": 35000, "gst_rate_bps": 1800, "category": "fittings", "hsn": "8481" });
        let (s, p) = call(&app, "POST", "/api/products", Some(new.clone())).await;
        assert_eq!((s, p["sku"].clone(), p["stock_qty"].clone()), (StatusCode::CREATED, json!("FIT-TAP-050"), json!(0)));
        let id = p["id"].as_i64().unwrap();
        assert_eq!(call(&app, "POST", "/api/products", Some(new)).await.0, StatusCode::CONFLICT);

        let (s, list) = call(&app, "GET", "/api/products?q=bib", None).await;
        assert_eq!((s, list.as_array().unwrap().len()), (StatusCode::OK, 1));
        let (_, list) = call(&app, "GET", "/api/products?category=fittings", None).await;
        assert_eq!(list.as_array().unwrap().len(), 6);

        assert_eq!(p["hsn"], "8481");
        let (s, p) = call(&app, "PATCH", &format!("/api/products/{id}"), Some(json!({ "price_paise": 36000, "gst_rate_bps": 1200, "hsn": "84818030" }))).await;
        assert_eq!((s, p["price_paise"].clone(), p["gst_rate_bps"].clone()), (StatusCode::OK, json!(36000), json!(1200)));
        assert_eq!(p["hsn"], "84818030");
        assert_eq!(call(&app, "PATCH", &format!("/api/products/{id}"), Some(json!({ "hsn": "12" }))).await.0, StatusCode::BAD_REQUEST);
        // Stock cannot be changed by PATCH; unknown fields are refused.
        assert_eq!(call(&app, "PATCH", &format!("/api/products/{id}"), Some(json!({ "stock_qty": 999 }))).await.0, StatusCode::BAD_REQUEST);

        let (s, p) = call(&app, "POST", &format!("/api/products/{id}/restock"), Some(json!({ "qty": 24, "note": "supplier" }))).await;
        assert_eq!((s, p["stock_qty"].clone()), (StatusCode::OK, json!(24)));
        let (s, p) = call(&app, "PUT", &format!("/api/products/{id}/stock"), Some(json!({ "stock_qty": 20, "reason": "count" }))).await;
        assert_eq!((s, p["stock_qty"].clone()), (StatusCode::OK, json!(20)));
        assert_eq!(call(&app, "PUT", &format!("/api/products/{id}/stock"), Some(json!({ "stock_qty": 5 }))).await.0, StatusCode::BAD_REQUEST, "reason required");

        let (s, r) = call(&app, "PUT", "/api/categories/Paint/gst", Some(json!({ "gst_rate_bps": 2800 }))).await;
        assert_eq!((s, r["changed"].clone(), r["category"].clone()), (StatusCode::OK, json!(4), json!("paint")));

        // The read-only browser sees the new product; settings and junk names are refused.
        let (s, tables) = call(&app, "GET", "/api/db", None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(tables.as_array().unwrap().iter().any(|t| t["name"] == "products" && t["rows"] == 31));
        let (s, page) = call(&app, "GET", "/api/db/products?q=bib&limit=5", None).await;
        assert_eq!((s, page["total"].clone()), (StatusCode::OK, json!(1)));
        assert_eq!(call(&app, "GET", "/api/db/settings", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "GET", "/api/db/sqlite_master", None).await.0, StatusCode::NOT_FOUND);

        assert_eq!(call(&app, "GET", "/api/products/999", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "POST", "/api/products/999/restock", Some(json!({ "qty": 1 }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "POST", &format!("/api/products/{id}/restock"), Some(json!({ "qty": 0 }))).await.0, StatusCode::BAD_REQUEST);
    }
}
