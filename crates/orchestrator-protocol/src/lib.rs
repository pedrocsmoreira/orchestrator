pub mod chat;
pub mod config;
pub mod diff;
pub mod env;
pub mod update;

pub use chat::{
    ChatMessage, ChatMessageRole, PendingPermission, PermissionChoice, SessionConfigCategory,
    SessionConfigChoice, SessionEvent, SessionSelectOption, ToolCallItem, ToolCallState,
};
pub use config::{
    AppConfig, DefaultsConfig, ExternalToolsConfig, HarnessConfig, IdePreset, TerminalPreset,
    ThemeMode, UpdatesConfig, WorktreeConfig,
};
pub use diff::{
    DiffBundle, DiffFile, DiffHunk, DiffLine, DiffLineKind, FileChangeStatus, TurnCheckpoint,
};
pub use env::{DetectedEnvironment, DetectedHarness, DetectedTool, HarnessTestResult};
pub use update::{
    APP_VERSION, CURRENT_PLATFORM, IS_DEV_BUILD, PlatformAsset, UpdateInfo, UpdateManifest,
    UpdateStatus, display_version,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use thiserror::Error;
use uuid::Uuid;

macro_rules! define_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

define_id!(HostId);
define_id!(ProjectId);
define_id!(AgentSessionId);
define_id!(TerminalId);

/// Execution permission policy applied to ACP `session/request_permission` requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Read-only mode: mutating edits/commands are automatically rejected.
    Plan,
    /// Supervised mode: prompts the user to allow or reject each permission request.
    #[default]
    Edit,
    /// Autonomous mode: automatically approves permission requests.
    Auto,
}

impl PermissionMode {
    pub const ALL: [PermissionMode; 3] = [
        PermissionMode::Plan,
        PermissionMode::Edit,
        PermissionMode::Auto,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::Plan => "Plan",
            PermissionMode::Edit => "Edit",
            PermissionMode::Auto => "Auto",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PermissionMode::Plan => "Read-only — blocks file edits",
            PermissionMode::Edit => "Asks permission before edits",
            PermissionMode::Auto => "Auto-accepts all actions",
        }
    }
}

/// Live lifecycle status for an agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    #[default]
    Idle,
    Running,
    AwaitingPermission,
    Error,
}

impl AgentStatus {
    pub fn label(self) -> &'static str {
        match self {
            AgentStatus::Idle => "Idle",
            AgentStatus::Running => "Running",
            AgentStatus::AwaitingPermission => "Needs Approval",
            AgentStatus::Error => "Error",
        }
    }
}

/// Basic metadata describing an Orchestrator host (local in-process or remote over tunnel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    pub id: HostId,
    pub name: String,
    pub is_local: bool,
    pub os: String,
    pub default_shell: String,
}

/// Registered Git repository managed by a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub name: String,
    pub root_path: PathBuf,
    pub default_branch: String,
    #[serde(default)]
    pub worktree_dir_override: Option<PathBuf>,
}

/// Summary of an individual agent session running in an isolated Git worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionSummary {
    pub id: AgentSessionId,
    pub project_id: ProjectId,
    pub name: String,
    pub branch: String,
    #[serde(default)]
    pub base_branch: String,
    pub worktree_path: PathBuf,
    #[serde(default)]
    pub harness_id: String,
    pub harness_name: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub effort_id: Option<String>,
    #[serde(default)]
    pub effort_name: Option<String>,
    pub status: AgentStatus,
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub is_dirty: bool,
    #[serde(default)]
    pub changed_files: usize,
    #[serde(default)]
    pub worktree_missing: bool,
    /// Unix epoch milliseconds of the most recent activity in this thread.
    #[serde(default)]
    pub updated_at: u64,
}

/// Parameters for creating a new isolated agent session + Git worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub project_id: ProjectId,
    pub name: String,
    pub base_branch: Option<String>,
    pub harness_id: Option<String>,
    pub permission_mode: Option<PermissionMode>,
}

/// Metadata for a live embedded terminal PTY scoped to an agent worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSummary {
    pub id: TerminalId,
    pub session_id: AgentSessionId,
    pub title: String,
    pub shell: String,
    pub cwd: PathBuf,
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("session not found: {0}")]
    SessionNotFound(AgentSessionId),

    #[error("project not found: {0}")]
    ProjectNotFound(ProjectId),

    #[error("terminal not found: {0}")]
    TerminalNotFound(TerminalId),

    #[error("project is already registered: {0}")]
    ProjectAlreadyExists(PathBuf),

    #[error("git error: {0}")]
    Git(String),

    #[error("ACP harness error: {0}")]
    Acp(String),

    #[error("terminal error: {0}")]
    Terminal(String),

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("transport error: {0}")]
    Transport(String),

    #[error("internal host error: {0}")]
    Internal(String),
}

