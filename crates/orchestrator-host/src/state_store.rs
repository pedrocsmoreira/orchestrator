use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, ProjectSummary, ProtocolError, TurnCheckpoint,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Lightweight JSON persistence for registered repositories and active worktree
/// sessions (replaced/extended with full SQLite history in Step 1.8).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceState {
    #[serde(default)]
    pub projects: Vec<ProjectSummary>,
    #[serde(default)]
    pub sessions: Vec<AgentSessionSummary>,
    #[serde(default)]
    pub turns: HashMap<AgentSessionId, Vec<TurnCheckpoint>>,
}

#[derive(Debug, Clone)]
pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load_or_default(&self) -> WorkspaceState {
        if !self.path.exists() {
            return WorkspaceState::default();
        }
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return WorkspaceState::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, state: &WorkspaceState) -> Result<(), ProtocolError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                ProtocolError::Io(format!(
                    "failed to create state directory {}: {err}",
                    parent.display()
                ))
            })?;
        }

        let serialized = serde_json::to_string_pretty(state)
            .map_err(|err| ProtocolError::Internal(format!("failed to serialize state: {err}")))?;

        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serialized).map_err(|err| {
            ProtocolError::Io(format!("failed to write temp state {}: {err}", tmp.display()))
        })?;
        fs::rename(&tmp, &self.path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            ProtocolError::Io(format!(
                "failed to replace state {}: {err}",
                self.path.display()
            ))
        })?;

        Ok(())
    }
}
