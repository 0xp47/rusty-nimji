use crate::error::{ApiError, ApiOk};
use crate::state::AppState;
use crate::telemetry::TelemetryStore;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use nimji_core::{
    ConversationState, GenerateOptions, GroundingSource, ImageAttachment, StreamDelta, StreamMeta,
};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use uuid::Uuid;

struct ActiveStreamGuard(Arc<TelemetryStore>);

impl ActiveStreamGuard {
    fn new(store: Arc<TelemetryStore>) -> Self {
        store.inc_active_streams();
        Self(store)
    }
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        self.0.dec_active_streams();
    }
}

#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    pub prompt: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Optional model identifier from `GET /api/v1/models` (or alias `"auto"`, `"fast"`, `"thinking"`).
    /// Locked or unavailable models are rejected with `400 BAD_REQUEST`.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_true")]
    pub include_images: bool,
    #[serde(default)]
    pub image_attachment: Option<ImageAttachment>,
    /// Optional inline base64 image (raw base64 or `data:image/...;base64,...` URI).
    #[serde(default)]
    pub image_base64: Option<String>,
    #[serde(default)]
    pub image_filename: Option<String>,
    #[serde(default)]
    pub image_mime_type: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct ChatResponse {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought: Option<String>,
    pub image_urls: Vec<String>,
    pub sources: Vec<GroundingSource>,
    pub conversation: ConversationState,
    pub meta: StreamMeta,
}

#[derive(Debug, Serialize)]
pub struct SessionInfoResponse {
    pub session_id: String,
    pub conversation: ConversationState,
}

#[derive(Debug, Serialize)]
pub struct SessionDeletedResponse {
    pub session_id: String,
    pub cleared: bool,
}

pub(crate) fn decode_base64_image(raw: &str) -> Result<(Vec<u8>, Option<String>), ApiError> {
    let trimmed = raw.trim();
    let (data_part, inferred_mime) = if let Some(rest) = trimmed.strip_prefix("data:") {
        if let Some((meta, b64)) = rest.split_once(";base64,") {
            (b64.trim(), Some(meta.trim().to_string()))
        } else {
            return Err(ApiError::bad_request(
                "Invalid data URI: expected 'data:<mime>;base64,<data>'",
            ));
        }
    } else {
        (trimmed, None)
    };

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_part)
        .map_err(|e| ApiError::bad_request(format!("Invalid base64 image payload: {e}")))?;

    if bytes.is_empty() {
        return Err(ApiError::bad_request("Decoded image payload is empty"));
    }

    Ok((bytes, inferred_mime))
}

async fn resolve_attachment(
    state: &AppState,
    req: &ChatRequest,
) -> Result<Option<ImageAttachment>, ApiError> {
    if let Some(att) = req.image_attachment.clone() {
        return Ok(Some(att));
    }
    if let Some(ref b64) = req.image_base64 {
        let (bytes, data_uri_mime) = decode_base64_image(b64)?;
        let mime = req.image_mime_type.as_deref().or(data_uri_mime.as_deref());
        let file_name = req.image_filename.as_deref().unwrap_or("upload.png");
        let uploaded = state
            .client
            .upload_image_bytes(file_name, mime, bytes)
            .await?;
        return Ok(Some(uploaded));
    }
    Ok(None)
}

