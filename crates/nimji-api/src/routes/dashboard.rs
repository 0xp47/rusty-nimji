use crate::error::ApiOk;
use crate::state::AppState;
use crate::telemetry::TelemetrySnapshot;
use axum::Json;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::IntoResponse;

const DASHBOARD_HTML: &str = include_str!("../../assets/dashboard.html");
const DASHBOARD_CSS: &str = include_str!("../../assets/dashboard.css");
const DASHBOARD_JS: &str = include_str!("../../assets/dashboard.js");
const CHAT_HTML: &str = include_str!("../../../../chat.html");
const LOGO_PNG: &[u8] = include_bytes!("../../../../extension/assets/icon48.png");

/// `GET /` — Serves the built-in Rusty Nimji Operations & Observability Console.
pub async fn index() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        DASHBOARD_HTML,
    )
}

/// `GET /chat` — Serves the embedded Rusty Nimji Chat Workspace UI.
pub async fn chat_ui() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        CHAT_HTML,
    )
}

/// `GET /assets/dashboard.css` — Embedded dashboard stylesheet.
pub async fn stylesheet() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/css; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        DASHBOARD_CSS,
    )
}

/// `GET /assets/dashboard.js` — Embedded dashboard client script.
pub async fn script() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (CACHE_CONTROL, "no-cache"),
        ],
        DASHBOARD_JS,
    )
}

/// `GET /assets/logo.png` — Embedded Rusty Nimji logo mark.
pub async fn logo() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "image/png"),
            (CACHE_CONTROL, "public, max-age=86400"),
        ],
        LOGO_PNG,
    )
}

/// `GET /telemetry` & `GET /api/v1/telemetry` — Live observability JSON snapshot (no secrets).
pub async fn telemetry_snapshot(State(state): State<AppState>) -> Json<ApiOk<TelemetrySnapshot>> {
    let snap = state.telemetry.snapshot(&state).await;
    ApiOk::new(snap)
}

/// `POST /telemetry/probe` & `POST /api/v1/telemetry/probe` — Runs an active Gemini & system probe.
pub async fn telemetry_probe(State(state): State<AppState>) -> Json<ApiOk<TelemetrySnapshot>> {
    let snap = state.telemetry.run_live_probe(&state).await;
    ApiOk::new(snap)
}
