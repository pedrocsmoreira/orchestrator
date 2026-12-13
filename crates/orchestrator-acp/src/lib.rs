use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, Implementation, InitializeRequest, NewSessionRequest,
    PermissionOption, PermissionOptionKind, PromptRequest, RequestPermissionOutcome,
    RequestPermissionRequest, RequestPermissionResponse, SelectedPermissionOutcome,
    SessionConfigId, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionConfigValueId, SessionMode,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
    StopReason, TextContent, ToolCall, ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use agent_client_protocol::{Agent, ByteStreams, Client, ConnectTo};
use async_process::{Child, Command, Stdio};
use futures::AsyncBufReadExt;
use orchestrator_protocol::{
    HarnessConfig, HarnessTestResult, PermissionChoice, PermissionMode, SessionConfigCategory,
    SessionConfigChoice, SessionSelectOption, ToolCallItem, ToolCallState,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum AcpError {
    #[error("harness command not found: `{0}`")]
    CommandNotFound(String),

    #[error("failed to spawn ACP harness `{command}`: {source}")]
    SpawnFailed {
        command: String,
        source: std::io::Error,
    },

    #[error("ACP session channel is closed")]
    SessionClosed,

    #[error("ACP protocol error: {0}")]
    Protocol(String),
}

/// Interactive permission prompt forwarded to the host/UI when in `Edit` mode.
pub struct AcpPermissionRequest {
    pub request_id: Uuid,
    pub tool_call_id: String,
    pub title: String,
    pub kind: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionChoice>,
    pub reply_tx: oneshot::Sender<Option<String>>,
}

impl std::fmt::Debug for AcpPermissionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpPermissionRequest")
            .field("request_id", &self.request_id)
            .field("tool_call_id", &self.tool_call_id)
            .field("title", &self.title)
            .field("kind", &self.kind)
            .field("options", &self.options)
            .finish()
    }
}

/// Streaming events emitted by an active ACP harness session.
#[derive(Debug)]
pub enum AcpEvent {
    Initialized {
        acp_session_id: String,
        agent_name: Option<String>,
    },
    ConfigOptionsUpdated(Vec<SessionSelectOption>),
    TextDelta(String),
    ThoughtDelta(String),
    ToolCallUpserted(ToolCallItem),
    PermissionRequested(AcpPermissionRequest),
    PermissionBlocked {
        title: String,
        kind: String,
    },
    TurnCompleted {
        stop_reason: String,
    },
    Error(String),
    Disconnected,
}

#[derive(Debug)]
enum AcpCommand {
    Prompt { text: String },
    SetMode(PermissionMode),
    SetConfigOption { config_id: String, value: String },
    Cancel,
    Shutdown,
}

/// Handle to a running ACP agent harness connection scoped to one agent worktree.
pub struct AcpSessionHandle {
    cmd_tx: mpsc::UnboundedSender<AcpCommand>,
    permission_mode: Arc<RwLock<PermissionMode>>,
}

