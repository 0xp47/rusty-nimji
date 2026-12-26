use crate::auth::{check_gemini_session_auth, rotate_google_cookies, run_batchexecute_keepalive};
use crate::config::{random_req_id, validate_config};
use crate::conversations::{
    delete_remote_conversation, mark_remote_last_turn, pin_remote_conversation,
    rename_remote_conversation,
};
use crate::error::{NimjiError, Result, redact_error_body};
use crate::images::{download_images, upgrade_gg_dl_urls, upload_image_bytes, upload_image_file};
use crate::models::fetch_available_models;
use crate::parser::{
    extract_response, extract_stream_frame_deltas, extract_stream_rpc_error,
    is_generated_google_image_url, is_signed_out_image_gen_refusal, sort_stable_google_image_urls,
};
use crate::protocol::headers::{
    build_stream_headers_for_selection, extract_set_cookies, merge_cookie_header,
};
use crate::protocol::payload::{build_stream_generate_url, build_stream_payload};
use crate::protocol::stream::{IncrementalStreamParser, parse_stream_chunks};
use crate::types::{
    ConversationState, GenerateOptions, GenerateResult, ImageAttachment, ModelCatalog, ModelMode,
    ModelSelection, NimjiAuth, NimjiConfig, SessionAuthStatus, StreamMeta,
};
use futures_util::StreamExt;
use reqwest::header::CONTENT_TYPE;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, mpsc};
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Incremental live streaming chunk emitted while Gemini is reasoning or answering.
///
/// `Token` / `Thought` carry pure suffix deltas; `TokenReplace` / `ThoughtReplace` carry
/// a revised full snapshot whenever Gemini edits earlier characters mid-stream (for example
/// inserting inline citations or markdown formatting) so clients never freeze or cut off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamDelta {
    Thought(String),
    ThoughtReplace(String),
    Token(String),
    TokenReplace(String),
}

/// Resolved model target validated against the active account's unlocked Gemini models.
#[derive(Debug, Clone)]
pub struct ResolvedModel {
    pub id: String,
    pub label: String,
    pub mode: ModelMode,
    pub selection: Option<ModelSelection>,
}

struct ActiveSession {
    auth: NimjiAuth,
    bl_param: String,
}

/// Async, thread-safe Gemini web `StreamGenerate` client with fresh-connection HTTP/1.1 streaming,
/// pre-content stall retries, automatic `Set-Cookie` / `RotateCookies` refreshing, live model
/// catalog discovery, multimodal upload, and host-scoped `=s0` image downloads.
#[derive(Clone)]
pub struct NimjiClient {
    base_config: Arc<NimjiConfig>,
    active: Arc<RwLock<ActiveSession>>,
    models_cache: Arc<RwLock<Option<(Instant, ModelCatalog)>>>,
    /// Short-TTL pooled HTTP/1.1 client for `/app`, `/batchexecute`, `RotateCookies`, and uploads.
    http: reqwest::Client,
    /// Non-pooled HTTP/1.1 client (`pool_max_idle_per_host(0)`) dedicated to `StreamGenerate`
    /// so streaming POSTs avoid both stale pooled sockets and Rust `h2` fingerprint tarpitting.
    stream_http: reqwest::Client,
    /// Separate HTTP/1.1 client with redirects disabled so image downloads enforce per-host cookie scoping.
    no_redirect_http: reqwest::Client,
}

impl NimjiClient {
    /// Creates a new [`NimjiClient`] after validating required auth fields.
    pub fn new(config: NimjiConfig) -> Result<Self> {
        validate_config(&config)?;
        Self::build(config)
    }

    /// Creates a new [`NimjiClient`] even if `COOKIES` / `AT_TOKEN` / `F_SID` are not set yet.
    /// Useful for API servers waiting for credentials to be pushed by the browser extension.
    pub fn new_allow_empty(config: NimjiConfig) -> Result<Self> {
        Self::build(config)
    }

    fn build(config: NimjiConfig) -> Result<Self> {
        let http = reqwest::Client::builder()
            .http1_only()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_millis(config.runtime.pool_idle_timeout_ms))
            .pool_max_idle_per_host(config.runtime.pool_max_idle_per_host)
            .tcp_keepalive(Duration::from_millis(config.runtime.tcp_keepalive_ms))
            .connect_timeout(Duration::from_millis(config.runtime.connect_timeout_ms))
            .build()?;

        let stream_http = reqwest::Client::builder()
            .http1_only()
            .tcp_nodelay(true)
            .pool_max_idle_per_host(0)
            .tcp_keepalive(Duration::from_millis(config.runtime.tcp_keepalive_ms))
            .connect_timeout(Duration::from_millis(config.runtime.connect_timeout_ms))
            .build()?;

