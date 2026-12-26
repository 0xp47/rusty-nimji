use axum::body::Body;
use axum::http::{Request, StatusCode};
use nimji_api::config::ServerConfig;
use nimji_api::routes::build_router;
use nimji_api::routes::extension::upsert_env_credentials;
use nimji_api::state::{AppState, ExtensionConnectionInfo};
use nimji_api::telemetry::TelemetryStore;
use nimji_core::config::load_config;
use nimji_core::{NimjiClient, SessionManager};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;
use tower::ServiceExt;

fn test_app_with_options(
    api_key: Option<String>,
    allow_env_sync: bool,
    with_credentials: bool,
) -> (axum::Router, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-api-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&tmp);
    let overrides = if with_credentials {
        HashMap::from([
            ("COOKIES".into(), "SID=s; HSID=h; __Secure-1PSID=p".into()),
            ("AT_TOKEN".into(), "tok".into()),
            ("F_SID".into(), "123".into()),
        ])
    } else {
        HashMap::from([
            ("COOKIES".into(), "".into()),
            ("AT_TOKEN".into(), "".into()),
            ("F_SID".into(), "".into()),
        ])
    };
    let cfg = load_config(Some(&tmp), Some(&overrides)).unwrap();
    let client = NimjiClient::new_allow_empty(cfg).unwrap();
    let state = AppState {
        client,
        sessions: Arc::new(SessionManager::in_memory()),
        server_config: Arc::new(ServerConfig {
            service_name: "rusty-nimji".into(),
            environment: "LOCAL".into(),
            host: "127.0.0.1".into(),
            port: 8787,
            api_key,
            cors_origins: vec!["*".into()],
            image_dir: tmp.join("images"),
            session_dir: None,
            max_upload_mb: 25,
            keepalive_enabled: false,
            keepalive_interval_minutes: 10,
            allow_env_sync,
            env_file_path: tmp.join(".env"),
            image_gen_prompt_prefix: "Create an image of:".into(),
            image_search_prompt_prefix: "Search Google for images of:".into(),
        }),
        extension: Arc::new(RwLock::new(ExtensionConnectionInfo::default())),
        telemetry: Arc::new(TelemetryStore::new()),
    };
    (build_router(state), tmp)
}

fn test_app(api_key: Option<String>) -> axum::Router {
    test_app_with_options(api_key, false, true).0
}

