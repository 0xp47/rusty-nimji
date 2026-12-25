pub mod chat;
pub mod dashboard;
pub mod extension;
pub mod health;
pub mod images;
pub mod models;

use crate::middleware::{api_key_auth, telemetry_middleware};
use crate::state::AppState;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, Method};
use axum::middleware;
use axum::routing::{delete, get, patch, post};
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

/// Builds the complete Axum router with built-in operations dashboard (`/`),
/// live telemetry (`/telemetry`), CORS, request tracing, optional API-key auth,
/// static image serving (`/images/*`), and all `/api/v1/*` JSON/SSE routes.
pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state.server_config.cors_origins);

    let api_v1 = Router::new()
        .route("/auth/status", get(health::auth_status))
        .route("/auth/refresh", post(health::auth_refresh))
        .route("/auth/sync", post(health::auth_sync))
        .route("/extension/status", get(extension::extension_status))
        .route("/extension/connect", post(extension::extension_connect))
        .route("/extension/sync", post(extension::extension_sync))
        .route("/telemetry", get(dashboard::telemetry_snapshot))
        .route("/telemetry/probe", post(dashboard::telemetry_probe))
        .route("/models", get(models::list_models))
        .route("/chat", post(chat::chat))
        .route("/chat/stream", post(chat::chat_stream))
        .route("/sessions/{id}", get(chat::get_session))
        .route("/sessions/{id}", patch(chat::update_session))
        .route("/sessions/{id}", delete(chat::delete_session))
        .route("/sessions/{id}/undo", post(chat::undo_session))
        .route("/sessions/{id}/redo", post(chat::redo_session))
        .route("/sessions/{id}/rewind", post(chat::rewind_session))
        .route("/images/upload", post(images::upload_multipart))
        .route("/images/upload/base64", post(images::upload_base64))
        .route("/images/generate", post(images::generate_image))
        .route("/images/search", post(images::search_images))
        .layer(middleware::from_fn_with_state(state.clone(), api_key_auth));

    let max_body_bytes = state.server_config.max_upload_bytes();
    Router::new()
        .route("/", get(dashboard::index))
        .route("/chat", get(dashboard::chat_ui))
        .route("/assets/dashboard.css", get(dashboard::stylesheet))
        .route("/assets/dashboard.js", get(dashboard::script))
        .route("/assets/logo.png", get(dashboard::logo))
        .route("/telemetry", get(dashboard::telemetry_snapshot))
        .route("/telemetry/probe", post(dashboard::telemetry_probe))
        .route("/health", get(health::health))
        .nest("/api/v1", api_v1)
        .nest_service("/images", ServeDir::new(&state.server_config.image_dir))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            telemetry_middleware,
        ))
        .layer(DefaultBodyLimit::max(max_body_bytes))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn build_cors_layer(origins: &[String]) -> CorsLayer {
    let base = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any);

    if origins.is_empty() || origins.iter().any(|o| o == "*") {
        base.allow_origin(Any)
    } else {
        let parsed: Vec<HeaderValue> = origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o).ok())
            .collect();
        base.allow_origin(parsed)
    }
}
