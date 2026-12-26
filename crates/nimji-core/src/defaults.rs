//! Centralized default values for `nimji-core`.
//!
//! Every value here can be overridden via environment variables, `.env`, or `config.jsonc`
//! without modifying source code.

// ── Upstream Endpoints & Hosts ────────────────────────────────────────────────
pub const GEMINI_BASE_URL: &str = "https://gemini.google.com";
pub const ACCOUNTS_BASE_URL: &str = "https://accounts.google.com";
pub const GOOGLE_REFERER_URL: &str = "https://www.google.com/";
pub const UPLOAD_URL: &str = "https://push.clients6.google.com/upload/?upload_protocol=resumable";
pub const LH3_HOST: &str = "lh3.googleusercontent.com";

pub const GEMINI_APP_PATH: &str = "/app";
pub const STREAM_GENERATE_PATH: &str =
    "/_/BardChatUi/data/assistant.lamda.BardFrontendService/StreamGenerate";
pub const BATCHEXECUTE_PATH: &str = "/_/BardChatUi/data/batchexecute";
pub const ROTATE_COOKIES_PATH: &str = "/RotateCookies";
pub const ROTATE_COOKIES_REFERER_PATH: &str = "/RotateCookiesPage";
pub const ROTATE_COOKIES_BODY: &str = r#"[000,"-0000000000000000000"]"#;

// ── Protocol & Browser Client Defaults ───────────────────────────────────────
pub const BL_BUILD: &str = "boq_gemini-web-uiserver_20261218.13_p0";
pub const CHROME_FULL_VERSION: &str = "147.0.7727.56";
pub const LANGUAGE: &str = "en";
pub const ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9";
pub const SEC_CH_UA_PLATFORM: &str = "Windows";
pub const SEC_CH_UA_PLATFORM_VERSION: &str = "19.0.0";
pub const BROWSER_CHANNEL: &str = "stable";
pub const BROWSER_YEAR: &str = "2026";
pub const BROWSER_COPYRIGHT: &str = "Copyright 2026 Google LLC. All Rights reserved.";
pub const BROWSER_VALIDATION: &str = "EsmT91Yc2imP58B+tvFt/g1KK/I=";
pub const CLIENT_DATA: &str = "CKmdygEIlKHLAQiFoM0BCLG+zwEYv6nKARj0ss8BGPW0zwE=";
pub const SESSION_FINGERPRINT: &str = "5bf011840784117a";
pub const EXT_525001261_TAIL: u64 = 1;
pub const KEEPALIVE_RPC: &str = "aPya6c";
pub const USER_STATUS_RPC: &str = "otAQ7b";
pub const DELETE_CONVERSATION_RPC: &str = "GzXR5e";
pub const UPDATE_CONVERSATION_RPC: &str = "MUAZcd";
pub const PIN_CONVERSATION_RPC: &str = "YRqng";
pub const MARK_LAST_TURN_RPC: &str = "kOWVAe";
pub const UPLOAD_PUSH_ID: &str = "feeds/mcudyrk2a4khkz";
pub const UPLOAD_TENANT_ID: &str = "bard-storage";
pub const IMAGE_FALLBACK_USER_AGENT: &str =
    "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)";

// ── Runtime Timeouts, Pool & Download Limits ─────────────────────────────────
pub const STREAM_HEADER_TIMEOUT_MS: u64 = 10_000;
pub const STREAM_FIRST_TOKEN_TIMEOUT_MS: u64 = 10_000;
pub const STREAM_IDLE_TIMEOUT_MS: u64 = 25_000;
pub const STREAM_MAX_DURATION_MS: u64 = 180_000;
pub const IMAGE_STREAM_IDLE_TIMEOUT_MS: u64 = 75_000;
pub const IMAGE_STREAM_MAX_DURATION_MS: u64 = 300_000;

pub const CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const IMAGE_CONNECT_TIMEOUT_MS: u64 = 12_000;
pub const POOL_IDLE_TIMEOUT_MS: u64 = 20_000;
pub const IMAGE_POOL_IDLE_TIMEOUT_MS: u64 = 20_000;
pub const POOL_MAX_IDLE_PER_HOST: usize = 4;
pub const TCP_KEEPALIVE_MS: u64 = 15_000;

pub const AUTH_PROBE_TIMEOUT_MS: u64 = 20_000;
pub const ROTATE_COOKIES_TIMEOUT_MS: u64 = 15_000;
pub const KEEPALIVE_TIMEOUT_MS: u64 = 45_000;
pub const MODELS_CACHE_TTL_MS: u64 = 300_000;
pub const UPLOAD_START_TIMEOUT_MS: u64 = 30_000;
pub const UPLOAD_FINALIZE_TIMEOUT_MS: u64 = 60_000;
pub const IMAGE_DOWNLOAD_TIMEOUT_MS: u64 = 8_000;
pub const IMAGE_DOWNLOAD_MAX_HOPS: usize = 6;
pub const IMAGE_DOWNLOAD_CONCURRENCY: usize = 4;
pub const MAX_IMAGE_DOWNLOAD_BYTES: usize = 40 * 1024 * 1024;

// ── Local Config File Limits ─────────────────────────────────────────────────
pub const MAX_CONFIG_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_KEEPALIVE_F_REQ_BYTES: u64 = 512 * 1024;
