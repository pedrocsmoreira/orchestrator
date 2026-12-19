pub mod config_store;
pub mod db;
pub mod env_detect;
pub mod state_store;
pub mod updater;

pub use config_store::ConfigStore;
pub use db::Database;
pub use orchestrator_updater::InstallTarget;
pub use state_store::{StateStore, WorkspaceState};
pub use updater::UpdateManager;

use async_trait::async_trait;
use orchestrator_acp::{AcpEvent, AcpSessionHandle};
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AgentStatus, AppConfig, ChatMessage, CreateSessionRequest,
    DetectedEnvironment, DiffBundle, HarnessConfig, HarnessTestResult, HostClient, HostId,
    HostInfo, PendingPermission, PermissionMode, ProjectId, ProjectSummary, ProtocolError,
    SessionConfigCategory, SessionEvent, SessionSelectOption, TerminalId, TerminalSummary,
    TurnCheckpoint, UpdateInfo, UpdateStatus,
};
use orchestrator_pty::{PtyEvent, PtySession};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;

struct InFlightTurn {
    turn_number: usize,
    prompt_summary: String,
    pre_tree: String,
}

struct ActiveAcpSession {
    handle: Arc<AcpSessionHandle>,
    active_message_id: Arc<Mutex<Option<Uuid>>>,
    active_turn: Arc<Mutex<Option<InFlightTurn>>>,
}

struct ActiveTerminal {
    summary: TerminalSummary,
    pty: Arc<PtySession>,
}

struct StoredPermission {
    request: PendingPermission,
    reply_tx: Option<oneshot::Sender<Option<String>>>,
}

/// Unified local host runtime embedded in both `orchestrator-app` and (in Phase 2)
/// `orchestrator-daemon`.
pub struct LocalHost {
    info: HostInfo,
    runtime: Option<tokio::runtime::Runtime>,
    config_store: ConfigStore,
    db: Arc<Database>,
    config: RwLock<AppConfig>,
    projects: Arc<RwLock<Vec<ProjectSummary>>>,
    sessions: Arc<RwLock<Vec<AgentSessionSummary>>>,
    turns: Arc<RwLock<HashMap<AgentSessionId, Vec<TurnCheckpoint>>>>,
    messages: Arc<RwLock<HashMap<AgentSessionId, Vec<ChatMessage>>>>,
    config_options: Arc<RwLock<HashMap<AgentSessionId, Vec<SessionSelectOption>>>>,
    pending_permissions: Arc<Mutex<HashMap<Uuid, StoredPermission>>>,
    active_acp: Arc<Mutex<HashMap<AgentSessionId, ActiveAcpSession>>>,
    terminals: Arc<Mutex<HashMap<TerminalId, ActiveTerminal>>>,
    events_tx: broadcast::Sender<SessionEvent>,
    updater: Arc<UpdateManager>,
}

