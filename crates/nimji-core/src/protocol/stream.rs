use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

/// Splits Gemini's length-prefixed `)]}'` streaming response body into parsed JSON chunks
/// (preserving unparseable fragments as `Value::String`).
pub fn parse_stream_chunks(raw: &str) -> Vec<Value> {
    static PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    static MARKER_RE: OnceLock<Regex> = OnceLock::new();

    let prefix_re = PREFIX_RE.get_or_init(|| Regex::new(r"^\)\]\}'\s*").expect("valid prefix re"));
    let marker_re = MARKER_RE.get_or_init(|| Regex::new(r"\n?\d+\n").expect("valid marker re"));

    let normalized = prefix_re.replace(raw, "");
    let matches: Vec<(usize, usize)> = marker_re
        .find_iter(&normalized)
        .map(|m| (m.start(), m.end()))
        .collect();

    let mut results = Vec::with_capacity(matches.len());
    for i in 0..matches.len() {
        let chunk_start = matches[i].1;
        let chunk_end = matches.get(i + 1).map(|m| m.0).unwrap_or(normalized.len());
        let chunk = normalized[chunk_start..chunk_end].trim_end();
        if chunk.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(chunk) {
            Ok(parsed) => results.push(parsed),
            Err(_) => results.push(Value::String(chunk.to_string())),
        }
    }

    results
}
