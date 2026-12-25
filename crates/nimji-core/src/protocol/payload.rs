use crate::error::{NimjiError, Result};
use crate::types::{ConversationState, ImageAttachment, NimjiConfig};
use serde_json::{Value, json};
use url::form_urlencoded;

/// Builds the full `StreamGenerate` endpoint URL with query parameters.
pub fn build_stream_generate_url(config: &NimjiConfig) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("source-path", &config.context.source_path)
        .append_pair("bl", &config.context.bl_param)
        .append_pair("f.sid", &config.auth.f_sid)
        .append_pair("hl", &config.context.language)
        .append_pair("_reqid", &config.context.req_id)
        .append_pair("rt", "c")
        .finish();
    format!("{}?{query}", config.endpoints.stream_generate_base_url())
}

/// Builds a `/batchexecute` URL for an arbitrary Gemini Web `rpc_id`.
pub fn build_rpc_batchexecute_url(config: &NimjiConfig, rpc_id: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("rpcids", rpc_id)
        .append_pair("source-path", &config.context.source_path)
        .append_pair("bl", &config.context.bl_param)
        .append_pair("f.sid", &config.auth.f_sid)
        .append_pair("hl", &config.context.language)
        .append_pair("_reqid", &config.context.req_id)
        .append_pair("rt", "c")
        .finish();
    format!("{}?{query}", config.endpoints.batchexecute_base_url())
}

/// Builds the full `/batchexecute` keepalive URL with query parameters.
pub fn build_batchexecute_url(config: &NimjiConfig) -> String {
    build_rpc_batchexecute_url(config, &config.keepalive.rpc_id)
}

/// Builds the URL-encoded `f.req` + `at` body for a `StreamGenerate` POST.
pub fn build_stream_payload(
    config: &NimjiConfig,
    prompt: &str,
    conversation: Option<&ConversationState>,
    image_attachment: Option<&ImageAttachment>,
) -> String {
    let conv = conversation.unwrap_or(&config.conversation);

    let prompt_slot: Value = if let Some(att) = image_attachment {
        json!([
            prompt,
            0,
            null,
            [[[att.token_path, 1, null, att.mime_type], att.file_name]]
        ])
    } else {
        json!([prompt, 0, null, null, null, null, 0])
    };

    let conv_slot = json!([
        conv.conversation_id.as_deref().unwrap_or(""),
        conv.response_id.as_deref().unwrap_or(""),
        conv.choice_id.as_deref().unwrap_or(""),
        null,
        null,
        null,
        null,
        null,
        null,
        ""
    ]);

    let blob = config
        .context
        .request_blob
        .as_deref()
        .map(|s| Value::String(s.to_string()))
        .unwrap_or(Value::Null);
    let hash = config
        .context
        .request_hash
        .as_deref()
        .map(|s| Value::String(s.to_string()))
        .unwrap_or(Value::Null);

    let inner_vec: Vec<Value> = vec![
        prompt_slot,
        json!([config.context.language]),
        conv_slot,
        blob,
        hash,
        Value::Null,
        json!([1]),
        json!(1),
        Value::Null,
        Value::Null,
        json!(1),
        json!(0),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!([[0]]),
        json!(0),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!(1),
        Value::Null,
        Value::Null,
        json!([4]),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!([2]),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!(0),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!(config.context.request_uuid),
        Value::Null,
        json!([]),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!(2),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        json!(1),
    ];

    let inner_json = Value::Array(inner_vec).to_string();
    let outer_json = json!([null, inner_json]).to_string();

    let encoded = form_urlencoded::Serializer::new(String::new())
        .append_pair("f.req", &outer_json)
        .append_pair("at", &config.auth.at_token)
        .finish();
    format!("{encoded}&")
}

/// Builds a URL-encoded `f.req` + `at` body for an arbitrary `/batchexecute` RPC.
pub fn build_rpc_batchexecute_body(config: &NimjiConfig, rpc_id: &str, inner_json: &str) -> String {
    let f_req_value = json!([[[rpc_id, inner_json, null, "generic"]]]).to_string();
    let encoded = form_urlencoded::Serializer::new(String::new())
        .append_pair("f.req", &f_req_value)
        .append_pair("at", &config.auth.at_token)
        .finish();
    format!("{encoded}&")
}

/// Builds the URL-encoded `f.req` + `at` body for `/batchexecute` keepalive pings.
pub fn build_batchexecute_body(config: &NimjiConfig) -> Result<String> {
    let f_req_value = if let Some(ref outer) = config.keepalive.f_req_outer_json {
        outer.trim().to_string()
    } else {
        let inner = config
            .keepalive
            .inner_payload_json
            .as_deref()
            .unwrap_or("[]");
        serde_json::from_str::<Value>(inner).map_err(|_| {
            NimjiError::InvalidConfig("KEEPALIVE_INNER_PAYLOAD must be valid JSON text".to_string())
        })?;
        json!([[[config.keepalive.rpc_id, inner, null, "generic"]]]).to_string()
    };

    let encoded = form_urlencoded::Serializer::new(String::new())
        .append_pair("f.req", &f_req_value)
        .append_pair("at", &config.auth.at_token)
        .finish();
    Ok(format!("{encoded}&"))
}
