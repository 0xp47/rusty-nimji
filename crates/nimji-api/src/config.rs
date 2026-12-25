use nimji_core::config::collect_merged_env;
use std::path::{Path, PathBuf};

pub const DEFAULT_SERVICE_NAME: &str = "rusty-nimji";
pub const DEFAULT_ENVIRONMENT: &str = "LOCAL";
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8787;
pub const DEFAULT_CORS_ORIGINS: &str = "*";
pub const DEFAULT_KEEPALIVE_INTERVAL_MINUTES: u64 = 10;
pub const DEFAULT_MAX_UPLOAD_MB: usize = 25;
pub const DEFAULT_IMAGE_GEN_PROMPT_PREFIX: &str = "Create an image of:";
pub const DEFAULT_IMAGE_SEARCH_PROMPT_PREFIX: &str = "Search Google for images of:";

/// HTTP server runtime settings loaded from environment, `.env`, and `config.jsonc`.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub service_name: String,
    pub environment: String,
    pub host: String,
    pub port: u16,
    pub api_key: Option<String>,
    pub cors_origins: Vec<String>,
    pub image_dir: PathBuf,
    pub session_dir: Option<PathBuf>,
    pub max_upload_mb: usize,
    pub keepalive_enabled: bool,
    pub keepalive_interval_minutes: u64,
    pub allow_env_sync: bool,
    pub env_file_path: PathBuf,
    pub image_gen_prompt_prefix: String,
    pub image_search_prompt_prefix: String,
}

impl ServerConfig {
    pub fn load(cwd: &Path) -> Self {
        let env = collect_merged_env(cwd, None);

        let pick_str = |key: &str, fallback: &str| -> String {
            env.get(key)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| fallback.to_string())
        };

        let service_name = pick_str("SERVICE_NAME", DEFAULT_SERVICE_NAME);
        let host = pick_str("HOST", DEFAULT_HOST);
        let default_env = if host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") {
            DEFAULT_ENVIRONMENT
        } else {
            "PRODUCTION"
        };
        let environment = pick_str("NIMJI_ENV", default_env).to_ascii_uppercase();

        let port = env
            .get("PORT")
            .and_then(|s| s.trim().parse::<u16>().ok())
            .unwrap_or(DEFAULT_PORT);

        let api_key = env
            .get("API_KEY")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let cors_raw = pick_str("CORS_ORIGINS", DEFAULT_CORS_ORIGINS);
        let cors_origins: Vec<String> = cors_raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let image_dir = env
            .get("IMAGE_DIR")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.join("images"));

        let session_dir = match env.get("SESSION_DIR").map(|s| s.trim()) {
            Some("") => None,
            Some(custom) => Some(PathBuf::from(custom)),
            None => Some(cwd.join("sessions")),
        };

        let max_upload_mb = env
            .get("MAX_UPLOAD_MB")
            .and_then(|s| s.trim().parse::<usize>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_MAX_UPLOAD_MB);

        let keepalive_enabled = env
            .get("KEEPALIVE_ENABLED")
            .map(|s| !matches!(s.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
            .unwrap_or(true);

        let keepalive_interval_minutes = env
            .get("KEEPALIVE_INTERVAL_MINUTES")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_KEEPALIVE_INTERVAL_MINUTES);

        let allow_env_sync = env
            .get("ALLOW_ENV_SYNC")
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);

        let env_file_path = cwd.join(".env");
        let image_gen_prompt_prefix =
            pick_str("IMAGE_GEN_PROMPT_PREFIX", DEFAULT_IMAGE_GEN_PROMPT_PREFIX);
        let image_search_prompt_prefix = pick_str(
            "IMAGE_SEARCH_PROMPT_PREFIX",
            DEFAULT_IMAGE_SEARCH_PROMPT_PREFIX,
        );

        Self {
            service_name,
            environment,
            host,
            port,
            api_key,
            cors_origins,
            image_dir,
            session_dir,
            max_upload_mb,
            keepalive_enabled,
            keepalive_interval_minutes,
            allow_env_sync,
            env_file_path,
            image_gen_prompt_prefix,
            image_search_prompt_prefix,
        }
    }

    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn max_upload_bytes(&self) -> usize {
        self.max_upload_mb.saturating_mul(1024 * 1024)
    }
}
