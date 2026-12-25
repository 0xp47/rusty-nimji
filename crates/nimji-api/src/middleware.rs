use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use std::time::Instant;

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Optional API-key middleware for `/api/v1/*`.
/// Active only when `API_KEY` is configured in environment / `.env`.
/// Accepts either `Authorization: Bearer <key>` or `X-API-Key: <key>`.
pub async fn api_key_auth(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let Some(expected) = state.server_config.api_key.as_deref() else {
        return Ok(next.run(req).await);
    };

    let from_bearer = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim);

    let from_header = req
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);

    let provided = from_bearer.or(from_header).unwrap_or("");
    if provided.is_empty() || !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        return Err(ApiError::unauthorized(
            "Invalid or missing API key. Provide 'Authorization: Bearer <API_KEY>' or 'X-API-Key: <API_KEY>'.",
        ));
    }

    Ok(next.run(req).await)
}

/// Records real-time HTTP request traffic, latency percentiles, per-route metrics,
/// and live event stream entries (excluding static dashboard asset fetches and silent polls).
pub async fn telemetry_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().as_str().to_string();
    let path = req.uri().path().to_string();
    let is_silent_poll = req
        .uri()
        .query()
        .is_some_and(|q| q.split('&').any(|kv| kv == "poll=1"));

    let skip = path.starts_with("/assets/") || (path == "/telemetry" && is_silent_poll);

    let started = Instant::now();
    let response = next.run(req).await;

    if !skip {
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let status = response.status().as_u16();
        state
            .telemetry
            .record_http_request(&method, &path, status, elapsed_ms)
            .await;
    }

    response
}