/// `POST /api/v1/chat` — Multi-turn text or multimodal chat turn.
pub async fn chat(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ApiOk<ChatResponse>>, ApiError> {
    let prompt = req.prompt.trim();
    if prompt.is_empty() {
        return Err(ApiError::bad_request("Field 'prompt' must not be empty"));
    }

    let session_id = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let resolved_model = state.client.resolve_model(req.model.as_deref()).await?;
    let attachment = resolve_attachment(&state, &req).await?;
    let prev_conv = state.sessions.get(&session_id).await;

    let mut opts = GenerateOptions::new(prompt);
    opts.model = resolved_model.mode;
    opts.model_selection = resolved_model.selection;
    opts.include_images = req.include_images;
    opts.save_images = false;
    opts.image_attachment = attachment;

    let result = state.client.generate(opts, Some(prev_conv), None).await?;
    state
        .sessions
        .set(&session_id, result.conversation.clone())
        .await?;

    Ok(ApiOk::new(ChatResponse {
        session_id,
        model: Some(resolved_model.id),
        model_label: Some(resolved_model.label),
        text: result.text,
        thought: result.thought,
        image_urls: result.image_urls,
        sources: result.sources,
        conversation: result.conversation,
        meta: result.meta,
    }))
}

/// `POST /api/v1/chat/stream` — Real-time Server-Sent Events (SSE) streaming chat.
///
/// Emits:
/// - `event: ready`   with `{"session_id": "...", "model": "..."}` immediately to flush proxies
/// - `event: thought` with `{"delta": "..."}` while Gemini is reasoning
/// - `event: token`   with `{"delta": "..."}` for reply tokens
/// - `event: done`    with full [`ChatResponse`] JSON
/// - `event: error`   with `{"code": "...", "message": "..."}`
pub async fn chat_stream(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Response, ApiError> {
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return Err(ApiError::bad_request("Field 'prompt' must not be empty"));
    }

    let session_id = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let resolved_model = state.client.resolve_model(req.model.as_deref()).await?;
    let attachment = resolve_attachment(&state, &req).await?;
    let prev_conv = state.sessions.get(&session_id).await;

    let (sse_tx, sse_rx) = mpsc::unbounded_channel::<Event>();
    let (delta_tx, mut delta_rx) = mpsc::unbounded_channel::<StreamDelta>();

    // Flush SSE response headers immediately through reverse proxies / CDNs before upstream starts.
    let ready_payload = serde_json::json!({
        "session_id": session_id,
        "model": resolved_model.id,
        "model_label": resolved_model.label,
    })
    .to_string();
    let _ = sse_tx.send(Event::default().event("ready").data(ready_payload));

    let sse_tx_deltas = sse_tx.clone();
    tokio::spawn(async move {
        while let Some(delta) = delta_rx.recv().await {
            let (ev_name, text) = match delta {
                StreamDelta::Thought(t) => ("thought", t),
                StreamDelta::Token(t) => ("token", t),
            };
            let payload = serde_json::json!({ "delta": text }).to_string();
            if sse_tx_deltas
                .send(Event::default().event(ev_name).data(payload))
                .is_err()
            {
                break;
            }
        }
    });

    let include_images = req.include_images;
    let state_clone = state.clone();
    tokio::spawn(async move {
        let _active_guard = ActiveStreamGuard::new(Arc::clone(&state_clone.telemetry));
        let mut opts = GenerateOptions::new(prompt);
        opts.model = resolved_model.mode;
        opts.model_selection = resolved_model.selection;
        opts.include_images = include_images;
        opts.save_images = false;
        opts.image_attachment = attachment;

        // Abort upstream generation immediately if the client disconnects.
        let gen_fut =
            state_clone
                .client
                .generate_with_deltas(opts, Some(prev_conv), Some(delta_tx));

        let res = tokio::select! {
            _ = sse_tx.closed() => return,
            out = gen_fut => out,
        };

        match res {
            Ok(result) => {
                let _ = state_clone
                    .sessions
                    .set(&session_id, result.conversation.clone())
                    .await;
                let done_payload = ChatResponse {
                    session_id,
                    model: Some(resolved_model.id),
                    model_label: Some(resolved_model.label),
                    text: result.text,
                    thought: result.thought,
                    image_urls: result.image_urls,
                    sources: result.sources,
                    conversation: result.conversation,
                    meta: result.meta,
                };
                if let Ok(json) = serde_json::to_string(&done_payload) {
                    let _ = sse_tx.send(Event::default().event("done").data(json));
                }
            }
            Err(err) => {
                let api_err = ApiError::from(err);
                let json = serde_json::json!({
                    "code": api_err.code,
                    "message": api_err.message,
                })
                .to_string();
                let _ = sse_tx.send(Event::default().event("error").data(json));
            }
        }
    });

    let stream = UnboundedReceiverStream::new(sse_rx).map(Ok::<Event, Infallible>);
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(5)))
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    response.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    Ok(response)
}

/// `GET /api/v1/sessions/{id}` — Inspect stored conversation handles for a session.
pub async fn get_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Json<ApiOk<SessionInfoResponse>> {
    let conversation = state.sessions.get(&session_id).await;
    ApiOk::new(SessionInfoResponse {
        session_id,
        conversation,
    })
}

/// `DELETE /api/v1/sessions/{id}` — Reset/clear conversation history for a session.
pub async fn delete_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<ApiOk<SessionDeletedResponse>>, ApiError> {
    state.sessions.clear(&session_id).await?;
    Ok(ApiOk::new(SessionDeletedResponse {
        session_id,
        cleared: true,
    }))
}
