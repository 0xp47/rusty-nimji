//! Remote Gemini Web conversation management RPCs via `/batchexecute`.
//!
//! Covers:
//! - `DeleteConversation` (`GzXR5e`): permanently deletes a conversation on `gemini.google.com`
//! - `UpdateConversation` (`MUAZcd`): renames a conversation on `gemini.google.com`
//! - `BatchPinConversations` (`YRqng`): pins or unpins a conversation on `gemini.google.com`
//! - `MarkLastConversationTurn` (`kOWVAe`): updates the active turn pointer when rewinding/undoing

use crate::config::random_req_id;
use crate::error::{NimjiError, Result, redact_error_body};
use crate::protocol::headers::{build_user_status_headers, extract_set_cookies};
use crate::protocol::payload::{build_rpc_batchexecute_body, build_rpc_batchexecute_url};
use crate::protocol::stream::parse_stream_chunks;
use crate::types::{ConversationState, NimjiConfig};
use serde_json::{Value, json};
use std::time::Duration;

/// Outcome of a remote Gemini conversation mutation RPC.
#[derive(Debug, Clone)]
pub struct RemoteConversationOp {
    pub status_code: u16,
    pub set_cookies: Vec<String>,
}

/// Builds the `DeleteConversation` (`GzXR5e`) inner JSON payload: `["c_..."]`.
pub fn build_delete_conversation_inner(conversation_id: &str) -> String {
    json!([conversation_id.trim()]).to_string()
}

/// Builds the `UpdateConversation` (`MUAZcd`) rename inner JSON payload:
/// `[null, [["title"]], ["c_...", "<title>"]]`.
pub fn build_rename_conversation_inner(conversation_id: &str, title: &str) -> String {
    json!([null, [["title"]], [conversation_id.trim(), title.trim()]]).to_string()
}

/// Builds the `BatchPinConversations` (`YRqng`) inner JSON payload:
/// `[["c_..."], true|false]`.
pub fn build_pin_conversation_inner(conversation_id: &str, pinned: bool) -> String {
    json!([[conversation_id.trim()], pinned]).to_string()
}

/// Builds the `MarkLastConversationTurn` (`kOWVAe`) inner JSON payload:
/// `["c_...", "r_...", "rc_..."]`.
pub fn build_mark_last_turn_inner(
    conversation_id: &str,
    response_id: &str,
    choice_id: &str,
) -> String {
    json!([conversation_id.trim(), response_id.trim(), choice_id.trim()]).to_string()
}

/// Inspects a `/batchexecute` response for RPC-level error frames (e.g. `[null, null, null, [7]]`
/// or `["er", ...]`).
fn check_batchexecute_rpc_errors(raw: &str, rpc_id: &str) -> Result<()> {
    let chunks = parse_stream_chunks(raw);
    for chunk in &chunks {
        let Some(entries) = chunk.as_array() else {
            continue;
        };
        for entry in entries {
            let Some(arr) = entry.as_array() else {
                continue;
            };
            let tag = arr.first().and_then(Value::as_str);
            if tag == Some("er") {
                let code = arr.get(5).and_then(Value::as_u64).unwrap_or(500);
                return Err(NimjiError::HttpStatus {
                    status: code as u16,
                    body: format!("Gemini RPC {rpc_id} failed with error code {code}"),
                });
            }
            if tag == Some("wrb.fr")
                && arr.get(1).and_then(Value::as_str) == Some(rpc_id)
                && arr.get(2).is_some_and(Value::is_null)
                && let Some(err_arr) = arr.get(5).and_then(Value::as_array)
                && !err_arr.is_empty()
            {
                let code = err_arr.first().and_then(Value::as_u64).unwrap_or(0);
                if code == 7 || code == 16 {
                    return Err(NimjiError::SignedOutSession(format!(
                        "Gemini RPC {rpc_id} rejected (auth/permission code {code}); sync signed-in cookies."
                    )));
                }
                return Err(NimjiError::HttpStatus {
                    status: 502,
                    body: format!("Gemini RPC {rpc_id} returned RPC error code {code}"),
                });
            }
        }
    }
    Ok(())
}