impl Drop for LocalHost {
    fn drop(&mut self) {
        self.shutdown_active_processes();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

impl LocalHost {
    pub fn new() -> Self {
        Self::with_config_path(ConfigStore::default_path())
    }

    pub fn with_config_path(config_path: PathBuf) -> Self {
        let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
        let db_path = base_dir.join("orchestrator.db");
        let legacy_state_path = base_dir.join("state.json");

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("orchestrator-host")
            .build()
            .expect("failed to build LocalHost Tokio runtime");

        let config_store = ConfigStore::new(config_path);
        let loaded_config = config_store.load_or_init().unwrap_or_default();

        let db = Arc::new(Database::open(&db_path).expect("failed to initialize SQLite database"));

        // Seamless one-time migration from legacy state.json if SQLite is brand new.
        if db.is_empty() && legacy_state_path.exists() {
            let legacy_store = StateStore::new(legacy_state_path);
            let legacy = legacy_store.load_or_default();
            if !legacy.projects.is_empty() || !legacy.sessions.is_empty() {
                let _ = db.import_legacy_state(legacy);
            }
        }

        let mut loaded = db.load_all().unwrap_or_default();

        // Reconcile persisted sessions against on-disk Git worktrees on startup.
        for session in &mut loaded.sessions {
            if !session.worktree_path.exists() {
                session.worktree_missing = true;
                session.status = AgentStatus::Error;
                session.is_dirty = false;
                session.changed_files = 0;
            } else {
                session.worktree_missing = false;
                session.status = AgentStatus::Idle;
                if let Ok(status) = orchestrator_git::worktree_status(&session.worktree_path) {
                    session.is_dirty = status.is_dirty;
                    session.changed_files = status.changed_files;
                }
            }

            let msg_list = loaded.messages.entry(session.id).or_default();
            if msg_list.is_empty() {
                msg_list.push(Self::welcome_message_for(session));
            }
            if session.worktree_missing {
                let already_warned = msg_list
                    .last()
                    .is_some_and(|m| m.text.contains("Worktree directory is missing on disk"));
                if !already_warned {
                    msg_list.push(ChatMessage::error(format!(
                        "Worktree directory is missing on disk: `{}`. It may have been deleted outside Orchestrator—you can remove this session from the sidebar.",
                        session.worktree_path.display()
                    )));
                }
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

        let (events_tx, _) = broadcast::channel(2048);
        let updater = Arc::new(
            UpdateManager::new().expect("failed to initialize LocalHost UpdateManager"),
        );

        Self {
            info,
            runtime: Some(runtime),
            config_store,
            db,
            config: RwLock::new(loaded_config),
            projects: Arc::new(RwLock::new(loaded.projects)),
            sessions: Arc::new(RwLock::new(loaded.sessions)),
            turns: Arc::new(RwLock::new(loaded.turns)),
            messages: Arc::new(RwLock::new(loaded.messages)),
            config_options: Arc::new(RwLock::new(HashMap::new())),
            pending_permissions: Arc::new(Mutex::new(HashMap::new())),
            active_acp: Arc::new(Mutex::new(HashMap::new())),
            terminals: Arc::new(Mutex::new(HashMap::new())),
            events_tx,
            updater,
        }
    }

    /// Gracefully shuts down all live ACP subprocesses and embedded terminal PTYs.
    pub fn shutdown_active_processes(&self) {
        if let Ok(mut guard) = self.active_acp.lock() {
            for (_, active) in guard.drain() {
                active.handle.shutdown();
            }
        }
        if let Ok(mut guard) = self.terminals.lock() {
            for (_, active) in guard.drain() {
                active.pty.kill();
            }
        }
    }

    /// Returns `true` if any agent session is currently running a turn or waiting for permission approval.
    pub fn has_active_agents(&self) -> bool {
        self.sessions_snapshot().iter().any(|s| {
            matches!(
                s.status,
                AgentStatus::Running | AgentStatus::AwaitingPermission
            )
        })
    }

    pub fn update_status_snapshot(&self) -> UpdateStatus {
        self.updater.status_snapshot()
    }

    pub fn update_install_target(&self) -> InstallTarget {
        self.updater.install_target().clone()
    }

    /// Subscribes to live `UpdateStatus` changes bridged onto an `async_channel`
    /// for zero-polling consumption by GPUI views.
    pub fn subscribe_update_status(&self) -> async_channel::Receiver<UpdateStatus> {
        let mut rx = self.updater.subscribe();
        let (tx, out_rx) = async_channel::unbounded();
        self.rt().spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(status) => {
                        if tx.send(status).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        out_rx
    }

    pub fn check_for_updates_async(
        &self,
        silent_on_error: bool,
    ) -> async_channel::Receiver<Result<UpdateStatus, ProtocolError>> {
        let (tx, rx) = async_channel::bounded(1);
        let updater = Arc::clone(&self.updater);
        self.rt().spawn(async move {
            let res = updater.check_for_updates(silent_on_error).await;
            let _ = tx.send(res).await;
        });
        rx
    }

    pub fn download_update_async(
        &self,
        update: UpdateInfo,
    ) -> async_channel::Receiver<Result<UpdateStatus, ProtocolError>> {
        let (tx, rx) = async_channel::bounded(1);
        let updater = Arc::clone(&self.updater);
        self.rt().spawn(async move {
            let res = updater.download_update(update).await;
            let _ = tx.send(res).await;
        });
        rx
    }

    /// Validates the staged update and install target, shuts down active ACP/PTY
    /// child processes, and spawns the detached macOS atomic `.app` swap-and-relaunch helper.
    pub fn apply_staged_update_sync(&self) -> Result<(), ProtocolError> {
        // Verify readiness and target writability BEFORE terminating live child processes.
        let _ = self.updater.ready_swap_paths()?;
        self.shutdown_active_processes();
        self.updater.spawn_staged_swap(true)
    }

    pub fn open_fallback_download_sync(&self, url: &str) -> Result<(), ProtocolError> {
        self.updater.open_fallback_download(url)
    }

    fn welcome_message_for(session: &AgentSessionSummary) -> ChatMessage {
        ChatMessage::system(format!(
            "Worktree ready at `{}` on branch `{}` (base: `{}`, harness: {}). Send a prompt below to start an ACP session.",
            session.worktree_path.display(),
            session.branch,
            session.base_branch,
            session.harness_name
        ))
    }

    fn rt(&self) -> &tokio::runtime::Runtime {
        self.runtime
            .as_ref()
            .expect("LocalHost runtime is active until Drop")
    }

    pub fn info(&self) -> &HostInfo {
        &self.info
    }

    pub fn detect_environment_sync(&self) -> DetectedEnvironment {
        env_detect::detect_environment()
    }

    /// Runs a live ACP v1 `initialize` handshake for `harness` on the host's
    /// Tokio runtime and sends the result over an `async_channel` so GPUI views
    /// can await it asynchronously without blocking the UI thread.
    pub fn test_harness_async(
        &self,
        harness: HarnessConfig,
    ) -> async_channel::Receiver<HarnessTestResult> {
        let (tx, rx) = async_channel::bounded(1);
        self.rt().spawn(async move {
            let result = orchestrator_acp::test_harness_connection(&harness).await;
            let _ = tx.send(result).await;
        });
        rx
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

    pub fn messages_snapshot(&self, session_id: AgentSessionId) -> Vec<ChatMessage> {
        self.messages
            .read()
            .ok()
            .and_then(|guard| guard.get(&session_id).cloned())
            .unwrap_or_default()
    }

    pub fn turns_snapshot(&self, session_id: AgentSessionId) -> Vec<TurnCheckpoint> {
        self.turns
            .read()
            .ok()
            .and_then(|guard| guard.get(&session_id).cloned())
            .unwrap_or_default()
    }

    pub fn config_options_snapshot(
        &self,
        session_id: AgentSessionId,
    ) -> Vec<SessionSelectOption> {
        self.config_options
            .read()
            .ok()
            .and_then(|guard| guard.get(&session_id).cloned())
            .unwrap_or_default()
    }

    /// Ensures the ACP subprocess for `session_id` is connected so advertised models
    /// and config options populate immediately without waiting for the first prompt.
    pub fn connect_session_sync(&self, session_id: AgentSessionId) -> Result<(), ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Ok(());
        }

        let config = self.config_snapshot();
        let harness = config
            .harnesses
            .iter()
            .find(|h| h.id == session.harness_id)
            .or_else(|| config.default_harness())
            .cloned()
            .ok_or_else(|| {
                ProtocolError::InvalidConfig("no ACP harness configured".to_string())
            })?;

        let _ = self.ensure_acp_session(&session, &harness)?;
        Ok(())
    }

    /// Updates a standard ACP `SessionConfigOption` (such as Model or Thought Level)
    /// for `session_id`, connecting the ACP session first if needed.
    pub fn set_session_config_option_sync(
        &self,
        session_id: AgentSessionId,
        config_id: String,
        value: String,
    ) -> Result<Vec<SessionSelectOption>, ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        let config = self.config_snapshot();
        let harness = config
            .harnesses
            .iter()
            .find(|h| h.id == session.harness_id)
            .or_else(|| config.default_harness())
            .cloned()
            .ok_or_else(|| {
                ProtocolError::InvalidConfig("no ACP harness configured".to_string())
            })?;

        let (handle, _, _) = self.ensure_acp_session(&session, &harness)?;

        // Optimistically update local snapshot and persist model/effort immediately so the UI
        // responds instantaneously while the ACP round-trip confirms.
        let mut updated_options = self.config_options_snapshot(session_id);
        let mut selected_model: Option<(String, String)> = None;
        let mut selected_effort: Option<(String, String)> = None;
        for opt in &mut updated_options {
            if opt.id == config_id {
                opt.current_value = value.clone();
                if opt.category == SessionConfigCategory::Model {
                    selected_model = Some((value.clone(), opt.current_choice_name().to_string()));
                } else if opt.category == SessionConfigCategory::ThoughtLevel {
                    selected_effort = Some((value.clone(), opt.current_choice_name().to_string()));
                }
            }
        }
        if let Ok(mut guard) = self.config_options.write() {
            guard.insert(session_id, updated_options.clone());
        }
        if let Some((mid, mname)) = selected_model {
            if let Ok(mut guard) = self.sessions.write()
                && let Some(s) = guard.iter_mut().find(|s| s.id == session_id)
            {
                s.model_id = Some(mid.clone());
                s.model_name = Some(mname.clone());
            }
            let _ = self
                .db
                .update_session_model(session_id, Some(&mid), Some(&mname));
        }
        if let Some((eid, ename)) = selected_effort {
            if let Ok(mut guard) = self.sessions.write()
                && let Some(s) = guard.iter_mut().find(|s| s.id == session_id)
            {
                s.effort_id = Some(eid.clone());
                s.effort_name = Some(ename.clone());
            }
            let _ = self
                .db
                .update_session_effort(session_id, Some(&eid), Some(&ename));
        }

        handle
            .set_config_option(config_id, value)
            .map_err(|err| ProtocolError::Acp(err.to_string()))?;

        Ok(updated_options)
    }

    pub fn get_turn_diff_sync(
        &self,
        session_id: AgentSessionId,
        turn_number: usize,
    ) -> Result<DiffBundle, ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        let checkpoint = self
            .turns_snapshot(session_id)
            .into_iter()
            .find(|t| t.turn_number == turn_number);

        let Some(cp) = checkpoint else {
            return Ok(DiffBundle::default());
        };

        orchestrator_git::diff_trees(&session.worktree_path, &cp.pre_tree, &cp.post_tree)
            .map_err(|err| ProtocolError::Git(err.to_string()))
    }

    pub fn get_branch_diff_sync(
        &self,
        session_id: AgentSessionId,
    ) -> Result<DiffBundle, ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        orchestrator_git::branch_diff(&session.worktree_path, &session.base_branch)
            .map_err(|err| ProtocolError::Git(err.to_string()))
    }

    pub fn revert_file_sync(
        &self,
        session_id: AgentSessionId,
        file_path: String,
    ) -> Result<(), ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        orchestrator_git::revert_file(&session.worktree_path, &file_path)
            .map_err(|err| ProtocolError::Git(err.to_string()))?;

        Self::refresh_single_worktree_status(
            &self.sessions,
            &self.events_tx,
            session_id,
            &session.worktree_path,
        );
        let _ = self.events_tx.send(SessionEvent::DiffUpdated { session_id });
        Ok(())
    }

