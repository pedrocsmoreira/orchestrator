pub mod config_store;

pub use config_store::ConfigStore;

use async_trait::async_trait;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AppConfig, HostClient, HostId, HostInfo, PermissionMode,
    ProjectSummary, ProtocolError,
};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Unified local host runtime embedded in both `orchestrator-app` and (in Phase 2)
/// `orchestrator-daemon`.
pub struct LocalHost {
    info: HostInfo,
    config_store: ConfigStore,
    config: RwLock<AppConfig>,
    projects: RwLock<Vec<ProjectSummary>>,
    sessions: RwLock<Vec<AgentSessionSummary>>,
}

impl LocalHost {
    pub fn new() -> Self {
        Self::with_config_path(ConfigStore::default_path())
    }

    pub fn with_config_path(config_path: PathBuf) -> Self {
        let config_store = ConfigStore::new(config_path);
        let loaded_config = config_store.load_or_init().unwrap_or_default();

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
            config_store,
            config: RwLock::new(loaded_config),
            projects: RwLock::new(Vec::new()),
            sessions: RwLock::new(Vec::new()),
        }
    }

    pub fn info(&self) -> &HostInfo {
        &self.info
    }

    pub fn config_path(&self) -> &Path {
        self.config_store.path()
    }

    pub fn config_snapshot(&self) -> AppConfig {
        self.config
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn save_config_sync(&self, config: AppConfig) -> Result<(), ProtocolError> {
        self.config_store.save(&config)?;
        let mut guard = self
            .config
            .write()
            .map_err(|_| ProtocolError::Internal("config lock poisoned".to_string()))?;
        *guard = config;
        Ok(())
    }

    /// Seeds initial in-memory demo/placeholder projects and sessions (used before
    /// Step 1.3 wires real Git repositories and worktrees).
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

    async fn get_config(&self) -> Result<AppConfig, ProtocolError> {
        self.config
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| ProtocolError::Internal("config lock poisoned".to_string()))
    }

    async fn save_config(&self, config: AppConfig) -> Result<(), ProtocolError> {
        self.save_config_sync(config)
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
    use orchestrator_protocol::{AgentStatus, IdePreset, ProjectId};
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("orchestrator-host-test-{}-{}", std::process::id(), name))
            .join("config.toml")
    }

    #[tokio::test]
    async fn local_host_reports_metadata_and_updates_permission_mode() {
        let cfg_path = temp_path("meta");
        let _ = std::fs::remove_dir_all(cfg_path.parent().unwrap());

        let host = LocalHost::with_config_path(cfg_path.clone());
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

        let _ = std::fs::remove_dir_all(cfg_path.parent().unwrap());
    }

    #[tokio::test]
    async fn local_host_persists_config_updates() {
        let cfg_path = temp_path("persist");
        let _ = std::fs::remove_dir_all(cfg_path.parent().unwrap());

        let host = LocalHost::with_config_path(cfg_path.clone());
        let mut cfg = host.get_config().await.unwrap();
        cfg.external_tools.ide_preset = IdePreset::Cursor;
        host.save_config(cfg.clone()).await.unwrap();

        let host_reloaded = LocalHost::with_config_path(cfg_path.clone());
        assert_eq!(host_reloaded.get_config().await.unwrap(), cfg);

        let _ = std::fs::remove_dir_all(cfg_path.parent().unwrap());
    }

    #[tokio::test]
    async fn set_permission_mode_returns_error_for_unknown_session() {
        let cfg_path = temp_path("unknown");
        let _ = std::fs::remove_dir_all(cfg_path.parent().unwrap());

        let host = LocalHost::with_config_path(cfg_path.clone());
        let err = host
            .set_permission_mode(AgentSessionId::new(), PermissionMode::Auto)
            .await
            .unwrap_err();
        assert!(matches!(err, ProtocolError::SessionNotFound(_)));

        let _ = std::fs::remove_dir_all(cfg_path.parent().unwrap());
    }
}
