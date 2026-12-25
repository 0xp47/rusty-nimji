use crate::error::Result;
use crate::types::ConversationState;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::RwLock;

const MAX_SESSION_FILE_BYTES: usize = 64 * 1024;
const MAX_CONVERSATION_FIELD_LEN: usize = 4096;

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
        .take(96)
        .collect();
    if clean.is_empty() {
        "default.json".to_string()
    } else {
        format!("{clean}.json")
    }
}

/// Thread-safe multi-session conversation manager supporting concurrent web users,
/// backed by an in-memory map and optional disk persistence directory.
#[derive(Debug)]
pub struct SessionManager {
    sessions: RwLock<HashMap<String, ConversationState>>,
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

    /// Loads conversation state for `session_id` (memory cache first, then disk if configured).
    pub async fn get(&self, session_id: &str) -> ConversationState {
        if let Some(state) = self.sessions.read().await.get(session_id).cloned() {
            return state;
        }

        if let Some(ref dir) = self.persist_dir {
            let path = dir.join(safe_session_filename(session_id));
            if let Ok(bytes) = tokio::fs::read(&path).await
                && bytes.len() <= MAX_SESSION_FILE_BYTES
                && let Ok(parsed) = serde_json::from_slice::<ConversationState>(&bytes)
            {
                let clean = normalize_state(parsed);
                self.sessions
                    .write()
                    .await
                    .insert(session_id.to_string(), clean.clone());
                return clean;
            }
        }

        ConversationState::default()
    }

    /// Saves updated conversation state for `session_id`.
    pub async fn set(&self, session_id: &str, state: ConversationState) -> Result<()> {
        let clean = normalize_state(state);
        self.sessions
            .write()
            .await
            .insert(session_id.to_string(), clean.clone());

        if let Some(ref dir) = self.persist_dir {
            tokio::fs::create_dir_all(dir).await?;
            let path = dir.join(safe_session_filename(session_id));
            let json = serde_json::to_string_pretty(&clean)?;
            tokio::fs::write(path, json).await?;
        }
        Ok(())
    }

    /// Clears conversation state for `session_id`.
    pub async fn clear(&self, session_id: &str) -> Result<()> {
        self.sessions.write().await.remove(session_id);
        if let Some(ref dir) = self.persist_dir {
            let path = dir.join(safe_session_filename(session_id));
            let _ = tokio::fs::remove_file(path).await;
        }
        Ok(())
    }
}
