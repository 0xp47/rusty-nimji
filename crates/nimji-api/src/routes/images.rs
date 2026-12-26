use crate::error::{ApiError, ApiOk};
use crate::routes::chat::decode_base64_image;
use crate::state::AppState;
use axum::Json;
use axum::extract::{Multipart, State};
use base64::Engine;
use nimji_core::{
    ConversationState, GenerateOptions, GroundingSource, ImageAttachment, SessionTurn, StreamMeta,
    infer_mime_type,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Deserialize)]
pub struct Base64UploadRequest {
    pub file_name: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    /// Raw base64 string or `data:image/...;base64,...` data URI.
    pub data_base64: String,
}

#[derive(Debug, Deserialize)]
pub struct GenerateImageRequest {
    pub prompt: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// When true, also embeds the downloaded image as a base64 string in the JSON response.
    #[serde(default)]
    pub include_base64: bool,
}

#[derive(Debug, Deserialize)]
pub struct SearchImageRequest {
    pub query: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default = "default_true")]
    pub save_images: bool,
    #[serde(default)]
    pub include_base64: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct SavedImageItem {
    pub file_name: String,
    /// Relative HTTP URL served directly by this API (e.g. `"/images/generated/image-xxx.jpg"`).
    pub url: String,
    pub mime_type: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ImageGenerateResponse {
    pub session_id: String,
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought: Option<String>,
    pub images: Vec<SavedImageItem>,
    pub source_urls: Vec<String>,
    pub parent_conversation: ConversationState,
    pub conversation: ConversationState,
    pub meta: StreamMeta,
}

#[derive(Debug, Serialize)]
pub struct ImageSearchResponse {
    pub session_id: String,
    pub text: Option<String>,
    pub images: Vec<SavedImageItem>,
    pub source_urls: Vec<String>,
    pub sources: Vec<GroundingSource>,
    pub parent_conversation: ConversationState,
    pub conversation: ConversationState,
    pub meta: StreamMeta,
}

pub(crate) async fn build_saved_items(
    paths: &[PathBuf],
    url_prefix: &str,
    include_base64: bool,
) -> Vec<SavedImageItem> {
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image.bin")
            .to_string();
        let mime_type = infer_mime_type(&file_name).to_string();
        let size_bytes = tokio::fs::metadata(path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let base64 = if include_base64 {
            tokio::fs::read(path)
                .await
                .ok()
                .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes))
        } else {
            None
        };
        items.push(SavedImageItem {
            url: format!("{url_prefix}/{file_name}"),
            file_name,
            mime_type,
            size_bytes,
            base64,
        });
    }
    items
}

/// `POST /api/v1/images/upload` — Multipart file upload (`field name: "file"`).
pub async fn upload_multipart(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<ApiOk<ImageAttachment>>, ApiError> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request(format!("Invalid multipart payload: {e}")))?
    {
        if field.file_name().is_none() && field.name() != Some("file") {
            continue;
        }
        let file_name = field
            .file_name()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "upload.png".to_string());
        let content_type = field.content_type().map(ToOwned::to_owned);
        let bytes = field
            .bytes()
            .await
            .map_err(|e| ApiError::bad_request(format!("Failed reading upload bytes: {e}")))?;

        if bytes.is_empty() {
            return Err(ApiError::bad_request("Uploaded file is empty"));
        }

        let attachment = state
            .client
            .upload_image_bytes(&file_name, content_type.as_deref(), bytes.to_vec())
            .await?;
        return Ok(ApiOk::new(attachment));
    }

    Err(ApiError::bad_request(
        "Missing file field in multipart/form-data request",
    ))
}

