use crate::error::{NimjiError, Result, redact_error_body};
use crate::protocol::headers::{
    append_sec_ch_ua_headers, build_upload_base_headers, filter_google_dot_com_cookies,
};
use crate::types::{ImageAttachment, NimjiConfig};
use futures_util::{StreamExt, future::join_all, stream};
use regex::Regex;
use reqwest::header::{
    ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, REFERER, USER_AGENT,
};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;
use uuid::Uuid;

/// Infers MIME type from a filename or path extension.
pub fn infer_mime_type(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        _ => "application/octet-stream",
    }
}

fn infer_ext_from_content_type(content_type: &str) -> &'static str {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("image/png") {
        "png"
    } else if ct.contains("image/jpeg") || ct.contains("image/jpg") {
        "jpg"
    } else if ct.contains("image/webp") {
        "webp"
    } else if ct.contains("image/gif") {
        "gif"
    } else if ct.contains("image/svg+xml") {
        "svg"
    } else {
        "bin"
    }
}

fn is_google_com_host(url_str: &str) -> bool {
    Url::parse(url_str)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| {
                let lower = h.to_ascii_lowercase();
                lower == "google.com" || lower.ends_with(".google.com")
            })
        })
        .unwrap_or(false)
}

fn is_lh3_host(url_str: &str, lh3_host: &str) -> bool {
    Url::parse(url_str)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case(lh3_host)))
        .unwrap_or(false)
}

fn with_lh3_size_suffix(url_str: &str, suffix: &str) -> String {
    let Ok(mut parsed) = Url::parse(url_str) else {
        return url_str.to_string();
    };
    let path = parsed.path().to_string();
    let clean_path = match path.find('=') {
        Some(idx) => &path[..idx],
        None => &path,
    };
    parsed.set_path(&format!("{clean_path}{suffix}"));
    parsed.to_string()
}

fn build_download_candidates(original_url: &str, lh3_host: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |u: String| {
        if !out.contains(&u) {
            out.push(u);
        }
    };

    let is_signed_rd_gg = is_lh3_host(original_url, lh3_host)
        && (original_url.contains("/rd-gg-dl/") || original_url.contains("/rd-gg/"));

    if is_signed_rd_gg {
        push_unique(original_url.to_string());
        return out;
    }

    if is_lh3_host(original_url, lh3_host) {
        for suffix in ["=s0", "=s2048-rj", "=s1024-rj"] {
            push_unique(with_lh3_size_suffix(original_url, suffix));
        }
    }
    push_unique(original_url.to_string());
    out
}

#[derive(Clone, Copy)]
enum DownloadProfile {
    BrowserScoped,
    BrowserWithCookie,
    GooglebotScoped,
}

