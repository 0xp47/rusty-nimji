use crate::types::{CandidateScore, ConversationState, ExtractedPayload, GroundingSource};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;
use url::Url;

const NOISE_PHRASES: &[&str] = &[
    "I've registered the user's",
    "Greeting and Assessment",
    "Longer",
    "Shorter",
    "Try again",
    "Answer now",
    "Searching the web",
    "until your limit resets",
    "Upgrade for higher limits",
    "Limit reached. Some features",
    "reached your limit for",
    "reached your current usage limit",
];

fn extract_conversation_state(payload: &Value) -> ConversationState {
    let mut state = ConversationState::default();

    fn walk(node: &Value, state: &mut ConversationState) {
        match node {
            Value::Array(arr) => {
                if arr.len() >= 2
                    && let Some(Value::Array(ids)) = arr.get(1)
                    && let (Some(Value::String(c)), Some(Value::String(r))) =
                        (ids.first(), ids.get(1))
                    && c.starts_with("c_")
                    && r.starts_with("r_")
                {
                    if state.conversation_id.is_none() {
                        state.conversation_id = Some(c.clone());
                    }
                    if state.response_id.is_none() {
                        state.response_id = Some(r.clone());
                    }
                }
                if let Some(Value::String(first)) = arr.first()
                    && first.starts_with("rc_")
                    && state.choice_id.is_none()
                {
                    state.choice_id = Some(first.clone());
                }
                for item in arr {
                    walk(item, state);
                }
            }
            Value::Object(obj) => {
                for value in obj.values() {
                    walk(value, state);
                }
            }
            _ => {}
        }
    }

    walk(payload, &mut state);
    state
}

fn decode_wrb_frame(chunk: &Value) -> Vec<Value> {
    if let Value::Array(arr) = chunk {
        return arr.clone();
    }
    let Some(s) = chunk.as_str() else {
        return Vec::new();
    };
    static TRAILING_LEN_RE: OnceLock<Regex> = OnceLock::new();
    let re = TRAILING_LEN_RE.get_or_init(|| Regex::new(r"\n\d+$").expect("valid trailing len re"));
    let normalized = re.replace(s.trim(), "");
    match serde_json::from_str::<Value>(&normalized) {
        Ok(Value::Array(arr)) => arr,
        _ => Vec::new(),
    }
}

fn looks_like_standalone_location(value: &str) -> bool {
    let t = value.trim();
    if t.len() < 4 || t.len() > 140 || t.contains('\n') || t.contains('\r') {
        return false;
    }
    let parts: Vec<&str> = t.split(',').map(str::trim).collect();
    if parts.len() < 2 || parts.len() > 4 {
        return false;
    }
    static LOC_PART_RE: OnceLock<Regex> = OnceLock::new();
    let re = LOC_PART_RE
        .get_or_init(|| Regex::new(r"^[A-Za-z][A-Za-z\s.'-]*$").expect("valid location part re"));
    parts
        .iter()
        .all(|p| !p.is_empty() && re.is_match(p) && p.split_whitespace().count() <= 5)
}

