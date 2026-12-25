//! `nimji-core` — Async Rust client library for Google Gemini web `StreamGenerate`,
//! multimodal resumable image uploads, full-resolution image generation/search downloads,
//! cookie rotation, and session health checks.

pub mod auth;
pub mod client;
pub mod config;
pub mod conversations;
pub mod defaults;
pub mod error;
pub mod images;
pub mod models;
pub mod parser;
pub mod protocol;
pub mod session;
pub mod types;

pub use auth::{check_gemini_session_auth, rotate_google_cookies, run_batchexecute_keepalive};
pub use client::{NimjiClient, ResolvedModel, StreamDelta};
pub use config::{load_config, resolve_bl_param, strip_json_comments, validate_config};
pub use conversations::{
    RemoteConversationOp, delete_remote_conversation, mark_remote_last_turn,
    pin_remote_conversation, rename_remote_conversation,
};
pub use error::{NimjiError, Result, redact_error_body};
pub use images::{
    download_images, infer_mime_type, upgrade_gg_dl_urls, upload_image_bytes, upload_image_file,
};
pub use models::{
    ModelsFetchResult, fetch_available_models, mode_category_name, parse_user_status_models,
};
pub use parser::{
    extract_response, is_signed_out_image_gen_refusal, sort_stable_google_image_urls,
};
pub use protocol::headers::{filter_google_dot_com_cookies, merge_cookie_header};
pub use session::{SessionManager, SessionRecord, SessionTurn};
pub use types::{
    CandidateScore, ConversationState, EndpointsConfig, ExtractedPayload, GeminiModel,
    GenerateOptions, GenerateResult, GroundingSource, ImageAttachment, KeepaliveBatchexecuteConfig,
    ModelCatalog, ModelMode, ModelSelection, NimjiAuth, NimjiConfig, RequestContext,
    RuntimeOptions, SessionAuthStatus, StreamMeta,
};
