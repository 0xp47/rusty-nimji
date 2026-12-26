//! Live Gemini Web model catalog discovery via `/batchexecute` (`GetUserStatus` / `otAQ7b`).
//!
//! Fetches the exact models enabled on the active Gemini session and filters out locked /
//! upsell-gated entries (`fda` lock field present) and non-chat surfaces so callers only see
//! models genuinely usable on the connected account.

use crate::config::random_req_id;
use crate::error::{NimjiError, Result, redact_error_body};
use crate::protocol::headers::{build_user_status_headers, extract_set_cookies};
use crate::protocol::payload::{build_rpc_batchexecute_body, build_rpc_batchexecute_url};
use crate::protocol::stream::parse_stream_chunks;
use crate::types::{GeminiModel, ModelCatalog, NimjiConfig};
use serde_json::Value;
use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Result of a live `GetUserStatus` (`otAQ7b`) RPC fetch, including any rotated `Set-Cookie` headers.
#[derive(Debug, Clone)]
pub struct ModelsFetchResult {
    pub catalog: ModelCatalog,
    pub set_cookies: Vec<String>,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Maps Gemini Web's `modeCategory` integer (`_.wC`) to its canonical enum name.
pub fn mode_category_name(code: u32) -> &'static str {
    match code {
        1 => "MODE_CATEGORY_FAST",
        2 => "MODE_CATEGORY_THINKING",
        3 => "MODE_CATEGORY_PRO",
        4 => "MODE_CATEGORY_AUTO",
        5 => "MODE_CATEGORY_FAST_DYNAMIC_THINKING",
        6 => "MODE_CATEGORY_FLASH_LITE",
        7 => "MODE_CATEGORY_FLASH_PLUS",
        8 => "MODE_CATEGORY_ULTRA",
        _ => "MODE_CATEGORY_UNSPECIFIED",
    }
}

fn account_status_label(code: Option<u64>) -> &'static str {
    match code {
        None | Some(1000) => "AVAILABLE",
        Some(1016) => "UNAUTHENTICATED",
        Some(1040) => "TOS_PENDING",
        Some(1060) => "LOCATION_REJECTED",
        Some(1033) => "ACCOUNT_UNTRUSTED",
        Some(1054) => "ACCOUNT_REJECTED_BY_GUARDIAN",
        Some(1057) => "GUARDIAN_APPROVAL_REQUIRED",
        Some(_) => "ACCOUNT_REJECTED",
    }
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

#[derive(Debug, Clone)]
struct CoreModelEntry {
    mode_id: String,
    title: String,
    subtitle: String,
    short_name: String,
    badge: Option<String>,
    mode_category: Option<u32>,
}

fn parse_core_models(payload: &Value) -> Vec<CoreModelEntry> {
    let Some(list) = payload.get(15).and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in list {
        let Some(arr) = item.as_array() else {
            continue;
        };
        let Some(mode_id) = non_empty_str(arr.first()) else {
            continue;
        };
        let base_title = non_empty_str(arr.get(1)).unwrap_or_else(|| mode_id.clone());
        let base_desc = non_empty_str(arr.get(2)).unwrap_or_default();
        let short_name = non_empty_str(arr.get(10)).unwrap_or_else(|| base_title.clone());
        let display_title = non_empty_str(arr.get(11)).unwrap_or_else(|| base_title.clone());
        let display_desc = non_empty_str(arr.get(12)).unwrap_or(base_desc);
        let is_new = arr.get(15).and_then(Value::as_bool).unwrap_or(false);
        // Note: `arr[16]` (`Gya`) holds an internal experiment key (e.g. "Helium4p0"),
        // whereas `arr[15]` (`yud`) is the boolean that toggles the UI "New" pill.
        let badge = is_new.then(|| "New".to_string());
        let mode_category = arr
            .get(17)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0);

        out.push(CoreModelEntry {
            mode_id,
            title: display_title,
            subtitle: display_desc,
            short_name,
            badge,
            mode_category,
        });
    }
    out
}

/// Checks Gemini Web's surface-support rule (`_.ZC(surfaces, 1)`):
/// empty/absent defaults to Chat (`1`), otherwise must include `1`.
fn supports_chat_surface(entry_arr: &[Value]) -> bool {
    let Some(surfaces) = entry_arr.get(3).and_then(Value::as_array) else {
        return true;
    };
    if surfaces.is_empty() {
        return true;
    }
    surfaces.iter().any(|v| v.as_u64() == Some(1))
}