fn is_standalone_geo_noise_block(value: &str) -> bool {
    let lines: Vec<String> = value
        .lines()
        .map(|l| {
            l.trim()
                .replace("**", "")
                .replace('*', "")
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .collect();
    !lines.is_empty() && lines.iter().all(|l| looks_like_standalone_location(l))
}

fn collect_text_candidates(node: &Value, out: &mut Vec<String>) {
    static LONG_TOKEN_RE: OnceLock<Regex> = OnceLock::new();
    let token_re = LONG_TOKEN_RE
        .get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{20,}$").expect("valid long token re"));

    match node {
        Value::String(s) => {
            let value = s.trim();
            if value.len() > 1
                && !value.starts_with("http")
                && !value.starts_with("//")
                && !value.starts_with("r_")
                && !value.starts_with("c_")
                && !value.starts_with("rc_")
                && !token_re.is_match(value)
                && !value.contains("SWML_DESCRIPTION_FROM_YOUR_INTERNET_ADDRESS")
                && !looks_like_standalone_location(value)
            {
                out.push(value.to_string());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_text_candidates(item, out);
            }
        }
        Value::Object(obj) => {
            for value in obj.values() {
                collect_text_candidates(value, out);
            }
        }
        _ => {}
    }
}

fn normalize_for_lh3_scan(raw: &str) -> String {
    raw.replace(r"\/", "/")
        .replace(r"\u002f", "/")
        .replace(r"\u002F", "/")
        .replace(r"\u003d", "=")
        .replace(r"\u003D", "=")
        .replace(r"\u0026", "&")
}

fn trim_trailing_json_cruft(url: &str) -> &str {
    url.trim_end_matches(|c: char| {
        matches!(c, '.' | ',' | ';' | ')' | ']' | '}' | '\\') || c.is_whitespace()
    })
}

fn is_lh3_image_noise(url: &str) -> bool {
    url.contains("fonts.gstatic.com/")
        || url.contains("googleusercontent.com/image_generation_content/")
}

fn discover_lh3_image_urls(blob: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    static LH3_RE: OnceLock<Regex> = OnceLock::new();
    let re = LH3_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)https://lh3\.googleusercontent\.com/(?:rd-gg-dl|rd-gg|gg-dl|gg-d|gg|aida-public|blogger_img_proxy)/[^"\s\\]+"#,
        )
        .expect("valid lh3 regex")
    });

    let normalized = normalize_for_lh3_scan(blob);
    for m in re.find_iter(&normalized) {
        let url = trim_trailing_json_cruft(m.as_str());
        if url.len() < 48 || is_lh3_image_noise(url) {
            continue;
        }
        if seen.insert(url.to_string()) {
            out.push(url.to_string());
        }
    }
}

