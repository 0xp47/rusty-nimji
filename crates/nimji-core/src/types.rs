use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Multi-turn conversation handles returned inside Gemini `StreamGenerate` payloads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice_id: Option<String>,
}

impl ConversationState {
    pub fn is_empty(&self) -> bool {
        self.conversation_id.is_none() && self.response_id.is_none() && self.choice_id.is_none()
    }
}

/// Required browser session credentials for Gemini web requests.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NimjiAuth {
    pub cookies: String,
    pub at_token: String,
    pub f_sid: String,
}

/// Configurable upstream Gemini & Google endpoints and upload metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointsConfig {
    pub gemini_base_url: String,
    pub accounts_base_url: String,
    pub google_referer_url: String,
    pub upload_url: String,
    pub lh3_host: String,
    pub gemini_app_path: String,
    pub stream_generate_path: String,
    pub batchexecute_path: String,
    pub rotate_cookies_path: String,
    pub rotate_cookies_referer_path: String,
    pub upload_push_id: String,
    pub upload_tenant_id: String,
    pub image_fallback_user_agent: String,
}

impl EndpointsConfig {
    pub fn gemini_origin(&self) -> &str {
        self.gemini_base_url.trim_end_matches('/')
    }

    pub fn gemini_referer(&self) -> String {
        format!("{}/", self.gemini_origin())
    }

    pub fn gemini_app_url(&self) -> String {
        format!("{}{}", self.gemini_origin(), self.gemini_app_path)
    }

    pub fn stream_generate_base_url(&self) -> String {
        format!("{}{}", self.gemini_origin(), self.stream_generate_path)
    }

    pub fn batchexecute_base_url(&self) -> String {
        format!("{}{}", self.gemini_origin(), self.batchexecute_path)
    }

    pub fn accounts_origin(&self) -> &str {
        self.accounts_base_url.trim_end_matches('/')
    }

    pub fn rotate_cookies_url(&self) -> String {
        format!("{}{}", self.accounts_origin(), self.rotate_cookies_path)
    }

    pub fn rotate_cookies_referer(&self) -> String {
        format!(
            "{}{}",
            self.accounts_origin(),
            self.rotate_cookies_referer_path
        )
    }
}

/// Browser-like request metadata aligned with Gemini web traffic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestContext {
    pub bl_param: String,
    pub source_path: String,
    pub req_id: String,
    pub request_uuid: String,
    pub session_fingerprint: String,
    pub request_blob: Option<String>,
    pub request_hash: Option<String>,
    pub ext_525001261_tail: u32,
    pub browser_validation: String,
    pub client_data: String,
    pub language: String,
    pub user_agent: String,
    pub chrome_full_version: String,
    pub accept_language: String,
    pub sec_ch_ua_platform: String,
    pub sec_ch_ua_platform_version: String,
    pub browser_channel: String,
    pub browser_year: String,
    pub browser_copyright: String,
}

/// Stream, HTTP pool, keepalive, upload, and image download runtime limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeOptions {
    pub stream_idle_timeout_ms: u64,
    pub stream_max_duration_ms: u64,
    pub image_stream_idle_timeout_ms: u64,
    pub image_stream_max_duration_ms: u64,
    pub connect_timeout_ms: u64,
    pub image_connect_timeout_ms: u64,
    pub pool_idle_timeout_ms: u64,
    pub image_pool_idle_timeout_ms: u64,
    pub pool_max_idle_per_host: usize,
    pub tcp_keepalive_ms: u64,
    pub auth_probe_timeout_ms: u64,
    pub rotate_cookies_timeout_ms: u64,
    pub keepalive_timeout_ms: u64,
    pub upload_start_timeout_ms: u64,
    pub upload_finalize_timeout_ms: u64,
    pub image_download_timeout_ms: u64,
    pub image_download_max_hops: usize,
    pub image_download_concurrency: usize,
    pub max_image_download_bytes: usize,
}

/// Batchexecute keepalive configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeepaliveBatchexecuteConfig {
    pub rpc_id: String,
    pub f_req_outer_json: Option<String>,
    pub inner_payload_json: Option<String>,
    pub goog_ext_525001261_jspb: Option<String>,
}

/// Complete configuration for constructing a [`crate::NimjiClient`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NimjiConfig {
    pub auth: NimjiAuth,
    pub endpoints: EndpointsConfig,
    pub context: RequestContext,
    pub conversation: ConversationState,
    pub runtime: RuntimeOptions,
    pub keepalive: KeepaliveBatchexecuteConfig,
}

/// An image uploaded to `push.clients6.google.com/upload/` as a Gemini contribution token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    /// Contribution path of the form `/contrib_service/ttl_1d/<token>`.
    pub token_path: String,
    /// MIME type, e.g. `"image/png"`, `"image/jpeg"`.
    pub mime_type: String,
    /// Original filename used when uploading.
    pub file_name: String,
}

/// Model routing speed tier for Gemini Web `StreamGenerate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelMode {
    /// Fastest default Gemini Web model (omits the heavy Thinking/Pro model override header).
    #[default]
    Fast,
    /// Deeper reasoning / thinking model using the configured `session_fingerprint` header.
    Thinking,
}

/// Options for a single `generate()` call.
#[derive(Debug, Clone)]
pub struct GenerateOptions {
    pub prompt: String,
    pub model: ModelMode,
    pub include_images: bool,
    pub save_images: bool,
    pub image_output_dir: Option<PathBuf>,
    pub image_attachment: Option<ImageAttachment>,
}

impl GenerateOptions {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            model: ModelMode::Fast,
            include_images: true,
            save_images: false,
            image_output_dir: None,
            image_attachment: None,
        }
    }
}

/// Grounding / web search citation extracted from Gemini responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroundingSource {
    pub title: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Raw HTTP & streaming metadata from a `StreamGenerate` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamMeta {
    pub status_code: u16,
    pub content_type: String,
    pub raw_size: usize,
    pub chunk_count: usize,
}

/// Scored text candidate tuple used internally while ranking heuristic extractions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateScore {
    pub value: String,
    pub score: i32,
}

/// Output of `parser::extract_response()`.
#[derive(Debug, Clone, Default)]
pub struct ExtractedPayload {
    pub text: Option<String>,
    pub thought: Option<String>,
    pub image_urls: Vec<String>,
    pub sources: Vec<GroundingSource>,
    pub candidates: Vec<CandidateScore>,
    pub conversation: ConversationState,
}

/// Complete response from `NimjiClient::generate()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerateResult {
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought: Option<String>,
    pub image_urls: Vec<String>,
    pub sources: Vec<GroundingSource>,
    pub saved_image_paths: Vec<PathBuf>,
    pub conversation: ConversationState,
    pub meta: StreamMeta,
}

/// Result of probing `gemini.google.com/app` for an active signed-in session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionAuthStatus {
    pub signed_in: bool,
    pub status_code: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bl_param: Option<String>,
    pub rotated_cookies: bool,
    /// Updated tokens & cookies kept internal (never serialized to public API responses).
    #[serde(skip)]
    pub at_token: Option<String>,
    #[serde(skip)]
    pub f_sid: Option<String>,
    #[serde(skip)]
    pub updated_cookies: Option<String>,
}
