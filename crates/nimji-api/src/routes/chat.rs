use crate::error::{ApiError, ApiOk};
use crate::routes::images::{SavedImageItem, build_saved_items};
use crate::state::AppState;
use crate::telemetry::TelemetryStore;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use nimji_core::{
    ConversationState, GenerateOptions, GroundingSource, ImageAttachment, SessionRecord,
    SessionTurn, StreamDelta, StreamMeta,
};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;
use uuid::Uuid;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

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
    /// Optional explicit parent conversation handles for branching/editing/regenerating
    /// (overrides stored session tip when provided).
    #[serde(default)]
    pub parent_conversation: Option<ConversationState>,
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
    /// Downloaded, directly servable images (e.g. `"/images/generated/..."`) when Gemini
    /// generates or returns images during a chat turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<SavedImageItem>,
    pub image_urls: Vec<String>,
    pub sources: Vec<GroundingSource>,
    pub parent_conversation: ConversationState,
    pub conversation: ConversationState,
    pub meta: StreamMeta,
}

#[derive(Debug, Serialize)]
pub struct SessionInfoResponse {
    pub session_id: String,
    pub conversation: ConversationState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub pinned: bool,
    pub turn_count: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub turns: Vec<SessionTurn>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteSessionQuery {
    /// Also delete the conversation on `gemini.google.com` (`DeleteConversation` / `GzXR5e`).
    /// Defaults to `true`.
    #[serde(default = "default_true")]
    pub delete_remote: bool,
    /// Optional Gemini `conversation_id` (`c_...`) fallback if local server state was reset.
    #[serde(default)]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SessionDeletedResponse {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub cleared: bool,
    pub deleted_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateSessionRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    /// Optional Gemini `conversation_id` (`c_...`) fallback if local server state was reset.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// Sync rename/pin changes to `gemini.google.com` (defaults to `true`).
    #[serde(default = "default_true")]
    pub sync_remote: bool,
}

#[derive(Debug, Serialize)]
pub struct SessionUpdatedResponse {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub pinned: bool,
    pub synced_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UndoSessionRequest {
    /// If undoing the very first turn leaves 0 turns, also delete the remote Gemini conversation.
    #[serde(default)]
    pub delete_remote_if_empty: bool,
    /// Optional Gemini `conversation_id` fallback if local server state was reset.
    #[serde(default)]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RewindSessionRequest {
    pub turn_index: usize,
    #[serde(default)]
    pub parent_conversation: Option<ConversationState>,
    /// If rewinding to turn 0 (`turn_index == 0`), optionally delete the old Gemini conversation.
    #[serde(default)]
    pub delete_remote_if_empty: bool,
    #[serde(default)]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SessionHistoryResponse {
    pub session_id: String,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected_turn: Option<SessionTurn>,
    pub conversation: ConversationState,
    pub turn_count: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub synced_remote: bool,
    pub deleted_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_error: Option<String>,
}

fn info_from_record(session_id: String, rec: SessionRecord) -> SessionInfoResponse {
    SessionInfoResponse {
        session_id,
        conversation: rec.conversation,
        title: rec.title,
        pinned: rec.pinned,
        turn_count: rec.turns.len(),
        can_undo: !rec.turns.is_empty(),
        can_redo: !rec.redo_stack.is_empty(),
        turns: rec.turns,
    }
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

async fn sync_remote_turn_pointer(
    state: &AppState,
    conv: &ConversationState,
) -> (bool, Option<String>) {
    if conv.conversation_id.is_some() && conv.response_id.is_some() && conv.choice_id.is_some() {
        match state.client.mark_last_turn(conv).await {
            Ok(()) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        }
    } else {
        (false, None)
    }
}

/// `POST /api/v1/chat` — Multi-turn text or multimodal chat turn.
pub async fn chat(
    State(state): State<AppState>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ApiOk<ChatResponse>>, ApiError> {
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
    let prev_conv = match req.parent_conversation {
        Some(explicit) => explicit,
        None => state.sessions.get(&session_id).await,
    };

    let mut opts = GenerateOptions::new(prompt.clone());
    opts.model = resolved_model.mode;
    opts.model_selection = resolved_model.selection;
    opts.include_images = req.include_images;
    opts.save_images = req.include_images;
    opts.save_generated_images_only = true;
    if req.include_images {
        opts.image_output_dir = Some(state.server_config.image_dir.join("generated"));
    }
    opts.image_attachment = attachment;

    let result = state
        .client
        .generate(opts, Some(prev_conv.clone()), None)
        .await?;

    let saved_images = if result.saved_image_paths.is_empty() {
        Vec::new()
    } else {
        build_saved_items(&result.saved_image_paths, "/images/generated", false).await
    };

    let has_content =
        result.text.is_some() || !saved_images.is_empty() || !result.image_urls.is_empty();
    let effective_conv = if has_content && result.conversation.choice_id.is_some() {
        state
            .sessions
            .record_turn(
                &session_id,
                SessionTurn {
                    prompt,
                    response_text: result.text.clone(),
                    model_label: Some(resolved_model.label.clone()),
                    parent_conversation: prev_conv.clone(),
                    conversation: result.conversation.clone(),
                    timestamp_ms: now_epoch_ms(),
                },
            )
            .await?;
        result.conversation
    } else {
        prev_conv.clone()
    };

    Ok(ApiOk::new(ChatResponse {
        session_id,
        model: Some(resolved_model.id),
        model_label: Some(resolved_model.label),
        text: result.text,
        thought: result.thought,
        images: saved_images,
        image_urls: result.image_urls,
        sources: result.sources,
        parent_conversation: prev_conv,
        conversation: effective_conv,
        meta: result.meta,
    }))
}

/// `POST /api/v1/chat/stream` — Real-time Server-Sent Events (SSE) streaming chat.
///
/// Emits:
/// - `event: ready`   with `{"session_id": "...", "model": "...", "model_label": "..."}` immediately to flush proxies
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
    let prev_conv = match req.parent_conversation {
        Some(explicit) => explicit,
        None => state.sessions.get(&session_id).await,
    };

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
    let delta_forwarder = tokio::spawn(async move {
        while let Some(delta) = delta_rx.recv().await {
            let (ev_name, payload) = match delta {
                StreamDelta::Thought(t) => ("thought", serde_json::json!({ "delta": t })),
                StreamDelta::ThoughtReplace(full) => {
                    ("thought_replace", serde_json::json!({ "text": full }))
                }
                StreamDelta::Token(t) => ("token", serde_json::json!({ "delta": t })),
                StreamDelta::TokenReplace(full) => ("replace", serde_json::json!({ "text": full })),
            };
            if sse_tx_deltas
                .send(Event::default().event(ev_name).data(payload.to_string()))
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
        let mut opts = GenerateOptions::new(prompt.clone());
        opts.model = resolved_model.mode;
        opts.model_selection = resolved_model.selection;
        opts.include_images = include_images;
        opts.save_images = include_images;
        opts.save_generated_images_only = true;
        if include_images {
            opts.image_output_dir = Some(state_clone.server_config.image_dir.join("generated"));
        }
        opts.image_attachment = attachment;

        // Abort upstream generation immediately if the client disconnects.
        let gen_fut =
            state_clone
                .client
                .generate_with_deltas(opts, Some(prev_conv.clone()), Some(delta_tx));

        let res = tokio::select! {
            _ = sse_tx.closed() => {
                delta_forwarder.abort();
                return;
            }
            out = gen_fut => out,
        };

        // Drain all buffered token/thought deltas into `sse_tx` before emitting `done`/`error`
        // so clients never receive a trailing delta frame after the terminal event.
        let _ = delta_forwarder.await;

        match res {
            Ok(result) => {
                let saved_images = if result.saved_image_paths.is_empty() {
                    Vec::new()
                } else {
                    build_saved_items(&result.saved_image_paths, "/images/generated", false).await
                };
                let has_content = result.text.is_some()
                    || !saved_images.is_empty()
                    || !result.image_urls.is_empty();
                let effective_conv = if has_content && result.conversation.choice_id.is_some() {
                    let _ = state_clone
                        .sessions
                        .record_turn(
                            &session_id,
                            SessionTurn {
                                prompt,
                                response_text: result.text.clone(),
                                model_label: Some(resolved_model.label.clone()),
                                parent_conversation: prev_conv.clone(),
                                conversation: result.conversation.clone(),
                                timestamp_ms: now_epoch_ms(),
                            },
                        )
                        .await;
                    result.conversation
                } else {
                    prev_conv.clone()
                };
                let done_payload = ChatResponse {
                    session_id,
                    model: Some(resolved_model.id),
                    model_label: Some(resolved_model.label),
                    text: result.text,
                    thought: result.thought,
                    images: saved_images,
                    image_urls: result.image_urls,
                    sources: result.sources,
                    parent_conversation: prev_conv,
                    conversation: effective_conv,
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
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(4)))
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

/// `GET /api/v1/sessions/{id}` — Inspect stored conversation handles, metadata, and turn history.
pub async fn get_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Json<ApiOk<SessionInfoResponse>> {
    let record = state.sessions.get_record(&session_id).await;
    ApiOk::new(info_from_record(session_id, record))
}

/// `PATCH /api/v1/sessions/{id}` — Rename and/or pin/unpin a conversation locally and on Gemini Web.
pub async fn update_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(req): Json<UpdateSessionRequest>,
) -> Result<Json<ApiOk<SessionUpdatedResponse>>, ApiError> {
    if req.title.is_none() && req.pinned.is_none() {
        return Err(ApiError::bad_request(
            "Provide at least one of 'title' or 'pinned'",
        ));
    }

    let record = state
        .sessions
        .update_meta(&session_id, req.title.clone(), req.pinned)
        .await?;

    let cid = record.conversation.conversation_id.clone().or_else(|| {
        req.conversation_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });

    let mut synced_remote = false;
    let mut remote_errors: Vec<String> = Vec::new();

    if req.sync_remote
        && let Some(ref conv_id) = cid
    {
        if let Some(ref title) = record.title
            && req.title.is_some()
        {
            match state.client.rename_conversation(conv_id, title).await {
                Ok(()) => synced_remote = true,
                Err(err) => remote_errors.push(err.to_string()),
            }
        }
        if let Some(pinned) = req.pinned {
            match state.client.pin_conversation(conv_id, pinned).await {
                Ok(()) => synced_remote = true,
                Err(err) => remote_errors.push(err.to_string()),
            }
        }
    }

    let remote_error = if remote_errors.is_empty() {
        None
    } else {
        Some(remote_errors.join("; "))
    };

    Ok(ApiOk::new(SessionUpdatedResponse {
        session_id,
        conversation_id: cid,
        title: record.title,
        pinned: record.pinned,
        synced_remote,
        remote_error,
    }))
}

/// `DELETE /api/v1/sessions/{id}` — Deletes a conversation on `gemini.google.com` (`GzXR5e`)
/// and clears local session memory/disk state.
pub async fn delete_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Query(query): Query<DeleteSessionQuery>,
) -> Result<Json<ApiOk<SessionDeletedResponse>>, ApiError> {
    let record = state.sessions.get_record(&session_id).await;
    let cid = record
        .conversation
        .conversation_id
        .clone()
        .or_else(|| {
            record
                .turns
                .iter()
                .rev()
                .find_map(|t| t.conversation.conversation_id.clone())
        })
        .or_else(|| {
            query
                .conversation_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });

    let mut deleted_remote = false;
    let mut remote_error = None;

    if query.delete_remote
        && let Some(ref conv_id) = cid
    {
        match state.client.delete_conversation(conv_id).await {
            Ok(()) => deleted_remote = true,
            Err(err) => remote_error = Some(err.to_string()),
        }
    }

    state.sessions.clear(&session_id).await?;

    Ok(ApiOk::new(SessionDeletedResponse {
        session_id,
        conversation_id: cid,
        cleared: true,
        deleted_remote,
        remote_error,
    }))
}

/// `POST /api/v1/sessions/{id}/undo` — Rolls back the latest turn to its parent Gemini checkpoint.
pub async fn undo_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    body: Option<Json<UndoSessionRequest>>,
) -> Result<Json<ApiOk<SessionHistoryResponse>>, ApiError> {
    let req = body.map(|b| b.0).unwrap_or_default();

    let Some((undone, record)) = state.sessions.undo(&session_id).await? else {
        let rec = state.sessions.get_record(&session_id).await;
        return Ok(ApiOk::new(SessionHistoryResponse {
            session_id,
            changed: false,
            affected_turn: None,
            conversation: rec.conversation,
            turn_count: rec.turns.len(),
            can_undo: false,
            can_redo: !rec.redo_stack.is_empty(),
            synced_remote: false,
            deleted_remote: false,
            remote_error: None,
        }));
    };

    let mut synced_remote = false;
    let mut deleted_remote = false;
    let mut remote_error = None;

    if record.turns.is_empty() && req.delete_remote_if_empty {
        let cid = undone.conversation.conversation_id.clone().or_else(|| {
            req.conversation_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        if let Some(ref conv_id) = cid {
            match state.client.delete_conversation(conv_id).await {
                Ok(()) => deleted_remote = true,
                Err(err) => remote_error = Some(err.to_string()),
            }
        }
    } else {
        let (synced, err) = sync_remote_turn_pointer(&state, &record.conversation).await;
        synced_remote = synced;
        remote_error = err;
    }

    Ok(ApiOk::new(SessionHistoryResponse {
        session_id,
        changed: true,
        affected_turn: Some(undone),
        conversation: record.conversation,
        turn_count: record.turns.len(),
        can_undo: !record.turns.is_empty(),
        can_redo: !record.redo_stack.is_empty(),
        synced_remote,
        deleted_remote,
        remote_error,
    }))
}

/// `POST /api/v1/sessions/{id}/redo` — Restores the most recently undone turn checkpoint.
pub async fn redo_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
) -> Result<Json<ApiOk<SessionHistoryResponse>>, ApiError> {
    let Some((restored, record)) = state.sessions.redo(&session_id).await? else {
        let rec = state.sessions.get_record(&session_id).await;
        return Ok(ApiOk::new(SessionHistoryResponse {
            session_id,
            changed: false,
            affected_turn: None,
            conversation: rec.conversation,
            turn_count: rec.turns.len(),
            can_undo: !rec.turns.is_empty(),
            can_redo: false,
            synced_remote: false,
            deleted_remote: false,
            remote_error: None,
        }));
    };

    let (synced_remote, remote_error) =
        sync_remote_turn_pointer(&state, &record.conversation).await;

    Ok(ApiOk::new(SessionHistoryResponse {
        session_id,
        changed: true,
        affected_turn: Some(restored),
        conversation: record.conversation,
        turn_count: record.turns.len(),
        can_undo: !record.turns.is_empty(),
        can_redo: !record.redo_stack.is_empty(),
        synced_remote,
        deleted_remote: false,
        remote_error,
    }))
}

/// `POST /api/v1/sessions/{id}/rewind` — Rewinds conversation state to before `turn_index`
/// so a client can edit a previous message, regenerate an answer, or truncate history cleanly.
pub async fn rewind_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    Json(req): Json<RewindSessionRequest>,
) -> Result<Json<ApiOk<SessionHistoryResponse>>, ApiError> {
    let before = state.sessions.get_record(&session_id).await;
    let old_cid = before.conversation.conversation_id.clone().or_else(|| {
        req.conversation_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });

    let (changed, record) = state
        .sessions
        .rewind_to_turn(&session_id, req.turn_index, req.parent_conversation)
        .await?;

    let mut synced_remote = false;
    let mut deleted_remote = false;
    let mut remote_error = None;

    if changed {
        if req.turn_index == 0 && record.turns.is_empty() && req.delete_remote_if_empty {
            if let Some(ref conv_id) = old_cid {
                match state.client.delete_conversation(conv_id).await {
                    Ok(()) => deleted_remote = true,
                    Err(err) => remote_error = Some(err.to_string()),
                }
            }
        } else {
            let (synced, err) = sync_remote_turn_pointer(&state, &record.conversation).await;
            synced_remote = synced;
            remote_error = err;
        }
    }

    Ok(ApiOk::new(SessionHistoryResponse {
        session_id,
        changed,
        affected_turn: None,
        conversation: record.conversation,
        turn_count: record.turns.len(),
        can_undo: !record.turns.is_empty(),
        can_redo: !record.redo_stack.is_empty(),
        synced_remote,
        deleted_remote,
        remote_error,
    }))
}
