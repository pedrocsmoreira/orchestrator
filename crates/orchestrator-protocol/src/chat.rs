use crate::{AgentSessionId, AgentStatus, TerminalId, TurnCheckpoint};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallState {
    #[default]
    Pending,
    InProgress,
    Completed,
    Failed,
}

impl ToolCallState {
    pub fn label(self) -> &'static str {
        match self {
            ToolCallState::Pending => "Pending",
            ToolCallState::InProgress => "Running",
            ToolCallState::Completed => "Done",
            ToolCallState::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallItem {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: ToolCallState,
    pub detail: Option<String>,
}

/// An individual selectable option from an ACP `session/request_permission` prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionChoice {
    pub option_id: String,
    pub label: String,
    pub is_allow: bool,
}

/// An interactive permission request awaiting user approval in `Edit` mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPermission {
    pub request_id: Uuid,
    pub session_id: AgentSessionId,
    pub tool_call_id: String,
    pub title: String,
    pub kind: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionChoice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatMessageRole {
    User,
    Assistant,
    System,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: Uuid,
    pub role: ChatMessageRole,
    pub text: String,
    #[serde(default)]
    pub thoughts: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallItem>,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub is_streaming: bool,
}

impl ChatMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            role: ChatMessageRole::User,
            text: text.into(),
            thoughts: String::new(),
            tool_calls: Vec::new(),
            stop_reason: None,
            is_streaming: false,
        }
    }

    pub fn system(text: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            role: ChatMessageRole::System,
            text: text.into(),
            thoughts: String::new(),
            tool_calls: Vec::new(),
            stop_reason: None,
            is_streaming: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            role: ChatMessageRole::Error,
            text: text.into(),
            thoughts: String::new(),
            tool_calls: Vec::new(),
            stop_reason: None,
            is_streaming: false,
        }
    }

    pub fn assistant_streaming() -> Self {
        Self {
            id: Uuid::new_v4(),
            role: ChatMessageRole::Assistant,
            text: String::new(),
            thoughts: String::new(),
            tool_calls: Vec::new(),
            stop_reason: None,
            is_streaming: true,
        }
    }

    pub fn upsert_tool_call(&mut self, incoming: ToolCallItem) {
        if let Some(existing) = self.tool_calls.iter_mut().find(|tc| tc.id == incoming.id) {
            if !incoming.title.is_empty() {
                existing.title = incoming.title;
            }
            if !incoming.kind.is_empty() {
                existing.kind = incoming.kind;
            }
            existing.status = incoming.status;
            if incoming.detail.is_some() {
                existing.detail = incoming.detail;
            }
        } else {
            self.tool_calls.push(incoming);
        }
    }
}

/// Semantic category of a standard ACP `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionConfigCategory {
    Model,
    ThoughtLevel,
    Speed,
    Mode,
    Other(String),
}

/// One selectable value within a standard ACP `SessionConfigOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
}

/// A single-select session configuration option advertised by an ACP harness
/// (e.g. model picker, reasoning/thought level, speed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSelectOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub category: SessionConfigCategory,
    pub current_value: String,
    #[serde(default)]
    pub choices: Vec<SessionConfigChoice>,
}

impl SessionSelectOption {
    pub fn current_choice_name(&self) -> &str {
        self.choices
            .iter()
            .find(|c| c.value == self.current_value)
            .map(|c| c.name.as_str())
            .unwrap_or(&self.current_value)
    }
}

/// Real-time events broadcast by a host runtime as ACP sessions execute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEvent {
    StatusChanged {
        session_id: AgentSessionId,
        status: AgentStatus,
    },
    SessionUpdated {
        session_id: AgentSessionId,
        is_dirty: bool,
        changed_files: usize,
    },
    ConfigOptionsUpdated {
        session_id: AgentSessionId,
        options: Vec<SessionSelectOption>,
        model_id: Option<String>,
        model_name: Option<String>,
        effort_id: Option<String>,
        effort_name: Option<String>,
    },
    MessageAdded {
        session_id: AgentSessionId,
        message: ChatMessage,
    },
    AssistantTextDelta {
        session_id: AgentSessionId,
        message_id: Uuid,
        delta: String,
    },
    AssistantThoughtDelta {
        session_id: AgentSessionId,
        message_id: Uuid,
        delta: String,
    },
    ToolCallUpserted {
        session_id: AgentSessionId,
        message_id: Uuid,
        tool_call: ToolCallItem,
    },
    TurnCompleted {
        session_id: AgentSessionId,
        message_id: Uuid,
        stop_reason: String,
    },
    TurnCheckpointRecorded {
        session_id: AgentSessionId,
        checkpoint: TurnCheckpoint,
    },
    DiffUpdated {
        session_id: AgentSessionId,
    },
    PermissionRequested {
        request: PendingPermission,
    },
    PermissionResolved {
        session_id: AgentSessionId,
        request_id: Uuid,
        approved: bool,
        label: String,
    },
    PermissionBlocked {
        session_id: AgentSessionId,
        title: String,
        kind: String,
    },
    TerminalOutput {
        session_id: AgentSessionId,
        terminal_id: TerminalId,
        data: Vec<u8>,
    },
    TerminalExited {
        session_id: AgentSessionId,
        terminal_id: TerminalId,
        exit_code: Option<i32>,
    },
    Error {
        session_id: AgentSessionId,
        message: String,
    },
}
