//! Shop types and their demo data (P1/T42). Hardware uses the original seed (with
//! sample enquiries); the others load a small catalogue and customers through the JSON
//! import, so they stay in the same format owners use.

use crate::DbError;
use crate::db::SqlitePool;

/// (key, label shown at sign-up).
pub const SHOP_TYPES: [(&str, &str); 7] = [
    ("hardware", "Hardware and building materials"),
    ("grocery", "Kirana and grocery"),
    ("electronics", "Mobiles and electronics"),
    ("stationery", "Stationery and books"),
    ("pharmacy", "Pharmacy and wellness"),
    ("clothing", "Clothing and textiles"),
    ("other", "Other"),
];

pub fn is_shop_type(key: &str) -> bool {
    SHOP_TYPES.iter().any(|(k, _)| *k == key)
}

pub fn label(key: &str) -> &'static str {
    SHOP_TYPES.iter().find(|(k, _)| *k == key).map_or("Shop", |(_, l)| l)
}

fn catalogue(key: &str) -> Option<&'static str> {
    Some(match key {
        "grocery" => include_str!("../demo/grocery.json"),
        "electronics" => include_str!("../demo/electronics.json"),
        "stationery" => include_str!("../demo/stationery.json"),
        "pharmacy" => include_str!("../demo/pharmacy.json"),
        "clothing" => include_str!("../demo/clothing.json"),
        _ => return None,
    })
}

/// Load the demo data for `shop_type` into an empty shop. Returns whether anything loaded.
pub async fn seed_for(pool: &SqlitePool, shop_type: &str) -> Result<bool, DbError> {
    if shop_type == "hardware" {
        return crate::seed(pool).await;
    }
    let Some(json) = catalogue(shop_type) else {
        return Ok(false);
    };
    let file: crate::transfer::ImportFile =
        serde_json::from_str(json).map_err(|e| DbError::Decode(format!("demo {shop_type}: {e}").into()))?;
    crate::transfer::import(pool, &file).await.map_err(|e| DbError::Decode(e.into()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::Action;

    #[tokio::test]
    async fn every_demo_catalogue_imports_cleanly() {
        for (key, _) in SHOP_TYPES {
            let path = std::env::temp_dir().join(format!("quotient-demo-{key}-{}.db", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let pool = crate::connect(&format!("sqlite://{}", path.display())).await.unwrap();
            if let Some(json) = catalogue(key) {
                let file: crate::transfer::ImportFile = serde_json::from_str(json).unwrap();
                let report = crate::transfer::import(&pool, &file).await.unwrap();
                assert_eq!(report.count(&Action::Failed), 0, "{key}: {report:?}");
                assert_eq!(report.count(&Action::Created), 16, "{key}");
            } else {
                assert_eq!(seed_for(&pool, key).await.unwrap(), key == "hardware");
            }
        }
    }
}