fn collect_image_urls(node: &Value, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    static HTTP_URL_RE: OnceLock<Regex> = OnceLock::new();
    static IMG_EXT_RE: OnceLock<Regex> = OnceLock::new();
    let url_re = HTTP_URL_RE.get_or_init(|| Regex::new(r#"https?://[^\s"]+"#).expect("url re"));
    let ext_re = IMG_EXT_RE
        .get_or_init(|| Regex::new(r"(?i)\.(?:png|jpe?g|webp|gif|svg)(?:\?|$)").expect("ext re"));

    match node {
        Value::String(s) => {
            discover_lh3_image_urls(s, out, seen);
            for m in url_re.find_iter(s.trim()) {
                let found = trim_trailing_json_cruft(m.as_str());
                if found.contains("lh3.googleusercontent.com/") {
                    continue;
                }
                let is_real_image =
                    ext_re.is_match(found) || found.contains("encrypted-tbn0.gstatic.com/images");
                let is_noise = found.contains("fonts.gstatic.com/")
                    || found.contains("gstatic.com/images/branding/")
                    || found.contains("gstatic.com/favicon")
                    || found.contains("googleusercontent.com/image_generation_content/");
                if is_real_image && !is_noise && seen.insert(found.to_string()) {
                    out.push(found.to_string());
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_image_urls(item, out, seen);
            }
        }
        Value::Object(obj) => {
            for value in obj.values() {
                collect_image_urls(value, out, seen);
            }
        }
        _ => {}
    }
}

fn collect_grounding_sources(node: &Value, out: &mut BTreeMap<String, GroundingSource>) {
    static EXACT_URL_RE: OnceLock<Regex> = OnceLock::new();
    let exact_re =
        EXACT_URL_RE.get_or_init(|| Regex::new(r#"(?i)^https?://[^\s"]+$"#).expect("exact url re"));

    match node {
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                if let Some(raw) = item.as_str() {
                    let url = raw.trim();
                    if exact_re.is_match(url)
                        && !url.contains("lh3.googleusercontent.com")
                        && !url.contains("gstatic.com")
                        && !url.contains("google.com/search")
                        && !url.contains("clients6.google.com")
                        && !url.contains("googleusercontent.com")
                        && !url.contains("usercontent.google.com")
                    {
                        let mut title = String::new();
                        if let Some(cand) = arr.get(i + 1).and_then(Value::as_str).map(str::trim)
                            && (2..=150).contains(&cand.len())
                            && !cand.starts_with("http")
                        {
                            title = cand.to_string();
                        }
                        if title.is_empty()
                            && i > 0
                            && let Some(cand) =
                                arr.get(i - 1).and_then(Value::as_str).map(str::trim)
                            && (2..=150).contains(&cand.len())
                            && !cand.starts_with("http")
                        {
                            title = cand.to_string();
                        }
                        if title.is_empty() {
                            title = Url::parse(url)
                                .ok()
                                .and_then(|u| {
                                    u.host_str()
                                        .map(|h| h.trim_start_matches("www.").to_string())
                                })
                                .unwrap_or_else(|| url.to_string());
                        }
                        out.entry(url.to_string()).or_insert(GroundingSource {
                            title,
                            url: url.to_string(),
                            snippet: None,
                        });
                        continue;
                    }
                }
                collect_grounding_sources(item, out);
            }
        }
        Value::Object(obj) => {
            if let (Some(url_s), Some(title_s)) = (
                obj.get("url").and_then(Value::as_str),
                obj.get("title").and_then(Value::as_str),
            ) {
                let url = url_s.trim();
                if url.starts_with("http")
                    && !url.contains("gstatic.com")
                    && !url.contains("usercontent.google.com")
                {
                    let snippet = obj
                        .get("snippet")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string());
                    out.entry(url.to_string()).or_insert(GroundingSource {
                        title: title_s.trim().to_string(),
                        url: url.to_string(),
                        snippet,
                    });
                }
            }
            for value in obj.values() {
                collect_grounding_sources(value, out);
            }
        }
        _ => {}
    }
}

/// Returns `true` when `url` is a Gemini/Imagen generated image hosted on `lh3.googleusercontent.com`
/// (excluding external web news/thumbnail URLs returned by Google Search grounding).
pub fn is_generated_google_image_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("lh3.googleusercontent.com/rd-gg-dl/")
        || lower.contains("lh3.googleusercontent.com/rd-gg/")
        || lower.contains("lh3.googleusercontent.com/gg-dl/")
        || lower.contains("lh3.googleusercontent.com/gg-d/")
        || lower.contains("lh3.googleusercontent.com/gg/")
        || lower.contains("lh3.googleusercontent.com/aida-public/")
}

/// Prefers durable `lh3` `rd-gg` / `rd-gg-dl` URLs before `gg-dl` / `gg` and external URLs.
pub fn sort_stable_google_image_urls(urls: &[String]) -> Vec<String> {
    let rank = |u: &str| -> u8 {
        if u.contains("lh3.googleusercontent.com/rd-gg/")
            || u.contains("lh3.googleusercontent.com/rd-gg-dl/")
        {
            0
        } else if u.contains("lh3.googleusercontent.com/gg-dl/")
            || u.contains("lh3.googleusercontent.com/gg/")
        {
            1
        } else {
            2
        }
    };
    let mut sorted = urls.to_vec();
    sorted.sort_by_key(|u| rank(u));
    sorted
}

/// Detects Gemini's canned refusal when image generation is invoked on a signed-out session.
pub fn is_signed_out_image_gen_refusal(text: Option<&str>) -> bool {
    let Some(raw) = text else {
        return false;
    };
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    static SIGN_IN_RE: OnceLock<Regex> = OnceLock::new();
    static CREATE_RE: OnceLock<Regex> = OnceLock::new();
    let sign_in_re = SIGN_IN_RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:are you signed in|you might be signed out|you['’]re signed out|sign in to create|signed out)\b",
        )
        .expect("sign_in_re")
    });
    let create_re = CREATE_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:create(?: any| it| images?)?|image creation|generate images?)\b")
            .expect("create_re")
    });
    sign_in_re.is_match(s) && create_re.is_match(s)
}

fn looks_like_thought_trace(t: &str) -> bool {
    let s = t.trim();
    static THOUGHT_HEADER_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_META_RE: OnceLock<Regex> = OnceLock::new();
    static IM_PROC_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_BLOCK_RE: OnceLock<Regex> = OnceLock::new();

    let header_re = THOUGHT_HEADER_RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:\*{1,2}|#+\s*)?(?:Thought|Thinking Process|Reasoning)(?:\*{1,2}|:)")
            .expect("header_re")
    });
    if header_re.is_match(s) || s.starts_with("<thought>") || s.ends_with("</thought>") {
        return true;
    }

    if s.len() >= 160 {
        let bold_meta_re = BOLD_META_RE.get_or_init(|| {
            Regex::new(
                r"(?i)\*\*(?:Verifying|Confirming|Examining|Reviewing)\s+|\*\*[A-Za-z][^*\n]{4,}\*\*\s*\n",
            )
            .expect("bold_meta_re")
        });
        let im_proc_re = IM_PROC_RE.get_or_init(|| {
            Regex::new(
                r"(?i)\bI['’]m now (?:zeroing|focusing|checking)\b|\bI['’]ve moved on to examining\b|\bThe details are coming together\b|\bI['’]m checking the scene\b",
            )
            .expect("im_proc_re")
        });
        if bold_meta_re.is_match(s) && im_proc_re.is_match(s) {
            return true;
        }
        let bold_block_re = BOLD_BLOCK_RE
            .get_or_init(|| Regex::new(r"\*\*[A-Za-z][^*]{6,}\*\*").expect("bold_block_re"));
        if bold_block_re.find_iter(s).count() >= 3
            && (s.contains("I'm") || s.contains("I’m") || s.contains("i'm"))
        {
            return true;
        }
    }
    false
}