async fn body_json(res: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn health_endpoint_is_public_and_returns_ok() {
    let app = test_app(Some("secret-key".into()));
    let res = app
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let json = body_json(res).await;
    assert_eq!(json["ok"], true);
    assert_eq!(json["data"]["service"], "rusty-nimji");
}

#[tokio::test]
async fn api_key_middleware_protects_api_v1_routes() {
    let app = test_app(Some("my-secret-key".into()));

    // Missing key -> 401
    let res1 = app
        .clone()
        .oneshot(
            Request::get("/api/v1/sessions/demo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res1.status(), StatusCode::UNAUTHORIZED);
    let j1 = body_json(res1).await;
    assert_eq!(j1["ok"], false);
    assert_eq!(j1["error"]["code"], "UNAUTHORIZED");

    // Valid Bearer token -> 200
    let res2 = app
        .clone()
        .oneshot(
            Request::get("/api/v1/sessions/demo")
                .header("authorization", "Bearer my-secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res2.status(), StatusCode::OK);

    // Valid X-API-Key header -> 200
    let res3 = app
        .oneshot(
            Request::get("/api/v1/sessions/demo")
                .header("x-api-key", "my-secret-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res3.status(), StatusCode::OK);
}

#[tokio::test]
async fn chat_rejects_empty_prompt_and_session_and_sync_validation() {
    let app = test_app(None);

    let bad = app
        .clone()
        .oneshot(
            Request::post("/api/v1/chat")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "prompt": "   " }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let bad_json = body_json(bad).await;
    assert_eq!(bad_json["error"]["code"], "BAD_REQUEST");

    let del_res = app
        .clone()
        .oneshot(
            Request::delete("/api/v1/sessions/demo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_res.status(), StatusCode::OK);
    let del_json = body_json(del_res).await;
    assert_eq!(del_json["data"]["cleared"], true);

    // /api/v1/auth/sync rejects incomplete credentials with 400 BAD_REQUEST
    let sync_bad = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/sync")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "cookies": "", "at_token": "a", "f_sid": "1" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sync_bad.status(), StatusCode::BAD_REQUEST);

    // PATCH /api/v1/sessions/demo updates metadata locally and rejects empty payloads
    let patch_empty = app
        .clone()
        .oneshot(
            Request::patch("/api/v1/sessions/demo")
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_empty.status(), StatusCode::BAD_REQUEST);

    let patch_ok = app
        .clone()
        .oneshot(
            Request::patch("/api/v1/sessions/demo")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "title": "My Renamed Chat", "pinned": true, "sync_remote": false })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_ok.status(), StatusCode::OK);
    let patch_json = body_json(patch_ok).await;
    assert_eq!(patch_json["data"]["title"], "My Renamed Chat");
    assert_eq!(patch_json["data"]["pinned"], true);

    // POST /api/v1/sessions/demo/undo & /redo on empty session report changed: false cleanly
    let undo_res = app
        .clone()
        .oneshot(
            Request::post("/api/v1/sessions/demo/undo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(undo_res.status(), StatusCode::OK);
    assert_eq!(body_json(undo_res).await["data"]["changed"], false);

    let redo_res = app
        .oneshot(
            Request::post("/api/v1/sessions/demo/redo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(redo_res.status(), StatusCode::OK);
    assert_eq!(body_json(redo_res).await["data"]["changed"], false);
}

#[tokio::test]
async fn extension_connect_and_status_track_bridge_state() {
    let (app, _tmp) = test_app_with_options(Some("ext-secret".into()), true, false);

    // Before connecting: connected=false, credentials_configured=false, allow_env_sync=true
    let before = app
        .clone()
        .oneshot(
            Request::get("/api/v1/extension/status?probe=false")
                .header("authorization", "Bearer ext-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(before.status(), StatusCode::OK);
    let b_json = body_json(before).await;
    assert_eq!(b_json["data"]["allow_env_sync"], true);
    assert_eq!(b_json["data"]["api_key_required"], true);
    assert_eq!(b_json["data"]["credentials_configured"], false);
    assert_eq!(b_json["data"]["extension"]["connected"], false);

    // Extension connects via POST /api/v1/extension/connect
    let conn = app
        .clone()
        .oneshot(
            Request::post("/api/v1/extension/connect")
                .header("authorization", "Bearer ext-secret")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "extension_id": "abc123",
                        "extension_version": "1.0.0",
                        "browser": "Chrome",
                        "auto_sync": true,
                        "probe": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conn.status(), StatusCode::OK);
    let c_json = body_json(conn).await;
    assert_eq!(c_json["data"]["extension"]["connected"], true);
    assert_eq!(c_json["data"]["extension"]["extension_version"], "1.0.0");
    assert_eq!(c_json["data"]["extension"]["auto_sync"], true);
    assert!(c_json["data"]["extension"]["last_connected_at_ms"].is_u64());

    // Calling /api/v1/chat before credentials are synced returns 503 MISSING_CONFIG
    let chat_res = app
        .clone()
        .oneshot(
            Request::post("/api/v1/chat")
                .header("authorization", "Bearer ext-secret")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "prompt": "Hello" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let chat_json = body_json(chat_res).await;
    assert_eq!(chat_json["error"]["code"], "MISSING_CONFIG");

    // Calling /api/v1/models before credentials are synced returns 503 MISSING_CONFIG
    let models_res = app
        .oneshot(
            Request::get("/api/v1/models")
                .header("authorization", "Bearer ext-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(models_res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let models_json = body_json(models_res).await;
    assert_eq!(models_json["error"]["code"], "MISSING_CONFIG");
}

#[tokio::test]
async fn upsert_env_credentials_preserves_existing_server_settings() {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-env-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let env_path = tmp.join(".env");
    std::fs::write(
        &env_path,
        "# Server config\nHOST=127.0.0.1\nPORT=8787\nAPI_KEY=keep-me\nALLOW_ENV_SYNC=true\nCOOKIES='old'\n",
    )
    .unwrap();

    upsert_env_credentials(
        &env_path,
        "SID=new; HSID=new",
        "AT_NEW",
        "-999",
        Some("bl_v2"),
    )
    .await
    .unwrap();

    let updated = std::fs::read_to_string(&env_path).unwrap();
    assert!(updated.contains("HOST=127.0.0.1"));
    assert!(updated.contains("PORT=8787"));
    assert!(updated.contains("API_KEY=keep-me"));
    assert!(updated.contains("ALLOW_ENV_SYNC=true"));
    assert!(updated.contains("COOKIES='SID=new; HSID=new'"));
    assert!(updated.contains("AT_TOKEN='AT_NEW'"));
    assert!(updated.contains("F_SID='-999'"));
    assert!(updated.contains("BL_PARAM='bl_v2'"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn operations_dashboard_and_telemetry_endpoints_serve_cleanly() {
    let app = test_app(Some("dash-secret".into()));

    // GET / returns HTML dashboard
    let html_res = app
        .clone()
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(html_res.status(), StatusCode::OK);
    let html_bytes = axum::body::to_bytes(html_res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let html = String::from_utf8_lossy(&html_bytes);
    assert!(html.contains("Rusty Nimji"));
    assert!(html.contains("/assets/dashboard.js"));
    assert!(html.contains("href=\"/chat\""));

    // GET /chat returns embedded Chat Workspace UI
    let chat_ui_res = app
        .clone()
        .oneshot(Request::get("/chat").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(chat_ui_res.status(), StatusCode::OK);
    let chat_ui_bytes = axum::body::to_bytes(chat_ui_res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let chat_ui = String::from_utf8_lossy(&chat_ui_bytes);
    assert!(chat_ui.contains("Rusty Nimji"));
    assert!(chat_ui.contains("/api/v1/chat/stream"));

    // GET /telemetry returns real structured metrics without leaking secrets
    let tel_res = app
        .clone()
        .oneshot(Request::get("/telemetry").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(tel_res.status(), StatusCode::OK);
    let tel_json = body_json(tel_res).await;
    assert_eq!(tel_json["ok"], true);
    assert_eq!(tel_json["data"]["system"]["service"], "rusty-nimji");
    assert_eq!(tel_json["data"]["system"]["rust_edition"], "2024");
    assert_eq!(tel_json["data"]["subsystems"].as_array().unwrap().len(), 7);
    let raw_tel = tel_json.to_string();
    assert!(!raw_tel.contains("dash-secret"));
    assert!(!raw_tel.contains("SID=s"));

    // Telemetry normalizes random 404 probes into a single bucket so endpoint cardinality stays bounded
    for i in 0..25 {
        let _ = app
            .clone()
            .oneshot(
                Request::get(format!("/random-scanner-probe-{i}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
    }
    let tel_after = app
        .oneshot(Request::get("/telemetry").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let tel_after_json = body_json(tel_after).await;
    let endpoints = tel_after_json["data"]["endpoints"].as_array().unwrap();
    assert!(endpoints.len() <= 10);
    assert!(
        endpoints
            .iter()
            .any(|e| e["path"] == "/* (404)" && e["hits"] == 25)
    );
}

#[tokio::test]
async fn rewind_out_of_range_reports_changed_false() {
    let app = test_app(None);
    let res = app
        .oneshot(
            Request::post("/api/v1/sessions/empty-sess/rewind")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "turn_index": 5 }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let j = body_json(res).await;
    assert_eq!(j["data"]["changed"], false);
}
