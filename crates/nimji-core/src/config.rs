use crate::defaults;
use crate::error::{NimjiError, Result};
use crate::types::{
    ConversationState, EndpointsConfig, KeepaliveBatchexecuteConfig, NimjiAuth, NimjiConfig,
    RequestContext, RuntimeOptions,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const DEFAULT_BL_BUILD: &str = defaults::BL_BUILD;
pub const DEFAULT_CHROME_VERSION: &str = defaults::CHROME_FULL_VERSION;

/// Resolves `~/.nimji` (or `NIMJI_HOME` override).
pub fn resolve_app_home_dir() -> PathBuf {
    if let Ok(val) = std::env::var("NIMJI_HOME") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".nimji")
}

/// Strips `//` line comments and `/* ... */` block comments from JSONC while preserving
/// comment-like sequences inside JSON string literals.
pub fn strip_json_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut in_string = false;

    while i < len {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' && i + 1 < len {
                i += 1;
                out.push(chars[i]);
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
            continue;
        }

        if c == '/' && i + 1 < len && chars[i + 1] == '/' {
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        if c == '/' && i + 1 < len && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }

        out.push(c);
        i += 1;
    }

    out
}

/// Parses a `.env` file (stripping any leading UTF-8 BOM) into a key-value map.
pub fn parse_env_file(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(raw) = fs::read_to_string(path) else {
        return map;
    };
    let clean = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    for line in clean.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(idx) = trimmed.find('=') else {
            continue;
        };
        let key = trimmed[..idx].trim();
        if key.is_empty() {
            continue;
        }
        let mut val = trimmed[idx + 1..].trim();
        let unescaped = if val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2 {
            val[1..val.len() - 1].replace("'\\''", "'")
        } else if val.starts_with('"') && val.ends_with('"') && val.len() >= 2 {
            val = &val[1..val.len() - 1];
            val.to_string()
        } else {
            val.to_string()
        };
        map.entry(key.to_string()).or_insert(unescaped);
    }
    map
}

/// Parses a `config.jsonc` / `config.json` file into flat environment-style key/value pairs.
pub fn parse_jsonc_config_file(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(meta) = fs::metadata(path) else {
        return map;
    };
    if meta.len() > defaults::MAX_CONFIG_FILE_BYTES {
        return map;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return map;
    };
    let clean = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let stripped = strip_json_comments(clean);
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(&stripped)
    else {
        return map;
    };

    let nested_groups = [
        "chat",
        "endpoints",
        "keepalive",
        "runtime",
        "browser",
        "upload",
        "server",
    ];

    for (key, val) in &root {
        if nested_groups.contains(&key.as_str()) {
            if let serde_json::Value::Object(group) = val {
                for (nk, nv) in group {
                    if let Some(s) = json_primitive_to_string(nv) {
                        map.entry(nk.clone()).or_insert(s);
                    }
                }
            }
            continue;
        }
        if let Some(s) = json_primitive_to_string(val) {
            map.entry(key.clone()).or_insert(s);
        }
    }

    map
}

fn json_primitive_to_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(if *b { "1" } else { "0" }.to_string()),
        _ => None,
    }
}

/// Collects merged key-value configuration from:
/// 1. Explicit `overrides` (highest priority)
/// 2. Current `std::env::vars()`
/// 3. `.env` files (`cwd/.env`, `~/.nimji/.env`)
/// 4. JSONC config (`NIMJI_CONFIG`, `cwd/config.jsonc`, `cwd/config.json`, `~/.nimji/config.jsonc`)
pub fn collect_merged_env(
    cwd: &Path,
    overrides: Option<&HashMap<String, String>>,
) -> HashMap<String, String> {
    let mut merged: HashMap<String, String> = HashMap::new();

    if let Some(ov) = overrides {
        for (k, v) in ov {
            merged.insert(k.clone(), v.clone());
        }
    }

    for (k, v) in std::env::vars() {
        // Allow empty `SESSION_DIR=""` to explicitly disable disk persistence,
        // but ignore empty placeholder env vars (e.g. `API_KEY=""` from container panels)
        // so `.env` / `config.jsonc` values are not shadowed.
        if v.trim().is_empty() && k != "SESSION_DIR" {
            continue;
        }
        merged.entry(k).or_insert(v);
    }

    let app_home = resolve_app_home_dir();
    let env_candidates = vec![cwd.join(".env"), app_home.join(".env")];

    for env_path in env_candidates {
        if env_path.is_file() {
            for (k, v) in parse_env_file(&env_path) {
                merged.entry(k).or_insert(v);
            }
        }
    }

    let mut json_candidates = Vec::new();
    if let Some(custom) = merged
        .get("NIMJI_CONFIG")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(custom);
        json_candidates.push(if p.is_absolute() { p } else { cwd.join(p) });
    }
    json_candidates.push(cwd.join("config.jsonc"));
    json_candidates.push(cwd.join("config.json"));
    json_candidates.push(app_home.join("config.jsonc"));
    json_candidates.push(app_home.join("config.json"));

    for cfg_path in json_candidates {
        if cfg_path.is_file() {
            for (k, v) in parse_jsonc_config_file(&cfg_path) {
                merged.entry(k).or_insert(v);
            }
            break;
        }
    }

    merged
}

