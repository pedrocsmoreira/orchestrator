use crate::state_store::WorkspaceState;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AgentStatus, ChatMessage, ChatMessageRole, PermissionMode,
    ProjectId, ProjectSummary, ProtocolError, ToolCallItem, TurnCheckpoint,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Default)]
pub struct LoadedDbState {
    pub projects: Vec<ProjectSummary>,
    pub sessions: Vec<AgentSessionSummary>,
    pub messages: HashMap<AgentSessionId, Vec<ChatMessage>>,
    pub turns: HashMap<AgentSessionId, Vec<TurnCheckpoint>>,
}

/// Thread-safe SQLite store backing Orchestrator's local persistence.
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, ProtocolError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                ProtocolError::Io(format!(
                    "failed to create database directory {}: {err}",
                    parent.display()
                ))
            })?;
        }

        let conn = Connection::open(path).map_err(|err| {
            ProtocolError::Io(format!("failed to open SQLite db {}: {err}", path.display()))
        })?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL,
                default_branch TEXT NOT NULL,
                worktree_dir_override TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                branch TEXT NOT NULL,
                base_branch TEXT NOT NULL,
                worktree_path TEXT NOT NULL,
                harness_id TEXT NOT NULL,
                harness_name TEXT NOT NULL,
                model_id TEXT,
                model_name TEXT,
                effort_id TEXT,
                effort_name TEXT,
                permission_mode TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                role TEXT NOT NULL,
                text TEXT NOT NULL,
                thoughts TEXT NOT NULL,
                tool_calls_json TEXT NOT NULL,
                stop_reason TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_messages_session_seq
                ON messages(session_id, seq);

            CREATE TABLE IF NOT EXISTS turn_checkpoints (
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                turn_number INTEGER NOT NULL,
                prompt_summary TEXT NOT NULL,
                pre_tree TEXT NOT NULL,
                post_tree TEXT NOT NULL,
                PRIMARY KEY (session_id, turn_number)
            );
            ",
        )
        .map_err(|err| ProtocolError::Internal(format!("SQLite schema init failed: {err}")))?;

        // Backwards-compatible migrations for existing local SQLite databases.
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN model_id TEXT", []);
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN model_name TEXT", []);
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN effort_id TEXT", []);
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN effort_name TEXT", []);
        let _ = conn.execute("ALTER TABLE sessions ADD COLUMN updated_at INTEGER", []);

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn is_empty(&self) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return true;
        };
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
            .unwrap_or(0);
        count == 0
    }

    /// One-time migration from legacy `state.json` (Steps 1.3–1.6) into SQLite.
    pub fn import_legacy_state(&self, legacy: WorkspaceState) -> Result<(), ProtocolError> {
        for project in &legacy.projects {
            self.insert_project(project)?;
        }
        for session in &legacy.sessions {
            self.insert_session(session)?;
        }
        for (session_id, checkpoints) in &legacy.turns {
            for cp in checkpoints {
                self.upsert_turn_checkpoint(*session_id, cp)?;
            }
        }
        Ok(())
    }

    pub fn load_all(&self) -> Result<LoadedDbState, ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;

        // 1. Projects
        let mut projects = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, root_path, default_branch, worktree_dir_override
                     FROM projects ORDER BY created_at ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let id_str: String = row.get(0)?;
                    let name: String = row.get(1)?;
                    let root_path: String = row.get(2)?;
                    let default_branch: String = row.get(3)?;
                    let override_dir: Option<String> = row.get(4)?;
                    Ok((id_str, name, root_path, default_branch, override_dir))
                })
                .map_err(db_err)?;

            for item in rows {
                let (id_str, name, root_path, default_branch, override_dir) = item.map_err(db_err)?;
                if let Ok(uuid) = Uuid::parse_str(&id_str) {
                    projects.push(ProjectSummary {
                        id: ProjectId(uuid),
                        name,
                        root_path: PathBuf::from(root_path),
                        default_branch,
                        worktree_dir_override: override_dir.map(PathBuf::from),
                    });
                }
            }
        }

        // 2. Sessions
        let mut sessions = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, project_id, name, branch, base_branch, worktree_path,
                            harness_id, harness_name, model_id, model_name, effort_id, effort_name,
                            permission_mode, COALESCE(updated_at, created_at)
                     FROM sessions ORDER BY created_at ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, Option<String>>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, i64>(13)?,
                    ))
                })
                .map_err(db_err)?;

            for item in rows {
                let (
                    id_str,
                    proj_str,
                    name,
                    branch,
                    base_branch,
                    worktree_path,
                    harness_id,
                    harness_name,
                    model_id,
                    model_name,
                    effort_id,
                    effort_name,
                    perm_str,
                    updated_at,
                ) = item.map_err(db_err)?;
                if let (Ok(sid), Ok(pid)) = (Uuid::parse_str(&id_str), Uuid::parse_str(&proj_str)) {
                    sessions.push(AgentSessionSummary {
                        id: AgentSessionId(sid),
                        project_id: ProjectId(pid),
                        name,
                        branch,
                        base_branch,
                        worktree_path: PathBuf::from(worktree_path),
                        harness_id,
                        harness_name,
                        model_id,
                        model_name,
                        effort_id,
                        effort_name,
                        status: AgentStatus::Idle,
                        permission_mode: parse_permission_mode(&perm_str),
                        is_dirty: false,
                        changed_files: 0,
                        worktree_missing: false,
                        updated_at: updated_at.max(0) as u64,
                    });
                }
            }
        }

        // 3. Messages
        let mut messages: HashMap<AgentSessionId, Vec<ChatMessage>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, session_id, role, text, thoughts, tool_calls_json, stop_reason
                     FROM messages ORDER BY seq ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })
                .map_err(db_err)?;

            for item in rows {
                let (id_str, sid_str, role_str, text, thoughts, tc_json, stop_reason) =
                    item.map_err(db_err)?;
                if let (Ok(mid), Ok(sid)) = (Uuid::parse_str(&id_str), Uuid::parse_str(&sid_str)) {
                    let tool_calls: Vec<ToolCallItem> =
                        serde_json::from_str(&tc_json).unwrap_or_default();
                    messages.entry(AgentSessionId(sid)).or_default().push(ChatMessage {
                        id: mid,
                        role: parse_chat_role(&role_str),
                        text,
                        thoughts,
                        tool_calls,
                        stop_reason,
                        is_streaming: false,
                    });
                }
            }
        }

        // 4. Turn Checkpoints
        let mut turns: HashMap<AgentSessionId, Vec<TurnCheckpoint>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT session_id, turn_number, prompt_summary, pre_tree, post_tree
                     FROM turn_checkpoints ORDER BY turn_number ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })
                .map_err(db_err)?;

            for item in rows {
                let (sid_str, turn_number, prompt_summary, pre_tree, post_tree) =
                    item.map_err(db_err)?;
                if let Ok(sid) = Uuid::parse_str(&sid_str) {
                    turns.entry(AgentSessionId(sid)).or_default().push(TurnCheckpoint {
                        turn_number: turn_number.max(0) as usize,
                        prompt_summary,
                        pre_tree,
                        post_tree,
                    });
                }
            }
        }

        Ok(LoadedDbState {
            projects,
            sessions,
            messages,
            turns,
        })
    }

    pub fn insert_project(&self, project: &ProjectSummary) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        let override_str = project
            .worktree_dir_override
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        conn.execute(
            "INSERT OR REPLACE INTO projects (id, name, root_path, default_branch, worktree_dir_override, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                project.id.to_string(),
                project.name,
                project.root_path.to_string_lossy().to_string(),
                project.default_branch,
                override_str,
                now_millis(),
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_project(&self, project_id: ProjectId) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "DELETE FROM projects WHERE id = ?1",
            params![project_id.to_string()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn insert_session(&self, session: &AgentSessionSummary) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        let now = now_millis();
        let updated = if session.updated_at > 0 {
            session.updated_at as i64
        } else {
            now
        };
        conn.execute(
            "INSERT OR REPLACE INTO sessions
             (id, project_id, name, branch, base_branch, worktree_path, harness_id, harness_name, model_id, model_name, effort_id, effort_name, permission_mode, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                session.id.to_string(),
                session.project_id.to_string(),
                session.name,
                session.branch,
                session.base_branch,
                session.worktree_path.to_string_lossy().to_string(),
                session.harness_id,
                session.harness_name,
                session.model_id,
                session.model_name,
                session.effort_id,
                session.effort_name,
                format_permission_mode(session.permission_mode),
                now,
                updated,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_session(&self, session_id: AgentSessionId) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "DELETE FROM sessions WHERE id = ?1",
            params![session_id.to_string()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_session_permission_mode(
        &self,
        session_id: AgentSessionId,
        mode: PermissionMode,
    ) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "UPDATE sessions SET permission_mode = ?1 WHERE id = ?2",
            params![format_permission_mode(mode), session_id.to_string()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_session_name(
        &self,
        session_id: AgentSessionId,
        new_name: &str,
    ) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "UPDATE sessions SET name = ?1 WHERE id = ?2",
            params![new_name, session_id.to_string()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_session_model(
        &self,
        session_id: AgentSessionId,
        model_id: Option<&str>,
        model_name: Option<&str>,
    ) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "UPDATE sessions SET model_id = ?1, model_name = ?2 WHERE id = ?3",
            params![model_id, model_name, session_id.to_string()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_session_effort(
        &self,
        session_id: AgentSessionId,
        effort_id: Option<&str>,
        effort_name: Option<&str>,
    ) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "UPDATE sessions SET effort_id = ?1, effort_name = ?2 WHERE id = ?3",
            params![effort_id, effort_name, session_id.to_string()],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn upsert_message(
        &self,
        session_id: AgentSessionId,
        message: &ChatMessage,
    ) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;

        let sid_str = session_id.to_string();
        let mid_str = message.id.to_string();

        let existing_seq: Option<i64> = conn
            .query_row(
                "SELECT seq FROM messages WHERE id = ?1",
                params![mid_str],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;

        let seq = match existing_seq {
            Some(s) => s,
            None => {
                let max_seq: i64 = conn
                    .query_row(
                        "SELECT COALESCE(MAX(seq), 0) FROM messages WHERE session_id = ?1",
                        params![sid_str],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                max_seq + 1
            }
        };

        let tc_json = serde_json::to_string(&message.tool_calls).unwrap_or_else(|_| "[]".to_string());
        conn.execute(
            "INSERT OR REPLACE INTO messages
             (id, session_id, seq, role, text, thoughts, tool_calls_json, stop_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                mid_str,
                sid_str,
                seq,
                format_chat_role(message.role),
                message.text,
                message.thoughts,
                tc_json,
                message.stop_reason,
            ],
        )
        .map_err(db_err)?;
        let _ = conn.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now_millis(), sid_str],
        );
        Ok(())
    }

    pub fn upsert_turn_checkpoint(
        &self,
        session_id: AgentSessionId,
        cp: &TurnCheckpoint,
    ) -> Result<(), ProtocolError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| ProtocolError::Internal("SQLite lock poisoned".to_string()))?;
        conn.execute(
            "INSERT OR REPLACE INTO turn_checkpoints
             (session_id, turn_number, prompt_summary, pre_tree, post_tree)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session_id.to_string(),
                cp.turn_number as i64,
                cp.prompt_summary,
                cp.pre_tree,
                cp.post_tree,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }
}

fn db_err(err: rusqlite::Error) -> ProtocolError {
    ProtocolError::Internal(format!("SQLite error: {err}"))
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn format_permission_mode(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Plan => "plan",
        PermissionMode::Edit => "edit",
        PermissionMode::Auto => "auto",
    }
}

fn parse_permission_mode(raw: &str) -> PermissionMode {
    match raw {
        "plan" => PermissionMode::Plan,
        "auto" => PermissionMode::Auto,
        _ => PermissionMode::Edit,
    }
}

fn format_chat_role(role: ChatMessageRole) -> &'static str {
    match role {
        ChatMessageRole::User => "user",
        ChatMessageRole::Assistant => "assistant",
        ChatMessageRole::System => "system",
        ChatMessageRole::Error => "error",
    }
}

fn parse_chat_role(raw: &str) -> ChatMessageRole {
    match raw {
        "user" => ChatMessageRole::User,
        "assistant" => ChatMessageRole::Assistant,
        "error" => ChatMessageRole::Error,
        _ => ChatMessageRole::System,
    }
}