async fn execute_conversation_rpc(
    http: &reqwest::Client,
    config: &NimjiConfig,
    rpc_id: &str,
    inner_json: &str,
) -> Result<RemoteConversationOp> {
    let mut req_cfg = config.clone();
    req_cfg.context.req_id = random_req_id();
    req_cfg.context.source_path = req_cfg.endpoints.gemini_app_path.clone();

    let url = build_rpc_batchexecute_url(&req_cfg, rpc_id);
    let headers = build_user_status_headers(&req_cfg);
    let body = build_rpc_batchexecute_body(&req_cfg, rpc_id, inner_json);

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

    check_batchexecute_rpc_errors(&raw, rpc_id)?;

    Ok(RemoteConversationOp {
        status_code,
        set_cookies,
    })
}

/// Permanently deletes `conversation_id` (`c_...`) on `gemini.google.com`.
pub async fn delete_remote_conversation(
    http: &reqwest::Client,
    config: &NimjiConfig,
    conversation_id: &str,
) -> Result<RemoteConversationOp> {
    let cid = conversation_id.trim();
    if cid.is_empty() {
        return Err(NimjiError::InvalidConfig(
            "conversation_id must not be empty".to_string(),
        ));
    }
    let inner = build_delete_conversation_inner(cid);
    execute_conversation_rpc(
        http,
        config,
        &config.endpoints.delete_conversation_rpc_id,
        &inner,
    )
    .await
}

/// Renames `conversation_id` (`c_...`) on `gemini.google.com`.
pub async fn rename_remote_conversation(
    http: &reqwest::Client,
    config: &NimjiConfig,
    conversation_id: &str,
    title: &str,
) -> Result<RemoteConversationOp> {
    let cid = conversation_id.trim();
    let clean_title = title.trim();
    if cid.is_empty() || clean_title.is_empty() {
        return Err(NimjiError::InvalidConfig(
            "conversation_id and title must not be empty".to_string(),
        ));
    }
    let inner = build_rename_conversation_inner(cid, clean_title);
    execute_conversation_rpc(
        http,
        config,
        &config.endpoints.update_conversation_rpc_id,
        &inner,
    )
    .await
}

/// Pins or unpins `conversation_id` (`c_...`) on `gemini.google.com`.
pub async fn pin_remote_conversation(
    http: &reqwest::Client,
    config: &NimjiConfig,
    conversation_id: &str,
    pinned: bool,
) -> Result<RemoteConversationOp> {
    let cid = conversation_id.trim();
    if cid.is_empty() {
        return Err(NimjiError::InvalidConfig(
            "conversation_id must not be empty".to_string(),
        ));
    }
    let inner = build_pin_conversation_inner(cid, pinned);
    execute_conversation_rpc(
        http,
        config,
        &config.endpoints.pin_conversation_rpc_id,
        &inner,
    )
    .await
}

/// Updates Gemini Web's active last-turn pointer (`MarkLastConversationTurn` / `kOWVAe`)
/// when rewinding, undoing, or branching an existing conversation.
pub async fn mark_remote_last_turn(
    http: &reqwest::Client,
    config: &NimjiConfig,
    state: &ConversationState,
) -> Result<RemoteConversationOp> {
    let (Some(cid), Some(rid), Some(rcid)) = (
        state.conversation_id.as_deref(),
        state.response_id.as_deref(),
        state.choice_id.as_deref(),
    ) else {
        return Err(NimjiError::InvalidConfig(
            "conversation_id, response_id, and choice_id are all required to mark last turn"
                .to_string(),
        ));
    };
    let inner = build_mark_last_turn_inner(cid, rid, rcid);
    execute_conversation_rpc(
        http,
        config,
        &config.endpoints.mark_last_turn_rpc_id,
        &inner,
    )
    .await
}