fn score_candidate(value: &str) -> i32 {
    static ID_RE: OnceLock<Regex> = OnceLock::new();
    static LANG_RE: OnceLock<Regex> = OnceLock::new();
    static NUM_RE: OnceLock<Regex> = OnceLock::new();
    static CAPTION_RE: OnceLock<Regex> = OnceLock::new();

    let t = value.trim();
    if t.len() < 3 {
        return -100;
    }
    let id_re = ID_RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{16,}$").expect("id_re"));
    let lang_re = LANG_RE.get_or_init(|| Regex::new(r"(?i)^(?:und|en|PH)$").expect("lang_re"));
    let num_re = NUM_RE.get_or_init(|| Regex::new(r"^[\d\s.,-]+$").expect("num_re"));
    let cap_re = CAPTION_RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:A|An|The)\s+(?:candid|enchanting|detailed|beautiful|stunning|vibrant|serene)\b")
            .expect("cap_re")
    });

    if id_re.is_match(t) || lang_re.is_match(t) {
        return -100;
    }
    if t.to_ascii_lowercase().starts_with("creating your image") {
        return -80;
    }

    let mut score = 0;
    if t.chars().any(|c| c.is_ascii_alphabetic()) {
        score += 10;
    }
    if t.chars().any(char::is_whitespace) {
        score += 20;
    }
    if t.chars()
        .any(|c| matches!(c, '.' | ',' | '!' | '?' | ';' | ':'))
    {
        score += 10;
    }
    if t.len() > 20 {
        score += 10;
    }
    if t.len() > 60 {
        score += 10;
    }
    if t.contains("http://") || t.contains("https://") || t.starts_with("//") {
        score -= 50;
    }
    if t.contains("fonts.gstatic.com")
        || t.contains("google.com/maps")
        || t.contains("SWML_DESCRIPTION_FROM_YOUR_INTERNET_ADDRESS")
    {
        score -= 50;
    }
    if num_re.is_match(t) {
        score -= 20;
    }
    if looks_like_thought_trace(t) {
        score -= 120;
    }
    if cap_re.is_match(t) {
        score += 40;
    }
    score
}

struct StructuredChoice {
    text: Option<String>,
    thought: Option<String>,
    choice_id: String,
    is_image_placeholder_only: bool,
}

fn extract_structured_choice(payload: &Value) -> Option<StructuredChoice> {
    static IMG_PLACEHOLDER_RE: OnceLock<Regex> = OnceLock::new();
    static ELICIT_COMPLETE_RE: OnceLock<Regex> = OnceLock::new();
    static ELICIT_TAIL_RE: OnceLock<Regex> = OnceLock::new();
    let img_re = IMG_PLACEHOLDER_RE.get_or_init(|| {
        Regex::new(r"(?i)https?://googleusercontent\.com/image_generation_content/\S+")
            .expect("img_re")
    });
    let elicit_re = ELICIT_COMPLETE_RE.get_or_init(|| {
        Regex::new(r"(?is)<ElicitationsGroup\b[^>]*>[\s\S]*?</ElicitationsGroup>")
            .expect("elicit_re")
    });
    let elicit_tail_re = ELICIT_TAIL_RE
        .get_or_init(|| Regex::new(r"(?is)<ElicitationsGroup\b[\s\S]*$").expect("elicit_tail_re"));

    let choices = payload.as_array()?.get(4)?.as_array()?;
    let first = choices.first()?.as_array()?;
    let choice_id = first.first()?.as_str()?;
    if !choice_id.starts_with("rc_") {
        return None;
    }

    let mut text = None;
    let mut is_image_placeholder_only = false;
    if let Some(Value::Array(parts)) = first.get(1) {
        let raw_joined = parts
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let raw_trimmed = raw_joined.trim();
        let without_img = img_re.replace_all(raw_trimmed, "");
        let without_elicit = elicit_re.replace_all(&without_img, "");
        let cleaned = elicit_tail_re
            .replace_all(&without_elicit, "")
            .trim()
            .to_string();

        if !raw_trimmed.is_empty()
            && cleaned.is_empty()
            && raw_trimmed
                .to_ascii_lowercase()
                .contains("googleusercontent.com/image_generation_content/")
        {
            is_image_placeholder_only = true;
        } else if !cleaned.is_empty()
            && !cleaned
                .to_ascii_lowercase()
                .starts_with("creating your image")
            && !cleaned
                .to_ascii_lowercase()
                .starts_with("searching the web")
        {
            text = Some(cleaned);
        }
    }

    let mut thought = None;
    if let Some(Value::Array(slot)) = first.get(37)
        && !slot.is_empty()
    {
        let inner = slot.first().and_then(Value::as_array).unwrap_or(slot);
        let joined = inner
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            thought = Some(trimmed.to_string());
        }
    }

    Some(StructuredChoice {
        text,
        thought,
        choice_id: choice_id.to_string(),
        is_image_placeholder_only,
    })
}

