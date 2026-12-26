use crate::error::{ApiError, ApiOk};
use crate::state::{AppState, ExtensionConnectionInfo};
use axum::Json;
use axum::extract::{Query, State};
use nimji_core::{NimjiAuth, SessionAuthStatus};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;
use tokio::sync::Mutex;
use uuid::Uuid;

fn env_write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Debug, Deserialize, Default)]
pub struct ExtensionStatusQuery {
    /// Set `?probe=false` to skip probing `gemini.google.com/app` for a sub-millisecond check.
    #[serde(default = "default_probe")]
    pub probe: bool,
}

fn default_probe() -> bool {
    true
}

#[derive(Debug, Deserialize, Default)]
pub struct ExtensionConnectRequest {
    #[serde(default)]
    pub extension_id: Option<String>,
    #[serde(default)]
    pub extension_version: Option<String>,
    #[serde(default)]
    pub browser: Option<String>,
    #[serde(default)]
    pub auto_sync: Option<bool>,
    #[serde(default = "default_probe")]
    pub probe: bool,
}

#[derive(Debug, Deserialize)]
pub struct ExtensionSyncRequest {
    pub cookies: String,
    pub at_token: String,
    pub f_sid: String,
    #[serde(default)]
    pub bl_param: Option<String>,
    /// When `true` and `ALLOW_ENV_SYNC=true` on the server, safely upserts credentials in `.env`.
    #[serde(default)]
    pub persist_env: bool,
    #[serde(default)]
    pub extension_id: Option<String>,
    #[serde(default)]
    pub extension_version: Option<String>,
    #[serde(default)]
    pub browser: Option<String>,
    #[serde(default)]
    pub auto_sync: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct ExtensionStatusResponse {
    pub service: String,
    pub version: &'static str,
    pub api_base_url: String,
    pub api_key_required: bool,
    pub allow_env_sync: bool,
    pub keepalive_enabled: bool,
    pub keepalive_interval_minutes: u64,
    pub credentials_configured: bool,
    pub extension: ExtensionConnectionInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_status: Option<SessionAuthStatus>,
}

#[derive(Debug, Serialize)]
pub struct ExtensionSyncResponse {
    pub updated_in_memory: bool,
    pub persisted_to_env: bool,
    pub allow_env_sync: bool,
    pub extension: ExtensionConnectionInfo,
    pub auth_status: SessionAuthStatus,
}

fn clean_opt(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn format_env_single_quoted(value: &str) -> String {
    let clean = value.replace(['\r', '\n'], "").trim().to_string();
    format!("'{}'", clean.replace('\'', "'\\''"))
}

/// Safely updates or inserts specific keys in an existing `.env` file while preserving
/// all unrelated configuration lines (such as `HOST`, `PORT`, `API_KEY`, `CORS_ORIGINS`, `ALLOW_ENV_SYNC`).
pub async fn upsert_env_credentials(
    path: &Path,
    cookies: &str,
    at_token: &str,
    f_sid: &str,
    bl_param: Option<&str>,
) -> std::io::Result<()> {
    let _write_guard = env_write_lock().lock().await;

    let mut updates: Vec<(&str, String)> = vec![
        ("COOKIES", format_env_single_quoted(cookies)),
        ("AT_TOKEN", format_env_single_quoted(at_token)),
        ("F_SID", format_env_single_quoted(f_sid)),
    ];
    if let Some(bl) = bl_param.map(str::trim).filter(|s| !s.is_empty()) {
        updates.push(("BL_PARAM", format_env_single_quoted(bl)));
    }

    let existing = match tokio::fs::read_to_string(path).await {
        Ok(raw) => raw.strip_prefix('\u{FEFF}').unwrap_or(&raw).to_string(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };

    let mut seen: HashSet<&str> = HashSet::new();
    let mut output_lines: Vec<String> = Vec::new();

    for line in existing.lines() {
        let trimmed = line.trim();
        let mut replaced = false;
        if !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && let Some(eq_idx) = trimmed.find('=')
        {
            let key = trimmed[..eq_idx].trim();
            for (upd_key, upd_val) in &updates {
                if key == *upd_key {
                    if seen.insert(upd_key) {
                        output_lines.push(format!("{upd_key}={upd_val}"));
                    }
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            output_lines.push(line.to_string());
        }
    }

    for (upd_key, upd_val) in &updates {
        if !seen.contains(upd_key) {
            output_lines.push(format!("{upd_key}={upd_val}"));
        }
    }

    let content = format!("{}\n", output_lines.join("\n"));
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = parent.join(format!(".env.tmp.{}", Uuid::new_v4().simple()));
    tokio::fs::write(&tmp_path, content).await?;
    if let Err(err) = tokio::fs::rename(&tmp_path, path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(err);
    }
    Ok(())
}

async fn build_status_response(state: &AppState, probe: bool) -> ExtensionStatusResponse {
    let credentials_configured = state.client.has_credentials().await;
    let auth_status = if probe {
        Some(state.client.check_session().await)
    } else {
        None
    };
    let extension = state.extension.read().await.clone();

    let display_host = if state.server_config.host == "0.0.0.0" {
        "127.0.0.1"
    } else {
        state.server_config.host.as_str()
    };

    ExtensionStatusResponse {
        service: state.server_config.service_name.clone(),
        version: env!("CARGO_PKG_VERSION"),
        api_base_url: format!("http://{}:{}", display_host, state.server_config.port),
        api_key_required: state.server_config.api_key.is_some(),
        allow_env_sync: state.server_config.allow_env_sync,
        keepalive_enabled: state.server_config.keepalive_enabled,
        keepalive_interval_minutes: state.server_config.keepalive_interval_minutes,
        credentials_configured,
        extension,
        auth_status,
    }
}

/// `GET /api/v1/extension/status` — inspect server capabilities and browser extension bridge status.
pub async fn extension_status(
    State(state): State<AppState>,
    Query(query): Query<ExtensionStatusQuery>,
) -> Json<ApiOk<ExtensionStatusResponse>> {
    ApiOk::new(build_status_response(&state, query.probe).await)
}

/// `POST /api/v1/extension/connect` — handshake / connection check from the Rusty Nimji browser extension.
pub async fn extension_connect(
    State(state): State<AppState>,
    Json(req): Json<ExtensionConnectRequest>,
) -> Json<ApiOk<ExtensionStatusResponse>> {
    {
        let mut ext = state.extension.write().await;
        ext.connected = true;
        if let Some(id) = clean_opt(req.extension_id) {
            ext.extension_id = Some(id);
        }
        if let Some(ver) = clean_opt(req.extension_version) {
            ext.extension_version = Some(ver);
        }
        if let Some(browser) = clean_opt(req.browser) {
            ext.browser = Some(browser);
        }
        if let Some(auto_sync) = req.auto_sync {
            ext.auto_sync = auto_sync;
        }
        ext.last_connected_at_ms = Some(AppState::now_ms());
    }

    ApiOk::new(build_status_response(&state, req.probe).await)
}

/// `POST /api/v1/extension/sync` — push signed-in Gemini credentials from the extension into `rusty-nimji`.
pub async fn extension_sync(
    State(state): State<AppState>,
    Json(req): Json<ExtensionSyncRequest>,
) -> Result<Json<ApiOk<ExtensionSyncResponse>>, ApiError> {
    let cookies = req.cookies.trim().to_string();
    let at_token = req.at_token.trim().to_string();
    let f_sid = req.f_sid.trim().to_string();
    if cookies.is_empty() || at_token.is_empty() || f_sid.is_empty() {
        return Err(ApiError::bad_request(
            "Fields 'cookies', 'at_token', and 'f_sid' are all required",
        ));
    }

    let bl_param = clean_opt(req.bl_param);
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

    let extension = {
        let mut ext = state.extension.write().await;
        let now = AppState::now_ms();
        ext.connected = true;
        if let Some(id) = clean_opt(req.extension_id) {
            ext.extension_id = Some(id);
        }
        if let Some(ver) = clean_opt(req.extension_version) {
            ext.extension_version = Some(ver);
        }
        if let Some(browser) = clean_opt(req.browser) {
            ext.browser = Some(browser);
        }
        if let Some(auto_sync) = req.auto_sync {
            ext.auto_sync = auto_sync;
        }
        ext.last_connected_at_ms = Some(now);
        ext.last_sync_at_ms = Some(now);
        ext.clone()
    };

    state
        .telemetry
        .push_event(
            if auth_status.signed_in { "ok" } else { "warn" },
            "extension",
            format!(
                "Extension synced credentials (signed_in={}, persisted_env={})",
                auth_status.signed_in, persisted_to_env
            ),
            Some(started.elapsed().as_secs_f64() * 1000.0),
        )
        .await;

    Ok(ApiOk::new(ExtensionSyncResponse {
        updated_in_memory: true,
        persisted_to_env,
        allow_env_sync: state.server_config.allow_env_sync,
        extension,
        auth_status,
    }))
}
