use crate::defaults;
use crate::types::{ModelMode, ModelSelection, NimjiConfig};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Extracts the leading Chrome major version from a full semver string (e.g. `"147.0.7727.56"` → `"147"`).
pub fn chrome_major_from_full_version(full: &str) -> String {
    let digits: String = full
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        defaults::CHROME_FULL_VERSION
            .split('.')
            .next()
            .unwrap_or("147")
            .to_string()
    } else {
        digits
    }
}

fn insert_header(map: &mut HeaderMap, name: &'static str, value: &str) {
    if let (Ok(k), Ok(v)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        map.insert(k, v);
    }
}

/// Appends Chrome `sec-ch-ua*` client-hint headers aligned with Gemini web requests.
pub fn append_sec_ch_ua_headers(map: &mut HeaderMap, config: &NimjiConfig) {
    let full = &config.context.chrome_full_version;
    let major = chrome_major_from_full_version(full);
    let plat = serde_json::to_string(&config.context.sec_ch_ua_platform)
        .unwrap_or_else(|_| "\"Windows\"".to_string());
    let plat_ver = serde_json::to_string(&config.context.sec_ch_ua_platform_version)
        .unwrap_or_else(|_| "\"19.0.0\"".to_string());

    insert_header(
        map,
        "sec-ch-ua",
        &format!(r#""Google Chrome";v="{major}", "Not.A/Brand";v="8", "Chromium";v="{major}""#),
    );
    insert_header(map, "sec-ch-ua-arch", r#""x86""#);
    insert_header(map, "sec-ch-ua-bitness", r#""64""#);
    insert_header(map, "sec-ch-ua-form-factors", r#""Desktop""#);
    insert_header(map, "sec-ch-ua-full-version", &format!(r#""{full}""#));
    insert_header(
        map,
        "sec-ch-ua-full-version-list",
        &format!(r#""Google Chrome";v="{full}", "Not.A/Brand";v="8.0.0.0", "Chromium";v="{full}""#),
    );
    insert_header(map, "sec-ch-ua-mobile", "?0");
    insert_header(map, "sec-ch-ua-model", r#""""#);
    insert_header(map, "sec-ch-ua-platform", &plat);
    insert_header(map, "sec-ch-ua-platform-version", &plat_ver);
    insert_header(map, "sec-ch-ua-wow64", "?0");
}

fn build_base_headers(config: &NimjiConfig) -> HeaderMap {
    let mut map = HeaderMap::new();
    let origin = config.endpoints.gemini_origin();
    let referer = config.endpoints.gemini_referer();
    insert_header(&mut map, "accept", "*/*");
    insert_header(&mut map, "accept-language", &config.context.accept_language);
    if !config.auth.cookies.is_empty() {
        insert_header(&mut map, "cookie", &config.auth.cookies);
    }
    insert_header(&mut map, "origin", origin);
    insert_header(&mut map, "priority", "u=1, i");
    insert_header(&mut map, "referer", &referer);
    append_sec_ch_ua_headers(&mut map, config);
    insert_header(&mut map, "sec-fetch-dest", "empty");
    insert_header(&mut map, "sec-fetch-mode", "cors");
    insert_header(&mut map, "user-agent", &config.context.user_agent);
    insert_header(
        &mut map,
        "x-browser-channel",
        &config.context.browser_channel,
    );
    insert_header(
        &mut map,
        "x-browser-copyright",
        &config.context.browser_copyright,
    );
    insert_header(
        &mut map,
        "x-browser-validation",
        &config.context.browser_validation,
    );
    insert_header(&mut map, "x-browser-year", &config.context.browser_year);
    insert_header(&mut map, "x-client-data", &config.context.client_data);
    map
}

/// Encodes a [`ModelSelection`] into Gemini Web's `x-goog-ext-525001261-jspb` JSPB array
/// (1-based proto fields: 1=requestSource, 5=modeId, 7=locale, 8=isTempChat, 9=capabilities,
/// 15=modeCategory, 16=thinkingLevel, 25=modeVariantId, 26=routingVariantId).
///
/// Field 12 (`userTier`) is intentionally left unset (`null`) so Google infers the real account
/// tier (Free / Pro / Ultra) from the authenticated session cookies instead of conflicting with
/// Pro/Ultra model categories.
pub fn build_ext_525001261_header_value(selection: &ModelSelection) -> Option<String> {
    if selection.is_empty() {
        return None;
    }

    let mut fields = vec![Value::Null; 26];
    fields[0] = json!(1);
    if let Some(ref mode_id) = selection.mode_id
        && !mode_id.trim().is_empty()
    {
        fields[4] = Value::String(mode_id.trim().to_string());
    }
    fields[7] = json!(0);
    fields[8] = json!([4, 33]);
    if let Some(cat) = selection.mode_category
        && cat > 0
    {
        fields[14] = json!(cat);
    }
    if let Some(level) = selection.thinking_level
        && level > 0
    {
        fields[15] = json!(level);
    }
    if let Some(ref variant) = selection.mode_variant_id
        && !variant.trim().is_empty()
    {
        fields[24] = Value::String(variant.trim().to_string());
    }
    if let Some(ref routing) = selection.routing_variant_id
        && !routing.trim().is_empty()
    {
        fields[25] = Value::String(routing.trim().to_string());
    }

    while matches!(fields.last(), Some(Value::Null)) {
        fields.pop();
    }

    Some(Value::Array(fields).to_string())
}

/// Headers for `StreamGenerate` POST requests using an explicit dynamic [`ModelSelection`]
/// (discovered via `GetUserStatus`) or falling back to [`ModelMode`].
///
/// Explicitly requests `gzip` to avoid Brotli block buffering for lower streaming TTFT.
pub fn build_stream_headers_for_selection(
    config: &NimjiConfig,
    selection: Option<&ModelSelection>,
    fallback_mode: ModelMode,
) -> HeaderMap {
    let mut map = build_base_headers(config);
    insert_header(&mut map, "accept-encoding", "gzip");
    insert_header(
        &mut map,
        "content-type",
        "application/x-www-form-urlencoded;charset=UTF-8",
    );
    insert_header(&mut map, "sec-fetch-site", "same-origin");

    if let Some(sel) = selection {
        if let Some(header_val) = build_ext_525001261_header_value(sel) {
            insert_header(&mut map, "x-goog-ext-525001261-jspb", &header_val);
        }
    } else if fallback_mode == ModelMode::Thinking {
        insert_header(
            &mut map,
            "x-goog-ext-525001261-jspb",
            &format!(
                r#"[1,null,null,null,"{}",null,null,0,[4],null,null,1,null,null,{}]"#,
                config.context.session_fingerprint, config.context.ext_525001261_tail
            ),
        );
    }

    insert_header(
        &mut map,
        "x-goog-ext-525005358-jspb",
        &format!(r#"["{}",1]"#, config.context.request_uuid),
    );
    insert_header(&mut map, "x-goog-ext-73010989-jspb", "[0]");
    insert_header(&mut map, "x-goog-ext-73010990-jspb", "[0]");
    insert_header(&mut map, "x-same-domain", "1");
    map
}

/// Headers for `StreamGenerate` POST requests using a [`ModelMode`] preset.
pub fn build_stream_headers_for_mode(config: &NimjiConfig, mode: ModelMode) -> HeaderMap {
    build_stream_headers_for_selection(config, None, mode)
}

/// Backward-compatible wrapper defaulting to [`ModelMode::Thinking`] header set.
pub fn build_stream_headers(config: &NimjiConfig) -> HeaderMap {
    build_stream_headers_for_mode(config, ModelMode::Thinking)
}

/// Headers for `/batchexecute` `GetUserStatus` (`otAQ7b`) model-discovery requests.
pub fn build_user_status_headers(config: &NimjiConfig) -> HeaderMap {
    let mut map = build_base_headers(config);
    insert_header(
        &mut map,
        "content-type",
        "application/x-www-form-urlencoded;charset=UTF-8",
    );
    insert_header(&mut map, "sec-fetch-site", "same-origin");
    insert_header(&mut map, "x-same-domain", "1");
    map
}

/// Headers for `/batchexecute` keepalive POST requests.
pub fn build_batchexecute_headers(config: &NimjiConfig) -> HeaderMap {
    let mut map = build_base_headers(config);
    let goog_525 = config
        .keepalive
        .goog_ext_525001261_jspb
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                r#"[1,null,null,null,"{}",null,null,null,[4],null,null,null,null,null,1]"#,
                config.context.session_fingerprint
            )
        });

    insert_header(
        &mut map,
        "content-type",
        "application/x-www-form-urlencoded;charset=UTF-8",
    );
    insert_header(&mut map, "sec-fetch-site", "same-origin");
    insert_header(&mut map, "x-goog-ext-525001261-jspb", &goog_525);
    insert_header(&mut map, "x-goog-ext-73010989-jspb", "[0]");
    insert_header(&mut map, "x-same-domain", "1");
    map
}

/// Base headers for Google resumable image uploads.
pub fn build_upload_base_headers(config: &NimjiConfig) -> HeaderMap {
    let mut map = build_base_headers(config);
    insert_header(&mut map, "push-id", &config.endpoints.upload_push_id);
    insert_header(&mut map, "sec-fetch-site", "same-site");
    insert_header(&mut map, "x-tenant-id", &config.endpoints.upload_tenant_id);
    map
}

/// Merges incoming `Set-Cookie` headers into an existing `Cookie:` header string,
/// updating rotated values (e.g. `__Secure-1PSIDTS`, `__Secure-1PSIDCC`) while preserving others.
pub fn merge_cookie_header(existing_cookies: &str, set_cookie_headers: &[String]) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, String> = HashMap::new();

    for part in existing_cookies.split(';') {
        if let Some(idx) = part.find('=') {
            let name = part[..idx].trim();
            let val = part[idx + 1..].trim();
            if !name.is_empty() {
                if !map.contains_key(name) {
                    order.push(name.to_string());
                }
                map.insert(name.to_string(), val.to_string());
            }
        }
    }

    for raw in set_cookie_headers {
        let first = raw.split(';').next().unwrap_or("").trim();
        if let Some(idx) = first.find('=') {
            let name = first[..idx].trim();
            let val = first[idx + 1..].trim();
            if !name.is_empty() && !val.is_empty() {
                if !map.contains_key(name) {
                    order.push(name.to_string());
                }
                map.insert(name.to_string(), val.to_string());
            }
        }
    }

    order
        .into_iter()
        .filter_map(|k| map.get(&k).map(|v| format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Extracts only `.google.com`-scoped auth cookies, excluding `gemini.google.com` host-only
/// cookies (`OSID`, `__Secure-OSID`, `COMPASS`, `_ga*`) that cause `work.fife.usercontent.google.com`
/// to issue unauthenticated `rd-gg-dl` tokens resulting in 403.
pub fn filter_google_dot_com_cookies(raw_cookies: &str) -> String {
    static ALLOWED: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let allowed = ALLOWED.get_or_init(|| {
        [
            "SID",
            "HSID",
            "SSID",
            "APISID",
            "SAPISID",
            "SIDCC",
            "__Secure-1PSID",
            "__Secure-1PSIDTS",
            "__Secure-1PSIDCC",
            "__Secure-1PSIDRTS",
            "__Secure-1PAPISID",
            "__Secure-3PSID",
            "__Secure-3PSIDTS",
            "__Secure-3PSIDCC",
            "__Secure-3PSIDRTS",
            "__Secure-3PAPISID",
            "NID",
            "AEC",
        ]
        .into_iter()
        .collect()
    });

    raw_cookies
        .split(';')
        .filter_map(|part| {
            let idx = part.find('=')?;
            let name = part[..idx].trim();
            let val = part[idx + 1..].trim();
            if !name.is_empty() && !val.is_empty() && allowed.contains(name) {
                Some(format!("{name}={val}"))
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Extracts all `set-cookie` header values from a `reqwest::header::HeaderMap`.
pub fn extract_set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(ToOwned::to_owned))
        .collect()
}
