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

/// `O(N)` incremental parser for Gemini `StreamGenerate` chunks.
///
/// Buffers raw bytes until newline boundaries so multi-byte UTF-8 sequences split across TCP
/// packets are never corrupted, and parses each completed JSON frame exactly once via
/// `serde_json::from_slice`.
#[derive(Debug, Default)]
pub struct IncrementalStreamParser {
    pending: Vec<u8>,
}

impl IncrementalStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds raw stream bytes and returns only newly completed JSON chunks.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Value> {
        self.pending.extend_from_slice(bytes);
        let mut newly_parsed = Vec::new();
        let mut consumed = 0usize;

        while let Some(rel_nl) = self.pending[consumed..].iter().position(|&b| b == b'\n') {
            let line = self.pending[consumed..consumed + rel_nl].trim_ascii();
            if let Some(val) = try_parse_frame_line(line) {
                newly_parsed.push(val);
            }
            consumed += rel_nl + 1;
        }

        if consumed > 0 {
            self.pending.drain(..consumed);
        }

        newly_parsed
    }

    /// Flushes any trailing unterminated frame at end-of-stream.
    pub fn finish(&mut self) -> Vec<Value> {
        let out = try_parse_frame_line(self.pending.trim_ascii())
            .into_iter()
            .collect();
        self.pending.clear();
        out
    }
}

fn try_parse_frame_line(line: &[u8]) -> Option<Value> {
    if line.is_empty() || line == b")]}'" || line.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if line.starts_with(b"[") || line.starts_with(b"{") {
        serde_json::from_slice::<Value>(line).ok()
    } else {
        None
    }
}