fn pick_default_model_id(models: &[GeminiModel]) -> Option<String> {
    if let Some(m) = models.iter().find(|m| {
        m.mode_category == Some(4)
            || m.short_name.eq_ignore_ascii_case("auto")
            || m.title.eq_ignore_ascii_case("auto")
    }) {
        return Some(m.id.clone());
    }
    if let Some(m) = models
        .iter()
        .find(|m| m.mode_category == Some(1) || m.mode_category == Some(6))
    {
        return Some(m.id.clone());
    }
    models.first().map(|m| m.id.clone())
}

/// Parses a raw `/batchexecute` response from `GetUserStatus` (`otAQ7b`) into a [`ModelCatalog`]
/// containing **only unlocked, available** chat models.
pub fn parse_user_status_models(raw: &str, rpc_id: &str) -> Result<ModelCatalog> {
    let chunks = parse_stream_chunks(raw);
    let mut inner_payload: Option<Value> = None;

    for chunk in &chunks {
        let Some(entries) = chunk.as_array() else {
            continue;
        };
        for entry in entries {
            let Some(arr) = entry.as_array() else {
                continue;
            };
            let is_wrb = arr.first().and_then(Value::as_str) == Some("wrb.fr");
            let matches_rpc = arr.get(1).and_then(Value::as_str) == Some(rpc_id);
            if is_wrb
                && matches_rpc
                && let Some(payload_str) = arr.get(2).and_then(Value::as_str)
                && let Ok(parsed) = serde_json::from_str::<Value>(payload_str)
            {
                inner_payload = Some(parsed);
                break;
            }
        }
        if inner_payload.is_some() {
            break;
        }
    }

    let payload = inner_payload.ok_or_else(|| {
        NimjiError::InvalidConfig(format!(
            "Gemini GetUserStatus ({rpc_id}) returned no parseable payload"
        ))
    })?;

    let status_code = payload.get(14).and_then(Value::as_u64);
    let account_status = account_status_label(status_code).to_string();
    let signed_in = status_code != Some(1016);

    let core_models = parse_core_models(&payload);
    let capabilities_include_policy = payload
        .get(17)
        .and_then(Value::as_array)
        .is_some_and(|caps| caps.iter().any(|c| c.as_u64() == Some(201)));

    let policy_block = payload.get(24).and_then(Value::as_array);
    let policy_name = policy_block.and_then(|p| non_empty_str(p.first()));
    let policy_entries = policy_block
        .and_then(|p| p.get(1))
        .and_then(Value::as_array);

    let mut available: Vec<GeminiModel> = Vec::new();
    let mut locked_count: usize = 0;
    let mut seen_ids: HashSet<String> = HashSet::new();

    if capabilities_include_policy
        && let Some(entries) = policy_entries
        && !entries.is_empty()
    {
        for raw_entry in entries {
            let Some(d) = raw_entry.as_array() else {
                continue;
            };
            if !supports_chat_surface(d) {
                continue;
            }
            let Some(e) = d.first().and_then(Value::as_array) else {
                continue;
            };

            let raw_mode_id = non_empty_str(e.first());
            let mode_category = e
                .get(1)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);
            let mode_variant_id = non_empty_str(e.get(3));
            let short_name_raw = non_empty_str(e.get(4));
            let subtitle_raw = non_empty_str(e.get(5));
            let title_raw = non_empty_str(e.get(12));

            // Proto field 15 (0-indexed 14) carries the lock/upsell gate (`mjd` -> `fda`).
            // Any non-null value here means Gemini displays a lock/upsell gate for this model.
            let has_lock_gate = e.get(14).is_some_and(|v| !v.is_null());

            // Match core model entry from `payload[15]` (`_.kjd`) to inherit live `mode_id` / metadata.
            let matched_core = core_models.iter().find(|c| {
                if let Some(ref rid) = raw_mode_id
                    && &c.mode_id == rid
                {
                    return true;
                }
                if c.mode_category.is_some() && c.mode_category == mode_category {
                    return match (&mode_variant_id, c.mode_id.as_str()) {
                        (Some(mv), cid) => mv == cid,
                        (None, _) => true,
                    };
                }
                false
            });

            let mode_id = raw_mode_id.or_else(|| matched_core.map(|c| c.mode_id.clone()));

            // On unauthenticated (1016) sessions, only entries backed by an active `L_` core
            // `mode_id` (such as Auto) are usable; signed-in-only policy entries are locked.
            let locked =
                has_lock_gate || (!signed_in && mode_id.is_none() && mode_variant_id.is_none());

            if locked {
                locked_count += 1;
                continue;
            }

            let short_name = short_name_raw
                .or_else(|| matched_core.map(|c| c.short_name.clone()))
                .or_else(|| title_raw.clone())
                .unwrap_or_else(|| "Model".to_string());
            let title = title_raw
                .or_else(|| matched_core.map(|c| c.title.clone()))
                .unwrap_or_else(|| short_name.clone());
            let subtitle = subtitle_raw
                .or_else(|| matched_core.map(|c| c.subtitle.clone()))
                .unwrap_or_default();

            let is_new_flag = e.get(10).and_then(Value::as_bool).unwrap_or(false);
            // Note: `e[9]` and `e[11]` (`Gya`) hold internal tag/experiment keys (e.g. "Helium4p0");
            // Gemini Web renders the "New" pill from the `yud` boolean (`e[10]` / core `arr[15]`).
            let badge = is_new_flag
                .then(|| "New".to_string())
                .or_else(|| matched_core.and_then(|c| c.badge.clone()));

            let thinking_level = d
                .get(2)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0);

            let id = mode_variant_id
                .clone()
                .or_else(|| mode_id.clone())
                .unwrap_or_else(|| {
                    let s = slugify(&short_name);
                    if s.is_empty() {
                        format!("cat-{}", mode_category.unwrap_or(0))
                    } else {
                        s
                    }
                });

            if !seen_ids.insert(id.clone()) {
                continue;
            }

            available.push(GeminiModel {
                id,
                title,
                subtitle,
                short_name,
                badge,
                locked: false,
                is_default: false,
                mode_id,
                mode_category,
                mode_category_name: mode_category.map(|c| mode_category_name(c).to_string()),
                mode_variant_id,
                thinking_level,
                routing_variant_id: None,
            });
        }
    } else {
        for c in core_models {
            if !seen_ids.insert(c.mode_id.clone()) {
                continue;
            }
            available.push(GeminiModel {
                id: c.mode_id.clone(),
                title: c.title,
                subtitle: c.subtitle,
                short_name: c.short_name,
                badge: c.badge,
                locked: false,
                is_default: false,
                mode_id: Some(c.mode_id),
                mode_category: c.mode_category,
                mode_category_name: c
                    .mode_category
                    .map(|cat| mode_category_name(cat).to_string()),
                mode_variant_id: None,
                thinking_level: None,
                routing_variant_id: None,
            });
        }
    }

    let default_model_id = pick_default_model_id(&available);
    if let Some(ref def_id) = default_model_id {
        for m in &mut available {
            m.is_default = &m.id == def_id;
        }
    }

    Ok(ModelCatalog {
        account_status,
        signed_in,
        policy_name,
        models: available,
        locked_count,
        default_model_id,
        fetched_at_ms: now_epoch_ms(),
    })
}

