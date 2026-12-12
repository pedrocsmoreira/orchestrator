pub mod config_store;
pub mod state_store;

pub use config_store::ConfigStore;
pub use state_store::{StateStore, WorkspaceState};

use async_trait::async_trait;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AgentStatus, AppConfig, CreateSessionRequest, HostClient,
    HostId, HostInfo, PermissionMode, ProjectId, ProjectSummary, ProtocolError,
};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Unified local host runtime embedded in both `orchestrator-app` and (in Phase 2)
/// `orchestrator-daemon`.
pub struct LocalHost {
    info: HostInfo,
    config_store: ConfigStore,
    state_store: StateStore,
    config: RwLock<AppConfig>,
    projects: RwLock<Vec<ProjectSummary>>,
    sessions: RwLock<Vec<AgentSessionSummary>>,
}

impl LocalHost {
    pub fn new() -> Self {
        Self::with_config_path(ConfigStore::default_path())
    }

    pub fn with_config_path(config_path: PathBuf) -> Self {
        let state_path = config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("state.json");

        let config_store = ConfigStore::new(config_path);
        let state_store = StateStore::new(state_path);
        let loaded_config = config_store.load_or_init().unwrap_or_default();
        let mut loaded_state = state_store.load_or_default();

        // Reconcile stored sessions with on-disk worktrees on startup.
        for session in &mut loaded_state.sessions {
            if let Ok(status) = orchestrator_git::worktree_status(&session.worktree_path) {
                session.is_dirty = status.is_dirty;
                session.changed_files = status.changed_files;
            }
        }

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
            state_store,
            config: RwLock::new(loaded_config),
            projects: RwLock::new(loaded_state.projects),
            sessions: RwLock::new(loaded_state.sessions),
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

    pub fn projects_snapshot(&self) -> Vec<ProjectSummary> {
        self.projects
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn sessions_snapshot(&self) -> Vec<AgentSessionSummary> {
        self.sessions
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

    fn persist_state(&self) -> Result<(), ProtocolError> {
        let projects = self.projects_snapshot();
        let sessions = self.sessions_snapshot();
        self.state_store
            .save(&WorkspaceState { projects, sessions })
    }

    pub fn add_project_sync(
        &self,
        path: PathBuf,
        worktree_dir_override: Option<PathBuf>,
    ) -> Result<ProjectSummary, ProtocolError> {
        let info = orchestrator_git::inspect_repo(&path)
            .map_err(|err| ProtocolError::Git(err.to_string()))?;

        let mut projects = self
            .projects
            .write()
            .map_err(|_| ProtocolError::Internal("projects lock poisoned".to_string()))?;

        if projects.iter().any(|p| p.root_path == info.root_path) {
            return Err(ProtocolError::ProjectAlreadyExists(info.root_path));
        }

        let cleaned_override = worktree_dir_override.and_then(|p| {
            let s = p.to_string_lossy().trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(PathBuf::from(s))
            }
        });

        let project = ProjectSummary {
            id: ProjectId::new(),
            name: info.name,
            root_path: info.root_path,
            default_branch: info.default_branch,
            worktree_dir_override: cleaned_override,
        };
        projects.push(project.clone());
        drop(projects);

        self.persist_state()?;
        Ok(project)
    }

    pub fn remove_project_sync(&self, project_id: ProjectId) -> Result<(), ProtocolError> {
        // Remove any associated agent worktrees first so nothing is left orphaned.
        let sessions_to_delete: Vec<AgentSessionId> = self
            .sessions_snapshot()
            .into_iter()
            .filter(|s| s.project_id == project_id)
            .map(|s| s.id)
            .collect();

        for sid in sessions_to_delete {
            let _ = self.delete_session_sync(sid, false);
        }

        let mut projects = self
            .projects
            .write()
            .map_err(|_| ProtocolError::Internal("projects lock poisoned".to_string()))?;
        let before = projects.len();
        projects.retain(|p| p.id != project_id);
        if projects.len() == before {
            return Err(ProtocolError::ProjectNotFound(project_id));
        }
        drop(projects);

        self.persist_state()?;
        Ok(())
    }

    pub fn create_session_sync(
        &self,
        req: CreateSessionRequest,
    ) -> Result<AgentSessionSummary, ProtocolError> {
        let project = self
            .projects_snapshot()
            .into_iter()
            .find(|p| p.id == req.project_id)
            .ok_or(ProtocolError::ProjectNotFound(req.project_id))?;

        let config = self.config_snapshot();
        let base_dir = project
            .worktree_dir_override
            .clone()
            .unwrap_or_else(|| config.worktrees.base_dir.clone());
        let base_branch = req
            .base_branch
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| project.default_branch.clone());

        let harness = req
            .harness_id
            .as_deref()
            .and_then(|id| config.harnesses.iter().find(|h| h.id == id))
            .or_else(|| config.default_harness())
            .cloned()
            .ok_or_else(|| {
                ProtocolError::InvalidConfig("no ACP harness configured".to_string())
            })?;

        let permission_mode = req
            .permission_mode
            .unwrap_or(config.defaults.permission_mode);

        let created = orchestrator_git::create_worktree(
            &project.root_path,
            &project.name,
            &base_dir,
            &config.worktrees.branch_prefix,
            &req.name,
            &base_branch,
        )
        .map_err(|err| ProtocolError::Git(err.to_string()))?;

        let session = AgentSessionSummary {
            id: AgentSessionId::new(),
            project_id: project.id,
            name: created.slug,
            branch: created.branch,
            base_branch,
            worktree_path: created.worktree_path,
            harness_id: harness.id,
            harness_name: harness.name,
            status: AgentStatus::Idle,
            permission_mode,
            is_dirty: false,
            changed_files: 0,
        };

        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;
        sessions.push(session.clone());
        drop(sessions);

        self.persist_state()?;
        Ok(session)
    }

    pub fn delete_session_sync(
        &self,
        session_id: AgentSessionId,
        delete_branch: bool,
    ) -> Result<(), ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        let project = self
            .projects_snapshot()
            .into_iter()
            .find(|p| p.id == session.project_id);

        if let Some(project) = project {
            let branch_arg = delete_branch.then_some(session.branch.as_str());
            orchestrator_git::remove_worktree(
                &project.root_path,
                &session.worktree_path,
                branch_arg,
            )
            .map_err(|err| ProtocolError::Git(err.to_string()))?;
        }

        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;
        sessions.retain(|s| s.id != session_id);
        drop(sessions);

        self.persist_state()?;
        Ok(())
    }