        let no_redirect_http = reqwest::Client::builder()
            .http1_only()
            .tcp_nodelay(true)
            .redirect(reqwest::redirect::Policy::none())
            .pool_idle_timeout(Duration::from_millis(
                config.runtime.image_pool_idle_timeout_ms,
            ))
            .connect_timeout(Duration::from_millis(
                config.runtime.image_connect_timeout_ms,
            ))
            .build()?;

        let active = ActiveSession {
            auth: config.auth.clone(),
            bl_param: config.context.bl_param.clone(),
        };

        Ok(Self {
            base_config: Arc::new(config),
            active: Arc::new(RwLock::new(active)),
            models_cache: Arc::new(RwLock::new(None)),
            http,
            stream_http,
            no_redirect_http,
        })
    }

    /// Returns `true` when `COOKIES`, `AT_TOKEN`, and `F_SID` are all non-empty.
    pub async fn has_credentials(&self) -> bool {
        let guard = self.active.read().await;
        !guard.auth.cookies.is_empty()
            && !guard.auth.at_token.is_empty()
            && !guard.auth.f_sid.is_empty()
    }

    async fn snapshot_config(&self) -> NimjiConfig {
        let guard = self.active.read().await;
        let mut cfg = (*self.base_config).clone();
        cfg.auth = guard.auth.clone();
        cfg.context.bl_param = guard.bl_param.clone();
        cfg
    }

    async fn merge_incoming_cookies(&self, set_cookies: &[String]) {
        if set_cookies.is_empty() {
            return;
        }
        let mut guard = self.active.write().await;
        guard.auth.cookies = merge_cookie_header(&guard.auth.cookies, set_cookies);
    }

    /// Probes `gemini.google.com/app` without mutating active credentials.
    pub async fn check_session(&self) -> SessionAuthStatus {
        let cfg = self.snapshot_config().await;
        if validate_config(&cfg).is_err() {
            return SessionAuthStatus {
                signed_in: false,
                status_code: 0,
                reason: Some(
                    "No Gemini credentials configured yet — connect the Rusty Nimji browser extension or set .env."
                        .to_string(),
                ),
                bl_param: None,
                rotated_cookies: false,
                at_token: None,
                f_sid: None,
                updated_cookies: None,
            };
        }
        check_gemini_session_auth(&self.http, &cfg, false).await
    }

    /// Probes `gemini.google.com/app`, attempts `RotateCookies` if needed, and updates
    /// in-memory cookies, `SNlM0e`, `FdrFJe`, and `bl_param` when signed in.
    pub async fn refresh_session(&self) -> SessionAuthStatus {
        let cfg = self.snapshot_config().await;
        if validate_config(&cfg).is_err() {
            return SessionAuthStatus {
                signed_in: false,
                status_code: 0,
                reason: Some(
                    "No Gemini credentials configured yet — connect the Rusty Nimji browser extension or set .env."
                        .to_string(),
                ),
                bl_param: None,
                rotated_cookies: false,
                at_token: None,
                f_sid: None,
                updated_cookies: None,
            };
        }
        let status = check_gemini_session_auth(&self.http, &cfg, true).await;

        let mut guard = self.active.write().await;
        if let Some(ref updated) = status.updated_cookies {
            guard.auth.cookies = updated.clone();
        }
        if status.signed_in {
            if let Some(ref at) = status.at_token {
                guard.auth.at_token = at.clone();
            }
            if let Some(ref fsid) = status.f_sid {
                guard.auth.f_sid = fsid.clone();
            }
            if let Some(ref bl) = status.bl_param {
                guard.bl_param = bl.clone();
            }
        }
        drop(guard);
        // Only invalidate models_cache when auth state changed (signed-out <-> signed-in) so
        // periodic cookie rotation / extension auto-syncs don't cause an extra 800ms model probe.
        {
            let mut cache = self.models_cache.write().await;
            if let Some((_, ref cached)) = *cache
                && cached.signed_in != status.signed_in
            {
                *cache = None;
            }
        }
        status
    }

    /// Replaces in-memory Gemini credentials at runtime (e.g. pushed from the browser extension)
    /// and immediately verifies the new session against `gemini.google.com/app`.
    pub async fn update_credentials(
        &self,
        auth: NimjiAuth,
        bl_param: Option<String>,
    ) -> Result<SessionAuthStatus> {
        let mut check_cfg = (*self.base_config).clone();
        check_cfg.auth = auth.clone();
        validate_config(&check_cfg)?;

        let was_empty = !self.has_credentials().await;
        {
            let mut guard = self.active.write().await;
            guard.auth = auth;
            if let Some(bl) = bl_param
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                guard.bl_param = bl;
            }
        }
        if was_empty {
            *self.models_cache.write().await = None;
        }

        Ok(self.refresh_session().await)
    }

    /// Fetches the live list of **unlocked / available** Gemini Web models for this account
    /// (`GetUserStatus` / `otAQ7b`), caching the result for `runtime.models_cache_ttl_ms`.
    pub async fn list_models(&self, force_refresh: bool) -> Result<ModelCatalog> {
        let ttl = Duration::from_millis(self.base_config.runtime.models_cache_ttl_ms);
        if !force_refresh {
            let guard = self.models_cache.read().await;
            if let Some((fetched_at, ref catalog)) = *guard
                && fetched_at.elapsed() < ttl
            {
                return Ok(catalog.clone());
            }
        }

        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;

        let mut fetched = fetch_available_models(&self.http, &cfg).await?;
        self.merge_incoming_cookies(&fetched.set_cookies).await;

        if !fetched.catalog.signed_in {
            let refreshed = self.refresh_session().await;
            if refreshed.signed_in {
                let fresh_cfg = self.snapshot_config().await;
                if let Ok(retried) = fetch_available_models(&self.http, &fresh_cfg).await {
                    self.merge_incoming_cookies(&retried.set_cookies).await;
                    fetched = retried;
                }
            }
        }

        *self.models_cache.write().await = Some((Instant::now(), fetched.catalog.clone()));
        Ok(fetched.catalog)
    }

    /// Resolves an optional user-supplied model selector (live model `id`, `short_name`, `title`,
    /// or preset `"auto"` / `"fast"` / `"thinking"`) against the account's unlocked model catalog.
    /// Rejects locked or unavailable models cleanly.
    pub async fn resolve_model(&self, requested: Option<&str>) -> Result<ResolvedModel> {
        let trimmed = requested.map(str::trim).filter(|s| !s.is_empty());
        let Some(query) = trimmed else {
            return Ok(ResolvedModel {
                id: "auto".to_string(),
                label: "Auto".to_string(),
                mode: ModelMode::Fast,
                selection: None,
            });
        };

        let q = query.to_ascii_lowercase();
        let catalog_res = self.list_models(false).await;

        if let Ok(catalog) = catalog_res {
            // 1. Direct match against any unlocked model identifier or display label
            let direct = catalog.models.iter().find(|m| {
                m.id.eq_ignore_ascii_case(query)
                    || m.short_name.eq_ignore_ascii_case(query)
                    || m.title.eq_ignore_ascii_case(query)
                    || m.mode_id
                        .as_deref()
                        .is_some_and(|v| v.eq_ignore_ascii_case(query))
                    || m.mode_variant_id
                        .as_deref()
                        .is_some_and(|v| v.eq_ignore_ascii_case(query))
                    || m.mode_category_name
                        .as_deref()
                        .is_some_and(|v| v.eq_ignore_ascii_case(query))
            });

            // 2. Friendly aliases mapped strictly onto unlocked models
            let aliased = direct.or_else(|| match q.as_str() {
                "auto" => catalog
                    .models
                    .iter()
                    .find(|m| {
                        m.mode_category == Some(4)
                            || m.short_name.eq_ignore_ascii_case("auto")
                            || m.is_default
                    })
                    .or_else(|| catalog.models.first()),
                "fast" => catalog
                    .models
                    .iter()
                    .find(|m| m.mode_category == Some(1))
                    .or_else(|| {
                        catalog
                            .models
                            .iter()
                            .find(|m| m.mode_category == Some(6) || m.is_default)
                    }),
                "thinking" | "pro" => catalog
                    .models
                    .iter()
                    .find(|m| m.mode_category == Some(2) || m.mode_category == Some(3))
                    .or_else(|| {
                        catalog
                            .models
                            .iter()
                            .find(|m| m.thinking_level.is_some_and(|l| l >= 2))
                    }),
                _ => None,
            });

            if let Some(m) = aliased {
                let mode = if matches!(m.mode_category, Some(2) | Some(3) | Some(8)) {
                    ModelMode::Thinking
                } else {
                    ModelMode::Fast
                };
                return Ok(ResolvedModel {
                    id: m.id.clone(),
                    label: m.short_name.clone(),
                    mode,
                    selection: Some(m.to_selection()),
                });
            }

            if q == "fast" || q == "auto" {
                return Ok(ResolvedModel {
                    id: q,
                    label: "Auto".to_string(),
                    mode: ModelMode::Fast,
                    selection: None,
                });
            }
            if q == "thinking" {
                return Ok(ResolvedModel {
                    id: "thinking".to_string(),
                    label: "Thinking".to_string(),
                    mode: ModelMode::Thinking,
                    selection: None,
                });
            }

            return Err(NimjiError::InvalidConfig(format!(
                "Model '{query}' is locked or unavailable on this Gemini account"
            )));
        }

        match q.as_str() {
            "fast" | "auto" => Ok(ResolvedModel {
                id: q,
                label: "Auto".to_string(),
                mode: ModelMode::Fast,
                selection: None,
            }),
            "thinking" => Ok(ResolvedModel {
                id: "thinking".to_string(),
                label: "Thinking".to_string(),
                mode: ModelMode::Thinking,
                selection: None,
            }),
            _ => Err(NimjiError::InvalidConfig(format!(
                "Unable to verify model '{query}' against Gemini account catalog"
            ))),
        }
    }

    /// Uploads raw image bytes and returns an [`ImageAttachment`] contribution token.
    pub async fn upload_image_bytes(
        &self,
        file_name: &str,
        mime_type: Option<&str>,
        bytes: Vec<u8>,
    ) -> Result<ImageAttachment> {
        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;
        upload_image_bytes(&self.http, &cfg, file_name, mime_type, bytes).await
    }

    /// Uploads a local image file and returns an [`ImageAttachment`] contribution token.
    pub async fn upload_image_file(&self, file_path: &Path) -> Result<ImageAttachment> {
        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;
        upload_image_file(&self.http, &cfg, file_path).await
    }

    /// Permanently deletes a conversation (`c_...`) on `gemini.google.com` (`DeleteConversation` / `GzXR5e`).
    pub async fn delete_conversation(&self, conversation_id: &str) -> Result<()> {
        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;
        match delete_remote_conversation(&self.http, &cfg, conversation_id).await {
            Ok(op) => {
                self.merge_incoming_cookies(&op.set_cookies).await;
                Ok(())
            }
            Err(NimjiError::SignedOutSession(_)) => {
                let refreshed = self.refresh_session().await;
                if refreshed.signed_in {
                    let fresh_cfg = self.snapshot_config().await;
                    let op =
                        delete_remote_conversation(&self.http, &fresh_cfg, conversation_id).await?;
                    self.merge_incoming_cookies(&op.set_cookies).await;
                    return Ok(());
                }
                Err(NimjiError::SignedOutSession(
                    refreshed.reason.unwrap_or_else(|| {
                        "Session is signed out; sync cookies to delete on Gemini.".to_string()
                    }),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Renames a conversation (`c_...`) on `gemini.google.com` (`UpdateConversation` / `MUAZcd`).
    pub async fn rename_conversation(&self, conversation_id: &str, title: &str) -> Result<()> {
        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;
        match rename_remote_conversation(&self.http, &cfg, conversation_id, title).await {
            Ok(op) => {
                self.merge_incoming_cookies(&op.set_cookies).await;
                Ok(())
            }
            Err(NimjiError::SignedOutSession(_)) => {
                let refreshed = self.refresh_session().await;
                if refreshed.signed_in {
                    let fresh_cfg = self.snapshot_config().await;
                    let op =
                        rename_remote_conversation(&self.http, &fresh_cfg, conversation_id, title)
                            .await?;
                    self.merge_incoming_cookies(&op.set_cookies).await;
                    return Ok(());
                }
                Err(NimjiError::SignedOutSession(
                    refreshed.reason.unwrap_or_else(|| {
                        "Session is signed out; sync cookies to rename on Gemini.".to_string()
                    }),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Pins or unpins a conversation (`c_...`) on `gemini.google.com` (`BatchPinConversations` / `YRqng`).
    pub async fn pin_conversation(&self, conversation_id: &str, pinned: bool) -> Result<()> {
        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;
        match pin_remote_conversation(&self.http, &cfg, conversation_id, pinned).await {
            Ok(op) => {
                self.merge_incoming_cookies(&op.set_cookies).await;
                Ok(())
            }
            Err(NimjiError::SignedOutSession(_)) => {
                let refreshed = self.refresh_session().await;
                if refreshed.signed_in {
                    let fresh_cfg = self.snapshot_config().await;
                    let op =
                        pin_remote_conversation(&self.http, &fresh_cfg, conversation_id, pinned)
                            .await?;
                    self.merge_incoming_cookies(&op.set_cookies).await;
                    return Ok(());
                }
                Err(NimjiError::SignedOutSession(
                    refreshed.reason.unwrap_or_else(|| {
                        "Session is signed out; sync cookies to pin on Gemini.".to_string()
                    }),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Updates Gemini Web's active last-turn pointer (`MarkLastConversationTurn` / `kOWVAe`)
    /// when undoing, redoing, or rewinding to an earlier conversation branch.
    pub async fn mark_last_turn(&self, state: &ConversationState) -> Result<()> {
        let cfg = self.snapshot_config().await;
        validate_config(&cfg)?;
        match mark_remote_last_turn(&self.http, &cfg, state).await {
            Ok(op) => {
                self.merge_incoming_cookies(&op.set_cookies).await;
                Ok(())
            }
            Err(NimjiError::SignedOutSession(_)) => {
                let refreshed = self.refresh_session().await;
                if refreshed.signed_in {
                    let fresh_cfg = self.snapshot_config().await;
                    let op = mark_remote_last_turn(&self.http, &fresh_cfg, state).await?;
                    self.merge_incoming_cookies(&op.set_cookies).await;
                    return Ok(());
                }
                Err(NimjiError::SignedOutSession(
                    refreshed.reason.unwrap_or_else(|| {
                        "Session is signed out; sync cookies to update turn state on Gemini."
                            .to_string()
                    }),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Generates a response using an explicit conversation state (concurrent across sessions).
    pub async fn generate(
        &self,
        options: GenerateOptions,
        conversation: Option<ConversationState>,
        token_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> Result<GenerateResult> {
        let (delta_tx, forwarder) = match token_tx {
            Some(tx) => {
                let (dtx, mut drx) = mpsc::unbounded_channel::<StreamDelta>();
                let handle = tokio::spawn(async move {
                    while let Some(ev) = drx.recv().await {
                        if let StreamDelta::Token(tok) = ev
                            && tx.send(tok).is_err()
                        {
                            break;
                        }
                    }
                });
                (Some(dtx), Some(handle))
            }
            None => (None, None),
        };
        let result = self
            .run_generate(options, conversation.unwrap_or_default(), delta_tx, false)
            .await;
        if let Some(handle) = forwarder {
            let _ = handle.await;
        }
        result
    }

    /// Generates a response while streaming both live reasoning (`Thought`) and reply (`Token`) deltas.
    pub async fn generate_with_deltas(
        &self,
        options: GenerateOptions,
        conversation: Option<ConversationState>,
        delta_tx: Option<mpsc::UnboundedSender<StreamDelta>>,
    ) -> Result<GenerateResult> {
        self.run_generate(options, conversation.unwrap_or_default(), delta_tx, false)
            .await
    }

    async fn run_generate(
        &self,
        options: GenerateOptions,
        conversation: ConversationState,
        delta_tx: Option<mpsc::UnboundedSender<StreamDelta>>,
        has_refreshed_for_auth: bool,
    ) -> Result<GenerateResult> {
        let mut req_cfg = self.snapshot_config().await;
        validate_config(&req_cfg)?;
        req_cfg.context.req_id = random_req_id();
        req_cfg.context.request_uuid = Uuid::new_v4().to_string().to_uppercase();
        // Match real Gemini Web `source-path` (`/app` for new chats, `/app/<cid>` for follow-ups).
        req_cfg.context.source_path = match conversation.conversation_id.as_deref() {
            Some(cid) if !cid.trim().is_empty() => {
                let bare = cid.trim().strip_prefix("c_").unwrap_or(cid.trim());
                format!("{}/{}", req_cfg.endpoints.gemini_app_path, bare)
            }
            _ => req_cfg.endpoints.gemini_app_path.clone(),
        };

        // Dedicated image endpoints (`/images/generate`, `/images/search`) need longer thinking/rendering
        // windows than interactive text chat (which sets `save_generated_images_only = true`).
        let is_dedicated_image_op = options.save_images && !options.save_generated_images_only;
        let header_timeout = Duration::from_millis(req_cfg.runtime.stream_header_timeout_ms);
        let first_token_timeout = if is_dedicated_image_op {
            Duration::from_millis(req_cfg.runtime.stream_first_token_timeout_ms.max(40_000))
        } else {
            Duration::from_millis(req_cfg.runtime.stream_first_token_timeout_ms)
        };
        let idle_timeout = Duration::from_millis(if is_dedicated_image_op {
            req_cfg.runtime.image_stream_idle_timeout_ms
        } else {
            req_cfg.runtime.stream_idle_timeout_ms
        });
        let max_duration = Duration::from_millis(if is_dedicated_image_op {
            req_cfg.runtime.image_stream_max_duration_ms
        } else {
            req_cfg.runtime.stream_max_duration_ms
        });

        let started = Instant::now();
        let mut status_code = 0u16;
        let mut content_type = String::new();
        let mut raw_bytes: Vec<u8> = Vec::new();
        let mut streamed_chunks: Vec<serde_json::Value> = Vec::new();

        let emit_from_chunks = |chunks: &[serde_json::Value],
                                tx: Option<&mpsc::UnboundedSender<StreamDelta>>,
                                emitted_thought: &mut String,
                                emitted_text: &mut String|
         -> bool {
            let mut saw_content = false;
            for frame in chunks {
                let (partial_thought, partial_text) = extract_stream_frame_deltas(frame);
                if let Some(partial_thought) = partial_thought {
                    saw_content = true;
                    if partial_thought != *emitted_thought {
                        if partial_thought.len() > emitted_thought.len()
                            && partial_thought.starts_with(emitted_thought.as_str())
                        {
                            let delta = partial_thought[emitted_thought.len()..].to_string();
                            *emitted_thought = partial_thought;
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamDelta::Thought(delta));
                            }
                        } else if emitted_thought.is_empty()
                            || partial_thought.len() + 64 >= emitted_thought.len()
                        {
                            *emitted_thought = partial_thought.clone();
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamDelta::ThoughtReplace(partial_thought));
                            }
                        }
                    }
                }
                if let Some(partial_text) = partial_text {
                    saw_content = true;
                    if partial_text != *emitted_text {
                        if partial_text.len() > emitted_text.len()
                            && partial_text.starts_with(emitted_text.as_str())
                        {
                            let delta = partial_text[emitted_text.len()..].to_string();
                            *emitted_text = partial_text;
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamDelta::Token(delta));
                            }
                        } else if emitted_text.is_empty()
                            || partial_text.len() + 64 >= emitted_text.len()
                        {
                            // Gemini revised earlier characters (e.g. inserted inline `[cite: 1]` or
                            // markdown formatting) — sync the full revised snapshot so live streaming
                            // continues smoothly instead of freezing on a broken `starts_with` check.
                            *emitted_text = partial_text.clone();
                            if let Some(tx) = tx {
                                let _ = tx.send(StreamDelta::TokenReplace(partial_text));
                            }
                        }
                    }
                }
            }
            saw_content
        };

        // Attempt up to 3 fresh HTTP/1.1 connections (2 for dedicated image generation) if headers
        // or the first meaningful content frame (thought/token/image) stalls before any output is
        // emitted. Checking `received_meaningful_frame` instead of `raw_bytes.is_empty()` ensures
        // an immediate 186-byte `["c_...", "r_..."]` header frame never masks a silent upstream hang.
        let max_attempts: usize = if is_dedicated_image_op { 2 } else { 3 };
        let mut last_connect_err: Option<NimjiError> = None;
        for attempt in 0..max_attempts {
            if attempt > 0 {
                req_cfg.context.req_id = random_req_id();
                req_cfg.context.request_uuid = Uuid::new_v4().to_string().to_uppercase();
                warn!(
                    attempt,
                    "Retrying StreamGenerate on a fresh HTTP/1.1 connection after pre-content stall"
                );
            }

            let url = build_stream_generate_url(&req_cfg);
            let headers = build_stream_headers_for_selection(
                &req_cfg,
                options.model_selection.as_ref(),
                options.model,
            );
            let body = build_stream_payload(
                &req_cfg,
                &options.prompt,
                Some(&conversation),
                options.image_attachment.as_ref(),
            );

            let attempt_started = Instant::now();
            let res = match tokio::time::timeout(
                header_timeout,
                self.stream_http
                    .post(&url)
                    .headers(headers)
                    .body(body)
                    .send(),
            )
            .await
            {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => {
                    last_connect_err = Some(NimjiError::Transport(err));
                    continue;
                }
                Err(_) => {
                    last_connect_err = Some(NimjiError::HttpStatus {
                        status: 504,
                        body: format!(
                            "Upstream Gemini timed out before sending response headers ({:?})",
                            header_timeout
                        ),
                    });
                    continue;
                }
            };

            status_code = res.status().as_u16();
            content_type = res
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("unknown")
                .to_string();
            let set_cookies = extract_set_cookies(res.headers());
            self.merge_incoming_cookies(&set_cookies).await;

            raw_bytes.clear();
            streamed_chunks.clear();
            let mut inc_parser = IncrementalStreamParser::new();
            let mut emitted_text = String::new();
            let mut emitted_thought = String::new();
            let mut received_meaningful_frame = false;
            let mut stream = res.bytes_stream();
            let mut stalled_before_content = false;
            let mut timed_out_without_content = false;

            // Keep total multi-attempt wait well below mobile/Cloudflare ~60s stream cutoffs
            // (10s -> 12s -> 16s = 38s worst case for chat; 40s -> 55s for dedicated image ops).
            let first_budget = if is_dedicated_image_op {
                if attempt == 0 {
                    first_token_timeout
                } else {
                    first_token_timeout.saturating_add(Duration::from_secs(15))
                }
            } else {
                match attempt {
                    0 => first_token_timeout,
                    1 => first_token_timeout.saturating_add(Duration::from_secs(2)),
                    _ => first_token_timeout
                        .saturating_add(Duration::from_secs(6))
                        .min(idle_timeout),
                }
            };

            loop {
                let elapsed = started.elapsed();
                if elapsed >= max_duration {
                    debug!(
                        "Stream reached max duration ({:?}), finalizing",
                        max_duration
                    );
                    break;
                }
                let remaining = max_duration - elapsed;

                let wait = if !received_meaningful_frame {
                    // Enforce a hard wall-clock budget for the first meaningful frame on this
                    // attempt so trickling keepalive/metadata frames cannot stretch a silent hang.
                    let spent = attempt_started.elapsed();
                    if spent >= first_budget {
                        last_connect_err = Some(NimjiError::HttpStatus {
                            status: 504,
                            body: format!(
                                "Upstream Gemini stalled before first token ({:?})",
                                first_budget
                            ),
                        });
                        if attempt + 1 < max_attempts {
                            stalled_before_content = true;
                        } else {
                            timed_out_without_content = true;
                        }
                        break;
                    }
                    (first_budget - spent).min(remaining)
                } else {
                    idle_timeout.min(remaining)
                };

                match tokio::time::timeout(wait, stream.next()).await {
                    Ok(Some(Ok(chunk))) => {
                        raw_bytes.extend_from_slice(&chunk);
                        if !received_meaningful_frame
                            && chunk
                                .windows(b"lh3.googleusercontent.com/".len())
                                .any(|w| w == b"lh3.googleusercontent.com/")
                        {
                            received_meaningful_frame = true;
                        }
                        let new_chunks = inc_parser.push(&chunk);
                        if !new_chunks.is_empty() {
                            if emit_from_chunks(
                                &new_chunks,
                                delta_tx.as_ref(),
                                &mut emitted_thought,
                                &mut emitted_text,
                            ) {
                                received_meaningful_frame = true;
                            }
                            streamed_chunks.extend(new_chunks);
                        }
                    }
                    Ok(Some(Err(err))) => {
                        if !received_meaningful_frame && attempt + 1 < max_attempts {
                            last_connect_err = Some(NimjiError::Transport(err));
                            stalled_before_content = true;
                            break;
                        }
                        return Err(NimjiError::Transport(err));
                    }
                    Ok(None) => {
                        let tail = inc_parser.finish();
                        if !tail.is_empty() {
                            if emit_from_chunks(
                                &tail,
                                delta_tx.as_ref(),
                                &mut emitted_thought,
                                &mut emitted_text,
                            ) {
                                received_meaningful_frame = true;
                            }
                            streamed_chunks.extend(tail);
                        }
                        if !received_meaningful_frame
                            && status_code == 200
                            && raw_bytes.len() < 128
                            && attempt + 1 < max_attempts
                        {
                            last_connect_err = Some(NimjiError::HttpStatus {
                                status: 502,
                                body:
                                    "Upstream Gemini closed StreamGenerate before sending content"
                                        .to_string(),
                            });
                            stalled_before_content = true;
                        }
                        break;
                    }
                    Err(_) => {
                        if !received_meaningful_frame {
                            last_connect_err = Some(NimjiError::HttpStatus {
                                status: 504,
                                body: format!(
                                    "Upstream Gemini stalled before emitting first content frame ({:?})",
                                    first_budget
                                ),
                            });
                            if attempt + 1 < max_attempts {
                                stalled_before_content = true;
                            } else {
                                timed_out_without_content = true;
                            }
                            break;
                        }
                        debug!(
                            "Stream idle timeout ({:?}), finalizing partial response",
                            idle_timeout
                        );
                        break;
                    }
                }
            }

            if stalled_before_content {
                continue;
            }
            if !timed_out_without_content {
                last_connect_err = None;
            }
            break;
        }

        if let Some(err) = last_connect_err {
            return Err(err);
        }

        let raw = String::from_utf8_lossy(&raw_bytes).into_owned();
        if status_code != 200 {
            return Err(NimjiError::HttpStatus {
                status: status_code,
                body: redact_error_body(&raw, 1200),
            });
        }

        let chunks = if streamed_chunks.is_empty() {
            parse_stream_chunks(&raw)
        } else {
            streamed_chunks
        };
        let extracted = extract_response(&chunks, Some(&raw));

        // Surface concrete Gemini RPC errors (rate-limit 1052, auth 7/16, invalid conversation 1037)
        // instead of returning an empty reply and poisoning the session with half-populated handles.
        if extracted.text.is_none()
            && extracted.image_urls.is_empty()
            && let Some(rpc_code) = extract_stream_rpc_error(&chunks)
        {
            if (rpc_code == 7 || rpc_code == 16) && !has_refreshed_for_auth {
                let refreshed = self.refresh_session().await;
                if refreshed.signed_in {
                    return Box::pin(self.run_generate(options, conversation, delta_tx, true))
                        .await;
                }
                return Err(NimjiError::SignedOutSession(
                    refreshed.reason.unwrap_or_else(|| {
                        format!(
                            "Gemini StreamGenerate rejected (RPC code {rpc_code}); sync signed-in cookies."
                        )
                    }),
                ));
            }
            let (status, msg) = match rpc_code {
                1052 => (
                    429,
                    "Gemini rate limit reached (RPC 1052) — wait a few seconds and retry."
                        .to_string(),
                ),
                1037 => (
                    502,
                    "Gemini rejected the conversation checkpoint (RPC 1037) — try Regenerate or start a New Chat."
                        .to_string(),
                ),
                _ => (
                    502,
                    format!("Upstream Gemini StreamGenerate returned RPC error {rpc_code}"),
                ),
            };
            return Err(NimjiError::HttpStatus { status, body: msg });
        }

        // If Gemini refused image generation due to stale cookies, attempt one session refresh & retry.
        if !has_refreshed_for_auth
            && (options.save_images || options.include_images)
            && extracted.image_urls.is_empty()
            && is_signed_out_image_gen_refusal(extracted.text.as_deref())
        {
            let refreshed = self.refresh_session().await;
            if refreshed.signed_in {
                return Box::pin(self.run_generate(options, conversation, delta_tx, true)).await;
            }
            if options.save_images {
                return Err(NimjiError::SignedOutSession(
                    refreshed.reason.unwrap_or_else(|| {
                        "Session cookies are expired/signed-out; /draw requires a signed-in Gemini session."
                            .to_string()
                    }),
                ));
            }
        }

        let fresh_cfg = self.snapshot_config().await;
        let candidate_urls: Vec<String> = if options.save_generated_images_only {
            extracted
                .image_urls
                .iter()
                .filter(|u| is_generated_google_image_url(u))
                .cloned()
                .collect()
        } else {
            extracted.image_urls.clone()
        };

        let resolved_urls =
            if (options.include_images || options.save_images) && !candidate_urls.is_empty() {
                let upgraded_urls =
                    upgrade_gg_dl_urls(&self.no_redirect_http, &fresh_cfg, &candidate_urls).await;
                sort_stable_google_image_urls(&upgraded_urls)
            } else {
                Vec::new()
            };

        let next_conversation = if extracted.conversation.conversation_id.is_some() {
            extracted.conversation
        } else {
            conversation
        };

        let saved_image_paths = if options.save_images && !resolved_urls.is_empty() {
            let output_dir = options
                .image_output_dir
                .unwrap_or_else(|| PathBuf::from("./images/generated"));
            download_images(
                &self.no_redirect_http,
                &fresh_cfg,
                &resolved_urls,
                &output_dir,
            )
            .await?
        } else {
            Vec::new()
        };

        Ok(GenerateResult {
            text: extracted.text,
            thought: extracted.thought,
            image_urls: if options.include_images {
                resolved_urls
            } else {
                Vec::new()
            },
            sources: extracted.sources,
            saved_image_paths,
            conversation: next_conversation,
            meta: StreamMeta {
                status_code,
                content_type,
                raw_size: raw.len(),
                chunk_count: chunks.len(),
            },
        })
    }

    /// Runs one keepalive cycle (`RotateCookies` + `/batchexecute`) and merges updated cookies.
    pub async fn keepalive_once(&self) -> Result<()> {
        let cfg = self.snapshot_config().await;
        if validate_config(&cfg).is_err() {
            debug!("Skipping keepalive tick until Gemini credentials are configured");
            return Ok(());
        }
        match rotate_google_cookies(&self.http, &cfg).await {
            Ok(rot) => {
                if rot.updated_cookies != cfg.auth.cookies {
                    let mut guard = self.active.write().await;
                    guard.auth.cookies = rot.updated_cookies;
                    info!(rotated = ?rot.rotated_names, "Keepalive rotated Google cookies");
                }
            }
            Err(err) => {
                warn!(error = %err, "Keepalive RotateCookies failed");
            }
        }

        let fresh = self.snapshot_config().await;
        let ping = run_batchexecute_keepalive(&self.http, &fresh).await?;
        if let Some(updated) = ping.updated_cookies {
            let mut guard = self.active.write().await;
            guard.auth.cookies = updated;
        }
        info!(
            status = ping.status_code,
            bytes = ping.raw_size,
            "Keepalive batchexecute ping ok"
        );
        Ok(())
    }

    /// Spawns a background keepalive loop on the Tokio runtime; returns a `JoinHandle`.
    pub fn spawn_keepalive(&self, interval: Duration) -> tokio::task::JoinHandle<()> {
        let client = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            // Skip immediate tick so startup doesn't race with initial auth checks
            ticker.tick().await;
            loop {
                ticker.tick().await;
                if let Err(err) = client.keepalive_once().await {
                    warn!(error = %err, "Background keepalive cycle failed");
                }
            }
        })
    }
}