/// Calls Gemini's `GetUserStatus` (`otAQ7b`) RPC and parses the unlocked available models.
pub async fn fetch_available_models(
    http: &reqwest::Client,
    config: &NimjiConfig,
) -> Result<ModelsFetchResult> {
    let mut req_cfg = config.clone();
    req_cfg.context.req_id = random_req_id();
    req_cfg.context.source_path = req_cfg.endpoints.gemini_app_path.clone();

    let rpc_id = &req_cfg.endpoints.user_status_rpc_id;
    let url = build_rpc_batchexecute_url(&req_cfg, rpc_id);
    let headers = build_user_status_headers(&req_cfg);
    // Request source `1` = Gemini Web client (`_.Og(a, 1, 1)`).
    let body = build_rpc_batchexecute_body(&req_cfg, rpc_id, "[1]");

    let res = http
        .post(&url)
        .headers(headers)
        .timeout(Duration::from_millis(req_cfg.runtime.auth_probe_timeout_ms))
        .body(body)
        .send()
        .await?;

    let status_code = res.status().as_u16();
    let set_cookies = extract_set_cookies(res.headers());
    let raw = res.text().await?;

    if status_code != 200 {
        return Err(NimjiError::HttpStatus {
            status: status_code,
            body: redact_error_body(&raw, 600),
        });
    }

    let catalog = parse_user_status_models(&raw, rpc_id)?;
    Ok(ModelsFetchResult {
        catalog,
        set_cookies,
    })
}
