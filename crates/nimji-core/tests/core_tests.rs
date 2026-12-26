use nimji_core::config::{load_config, parse_env_file, strip_json_comments, validate_config};
use nimji_core::conversations::{
    build_delete_conversation_inner, build_mark_last_turn_inner, build_pin_conversation_inner,
    build_rename_conversation_inner,
};
use nimji_core::error::redact_error_body;
use nimji_core::images::infer_mime_type;
use nimji_core::models::parse_user_status_models;
use nimji_core::parser::{
    extract_response, extract_stream_frame_deltas, extract_stream_rpc_error,
    is_generated_google_image_url, is_signed_out_image_gen_refusal, sort_stable_google_image_urls,
};
use nimji_core::protocol::headers::{
    build_ext_525001261_header_value, build_stream_headers_for_mode,
    chrome_major_from_full_version, filter_google_dot_com_cookies, merge_cookie_header,
};
use nimji_core::protocol::payload::{
    build_batchexecute_body, build_batchexecute_url, build_stream_generate_url,
    build_stream_payload,
};
use nimji_core::protocol::stream::{IncrementalStreamParser, parse_stream_chunks};
use nimji_core::{
    ConversationState, ImageAttachment, ModelMode, ModelSelection, SessionManager, SessionTurn,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

fn wrb_frame(payload: &Value) -> Value {
    json!([[null, null, payload.to_string()]])
}

fn stub_overrides() -> HashMap<String, String> {
    HashMap::from([
        (
            "COOKIES".into(),
            "SID=sid1; HSID=hsid1; __Secure-1PSID=psid1".into(),
        ),
        ("AT_TOKEN".into(), "tok_test_123".into()),
        ("F_SID".into(), "-1234567890".into()),
    ])
}

#[test]
fn config_strips_jsonc_comments_without_corrupting_urls() {
    let raw = r#"{
        // top-level comment
        "MODEL": "auto", /* block comment */
        "url": "https://example.com//keep-me"
    }"#;
    let stripped = strip_json_comments(raw);
    let parsed: Value = serde_json::from_str(&stripped).expect("valid json after stripping");
    assert_eq!(parsed["MODEL"], "auto");
    assert_eq!(parsed["url"], "https://example.com//keep-me");
}

