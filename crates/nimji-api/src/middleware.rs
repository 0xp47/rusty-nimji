use crate::error::ApiError;
use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;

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
