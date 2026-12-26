use crate::state::AppState;
use nimji_core::SessionAuthStatus;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;

const MAX_LATENCY_SAMPLES: usize = 512;
const MAX_EVENTS: usize = 120;
const MAX_TRACKED_ENDPOINTS: usize = 64;
const TIMELINE_SLOTS: usize = 60;
const RPM_WINDOW_MS: u64 = 60_000;

#[derive(Debug, Clone, Serialize)]
pub struct EventRecord {
    pub id: u64,
    pub timestamp_ms: u64,
    pub level: String,
    pub category: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EndpointMetric {
    pub method: String,
    pub path: String,
    pub hits: u64,
    pub ok_count: u64,
    pub err_count: u64,
    pub avg_latency_ms: f64,
    pub last_status: u16,
    pub last_seen_ms: u64,
}

#[derive(Debug, Clone)]
struct EndpointAccum {
    method: String,
    path: String,
    hits: u64,
    ok_count: u64,
    err_count: u64,
    total_latency_ms: f64,
    last_status: u16,
    last_seen_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimelineBar {
    pub minute_epoch: u64,
    pub timestamp_ms: u64,
    /// `"operational" | "degraded" | "outage" | "standby" | "empty"`
    pub status: String,
    pub checks: u32,
    pub errors: u32,
    pub avg_latency_ms: f64,
}

#[derive(Debug, Clone)]
struct BucketAccum {
    minute_epoch: u64,
    status: String,
    checks: u32,
    errors: u32,
    total_latency_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubsystemReport {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// `"operational" | "degraded" | "outage" | "standby"`
    pub status: String,
    pub uptime_pct: f64,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
    pub timeline: Vec<TimelineBar>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemOverview {
    pub service: String,
    pub environment: String,
    pub version: &'static str,
    pub rust_edition: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub cpu_cores: usize,
    pub pid: u32,
    pub boot_time_ms: u64,
    pub uptime_secs: u64,
    pub overall_status: String,
    pub overall_label: String,
    pub bind_addr: String,
    pub api_key_required: bool,
    pub allow_env_sync: bool,
    pub keepalive_enabled: bool,
    pub keepalive_interval_minutes: u64,
    pub max_upload_mb: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrafficKpi {
    pub total_requests: u64,
    pub requests_per_min: usize,
    pub status_2xx: u64,
    pub status_4xx: u64,
    pub status_5xx: u64,
    pub success_rate_pct: f64,
    pub avg_latency_ms: f64,
    pub p50_latency_ms: f64,
    pub p95_latency_ms: f64,
    pub p99_latency_ms: f64,
    pub active_streams: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryKpi {
    pub rss_bytes: u64,
    pub rss_mb: f64,
    pub virtual_bytes: u64,
    pub virtual_mb: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct StorageKpi {
    pub active_sessions: usize,
    pub session_persistence: String,
    pub generated_images: usize,
    pub searched_images: usize,
    pub total_images: usize,
    pub total_image_bytes: u64,
    pub total_image_mb: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuthKpi {
    pub credentials_configured: bool,
    pub signed_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bl_param: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_probe_latency_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_probe_at_ms: Option<u64>,
    pub keepalive_runs: u64,
    pub keepalive_failures: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_keepalive_latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetrySnapshot {
    pub generated_at_ms: u64,
    pub system: SystemOverview,
    pub traffic: TrafficKpi,
    pub memory: MemoryKpi,
    pub storage: StorageKpi,
    pub auth: AuthKpi,
    pub extension: crate::state::ExtensionConnectionInfo,
    pub subsystems: Vec<SubsystemReport>,
    pub endpoints: Vec<EndpointMetric>,
    pub events: Vec<EventRecord>,
}

#[derive(Default)]
struct InnerState {
    total_requests: u64,
    status_2xx: u64,
    status_4xx: u64,
    status_5xx: u64,
    recent_request_ms: VecDeque<u64>,
    latencies_ms: VecDeque<f64>,
    endpoints: BTreeMap<String, EndpointAccum>,
    events: VecDeque<EventRecord>,
    timelines: BTreeMap<&'static str, VecDeque<BucketAccum>>,
    last_auth_status: Option<SessionAuthStatus>,
    last_auth_latency_ms: Option<f64>,
    last_auth_checked_ms: Option<u64>,
    stream_requests: u64,
    stream_errors: u64,
    stream_total_latency_ms: f64,
    media_requests: u64,
    media_errors: u64,
    media_total_latency_ms: f64,
    keepalive_runs: u64,
    keepalive_failures: u64,
    last_keepalive_latency_ms: Option<f64>,
    last_keepalive_ok: Option<bool>,
}

/// Real-time in-process observability & operations telemetry store for `rusty-nimji`.
pub struct TelemetryStore {
    boot_instant: Instant,
    boot_time_ms: u64,
    event_seq: AtomicU64,
    active_streams: AtomicUsize,
    inner: RwLock<InnerState>,
}

impl Default for TelemetryStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryStore {
    pub fn new() -> Self {
        let now = now_ms();
        Self {
            boot_instant: Instant::now(),
            boot_time_ms: now,
            event_seq: AtomicU64::new(1),
            active_streams: AtomicUsize::new(0),
            inner: RwLock::new(InnerState::default()),
        }
    }

    pub fn inc_active_streams(&self) {
        self.active_streams.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_active_streams(&self) {
        self.active_streams.fetch_sub(1, Ordering::Relaxed);
    }

    pub async fn push_event(
        &self,
        level: &str,
        category: &str,
        message: impl Into<String>,
        latency_ms: Option<f64>,
    ) {
        let id = self.event_seq.fetch_add(1, Ordering::Relaxed);
        let rec = EventRecord {
            id,
            timestamp_ms: now_ms(),
            level: level.to_string(),
            category: category.to_string(),
            message: message.into(),
            method: None,
            path: None,
            status: None,
            latency_ms: latency_ms.map(round2),
        };
        let mut guard = self.inner.write().await;
        guard.events.push_front(rec);
        while guard.events.len() > MAX_EVENTS {
            guard.events.pop_back();
        }
    }

    pub async fn record_http_request(
        &self,
        method: &str,
        path: &str,
        status: u16,
        latency_ms: f64,
    ) {
        let now = now_ms();
        let minute = now / 60_000;
        let norm_path = normalize_route_path(path, status);
        let key = format!("{method} {norm_path}");
        let is_err = status >= 400;
        let is_server_err = status >= 500;

        let mut guard = self.inner.write().await;
        guard.total_requests += 1;
        if (200..400).contains(&status) {
            guard.status_2xx += 1;
        } else if (400..500).contains(&status) {
            guard.status_4xx += 1;
        } else if status >= 500 {
            guard.status_5xx += 1;
        }

        guard.recent_request_ms.push_back(now);
        while let Some(&front) = guard.recent_request_ms.front() {
            if now.saturating_sub(front) > RPM_WINDOW_MS {
                guard.recent_request_ms.pop_front();
            } else {
                break;
            }
        }

        guard.latencies_ms.push_back(latency_ms);
        while guard.latencies_ms.len() > MAX_LATENCY_SAMPLES {
            guard.latencies_ms.pop_front();
        }

        let (ep_key, ep_path) = if !guard.endpoints.contains_key(&key)
            && guard.endpoints.len() >= MAX_TRACKED_ENDPOINTS
        {
            (format!("{method} /*"), "/*".to_string())
        } else {
            (key, norm_path.clone())
        };

        let entry = guard
            .endpoints
            .entry(ep_key)
            .or_insert_with(|| EndpointAccum {
                method: method.to_string(),
                path: ep_path,
                hits: 0,
                ok_count: 0,
                err_count: 0,
                total_latency_ms: 0.0,
                last_status: status,
                last_seen_ms: now,
            });
        entry.hits += 1;
        if is_err {
            entry.err_count += 1;
        } else {
            entry.ok_count += 1;
        }
        entry.total_latency_ms += latency_ms;
        entry.last_status = status;
        entry.last_seen_ms = now;

        // Update gateway timeline bucket
        let gw_status = if is_server_err {
            "degraded"
        } else {
            "operational"
        };
        record_bucket(
            &mut guard.timelines,
            "gateway",
            minute,
            gw_status,
            latency_ms,
            is_server_err,
        );

        // Update stream engine or media pipeline buckets when relevant
        if norm_path.starts_with("/api/v1/chat") {
            guard.stream_requests += 1;
            guard.stream_total_latency_ms += latency_ms;
            if is_server_err {
                guard.stream_errors += 1;
            }
            record_bucket(
                &mut guard.timelines,
                "stream_engine",
                minute,
                if is_server_err {
                    "degraded"
                } else {
                    "operational"
                },
                latency_ms,
                is_server_err,
            );
        } else if norm_path.starts_with("/api/v1/images") || norm_path.starts_with("/images/") {
            guard.media_requests += 1;
            guard.media_total_latency_ms += latency_ms;
            if is_server_err {
                guard.media_errors += 1;
            }
            record_bucket(
                &mut guard.timelines,
                "media_pipeline",
                minute,
                if is_server_err {
                    "degraded"
                } else {
                    "operational"
                },
                latency_ms,
                is_server_err,
            );
        } else if norm_path.starts_with("/api/v1/extension") {
            record_bucket(
                &mut guard.timelines,
                "extension_bridge",
                minute,
                if is_err { "degraded" } else { "operational" },
                latency_ms,
                is_err,
            );
        }

        let level = if status >= 500 {
            "error"
        } else if status >= 400 {
            "warn"
        } else {
            "ok"
        };
        let id = self.event_seq.fetch_add(1, Ordering::Relaxed);
        guard.events.push_front(EventRecord {
            id,
            timestamp_ms: now,
            level: level.to_string(),
            category: "http".to_string(),
            message: format!("{method} {norm_path} -> {status} ({latency_ms:.1} ms)"),
            method: Some(method.to_string()),
            path: Some(norm_path),
            status: Some(status),
            latency_ms: Some(round2(latency_ms)),
        });
        while guard.events.len() > MAX_EVENTS {
            guard.events.pop_back();
        }
    }

    pub async fn record_auth_probe(&self, status: SessionAuthStatus, latency_ms: f64) {
        let now = now_ms();
        let minute = now / 60_000;
        let signed_in = status.signed_in;
        let sub_status = if signed_in {
            "operational"
        } else if status.status_code == 0
            && status
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("No Gemini credentials")
        {
            "standby"
        } else {
            "degraded"
        };

        let mut guard = self.inner.write().await;
        guard.last_auth_status = Some(status.clone());
        guard.last_auth_latency_ms = Some(latency_ms);
        guard.last_auth_checked_ms = Some(now);
        record_bucket(
            &mut guard.timelines,
            "gemini_auth",
            minute,
            sub_status,
            latency_ms,
            !signed_in && sub_status != "standby",
        );
        drop(guard);

        let msg = if signed_in {
            format!(
                "Gemini session verified signed-in ({latency_ms:.0} ms, bl={})",
                status.bl_param.as_deref().unwrap_or("default")
            )
        } else {
            format!(
                "Gemini session probe: {}",
                status.reason.as_deref().unwrap_or("signed out")
            )
        };
        self.push_event(
            if signed_in { "ok" } else { "warn" },
            "auth",
            msg,
            Some(latency_ms),
        )
        .await;
    }

    pub async fn record_keepalive(&self, ok: bool, latency_ms: f64, detail: Option<&str>) {
        let now = now_ms();
        let minute = now / 60_000;
        let mut guard = self.inner.write().await;
        guard.keepalive_runs += 1;
        if !ok {
            guard.keepalive_failures += 1;
        }
        guard.last_keepalive_latency_ms = Some(latency_ms);
        guard.last_keepalive_ok = Some(ok);
        record_bucket(
            &mut guard.timelines,
            "keepalive",
            minute,
            if ok { "operational" } else { "degraded" },
            latency_ms,
            !ok,
        );
        drop(guard);

        let msg = if ok {
            format!("Keepalive RotateCookies + batchexecute ok ({latency_ms:.0} ms)")
        } else {
            format!(
                "Keepalive cycle warning: {}",
                detail.unwrap_or("request failed")
            )
        };
        self.push_event(
            if ok { "ok" } else { "warn" },
            "keepalive",
            msg,
            Some(latency_ms),
        )
        .await;
    }

    /// Records a periodic heartbeat across all subsystems so uptime timelines advance cleanly.
    pub async fn record_heartbeat(&self, state: &AppState) {
        let now = now_ms();
        let minute = now / 60_000;
        let has_creds = state.client.has_credentials().await;
        let ext_connected = state.extension.read().await.connected;
        let keepalive_on = state.server_config.keepalive_enabled;

        let mut guard = self.inner.write().await;
        let auth_status = match &guard.last_auth_status {
            Some(st) if st.signed_in => "operational",
            Some(_) if !has_creds => "standby",
            Some(_) => "degraded",
            None => {
                if has_creds {
                    "operational"
                } else {
                    "standby"
                }
            }
        };
        let auth_lat = guard.last_auth_latency_ms.unwrap_or(0.0);
        let ka_failed = guard.last_keepalive_ok == Some(false);
        let ka_lat = guard.last_keepalive_latency_ms.unwrap_or(0.0);

        record_bucket(
            &mut guard.timelines,
            "gateway",
            minute,
            "operational",
            0.2,
            false,
        );
        record_bucket(
            &mut guard.timelines,
            "gemini_auth",
            minute,
            auth_status,
            auth_lat,
            auth_status == "degraded",
        );
        record_bucket(
            &mut guard.timelines,
            "stream_engine",
            minute,
            if has_creds { "operational" } else { "standby" },
            0.0,
            false,
        );
        record_bucket(
            &mut guard.timelines,
            "extension_bridge",
            minute,
            if ext_connected {
                "operational"
            } else {
                "standby"
            },
            0.0,
            false,
        );
        record_bucket(
            &mut guard.timelines,
            "keepalive",
            minute,
            if !keepalive_on {
                "standby"
            } else if ka_failed {
                "degraded"
            } else {
                "operational"
            },
            ka_lat,
            false,
        );
        record_bucket(
            &mut guard.timelines,
            "session_store",
            minute,
            "operational",
            0.1,
            false,
        );
        record_bucket(
            &mut guard.timelines,
            "media_pipeline",
            minute,
            "operational",
            0.1,
            false,
        );
    }

    /// Runs an active live probe of Gemini auth & local storage, records metrics, and returns snapshot.
    pub async fn run_live_probe(&self, state: &AppState) -> TelemetrySnapshot {
        let t0 = Instant::now();
        let status = state.client.check_session().await;
        let latency_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.record_auth_probe(status, latency_ms).await;
        self.record_heartbeat(state).await;
        self.snapshot(state).await
    }

    /// Produces a complete real-time telemetry snapshot (zero secret fields).
    pub async fn snapshot(&self, state: &AppState) -> TelemetrySnapshot {
        let now = now_ms();
        let current_minute = now / 60_000;
        let has_creds = state.client.has_credentials().await;
        let active_sessions = state.sessions.count().await;
        let ext = state.extension.read().await.clone();

        let (gen_count, gen_bytes) =
            scan_dir_stats(&state.server_config.image_dir.join("generated")).await;
        let (search_count, search_bytes) =
            scan_dir_stats(&state.server_config.image_dir.join("searched")).await;
        let total_img_bytes = gen_bytes + search_bytes;

        let (rss_bytes, virtual_bytes) = memory_stats::memory_stats()
            .map(|m| (m.physical_mem as u64, m.virtual_mem as u64))
            .unwrap_or((0, 0));

        let guard = self.inner.read().await;

        let rpm = guard
            .recent_request_ms
            .iter()
            .filter(|&&ts| now.saturating_sub(ts) <= RPM_WINDOW_MS)
            .count();

        let mut sorted_lat: Vec<f64> = guard.latencies_ms.iter().copied().collect();
        sorted_lat.sort_by(|a, b| a.total_cmp(b));
        let avg_lat = if sorted_lat.is_empty() {
            0.0
        } else {
            sorted_lat.iter().sum::<f64>() / (sorted_lat.len() as f64)
        };
        let p50 = percentile(&sorted_lat, 50.0);
        let p95 = percentile(&sorted_lat, 95.0);
        let p99 = percentile(&sorted_lat, 99.0);

        let success_rate = if guard.total_requests == 0 {
            100.0
        } else {
            ((guard.total_requests - guard.status_5xx) as f64 / guard.total_requests as f64) * 100.0
        };

        let signed_in = guard.last_auth_status.as_ref().is_some_and(|s| s.signed_in);
        let (overall_status, overall_label) = if signed_in {
            ("operational", "All Systems Operational")
        } else if !has_creds {
            ("standby", "Awaiting Extension Credentials")
        } else {
            ("degraded", "Gemini Session Needs Refresh")
        };

        let gateway_timeline = materialize_timeline(guard.timelines.get("gateway"), current_minute);
        let auth_timeline =
            materialize_timeline(guard.timelines.get("gemini_auth"), current_minute);
        let stream_timeline =
            materialize_timeline(guard.timelines.get("stream_engine"), current_minute);
        let ext_timeline =
            materialize_timeline(guard.timelines.get("extension_bridge"), current_minute);
        let ka_timeline = materialize_timeline(guard.timelines.get("keepalive"), current_minute);
        let sess_timeline =
            materialize_timeline(guard.timelines.get("session_store"), current_minute);
        let media_timeline =
            materialize_timeline(guard.timelines.get("media_pipeline"), current_minute);

        let stream_avg = if guard.stream_requests == 0 {
            None
        } else {
            Some(round2(
                guard.stream_total_latency_ms / guard.stream_requests as f64,
            ))
        };
        let media_avg = if guard.media_requests == 0 {
            None
        } else {
            Some(round2(
                guard.media_total_latency_ms / guard.media_requests as f64,
            ))
        };

        let subsystems = vec![
            SubsystemReport {
                id: "gateway",
                name: "Axum HTTP Gateway & Routes",
                description: "Axum 0.8 + Tower-HTTP 0.7 router, CORS, body limits, API key auth & SSE pipeline",
                status: if guard.status_5xx > 0 && success_rate < 95.0 {
                    "degraded".to_string()
                } else {
                    "operational".to_string()
                },
                uptime_pct: compute_uptime_pct(&gateway_timeline),
                summary: format!(
                    "Serving normally ({} requests handled, {} req/m)",
                    guard.total_requests, rpm
                ),
                latency_ms: Some(round2(avg_lat)),
                timeline: gateway_timeline,
            },
            SubsystemReport {
                id: "gemini_auth",
                name: "Gemini Web Session & Auth",
                description: "Signed-in google.com/gemini.google.com cookie health, SNlM0e & FdrFJe extraction",
                status: if signed_in {
                    "operational".to_string()
                } else if !has_creds {
                    "standby".to_string()
                } else {
                    "degraded".to_string()
                },
                uptime_pct: compute_uptime_pct(&auth_timeline),
                summary: if signed_in {
                    format!(
                        "Signed-in session verified (bl={})",
                        guard
                            .last_auth_status
                            .as_ref()
                            .and_then(|s| s.bl_param.as_deref())
                            .unwrap_or("active")
                    )
                } else if !has_creds {
                    "No credentials loaded yet; connect the browser extension to sync".to_string()
                } else {
                    guard
                        .last_auth_status
                        .as_ref()
                        .and_then(|s| s.reason.clone())
                        .unwrap_or_else(|| "Session requires cookie refresh".to_string())
                },
                latency_ms: guard.last_auth_latency_ms.map(round2),
                timeline: auth_timeline,
            },
            SubsystemReport {
                id: "stream_engine",
                name: "StreamGenerate & SSE Engine",
                description: "reqwest 0.13 + rustls/aws-lc-rs persistent pool, canonical payload[4] parser & token diffing",
                status: if !has_creds {
                    "standby".to_string()
                } else if guard.stream_errors > 0 && guard.stream_errors == guard.stream_requests {
                    "degraded".to_string()
                } else {
                    "operational".to_string()
                },
                uptime_pct: compute_uptime_pct(&stream_timeline),
                summary: format!(
                    "{} chat turns completed · {} active streams",
                    guard.stream_requests,
                    self.active_streams.load(Ordering::Relaxed)
                ),
                latency_ms: stream_avg,
                timeline: stream_timeline,
            },
            SubsystemReport {
                id: "extension_bridge",
                name: "Extension Auth Bridge",
                description: "Live handshake & zero-downtime credential sync (/api/v1/extension/{connect,status,sync})",
                status: if ext.connected {
                    "operational".to_string()
                } else {
                    "standby".to_string()
                },
                uptime_pct: compute_uptime_pct(&ext_timeline),
                summary: if ext.connected {
                    format!(
                        "Connected ({} v{} · .env sync {})",
                        ext.browser.as_deref().unwrap_or("Chromium"),
                        ext.extension_version.as_deref().unwrap_or("1.0.0"),
                        if state.server_config.allow_env_sync {
                            "enabled"
                        } else {
                            "memory-only"
                        }
                    )
                } else {
                    format!(
                        "Ready for extension connection (.env sync {})",
                        if state.server_config.allow_env_sync {
                            "enabled"
                        } else {
                            "memory-only"
                        }
                    )
                },
                latency_ms: None,
                timeline: ext_timeline,
            },
            SubsystemReport {
                id: "keepalive",
                name: "Cookie Rotation & Keepalive",
                description: "Scheduled accounts.google.com/RotateCookies + /batchexecute background refresher",
                status: if !state.server_config.keepalive_enabled {
                    "standby".to_string()
                } else if guard.last_keepalive_ok == Some(false) {
                    "degraded".to_string()
                } else {
                    "operational".to_string()
                },
                uptime_pct: compute_uptime_pct(&ka_timeline),
                summary: if state.server_config.keepalive_enabled {
                    format!(
                        "Every {}m · {} cycles run ({} failures)",
                        state.server_config.keepalive_interval_minutes,
                        guard.keepalive_runs,
                        guard.keepalive_failures
                    )
                } else {
                    "Background keepalive disabled by config".to_string()
                },
                latency_ms: guard.last_keepalive_latency_ms.map(round2),
                timeline: ka_timeline,
            },
            SubsystemReport {
                id: "session_store",
                name: "Multi-Session Store",
                description: "Per-user conversation handles (cid/rid/rcid) with optional JSON disk persistence",
                status: "operational".to_string(),
                uptime_pct: compute_uptime_pct(&sess_timeline),
                summary: format!(
                    "{} active sessions ({})",
                    active_sessions,
                    if state.server_config.session_dir.is_some() {
                        "memory + disk"
                    } else {
                        "in-memory only"
                    }
                ),
                latency_ms: Some(0.1),
                timeline: sess_timeline,
            },
            SubsystemReport {
                id: "media_pipeline",
                name: "Image Upload & Media Pipeline",
                description: "Resumable push.clients6 uploads, host-scoped =s0 downloads & /images/* static serving",
                status: "operational".to_string(),
                uptime_pct: compute_uptime_pct(&media_timeline),
                summary: format!(
                    "{} generated · {} searched ({:.2} MB on disk)",
                    gen_count,
                    search_count,
                    total_img_bytes as f64 / (1024.0 * 1024.0)
                ),
                latency_ms: media_avg,
                timeline: media_timeline,
            },
        ];

        let mut endpoints: Vec<EndpointMetric> = guard
            .endpoints
            .values()
            .map(|e| EndpointMetric {
                method: e.method.clone(),
                path: e.path.clone(),
                hits: e.hits,
                ok_count: e.ok_count,
                err_count: e.err_count,
                avg_latency_ms: if e.hits == 0 {
                    0.0
                } else {
                    round2(e.total_latency_ms / e.hits as f64)
                },
                last_status: e.last_status,
                last_seen_ms: e.last_seen_ms,
            })
            .collect();
        endpoints.sort_by(|a, b| b.hits.cmp(&a.hits));

        let events: Vec<EventRecord> = guard.events.iter().cloned().collect();

        let auth_kpi = AuthKpi {
            credentials_configured: has_creds,
            signed_in,
            bl_param: guard
                .last_auth_status
                .as_ref()
                .and_then(|s| s.bl_param.clone()),
            reason: guard
                .last_auth_status
                .as_ref()
                .and_then(|s| s.reason.clone()),
            last_probe_latency_ms: guard.last_auth_latency_ms.map(round2),
            last_probe_at_ms: guard.last_auth_checked_ms,
            keepalive_runs: guard.keepalive_runs,
            keepalive_failures: guard.keepalive_failures,
            last_keepalive_latency_ms: guard.last_keepalive_latency_ms.map(round2),
        };

        TelemetrySnapshot {
            generated_at_ms: now,
            system: SystemOverview {
                service: state.server_config.service_name.clone(),
                environment: state.server_config.environment.clone(),
                version: env!("CARGO_PKG_VERSION"),
                rust_edition: "2024",
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                cpu_cores: std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1),
                pid: std::process::id(),
                boot_time_ms: self.boot_time_ms,
                uptime_secs: self.boot_instant.elapsed().as_secs(),
                overall_status: overall_status.to_string(),
                overall_label: overall_label.to_string(),
                bind_addr: state.server_config.bind_addr(),
                api_key_required: state.server_config.api_key.is_some(),
                allow_env_sync: state.server_config.allow_env_sync,
                keepalive_enabled: state.server_config.keepalive_enabled,
                keepalive_interval_minutes: state.server_config.keepalive_interval_minutes,
                max_upload_mb: state.server_config.max_upload_mb,
            },
            traffic: TrafficKpi {
                total_requests: guard.total_requests,
                requests_per_min: rpm,
                status_2xx: guard.status_2xx,
                status_4xx: guard.status_4xx,
                status_5xx: guard.status_5xx,
                success_rate_pct: round2(success_rate),
                avg_latency_ms: round2(avg_lat),
                p50_latency_ms: round2(p50),
                p95_latency_ms: round2(p95),
                p99_latency_ms: round2(p99),
                active_streams: self.active_streams.load(Ordering::Relaxed),
            },
            memory: MemoryKpi {
                rss_bytes,
                rss_mb: round2(rss_bytes as f64 / (1024.0 * 1024.0)),
                virtual_bytes,
                virtual_mb: round2(virtual_bytes as f64 / (1024.0 * 1024.0)),
            },
            storage: StorageKpi {
                active_sessions,
                session_persistence: if state.server_config.session_dir.is_some() {
                    "Disk + Memory".to_string()
                } else {
                    "In-Memory".to_string()
                },
                generated_images: gen_count,
                searched_images: search_count,
                total_images: gen_count + search_count,
                total_image_bytes: total_img_bytes,
                total_image_mb: round2(total_img_bytes as f64 / (1024.0 * 1024.0)),
            },
            auth: auth_kpi,
            extension: ext,
            subsystems,
            endpoints,
            events,
        }
    }
}

fn record_bucket(
    timelines: &mut BTreeMap<&'static str, VecDeque<BucketAccum>>,
    id: &'static str,
    minute_epoch: u64,
    status: &str,
    latency_ms: f64,
    is_err: bool,
) {
    let queue = timelines.entry(id).or_default();
    if let Some(last) = queue.back_mut()
        && last.minute_epoch == minute_epoch
    {
        last.checks += 1;
        if is_err {
            last.errors += 1;
        }
        last.total_latency_ms += latency_ms;
        // Preserve worst status in that minute
        if status_severity(status) >= status_severity(&last.status) {
            last.status = status.to_string();
        }
        return;
    }

    queue.push_back(BucketAccum {
        minute_epoch,
        status: status.to_string(),
        checks: 1,
        errors: u32::from(is_err),
        total_latency_ms: latency_ms,
    });
    while queue.len() > TIMELINE_SLOTS {
        queue.pop_front();
    }
}

fn status_severity(s: &str) -> u8 {
    match s {
        "outage" => 3,
        "degraded" => 2,
        "operational" => 1,
        "standby" => 0,
        _ => 0,
    }
}

fn materialize_timeline(
    buckets: Option<&VecDeque<BucketAccum>>,
    current_minute: u64,
) -> Vec<TimelineBar> {
    let start_minute = current_minute.saturating_sub((TIMELINE_SLOTS - 1) as u64);
    let mut by_min: BTreeMap<u64, &BucketAccum> = BTreeMap::new();
    if let Some(q) = buckets {
        for b in q {
            by_min.insert(b.minute_epoch, b);
        }
    }

    let mut out = Vec::with_capacity(TIMELINE_SLOTS);
    for i in 0..TIMELINE_SLOTS {
        let m = start_minute + i as u64;
        if let Some(b) = by_min.get(&m) {
            out.push(TimelineBar {
                minute_epoch: m,
                timestamp_ms: m * 60_000,
                status: b.status.clone(),
                checks: b.checks,
                errors: b.errors,
                avg_latency_ms: if b.checks == 0 {
                    0.0
                } else {
                    round2(b.total_latency_ms / b.checks as f64)
                },
            });
        } else {
            out.push(TimelineBar {
                minute_epoch: m,
                timestamp_ms: m * 60_000,
                status: "empty".to_string(),
                checks: 0,
                errors: 0,
                avg_latency_ms: 0.0,
            });
        }
    }
    out
}

fn compute_uptime_pct(bars: &[TimelineBar]) -> f64 {
    let active: Vec<&TimelineBar> = bars.iter().filter(|b| b.status != "empty").collect();
    if active.is_empty() {
        return 100.0;
    }
    let healthy = active
        .iter()
        .filter(|b| b.status == "operational" || b.status == "standby")
        .count();
    round2((healthy as f64 / active.len() as f64) * 100.0)
}

fn normalize_route_path(path: &str, status: u16) -> String {
    if let Some(rest) = path.strip_prefix("/api/v1/sessions/") {
        if rest.ends_with("/undo") {
            return "/api/v1/sessions/{id}/undo".to_string();
        }
        if rest.ends_with("/redo") {
            return "/api/v1/sessions/{id}/redo".to_string();
        }
        if rest.ends_with("/rewind") {
            return "/api/v1/sessions/{id}/rewind".to_string();
        }
        return "/api/v1/sessions/{id}".to_string();
    }
    if path.starts_with("/images/generated/") {
        return "/images/generated/{file}".to_string();
    }
    if path.starts_with("/images/searched/") {
        return "/images/searched/{file}".to_string();
    }
    if status == 404 && !matches!(path, "/" | "/chat" | "/health" | "/telemetry") {
        return "/* (404)".to_string();
    }
    path.to_string()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((p / 100.0) * (sorted.len().saturating_sub(1)) as f64).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

async fn scan_dir_stats(dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Ok(meta) = entry.metadata().await
                && meta.is_file()
            {
                count += 1;
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    (count, bytes)
}