/// Detects RPC-level error frames inside a `StreamGenerate` response (for example
/// `[["wrb.fr", null, null, null, null, [1037]]]` or `[["er", ..., code]]`) so callers
/// receive a concrete error instead of silently treating an error frame as an empty reply.
pub fn extract_stream_rpc_error(chunks: &[Value]) -> Option<u64> {
    for chunk in chunks {
        for entry in decode_wrb_frame(chunk) {
            let Some(arr) = entry.as_array() else {
                continue;
            };
            let tag = arr.first().and_then(Value::as_str);
            if tag == Some("er") {
                return Some(arr.get(5).and_then(Value::as_u64).unwrap_or(500));
            }
            if tag == Some("wrb.fr")
                && arr.get(2).is_some_and(Value::is_null)
                && let Some(err_arr) = arr.get(5).and_then(Value::as_array)
                && let Some(code) = err_arr.first().and_then(Value::as_u64)
            {
                return Some(code);
            }
        }
    }
    None
}

/// Fast-path extractor for a single live `StreamGenerate` frame.
///
/// Reads only the canonical `rc_*` structured choice text and reasoning trace without
/// walking the entire payload for heuristics, images, or grounding URLs, preventing
/// metadata-frame noise from leaking into incremental SSE token streams.
pub fn extract_stream_frame_deltas(frame: &Value) -> (Option<String>, Option<String>) {
    let mut thought = None;
    let mut text = None;

    for entry in decode_wrb_frame(frame) {
        let Some(arr) = entry.as_array() else {
            continue;
        };
        let Some(payload_str) = arr.get(2).and_then(Value::as_str) else {
            continue;
        };
        let Ok(payload) = serde_json::from_str::<Value>(payload_str) else {
            continue;
        };
        if let Some(structured) = extract_structured_choice(&payload) {
            if let Some(th) = structured.thought {
                thought = Some(th);
            }
            if let Some(t) = structured.text {
                text = Some(t);
            }
        }
    }

    (thought, text)
}