fn pick<'a>(env: &'a HashMap<String, String>, key: &str, fallback: &'a str) -> String {
    env.get(key)
        .map(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback)
        .to_string()
}

fn pick_raw<'a>(env: &'a HashMap<String, String>, key: &str, fallback: &'a str) -> String {
    env.get(key)
        .map(|s| s.as_str())
        .unwrap_or(fallback)
        .to_string()
}

fn pick_u64(env: &HashMap<String, String>, key: &str, fallback: u64) -> u64 {
    env.get(key)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(fallback)
}

fn pick_usize(env: &HashMap<String, String>, key: &str, fallback: usize) -> usize {
    env.get(key)
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(fallback)
}

fn normalize_cookies(raw: &str) -> String {
    let value = raw.trim();
    if value.is_empty() {
        return String::new();
    }
    if let (Some(first), Some(last)) = (value.find('"'), value.rfind('"'))
        && last > first
    {
        return value[first + 1..last].to_string();
    }
    value.to_string()
}

pub fn resolve_bl_param(env: &HashMap<String, String>) -> String {
    if let Some(explicit) = env
        .get("BL_PARAM")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return explicit.to_string();
    }
    if let Some(model) = env.get("MODEL").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if model.eq_ignore_ascii_case("auto") {
            return defaults::BL_BUILD.to_string();
        }
        let lower = model.to_ascii_lowercase();
        if lower.contains("boq_assistant") || lower.contains("boq_gemini") {
            return model.to_string();
        }
    }
    defaults::BL_BUILD.to_string()
}

pub fn random_req_id() -> String {
    let bytes = Uuid::new_v4().into_bytes();
    let n = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let val = 1_000_000 + (n % 9_000_000);
    val.to_string()
}

pub fn random_source_path() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("/app/{}", &hex[..16])
}

fn extract_rpc_id_from_f_req_outer(json: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(json).ok()?;
    parsed
        .as_array()?
        .first()?
        .as_array()?
        .first()?
        .as_array()?
        .first()?
        .as_str()
        .map(ToOwned::to_owned)
}