    pub fn commit_changes_sync(
        &self,
        session_id: AgentSessionId,
        message: String,
    ) -> Result<String, ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        let sha = orchestrator_git::commit_all(&session.worktree_path, &message)
            .map_err(|err| ProtocolError::Git(err.to_string()))?;

        Self::refresh_single_worktree_status(
            &self.sessions,
            &self.events_tx,
            session_id,
            &session.worktree_path,
        );
        let _ = self.events_tx.send(SessionEvent::DiffUpdated { session_id });
        Ok(sha)
    }

    pub fn push_branch_sync(&self, session_id: AgentSessionId) -> Result<String, ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        orchestrator_git::push_branch(&session.worktree_path, &session.branch)
            .map_err(|err| ProtocolError::Git(err.to_string()))
    }

    pub fn create_terminal_sync(
        &self,
        session_id: AgentSessionId,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSummary, ProtocolError> {
        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        let config = self.config_snapshot();
        let shell = orchestrator_pty::resolve_default_shell(
            config.external_tools.shell_override.as_deref(),
        );
        let shell_name = Path::new(&shell)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("shell")
            .to_string();

        let existing_count = self
            .terminals
            .lock()
            .map(|g| {
                g.values()
                    .filter(|t| t.summary.session_id == session_id)
                    .count()
            })
            .unwrap_or(0);

        let terminal_id = TerminalId::new();
        let title = format!("{shell_name} ({})", existing_count + 1);
        let (pty_tx, mut pty_rx) = mpsc::unbounded_channel::<PtyEvent>();

        let pty = Arc::new(
            PtySession::spawn(shell.clone(), session.worktree_path.clone(), cols, rows, pty_tx)
                .map_err(|err| ProtocolError::Terminal(err.to_string()))?,
        );

        let summary = TerminalSummary {
            id: terminal_id,
            session_id,
            title,
            shell,
            cwd: session.worktree_path,
        };

        if let Ok(mut guard) = self.terminals.lock() {
            guard.insert(
                terminal_id,
                ActiveTerminal {
                    summary: summary.clone(),
                    pty,
                },
            );
        }

        let events_tx = self.events_tx.clone();
        self.rt().spawn(async move {
            while let Some(ev) = pty_rx.recv().await {
                match ev {
                    PtyEvent::Output(data) => {
                        let _ = events_tx.send(SessionEvent::TerminalOutput {
                            session_id,
                            terminal_id,
                            data,
                        });
                    }
                    PtyEvent::Exited(exit_code) => {
                        let _ = events_tx.send(SessionEvent::TerminalExited {
                            session_id,
                            terminal_id,
                            exit_code,
                        });
                        break;
                    }
                }
            }
        });

        Ok(summary)
    }

    pub fn list_terminals_sync(&self, session_id: AgentSessionId) -> Vec<TerminalSummary> {
        self.terminals
            .lock()
            .ok()
            .map(|guard| {
                guard
                    .values()
                    .filter(|t| t.summary.session_id == session_id)
                    .map(|t| t.summary.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn write_terminal_sync(
        &self,
        terminal_id: TerminalId,
        data: &[u8],
    ) -> Result<(), ProtocolError> {
        let pty = self
            .terminals
            .lock()
            .ok()
            .and_then(|g| g.get(&terminal_id).map(|t| t.pty.clone()))
            .ok_or(ProtocolError::TerminalNotFound(terminal_id))?;

        pty.write(data)
            .map_err(|err| ProtocolError::Terminal(err.to_string()))
    }

    pub fn resize_terminal_sync(
        &self,
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), ProtocolError> {
        let pty = self
            .terminals
            .lock()
            .ok()
            .and_then(|g| g.get(&terminal_id).map(|t| t.pty.clone()))
            .ok_or(ProtocolError::TerminalNotFound(terminal_id))?;

        pty.resize(cols, rows)
            .map_err(|err| ProtocolError::Terminal(err.to_string()))
    }

    pub fn close_terminal_sync(&self, terminal_id: TerminalId) -> Result<(), ProtocolError> {
        if let Ok(mut guard) = self.terminals.lock()
            && let Some(active) = guard.remove(&terminal_id)
        {
            active.pty.kill();
        }
        Ok(())
    }

    fn refresh_single_worktree_status(
        sessions: &Arc<RwLock<Vec<AgentSessionSummary>>>,
        events_tx: &broadcast::Sender<SessionEvent>,
        session_id: AgentSessionId,
        worktree_path: &Path,
    ) {
        if let Ok(wt_status) = orchestrator_git::worktree_status(worktree_path) {
            if let Ok(mut guard) = sessions.write()
                && let Some(s) = guard.iter_mut().find(|s| s.id == session_id)
            {
                s.is_dirty = wt_status.is_dirty;
                s.changed_files = wt_status.changed_files;
            }
            let _ = events_tx.send(SessionEvent::SessionUpdated {
                session_id,
                is_dirty: wt_status.is_dirty,
                changed_files: wt_status.changed_files,
            });
        }
    }

    pub fn pending_permissions_snapshot(&self, session_id: AgentSessionId) -> Vec<PendingPermission> {
        self.pending_permissions
            .lock()
            .ok()
            .map(|guard| {
                guard
                    .values()
                    .filter(|p| p.request.session_id == session_id)
                    .map(|p| p.request.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn set_permission_mode_sync(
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

        // Immediately propagate to any live ACP subprocess without restarting it.
        if let Ok(guard) = self.active_acp.lock()
            && let Some(active) = guard.get(&session_id)
        {
            active.handle.set_permission_mode(mode);
        }

        self.db.update_session_permission_mode(session_id, mode)?;
        Ok(())
    }

    pub fn rename_session_sync(
        &self,
        session_id: AgentSessionId,
        new_name: String,
    ) -> Result<AgentSessionSummary, ProtocolError> {
        let trimmed = new_name.trim().to_string();
        if trimmed.is_empty() {
            return Err(ProtocolError::InvalidConfig(
                "Agent session name cannot be empty.".to_string(),
            ));
        }

        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;

        let session = sessions
            .iter_mut()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        session.name = trimmed.clone();
        let updated = session.clone();
        drop(sessions);

        self.db.update_session_name(session_id, &trimmed)?;
        Ok(updated)
    }

    pub fn resolve_permission_sync(
        &self,
        session_id: AgentSessionId,
        request_id: Uuid,
        option_id: Option<String>,
    ) -> Result<(), ProtocolError> {
        let removed = {
            let mut guard = self.pending_permissions.lock().map_err(|_| {
                ProtocolError::Internal("pending_permissions lock poisoned".to_string())
            })?;
            guard.remove(&request_id)
        };

        let Some(mut stored) = removed else {
            return Ok(());
        };

        let (approved, label) = match &option_id {
            Some(chosen) => stored
                .request
                .options
                .iter()
                .find(|opt| &opt.option_id == chosen)
                .map(|opt| (opt.is_allow, opt.label.clone()))
                .unwrap_or((false, chosen.clone())),
            None => (false, "Cancelled".to_string()),
        };

        if let Some(tx) = stored.reply_tx.take() {
            let _ = tx.send(option_id);
        }

        let still_waiting = self
            .pending_permissions
            .lock()
            .map(|guard| guard.values().any(|p| p.request.session_id == session_id))
            .unwrap_or(false);

        if !still_waiting {
            Self::update_session_status(
                &self.sessions,
                &self.events_tx,
                session_id,
                AgentStatus::Running,
            );
        }

        let _ = self.events_tx.send(SessionEvent::PermissionResolved {
            session_id,
            request_id,
            approved,
            label,
        });

        Ok(())
    }

    fn clear_session_permissions(
        pending_permissions: &Arc<Mutex<HashMap<Uuid, StoredPermission>>>,
        events_tx: &broadcast::Sender<SessionEvent>,
        session_id: AgentSessionId,
    ) {
        let removed: Vec<(Uuid, StoredPermission)> = if let Ok(mut guard) =
            pending_permissions.lock()
        {
            let ids: Vec<Uuid> = guard
                .iter()
                .filter(|(_, p)| p.request.session_id == session_id)
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter()
                .filter_map(|id| guard.remove(&id).map(|p| (id, p)))
                .collect()
        } else {
            Vec::new()
        };

        for (request_id, mut stored) in removed {
            if let Some(tx) = stored.reply_tx.take() {
                let _ = tx.send(None);
            }
            let _ = events_tx.send(SessionEvent::PermissionResolved {
                session_id,
                request_id,
                approved: false,
                label: "Cancelled".to_string(),
            });
        }
    }

    /// Returns an `async_channel::Receiver` bridged from the host's Tokio broadcast
    /// stream so UI executors (like GPUI's `gpui_scheduler`) can await live events
    /// with zero polling.
    pub fn subscribe_events(&self) -> async_channel::Receiver<SessionEvent> {
        let mut rx = self.events_tx.subscribe();
        let (tx, out_rx) = async_channel::unbounded();
        self.rt().spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if tx.send(ev).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        out_rx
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
        self.db.insert_project(&project)?;
        projects.push(project.clone());
        drop(projects);

        Ok(project)
    }

    pub fn remove_project_sync(&self, project_id: ProjectId) -> Result<(), ProtocolError> {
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

        self.db.delete_project(project_id)?;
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
            model_id: None,
            model_name: None,
            effort_id: None,
            effort_name: None,
            status: AgentStatus::Idle,
            permission_mode,
            is_dirty: false,
            changed_files: 0,
            worktree_missing: false,
            updated_at: now_epoch_millis(),
        };

        let welcome = Self::welcome_message_for(&session);
        self.db.insert_session(&session)?;
        let _ = self.db.upsert_message(session.id, &welcome);

        if let Ok(mut msgs) = self.messages.write() {
            msgs.insert(session.id, vec![welcome]);
        }

        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;
        sessions.push(session.clone());
        drop(sessions);

        Ok(session)
    }

    pub fn delete_session_sync(
        &self,
        session_id: AgentSessionId,
        delete_branch: bool,
    ) -> Result<(), ProtocolError> {
        // Shut down any live ACP harness subprocess and terminals inside this worktree first.
        Self::clear_session_permissions(&self.pending_permissions, &self.events_tx, session_id);
        if let Ok(mut guard) = self.active_acp.lock()
            && let Some(active) = guard.remove(&session_id)
        {
            active.handle.shutdown();
        }
        if let Ok(mut guard) = self.terminals.lock() {
            let term_ids: Vec<TerminalId> = guard
                .iter()
                .filter(|(_, t)| t.summary.session_id == session_id)
                .map(|(id, _)| *id)
                .collect();
            for tid in term_ids {
                if let Some(active) = guard.remove(&tid) {
                    active.pty.kill();
                }
            }
        }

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
            let _ = orchestrator_git::remove_worktree(
                &project.root_path,
                &session.worktree_path,
                branch_arg,
            );
            orchestrator_git::cleanup_session_checkpoints(
                &project.root_path,
                &session_id.to_string(),
            );
        }

        if let Ok(mut msgs) = self.messages.write() {
            msgs.remove(&session_id);
        }
        if let Ok(mut turns) = self.turns.write() {
            turns.remove(&session_id);
        }
        if let Ok(mut opts) = self.config_options.write() {
            opts.remove(&session_id);
        }

        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;
        sessions.retain(|s| s.id != session_id);
        drop(sessions);

        self.db.delete_session(session_id)?;
        Ok(())
    }

    pub fn refresh_worktree_statuses_sync(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError> {
        let mut sessions = self
            .sessions
            .write()
            .map_err(|_| ProtocolError::Internal("sessions lock poisoned".to_string()))?;

        for session in sessions.iter_mut() {
            if !session.worktree_path.exists() {
                session.worktree_missing = true;
                session.is_dirty = false;
                session.changed_files = 0;
                session.status = AgentStatus::Error;
            } else {
                session.worktree_missing = false;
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
        }
        Ok(sessions.clone())
    }

    /// Sends a user prompt to the agent's ACP harness (lazily spawning the
    /// configured harness subprocess inside the agent's worktree on first turn).
    pub fn send_prompt_sync(
        &self,
        session_id: AgentSessionId,
        prompt: String,
    ) -> Result<(), ProtocolError> {
        let trimmed = prompt.trim().to_string();
        if trimmed.is_empty() {
            return Ok(());
        }

        let session = self
            .sessions_snapshot()
            .into_iter()
            .find(|s| s.id == session_id)
            .ok_or(ProtocolError::SessionNotFound(session_id))?;

        if session.worktree_missing || !session.worktree_path.exists() {
            return Err(ProtocolError::Git(format!(
                "Worktree directory is missing on disk: {}",
                session.worktree_path.display()
            )));
        }

        if matches!(
            session.status,
            AgentStatus::Running | AgentStatus::AwaitingPermission
        ) {
            return Err(ProtocolError::Acp(
                "A turn is already in progress for this agent.".to_string(),
            ));
        }

        let config = self.config_snapshot();
        let harness = config
            .harnesses
            .iter()
            .find(|h| h.id == session.harness_id)
            .or_else(|| config.default_harness())
            .cloned()
            .ok_or_else(|| {
                ProtocolError::InvalidConfig("no ACP harness configured".to_string())
            })?;

        let (handle, active_msg_slot, active_turn_slot) =
            self.ensure_acp_session(&session, &harness)?;

        let next_turn_number = self.turns_snapshot(session_id).len() + 1;
        let pre_ref = format!(
            "refs/orchestrator/checkpoints/{session_id}/turn-{next_turn_number}-pre"
        );
        if let Ok(pre_tree) =
            orchestrator_git::capture_working_tree(&session.worktree_path, Some(&pre_ref))
        {
            let prompt_summary = if trimmed.chars().count() > 48 {
                let short: String = trimmed.chars().take(48).collect();
                format!("{short}…")
            } else {
                trimmed.clone()
            };
            if let Ok(mut slot) = active_turn_slot.lock() {
                *slot = Some(InFlightTurn {
                    turn_number: next_turn_number,
                    prompt_summary,
                    pre_tree,
                });
            }
        }

        let user_msg = ChatMessage::user(trimmed.clone());
        let assistant_msg = ChatMessage::assistant_streaming();
        let assistant_msg_id = assistant_msg.id;

        let _ = self.db.upsert_message(session_id, &user_msg);
        let _ = self.db.upsert_message(session_id, &assistant_msg);

        if let Ok(mut msgs) = self.messages.write() {
            let list = msgs.entry(session_id).or_default();
            list.push(user_msg.clone());
            list.push(assistant_msg.clone());
        }

        if let Ok(mut slot) = active_msg_slot.lock() {
            *slot = Some(assistant_msg_id);
        }

        Self::update_session_status(&self.sessions, &self.events_tx, session_id, AgentStatus::Running);
        let _ = self.events_tx.send(SessionEvent::MessageAdded {
            session_id,
            message: user_msg,
        });
        let _ = self.events_tx.send(SessionEvent::MessageAdded {
            session_id,
            message: assistant_msg,
        });

        handle
            .send_prompt(trimmed)
            .map_err(|err| ProtocolError::Acp(err.to_string()))?;

        Ok(())
    }

    pub fn cancel_turn_sync(&self, session_id: AgentSessionId) -> Result<(), ProtocolError> {
        // Cancel any pending interactive permission prompts first so the agent unblocks.
        Self::clear_session_permissions(&self.pending_permissions, &self.events_tx, session_id);

        let handle = self
            .active_acp
            .lock()
            .ok()
            .and_then(|guard| guard.get(&session_id).map(|a| a.handle.clone()));

        if let Some(handle) = handle {
            handle
                .cancel_turn()
                .map_err(|err| ProtocolError::Acp(err.to_string()))?;
        }
        Ok(())
    }

    fn ensure_acp_session(
        &self,
        session: &AgentSessionSummary,
        harness: &orchestrator_protocol::HarnessConfig,
    ) -> Result<
        (
            Arc<AcpSessionHandle>,
            Arc<Mutex<Option<Uuid>>>,
            Arc<Mutex<Option<InFlightTurn>>>,
        ),
        ProtocolError,
    > {
        let mut guard = self
            .active_acp
            .lock()
            .map_err(|_| ProtocolError::Internal("active_acp lock poisoned".to_string()))?;

        if let Some(existing) = guard.get(&session.id) {
            return Ok((
                existing.handle.clone(),
                existing.active_message_id.clone(),
                existing.active_turn.clone(),
            ));
        }

        let (acp_tx, mut acp_rx) = mpsc::unbounded_channel::<AcpEvent>();
        let handle = {
            let _enter = self.rt().enter();
            Arc::new(
                AcpSessionHandle::spawn(
                    harness,
                    session.worktree_path.clone(),
                    session.permission_mode,
                    session.model_id.clone(),
                    session.effort_id.clone(),
                    acp_tx,
                )
                .map_err(|err| ProtocolError::Acp(err.to_string()))?,
            )
        };

        let active_message_id = Arc::new(Mutex::new(None::<Uuid>));
        let active_turn = Arc::new(Mutex::new(None::<InFlightTurn>));
        guard.insert(
            session.id,
            ActiveAcpSession {
                handle: handle.clone(),
                active_message_id: active_message_id.clone(),
                active_turn: active_turn.clone(),
            },
        );
        drop(guard);

        let session_id = session.id;
        let worktree_path = session.worktree_path.clone();
        let sessions_ref = self.sessions.clone();
        let turns_ref = self.turns.clone();
        let config_options_ref = self.config_options.clone();
        let db_ref = self.db.clone();
        let messages_ref = self.messages.clone();
        let pending_perms_ref = self.pending_permissions.clone();
        let active_acp_ref = self.active_acp.clone();
        let events_tx = self.events_tx.clone();
        let msg_slot = active_message_id.clone();
        let turn_slot = active_turn.clone();

        self.rt().spawn(async move {
            while let Some(ev) = acp_rx.recv().await {
                match ev {
                    AcpEvent::Initialized {
                        acp_session_id,
                        agent_name,
                    } => {
                        let label = agent_name.unwrap_or_else(|| "ACP agent".to_string());
                        let sys_msg = ChatMessage::system(format!(
                            "Connected to {label} (ACP session `{acp_session_id}`)."
                        ));
                        if let Ok(mut msgs) = messages_ref.write() {
                            let list = msgs.entry(session_id).or_default();
                            // Insert before any currently streaming assistant message so ordering stays clean.
                            let insert_pos = list
                                .iter()
                                .rposition(|m| m.role == orchestrator_protocol::ChatMessageRole::System)
                                .map(|idx| idx + 1)
                                .unwrap_or(0);
                            list.insert(insert_pos, sys_msg.clone());
                        }
                        let _ = events_tx.send(SessionEvent::MessageAdded {
                            session_id,
                            message: sys_msg,
                        });
                    }
                    AcpEvent::ConfigOptionsUpdated(options) => {
                        if let Ok(mut guard) = config_options_ref.write() {
                            guard.insert(session_id, options.clone());
                        }
                        let (model_id, model_name) = options
                            .iter()
                            .find(|opt| opt.category == SessionConfigCategory::Model)
                            .map(|opt| {
                                (
                                    Some(opt.current_value.clone()),
                                    Some(opt.current_choice_name().to_string()),
                                )
                            })
                            .unwrap_or((None, None));
                        let (effort_id, effort_name) = options
                            .iter()
                            .find(|opt| opt.category == SessionConfigCategory::ThoughtLevel)
                            .map(|opt| {
                                (
                                    Some(opt.current_value.clone()),
                                    Some(opt.current_choice_name().to_string()),
                                )
                            })
                            .unwrap_or((None, None));

                        if model_id.is_some() || effort_id.is_some() {
                            if let Ok(mut guard) = sessions_ref.write()
                                && let Some(s) = guard.iter_mut().find(|s| s.id == session_id)
                            {
                                if model_id.is_some() {
                                    s.model_id = model_id.clone();
                                    s.model_name = model_name.clone();
                                }
                                if effort_id.is_some() {
                                    s.effort_id = effort_id.clone();
                                    s.effort_name = effort_name.clone();
                                }
                            }
                            if model_id.is_some() {
                                let _ = db_ref.update_session_model(
                                    session_id,
                                    model_id.as_deref(),
                                    model_name.as_deref(),
                                );
                            }
                            if effort_id.is_some() {
                                let _ = db_ref.update_session_effort(
                                    session_id,
                                    effort_id.as_deref(),
                                    effort_name.as_deref(),
                                );
                            }
                        }

                        let _ = events_tx.send(SessionEvent::ConfigOptionsUpdated {
                            session_id,
                            options,
                            model_id,
                            model_name,
                            effort_id,
                            effort_name,
                        });
                    }
                    AcpEvent::TextDelta(delta) => {
                        let Some(msg_id) = msg_slot.lock().ok().and_then(|g| *g) else {
                            continue;
                        };
                        if let Ok(mut msgs) = messages_ref.write()
                            && let Some(list) = msgs.get_mut(&session_id)
                            && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                        {
                            msg.text.push_str(&delta);
                        }
                        let _ = events_tx.send(SessionEvent::AssistantTextDelta {
                            session_id,
                            message_id: msg_id,
                            delta,
                        });
                    }
                    AcpEvent::ThoughtDelta(delta) => {
                        let Some(msg_id) = msg_slot.lock().ok().and_then(|g| *g) else {
                            continue;
                        };
                        if let Ok(mut msgs) = messages_ref.write()
                            && let Some(list) = msgs.get_mut(&session_id)
                            && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                        {
                            msg.thoughts.push_str(&delta);
                        }
                        let _ = events_tx.send(SessionEvent::AssistantThoughtDelta {
                            session_id,
                            message_id: msg_id,
                            delta,
                        });
                    }
                    AcpEvent::ToolCallUpserted(tc) => {
                        let Some(msg_id) = msg_slot.lock().ok().and_then(|g| *g) else {
                            continue;
                        };
                        if let Ok(mut msgs) = messages_ref.write()
                            && let Some(list) = msgs.get_mut(&session_id)
                            && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                        {
                            msg.upsert_tool_call(tc.clone());
                        }
                        let _ = events_tx.send(SessionEvent::ToolCallUpserted {
                            session_id,
                            message_id: msg_id,
                            tool_call: tc,
                        });
                    }
                    AcpEvent::PermissionRequested(perm_req) => {
                        let pending = PendingPermission {
                            request_id: perm_req.request_id,
                            session_id,
                            tool_call_id: perm_req.tool_call_id,
                            title: perm_req.title,
                            kind: perm_req.kind,
                            detail: perm_req.detail,
                            options: perm_req.options,
                        };
                        if let Ok(mut guard) = pending_perms_ref.lock() {
                            guard.insert(
                                pending.request_id,
                                StoredPermission {
                                    request: pending.clone(),
                                    reply_tx: Some(perm_req.reply_tx),
                                },
                            );
                        }
                        Self::update_session_status(
                            &sessions_ref,
                            &events_tx,
                            session_id,
                            AgentStatus::AwaitingPermission,
                        );
                        let _ = events_tx.send(SessionEvent::PermissionRequested {
                            request: pending,
                        });
                    }
                    AcpEvent::PermissionBlocked { title, kind } => {
                        let sys_msg = ChatMessage::system(format!(
                            "Blocked in Plan mode: `{title}` ({kind}) — switch to Edit or Auto to allow changes."
                        ));
                        if let Ok(mut msgs) = messages_ref.write() {
                            msgs.entry(session_id).or_default().push(sys_msg.clone());
                        }
                        let _ = db_ref.upsert_message(session_id, &sys_msg);
                        let _ = events_tx.send(SessionEvent::MessageAdded {
                            session_id,
                            message: sys_msg,
                        });
                        let _ = events_tx.send(SessionEvent::PermissionBlocked {
                            session_id,
                            title,
                            kind,
                        });
                    }
                    AcpEvent::TurnCompleted { stop_reason } => {
                        Self::clear_session_permissions(&pending_perms_ref, &events_tx, session_id);
                        if let Some(msg_id) = msg_slot.lock().ok().and_then(|mut g| g.take()) {
                            let finalized = if let Ok(mut msgs) = messages_ref.write()
                                && let Some(list) = msgs.get_mut(&session_id)
                                && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                            {
                                msg.is_streaming = false;
                                msg.stop_reason = Some(stop_reason.clone());
                                Some(msg.clone())
                            } else {
                                None
                            };
                            if let Some(msg) = finalized {
                                let _ = db_ref.upsert_message(session_id, &msg);
                            }
                            let _ = events_tx.send(SessionEvent::TurnCompleted {
                                session_id,
                                message_id: msg_id,
                                stop_reason,
                            });
                        }
                        Self::update_session_status(
                            &sessions_ref,
                            &events_tx,
                            session_id,
                            AgentStatus::Idle,
                        );
                        Self::refresh_single_worktree_status(
                            &sessions_ref,
                            &events_tx,
                            session_id,
                            &worktree_path,
                        );

                        // Record post-turn Git tree checkpoint for Turn Diff review.
                        if let Some(in_flight) = turn_slot.lock().ok().and_then(|mut g| g.take()) {
                            let post_ref = format!(
                                "refs/orchestrator/checkpoints/{session_id}/turn-{}-post",
                                in_flight.turn_number
                            );
                            if let Ok(post_tree) = orchestrator_git::capture_working_tree(
                                &worktree_path,
                                Some(&post_ref),
                            ) {
                                let checkpoint = TurnCheckpoint {
                                    turn_number: in_flight.turn_number,
                                    prompt_summary: in_flight.prompt_summary,
                                    pre_tree: in_flight.pre_tree,
                                    post_tree,
                                };
                                if let Ok(mut guard) = turns_ref.write() {
                                    guard
                                        .entry(session_id)
                                        .or_default()
                                        .push(checkpoint.clone());
                                }
                                let _ = db_ref.upsert_turn_checkpoint(session_id, &checkpoint);
                                let _ = events_tx.send(SessionEvent::TurnCheckpointRecorded {
                                    session_id,
                                    checkpoint,
                                });
                            }
                        }
                        let _ = events_tx.send(SessionEvent::DiffUpdated { session_id });
                    }
                    AcpEvent::Error(err_msg) => {
                        if let Some(msg_id) = msg_slot.lock().ok().and_then(|mut g| g.take()) {
                            let finalized = if let Ok(mut msgs) = messages_ref.write()
                                && let Some(list) = msgs.get_mut(&session_id)
                                && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                            {
                                msg.is_streaming = false;
                                msg.stop_reason = Some("error".to_string());
                                Some(msg.clone())
                            } else {
                                None
                            };
                            if let Some(msg) = finalized {
                                let _ = db_ref.upsert_message(session_id, &msg);
                            }
                        }
                        let error_chat = ChatMessage::error(err_msg.clone());
                        if let Ok(mut msgs) = messages_ref.write() {
                            msgs.entry(session_id).or_default().push(error_chat.clone());
                        }
                        let _ = db_ref.upsert_message(session_id, &error_chat);
                        let _ = events_tx.send(SessionEvent::MessageAdded {
                            session_id,
                            message: error_chat,
                        });
                        let _ = events_tx.send(SessionEvent::Error {
                            session_id,
                            message: err_msg,
                        });
                        Self::update_session_status(
                            &sessions_ref,
                            &events_tx,
                            session_id,
                            AgentStatus::Error,
                        );
                    }
                    AcpEvent::Disconnected => {
                        Self::clear_session_permissions(&pending_perms_ref, &events_tx, session_id);
                        if let Ok(mut guard) = active_acp_ref.lock() {
                            guard.remove(&session_id);
                        }
                        if let Some(msg_id) = msg_slot.lock().ok().and_then(|mut g| g.take()) {
                            let finalized = if let Ok(mut msgs) = messages_ref.write()
                                && let Some(list) = msgs.get_mut(&session_id)
                                && let Some(msg) = list.iter_mut().find(|m| m.id == msg_id)
                            {
                                msg.is_streaming = false;
                                Some(msg.clone())
                            } else {
                                None
                            };
                            if let Some(msg) = finalized {
                                let _ = db_ref.upsert_message(session_id, &msg);
                            }
                            Self::update_session_status(
                                &sessions_ref,
                                &events_tx,
                                session_id,
                                AgentStatus::Idle,
                            );
                        }
                        break;
                    }
                }
            }
        });

        Ok((handle, active_message_id, active_turn))
    }

    fn update_session_status(
        sessions: &Arc<RwLock<Vec<AgentSessionSummary>>>,
        events_tx: &broadcast::Sender<SessionEvent>,
        session_id: AgentSessionId,
        status: AgentStatus,
    ) {
        if let Ok(mut guard) = sessions.write()
            && let Some(session) = guard.iter_mut().find(|s| s.id == session_id)
        {
            session.status = status;
            session.updated_at = now_epoch_millis();
        }
        let _ = events_tx.send(SessionEvent::StatusChanged { session_id, status });
    }
}

fn now_epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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

    async fn detect_environment(&self) -> Result<DetectedEnvironment, ProtocolError> {
        Ok(self.detect_environment_sync())
    }

    async fn test_harness(&self, harness: HarnessConfig) -> Result<HarnessTestResult, ProtocolError> {
        let rx = self.test_harness_async(harness);
        rx.recv()
            .await
            .map_err(|_| ProtocolError::Acp("ACP connection test task cancelled".to_string()))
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

    async fn rename_session(
        &self,
        session_id: AgentSessionId,
        new_name: String,
    ) -> Result<AgentSessionSummary, ProtocolError> {
        self.rename_session_sync(session_id, new_name)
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
        self.set_permission_mode_sync(session_id, mode)
    }

    async fn connect_session(&self, session_id: AgentSessionId) -> Result<(), ProtocolError> {
        self.connect_session_sync(session_id)
    }

    async fn list_session_config_options(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<SessionSelectOption>, ProtocolError> {
        Ok(self.config_options_snapshot(session_id))
    }

    async fn set_session_config_option(
        &self,
        session_id: AgentSessionId,
        config_id: String,
        value: String,
    ) -> Result<Vec<SessionSelectOption>, ProtocolError> {
        self.set_session_config_option_sync(session_id, config_id, value)
    }

    async fn list_messages(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<ChatMessage>, ProtocolError> {
        Ok(self.messages_snapshot(session_id))
    }

    async fn send_prompt(
        &self,
        session_id: AgentSessionId,
        prompt: String,
    ) -> Result<(), ProtocolError> {
        self.send_prompt_sync(session_id, prompt)
    }

    async fn cancel_turn(&self, session_id: AgentSessionId) -> Result<(), ProtocolError> {
        self.cancel_turn_sync(session_id)
    }

    async fn list_pending_permissions(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<PendingPermission>, ProtocolError> {
        Ok(self.pending_permissions_snapshot(session_id))
    }

    async fn resolve_permission(
        &self,
        session_id: AgentSessionId,
        request_id: Uuid,
        option_id: Option<String>,
    ) -> Result<(), ProtocolError> {
        self.resolve_permission_sync(session_id, request_id, option_id)
    }

    async fn list_turns(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<TurnCheckpoint>, ProtocolError> {
        Ok(self.turns_snapshot(session_id))
    }

    async fn get_turn_diff(
        &self,
        session_id: AgentSessionId,
        turn_number: usize,
    ) -> Result<DiffBundle, ProtocolError> {
        self.get_turn_diff_sync(session_id, turn_number)
    }

    async fn get_branch_diff(
        &self,
        session_id: AgentSessionId,
    ) -> Result<DiffBundle, ProtocolError> {
        self.get_branch_diff_sync(session_id)
    }

    async fn revert_file(
        &self,
        session_id: AgentSessionId,
        file_path: String,
    ) -> Result<(), ProtocolError> {
        self.revert_file_sync(session_id, file_path)
    }

    async fn commit_changes(
        &self,
        session_id: AgentSessionId,
        message: String,
    ) -> Result<String, ProtocolError> {
        self.commit_changes_sync(session_id, message)
    }

    async fn push_branch(&self, session_id: AgentSessionId) -> Result<String, ProtocolError> {
        self.push_branch_sync(session_id)
    }

    async fn create_terminal(
        &self,
        session_id: AgentSessionId,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSummary, ProtocolError> {
        self.create_terminal_sync(session_id, cols, rows)
    }

    async fn list_terminals(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<TerminalSummary>, ProtocolError> {
        Ok(self.list_terminals_sync(session_id))
    }

    async fn write_terminal(
        &self,
        terminal_id: TerminalId,
        data: Vec<u8>,
    ) -> Result<(), ProtocolError> {
        self.write_terminal_sync(terminal_id, &data)
    }

    async fn resize_terminal(
        &self,
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), ProtocolError> {
        self.resize_terminal_sync(terminal_id, cols, rows)
    }

    async fn close_terminal(&self, terminal_id: TerminalId) -> Result<(), ProtocolError> {
        self.close_terminal_sync(terminal_id)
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

        let reloaded = LocalHost::with_config_path(cfg_path.clone());
        assert_eq!(reloaded.list_projects().await.unwrap().len(), 1);
        assert_eq!(reloaded.list_sessions().await.unwrap().len(), 1);

        std::fs::write(s1.worktree_path.join("hello.txt"), "world").unwrap();
        let refreshed = reloaded.refresh_worktree_statuses().await.unwrap();
        assert!(refreshed[0].is_dirty);
        assert_eq!(refreshed[0].changed_files, 1);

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

    #[tokio::test]
    async fn sqlite_persists_messages_checkpoints_and_reconciles_missing_worktrees() {
        use orchestrator_protocol::{ToolCallItem, ToolCallState};

        let root = temp_dir("sqlite-reconcile");
        let cfg_path = root.join("config.toml");
        let repo_dir = root.join("sample-repo");
        let wt_dir = root.join("managed-worktrees");
        init_git_repo(&repo_dir);

        let host = LocalHost::with_config_path(cfg_path.clone());
        let mut cfg = host.get_config().await.unwrap();
        cfg.worktrees.base_dir = wt_dir;
        host.save_config(cfg).await.unwrap();

        let project = host.add_project(repo_dir.clone(), None).await.unwrap();
        let session = host
            .create_session(CreateSessionRequest {
                project_id: project.id,
                name: "persist-test".to_string(),
                base_branch: None,
                harness_id: None,
                permission_mode: Some(PermissionMode::Auto),
            })
            .await
            .unwrap();

        // Persist a rich assistant message (with thoughts + tool call) and turn checkpoint.
        let mut rich_msg = ChatMessage::assistant_streaming();
        rich_msg.text = "Completed refactoring.".to_string();
        rich_msg.thoughts = "Analyzed Cargo.toml first.".to_string();
        rich_msg.tool_calls.push(ToolCallItem {
            id: "tc-99".to_string(),
            title: "Edit src/lib.rs".to_string(),
            kind: "edit".to_string(),
            status: ToolCallState::Completed,
            detail: Some("updated 3 lines".to_string()),
        });
        rich_msg.is_streaming = false;
        rich_msg.stop_reason = Some("end_turn".to_string());
        host.db.upsert_message(session.id, &rich_msg).unwrap();

        let cp = TurnCheckpoint {
            turn_number: 1,
            prompt_summary: "Refactor lib.rs".to_string(),
            pre_tree: "aaa111".to_string(),
            post_tree: "bbb222".to_string(),
        };
        host.db.upsert_turn_checkpoint(session.id, &cp).unwrap();

        // Rename session and persist model choice, then confirm both persist across SQLite reload.
        let renamed = host
            .rename_session(session.id, "Renamed Persistence Agent".to_string())
            .await
            .unwrap();
        assert_eq!(renamed.name, "Renamed Persistence Agent");
        host.db
            .update_session_model(session.id, Some("gemini-2.5-pro"), Some("Gemini 2.5 Pro"))
            .unwrap();
        host.db
            .update_session_effort(session.id, Some("high"), Some("High"))
            .unwrap();
        drop(host);

        // Reload from SQLite and verify messages, renamed title, model, effort, and checkpoints restored cleanly.
        let reloaded = LocalHost::with_config_path(cfg_path.clone());
        let reloaded_sessions = reloaded.list_sessions().await.unwrap();
        assert_eq!(reloaded_sessions[0].name, "Renamed Persistence Agent");
        assert_eq!(
            reloaded_sessions[0].model_id.as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            reloaded_sessions[0].model_name.as_deref(),
            Some("Gemini 2.5 Pro")
        );
        assert_eq!(reloaded_sessions[0].effort_id.as_deref(), Some("high"));
        assert_eq!(reloaded_sessions[0].effort_name.as_deref(), Some("High"));
        let msgs = reloaded.list_messages(session.id).await.unwrap();
        let restored = msgs.iter().find(|m| m.id == rich_msg.id).expect("message restored");
        assert_eq!(restored.text, "Completed refactoring.");
        assert_eq!(restored.thoughts, "Analyzed Cargo.toml first.");
        assert_eq!(restored.tool_calls.len(), 1);
        assert_eq!(restored.tool_calls[0].title, "Edit src/lib.rs");

        let turns = reloaded.list_turns(session.id).await.unwrap();
        assert_eq!(turns, vec![cp]);

        // Externally delete the worktree directory and reload: should flag missing gracefully.
        std::fs::remove_dir_all(&session.worktree_path).unwrap();
        drop(reloaded);

        let reconciled = LocalHost::with_config_path(cfg_path);
        let sessions = reconciled.list_sessions().await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].worktree_missing);
        assert_eq!(sessions[0].status, AgentStatus::Error);

        let _ = std::fs::remove_dir_all(&root);
    }
}
