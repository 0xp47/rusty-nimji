use crate::config::ServerConfig;
use crate::telemetry::TelemetryStore;
use nimji_core::{NimjiClient, SessionManager};
use serde::Serialize;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;

/// Live metadata about the connected Rusty Nimji browser extension bridge.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ExtensionConnectionInfo {
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    pub auto_sync: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_connected_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sync_at_ms: Option<u64>,
}

/// Shared application state injected into every Axum route handler.
#[derive(Clone)]
pub struct AppState {
    pub client: NimjiClient,
    pub sessions: Arc<SessionManager>,
    pub server_config: Arc<ServerConfig>,
    pub extension: Arc<RwLock<ExtensionConnectionInfo>>,
    pub telemetry: Arc<TelemetryStore>,
}

impl AppState {
    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}