fn build_profile_headers(
    profile: DownloadProfile,
    config: &NimjiConfig,
    google_cookies: &str,
    target_url: &str,
) -> HeaderMap {
    let mut map = HeaderMap::new();
    let google_host = is_google_com_host(target_url);

    let insert = |m: &mut HeaderMap, k: &'static str, v: &str| {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            m.insert(name, val);
        }
    };

    let gemini_referer = config.endpoints.gemini_referer();

    match profile {
        DownloadProfile::BrowserScoped => {
            map.insert(
                ACCEPT,
                HeaderValue::from_static(
                    "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
                ),
            );
            insert(&mut map, "accept-language", &config.context.accept_language);
            if let Ok(v) = HeaderValue::from_str(&gemini_referer) {
                map.insert(REFERER, v);
            }
            append_sec_ch_ua_headers(&mut map, config);
            insert(&mut map, "sec-fetch-dest", "image");
            insert(&mut map, "sec-fetch-mode", "no-cors");
            insert(
                &mut map,
                "sec-fetch-site",
                if google_host {
                    "same-site"
                } else {
                    "cross-site"
                },
            );
            insert(&mut map, "user-agent", &config.context.user_agent);
            if google_host && !google_cookies.is_empty() {
                insert(&mut map, "cookie", google_cookies);
            }
        }
        DownloadProfile::BrowserWithCookie => {
            map.insert(
                ACCEPT,
                HeaderValue::from_static(
                    "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
                ),
            );
            insert(&mut map, "accept-language", &config.context.accept_language);
            if let Ok(v) = HeaderValue::from_str(&gemini_referer) {
                map.insert(REFERER, v);
            }
            append_sec_ch_ua_headers(&mut map, config);
            insert(&mut map, "sec-fetch-dest", "image");
            insert(&mut map, "sec-fetch-mode", "no-cors");
            insert(&mut map, "sec-fetch-site", "cross-site");
            insert(&mut map, "user-agent", &config.context.user_agent);
            let cookies = if !google_cookies.is_empty() {
                google_cookies
            } else {
                &config.auth.cookies
            };
            if !cookies.is_empty() {
                insert(&mut map, "cookie", cookies);
            }
        }
        DownloadProfile::GooglebotScoped => {
            map.insert(ACCEPT, HeaderValue::from_static("*/*"));
            insert(&mut map, "accept-language", &config.context.accept_language);
            if let Ok(v) = HeaderValue::from_str(&config.endpoints.google_referer_url) {
                map.insert(REFERER, v);
            }
            if let Ok(v) = HeaderValue::from_str(&config.endpoints.image_fallback_user_agent) {
                map.insert(USER_AGENT, v);
            }
            if google_host && !google_cookies.is_empty() {
                insert(&mut map, "cookie", google_cookies);
            }
        }
    }

    map
}

/// Follows redirect chains manually while attaching `.google.com` auth cookies ONLY
/// on `*.google.com` hops (preventing `OSID` leaks and cross-origin cookie stripping).
async fn fetch_following_scoped_redirects(
    no_redirect_http: &reqwest::Client,
    start_url: &str,
    profile: DownloadProfile,
    config: &NimjiConfig,
    google_cookies: &str,
    max_hops: usize,
) -> Result<reqwest::Response> {
    let mut current = start_url.to_string();
    for _ in 0..max_hops {
        let headers = build_profile_headers(profile, config, google_cookies, &current);
        let res = no_redirect_http
            .get(&current)
            .headers(headers)
            .timeout(Duration::from_millis(
                config.runtime.image_download_timeout_ms,
            ))
            .send()
            .await?;

        if res.status().is_redirection() {
            let loc = res
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            let _ = res.bytes().await;
            if let Some(loc_str) = loc
                && let Ok(base) = Url::parse(&current)
                && let Ok(next) = base.join(&loc_str)
            {
                current = next.to_string();
                continue;
            }
            return Err(NimjiError::ImageDownload(
                "Invalid redirect location while downloading image".to_string(),
            ));
        }

        return Ok(res);
    }

    Err(NimjiError::ImageDownload(format!(
        "Too many redirects downloading image: {start_url}"
    )))
}

async fn follow_gg_dl_redirect_chain(
    no_redirect_http: &reqwest::Client,
    start_url: &str,
    profile: DownloadProfile,
    config: &NimjiConfig,
    google_cookies: &str,
) -> Option<String> {
    let mut current = start_url.to_string();
    let max_hops = config.runtime.image_download_max_hops.max(1);
    for _ in 0..max_hops {
        let headers = build_profile_headers(profile, config, google_cookies, &current);
        let res = no_redirect_http
            .get(&current)
            .headers(headers)
            .timeout(Duration::from_millis(
                config.runtime.image_download_timeout_ms,
            ))
            .send()
            .await
            .ok()?;

        if res.status().is_redirection() {
            let loc = res
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            let _ = res.bytes().await;
            let next = Url::parse(&current).ok()?.join(&loc?).ok()?.to_string();
            current = next;
            if is_lh3_host(&current, &config.endpoints.lh3_host)
                && (current.contains("/rd-gg/") || current.contains("/rd-gg-dl/"))
            {
                return Some(current);
            }
            continue;
        }
        let _ = res.bytes().await;
        return None;
    }
    None
}