impl AcpSessionHandle {
    /// Spawns a configured ACP harness subprocess inside `worktree_path` and
    /// initializes a standard ACP v1 session over stdio.
    pub fn spawn(
        harness: &HarnessConfig,
        worktree_path: PathBuf,
        initial_mode: PermissionMode,
        initial_model_id: Option<String>,
        initial_effort_id: Option<String>,
        event_tx: mpsc::UnboundedSender<AcpEvent>,
    ) -> Result<Self, AcpError> {
        let resolved = resolve_harness_command(&harness.command)
            .ok_or_else(|| AcpError::CommandNotFound(harness.command.clone()))?;

        let mut cmd = Command::new(&resolved);
        cmd.args(&harness.args)
            .envs(&harness.env)
            .current_dir(&worktree_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|source| AcpError::SpawnFailed {
            command: harness.command.clone(),
            source,
        })?;

        let stdin = child.stdin.take().ok_or_else(|| {
            AcpError::Protocol("spawned ACP harness did not expose stdin".to_string())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            AcpError::Protocol("spawned ACP harness did not expose stdout".to_string())
        })?;
        let stderr = child.stderr.take();

        let stderr_tail: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        if let Some(stderr) = stderr {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut reader = futures::io::BufReader::new(stderr);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim_end().to_string();
                    if !trimmed.is_empty()
                        && let Ok(mut guard) = tail.lock()
                    {
                        guard.push(trimmed);
                        if guard.len() > 20 {
                            guard.remove(0);
                        }
                    }
                    line.clear();
                }
            });
        }

        let transport = ByteStreams::new(stdin, stdout);
        Ok(Self::connect_transport(
            transport,
            worktree_path,
            initial_mode,
            initial_model_id,
            initial_effort_id,
            event_tx,
            Some(child),
            stderr_tail,
        ))
    }

    /// Connects an ACP client over any `ConnectTo<Client>` transport (used for
    /// subprocess `ByteStreams` and in-memory `Channel::duplex` tests).
    pub fn connect_with_transport<T>(
        transport: T,
        worktree_path: PathBuf,
        initial_mode: PermissionMode,
        event_tx: mpsc::UnboundedSender<AcpEvent>,
    ) -> Self
    where
        T: ConnectTo<Client> + Send + 'static,
    {
        Self::connect_with_transport_and_prefs(
            transport,
            worktree_path,
            initial_mode,
            None,
            None,
            event_tx,
        )
    }

    /// Connects an ACP client over any `ConnectTo<Client>` transport and restores
    /// `initial_model_id` / `initial_effort_id` (if advertised by the harness)
    /// right after `session/new`.
    pub fn connect_with_transport_and_prefs<T>(
        transport: T,
        worktree_path: PathBuf,
        initial_mode: PermissionMode,
        initial_model_id: Option<String>,
        initial_effort_id: Option<String>,
        event_tx: mpsc::UnboundedSender<AcpEvent>,
    ) -> Self
    where
        T: ConnectTo<Client> + Send + 'static,
    {
        Self::connect_transport(
            transport,
            worktree_path,
            initial_mode,
            initial_model_id,
            initial_effort_id,
            event_tx,
            None,
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn connect_transport<T>(
        transport: T,
        worktree_path: PathBuf,
        initial_mode: PermissionMode,
        initial_model_id: Option<String>,
        initial_effort_id: Option<String>,
        event_tx: mpsc::UnboundedSender<AcpEvent>,
        child: Option<Child>,
        stderr_tail: Arc<Mutex<Vec<String>>>,
    ) -> Self
    where
        T: ConnectTo<Client> + Send + 'static,
    {
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<AcpCommand>();
        let permission_mode = Arc::new(RwLock::new(initial_mode));
        let mode_for_perm = permission_mode.clone();
        let mode_for_init = permission_mode.clone();

        // Cache tool metadata seen in `session/update` so permission requests that
        // only reference `toolCallId` still display full title/kind/detail.
        let tool_cache: Arc<Mutex<HashMap<String, ToolCallItem>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let cache_for_notif = tool_cache.clone();
        let cache_for_perm = tool_cache;

        tokio::spawn(async move {
            let _child_guard = child;

            let notif_tx = event_tx.clone();
            let perm_tx = event_tx.clone();
            let conn_tx = event_tx.clone();

            let result = Client
                .v1()
                .name("orchestrator")
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        handle_session_update(notification.update, &cache_for_notif, &notif_tx);
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: RequestPermissionRequest, responder, _connection| {
                        let mode = mode_for_perm
                            .read()
                            .map(|g| *g)
                            .unwrap_or(PermissionMode::Edit);

                        let (title, kind, detail) =
                            resolve_permission_metadata(&request.tool_call, &cache_for_perm);

                        match mode {
                            PermissionMode::Auto => {
                                let outcome = select_allow_outcome(&request.options);
                                responder.respond(RequestPermissionResponse::new(outcome))
                            }
                            PermissionMode::Plan => {
                                if is_read_only_kind(&kind) {
                                    let outcome = select_allow_outcome(&request.options);
                                    responder.respond(RequestPermissionResponse::new(outcome))
                                } else {
                                    let _ = perm_tx.send(AcpEvent::PermissionBlocked {
                                        title,
                                        kind,
                                    });
                                    let outcome = select_reject_outcome(&request.options);
                                    responder.respond(RequestPermissionResponse::new(outcome))
                                }
                            }
                            PermissionMode::Edit => {
                                let choices: Vec<PermissionChoice> = request
                                    .options
                                    .iter()
                                    .map(|opt| PermissionChoice {
                                        option_id: opt.option_id.to_string(),
                                        label: opt.name.clone(),
                                        is_allow: matches!(
                                            opt.kind,
                                            PermissionOptionKind::AllowOnce
                                                | PermissionOptionKind::AllowAlways
                                        ),
                                    })
                                    .collect();

                                let (reply_tx, reply_rx) = oneshot::channel::<Option<String>>();
                                let perm_req = AcpPermissionRequest {
                                    request_id: Uuid::new_v4(),
                                    tool_call_id: request.tool_call.tool_call_id.to_string(),
                                    title,
                                    kind,
                                    detail,
                                    options: choices,
                                    reply_tx,
                                };

                                if perm_tx.send(AcpEvent::PermissionRequested(perm_req)).is_err() {
                                    return responder.respond(RequestPermissionResponse::new(
                                        RequestPermissionOutcome::Cancelled,
                                    ));
                                }

                                // Await user decision in a spawned task so the ACP connection
                                // actor stays free to process updates and cancellations.
                                tokio::spawn(async move {
                                    let outcome = match reply_rx.await {
                                        Ok(Some(option_id)) => RequestPermissionOutcome::Selected(
                                            SelectedPermissionOutcome::new(option_id),
                                        ),
                                        _ => RequestPermissionOutcome::Cancelled,
                                    };
                                    let _ = responder
                                        .respond(RequestPermissionResponse::new(outcome));
                                });
                                Ok(())
                            }
                        }
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, |connection: ConnectionTo<Agent>| async move {
                    let init_req = InitializeRequest::new(ProtocolVersion::V1).client_info(
                        Implementation::new("orchestrator", env!("CARGO_PKG_VERSION")),
                    );
                    let init_resp = connection.send_request(init_req).block_task().await?;
                    let agent_name = init_resp.agent_info.map(|info| info.name);

                    let new_session_resp = connection
                        .send_request(NewSessionRequest::new(worktree_path))
                        .block_task()
                        .await?;
                    let acp_session_id = new_session_resp.session_id;
                    let available_modes: Vec<SessionMode> = new_session_resp
                        .modes
                        .map(|m| m.available_modes)
                        .unwrap_or_default();
                    let mut config_options = map_config_options(
                        new_session_resp.config_options.as_deref().unwrap_or(&[]),
                    );

                    // If the agent advertises standard ACP session modes, synchronize our
                    // initial PermissionMode best-effort.
                    let start_mode = mode_for_init
                        .read()
                        .map(|g| *g)
                        .unwrap_or(PermissionMode::Edit);
                    if let Some(matched_mode_id) = match_acp_mode(&available_modes, start_mode) {
                        let _ = connection
                            .send_request(SetSessionModeRequest::new(
                                acp_session_id.clone(),
                                matched_mode_id,
                            ))
                            .block_task()
                            .await;
                    }

                    // If the user previously selected a model for this session and the harness
                    // advertises it, restore it via standard ACP `session/set_config_option`.
                    if let Some(preferred_model) = initial_model_id
                        && let Some(model_opt) = config_options
                            .iter()
                            .find(|opt| opt.category == SessionConfigCategory::Model)
                        && model_opt.current_value != preferred_model
                        && model_opt.choices.iter().any(|c| c.value == preferred_model)
                    {
                        let req = SetSessionConfigOptionRequest::new(
                            acp_session_id.clone(),
                            SessionConfigId::new(model_opt.id.clone()),
                            SessionConfigOptionValue::ValueId {
                                value: SessionConfigValueId::new(preferred_model),
                            },
                        );
                        if let Ok(resp) = connection.send_request(req).block_task().await {
                            config_options = map_config_options(&resp.config_options);
                        }
                    }

                    // Restore any previously selected effort / thought level (after model
                    // restoration, since available effort choices can depend on the model).
                    if let Some(preferred_effort) = initial_effort_id
                        && let Some(effort_opt) = config_options
                            .iter()
                            .find(|opt| opt.category == SessionConfigCategory::ThoughtLevel)
                        && effort_opt.current_value != preferred_effort
                        && effort_opt.choices.iter().any(|c| c.value == preferred_effort)
                    {
                        let req = SetSessionConfigOptionRequest::new(
                            acp_session_id.clone(),
                            SessionConfigId::new(effort_opt.id.clone()),
                            SessionConfigOptionValue::ValueId {
                                value: SessionConfigValueId::new(preferred_effort),
                            },
                        );
                        if let Ok(resp) = connection.send_request(req).block_task().await {
                            config_options = map_config_options(&resp.config_options);
                        }
                    }

                    let _ = conn_tx.send(AcpEvent::Initialized {
                        acp_session_id: acp_session_id.to_string(),
                        agent_name,
                    });
                    if !config_options.is_empty() {
                        let _ = conn_tx.send(AcpEvent::ConfigOptionsUpdated(config_options));
                    }

                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            AcpCommand::SetMode(mode) => {
                                if let Some(matched_mode_id) = match_acp_mode(&available_modes, mode)
                                {
                                    let _ = connection
                                        .send_request(SetSessionModeRequest::new(
                                            acp_session_id.clone(),
                                            matched_mode_id,
                                        ))
                                        .block_task()
                                        .await;
                                }
                            }
                            AcpCommand::SetConfigOption { config_id, value } => {
                                let req = SetSessionConfigOptionRequest::new(
                                    acp_session_id.clone(),
                                    SessionConfigId::new(config_id),
                                    SessionConfigOptionValue::ValueId {
                                        value: SessionConfigValueId::new(value),
                                    },
                                );
                                match connection.send_request(req).block_task().await {
                                    Ok(resp) => {
                                        let mapped = map_config_options(&resp.config_options);
                                        let _ = conn_tx.send(AcpEvent::ConfigOptionsUpdated(mapped));
                                    }
                                    Err(err) => {
                                        let _ = conn_tx.send(AcpEvent::Error(format!(
                                            "Failed to update ACP config option: {err}"
                                        )));
                                    }
                                }
                            }
                            AcpCommand::Prompt { text } => {
                                let (done_tx, mut done_rx) = oneshot::channel();
                                let req = PromptRequest::new(
                                    acp_session_id.clone(),
                                    vec![ContentBlock::Text(TextContent::new(text))],
                                );
                                connection.prepare_request(req).on_receiving_result(
                                    async move |res| {
                                        let _ = done_tx.send(res);
                                        Ok(())
                                    },
                                )?;

                                loop {
                                    tokio::select! {
                                        res = &mut done_rx => {
                                            match res {
                                                Ok(Ok(prompt_resp)) => {
                                                    let _ = conn_tx.send(AcpEvent::TurnCompleted {
                                                        stop_reason: format_stop_reason(prompt_resp.stop_reason),
                                                    });
                                                }
                                                Ok(Err(err)) => {
                                                    let _ = conn_tx.send(AcpEvent::Error(format!(
                                                        "ACP prompt error: {err}"
                                                    )));
                                                }
                                                Err(_) => {
                                                    let _ = conn_tx.send(AcpEvent::Error(
                                                        "ACP connection closed while awaiting turn completion".to_string(),
                                                    ));
                                                }
                                            }
                                            break;
                                        }
                                        nested_cmd = cmd_rx.recv() => {
                                            match nested_cmd {
                                                Some(AcpCommand::Cancel) => {
                                                    let _ = connection.send_notification(
                                                        CancelNotification::new(acp_session_id.clone()),
                                                    );
                                                }
                                                Some(AcpCommand::SetMode(mode)) => {
                                                    if let Some(matched_mode_id) = match_acp_mode(&available_modes, mode) {
                                                        let _ = connection
                                                            .prepare_request(SetSessionModeRequest::new(
                                                                acp_session_id.clone(),
                                                                matched_mode_id,
                                                            ))
                                                            .on_receiving_result(async move |_| Ok(()));
                                                    }
                                                }
                                                Some(AcpCommand::SetConfigOption { config_id, value }) => {
                                                    let tx_for_resp = conn_tx.clone();
                                                    let req = SetSessionConfigOptionRequest::new(
                                                        acp_session_id.clone(),
                                                        SessionConfigId::new(config_id),
                                                        SessionConfigOptionValue::ValueId {
                                                            value: SessionConfigValueId::new(value),
                                                        },
                                                    );
                                                    let _ = connection
                                                        .prepare_request(req)
                                                        .on_receiving_result(async move |res| {
                                                            if let Ok(resp) = res {
                                                                let mapped = map_config_options(&resp.config_options);
                                                                let _ = tx_for_resp.send(AcpEvent::ConfigOptionsUpdated(mapped));
                                                            }
                                                            Ok(())
                                                        });
                                                }
                                                Some(AcpCommand::Shutdown) | None => {
                                                    let _ = connection.send_notification(
                                                        CancelNotification::new(acp_session_id.clone()),
                                                    );
                                                    return Ok(());
                                                }
                                                Some(AcpCommand::Prompt { .. }) => {
                                                    let _ = conn_tx.send(AcpEvent::Error(
                                                        "Another prompt is already running for this session.".to_string(),
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            AcpCommand::Cancel => {
                                let _ = connection.send_notification(CancelNotification::new(
                                    acp_session_id.clone(),
                                ));
                            }
                            AcpCommand::Shutdown => {
                                break;
                            }
                        }
                    }

                    Ok(())
                })
                .await;

            if let Err(err) = result {
                let tail_text = stderr_tail
                    .lock()
                    .ok()
                    .filter(|lines| !lines.is_empty())
                    .map(|lines| format!("\nStderr:\n{}", lines.join("\n")))
                    .unwrap_or_default();
                let _ = event_tx.send(AcpEvent::Error(format!(
                    "ACP session terminated with error: {err}{tail_text}"
                )));
            }
            let _ = event_tx.send(AcpEvent::Disconnected);
        });

        Self {
            cmd_tx,
            permission_mode,
        }
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
        if let Ok(mut guard) = self.permission_mode.write() {
            *guard = mode;
        }
        let _ = self.cmd_tx.send(AcpCommand::SetMode(mode));
    }

    pub fn set_config_option(&self, config_id: String, value: String) -> Result<(), AcpError> {
        self.cmd_tx
            .send(AcpCommand::SetConfigOption { config_id, value })
            .map_err(|_| AcpError::SessionClosed)
    }

    pub fn send_prompt(&self, text: String) -> Result<(), AcpError> {
        self.cmd_tx
            .send(AcpCommand::Prompt { text })
            .map_err(|_| AcpError::SessionClosed)
    }

    pub fn cancel_turn(&self) -> Result<(), AcpError> {
        self.cmd_tx
            .send(AcpCommand::Cancel)
            .map_err(|_| AcpError::SessionClosed)
    }

    pub fn shutdown(&self) {
        let _ = self.cmd_tx.send(AcpCommand::Shutdown);
    }
}

impl Drop for AcpSessionHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn is_read_only_kind(kind: &str) -> bool {
    matches!(kind, "read" | "search" | "think")
}

fn select_allow_outcome(options: &[PermissionOption]) -> RequestPermissionOutcome {
    let found = [
        PermissionOptionKind::AllowOnce,
        PermissionOptionKind::AllowAlways,
    ]
    .iter()
    .find_map(|kind| {
        options
            .iter()
            .find(|opt| opt.kind == *kind)
            .map(|opt| opt.option_id.clone())
    });

    match found {
        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
        None => RequestPermissionOutcome::Cancelled,
    }
}

fn select_reject_outcome(options: &[PermissionOption]) -> RequestPermissionOutcome {
    let found = [
        PermissionOptionKind::RejectOnce,
        PermissionOptionKind::RejectAlways,
    ]
    .iter()
    .find_map(|kind| {
        options
            .iter()
            .find(|opt| opt.kind == *kind)
            .map(|opt| opt.option_id.clone())
    });

    match found {
        Some(id) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id)),
        None => RequestPermissionOutcome::Cancelled,
    }
}

/// Best-effort mapping from Orchestrator's 3-mode model onto standard ACP advertised
/// `SessionMode`s (if the harness advertises any). Never assumes a specific harness.
fn match_acp_mode(
    available_modes: &[SessionMode],
    target: PermissionMode,
) -> Option<agent_client_protocol::v1::schema::SessionModeId> {
    if available_modes.is_empty() {
        return None;
    }

    let match_any = |keywords: &[&str], exclude: &[&str]| {
        available_modes.iter().find_map(|mode| {
            let id = mode.id.to_string().to_ascii_lowercase();
            let name = mode.name.to_ascii_lowercase();
            let excluded = exclude
                .iter()
                .any(|ex| id.contains(ex) || name.contains(ex));
            if excluded {
                return None;
            }
            let matched = keywords
                .iter()
                .any(|kw| id.contains(kw) || name.contains(kw));
            matched.then(|| mode.id.clone())
        })
    };

    match target {
        PermissionMode::Plan => match_any(&["plan", "read"], &[]),
        PermissionMode::Edit => match_any(
            &["ask", "default", "supervised", "edit", "code"],
            &["auto", "bypass", "yolo", "accept-edit", "accept_edit"],
        )
        .or_else(|| match_any(&["edit", "code"], &["auto", "bypass", "yolo"])),
        PermissionMode::Auto => match_any(&["auto", "bypass", "yolo", "full"], &[]),
    }
}

fn resolve_permission_metadata(
    upd: &ToolCallUpdate,
    cache: &Arc<Mutex<HashMap<String, ToolCallItem>>>,
) -> (String, String, Option<String>) {
    let id = upd.tool_call_id.to_string();
    let cached = cache.lock().ok().and_then(|g| g.get(&id).cloned());
    let fields = &upd.fields;

    let title = fields
        .title
        .clone()
        .or_else(|| fields.name.clone())
        .or_else(|| cached.as_ref().map(|c| c.title.clone()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Tool call `{id}`"));

    let kind = fields
        .kind
        .map(map_tool_kind)
        .or_else(|| cached.as_ref().map(|c| c.kind.clone()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "tool".to_string());

    let mut detail_parts = Vec::new();
    if let Some(locs) = fields.locations.as_ref()
        && !locs.is_empty()
    {
        let paths: Vec<String> = locs.iter().map(|l| l.path.display().to_string()).collect();
        detail_parts.push(format!("Files: {}", paths.join(", ")));
    }
    if let Some(summary) = summarize_tool_content(
        fields.content.as_deref().unwrap_or(&[]),
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    ) {
        detail_parts.push(summary);
    } else if let Some(cached_detail) = cached.and_then(|c| c.detail) {
        detail_parts.push(cached_detail);
    }

    let detail = if detail_parts.is_empty() {
        None
    } else {
        Some(detail_parts.join("\n"))
    };

    (title, kind, detail)
}

fn handle_session_update(
    update: SessionUpdate,
    cache: &Arc<Mutex<HashMap<String, ToolCallItem>>>,
    tx: &mpsc::UnboundedSender<AcpEvent>,
) {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            let text = extract_content_block_text(&chunk.content);
            if !text.is_empty() {
                let _ = tx.send(AcpEvent::TextDelta(text));
            }
        }
        SessionUpdate::AgentThoughtChunk(chunk) => {
            let text = extract_content_block_text(&chunk.content);
            if !text.is_empty() {
                let _ = tx.send(AcpEvent::ThoughtDelta(text));
            }
        }
        SessionUpdate::ToolCall(tc) => {
            let item = map_tool_call(tc);
            if let Ok(mut guard) = cache.lock() {
                guard.insert(item.id.clone(), item.clone());
            }
            let _ = tx.send(AcpEvent::ToolCallUpserted(item));
        }
        SessionUpdate::ToolCallUpdate(upd) => {
            let item = map_tool_call_update(upd);
            if let Ok(mut guard) = cache.lock() {
                guard
                    .entry(item.id.clone())
                    .and_modify(|existing| {
                        if !item.title.is_empty() {
                            existing.title = item.title.clone();
                        }
                        if !item.kind.is_empty() {
                            existing.kind = item.kind.clone();
                        }
                        existing.status = item.status;
                        if item.detail.is_some() {
                            existing.detail = item.detail.clone();
                        }
                    })
                    .or_insert_with(|| item.clone());
            }
            let _ = tx.send(AcpEvent::ToolCallUpserted(item));
        }
        SessionUpdate::ConfigOptionUpdate(upd) => {
            let mapped = map_config_options(&upd.config_options);
            let _ = tx.send(AcpEvent::ConfigOptionsUpdated(mapped));
        }
        _ => {}
    }
}

fn map_config_options(options: &[SessionConfigOption]) -> Vec<SessionSelectOption> {
    options
        .iter()
        .filter_map(|opt| {
            let SessionConfigKind::Select(select) = &opt.kind else {
                return None;
            };
            let id = opt.id.to_string();
            let category = classify_config_category(opt.category.as_ref(), &id, &opt.name);
            let choices = match &select.options {
                SessionConfigSelectOptions::Ungrouped(items) => items
                    .iter()
                    .map(|item| SessionConfigChoice {
                        value: item.value.to_string(),
                        name: item.name.clone(),
                        description: item.description.clone(),
                        group: None,
                    })
                    .collect(),
                SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|g| {
                        g.options.iter().map(|item| SessionConfigChoice {
                            value: item.value.to_string(),
                            name: item.name.clone(),
                            description: item.description.clone(),
                            group: Some(g.name.clone()),
                        })
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(SessionSelectOption {
                id,
                name: opt.name.clone(),
                description: opt.description.clone(),
                category,
                current_value: select.current_value.to_string(),
                choices,
            })
        })
        .collect()
}

fn classify_config_category(
    cat: Option<&SessionConfigOptionCategory>,
    id: &str,
    name: &str,
) -> SessionConfigCategory {
    if let Some(cat) = cat {
        match cat {
            SessionConfigOptionCategory::Model => return SessionConfigCategory::Model,
            SessionConfigOptionCategory::ThoughtLevel => return SessionConfigCategory::ThoughtLevel,
            SessionConfigOptionCategory::Speed => return SessionConfigCategory::Speed,
            SessionConfigOptionCategory::Mode => return SessionConfigCategory::Mode,
            SessionConfigOptionCategory::Other(other) => {
                let low = other.to_ascii_lowercase();
                if low.contains("model") {
                    return SessionConfigCategory::Model;
                }
                if low.contains("thought")
                    || low.contains("think")
                    || low.contains("reason")
                    || low.contains("effort")
                {
                    return SessionConfigCategory::ThoughtLevel;
                }
                return SessionConfigCategory::Other(other.clone());
            }
            _ => {}
        }
    }

    let id_low = id.to_ascii_lowercase();
    let name_low = name.to_ascii_lowercase();
    if id_low == "model" || id_low.contains("model") || name_low == "model" {
        SessionConfigCategory::Model
    } else if id_low.contains("thought")
        || id_low.contains("think")
        || id_low.contains("reason")
        || id_low.contains("effort")
        || name_low.contains("thought")
        || name_low.contains("thinking")
        || name_low.contains("reasoning")
        || name_low.contains("effort")
    {
        SessionConfigCategory::ThoughtLevel
    } else if id_low == "mode" || name_low == "mode" {
        SessionConfigCategory::Mode
    } else {
        SessionConfigCategory::Other(id.to_string())
    }
}

fn extract_content_block_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(t) => t.text.clone(),
        ContentBlock::ResourceLink(link) => format!("[resource: {}]", link.name),
        ContentBlock::Image(_) => "[image]".to_string(),
        ContentBlock::Audio(_) => "[audio]".to_string(),
        ContentBlock::Resource(_) => "[embedded resource]".to_string(),
        _ => String::new(),
    }
}

fn map_tool_status(status: ToolCallStatus) -> ToolCallState {
    match status {
        ToolCallStatus::Pending => ToolCallState::Pending,
        ToolCallStatus::InProgress => ToolCallState::InProgress,
        ToolCallStatus::Completed => ToolCallState::Completed,
        ToolCallStatus::Failed => ToolCallState::Failed,
        _ => ToolCallState::InProgress,
    }
}

fn map_tool_kind(kind: ToolKind) -> String {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "mode",
        ToolKind::Other => "tool",
        _ => "tool",
    }
    .to_string()
}

fn summarize_tool_content(
    content: &[ToolCallContent],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    let mut parts = Vec::new();

    for item in content {
        match item {
            ToolCallContent::Content(c) => {
                let text = extract_content_block_text(&c.content);
                if !text.trim().is_empty() {
                    parts.push(text);
                }
            }
            ToolCallContent::Diff(diff) => {
                parts.push(format!("diff: {}", diff.path.display()));
            }
            ToolCallContent::Terminal(term) => {
                parts.push(format!("terminal: {}", term.terminal_id));
            }
            _ => {}
        }
    }

    if parts.is_empty() {
        if let Some(out) = raw_output {
            let rendered = out.to_string();
            if rendered != "null" && !rendered.is_empty() {
                parts.push(rendered);
            }
        } else if let Some(inp) = raw_input {
            let rendered = inp.to_string();
            if rendered != "null" && !rendered.is_empty() {
                parts.push(format!("input: {rendered}"));
            }
        }
    }

    if parts.is_empty() {
        None
    } else {
        let joined = parts.join("\n");
        if joined.len() > 2000 {
            Some(format!("{}…", &joined[..2000]))
        } else {
            Some(joined)
        }
    }
}

fn map_tool_call(tc: ToolCall) -> ToolCallItem {
    let detail = summarize_tool_content(
        &tc.content,
        tc.raw_input.as_ref(),
        tc.raw_output.as_ref(),
    );
    ToolCallItem {
        id: tc.tool_call_id.to_string(),
        title: if tc.title.is_empty() {
            tc.name.unwrap_or_else(|| "Tool call".to_string())
        } else {
            tc.title
        },
        kind: map_tool_kind(tc.kind),
        status: map_tool_status(tc.status),
        detail,
    }
}

fn map_tool_call_update(upd: ToolCallUpdate) -> ToolCallItem {
    let fields = upd.fields;
    let detail = summarize_tool_content(
        fields.content.as_deref().unwrap_or(&[]),
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    ToolCallItem {
        id: upd.tool_call_id.to_string(),
        title: fields.title.or(fields.name).unwrap_or_default(),
        kind: fields.kind.map(map_tool_kind).unwrap_or_default(),
        status: fields
            .status
            .map(map_tool_status)
            .unwrap_or(ToolCallState::InProgress),
        detail,
    }
}

fn format_stop_reason(reason: StopReason) -> String {
    match reason {
        StopReason::EndTurn => "end_turn".to_string(),
        StopReason::MaxTokens => "max_tokens".to_string(),
        StopReason::MaxTurnRequests => "max_turn_requests".to_string(),
        StopReason::Refusal => "refusal".to_string(),
        StopReason::Cancelled => "cancelled".to_string(),
        _ => "completed".to_string(),
    }
}

/// Spawns the configured ACP harness, runs a real ACP v1 `initialize` handshake
/// with an 8-second timeout, and cleanly terminates the subprocess.
pub async fn test_harness_connection(harness: &HarnessConfig) -> HarnessTestResult {
    test_harness_connection_with_timeout(harness, Duration::from_secs(8)).await
}

/// Same as [`test_harness_connection`], with a caller-specified timeout.
pub async fn test_harness_connection_with_timeout(
    harness: &HarnessConfig,
    timeout: Duration,
) -> HarnessTestResult {
    let started = Instant::now();
    let trimmed_cmd = harness.command.trim();
    if trimmed_cmd.is_empty() {
        return HarnessTestResult {
            ok: false,
            resolved_path: None,
            agent_name: None,
            agent_version: None,
            protocol_version: None,
            elapsed_ms: started.elapsed().as_millis() as u64,
            message: "Executable command is empty.".to_string(),
        };
    }

    let Some(resolved) = resolve_harness_command(trimmed_cmd) else {
        return HarnessTestResult {
            ok: false,
            resolved_path: None,
            agent_name: None,
            agent_version: None,
            protocol_version: None,
            elapsed_ms: started.elapsed().as_millis() as u64,
            message: format!(
                "Command `{trimmed_cmd}` not found on PATH or standard user bin directories."
            ),
        };
    };

    let cwd = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    let mut cmd = Command::new(&resolved);
    cmd.args(&harness.args)
        .envs(&harness.env)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return HarnessTestResult {
                ok: false,
                resolved_path: Some(resolved),
                agent_name: None,
                agent_version: None,
                protocol_version: None,
                elapsed_ms: started.elapsed().as_millis() as u64,
                message: format!("Failed to spawn `{trimmed_cmd}`: {err}"),
            };
        }
    };

    let Some(stdin) = child.stdin.take() else {
        let _ = child.kill();
        return HarnessTestResult {
            ok: false,
            resolved_path: Some(resolved),
            agent_name: None,
            agent_version: None,
            protocol_version: None,
            elapsed_ms: started.elapsed().as_millis() as u64,
            message: "Spawned ACP harness did not expose stdin.".to_string(),
        };
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return HarnessTestResult {
            ok: false,
            resolved_path: Some(resolved),
            agent_name: None,
            agent_version: None,
            protocol_version: None,
            elapsed_ms: started.elapsed().as_millis() as u64,
            message: "Spawned ACP harness did not expose stdout.".to_string(),
        };
    };
    let stderr = child.stderr.take();
    let stderr_tail: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    if let Some(stderr) = stderr {
        let tail = stderr_tail.clone();
        tokio::spawn(async move {
            let mut reader = futures::io::BufReader::new(stderr);
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line).await {
                if n == 0 {
                    break;
                }
                let trimmed = line.trim_end().to_string();
                if !trimmed.is_empty()
                    && let Ok(mut guard) = tail.lock()
                {
                    guard.push(trimmed);
                    if guard.len() > 8 {
                        guard.remove(0);
                    }
                }
                line.clear();
            }
        });
    }

    let transport = ByteStreams::new(stdin, stdout);
    let mut result = test_harness_connection_with_transport(
        transport,
        timeout,
        Some(resolved),
        Some(&stderr_tail),
    )
    .await;
    result.elapsed_ms = started.elapsed().as_millis() as u64;

    // Ensure the temporary probe subprocess is always terminated cleanly.
    let _ = child.kill();
    let _ = child.status().await;

    result
}

/// Runs an ACP v1 `initialize` handshake against any `ConnectTo<Client>` transport
/// (used both for real subprocess `ByteStreams` and in-memory mock ACP tests).
pub async fn test_harness_connection_with_transport<T>(
    transport: T,
    timeout: Duration,
    resolved_path: Option<PathBuf>,
    stderr_tail: Option<&Arc<Mutex<Vec<String>>>>,
) -> HarnessTestResult
where
    T: ConnectTo<Client> + Send + 'static,
{
    let started = Instant::now();
    let captured: Arc<Mutex<Option<(Option<String>, Option<String>, Option<String>)>>> =
        Arc::new(Mutex::new(None));
    let captured_inner = captured.clone();

    let outcome = tokio::time::timeout(timeout, async move {
        Client
            .v1()
            .name("orchestrator-probe")
            .connect_with(transport, move |connection: ConnectionTo<Agent>| async move {
                let init_req = InitializeRequest::new(ProtocolVersion::V1).client_info(
                    Implementation::new("orchestrator", env!("CARGO_PKG_VERSION")),
                );
                let init_resp = connection.send_request(init_req).block_task().await?;

                let mut agent_name = None;
                let mut agent_version = None;
                if let Some(info) = init_resp.agent_info {
                    if !info.name.trim().is_empty() {
                        agent_name = Some(info.name);
                    }
                    if !info.version.trim().is_empty() {
                        agent_version = Some(info.version);
                    }
                }
                let protocol_version = Some(format!("{}", init_resp.protocol_version));
                if let Ok(mut guard) = captured_inner.lock() {
                    *guard = Some((agent_name, agent_version, protocol_version));
                }
                Ok(())
            })
            .await
    })
    .await;

    let elapsed_ms = started.elapsed().as_millis() as u64;

    match outcome {
        Ok(Ok(())) => {
            let (agent_name, agent_version, protocol_version) = captured
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .unwrap_or((None, None, None));
            let display_agent = match (&agent_name, &agent_version) {
                (Some(name), Some(ver)) => format!("{name} v{ver}"),
                (Some(name), None) => name.clone(),
                _ => "ACP Agent".to_string(),
            };
            let proto = protocol_version
                .as_deref()
                .map(|p| format!(" (ACP v{p})"))
                .unwrap_or_default();
            HarnessTestResult {
                ok: true,
                resolved_path,
                agent_name,
                agent_version,
                protocol_version,
                elapsed_ms,
                message: format!("Connected to {display_agent}{proto} in {elapsed_ms} ms."),
            }
        }
        Ok(Err(err)) => {
            let tail = stderr_tail
                .and_then(|t| t.lock().ok())
                .filter(|lines| !lines.is_empty())
                .map(|lines| format!(" ({})", lines.join(" | ")))
                .unwrap_or_default();
            HarnessTestResult {
                ok: false,
                resolved_path,
                agent_name: None,
                agent_version: None,
                protocol_version: None,
                elapsed_ms,
                message: format!("ACP initialize handshake failed: {err}{tail}"),
            }
        }
        Err(_) => {
            let tail = stderr_tail
                .and_then(|t| t.lock().ok())
                .filter(|lines| !lines.is_empty())
                .map(|lines| format!(" ({})", lines.join(" | ")))
                .unwrap_or_default();
            HarnessTestResult {
                ok: false,
                resolved_path,
                agent_name: None,
                agent_version: None,
                protocol_version: None,
                elapsed_ms,
                message: format!(
                    "Timed out after {}s waiting for ACP initialize response.{tail}",
                    timeout.as_secs()
                ),
            }
        }
    }
}

/// Resolves an ACP harness command across `PATH` and common macOS/Linux user bin
/// directories (so GUI-launched apps find `~/.local/bin/agy`, Homebrew, etc.).
pub fn resolve_harness_command(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }

    let as_path = Path::new(trimmed);
    if as_path.is_absolute() || trimmed.contains(std::path::MAIN_SEPARATOR) {
        if let Some(rest) = trimmed.strip_prefix("~/")
            && let Some(home) = dirs::home_dir()
        {
            let expanded = home.join(rest);
            return expanded.is_file().then_some(expanded);
        }
        return as_path.is_file().then_some(as_path.to_path_buf());
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut fallback_dirs = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    if let Some(home) = dirs::home_dir() {
        fallback_dirs.push(home.join(".local/bin"));
        fallback_dirs.push(home.join(".cargo/bin"));
    }

    for dir in fallback_dirs {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::Channel;
    use agent_client_protocol::v1::schema::{
        AgentCapabilities, ContentChunk, InitializeResponse, NewSessionResponse, PromptResponse,
        SessionId, SessionModeId, SessionModeState, SetSessionModeResponse, ToolCallUpdateFields,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn sample_permission_options() -> Vec<PermissionOption> {
        vec![
            PermissionOption::new("allow-once", "Allow once", PermissionOptionKind::AllowOnce),
            PermissionOption::new("reject-once", "Reject", PermissionOptionKind::RejectOnce),
        ]
    }

    #[tokio::test]
    async fn acp_client_streams_thoughts_tools_and_text_across_turns() {
        let (client_ch, agent_ch) = Channel::duplex();

        tokio::spawn(async move {
            let _ = Agent
                .v1()
                .name("mock-agent")
                .on_receive_request(
                    async move |req: InitializeRequest, responder, _cx| {
                        responder.respond(
                            InitializeResponse::new(req.protocol_version)
                                .agent_capabilities(AgentCapabilities::new())
                                .agent_info(Implementation::new("mock-agent", "0.1.0")),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: NewSessionRequest, responder, _cx| {
                        responder.respond(NewSessionResponse::new(SessionId::new("sess-1")))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: PromptRequest, responder, cx| {
                        let prompt_text = req
                            .prompt
                            .first()
                            .map(extract_content_block_text)
                            .unwrap_or_default();

                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new("Thinking about repo...")),
                            )),
                        ));

                        let tc = ToolCall::new("tc-1", "Read Cargo.toml")
                            .kind(ToolKind::Read)
                            .status(ToolCallStatus::InProgress);
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::ToolCall(tc),
                        ));
                        let upd = ToolCallUpdate::new(
                            "tc-1",
                            ToolCallUpdateFields::new()
                                .status(ToolCallStatus::Completed)
                                .content(vec![ToolCallContent::from(ContentBlock::Text(
                                    TextContent::new("workspace members = 4"),
                                ))]),
                        );
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::ToolCallUpdate(upd),
                        ));

                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new("Echo: ")),
                            )),
                        ));
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                ContentBlock::Text(TextContent::new(prompt_text)),
                            )),
                        ));

                        responder.respond(PromptResponse::new(StopReason::EndTurn))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_ch)
                .await;
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = AcpSessionHandle::connect_with_transport(
            client_ch,
            PathBuf::from("/tmp"),
            PermissionMode::Edit,
            tx,
        );

        let init_ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for init")
            .expect("channel closed");
        assert!(matches!(
            init_ev,
            AcpEvent::Initialized {
                ref acp_session_id,
                agent_name: Some(ref name),
            } if acp_session_id == "sess-1" && name == "mock-agent"
        ));

        handle.send_prompt("hello acp".to_string()).unwrap();

        let mut text = String::new();
        let mut thoughts = String::new();
        let mut saw_tool_done = false;
        let mut stop_reason = None;

        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for turn events")
        {
            match ev {
                AcpEvent::TextDelta(t) => text.push_str(&t),
                AcpEvent::ThoughtDelta(t) => thoughts.push_str(&t),
                AcpEvent::ToolCallUpserted(tc) => {
                    if tc.id == "tc-1" && tc.status == ToolCallState::Completed {
                        saw_tool_done = true;
                        assert_eq!(tc.detail.as_deref(), Some("workspace members = 4"));
                    }
                }
                AcpEvent::TurnCompleted { stop_reason: sr } => {
                    stop_reason = Some(sr);
                    break;
                }
                AcpEvent::Error(e) => panic!("unexpected error: {e}"),
                _ => {}
            }
        }

        assert_eq!(thoughts, "Thinking about repo...");
        assert!(saw_tool_done);
        assert_eq!(text, "Echo: hello acp");
        assert_eq!(stop_reason.as_deref(), Some("end_turn"));

        handle.shutdown();
    }

    #[tokio::test]
    async fn acp_client_sends_cancel_notification_while_turn_in_flight() {
        let (client_ch, agent_ch) = Channel::duplex();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_for_agent = cancelled.clone();
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let cancel_tx = Arc::new(Mutex::new(Some(cancel_tx)));
        let cancel_rx = Arc::new(tokio::sync::Mutex::new(Some(cancel_rx)));

        tokio::spawn(async move {
            let cancel_tx_notif = cancel_tx.clone();
            let cancelled_notif = cancelled_for_agent.clone();
            let _ = Agent
                .v1()
                .name("slow-mock-agent")
                .on_receive_request(
                    async move |req: InitializeRequest, responder, _cx| {
                        responder.respond(
                            InitializeResponse::new(req.protocol_version)
                                .agent_capabilities(AgentCapabilities::new()),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: NewSessionRequest, responder, _cx| {
                        responder.respond(NewSessionResponse::new(SessionId::new("sess-cancel")))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_notification(
                    async move |_cancel: CancelNotification, _cx| {
                        cancelled_notif.store(true, Ordering::SeqCst);
                        if let Some(tx) = cancel_tx_notif.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |_req: PromptRequest, responder, _cx| {
                        let rx = cancel_rx.lock().await.take();
                        tokio::spawn(async move {
                            if let Some(rx) = rx {
                                let _ = rx.await;
                            }
                            let _ = responder.respond(PromptResponse::new(StopReason::Cancelled));
                        });
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_ch)
                .await;
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = AcpSessionHandle::connect_with_transport(
            client_ch,
            PathBuf::from("/tmp"),
            PermissionMode::Auto,
            tx,
        );

        let _ = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();

        handle.send_prompt("long running task".to_string()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        handle.cancel_turn().unwrap();

        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for cancelled completion")
            .expect("channel closed");
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(matches!(
            ev,
            AcpEvent::TurnCompleted { ref stop_reason } if stop_reason == "cancelled"
        ));

        handle.shutdown();
    }

    #[tokio::test]
    async fn permission_modes_enforce_plan_edit_and_auto_policies() {
        let (client_ch, agent_ch) = Channel::duplex();
        let seen_set_modes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let modes_log = seen_set_modes.clone();

        tokio::spawn(async move {
            let _ = Agent
                .v1()
                .name("perm-mock-agent")
                .on_receive_request(
                    async move |req: InitializeRequest, responder, _cx| {
                        responder.respond(
                            InitializeResponse::new(req.protocol_version)
                                .agent_capabilities(AgentCapabilities::new()),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: NewSessionRequest, responder, _cx| {
                        let modes = SessionModeState::new(
                            SessionModeId::new("default"),
                            vec![
                                SessionMode::new("plan", "Plan"),
                                SessionMode::new("default", "Ask"),
                                SessionMode::new("auto", "Auto"),
                            ],
                        );
                        responder.respond(
                            NewSessionResponse::new(SessionId::new("sess-perm")).modes(modes),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: SetSessionModeRequest, responder, _cx| {
                        modes_log.lock().unwrap().push(req.mode_id.to_string());
                        responder.respond(SetSessionModeResponse::new())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: PromptRequest, responder, cx| {
                        let prompt = req
                            .prompt
                            .first()
                            .map(extract_content_block_text)
                            .unwrap_or_default();

                        // Announce tool call first, then send permission request referencing its ID.
                        let kind = if prompt == "read" {
                            ToolKind::Read
                        } else {
                            ToolKind::Edit
                        };
                        let tc = ToolCall::new("tc-perm", format!("Action: {prompt}"))
                            .kind(kind)
                            .status(ToolCallStatus::Pending);
                        let _ = cx.send_notification(SessionNotification::new(
                            req.session_id.clone(),
                            SessionUpdate::ToolCall(tc),
                        ));

                        let perm_req = RequestPermissionRequest::new(
                            req.session_id.clone(),
                            ToolCallUpdate::new("tc-perm", ToolCallUpdateFields::new()),
                            sample_permission_options(),
                        );

                        let session_id = req.session_id.clone();
                        let cx_clone = cx.clone();
                        tokio::spawn(async move {
                            let resp = cx_clone
                                .send_request(perm_req)
                                .block_task()
                                .await
                                .expect("permission request failed");
                            let verdict = match resp.outcome {
                                RequestPermissionOutcome::Selected(sel) => {
                                    sel.option_id.to_string()
                                }
                                _ => "cancelled".to_string(),
                            };
                            let _ = cx_clone.send_notification(SessionNotification::new(
                                session_id,
                                SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                    ContentBlock::Text(TextContent::new(verdict)),
                                )),
                            ));
                            let _ = responder.respond(PromptResponse::new(StopReason::EndTurn));
                        });
                        Ok(())
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_ch)
                .await;
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = AcpSessionHandle::connect_with_transport(
            client_ch,
            PathBuf::from("/tmp"),
            PermissionMode::Plan,
            tx,
        );

        // Wait for Initialized
        let _ = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();

        // 1. Plan mode blocks Edit tool call automatically.
        handle.send_prompt("edit-file".to_string()).unwrap();
        let mut saw_blocked = false;
        let mut verdict = String::new();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AcpEvent::PermissionBlocked { title, kind } => {
                    assert_eq!(title, "Action: edit-file");
                    assert_eq!(kind, "edit");
                    saw_blocked = true;
                }
                AcpEvent::TextDelta(t) => verdict.push_str(&t),
                AcpEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert!(saw_blocked);
        assert_eq!(verdict, "reject-once");

        // 2. Plan mode still allows purely Read-only tool calls.
        handle.send_prompt("read".to_string()).unwrap();
        verdict.clear();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AcpEvent::TextDelta(t) => verdict.push_str(&t),
                AcpEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert_eq!(verdict, "allow-once");

        // 3. Switch live to Edit mode: should pause and emit PermissionRequested.
        handle.set_permission_mode(PermissionMode::Edit);
        handle.send_prompt("edit-supervised".to_string()).unwrap();
        verdict.clear();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AcpEvent::PermissionRequested(req) => {
                    assert_eq!(req.title, "Action: edit-supervised");
                    assert_eq!(req.kind, "edit");
                    assert_eq!(req.options.len(), 2);
                    // User clicks Allow!
                    let _ = req.reply_tx.send(Some("allow-once".to_string()));
                }
                AcpEvent::TextDelta(t) => verdict.push_str(&t),
                AcpEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert_eq!(verdict, "allow-once");

        // 4. Switch live to Auto mode: should auto-approve without prompting.
        handle.set_permission_mode(PermissionMode::Auto);
        handle.send_prompt("edit-auto".to_string()).unwrap();
        verdict.clear();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AcpEvent::PermissionRequested(_) => {
                    panic!("Auto mode must not prompt the user");
                }
                AcpEvent::TextDelta(t) => verdict.push_str(&t),
                AcpEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
        assert_eq!(verdict, "allow-once");

        // Confirm standard ACP SetSessionMode was synchronized for Plan -> Edit -> Auto.
        let modes = seen_set_modes.lock().unwrap().clone();
        assert_eq!(modes, vec!["plan", "default", "auto"]);

        handle.shutdown();
    }

    #[tokio::test]
    async fn test_harness_connection_succeeds_against_mock_acp_server() {
        let (client_ch, agent_ch) = Channel::duplex();

        tokio::spawn(async move {
            let _ = Agent
                .v1()
                .name("probe-mock-agent")
                .on_receive_request(
                    async move |req: InitializeRequest, responder, _cx| {
                        responder.respond(
                            InitializeResponse::new(req.protocol_version)
                                .agent_capabilities(AgentCapabilities::new())
                                .agent_info(Implementation::new("Mock ACP Server", "2.4.1")),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_ch)
                .await;
        });

        let result = test_harness_connection_with_transport(
            client_ch,
            Duration::from_secs(5),
            Some(PathBuf::from("/usr/local/bin/mock-acp")),
            None,
        )
        .await;

        assert!(result.ok, "expected handshake ok, got: {}", result.message);
        assert_eq!(result.agent_name.as_deref(), Some("Mock ACP Server"));
        assert_eq!(result.agent_version.as_deref(), Some("2.4.1"));
        assert!(result.protocol_version.is_some());
        assert!(result.message.contains("Mock ACP Server v2.4.1"));
    }

    #[tokio::test]
    async fn test_harness_connection_reports_timeout_and_missing_binary() {
        let missing = HarnessConfig {
            id: "missing".to_string(),
            name: "Missing".to_string(),
            command: "definitely-nonexistent-acp-binary-xyz".to_string(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
        };
        let missing_res = test_harness_connection(&missing).await;
        assert!(!missing_res.ok);
        assert!(missing_res.message.contains("not found"));

        // Stalled transport should time out cleanly.
        let (client_ch, _held_agent_ch) = Channel::duplex();
        let timeout_res = test_harness_connection_with_transport(
            client_ch,
            Duration::from_millis(120),
            None,
            None,
        )
        .await;
        assert!(!timeout_res.ok);
        assert!(timeout_res.message.contains("Timed out"));
    }

    #[tokio::test]
    async fn acp_client_exposes_restores_and_switches_models_and_effort_via_config_options() {
        use agent_client_protocol::v1::schema::{
            SessionConfigSelect, SessionConfigSelectOption, SetSessionConfigOptionResponse,
        };

        let (client_ch, agent_ch) = Channel::duplex();
        let current_model = Arc::new(Mutex::new("gemini-2.5-flash".to_string()));
        let current_effort = Arc::new(Mutex::new("medium".to_string()));
        let model_for_new = current_model.clone();
        let effort_for_new = current_effort.clone();
        let model_for_set = current_model.clone();
        let effort_for_set = current_effort.clone();

        let make_options = |active_model: &str, active_effort: &str| {
            let model_select = SessionConfigSelect::new(
                SessionConfigValueId::new(active_model),
                SessionConfigSelectOptions::Ungrouped(vec![
                    SessionConfigSelectOption::new("gemini-2.5-flash", "Gemini 2.5 Flash"),
                    SessionConfigSelectOption::new("gemini-2.5-pro", "Gemini 2.5 Pro"),
                    SessionConfigSelectOption::new("claude-sonnet-4", "Claude Sonnet 4"),
                ]),
            );
            let effort_select = SessionConfigSelect::new(
                SessionConfigValueId::new(active_effort),
                SessionConfigSelectOptions::Ungrouped(vec![
                    SessionConfigSelectOption::new("low", "Low"),
                    SessionConfigSelectOption::new("medium", "Medium"),
                    SessionConfigSelectOption::new("high", "High"),
                ]),
            );
            vec![
                SessionConfigOption::new("model", "Model", SessionConfigKind::Select(model_select))
                    .category(SessionConfigOptionCategory::Model),
                SessionConfigOption::new(
                    "effort",
                    "Reasoning Effort",
                    SessionConfigKind::Select(effort_select),
                )
                .category(SessionConfigOptionCategory::ThoughtLevel),
            ]
        };

        tokio::spawn(async move {
            let _ = Agent
                .v1()
                .name("model-mock-agent")
                .on_receive_request(
                    async move |req: InitializeRequest, responder, _cx| {
                        responder.respond(
                            InitializeResponse::new(req.protocol_version)
                                .agent_capabilities(AgentCapabilities::new()),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |_req: NewSessionRequest, responder, _cx| {
                        let m = model_for_new.lock().unwrap().clone();
                        let e = effort_for_new.lock().unwrap().clone();
                        responder.respond(
                            NewSessionResponse::new(SessionId::new("sess-models"))
                                .config_options(make_options(&m, &e)),
                        )
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: SetSessionConfigOptionRequest, responder, _cx| {
                        if let SessionConfigOptionValue::ValueId { value } = req.value {
                            match req.config_id.to_string().as_str() {
                                "model" => *model_for_set.lock().unwrap() = value.to_string(),
                                "effort" => *effort_for_set.lock().unwrap() = value.to_string(),
                                _ => {}
                            }
                        }
                        let m = model_for_set.lock().unwrap().clone();
                        let e = effort_for_set.lock().unwrap().clone();
                        responder.respond(SetSessionConfigOptionResponse::new(make_options(&m, &e)))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_to(agent_ch)
                .await;
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        // Ask client to restore both `gemini-2.5-pro` and `high` effort automatically.
        let handle = AcpSessionHandle::connect_with_transport_and_prefs(
            client_ch,
            PathBuf::from("/tmp"),
            PermissionMode::Edit,
            Some("gemini-2.5-pro".to_string()),
            Some("high".to_string()),
            tx,
        );

        let mut initial_opts = None;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if let AcpEvent::ConfigOptionsUpdated(opts) = ev {
                initial_opts = Some(opts);
                break;
            }
        }
        let opts = initial_opts.expect("should emit config options after init");
        assert_eq!(opts.len(), 2);
        assert_eq!(opts[0].category, SessionConfigCategory::Model);
        assert_eq!(opts[0].current_value, "gemini-2.5-pro");
        assert_eq!(opts[1].category, SessionConfigCategory::ThoughtLevel);
        assert_eq!(opts[1].current_value, "high");
        assert_eq!(opts[1].current_choice_name(), "High");

        // Now live-switch effort to Low.
        handle
            .set_config_option("effort".to_string(), "low".to_string())
            .unwrap();

        let switched_ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match switched_ev {
            AcpEvent::ConfigOptionsUpdated(updated) => {
                assert_eq!(updated[1].current_value, "low");
                assert_eq!(updated[1].current_choice_name(), "Low");
            }
            other => panic!("expected ConfigOptionsUpdated, got {other:?}"),
        }

        handle.shutdown();
    }
}
