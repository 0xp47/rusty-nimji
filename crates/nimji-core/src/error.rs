use regex::Regex;
use std::sync::OnceLock;
use thiserror::Error;

/// Unified error type returned across `nimji-core`.
#[derive(Debug, Error)]
pub enum NimjiError {
    #[error("Missing required configuration: {0}")]
    MissingConfig(String),

    #[error("Invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("Gemini session is signed out or expired: {0}")]
    SignedOutSession(String),

    #[error("HTTP transport error: {0}")]
    Transport(#[from] reqwest::Error),

    #[error("Non-200 HTTP response ({status}): {body}")]
    HttpStatus { status: u16, body: String },

    #[error("Image upload failed: {0}")]
    ImageUpload(String),

    #[error("Image download failed: {0}")]
    ImageDownload(String),

    #[error("Stream parsing error: {0}")]
    Parse(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, NimjiError>;

/// Strips patterns resembling Google session cookies, SID tokens, or long base64-ish secrets
/// before surfacing raw upstream error text in logs or API error payloads.
pub fn redact_error_body(raw: &str, max_len: usize) -> String {
    static COOKIE_RE: OnceLock<Regex> = OnceLock::new();
    static TOKEN_RE: OnceLock<Regex> = OnceLock::new();

    let cookie_re = COOKIE_RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(SID|PSID|SSID|APISID|SAPISID|HSID|NID|AEC|SIDCC|ENID|BUCKET)[^;,\s\x22]{8,}",
        )
        .expect("valid cookie regex")
    });
    let token_re =
        TOKEN_RE.get_or_init(|| Regex::new(r"\b[\w-]{32,}={0,2}\b").expect("valid token regex"));

    let prefix: String = raw.chars().take(max_len.saturating_mul(4)).collect();
    let step1 = cookie_re.replace_all(&prefix, "$1=[redacted]");
    let step2 = token_re.replace_all(&step1, "[redacted]");
    step2.chars().take(max_len).collect()
}