/// Extracts canonical assistant text, optional reasoning traces, image CDN URLs,
/// web grounding citations, and conversation IDs from parsed `StreamGenerate` chunks.
pub fn extract_response(chunks: &[Value], raw_stream_text: Option<&str>) -> ExtractedPayload {
    let mut all_candidates: Vec<CandidateScore> = Vec::new();
    let mut image_urls: Vec<String> = Vec::new();
    let mut image_seen: HashSet<String> = HashSet::new();
    let mut grounding_sources: BTreeMap<String, GroundingSource> = BTreeMap::new();
    let mut conversation = ConversationState::default();

    let mut structured_text: Option<String> = None;
    let mut structured_thought: Option<String> = None;
    let mut saw_structured_choice = false;
    let mut saw_image_placeholder_only = false;
    let mut thought_fragments: HashSet<String> = HashSet::new();

    if let Some(raw) = raw_stream_text {
        discover_lh3_image_urls(raw, &mut image_urls, &mut image_seen);
    }

    for chunk in chunks {
        if let Some(s) = chunk.as_str() {
            discover_lh3_image_urls(s, &mut image_urls, &mut image_seen);
        }

        for entry in decode_wrb_frame(chunk) {
            let Some(arr) = entry.as_array() else {
                continue;
            };
            let Some(payload_str) = arr.get(2).and_then(Value::as_str) else {
                continue;
            };

            discover_lh3_image_urls(payload_str, &mut image_urls, &mut image_seen);

            let Ok(payload) = serde_json::from_str::<Value>(payload_str) else {
                continue;
            };

            let mut choice_id_hint = None;
            if let Some(structured) = extract_structured_choice(&payload) {
                saw_structured_choice = true;
                choice_id_hint = Some(structured.choice_id);
                if let Some(t) = structured.text {
                    structured_text = Some(t);
                    saw_image_placeholder_only = false;
                } else if structured.is_image_placeholder_only {
                    saw_image_placeholder_only = true;
                }
                if let Some(th) = structured.thought {
                    for line in th.lines() {
                        let clean = line.replace("**", "").replace('*', "").trim().to_string();
                        if clean.len() >= 4 {
                            thought_fragments.insert(clean);
                        }
                    }
                    thought_fragments.insert(th.clone());
                    structured_thought = Some(th);
                }
            }

            let mut candidates = Vec::new();
            collect_text_candidates(&payload, &mut candidates);
            collect_image_urls(&payload, &mut image_urls, &mut image_seen);
            collect_grounding_sources(&payload, &mut grounding_sources);

            let ids = extract_conversation_state(&payload);
            if conversation.conversation_id.is_none() {
                conversation.conversation_id = ids.conversation_id;
            }
            if conversation.response_id.is_none() {
                conversation.response_id = ids.response_id;
            }
            if conversation.choice_id.is_none() {
                conversation.choice_id = choice_id_hint.or(ids.choice_id);
            }

            for value in candidates {
                let score = score_candidate(&value);
                all_candidates.push(CandidateScore { value, score });
            }
        }
    }

    let mut ranked: Vec<CandidateScore> = all_candidates
        .iter()
        .filter(|item| {
            if item.score < 20 {
                return false;
            }
            let trimmed = item.value.trim();
            if trimmed
                .to_ascii_lowercase()
                .starts_with("creating your image")
            {
                return false;
            }
            let stripped = trimmed.replace("**", "").replace('*', "");
            let stripped_trimmed = stripped.trim();
            if thought_fragments.contains(trimmed) || thought_fragments.contains(stripped_trimmed) {
                return false;
            }
            if let Some(ref th) = structured_thought
                && th.contains(trimmed)
            {
                return false;
            }
            if looks_like_standalone_location(stripped_trimmed)
                || is_standalone_geo_noise_block(trimmed)
            {
                return false;
            }
            !NOISE_PHRASES.iter().any(|p| item.value.contains(p))
        })
        .cloned()
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.value.len().cmp(&a.value.len()))
    });

    let mut unique = Vec::new();
    let mut seen_vals = HashSet::new();
    for item in ranked {
        if seen_vals.insert(item.value.clone()) {
            unique.push(item);
        }
    }

    let without_trace: Vec<CandidateScore> = unique
        .iter()
        .filter(|c| !looks_like_thought_trace(&c.value))
        .cloned()
        .collect();
    let ordered = if !without_trace.is_empty() {
        without_trace
    } else {
        unique
    };

    let final_candidates = if let Some(ref st) = structured_text {
        let mut out = vec![CandidateScore {
            value: st.clone(),
            score: 1000,
        }];
        out.extend(ordered.into_iter().filter(|c| &c.value != st));
        out
    } else {
        ordered
    };

    let thought = structured_thought.or_else(|| {
        all_candidates
            .iter()
            .find(|c| looks_like_thought_trace(&c.value))
            .map(|c| c.value.clone())
    });

    let resolved_text = if let Some(st) = structured_text {
        Some(st)
    } else if saw_structured_choice && (saw_image_placeholder_only || thought.is_some()) {
        None
    } else {
        final_candidates.first().map(|c| c.value.clone())
    };

    ExtractedPayload {
        text: resolved_text,
        thought,
        image_urls: sort_stable_google_image_urls(&image_urls),
        sources: grounding_sources.into_values().collect(),
        candidates: final_candidates,
        conversation,
    }
}
