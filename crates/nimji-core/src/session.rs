use crate::error::Result;
use crate::types::ConversationState;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;
use uuid::Uuid;

const MAX_SESSION_FILE_BYTES: usize = 512 * 1024;
const MAX_CONVERSATION_FIELD_LEN: usize = 4096;
const MAX_STORED_TURNS: usize = 200;
const MAX_IN_MEMORY_SESSIONS: usize = 1024;

/// One recorded prompt/reply checkpoint inside a session, enabling undo, redo,
/// edit-and-branch, and regeneration against Gemini's exact parent turn handles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTurn {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    /// Conversation handles *before* this turn was sent (parent branch checkpoint).
    #[serde(default)]
    pub parent_conversation: ConversationState,
    /// Conversation handles *after* this turn completed.
    #[serde(default)]
    pub conversation: ConversationState,
    #[serde(default)]
    pub timestamp_ms: u64,
}

/// Complete persisted record for a single `session_id`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    #[serde(default)]
    pub conversation: ConversationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub turns: Vec<SessionTurn>,
    #[serde(default)]
    pub redo_stack: Vec<SessionTurn>,
}

fn sanitize_field(raw: Option<String>) -> Option<String> {
    let s = raw?.trim().to_string();
    if s.is_empty() || s.len() > MAX_CONVERSATION_FIELD_LEN {
        None
    } else {
        Some(s)
    }
}

fn normalize_state(state: ConversationState) -> ConversationState {
    ConversationState {
        conversation_id: sanitize_field(state.conversation_id),
        response_id: sanitize_field(state.response_id),
        choice_id: sanitize_field(state.choice_id),
    }
}

fn normalize_record(mut record: SessionRecord) -> SessionRecord {
    record.conversation = normalize_state(record.conversation);
    record.title = record
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    for t in &mut record.turns {
        t.parent_conversation = normalize_state(std::mem::take(&mut t.parent_conversation));
        t.conversation = normalize_state(std::mem::take(&mut t.conversation));
    }
    for t in &mut record.redo_stack {
        t.parent_conversation = normalize_state(std::mem::take(&mut t.parent_conversation));
        t.conversation = normalize_state(std::mem::take(&mut t.conversation));
    }
    record
}

/// Parses either the current [`SessionRecord`] schema or a legacy flat [`ConversationState`] file.
fn parse_session_bytes(bytes: &[u8]) -> Option<SessionRecord> {
    let val: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let obj = val.as_object()?;
    if obj.contains_key("conversation") || obj.contains_key("turns") || obj.contains_key("title") {
        serde_json::from_value::<SessionRecord>(val)
            .ok()
            .map(normalize_record)
    } else {
        let conv = serde_json::from_value::<ConversationState>(val).ok()?;
        Some(normalize_record(SessionRecord {
            conversation: conv,
            ..Default::default()
        }))
    }
}

fn safe_session_filename(session_id: &str) -> String {
    let clean: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if clean.is_empty() {
        return "default.json".to_string();
    }
    if clean == session_id {
        format!("{clean}.json")
    } else {
        // Append a deterministic hash suffix when characters were sanitized or truncated
        // so distinct session IDs never collide onto the same file on disk.
        let mut hasher = DefaultHasher::new();
        session_id.hash(&mut hasher);
        format!("{clean}-{:016x}.json", hasher.finish())
    }
}

/// Thread-safe multi-session conversation manager supporting concurrent web users,
/// undo/redo checkpoints, turn rewinding, metadata, atomic disk persistence, and bounded RAM.
#[derive(Debug)]
pub struct SessionManager {
    sessions: RwLock<HashMap<String, SessionRecord>>,
    persist_dir: Option<PathBuf>,
}