/// Upgrades short-lived `lh3/gg-dl` and `lh3/gg` URLs to full-res (`=s0`) signed
/// `lh3.googleusercontent.com/rd-gg-dl/...=s0` URLs concurrently via host-scoped redirects.
pub async fn upgrade_gg_dl_urls(
    no_redirect_http: &reqwest::Client,
    config: &NimjiConfig,
    urls: &[String],
) -> Vec<String> {
    let google_cookies = filter_google_dot_com_cookies(&config.auth.cookies);
    let profiles = [
        DownloadProfile::BrowserScoped,
        DownloadProfile::BrowserWithCookie,
        DownloadProfile::GooglebotScoped,
    ];

    let futs = urls.iter().map(|url| {
        let url = url.clone();
        let google_cookies = google_cookies.clone();
        async move {
            if !url.contains("/gg-dl/") && !url.contains("/gg/") {
                return url;
            }
            let sized = with_lh3_size_suffix(&url, "=s0");
            for profile in profiles {
                if let Some(u) = follow_gg_dl_redirect_chain(
                    no_redirect_http,
                    &sized,
                    profile,
                    config,
                    &google_cookies,
                )
                .await
                {
                    return u;
                }
            }
            url
        }
    });

    join_all(futs).await
}

/// Downloads images concurrently (up to 4 in flight) and saves them to `output_dir`.
pub async fn download_images(
    no_redirect_http: &reqwest::Client,
    config: &NimjiConfig,
    urls: &[String],
    output_dir: &Path,
) -> Result<Vec<PathBuf>> {
    if urls.is_empty() {
        return Ok(Vec::new());
    }

    tokio::fs::create_dir_all(output_dir).await?;
    let google_cookies = filter_google_dot_com_cookies(&config.auth.cookies);
    let profiles = [
        DownloadProfile::BrowserScoped,
        DownloadProfile::BrowserWithCookie,
        DownloadProfile::GooglebotScoped,
    ];

    let max_bytes = config.runtime.max_image_download_bytes;
    let max_hops = config.runtime.image_download_max_hops.max(1);
    let concurrency = config.runtime.image_download_concurrency.max(1);

    let results: Vec<Option<PathBuf>> = stream::iter(urls.iter().cloned())
        .map(|url| {
            let google_cookies = google_cookies.clone();
            let output_dir = output_dir.to_path_buf();
            async move {
                let candidates = build_download_candidates(&url, &config.endpoints.lh3_host);
                for candidate in &candidates {
                    for profile in profiles {
                        let Ok(res) = fetch_following_scoped_redirects(
                            no_redirect_http,
                            candidate,
                            profile,
                            config,
                            &google_cookies,
                            max_hops,
                        )
                        .await
                        else {
                            continue;
                        };

                        if !res.status().is_success() {
                            let _ = res.bytes().await;
                            continue;
                        }

                        let content_type = res
                            .headers()
                            .get(CONTENT_TYPE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if !content_type.starts_with("image/") {
                            let _ = res.bytes().await;
                            continue;
                        }

                        if let Some(len) = res.content_length()
                            && len as usize > max_bytes
                        {
                            let _ = res.bytes().await;
                            continue;
                        }

                        let Ok(bytes) = res.bytes().await else {
                            continue;
                        };
                        if bytes.is_empty() || bytes.len() > max_bytes {
                            continue;
                        }

                        let ext = infer_ext_from_content_type(&content_type);
                        let ts = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        let short_id = &Uuid::new_v4().simple().to_string()[..6];
                        let file_name = format!("image-{ts}-{short_id}.{ext}");
                        let file_path = output_dir.join(file_name);
                        if tokio::fs::write(&file_path, &bytes).await.is_ok() {
                            return Some(file_path);
                        }
                    }
                }
                None
            }
        })
        .buffer_unordered(concurrency)
        .collect()
        .await;

    Ok(results.into_iter().flatten().collect())
}

/// Uploads raw image bytes to Google's resumable upload endpoint (`push.clients6.google.com/upload/`)
/// and returns an [`ImageAttachment`] containing the `/contrib_service/ttl_1d/<token>` path.
pub async fn upload_image_bytes(
    http: &reqwest::Client,
    config: &NimjiConfig,
    file_name: &str,
    mime_type: Option<&str>,
    file_bytes: Vec<u8>,
) -> Result<ImageAttachment> {
    static TOKEN_RE: OnceLock<Regex> = OnceLock::new();
    let token_re = TOKEN_RE.get_or_init(|| {
        Regex::new(r"/contrib_service/ttl_\d+[dhms]?/([A-Za-z0-9_-]+)").expect("token_re")
    });

    let resolved_mime = mime_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| infer_mime_type(file_name))
        .to_string();

    let clean_name = Path::new(file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("upload.png")
        .to_string();

    let base_headers = build_upload_base_headers(config);

    // Step 1: start resumable upload
    let mut start_headers = base_headers.clone();
    start_headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded;charset=UTF-8"),
    );
    start_headers.insert(
        HeaderName::from_static("x-goog-upload-command"),
        HeaderValue::from_static("start"),
    );
    start_headers.insert(
        HeaderName::from_static("x-goog-upload-header-content-length"),
        HeaderValue::from_str(&file_bytes.len().to_string())
            .map_err(|e| NimjiError::ImageUpload(e.to_string()))?,
    );
    start_headers.insert(
        HeaderName::from_static("x-goog-upload-protocol"),
        HeaderValue::from_static("resumable"),
    );

    let start_res = http
        .post(&config.endpoints.upload_url)
        .headers(start_headers)
        .timeout(Duration::from_millis(
            config.runtime.upload_start_timeout_ms,
        ))
        .body(format!("File name: {clean_name}"))
        .send()
        .await?;

    if !start_res.status().is_success() {
        let status = start_res.status().as_u16();
        let body = start_res.text().await.unwrap_or_default();
        return Err(NimjiError::ImageUpload(format!(
            "Upload start failed ({status}): {}",
            redact_error_body(&body, 300)
        )));
    }

    let upload_url = start_res
        .headers()
        .get("x-goog-upload-url")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            NimjiError::ImageUpload("Upload start did not return x-goog-upload-url".to_string())
        })?;
    let _ = start_res.bytes().await;

    // Step 2: upload bytes & finalize
    let mut final_headers = base_headers;
    final_headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded;charset=utf-8"),
    );
    final_headers.insert(
        HeaderName::from_static("x-goog-upload-command"),
        HeaderValue::from_static("upload, finalize"),
    );
    final_headers.insert(
        HeaderName::from_static("x-goog-upload-offset"),
        HeaderValue::from_static("0"),
    );

    let final_res = http
        .post(&upload_url)
        .headers(final_headers)
        .timeout(Duration::from_millis(
            config.runtime.upload_finalize_timeout_ms,
        ))
        .body(file_bytes)
        .send()
        .await?;

    let final_status = final_res.status();
    let final_body = final_res.text().await.unwrap_or_default();
    if !final_status.is_success() {
        return Err(NimjiError::ImageUpload(format!(
            "Upload finalize failed ({}): {}",
            final_status.as_u16(),
            redact_error_body(&final_body, 300)
        )));
    }

    let token_path = token_re
        .find(&final_body)
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| {
            NimjiError::ImageUpload(format!(
                "Could not extract contrib token from upload response: {}",
                redact_error_body(&final_body, 300)
            ))
        })?;

    Ok(ImageAttachment {
        token_path,
        mime_type: resolved_mime,
        file_name: clean_name,
    })
}

/// Uploads a local image file to Gemini.
pub async fn upload_image_file(
    http: &reqwest::Client,
    config: &NimjiConfig,
    file_path: &Path,
) -> Result<ImageAttachment> {
    let bytes = tokio::fs::read(file_path).await?;
    let file_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image.png");
    let mime = infer_mime_type(file_name);
    upload_image_bytes(http, config, file_name, Some(mime), bytes).await
}
