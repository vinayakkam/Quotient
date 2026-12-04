//! P2/T13: the five demo scenarios (docs/plan.md §11) end to end through the HTTP API,
//! on a fresh seeded database, with the Groq API replaced by a scripted local mock.
//!
//! 1. Normal enquiry: quote drafted, owner approves, customer gets PDF + UPI link.
//! 2. Out-of-stock enquiry: agent offers a substitute, owner edits the price, approves.
//! 3. Ambiguous enquiry: clarifying question, customer answers, quote.
//! 4. Unpaid order: reminder drafted, owner approves it, payment marked received.
//! 5. Audit log and metrics show all of the above.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
    routing::post,
};
use quotient_agent::Client;
use quotient_core::{SqlitePool, settings};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{router, scheduler};

/// Local stand-in for Groq's chat completions: replies in script order, records requests.
async fn mock_groq(script: Vec<Value>) -> (Arc<Mutex<Vec<Value>>>, Client) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let app = Router::new().route(
        "/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let mut seen = s.lock().unwrap();
            let reply = script.get(seen.len()).cloned().unwrap_or_else(
                || json!({ "__unexpected": "model called more often than the script expects" }),
            );
            seen.push(body);
            async move { axum::Json(reply) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new("test-key".into(), Duration::from_secs(5)).unwrap().with_base_url(url);
    (seen, client)
}

fn answer(text: &str) -> Value {
    json!({ "choices": [{ "message": { "role": "assistant", "content": text } }] })
}

fn parsed(items: Value, clarification: Option<&str>) -> Value {
    answer(&json!({ "items": items, "notes": null, "clarification": clarification }).to_string())
}

fn tool(name: &str, args: Value) -> Value {
    json!({ "choices": [{ "message": { "role": "assistant", "content": null, "tool_calls": [
        { "id": format!("call_{name}"), "type": "function",
          "function": { "name": name, "arguments": args.to_string() } }
    ] } }] })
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

/// GET returning raw bytes and content type, for the PDF and QR.
async fn fetch(app: &Router, uri: &str) -> (StatusCode, String, Vec<u8>) {
    let res = app
        .clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let ctype = res
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    (status, ctype, to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec())
}

/// The single pending approval of `action_type`.
async fn pending(app: &Router, action_type: &str) -> Value {
    let (s, list) = call(app, "GET", "/api/approvals", None).await;
    assert_eq!(s, StatusCode::OK);
    let mut found: Vec<Value> = list
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["action_type"] == action_type)
        .cloned()
        .collect();
    assert_eq!(found.len(), 1, "pending {action_type}: {list}");
    found.remove(0)
}

async fn decide(app: &Router, approval_id: &Value, decision: Value) -> Value {
    let uri = format!("/api/approvals/{approval_id}/decision");
    let (s, body) = call(app, "POST", &uri, Some(decision)).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    body
}

/// The customer's newest message from the shop.
async fn last_reply(app: &Router, customer_id: i64) -> Value {
    let (s, thread) = call(app, "GET", &format!("/api/chat/{customer_id}"), None).await;
    assert_eq!(s, StatusCode::OK);
    thread
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["direction"] == "out")
        .cloned()
        .unwrap()
}