/// Unified client interface implemented both by the local in-process host
/// and (in Phase 2) by the remote WebSocket host client.
#[async_trait]
pub trait HostClient: Send + Sync {
    async fn host_info(&self) -> Result<HostInfo, ProtocolError>;
    async fn detect_environment(&self) -> Result<DetectedEnvironment, ProtocolError>;
    async fn test_harness(&self, harness: HarnessConfig) -> Result<HarnessTestResult, ProtocolError>;
    async fn get_config(&self) -> Result<AppConfig, ProtocolError>;
    async fn save_config(&self, config: AppConfig) -> Result<(), ProtocolError>;
    async fn list_projects(&self) -> Result<Vec<ProjectSummary>, ProtocolError>;
    async fn add_project(
        &self,
        path: PathBuf,
        worktree_dir_override: Option<PathBuf>,
    ) -> Result<ProjectSummary, ProtocolError>;
    async fn remove_project(&self, project_id: ProjectId) -> Result<(), ProtocolError>;
    async fn list_sessions(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError>;
    async fn create_session(
        &self,
        req: CreateSessionRequest,
    ) -> Result<AgentSessionSummary, ProtocolError>;
    async fn rename_session(
        &self,
        session_id: AgentSessionId,
        new_name: String,
    ) -> Result<AgentSessionSummary, ProtocolError>;
    async fn delete_session(
        &self,
        session_id: AgentSessionId,
        delete_branch: bool,
    ) -> Result<(), ProtocolError>;
    async fn refresh_worktree_statuses(&self) -> Result<Vec<AgentSessionSummary>, ProtocolError>;
    async fn set_permission_mode(
        &self,
        session_id: AgentSessionId,
        mode: PermissionMode,
    ) -> Result<(), ProtocolError>;
    async fn connect_session(&self, session_id: AgentSessionId) -> Result<(), ProtocolError>;
    async fn list_session_config_options(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<SessionSelectOption>, ProtocolError>;
    async fn set_session_config_option(
        &self,
        session_id: AgentSessionId,
        config_id: String,
        value: String,
    ) -> Result<Vec<SessionSelectOption>, ProtocolError>;
    async fn list_messages(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<ChatMessage>, ProtocolError>;
    async fn send_prompt(
        &self,
        session_id: AgentSessionId,
        prompt: String,
    ) -> Result<(), ProtocolError>;
    async fn cancel_turn(&self, session_id: AgentSessionId) -> Result<(), ProtocolError>;
    async fn list_pending_permissions(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<PendingPermission>, ProtocolError>;
    async fn resolve_permission(
        &self,
        session_id: AgentSessionId,
        request_id: Uuid,
        option_id: Option<String>,
    ) -> Result<(), ProtocolError>;
    async fn list_turns(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<TurnCheckpoint>, ProtocolError>;
    async fn get_turn_diff(
        &self,
        session_id: AgentSessionId,
        turn_number: usize,
    ) -> Result<DiffBundle, ProtocolError>;
    async fn get_branch_diff(
        &self,
        session_id: AgentSessionId,
    ) -> Result<DiffBundle, ProtocolError>;
    async fn revert_file(
        &self,
        session_id: AgentSessionId,
        file_path: String,
    ) -> Result<(), ProtocolError>;
    async fn commit_changes(
        &self,
        session_id: AgentSessionId,
        message: String,
    ) -> Result<String, ProtocolError>;
    async fn push_branch(&self, session_id: AgentSessionId) -> Result<String, ProtocolError>;
    async fn create_terminal(
        &self,
        session_id: AgentSessionId,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalSummary, ProtocolError>;
    async fn list_terminals(
        &self,
        session_id: AgentSessionId,
    ) -> Result<Vec<TerminalSummary>, ProtocolError>;
    async fn write_terminal(
        &self,
        terminal_id: TerminalId,
        data: Vec<u8>,
    ) -> Result<(), ProtocolError>;
    async fn resize_terminal(
        &self,
        terminal_id: TerminalId,
        cols: u16,
        rows: u16,
    ) -> Result<(), ProtocolError>;
    async fn close_terminal(&self, terminal_id: TerminalId) -> Result<(), ProtocolError>;
}