#[test]
fn config_parses_bom_prefixed_env_file() {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-env-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let env_path = tmp.join(".env");
    std::fs::write(
        &env_path,
        "\u{FEFF}COOKIES='SID=abc; HSID=xyz'\nAT_TOKEN=\"tok1\"\n",
    )
    .unwrap();

    let parsed = parse_env_file(&env_path);
    assert_eq!(
        parsed.get("COOKIES").map(String::as_str),
        Some("SID=abc; HSID=xyz")
    );
    assert_eq!(parsed.get("AT_TOKEN").map(String::as_str), Some("tok1"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn config_validation_reports_missing_auth_fields() {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-cfg-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();

    let empty = HashMap::from([
        ("COOKIES".into(), String::new()),
        ("AT_TOKEN".into(), String::new()),
        ("F_SID".into(), String::new()),
    ]);
    let cfg = load_config(Some(&tmp), Some(&empty)).unwrap();
    let err = validate_config(&cfg).unwrap_err().to_string();
    assert!(err.contains("COOKIES"));
    assert!(err.contains("AT_TOKEN"));
    assert!(err.contains("F_SID"));

    let ok_cfg = load_config(Some(&tmp), Some(&stub_overrides())).unwrap();
    assert!(validate_config(&ok_cfg).is_ok());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cookie_merge_and_google_dot_com_scoping() {
    let merged = merge_cookie_header(
        "__Secure-1PSID=old1; __Secure-1PSIDTS=old_ts; NID=abc",
        &[
            "__Secure-1PSIDTS=new_ts; Path=/; Secure; HttpOnly".into(),
            "__Secure-1PSIDCC=new_cc; Path=/; Secure".into(),
        ],
    );
    assert!(merged.contains("__Secure-1PSID=old1"));
    assert!(merged.contains("__Secure-1PSIDTS=new_ts"));
    assert!(!merged.contains("old_ts"));
    assert!(merged.contains("__Secure-1PSIDCC=new_cc"));

    let scoped = filter_google_dot_com_cookies(
        "SID=s1; HSID=h1; __Secure-1PSID=p1; OSID=host_only; __Secure-OSID=host2; COMPASS=c1; _ga=g1",
    );
    assert!(scoped.contains("SID=s1"));
    assert!(scoped.contains("HSID=h1"));
    assert!(scoped.contains("__Secure-1PSID=p1"));
    assert!(!scoped.contains("OSID="));
    assert!(!scoped.contains("__Secure-OSID="));
    assert!(!scoped.contains("COMPASS="));
    assert!(!scoped.contains("_ga="));
}

#[test]
fn protocol_url_payload_and_stream_chunks() {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-proto-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let cfg = load_config(Some(&tmp), Some(&stub_overrides())).unwrap();

    assert_eq!(chrome_major_from_full_version("147.0.7727.56"), "147");
    let url = build_stream_generate_url(&cfg);
    assert!(url.contains("/StreamGenerate?"));
    assert!(url.ends_with("&rt=c"));

    let batch_url = build_batchexecute_url(&cfg);
    assert!(batch_url.contains("rpcids=aPya6c"));
    let batch_body = build_batchexecute_body(&cfg).unwrap();
    assert!(batch_body.contains("f.req=") && batch_body.contains("at=tok_test_123"));

    let att = ImageAttachment {
        token_path: "/contrib_service/ttl_1d/token123".into(),
        mime_type: "image/png".into(),
        file_name: "leaf.png".into(),
    };
    let text_body = build_stream_payload(&cfg, "hello", None, None);
    let img_body = build_stream_payload(&cfg, "hello", None, Some(&att));
    assert_ne!(text_body, img_body);
    assert!(img_body.contains("contrib_service"));

    let j1 = json!(["chunk1"]).to_string();
    let j2 = json!(["chunk2"]).to_string();
    let raw = format!(")]}}'\n{}\n{}\n{}\n{}", j1.len(), j1, j2.len(), j2);
    let parsed = parse_stream_chunks(&raw);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0], json!(["chunk1"]));
    assert_eq!(parsed[1], json!(["chunk2"]));

    // ModelMode header routing: Fast omits Thinking override and enforces gzip for low-TTFT streaming
    let fast_headers = build_stream_headers_for_mode(&cfg, ModelMode::Fast);
    assert_eq!(
        fast_headers
            .get("accept-encoding")
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert!(!fast_headers.contains_key("x-goog-ext-525001261-jspb"));

    let thinking_headers = build_stream_headers_for_mode(&cfg, ModelMode::Thinking);
    assert_eq!(
        thinking_headers
            .get("accept-encoding")
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert!(thinking_headers.contains_key("x-goog-ext-525001261-jspb"));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn incremental_stream_parser_handles_split_utf8_and_fast_frame_deltas() {
    let mut payload_meta = vec![Value::Null; 10];
    payload_meta[1] = json!(["c_meta1", "r_meta1"]);
    payload_meta[2] = json!(["Metadata banner that must not stream as answer"]);

    let mut payload_reply = vec![Value::Null; 10];
    payload_reply[1] = json!(["c_meta1", "r_meta1"]);
    let mut choice = vec![Value::Null; 38];
    choice[0] = json!("rc_stream1");
    choice[1] = json!(["Hello — fast 🚀"]);
    choice[37] = json!([["Checking speed…"]]);
    payload_reply[4] = json!([Value::Array(choice)]);

    let f_meta = wrb_frame(&Value::Array(payload_meta)).to_string();
    let f_reply = wrb_frame(&Value::Array(payload_reply)).to_string();
    let full = format!(
        ")]}}'\n\n{}\n{}\n{}\n{}",
        f_meta.len(),
        f_meta,
        f_reply.len(),
        f_reply
    );
    let raw_bytes = full.as_bytes();

    // Feed 5 bytes at a time to intentionally split multi-byte UTF-8 sequences across chunks
    let mut parser = IncrementalStreamParser::new();
    let mut frames = Vec::new();
    for piece in raw_bytes.chunks(5) {
        frames.extend(parser.push(piece));
    }
    frames.extend(parser.finish());

    assert_eq!(frames.len(), 2);

    // Metadata-only frame yields no thought/text deltas (preventing stream pollution)
    assert_eq!(extract_stream_frame_deltas(&frames[0]), (None, None));

    // Canonical choice frame yields exact UTF-8 thought and text without corruption
    let (thought, text) = extract_stream_frame_deltas(&frames[1]);
    assert_eq!(thought.as_deref(), Some("Checking speed…"));
    assert_eq!(text.as_deref(), Some("Hello — fast 🚀"));

    // ElicitationsGroup XML blocks (both complete and partial streaming tails) are stripped cleanly
    let mut payload_elicit = vec![Value::Null; 10];
    let mut elicit_choice = vec![Value::Null; 5];
    elicit_choice[0] = json!("rc_elicit1");
    elicit_choice[1] = json!([
        "Elon Musk leads Tesla and SpaceX.\n<ElicitationsGroup><Elicitation prompt=\"Tell me more\"/></ElicitationsGroup>"
    ]);
    payload_elicit[4] = json!([Value::Array(elicit_choice)]);
    let (_, cleaned_elicit) =
        extract_stream_frame_deltas(&wrb_frame(&Value::Array(payload_elicit)));
    assert_eq!(
        cleaned_elicit.as_deref(),
        Some("Elon Musk leads Tesla and SpaceX.")
    );

    // Generated Google image detection excludes external web news thumbnails
    assert!(is_generated_google_image_url(
        "https://lh3.googleusercontent.com/gg-dl/IMGTOKEN123"
    ));
    assert!(is_generated_google_image_url(
        "https://lh3.googleusercontent.com/rd-gg-dl/IMGTOKEN456=s0"
    ));
    assert!(!is_generated_google_image_url(
        "https://fortune.com/img-assets/elon.jpg"
    ));
    assert!(!is_generated_google_image_url(
        "https://encrypted-tbn0.gstatic.com/images?q=tbn:ANd9GcXYZ"
    ));
}

#[test]
fn user_status_parser_filters_locked_and_non_chat_models_and_encodes_routing_header() {
    // Build a realistic signed-in GetUserStatus (`otAQ7b`) payload mirroring Gemini Web:
    // Auto (unlocked), Everyday help / Helium (unlocked + New), Deeper analysis / Neon (unlocked),
    // Code & complex work / Carbon (LOCKED via e[14] upsell gate), plus a Task-only entry (d[3]=[2]).
    let mut inner = vec![Value::Null; 25];
    inner[14] = json!(1000); // AVAILABLE (signed in)
    inner[15] = json!([
        [
            "cf41b0e0dd7d53e5",
            "Auto",
            "Adapts to your needs",
            [],
            1,
            null,
            [],
            false,
            "",
            1,
            "Auto",
            "Auto",
            "Adapts to your needs",
            null,
            null,
            false,
            "",
            6
        ],
        [
            "56fdd199312815e2",
            "Helium",
            "Everyday help",
            [],
            1,
            null,
            [],
            false,
            "",
            1,
            "Helium",
            "Everyday help",
            "Helium",
            null,
            null,
            true,
            "Helium4p0",
            1
        ],
        [
            "5bf011840784117a",
            "Neon",
            "Deeper analysis",
            [],
            2,
            null,
            [],
            false,
            "",
            1,
            "Neon",
            "Deeper analysis",
            "Neon",
            null,
            null,
            false,
            "",
            3
        ]
    ]);
    inner[17] = json!([2, 201]); // capability 201 enables policy list in inner[24]
    inner[24] = json!([
        "neon_launch_signed_in_policy",
        [
            [
                [
                    "",
                    6,
                    false,
                    null,
                    "Auto",
                    "Adapts to your needs",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Auto",
                    [],
                    null,
                    1
                ],
                null,
                1,
                [1]
            ],
            [
                [
                    "",
                    1,
                    false,
                    null,
                    "Helium",
                    "Helium",
                    null,
                    false,
                    null,
                    "Helium4p0",
                    true,
                    "Helium4p0",
                    "Everyday help",
                    [],
                    null,
                    2
                ],
                null,
                1,
                [1]
            ],
            [
                [
                    "",
                    3,
                    false,
                    null,
                    "Neon",
                    "Neon",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Deeper analysis",
                    [],
                    null,
                    2
                ],
                null,
                2,
                [1]
            ],
            [
                [
                    "",
                    8,
                    false,
                    "gemini-4-carbon",
                    "Carbon",
                    "Carbon",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Code & complex work",
                    [],
                    [1, "chrome_chai_upsell"],
                    2
                ],
                null,
                2,
                [1]
            ],
            [
                [
                    "",
                    7,
                    false,
                    null,
                    "TaskOnly",
                    "Task agent",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Task only",
                    [],
                    null,
                    1
                ],
                null,
                1,
                [2]
            ]
        ]
    ]);

    let frame = json!([["wrb.fr", "otAQ7b", Value::Array(inner).to_string()]]).to_string();
    let raw = format!(")]}}'\n{}\n{}", frame.len(), frame);

    let catalog = parse_user_status_models(&raw, "otAQ7b").expect("valid signed-in catalog");
    assert!(catalog.signed_in);
    assert_eq!(catalog.account_status, "AVAILABLE");
    assert_eq!(catalog.locked_count, 1);
    assert_eq!(catalog.models.len(), 3);

    // Locked Carbon & Task-only entry must be absent
    assert!(!catalog.models.iter().any(|m| m.short_name == "Carbon"));
    assert!(!catalog.models.iter().any(|m| m.short_name == "TaskOnly"));

    assert_eq!(catalog.models[0].title, "Auto");
    assert_eq!(
        catalog.models[0].mode_id.as_deref(),
        Some("cf41b0e0dd7d53e5")
    );
    assert!(catalog.models[0].is_default);

    // Verify internal tag e[9] ("Helium4p0") is ignored in favor of UI badge e[11] ("New")
    assert_eq!(catalog.models[1].title, "Everyday help");
    assert_eq!(catalog.models[1].short_name, "Helium");
    assert_eq!(catalog.models[1].badge.as_deref(), Some("New"));
    assert_eq!(
        catalog.models[1].mode_id.as_deref(),
        Some("56fdd199312815e2")
    );

    assert_eq!(catalog.models[2].title, "Deeper analysis");
    assert_eq!(catalog.models[2].short_name, "Neon");
    assert_eq!(catalog.models[2].thinking_level, Some(2));

    // Verify compact JSPB encoding for Neon selection:
    // field 9 = [4, 33], field 12 (userTier) = null so Pro/Ultra models never conflict with Free=1!
    let sel = catalog.models[2].to_selection();
    let encoded = build_ext_525001261_header_value(&sel).expect("non-empty jspb");
    let arr: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(arr[0], json!(1));
    assert_eq!(arr[4], json!("5bf011840784117a"));
    assert_eq!(arr[8], json!([4, 33]));
    assert!(arr[11].is_null());
    assert_eq!(arr[14], json!(3));
    assert_eq!(arr[15], json!(2));

    // Verify mode_variant_id sits at field 25 (index 24)
    let variant_sel = ModelSelection {
        mode_category: Some(8),
        mode_variant_id: Some("gemini-4-carbon".into()),
        ..Default::default()
    };
    let encoded_v = build_ext_525001261_header_value(&variant_sel).unwrap();
    let arr_v: Value = serde_json::from_str(&encoded_v).unwrap();
    assert_eq!(arr_v[14], json!(8));
    assert_eq!(arr_v[24], json!("gemini-4-carbon"));

    // Signed-out session (1016): only Auto (backed by core L_) remains unlocked
    let mut guest = vec![Value::Null; 25];
    guest[14] = json!(1016);
    guest[15] = json!([[
        "cf41b0e0dd7d53e5",
        "Auto",
        "Adapts to your needs",
        [],
        1,
        null,
        [],
        false,
        "",
        1,
        "Auto",
        "Auto",
        "Adapts to your needs",
        null,
        null,
        false,
        "",
        6
    ]]);
    guest[17] = json!([2, 201]);
    guest[24] = json!([
        "neon_launch_signed_out_helium_policy",
        [
            [
                [
                    "",
                    6,
                    false,
                    null,
                    "Auto",
                    "Adapts to your needs",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Auto",
                    [],
                    null,
                    1
                ],
                null,
                1
            ],
            [
                [
                    "",
                    1,
                    false,
                    null,
                    "Helium",
                    "Helium",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Everyday help",
                    [],
                    null,
                    2
                ],
                null,
                1
            ],
            [
                [
                    "",
                    3,
                    false,
                    null,
                    "Neon",
                    "Neon",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Deeper analysis",
                    [],
                    null,
                    2
                ],
                null,
                1
            ],
            [
                [
                    "",
                    8,
                    false,
                    null,
                    "Carbon",
                    "Carbon",
                    null,
                    false,
                    null,
                    null,
                    false,
                    null,
                    "Code & complex work",
                    [],
                    null,
                    2
                ],
                null,
                1
            ]
        ]
    ]);
    let guest_frame = json!([["wrb.fr", "otAQ7b", Value::Array(guest).to_string()]]).to_string();
    let guest_raw = format!(")]}}'\n{}\n{}", guest_frame.len(), guest_frame);
    let guest_cat = parse_user_status_models(&guest_raw, "otAQ7b").expect("guest catalog");
    assert!(!guest_cat.signed_in);
    assert_eq!(guest_cat.models.len(), 1);
    assert_eq!(guest_cat.models[0].title, "Auto");
    assert_eq!(guest_cat.locked_count, 3);
}

#[test]
fn parser_extracts_canonical_short_reply_over_limit_banners_and_handles_images() {
    let mut payload_vec = vec![Value::Null; 55];
    payload_vec[1] = json!(["c_conv123", "r_resp456"]);
    payload_vec[4] = json!([["rc_choice789", ["NIMJI_LIVE_OK"]]]);
    payload_vec[52] = json!([
        null,
        [
            "Deep Research will be available again when your limit resets. Upgrade for higher limits and more",
            "You can keep chatting until your limit resets. Upgrade for higher limits and more."
        ]
    ]);
    let res = extract_response(&[wrb_frame(&Value::Array(payload_vec))], None);
    assert_eq!(res.text.as_deref(), Some("NIMJI_LIVE_OK"));
    assert_eq!(
        res.conversation.conversation_id.as_deref(),
        Some("c_conv123")
    );
    assert_eq!(res.conversation.response_id.as_deref(), Some("r_resp456"));
    assert_eq!(res.conversation.choice_id.as_deref(), Some("rc_choice789"));

    // Image-only response with thought trace and internal usercontent citation
    let mut img_payload = vec![Value::Null; 55];
    img_payload[1] = json!(["c_img1", "r_img1"]);
    let mut choice = vec![Value::Null; 38];
    choice[0] = json!("rc_img1");
    choice[1] = json!(["\n\nhttp://googleusercontent.com/image_generation_content/0_1173\n\n"]);
    choice[12] = json!([
        null,
        null,
        null,
        null,
        null,
        null,
        null,
        [[[
            null,
            null,
            null,
            [
                null,
                1,
                "img.jpg",
                "https://lh3.googleusercontent.com/gg-dl/IMGTOKEN01234567890123456789012345678901"
            ]
        ]]]
    ]);
    choice[37] = json!([["**Designing Scene**\n\nWarm origami fox lighting."]]);
    img_payload[4] = json!([Value::Array(choice)]);
    img_payload[50] = json!([
        "https://contribution.usercontent.google.com/download?filename=thought_signature_123.pb",
        "https://www.gstatic.com/images/branding/productlogos/googleg_gradient/v1/web-96dp/logo.png",
        "https://t1.gstatic.com/faviconV2?url=https://nodejs.org/"
    ]);

    let img_res = extract_response(&[wrb_frame(&Value::Array(img_payload))], None);
    assert_eq!(img_res.text, None);
    assert!(
        img_res
            .thought
            .as_deref()
            .unwrap_or("")
            .contains("Designing Scene")
    );
    assert_eq!(img_res.image_urls.len(), 1);
    assert!(img_res.image_urls[0].contains("/gg-dl/"));
    assert!(img_res.sources.is_empty());

    let sorted = sort_stable_google_image_urls(&[
        "https://example.com/a.jpg".into(),
        "https://lh3.googleusercontent.com/gg/abc123".into(),
        "https://lh3.googleusercontent.com/rd-gg-dl/xyz789".into(),
    ]);
    assert!(sorted[0].contains("/rd-gg-dl/"));
    assert!(sorted[1].contains("/gg/"));
    assert!(sorted[2].contains("example.com"));

    assert!(is_signed_out_image_gen_refusal(Some(
        "Are you signed in? I can search for images, but can't seem to create any for you right now."
    )));
    assert!(!is_signed_out_image_gen_refusal(Some(
        "Here is your generated image of a fox."
    )));

    // Verify StreamGenerate RPC error frame detection (e.g. 1037 / 1052 / er)
    assert_eq!(
        extract_stream_rpc_error(&[json!([["wrb.fr", null, null, null, null, [1037]]])]),
        Some(1037)
    );
    assert_eq!(
        extract_stream_rpc_error(&[json!([["wrb.fr", null, null, null, null, [1052]]])]),
        Some(1052)
    );
    assert_eq!(
        extract_stream_rpc_error(&[json!([["er", null, null, null, null, 400]])]),
        Some(400)
    );
    assert_eq!(
        extract_stream_rpc_error(&[json!([["wrb.fr", null, "[null,[\"c_1\",\"r_1\"]]"]])]),
        None
    );
}

#[test]
fn redaction_and_mime_inference() {
    let redacted = redact_error_body("err SID=g.a000abcdefghijk123456789; ok", 200);
    assert!(redacted.contains("SID=[redacted]"));
    assert!(!redacted.contains("g.a000abcdefghijk123456789"));

    assert_eq!(infer_mime_type("photo.PNG"), "image/png");
    assert_eq!(infer_mime_type("pic.jpeg"), "image/jpeg");
    assert_eq!(infer_mime_type("anim.webp"), "image/webp");
    assert_eq!(infer_mime_type("unknown.xyz"), "application/octet-stream");
}

#[tokio::test]
async fn session_manager_isolates_and_persists_multiple_sessions() {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-sess-{}", Uuid::new_v4()));
    let mgr = SessionManager::with_directory(&tmp);

    let s1 = ConversationState {
        conversation_id: Some("c_user_a".into()),
        response_id: Some("r_user_a".into()),
        choice_id: Some("rc_user_a".into()),
    };
    let s2 = ConversationState {
        conversation_id: Some("c_user_b".into()),
        response_id: Some("r_user_b".into()),
        choice_id: None,
    };

    mgr.set("session-a", s1.clone()).await.unwrap();
    mgr.set("session-b", s2.clone()).await.unwrap();

    // Reload via fresh SessionManager instance from disk
    let mgr2 = SessionManager::with_directory(&tmp);
    assert_eq!(mgr2.get("session-a").await, s1);
    assert_eq!(mgr2.get("session-b").await, s2);

    mgr2.clear("session-a").await.unwrap();
    assert!(mgr2.get("session-a").await.is_empty());
    assert_eq!(mgr2.get("session-b").await, s2);

    // Undo / Redo / Rewind turn checkpoint workflow
    let t1_conv = ConversationState {
        conversation_id: Some("c_hist".into()),
        response_id: Some("r_1".into()),
        choice_id: Some("rc_1".into()),
    };
    let t2_conv = ConversationState {
        conversation_id: Some("c_hist".into()),
        response_id: Some("r_2".into()),
        choice_id: Some("rc_2".into()),
    };
    mgr2.record_turn(
        "session-hist",
        SessionTurn {
            prompt: "First".into(),
            response_text: Some("Answer 1".into()),
            model_label: Some("Auto".into()),
            parent_conversation: ConversationState::default(),
            conversation: t1_conv.clone(),
            timestamp_ms: 1000,
        },
    )
    .await
    .unwrap();
    mgr2.record_turn(
        "session-hist",
        SessionTurn {
            prompt: "Second".into(),
            response_text: Some("Answer 2".into()),
            model_label: Some("Helium".into()),
            parent_conversation: t1_conv.clone(),
            conversation: t2_conv.clone(),
            timestamp_ms: 2000,
        },
    )
    .await
    .unwrap();

    // Undo rolls back to turn 1 handles
    let (undone, after_undo) = mgr2.undo("session-hist").await.unwrap().expect("undone");
    assert_eq!(undone.prompt, "Second");
    assert_eq!(after_undo.conversation, t1_conv);
    assert_eq!(after_undo.turns.len(), 1);
    assert_eq!(after_undo.redo_stack.len(), 1);

    // Redo restores turn 2 handles
    let (redone, after_redo) = mgr2.redo("session-hist").await.unwrap().expect("redone");
    assert_eq!(redone.prompt, "Second");
    assert_eq!(after_redo.conversation, t2_conv);
    assert_eq!(after_redo.turns.len(), 2);

    // Rewind to turn 1 prepares session to edit/regenerate turn 2
    let (changed, rewound) = mgr2.rewind_to_turn("session-hist", 1, None).await.unwrap();
    assert!(changed);
    assert_eq!(rewound.conversation, t1_conv);
    assert_eq!(rewound.turns.len(), 1);

    // Out-of-range rewind is a safe no-op returning changed == false
    let (changed_noop, unchanged) = mgr2.rewind_to_turn("session-hist", 99, None).await.unwrap();
    assert!(!changed_noop);
    assert_eq!(unchanged.turns.len(), 1);

    // Distinct special-char session IDs must never collide onto the same disk file
    mgr2.set(
        "user/a",
        ConversationState {
            conversation_id: Some("c_slash".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    mgr2.set(
        "user:a",
        ConversationState {
            conversation_id: Some("c_colon".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mgr3 = SessionManager::with_directory(&tmp);
    assert_eq!(
        mgr3.get("user/a").await.conversation_id.as_deref(),
        Some("c_slash")
    );
    assert_eq!(
        mgr3.get("user:a").await.conversation_id.as_deref(),
        Some("c_colon")
    );

    // Concurrent updates on the same session must not lose turns
    let mgr_arc = std::sync::Arc::new(mgr3);
    let mut handles = Vec::new();
    for i in 0..8usize {
        let m = std::sync::Arc::clone(&mgr_arc);
        handles.push(tokio::spawn(async move {
            m.record_turn(
                "session-concurrent",
                SessionTurn {
                    prompt: format!("P{i}"),
                    response_text: Some(format!("A{i}")),
                    model_label: Some("Auto".into()),
                    parent_conversation: ConversationState::default(),
                    conversation: ConversationState {
                        conversation_id: Some("c_conc".into()),
                        response_id: Some(format!("r_{i}")),
                        choice_id: Some(format!("rc_{i}")),
                    },
                    timestamp_ms: i as u64,
                },
            )
            .await
            .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(
        mgr_arc.get_record("session-concurrent").await.turns.len(),
        8
    );

    // Verify Gemini conversation mutation RPC payload encodings
    assert_eq!(
        build_delete_conversation_inner("c_abc123"),
        r#"["c_abc123"]"#
    );
    assert_eq!(
        build_rename_conversation_inner("c_abc123", "My Title"),
        r#"[null,[["title"]],["c_abc123","My Title"]]"#
    );
    assert_eq!(
        build_pin_conversation_inner("c_abc123", true),
        r#"[["c_abc123"],true]"#
    );
    assert_eq!(
        build_mark_last_turn_inner("c_abc123", "r_1", "rc_1"),
        r#"["c_abc123","r_1","rc_1"]"#
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn env_parser_unescapes_single_quoted_apostrophes() {
    let tmp = std::env::temp_dir().join(format!("rusty-nimji-esc-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let env_path = tmp.join(".env");
    std::fs::write(&env_path, "COOKIES='a=1; b=it'\\''s_ok'\n").unwrap();
    let parsed = parse_env_file(&env_path);
    assert_eq!(
        parsed.get("COOKIES").map(String::as_str),
        Some("a=1; b=it's_ok")
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
