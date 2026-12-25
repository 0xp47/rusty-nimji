use crate::error::{ApiError, ApiOk};
use crate::routes::extension::upsert_env_credentials;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;
use nimji_core::{NimjiAuth, SessionAuthStatus};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub struct HealthResponse {
    pub service: String,
    pub version: &'static str,
    pub status: &'static str,
}

#[derive(Debug, Deserialize)]
pub struct SyncAuthRequest {
    pub cookies: String,
    pub at_token: String,
    pub f_sid: String,
    #[serde(default)]
    pub bl_param: Option<String>,
    /// When `true` and `ALLOW_ENV_SYNC=true` on the server, also persists the credentials to `.env`.
    #[serde(default)]
    pub persist_env: bool,
}

#[derive(Debug, Serialize)]
pub struct SyncAuthResponse {
    pub updated_in_memory: bool,
    pub persisted_to_env: bool,
    pub auth_status: SessionAuthStatus,
}

/// `GET /health` — liveness probe.
pub async fn health(State(state): State<AppState>) -> Json<ApiOk<HealthResponse>> {
    ApiOk::new(HealthResponse {
        service: state.server_config.service_name.clone(),
        version: env!("CARGO_PKG_VERSION"),
        status: "ok",
    })
}

/// `GET /api/v1/auth/status` — checks whether Gemini session cookies are signed in.
pub async fn auth_status(State(state): State<AppState>) -> Json<ApiOk<SessionAuthStatus>> {
    let started = std::time::Instant::now();
    let status = state.client.check_session().await;
    state
        .telemetry
        .record_auth_probe(status.clone(), started.elapsed().as_secs_f64() * 1000.0)
        .await;
    ApiOk::new(status)
}

/// `POST /api/v1/auth/refresh` — runs `RotateCookies` + probes `gemini.google.com/app`
/// and refreshes in-memory session tokens when signed in.
pub async fn auth_refresh(State(state): State<AppState>) -> Json<ApiOk<SessionAuthStatus>> {
    let started = std::time::Instant::now();
    let status = state.client.refresh_session().await;
    state
        .telemetry
        .record_auth_probe(status.clone(), started.elapsed().as_secs_f64() * 1000.0)
        .await;
    ApiOk::new(status)
}

/// `POST /api/v1/auth/sync` — hot-swaps Gemini credentials in memory (e.g. from the Rusty Nimji
/// browser extension) without restarting the server, and immediately verifies signed-in status.
pub async fn auth_sync(
    State(state): State<AppState>,
    Json(req): Json<SyncAuthRequest>,
) -> Result<Json<ApiOk<SyncAuthResponse>>, ApiError> {
    let cookies = req.cookies.trim().to_string();
    let at_token = req.at_token.trim().to_string();
    let f_sid = req.f_sid.trim().to_string();
    if cookies.is_empty() || at_token.is_empty() || f_sid.is_empty() {
        return Err(ApiError::bad_request(
            "Fields 'cookies', 'at_token', and 'f_sid' are all required",
        ));
    }

    let bl_param = req
        .bl_param
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let auth = NimjiAuth {
        cookies: cookies.clone(),
        at_token: at_token.clone(),
        f_sid: f_sid.clone(),
    };

    let started = std::time::Instant::now();
    let auth_status = state
        .client
        .update_credentials(auth, bl_param.clone())
        .await?;
    state
        .telemetry
        .record_auth_probe(
            auth_status.clone(),
            started.elapsed().as_secs_f64() * 1000.0,
        )
        .await;

    let mut persisted_to_env = false;
    if req.persist_env && state.server_config.allow_env_sync {
        upsert_env_credentials(
            &state.server_config.env_file_path,
            &cookies,
            &at_token,
            &f_sid,
            bl_param.as_deref(),
        )
        .await
        .map_err(|e| ApiError::internal(format!("Failed writing .env: {e}")))?;
        persisted_to_env = true;
    }

    {
        let mut ext = state.extension.write().await;
        let now = AppState::now_ms();
        ext.connected = true;
        ext.last_connected_at_ms = Some(now);
        ext.last_sync_at_ms = Some(now);
    }

    Ok(ApiOk::new(SyncAuthResponse {
        updated_in_memory: true,
        persisted_to_env,
        auth_status,
    }))
}
