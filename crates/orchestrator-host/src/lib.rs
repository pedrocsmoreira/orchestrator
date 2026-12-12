use async_trait::async_trait;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, HostClient, HostId, HostInfo, PermissionMode,
    ProjectSummary, ProtocolError,
};
use std::sync::RwLock;

/// Unified local host runtime embedded in both `orchestrator-app` and (in Phase 2)
/// `orchestrator-daemon`.
///
/// In Step 1.1 this provides the in-process `HostClient` skeleton with host metadata
/// and in-memory session state; subsequent steps add TOML config, Git worktrees,
/// ACP sessions, PTY terminals, and SQLite persistence.
pub struct LocalHost {
    info: HostInfo,
    projects: RwLock<Vec<ProjectSummary>>,
    sessions: RwLock<Vec<AgentSessionSummary>>,
}

impl LocalHost {
    pub fn new() -> Self {
        let default_shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        let info = HostInfo {
            id: HostId::new(),
            name: "Local Machine".to_string(),
            is_local: true,
            os: std::env::consts::OS.to_string(),
            default_shell,
        };

        Self {
            info,
            projects: RwLock::new(Vec::new()),
            sessions: RwLock::new(Vec::new()),
        }
    }

    pub fn info(&self) -> &HostInfo {
        &self.info
    }

    /// Seeds initial in-memory demo/placeholder projects and sessions (used by the
    /// Step 1.1 shell before Step 1.3 wires real Git repositories and worktrees).
    pub fn seed_state(
        &self,
        projects: Vec<ProjectSummary>,
        sessions: Vec<AgentSessionSummary>,
    ) {
        if let Ok(mut guard) = self.projects.write() {
            *guard = projects;
        }
        if let Ok(mut guard) = self.sessions.write() {
            *guard = sessions;
        }
    }
}

impl Default for LocalHost {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl HostClient for LocalHost {
    async fn host_info(&self) -> Result<HostInfo, ProtocolError> {
        Ok(self.info.clone())
    }

    async fn list_projects(&self) -> Result<Vec<ProjectSummary>, ProtocolError> {
        self.projects
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| ProtocolError::Internal("projects lock poisoned".to_string()))
    }

    async fn list_sessions(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError> {
        self.sessions
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))
    }

    async fn set_permission_mode(
        &self,
        session_id: AgentSessionId,
        mode: PermissionMode,
    ) -> Result<(), ProtocolError> {
        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;

        let session = sessions
            .iter_mut()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        session.permission_mode = mode;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestrator_protocol::{AgentStatus, ProjectId};
    use std::path::PathBuf;

    #[tokio::test]
    async fn local_host_reports_metadata_and_updates_permission_mode() {
        let host = LocalHost::new();
        let info = host.host_info().await.expect("host_info should succeed");
        assert!(info.is_local);
        assert!(!info.default_shell.is_empty());

        let project_id = ProjectId::new();
        let session_id = AgentSessionId::new();

        host.seed_state(
            vec![ProjectSummary {
                id: project_id,
                name: "orchestrator".to_string(),
                root_path: PathBuf::from("/tmp/orchestrator"),
                default_branch: "main".to_string(),
            }],
            vec![AgentSessionSummary {
                id: session_id,
                project_id,
                name: "setup-shell".to_string(),
                branch: "orchestrator/setup-shell".to_string(),
                worktree_path: PathBuf::from("/tmp/worktrees/orchestrator/setup-shell"),
                harness_name: "Antigravity CLI".to_string(),
                status: AgentStatus::Idle,
                permission_mode: PermissionMode::Edit,
            }],
        );

        assert_eq!(host.list_projects().await.unwrap().len(), 1);
        host.set_permission_mode(session_id, PermissionMode::Plan)
            .await
            .unwrap();

        let sessions = host.list_sessions().await.unwrap();
        assert_eq!(sessions[0].permission_mode, PermissionMode::Plan);
    }

    #[tokio::test]
    async fn set_permission_mode_returns_error_for_unknown_session() {
        let host = LocalHost::new();
        let err = host
            .set_permission_mode(AgentSessionId::new(), PermissionMode::Auto)
            .await
            .unwrap_err();
        assert!(matches!(err, ProtocolError::SessionNotFound(_)));
    }
}