    pub fn refresh_worktree_statuses_sync(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError> {
        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;

        for session in sessions.iter_mut() {
            match orchestrator_git::worktree_status(&session.worktree_path) {
                Ok(status) => {
                    session.is_dirty = status.is_dirty;
                    session.changed_files = status.changed_files;
                }
                Err(_) => {
                    session.is_dirty = false;
                    session.changed_files = 0;
                }
            }
        }
        Ok(sessions.clone())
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

    async fn add_project(
        &self,
        path: PathBuf,
        worktree_dir_override: Option<PathBuf>,
    ) -> Result<ProjectSummary, ProtocolError> {
        self.add_project_sync(path, worktree_dir_override)
    }

    async fn remove_project(&self, project_id: ProjectId) -> Result<(), ProtocolError> {
        self.remove_project_sync(project_id)
    }

    async fn list_sessions(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError> {
        self.sessions
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))
    }

    async fn create_session(
        &self,
        req: CreateSessionRequest,
    ) -> Result<AgentSessionSummary, ProtocolError> {
        self.create_session_sync(req)
    }

    async fn delete_session(
        &self,
        session_id: AgentSessionId,
        delete_branch: bool,
    ) -> Result<(), ProtocolError> {
        self.delete_session_sync(session_id, delete_branch)
    }

    async fn refresh_worktree_statuses(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError> {
        self.refresh_worktree_statuses_sync()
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
        drop(sessions);

        self.persist_state()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestrator_protocol::IdePreset;
    use std::process::Command;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "orchestrator-host-test-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Orchestrator Test"]);
        std::fs::write(dir.join("README.md"), "# Test Repo\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
    }

    #[tokio::test]
    async fn local_host_manages_real_projects_and_worktrees() {
        let root = temp_dir("worktrees");
        let cfg_path = root.join("config.toml");
        let repo_dir = root.join("sample-repo");
        let wt_dir = root.join("managed-worktrees");
        init_git_repo(&repo_dir);

        let host = LocalHost::with_config_path(cfg_path.clone());
        let mut cfg = host.get_config().await.unwrap();
        cfg.worktrees.base_dir = wt_dir.clone();
        host.save_config(cfg).await.unwrap();

        let project = host.add_project(repo_dir.clone(), None).await.unwrap();
        assert_eq!(project.name, "sample-repo");
        assert_eq!(project.default_branch, "main");

        let s1 = host
            .create_session(CreateSessionRequest {
                project_id: project.id,
                name: "Feature Auth".to_string(),
                base_branch: None,
                harness_id: None,
                permission_mode: Some(PermissionMode::Plan),
            })
            .await
            .unwrap();
        assert_eq!(s1.branch, "orchestrator/feature-auth");
        assert!(s1.worktree_path.exists());
        assert_eq!(s1.permission_mode, PermissionMode::Plan);

        // Reloading host restores projects and sessions from state.json.
        let reloaded = LocalHost::with_config_path(cfg_path.clone());
        assert_eq!(reloaded.list_projects().await.unwrap().len(), 1);
        assert_eq!(reloaded.list_sessions().await.unwrap().len(), 1);

        // Dirty file in worktree is detected on refresh.
        std::fs::write(s1.worktree_path.join("hello.txt"), "world").unwrap();
        let refreshed = reloaded.refresh_worktree_statuses().await.unwrap();
        assert!(refreshed[0].is_dirty);
        assert_eq!(refreshed[0].changed_files, 1);

        // Delete session cleans up directory and branch.
        reloaded.delete_session(s1.id, true).await.unwrap();
        assert!(!s1.worktree_path.exists());
        assert!(reloaded.list_sessions().await.unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn local_host_persists_config_updates() {
        let root = temp_dir("persist");
        let cfg_path = root.join("config.toml");

        let host = LocalHost::with_config_path(cfg_path.clone());
        let mut cfg = host.get_config().await.unwrap();
        cfg.external_tools.ide_preset = IdePreset::Cursor;
        host.save_config(cfg.clone()).await.unwrap();

        let host_reloaded = LocalHost::with_config_path(cfg_path.clone());
        assert_eq!(host_reloaded.get_config().await.unwrap(), cfg);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn set_permission_mode_returns_error_for_unknown_session() {
        let root = temp_dir("unknown");
        let cfg_path = root.join("config.toml");

        let host = LocalHost::with_config_path(cfg_path);
        let err = host
            .set_permission_mode(AgentSessionId::new(), PermissionMode::Auto)
            .await
            .unwrap_err();
        assert!(matches!(err, ProtocolError::SessionNotFound(_)));

        let _ = std::fs::remove_dir_all(&root);
    }
}