fn load_keepalive_config(
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<KeepaliveBatchexecuteConfig> {
    let rpc_from_env = pick_raw(env, "KEEPALIVE_RPC", "").trim().to_string();
    let freq_path = pick_raw(env, "KEEPALIVE_F_REQ_PATH", "").trim().to_string();
    let freq_inline = pick_raw(env, "KEEPALIVE_F_REQ", "").trim().to_string();

    let mut f_req_outer_json: Option<String> = None;

    if !freq_path.is_empty() {
        let candidate = PathBuf::from(&freq_path);
        let abs = if candidate.is_absolute() {
            candidate
        } else {
            cwd.join(candidate)
        };
        let canonical_cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let canonical_abs = abs.canonicalize().map_err(|_| {
            NimjiError::InvalidConfig(format!("KEEPALIVE_F_REQ_PATH not found: {}", abs.display()))
        })?;
        if !canonical_abs.starts_with(&canonical_cwd) {
            return Err(NimjiError::InvalidConfig(format!(
                "KEEPALIVE_F_REQ_PATH must be inside the project directory: {}",
                canonical_abs.display()
            )));
        }
        let meta = fs::metadata(&canonical_abs)?;
        if meta.len() > defaults::MAX_KEEPALIVE_F_REQ_BYTES {
            return Err(NimjiError::InvalidConfig(format!(
                "KEEPALIVE_F_REQ_PATH exceeds {} bytes",
                defaults::MAX_KEEPALIVE_F_REQ_BYTES
            )));
        }
        let content = fs::read_to_string(&canonical_abs)?.trim().to_string();
        serde_json::from_str::<serde_json::Value>(&content).map_err(|e| {
            NimjiError::InvalidConfig(format!("Invalid JSON in KEEPALIVE_F_REQ_PATH: {e}"))
        })?;
        f_req_outer_json = Some(content);
    } else if !freq_inline.is_empty() {
        serde_json::from_str::<serde_json::Value>(&freq_inline).map_err(|e| {
            NimjiError::InvalidConfig(format!("Invalid JSON in KEEPALIVE_F_REQ: {e}"))
        })?;
        f_req_outer_json = Some(freq_inline);
    }

    let rpc_id = if let Some(ref outer) = f_req_outer_json {
        let extracted = extract_rpc_id_from_f_req_outer(outer);
        if !rpc_from_env.is_empty() {
            if let Some(ref ext) = extracted
                && ext != &rpc_from_env
            {
                return Err(NimjiError::InvalidConfig(format!(
                    "KEEPALIVE_RPC ({rpc_from_env}) does not match rpc inside KEEPALIVE_F_REQ ({ext})"
                )));
            }
            rpc_from_env
        } else if let Some(ext) = extracted {
            ext
        } else {
            return Err(NimjiError::InvalidConfig(
                r#"KEEPALIVE_RPC must be set when f.req JSON is not [[["rpcId", ...]]]"#
                    .to_string(),
            ));
        }
    } else if !rpc_from_env.is_empty() {
        rpc_from_env
    } else {
        defaults::KEEPALIVE_RPC.to_string()
    };

    let inner_payload_json = env
        .get("KEEPALIVE_INNER_PAYLOAD")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let goog_ext_525001261_jspb = env
        .get("KEEPALIVE_GOOG_EXT_525001261_JSPB")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(KeepaliveBatchexecuteConfig {
        rpc_id,
        f_req_outer_json,
        inner_payload_json,
        goog_ext_525001261_jspb,
    })
}

/// Loads [`NimjiConfig`] from environment variables, `.env`, `config.jsonc`, and optional overrides.
pub fn load_config(
    cwd: Option<&Path>,
    overrides: Option<&HashMap<String, String>>,
) -> Result<NimjiConfig> {
    let base_dir = cwd
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    let env = collect_merged_env(&base_dir, overrides);

    let chrome_full_version = pick(&env, "CHROME_FULL_VERSION", defaults::CHROME_FULL_VERSION)
        .trim()
        .to_string();
    let user_agent_raw = pick_raw(&env, "USER_AGENT", "").trim().to_string();
    let user_agent = if user_agent_raw.is_empty() {
        format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{chrome_full_version} Safari/537.36"
        )
    } else {
        user_agent_raw
    };

    let non_empty = |key: &str| -> Option<String> {
        env.get(key)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    let keepalive = load_keepalive_config(&base_dir, &env)?;

    Ok(NimjiConfig {
        auth: NimjiAuth {
            cookies: normalize_cookies(&pick_raw(&env, "COOKIES", "")),
            at_token: pick_raw(&env, "AT_TOKEN", "").trim().to_string(),
            f_sid: pick_raw(&env, "F_SID", "").trim().to_string(),
        },
        endpoints: EndpointsConfig {
            gemini_base_url: pick(&env, "GEMINI_BASE_URL", defaults::GEMINI_BASE_URL),
            accounts_base_url: pick(&env, "ACCOUNTS_BASE_URL", defaults::ACCOUNTS_BASE_URL),
            google_referer_url: pick(&env, "GOOGLE_REFERER_URL", defaults::GOOGLE_REFERER_URL),
            upload_url: pick(&env, "GEMINI_UPLOAD_URL", defaults::UPLOAD_URL),
            lh3_host: pick(&env, "GEMINI_LH3_HOST", defaults::LH3_HOST),
            gemini_app_path: pick(&env, "GEMINI_APP_PATH", defaults::GEMINI_APP_PATH),
            stream_generate_path: pick(&env, "GEMINI_STREAM_PATH", defaults::STREAM_GENERATE_PATH),
            batchexecute_path: pick(
                &env,
                "GEMINI_BATCHEXECUTE_PATH",
                defaults::BATCHEXECUTE_PATH,
            ),
            rotate_cookies_path: pick(&env, "ACCOUNTS_ROTATE_PATH", defaults::ROTATE_COOKIES_PATH),
            rotate_cookies_referer_path: pick(
                &env,
                "ACCOUNTS_ROTATE_REFERER_PATH",
                defaults::ROTATE_COOKIES_REFERER_PATH,
            ),
            user_status_rpc_id: pick(&env, "USER_STATUS_RPC", defaults::USER_STATUS_RPC),
            delete_conversation_rpc_id: pick(
                &env,
                "DELETE_CONVERSATION_RPC",
                defaults::DELETE_CONVERSATION_RPC,
            ),
            update_conversation_rpc_id: pick(
                &env,
                "UPDATE_CONVERSATION_RPC",
                defaults::UPDATE_CONVERSATION_RPC,
            ),
            pin_conversation_rpc_id: pick(
                &env,
                "PIN_CONVERSATION_RPC",
                defaults::PIN_CONVERSATION_RPC,
            ),
            mark_last_turn_rpc_id: pick(&env, "MARK_LAST_TURN_RPC", defaults::MARK_LAST_TURN_RPC),
            upload_push_id: pick(&env, "UPLOAD_PUSH_ID", defaults::UPLOAD_PUSH_ID),
            upload_tenant_id: pick(&env, "UPLOAD_TENANT_ID", defaults::UPLOAD_TENANT_ID),
            image_fallback_user_agent: pick(
                &env,
                "IMAGE_FALLBACK_USER_AGENT",
                defaults::IMAGE_FALLBACK_USER_AGENT,
            ),
        },
        context: RequestContext {
            bl_param: resolve_bl_param(&env),
            source_path: non_empty("SOURCE_PATH").unwrap_or_else(random_source_path),
            req_id: non_empty("REQ_ID").unwrap_or_else(random_req_id),
            request_uuid: non_empty("REQUEST_UUID")
                .unwrap_or_else(|| Uuid::new_v4().to_string().to_uppercase()),
            session_fingerprint: pick(&env, "SESSION_FINGERPRINT", defaults::SESSION_FINGERPRINT),
            request_blob: non_empty("REQUEST_BLOB"),
            request_hash: non_empty("REQUEST_HASH"),
            ext_525001261_tail: pick_u64(&env, "EXT_525001261_TAIL", defaults::EXT_525001261_TAIL)
                as u32,
            browser_validation: pick(&env, "X_BROWSER_VALIDATION", defaults::BROWSER_VALIDATION),
            client_data: pick(&env, "X_CLIENT_DATA", defaults::CLIENT_DATA),
            language: pick(&env, "LANGUAGE", defaults::LANGUAGE),
            chrome_full_version,
            accept_language: pick(&env, "ACCEPT_LANGUAGE", defaults::ACCEPT_LANGUAGE),
            sec_ch_ua_platform: pick(&env, "SEC_CH_UA_PLATFORM", defaults::SEC_CH_UA_PLATFORM),
            sec_ch_ua_platform_version: pick(
                &env,
                "SEC_CH_UA_PLATFORM_VERSION",
                defaults::SEC_CH_UA_PLATFORM_VERSION,
            ),
            browser_channel: pick(&env, "X_BROWSER_CHANNEL", defaults::BROWSER_CHANNEL),
            browser_year: pick(&env, "X_BROWSER_YEAR", defaults::BROWSER_YEAR),
            browser_copyright: pick(&env, "X_BROWSER_COPYRIGHT", defaults::BROWSER_COPYRIGHT),
            user_agent,
        },
        conversation: ConversationState {
            conversation_id: non_empty("CONVERSATION_ID"),
            response_id: non_empty("RESPONSE_ID"),
            choice_id: non_empty("CHOICE_ID"),
        },
        runtime: RuntimeOptions {
            stream_header_timeout_ms: pick_u64(
                &env,
                "STREAM_HEADER_TIMEOUT_MS",
                defaults::STREAM_HEADER_TIMEOUT_MS,
            ),
            stream_first_token_timeout_ms: pick_u64(
                &env,
                "STREAM_FIRST_TOKEN_TIMEOUT_MS",
                defaults::STREAM_FIRST_TOKEN_TIMEOUT_MS,
            ),
            stream_idle_timeout_ms: pick_u64(
                &env,
                "STREAM_IDLE_TIMEOUT_MS",
                defaults::STREAM_IDLE_TIMEOUT_MS,
            ),
            stream_max_duration_ms: pick_u64(
                &env,
                "STREAM_MAX_DURATION_MS",
                defaults::STREAM_MAX_DURATION_MS,
            ),
            image_stream_idle_timeout_ms: pick_u64(
                &env,
                "IMAGE_STREAM_IDLE_TIMEOUT_MS",
                defaults::IMAGE_STREAM_IDLE_TIMEOUT_MS,
            ),
            image_stream_max_duration_ms: pick_u64(
                &env,
                "IMAGE_STREAM_MAX_DURATION_MS",
                defaults::IMAGE_STREAM_MAX_DURATION_MS,
            ),
            connect_timeout_ms: pick_u64(&env, "CONNECT_TIMEOUT_MS", defaults::CONNECT_TIMEOUT_MS),
            image_connect_timeout_ms: pick_u64(
                &env,
                "IMAGE_CONNECT_TIMEOUT_MS",
                defaults::IMAGE_CONNECT_TIMEOUT_MS,
            ),
            pool_idle_timeout_ms: pick_u64(
                &env,
                "POOL_IDLE_TIMEOUT_MS",
                defaults::POOL_IDLE_TIMEOUT_MS,
            ),
            image_pool_idle_timeout_ms: pick_u64(
                &env,
                "IMAGE_POOL_IDLE_TIMEOUT_MS",
                defaults::IMAGE_POOL_IDLE_TIMEOUT_MS,
            ),
            pool_max_idle_per_host: pick_usize(
                &env,
                "POOL_MAX_IDLE_PER_HOST",
                defaults::POOL_MAX_IDLE_PER_HOST,
            ),
            tcp_keepalive_ms: pick_u64(&env, "TCP_KEEPALIVE_MS", defaults::TCP_KEEPALIVE_MS),
            auth_probe_timeout_ms: pick_u64(
                &env,
                "AUTH_PROBE_TIMEOUT_MS",
                defaults::AUTH_PROBE_TIMEOUT_MS,
            ),
            rotate_cookies_timeout_ms: pick_u64(
                &env,
                "ROTATE_COOKIES_TIMEOUT_MS",
                defaults::ROTATE_COOKIES_TIMEOUT_MS,
            ),
            keepalive_timeout_ms: pick_u64(
                &env,
                "KEEPALIVE_TIMEOUT_MS",
                defaults::KEEPALIVE_TIMEOUT_MS,
            ),
            models_cache_ttl_ms: pick_u64(
                &env,
                "MODELS_CACHE_TTL_MS",
                defaults::MODELS_CACHE_TTL_MS,
            ),
            upload_start_timeout_ms: pick_u64(
                &env,
                "UPLOAD_START_TIMEOUT_MS",
                defaults::UPLOAD_START_TIMEOUT_MS,
            ),
            upload_finalize_timeout_ms: pick_u64(
                &env,
                "UPLOAD_FINALIZE_TIMEOUT_MS",
                defaults::UPLOAD_FINALIZE_TIMEOUT_MS,
            ),
            image_download_timeout_ms: pick_u64(
                &env,
                "IMAGE_DOWNLOAD_TIMEOUT_MS",
                defaults::IMAGE_DOWNLOAD_TIMEOUT_MS,
            ),
            image_download_max_hops: pick_usize(
                &env,
                "IMAGE_DOWNLOAD_MAX_HOPS",
                defaults::IMAGE_DOWNLOAD_MAX_HOPS,
            ),
            image_download_concurrency: pick_usize(
                &env,
                "IMAGE_DOWNLOAD_CONCURRENCY",
                defaults::IMAGE_DOWNLOAD_CONCURRENCY,
            ),
            max_image_download_bytes: pick_usize(
                &env,
                "MAX_IMAGE_DOWNLOAD_BYTES",
                defaults::MAX_IMAGE_DOWNLOAD_BYTES,
            ),
        },
        keepalive,
    })
}

/// Validates that `COOKIES`, `AT_TOKEN`, and `F_SID` are populated before calling Gemini.
pub fn validate_config(config: &NimjiConfig) -> Result<()> {
    let mut missing = Vec::new();
    if config.auth.cookies.is_empty() {
        missing.push("COOKIES");
    }
    if config.auth.at_token.is_empty() {
        missing.push("AT_TOKEN");
    }
    if config.auth.f_sid.is_empty() {
        missing.push("F_SID");
    }
    if !missing.is_empty() {
        return Err(NimjiError::MissingConfig(missing.join(", ")));
    }
    Ok(())
}