impl SessionManager {
    /// Creates an in-memory-only session manager.
    pub fn in_memory() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            persist_dir: None,
        }
    }

    /// Creates a session manager that also persists each `session_id` under `dir`.
    pub fn with_directory(dir: impl Into<PathBuf>) -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            persist_dir: Some(dir.into()),
        }
    }

    pub fn persist_dir(&self) -> Option<&Path> {
        self.persist_dir.as_deref()
    }

    /// Returns the number of active sessions tracked in memory or on disk.
    pub async fn count(&self) -> usize {
        let mem_count = self.sessions.read().await.len();
        let Some(ref dir) = self.persist_dir else {
            return mem_count;
        };
        let mut disk_count = 0usize;
        if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                if entry
                    .path()
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                {
                    disk_count += 1;
                }
            }
        }
        mem_count.max(disk_count)
    }

    async fn read_disk_record(&self, session_id: &str) -> Option<SessionRecord> {
        let dir = self.persist_dir.as_ref()?;
        let path = dir.join(safe_session_filename(session_id));
        let bytes = tokio::fs::read(&path).await.ok()?;
        if bytes.len() > MAX_SESSION_FILE_BYTES {
            return None;
        }
        parse_session_bytes(&bytes)
    }

    async fn persist_record(&self, session_id: &str, record: &SessionRecord) -> Result<()> {
        if let Some(ref dir) = self.persist_dir {
            tokio::fs::create_dir_all(dir).await?;
            let final_path = dir.join(safe_session_filename(session_id));
            let tmp_path = dir.join(format!(".tmp-{}.json", Uuid::new_v4().simple()));
            let json = serde_json::to_string_pretty(record)?;
            tokio::fs::write(&tmp_path, json).await?;
            if let Err(err) = tokio::fs::rename(&tmp_path, &final_path).await {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(err.into());
            }
        }
        Ok(())
    }

    fn enforce_memory_cap(map: &mut HashMap<String, SessionRecord>, keep_key: &str) {
        if map.len() <= MAX_IN_MEMORY_SESSIONS {
            return;
        }
        if let Some(evict_key) = map.keys().find(|k| k.as_str() != keep_key).cloned() {
            map.remove(&evict_key);
        }
    }

    /// Executes an atomic read-modify-write update on a session record under the write lock
    /// so concurrent mutations on the same `session_id` never clobber each other.
    async fn mutate_record<F, R>(
        &self,
        session_id: &str,
        f: F,
    ) -> Result<(R, Option<SessionRecord>)>
    where
        F: FnOnce(&mut SessionRecord) -> (R, bool),
    {
        let disk_fallback = if self.sessions.read().await.contains_key(session_id) {
            None
        } else {
            self.read_disk_record(session_id).await
        };

        let (result, to_persist) = {
            let mut guard = self.sessions.write().await;
            let entry = guard
                .entry(session_id.to_string())
                .or_insert_with(|| disk_fallback.unwrap_or_default());
            let (res, changed) = f(entry);
            let snapshot = changed.then(|| entry.clone());
            Self::enforce_memory_cap(&mut guard, session_id);
            (res, snapshot)
        };

        if let Some(ref snap) = to_persist {
            self.persist_record(session_id, snap).await?;
        }
        Ok((result, to_persist))
    }

    /// Loads the full [`SessionRecord`] (active conversation, metadata, turn history & redo stack).
    pub async fn get_record(&self, session_id: &str) -> SessionRecord {
        if let Some(record) = self.sessions.read().await.get(session_id).cloned() {
            return record;
        }

        if let Some(parsed) = self.read_disk_record(session_id).await {
            let mut guard = self.sessions.write().await;
            guard.insert(session_id.to_string(), parsed.clone());
            Self::enforce_memory_cap(&mut guard, session_id);
            return parsed;
        }

        SessionRecord::default()
    }

    /// Loads the active [`ConversationState`] for `session_id`.
    pub async fn get(&self, session_id: &str) -> ConversationState {
        self.get_record(session_id).await.conversation
    }

    /// Saves updated active [`ConversationState`] for `session_id` while preserving turn history.
    pub async fn set(&self, session_id: &str, state: ConversationState) -> Result<()> {
        let normalized = normalize_state(state);
        self.mutate_record(session_id, move |record| {
            record.conversation = normalized;
            ((), true)
        })
        .await?;
        Ok(())
    }

    /// Appends a completed turn checkpoint, advances active conversation handles, and clears redo.
    pub async fn record_turn(
        &self,
        session_id: &str,
        mut turn: SessionTurn,
    ) -> Result<SessionRecord> {
        turn.parent_conversation = normalize_state(turn.parent_conversation);
        turn.conversation = normalize_state(turn.conversation);

        let (record, _) = self
            .mutate_record(session_id, move |record| {
                record.conversation = turn.conversation.clone();
                record.turns.push(turn);
                if record.turns.len() > MAX_STORED_TURNS {
                    let excess = record.turns.len() - MAX_STORED_TURNS;
                    record.turns.drain(..excess);
                }
                record.redo_stack.clear();
                (record.clone(), true)
            })
            .await?;
        Ok(record)
    }

    /// Pops the most recent turn onto `redo_stack` and restores its `parent_conversation` handles.
    pub async fn undo(&self, session_id: &str) -> Result<Option<(SessionTurn, SessionRecord)>> {
        let (out, _) = self
            .mutate_record(session_id, |record| {
                let Some(undone) = record.turns.pop() else {
                    return (None, false);
                };
                record.conversation = undone.parent_conversation.clone();
                record.redo_stack.push(undone.clone());
                (Some((undone, record.clone())), true)
            })
            .await?;
        Ok(out)
    }

    /// Restores the most recently undone turn from `redo_stack`.
    pub async fn redo(&self, session_id: &str) -> Result<Option<(SessionTurn, SessionRecord)>> {
        let (out, _) = self
            .mutate_record(session_id, |record| {
                let Some(restored) = record.redo_stack.pop() else {
                    return (None, false);
                };
                record.conversation = restored.conversation.clone();
                record.turns.push(restored.clone());
                (Some((restored, record.clone())), true)
            })
            .await?;
        Ok(out)
    }

    /// Rewinds the session to just before `turn_index` (for editing/regenerating/deleting from
    /// turn `turn_index`), pushing removed turns onto `redo_stack` so the action remains undoable.
    /// Returns `(changed, record)`.
    pub async fn rewind_to_turn(
        &self,
        session_id: &str,
        turn_index: usize,
        explicit_parent: Option<ConversationState>,
    ) -> Result<(bool, SessionRecord)> {
        let (out, _) = self
            .mutate_record(session_id, move |record| {
                if turn_index < record.turns.len() {
                    let removed: Vec<SessionTurn> = record.turns.drain(turn_index..).collect();
                    let restored_conv = removed
                        .first()
                        .map(|t| t.parent_conversation.clone())
                        .unwrap_or_default();
                    for t in removed.into_iter().rev() {
                        record.redo_stack.push(t);
                    }
                    record.conversation = explicit_parent
                        .map(normalize_state)
                        .unwrap_or(restored_conv);
                    ((true, record.clone()), true)
                } else if let Some(parent) = explicit_parent {
                    let normalized = normalize_state(parent);
                    let changed = record.conversation != normalized;
                    record.conversation = normalized;
                    ((changed, record.clone()), changed)
                } else {
                    ((false, record.clone()), false)
                }
            })
            .await?;
        Ok(out)
    }

    /// Updates local session title and/or pinned metadata.
    pub async fn update_meta(
        &self,
        session_id: &str,
        title: Option<String>,
        pinned: Option<bool>,
    ) -> Result<SessionRecord> {
        let (record, _) = self
            .mutate_record(session_id, move |record| {
                if let Some(t) = title {
                    let trimmed = t.trim().to_string();
                    record.title = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    };
                }
                if let Some(p) = pinned {
                    record.pinned = p;
                }
                (record.clone(), true)
            })
            .await?;
        Ok(record)
    }

    /// Clears conversation state and disk file for `session_id`.
    pub async fn clear(&self, session_id: &str) -> Result<()> {
        self.sessions.write().await.remove(session_id);
        if let Some(ref dir) = self.persist_dir {
            let path = dir.join(safe_session_filename(session_id));
            let _ = tokio::fs::remove_file(path).await;
        }
        Ok(())
    }
}