async fn chat(app: &Router, customer_id: i64, message: &str) -> Value {
    let body = json!({ "customer_id": customer_id, "message": message });
    let (s, reply) = call(app, "POST", "/api/chat", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{reply}");
    reply
}

#[tokio::test]
async fn five_demo_scenarios_through_the_api() {
    let path = std::env::temp_dir().join(format!("quotient-e2e-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let db: SqlitePool =
        quotient_core::connect(&format!("sqlite://{}", path.display())).await.unwrap();
    quotient_core::seed(&db).await.unwrap();
    settings::set_setting(&db, settings::SHOP_UPI_ID, Some("shreehardware@okicici"))
        .await
        .unwrap();
    // The seed holds enquiries 1-6, so the chat creates 7, 8, 9 and 10 in order.
    let (seen, llm) = mock_groq(vec![
        // Scenario 1, enquiry 7.
        parsed(
            json!([{ "description": "PVC pipe half inch", "quantity": 20, "unit": "pcs" },
                   { "description": "PVC elbow half inch", "quantity": 30, "unit": "pcs" }]),
            None,
        ),
        tool("search_products", json!({ "query": "PVC half inch" })),
        tool("create_quote", json!({ "enquiry_id": 7, "lines": [
            { "product_id": 1, "qty": 20 }, { "product_id": 7, "qty": 30 }] })),
        answer("Quoted 20 PVC pipes and 30 elbows."),
        // Scenario 2, enquiry 8: PPC cement (25) is out of stock.
        parsed(json!([{ "description": "PPC cement", "quantity": 40, "unit": "bag" }]), None),
        tool("search_products", json!({ "query": "PPC cement" })),
        tool("check_stock", json!({ "product_id": 25 })),
        tool("find_substitute", json!({ "product_id": 25, "quantity": 40 })),
        tool("create_quote", json!({ "enquiry_id": 8, "lines": [{ "product_id": 24, "qty": 40 }] })),
        answer("PPC cement is out of stock; quoted OPC 53 grade instead."),
        // Scenario 3, enquiry 9 asks a question; the answer becomes enquiry 10.
        parsed(json!([]), Some("Which blue pipe do you need: the 15 m garden hose or 20 mm conduit?")),
        parsed(json!([{ "description": "garden hose 15 m", "quantity": 10, "unit": "pcs" }]), None),
        tool("search_products", json!({ "query": "garden hose" })),
        tool("create_quote", json!({ "enquiry_id": 10, "lines": [{ "product_id": 5, "qty": 10 }] })),
        answer("Quoted 10 garden hoses."),
    ])
    .await;
    // The test is "on this machine": a loopback peer with no proxy headers.
    let local: std::net::SocketAddr = "127.0.0.1:40000".parse().unwrap();
    let app = router(db.clone(), Some(llm), crate::access::Guard::default())
        .layer(axum::extract::connect_info::MockConnectInfo(local));

    // 1. Normal enquiry -> quote -> owner approves -> customer gets PDF + UPI link.
    let r = chat(&app, 1, "Need 20 PVC pipe half inch and 30 elbow half inch").await;
    assert_eq!((r["enquiry_id"].clone(), r["state"].clone()), (json!(7), json!("awaiting_approval")));
    let a = pending(&app, "send_quote").await;
    // 20 x 180 + 30 x 8 = 3840.00, GST 18% = 691.20, total 4531.20.
    assert_eq!(a["payload"]["quote"]["total_paise"], 453_120);
    decide(&app, &a["id"], json!({ "decision": "approve" })).await;
    let sent = last_reply(&app, 1).await;
    assert!(sent["text"].as_str().unwrap().contains("Total Rs 4531.20"), "{sent}");
    let quote_id = a["payload"]["quote_id"].as_i64().unwrap();
    assert_eq!(sent["pdf_url"], format!("/api/quotes/{quote_id}/pdf"));
    assert!(sent["upi_url"].as_str().unwrap().contains("am=4531.20"));
    let (s, ctype, pdf) = fetch(&app, sent["pdf_url"].as_str().unwrap()).await;
    assert_eq!((s, ctype.as_str()), (StatusCode::OK, "application/pdf"));
    assert!(pdf.starts_with(b"%PDF-1.4"));
    let (s, ctype, _) = fetch(&app, sent["qr_url"].as_str().unwrap()).await;
    assert_eq!((s, ctype.as_str()), (StatusCode::OK, "image/svg+xml"));
    let order_1: i64 = sent["qr_url"].as_str().unwrap().split('/').nth(3).unwrap().parse().unwrap();

    // 2. Out of stock -> substitute -> owner edits the price -> re-planned -> approved.
    let r = chat(&app, 4, "40 bags PPC cement, delivery to site tomorrow").await;
    assert_eq!(r["state"], "awaiting_approval");
    let a = pending(&app, "send_quote").await;
    assert_eq!(a["payload"]["quote"]["lines"][0]["product_id"], 24, "OPC instead of PPC");
    let mut edited = a["payload"].clone();
    edited["lines"] = json!([{ "product_id": 24, "qty": 40, "unit_price_paise": 40_000 }]);
    decide(&app, &a["id"], json!({ "decision": "edit", "payload": edited, "note": "Rs 400 a bag" })).await;
    let replanned = pending(&app, "send_quote").await;
    assert_eq!(replanned["payload"]["replanned_from"], a["id"]);
    // 40 x 400 = 16000.00, GST 28% = 4480.00, total 20480.00.
    assert_eq!(replanned["payload"]["quote"]["total_paise"], 2_048_000);
    decide(&app, &replanned["id"], json!({ "decision": "approve" })).await;
    assert!(last_reply(&app, 4).await["text"].as_str().unwrap().contains("Total Rs 20480.00"));

    // 3. Ambiguous -> clarifying question -> customer answers -> quote -> approved.
    let r = chat(&app, 5, "Bhaiya blue pipe chahiye, 10 piece").await;
    assert_eq!(r["state"], "clarifying");
    assert!(r["reply"]["text"].as_str().unwrap().contains("garden hose"));
    let r = chat(&app, 5, "Garden hose wala, 15 m").await;
    assert_eq!((r["enquiry_id"].clone(), r["state"].clone()), (json!(10), json!("awaiting_approval")));
    let a = pending(&app, "send_quote").await;
    assert_eq!(a["payload"]["quote"]["lines"][0]["product_id"], 5);
    decide(&app, &a["id"], json!({ "decision": "approve" })).await;
    assert_eq!(seen.lock().unwrap().len(), 15, "every scripted model reply was used");

    // 4. Unpaid -> reminder drafted -> owner approves -> sent -> payment received.
    let drafted = scheduler::run_once(&db, 0).await.unwrap();
    assert_eq!(drafted.len(), 3, "one reminder per unpaid order");
    let (_, list) = call(&app, "GET", "/api/approvals", None).await;
    let reminder = list
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["action_type"] == "reminder" && a["payload"]["order_id"] == order_1)
        .cloned()
        .unwrap();
    decide(&app, &reminder["id"], json!({ "decision": "approve" })).await;
    let sent = last_reply(&app, 1).await;
    assert!(sent["text"].as_str().unwrap().starts_with("Hi Ramesh Patil, a gentle reminder"));
    assert!(sent["upi_url"].as_str().unwrap().contains("am=4531.20"));
    let (s, order) =
        call(&app, "POST", &format!("/api/orders/{order_1}/paid"), Some(json!({ "reference": "412345678901" })))
            .await;
    assert_eq!((s, order["status"].clone(), order["payment_status"].clone()), (StatusCode::OK, json!("confirmed"), json!("paid")));
    let (s, _) = call(&app, "GET", &format!("/api/orders/{order_1}/payment-link"), None).await;
    assert_eq!(s, StatusCode::CONFLICT, "no new link once paid");

    // 5. Audit log and metrics show the run.
    let (s, log) = call(&app, "GET", "/api/audit?limit=500", None).await;
    assert_eq!(s, StatusCode::OK);
    let actions: Vec<&str> = log.as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    for expected in [
        "chat.received",
        "enquiry.parsed",
        "tool.find_substitute",
        "approval.requested",
        "approval.approved",
        "approval.edited",
        "quote.replanned",
        "order.paid",
        "followup.drafted",
        "followup.sent",
        "chat.sent",
        "enquiry.timing",
    ] {
        assert!(actions.contains(&expected), "missing {expected} in {actions:?}");
    }
    let (s, m) = call(&app, "GET", "/api/metrics", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((m["time"]["enquiries"].clone(), m["time"]["quoted"].clone()), (json!(4), json!(3)));
    assert!(m["time"]["saved_minutes"].as_f64().unwrap() > 30.0, "{m}");
    let r = &m["recovered"];
    assert_eq!(
        (r["substitutes_offered"].clone(), r["clarifications"].clone(), r["replanned"].clone()),
        (json!(1), json!(1), json!(1))
    );
    // 3 quotes + 1 re-planned quote + 3 reminders went to the owner.
    let a = &m["actions"];
    assert_eq!((a["needed_approval"].clone(), a["edited"].clone()), (json!(7), json!(1)));
    let o = &m["orders"];
    assert_eq!((o["total"].clone(), o["paid"].clone(), o["paid_paise"].clone()), (json!(3), json!(1), json!(453_120)));
}
