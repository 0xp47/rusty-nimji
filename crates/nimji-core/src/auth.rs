use crate::config::random_req_id;
use crate::defaults;
use crate::error::{NimjiError, Result, redact_error_body};
use crate::protocol::headers::{
    append_sec_ch_ua_headers, build_batchexecute_headers, extract_set_cookies, merge_cookie_header,
};
use crate::protocol::payload::{build_batchexecute_body, build_batchexecute_url};
use crate::types::{NimjiConfig, SessionAuthStatus};
use regex::Regex;
use reqwest::header::{
    ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, ORIGIN, REFERER,
    USER_AGENT,
};
use std::sync::OnceLock;
use std::time::Duration;

/// Outcome of a `RotateCookies` call.
#[derive(Debug, Clone)]
pub struct RotateCookiesResult {
    pub status_code: u16,
    pub rotated_names: Vec<String>,
    pub updated_cookies: String,
}

/// Outcome of a `/batchexecute` keepalive ping.
#[derive(Debug, Clone)]
pub struct KeepalivePingResult {
    pub status_code: u16,
    pub raw_size: usize,
    pub updated_cookies: Option<String>,
}

/// Calls Google's `RotateCookies` endpoint to keep `__Secure-1PSIDTS` / `__Secure-1PSIDCC` fresh.
pub async fn rotate_google_cookies(
    http: &reqwest::Client,
    config: &NimjiConfig,
) -> Result<RotateCookiesResult> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(v) = HeaderValue::from_str(&config.auth.cookies) {
        headers.insert(COOKIE, v);
    }
    if let Ok(v) = HeaderValue::from_str(config.endpoints.accounts_origin()) {
        headers.insert(ORIGIN, v);
    }
    if let Ok(v) = HeaderValue::from_str(&config.endpoints.rotate_cookies_referer()) {
        headers.insert(REFERER, v);
    }
    if let Ok(v) = HeaderValue::from_str(&config.context.user_agent) {
        headers.insert(USER_AGENT, v);
    }
    append_sec_ch_ua_headers(&mut headers, config);

    let res = http
        .post(config.endpoints.rotate_cookies_url())
        .headers(headers)
        .timeout(Duration::from_millis(
            config.runtime.rotate_cookies_timeout_ms,
        ))
        .body(defaults::ROTATE_COOKIES_BODY)
        .send()
        .await?;

    let status_code = res.status().as_u16();
    let set_cookies = extract_set_cookies(res.headers());
    let _ = res.bytes().await;

    if status_code != 200 {
        return Err(NimjiError::HttpStatus {
            status: status_code,
            body: "RotateCookies failed".to_string(),
        });
    }

    let rotated_names: Vec<String> = set_cookies
        .iter()
        .filter_map(|c| {
            c.split(';')
                .next()?
                .split('=')
                .next()
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .collect();
    let updated_cookies = if set_cookies.is_empty() {
        config.auth.cookies.clone()
    } else {
        merge_cookie_header(&config.auth.cookies, &set_cookies)
    };

    Ok(RotateCookiesResult {
        status_code,
        rotated_names,
        updated_cookies,
    })
}

async fn probe_gemini_app_session(
    http: &reqwest::Client,
    config: &NimjiConfig,
    cookies: &str,
) -> Result<SessionAuthStatus> {
    static SNLM_RE: OnceLock<Regex> = OnceLock::new();
    static FDR_RE: OnceLock<Regex> = OnceLock::new();
    static BL_RE: OnceLock<Regex> = OnceLock::new();

    let snlm_re = SNLM_RE.get_or_init(|| Regex::new(r#""SNlM0e":"([^"]+)""#).expect("snlm_re"));
    let fdr_re = FDR_RE.get_or_init(|| Regex::new(r#""FdrFJe":"([^"]+)""#).expect("fdr_re"));
    let bl_re = BL_RE.get_or_init(|| Regex::new(r#""cfb2h":"([^"]+)""#).expect("bl_re"));

    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
    );
    if let Ok(v) = HeaderValue::from_str(&config.context.accept_language) {
        headers.insert(ACCEPT_LANGUAGE, v);
    }
    if let Ok(v) = HeaderValue::from_str(cookies) {
        headers.insert(COOKIE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&config.context.user_agent) {
        headers.insert(USER_AGENT, v);
    }
    append_sec_ch_ua_headers(&mut headers, config);

    let res = http
        .get(config.endpoints.gemini_app_url())
        .headers(headers)
        .timeout(Duration::from_millis(config.runtime.auth_probe_timeout_ms))
        .send()
        .await?;

    let status_code = res.status().as_u16();
    let final_url = res.url().as_str().to_string();
    let set_cookies = extract_set_cookies(res.headers());
    let updated_cookies = if set_cookies.is_empty() {
        cookies.to_string()
    } else {
        merge_cookie_header(cookies, &set_cookies)
    };
    let html = res.text().await?;

    if !final_url.starts_with(&config.endpoints.gemini_referer()) {
        return Ok(SessionAuthStatus {
            signed_in: false,
            status_code,
            reason: Some(
                "Redirected to Google Sign-In; session cookies are expired or invalid.".to_string(),
            ),
            bl_param: None,
            rotated_cookies: false,
            at_token: None,
            f_sid: None,
            updated_cookies: Some(updated_cookies),
        });
    }

    let at_token = snlm_re
        .captures(&html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());
    let f_sid = fdr_re
        .captures(&html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());
    let bl_param = bl_re
        .captures(&html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());

    if at_token.is_some() {
        return Ok(SessionAuthStatus {
            signed_in: true,
            status_code,
            reason: None,
            bl_param,
            rotated_cookies: false,
            at_token,
            f_sid,
            updated_cookies: Some(updated_cookies),
        });
    }

    let core_names = ["SID", "HSID", "__Secure-1PSID", "__Secure-1PSIDTS"];
    let missing: Vec<&str> = core_names
        .iter()
        .copied()
        .filter(|name| {
            let pat = format!("{name}=");
            !cookies.split(';').any(|seg| seg.trim().starts_with(&pat))
        })
        .collect();

    let hint = if !missing.is_empty() {
        format!(
            " Missing required auth cookie(s): {} (sync via the Rusty Nimji Auth Bridge extension or export fresh cookies).",
            missing.join(", ")
        )
    } else {
        format!(
            " Session cookies are expired; sync fresh credentials from {}.",
            config.endpoints.gemini_origin()
        )
    };

    Ok(SessionAuthStatus {
        signed_in: false,
        status_code,
        reason: Some(format!(
            "gemini.google.com/app returned a signed-out guest page (SNlM0e missing).{hint}"
        )),
        bl_param,
        rotated_cookies: false,
        at_token: None,
        f_sid,
        updated_cookies: Some(updated_cookies),
    })
}

/// Checks whether the configured cookies represent a live signed-in Gemini session.
/// If `auto_rotate` is true and the initial probe looks signed out, runs `RotateCookies` once
/// and re-verifies.
pub async fn check_gemini_session_auth(
    http: &reqwest::Client,
    config: &NimjiConfig,
    auto_rotate: bool,
) -> SessionAuthStatus {
    match probe_gemini_app_session(http, config, &config.auth.cookies).await {
        Ok(first) if first.signed_in => first,
        Ok(first) => {
            if auto_rotate
                && let Ok(rot) = rotate_google_cookies(http, config).await
                && rot.updated_cookies != config.auth.cookies
                && let Ok(mut second) =
                    probe_gemini_app_session(http, config, &rot.updated_cookies).await
            {
                second.rotated_cookies = true;
                return second;
            }
            first
        }
        Err(err) => SessionAuthStatus {
            signed_in: false,
            status_code: 0,
            reason: Some(err.to_string()),
            bl_param: None,
            rotated_cookies: false,
            at_token: None,
            f_sid: None,
            updated_cookies: None,
        },
    }
}

/// Sends a single `/batchexecute` warm-session ping.
pub async fn run_batchexecute_keepalive(
    http: &reqwest::Client,
    config: &NimjiConfig,
) -> Result<KeepalivePingResult> {
    let mut req_cfg = config.clone();
    req_cfg.context.req_id = random_req_id();

    let url = build_batchexecute_url(&req_cfg);
    let headers = build_batchexecute_headers(&req_cfg);
    let body = build_batchexecute_body(&req_cfg)?;

    let res = http
        .post(&url)
        .headers(headers)
        .timeout(Duration::from_millis(config.runtime.keepalive_timeout_ms))
        .body(body)
        .send()
        .await?;

    let status_code = res.status().as_u16();
    let set_cookies = extract_set_cookies(res.headers());
    let raw = res.text().await?;

    if status_code != 200 {
        return Err(NimjiError::HttpStatus {
            status: status_code,
            body: redact_error_body(&raw, 400),
        });
    }

    let updated_cookies = if set_cookies.is_empty() {
        None
    } else {
        Some(merge_cookie_header(&config.auth.cookies, &set_cookies))
    };

    Ok(KeepalivePingResult {
        status_code,
        raw_size: raw.len(),
        updated_cookies,
    })
}