/// `POST /api/v1/images/upload/base64` — JSON base64 image upload.
pub async fn upload_base64(
    State(state): State<AppState>,
    Json(req): Json<Base64UploadRequest>,
) -> Result<Json<ApiOk<ImageAttachment>>, ApiError> {
    let (bytes, inferred_mime) = decode_base64_image(&req.data_base64)?;
    let mime = req.mime_type.as_deref().or(inferred_mime.as_deref());
    let attachment = state
        .client
        .upload_image_bytes(&req.file_name, mime, bytes)
        .await?;
    Ok(ApiOk::new(attachment))
}

/// `POST /api/v1/images/generate` — Generates full-resolution (`=s0`) images via Gemini
/// and serves them at `/images/generated/<file>`.
pub async fn generate_image(
    State(state): State<AppState>,
    Json(req): Json<GenerateImageRequest>,
) -> Result<Json<ApiOk<ImageGenerateResponse>>, ApiError> {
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

    let prev_conv = state.sessions.get(&session_id).await;
    let output_dir = state.server_config.image_dir.join("generated");

    let full_prompt = format!("{} {prompt}", state.server_config.image_gen_prompt_prefix);
    let mut opts = GenerateOptions::new(full_prompt.clone());
    // Keep default Fast/Auto routing (instead of forcing Thinking) so image generation stays
    // responsive and subsequent Chat turns on the same session don't inherit heavy Thinking bias.
    opts.include_images = true;
    opts.save_images = true;
    opts.image_output_dir = Some(output_dir);

    let result = state
        .client
        .generate(opts, Some(prev_conv.clone()), None)
        .await?;
    let effective_conv = if result.conversation.choice_id.is_some()
        && (!result.saved_image_paths.is_empty()
            || !result.image_urls.is_empty()
            || result.text.is_some())
    {
        state
            .sessions
            .record_turn(
                &session_id,
                SessionTurn {
                    prompt: full_prompt,
                    response_text: result.text.clone(),
                    model_label: Some("Image Generation".to_string()),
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

    let images = build_saved_items(
        &result.saved_image_paths,
        "/images/generated",
        req.include_base64,
    )
    .await;

    Ok(ApiOk::new(ImageGenerateResponse {
        session_id,
        text: result.text,
        thought: result.thought,
        images,
        source_urls: result.image_urls,
        parent_conversation: prev_conv,
        conversation: effective_conv,
        meta: result.meta,
    }))
}

/// `POST /api/v1/images/search` — Searches Google images via Gemini and optionally downloads
/// results to `/images/searched/<file>`.
pub async fn search_images(
    State(state): State<AppState>,
    Json(req): Json<SearchImageRequest>,
) -> Result<Json<ApiOk<ImageSearchResponse>>, ApiError> {
    let query = req.query.trim();
    if query.is_empty() {
        return Err(ApiError::bad_request("Field 'query' must not be empty"));
    }

    let session_id = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let prev_conv = state.sessions.get(&session_id).await;
    let output_dir = state.server_config.image_dir.join("searched");

    let full_prompt = format!("{} {query}", state.server_config.image_search_prompt_prefix);
    let mut opts = GenerateOptions::new(full_prompt.clone());
    opts.include_images = true;
    opts.save_images = req.save_images;
    opts.image_output_dir = Some(output_dir);

    let result = state
        .client
        .generate(opts, Some(prev_conv.clone()), None)
        .await?;
    let effective_conv = if result.conversation.choice_id.is_some()
        && (!result.saved_image_paths.is_empty()
            || !result.image_urls.is_empty()
            || result.text.is_some())
    {
        state
            .sessions
            .record_turn(
                &session_id,
                SessionTurn {
                    prompt: full_prompt,
                    response_text: result.text.clone(),
                    model_label: Some("Image Search".to_string()),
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

    let images = build_saved_items(
        &result.saved_image_paths,
        "/images/searched",
        req.include_base64,
    )
    .await;

    Ok(ApiOk::new(ImageSearchResponse {
        session_id,
        text: result.text,
        images,
        source_urls: result.image_urls,
        sources: result.sources,
        parent_conversation: prev_conv,
        conversation: effective_conv,
        meta: result.meta,
    }))
}
