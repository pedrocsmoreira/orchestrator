use crate::command_palette::{
    CommandPalette, CommandPaletteEvent, PaletteAction, PaletteCommand,
};
use crate::icons::{
    ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CODE, ICON_DIFF, ICON_EXTERNAL_TERMINAL,
    ICON_FOLDER, ICON_FOLDER_PLUS, ICON_MENU, ICON_MODE_AUTO, ICON_MODE_EDIT, ICON_MODE_PLAN,
    ICON_REFRESH, ICON_SEND, ICON_SETTINGS, ICON_SQUARE_PEN, ICON_STOP, ICON_TERMINAL_PANEL,
    ICON_TRASH, ICON_UPDATE,
};
use crate::launchers;
use crate::modals::{
    AddProjectEvent, AddProjectModal, DeleteSessionEvent, DeleteSessionModal, NewAgentEvent,
    NewAgentModal, RenameSessionEvent, RenameSessionModal,
};
use crate::notifications::send_native_notification;
use crate::onboarding::{OnboardingEvent, OnboardingWizard};
use crate::settings::{SettingsEvent, SettingsTab, SettingsView};
use crate::terminal_view::TerminalView;
use crate::theme::{
    DIFF_DEFAULT_WIDTH, DIFF_MAX_WIDTH, DIFF_MIN_WIDTH, HEADER_HEIGHT, SIDEBAR_DEFAULT_WIDTH,
    SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, TERMINAL_DEFAULT_HEIGHT, TERMINAL_MAX_HEIGHT,
    TERMINAL_MIN_HEIGHT, Theme, mono_font_family, ui_font_family,
};
use crate::ui::{
    ButtonSize, ButtonVariant, PreparedMarkdown, TabOption, TextArea, TextAreaEvent, TextInput,
    TextInputEvent, button, icon_button, mode_badge, render_markdown, render_prepared_markdown,
    status_badge, tab_bar, tag,
};
use gpui::{
    Animation, AnimationExt, App, ClipboardItem, Context, CursorStyle, Entity, FocusHandle,
    Focusable, IntoElement, KeyBinding, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollEvent, ScrollHandle, SharedString, Window, WindowAppearance, actions, div, point,
    prelude::*, px, svg,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use orchestrator_host::LocalHost;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AgentStatus, AppConfig, ChatMessage, ChatMessageRole,
    DiffBundle, DiffLineKind, FileChangeStatus, HostInfo, PendingPermission, PermissionMode,
    ProjectId, ProjectSummary, SessionConfigCategory, SessionEvent, SessionSelectOption,
    TerminalId, TerminalSummary, ThemeMode, ToolCallState, TurnCheckpoint, UpdateStatus,
    display_version,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

actions!(
    orchestrator_shell,
    [
        ToggleSidebar,
        ToggleDiffPanel,
        ToggleTerminal,
        OpenSettings,
        OpenCommandPalette,
        CloseModal,
        CloseWindow,
        Quit,
    ]
);

pub fn bind_shell_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-shift-d", ToggleDiffPanel, None),
        KeyBinding::new("cmd-j", ToggleTerminal, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-k", OpenCommandPalette, None),
        KeyBinding::new("escape", CloseModal, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffTab {
    Turn,
    Branch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeTarget {
    Sidebar,
    DiffPanel,
    TerminalDrawer,
}

#[derive(Debug, Clone, Copy)]
struct ResizeState {
    target: ResizeTarget,
    start_coord: f32,
    start_size: f32,
}

#[derive(Clone)]
enum ActiveModal {
    Settings(Entity<SettingsView>),
    AddProject(Entity<AddProjectModal>),
    NewAgent(Entity<NewAgentModal>),
    DeleteSession(Entity<DeleteSessionModal>),
    RenameSession(Entity<RenameSessionModal>),
    CommandPalette(Entity<CommandPalette>),
    ConfirmUpdateRestart {
        version: String,
        active_count: usize,
    },
}

#[derive(Debug, Clone)]
struct NoticeBanner {
    is_error: bool,
    message: SharedString,
}

const STREAM_TICK_INTERVAL: Duration = Duration::from_millis(16);
const STREAM_PACE_MODE: StreamPaceMode = StreamPaceMode::Word;
const MAX_WORD_STEP_CHARS: usize = 18;
const WORD_DELIMITER_BREAK_MIN_CHARS: usize = 12;
const EVENT_BATCH_LIMIT: usize = 256;
const SMOOTH_SCROLL_SETTLE_TICKS: u8 = 3;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamPaceMode {
    Word,
    Char,
}

#[derive(Debug, Clone)]
struct StreamCursorState {
    session_id: AgentSessionId,
    /// Displayed byte offset into `ChatMessage.text` (always a valid UTF-8 char boundary).
    displayed_bytes: usize,
    /// Fractional step accumulator for smooth sub-frame / multi-frame cadence.
    step_budget: f32,
}

#[derive(Debug, Clone)]
struct CachedMarkdown {
    prepared: PreparedMarkdown,
    is_final: bool,
}

#[derive(Clone)]
struct TerminalTabEntry {
    summary: TerminalSummary,
    view: Entity<TerminalView>,
}

pub struct OrchestratorShell {
    host: Arc<LocalHost>,
    host_info: HostInfo,
    config: AppConfig,
    projects: Vec<ProjectSummary>,
    sessions: Vec<AgentSessionSummary>,
    active_session_id: Option<AgentSessionId>,
    messages: HashMap<AgentSessionId, Vec<ChatMessage>>,
    session_config_options: HashMap<AgentSessionId, Vec<SessionSelectOption>>,
    pending_permissions: HashMap<AgentSessionId, Vec<PendingPermission>>,
    turns: HashMap<AgentSessionId, Vec<TurnCheckpoint>>,
    selected_turn: HashMap<AgentSessionId, usize>,
    active_diff: DiffBundle,
    selected_diff_file: Option<String>,
    expanded_thoughts: HashSet<Uuid>,
    expanded_tools: HashSet<String>,
    chat_scroll_handle: ScrollHandle,
    chat_auto_scroll: bool,
    chat_scroll_pending: bool,
    chat_smooth_scroll_active: bool,
    chat_scroll_settle_ticks: u8,
    chat_user_scrolled: bool,
    stream_cursors: HashMap<Uuid, StreamCursorState>,
    stream_anim_running: bool,
    markdown_cache: HashMap<Uuid, CachedMarkdown>,
    copied_code_block: Option<(String, u64)>,
    copy_feedback_nonce: u64,

    focus_handle: FocusHandle,
    composer: Entity<TextArea>,
    commit_input: Entity<TextInput>,
    onboarding_wizard: Option<Entity<OnboardingWizard>>,
    active_modal: Option<ActiveModal>,
    permission_menu_open: bool,
    open_config_menu: Option<String>,
    window_appearance: WindowAppearance,
    theme: Theme,

    sidebar_open: bool,
    sidebar_width: Pixels,
    collapsed_projects: HashSet<ProjectId>,
    hovered_project: Option<ProjectId>,
    hovered_session: Option<AgentSessionId>,

    diff_open: bool,
    diff_width: Pixels,
    diff_tab: DiffTab,

    terminal_open: bool,
    terminal_height: Pixels,
    session_terminals: HashMap<AgentSessionId, Vec<TerminalTabEntry>>,
    active_terminal_for_session: HashMap<AgentSessionId, TerminalId>,

    active_resize: Option<ResizeState>,
    notice: Option<NoticeBanner>,
    update_status: UpdateStatus,
    auto_download_on_available: bool,
    boot_auto_restart_pending: bool,
    boot_update_splash: bool,
    update_banner_dismissed_version: Option<String>,
}

impl OrchestratorShell {
    pub fn new(
        host: Arc<LocalHost>,
        projects: Vec<ProjectSummary>,
        sessions: Vec<AgentSessionSummary>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let host_info = host.info().clone();
        let config = host.config_snapshot();
        let window_appearance = window.appearance();
        let theme = Theme::resolve(config.theme, window_appearance);
        let active_session_id = sessions.first().map(|s| s.id);

        let mut messages = HashMap::new();
        let mut pending_permissions = HashMap::new();
        let mut turns = HashMap::new();
        let mut selected_turn = HashMap::new();
        for session in &sessions {
            messages.insert(session.id, host.messages_snapshot(session.id));
            let perms = host.pending_permissions_snapshot(session.id);
            if !perms.is_empty() {
                pending_permissions.insert(session.id, perms);
            }
            let session_turns = host.turns_snapshot(session.id);
            if let Some(last) = session_turns.last() {
                selected_turn.insert(session.id, last.turn_number);
            }
            turns.insert(session.id, session_turns);
        }

        let initial_diff = active_session_id
            .and_then(|sid| host.get_branch_diff_sync(sid).ok())
            .unwrap_or_default();

        let composer = cx.new(|cx| {
            TextArea::new(
                "Prompt agent via ACP (Enter to send, Shift+Enter for newline)...",
                theme,
                cx,
            )
        });

        let commit_input = cx.new(|cx| TextInput::new("Commit message…", theme, cx));

        cx.subscribe(&composer, |this, _input, event: &TextAreaEvent, cx| {
            if let TextAreaEvent::Submit(text) = event {
                this.submit_prompt(text.clone(), cx);
            }
        })
        .detach();

        cx.subscribe(&commit_input, |this, _input, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submit(msg) = event {
                this.commit_active_worktree(msg.clone(), cx);
            }
        })
        .detach();

        // Subscribe to real-time ACP & worktree events from LocalHost.
        // Coalesce bursts of immediately-queued events before triggering a single UI update.
        let events_rx = host.subscribe_events();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = events_rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < EVENT_BATCH_LIMIT {
                    match events_rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let updated = cx.update(|cx| {
                    this.update(cx, |shell, cx| {
                        let mut should_notify = false;
                        for event in batch {
                            if shell.apply_host_event(event, cx) {
                                should_notify = true;
                            }
                        }
                        if should_notify {
                            cx.notify();
                        }
                    })
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Subscribe to live application update status events from LocalHost.
        let update_rx = host.subscribe_update_status();
        cx.spawn(async move |this, cx| {
            while let Ok(status) = update_rx.recv().await {
                let updated = cx.update(|cx| {
                    this.update(cx, |shell, cx| {
                        shell.handle_update_status(status, cx);
                    })
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        let initial_update_status = host.update_status_snapshot();
        let needs_onboarding = !config.onboarding_completed;
        let auto_update_enabled = config.updates.auto_update;

        let mut shell = Self {
            host,
            host_info,
            config,
            projects,
            sessions,
            active_session_id,
            messages,
            session_config_options: HashMap::new(),
            pending_permissions,
            turns,
            selected_turn,
            active_diff: initial_diff,
            selected_diff_file: None,
            expanded_thoughts: HashSet::new(),
            expanded_tools: HashSet::new(),
            chat_scroll_handle: ScrollHandle::new(),
            chat_auto_scroll: true,
            chat_scroll_pending: active_session_id.is_some(),
            chat_smooth_scroll_active: false,
            chat_scroll_settle_ticks: 0,
            chat_user_scrolled: false,
            stream_cursors: HashMap::new(),
            stream_anim_running: false,
            markdown_cache: HashMap::new(),
            copied_code_block: None,
            copy_feedback_nonce: 0,
            focus_handle: cx.focus_handle(),
            composer,
            commit_input,
            onboarding_wizard: None,
            active_modal: None,
            permission_menu_open: false,
            open_config_menu: None,
            window_appearance,
            theme,
            sidebar_open: true,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            collapsed_projects: HashSet::new(),
            hovered_project: None,
            hovered_session: None,
            diff_open: false,
            diff_width: DIFF_DEFAULT_WIDTH,
            diff_tab: DiffTab::Branch,
            terminal_open: false,
            terminal_height: TERMINAL_DEFAULT_HEIGHT,
            session_terminals: HashMap::new(),
            active_terminal_for_session: HashMap::new(),
            active_resize: None,
            notice: None,
            update_status: initial_update_status,
            auto_download_on_available: auto_update_enabled,
            boot_auto_restart_pending: auto_update_enabled,
            boot_update_splash: !needs_onboarding,
            update_banner_dismissed_version: None,
        };

        if needs_onboarding {
            shell.launch_onboarding_wizard(false, cx);
        } else if let Some(sid) = active_session_id {
            if shell.terminal_open {
                shell.ensure_terminal_for_session(sid, cx);
            }
            let _ = shell.host.connect_session_sync(sid);
        }

        // Live OS appearance detection (macOS Light/Dark mode transitions).
        cx.observe_window_appearance(window, |this, window, cx| {
            this.window_appearance = window.appearance();
            this.refresh_theme(cx);
        })
        .detach();

        // Always check for updates on app boot while showing the boot update splash.
        // Pass `silent_on_error = false` so any failure is recorded for Settings -> Updates
        // while `handle_update_status` automatically dismisses the splash if offline.
        let _ = shell.host.check_for_updates_async(false);

        // Safety timeout: never trap the user on the boot splash if the network hangs.
        if !needs_onboarding {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(4))
                    .await;
                let _ = cx.update(|cx| {
                    this.update(cx, |shell, cx| {
                        if shell.boot_update_splash
                            && matches!(
                                shell.update_status,
                                UpdateStatus::Idle | UpdateStatus::Checking
                            )
                        {
                            shell.boot_update_splash = false;
                            cx.notify();
                        }
                    })
                });
            })
            .detach();
        }

        // Periodic 6-hour background re-check (stages quietly if auto-update is enabled,
        // never force-restarting mid-session).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(6 * 60 * 60))
                    .await;
                let keep_going = cx.update(|cx| {
                    this.update(cx, |shell, _| {
                        shell.boot_auto_restart_pending = false;
                        shell.auto_download_on_available = shell.config.updates.auto_update;
                        let _ = shell.host.check_for_updates_async(true);
                    })
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        shell
    }

    fn launch_onboarding_wizard(&mut self, can_cancel: bool, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let theme = self.theme;
        let wizard = cx.new(|cx| OnboardingWizard::new(host, theme, can_cancel, cx));

        cx.subscribe(&wizard, |this, _, event: &OnboardingEvent, cx| match event {
            OnboardingEvent::Completed(new_config) => {
                this.config = new_config.clone();
                this.projects = this.host.projects_snapshot();
                this.sessions = this.host.sessions_snapshot();
                this.onboarding_wizard = None;
                this.refresh_theme(cx);
                if let Some(sid) = this.active_session_id {
                    if this.terminal_open {
                        this.ensure_terminal_for_session(sid, cx);
                    }
                    let _ = this.host.connect_session_sync(sid);
                }
                this.set_info_notice("Setup complete — configuration saved.", cx);
            }
            OnboardingEvent::Cancelled => {
                this.onboarding_wizard = None;
                cx.notify();
            }
        })
        .detach();

        self.active_modal = None;
        self.onboarding_wizard = Some(wizard);
        cx.notify();
    }

    pub fn composer_focus_handle(&self, cx: &App) -> FocusHandle {
        if let Some(wizard) = &self.onboarding_wizard {
            return wizard.focus_handle(cx);
        }
        self.composer.focus_handle(cx)
    }

    fn apply_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let new_theme = Theme::resolve(mode, self.window_appearance);
        self.theme = new_theme;
        self.composer
            .update(cx, |composer, cx| composer.set_theme(new_theme, cx));
        self.commit_input
            .update(cx, |input, cx| input.set_theme(new_theme, cx));
        for tabs in self.session_terminals.values() {
            for entry in tabs {
                entry
                    .view
                    .update(cx, |term, cx| term.set_theme(new_theme, cx));
            }
        }
        if let Some(wizard) = &self.onboarding_wizard {
            wizard.update(cx, |w, cx| w.set_theme(new_theme, cx));
        }
        if let Some(modal) = &self.active_modal {
            match modal {
                ActiveModal::Settings(v) => v.update(cx, |m, cx| m.set_theme(new_theme, cx)),
                ActiveModal::AddProject(v) => v.update(cx, |m, cx| m.set_theme(new_theme, cx)),
                ActiveModal::NewAgent(v) => v.update(cx, |m, cx| m.set_theme(new_theme, cx)),
                ActiveModal::DeleteSession(v) => v.update(cx, |m, cx| m.set_theme(new_theme, cx)),
                ActiveModal::RenameSession(v) => v.update(cx, |m, cx| m.set_theme(new_theme, cx)),
                ActiveModal::CommandPalette(v) => v.update(cx, |m, cx| m.set_theme(new_theme, cx)),
                ActiveModal::ConfirmUpdateRestart { .. } => {}
            }
        }
        cx.notify();
    }

    fn refresh_theme(&mut self, cx: &mut Context<Self>) {
        self.apply_theme_mode(self.config.theme, cx);
    }

    fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.config.theme = mode;
        if let Err(err) = self.host.save_config_sync(self.config.clone()) {
            self.set_error_notice(format!("Failed to save theme preference: {err}"), cx);
        }
        self.refresh_theme(cx);
        self.set_info_notice(
            format!("Theme set to {} ({}).", mode.label(), mode.description()),
            cx,
        );
    }

    /// Applies a single host event and returns `true` if `OrchestratorShell` should re-render.
    fn apply_host_event(&mut self, event: SessionEvent, cx: &mut Context<Self>) -> bool {
        let mut should_notify = true;
        match event {
            SessionEvent::StatusChanged { session_id, status } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    session.status = status;
                    session.updated_at = now_epoch_millis();
                }
            }
            SessionEvent::SessionUpdated {
                session_id,
                is_dirty,
                changed_files,
            } => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    session.is_dirty = is_dirty;
                    session.changed_files = changed_files;
                }
            }
            SessionEvent::ConfigOptionsUpdated {
                session_id,
                options,
                model_id,
                model_name,
                effort_id,
                effort_name,
            } => {
                self.session_config_options.insert(session_id, options);
                if (model_id.is_some() || effort_id.is_some())
                    && let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
                {
                    if model_id.is_some() {
                        session.model_id = model_id;
                        session.model_name = model_name;
                    }
                    if effort_id.is_some() {
                        session.effort_id = effort_id;
                        session.effort_name = effort_name;
                    }
                }
            }
            SessionEvent::MessageAdded {
                session_id,
                message,
            } => {
                if message.role != ChatMessageRole::System
                    && let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
                {
                    session.updated_at = now_epoch_millis();
                }
                let is_active = self.active_session_id == Some(session_id);
                let msg_id = message.id;
                let is_streaming = message.is_streaming;
                let initial_len = message.text.len();
                let list = self.messages.entry(session_id).or_default();
                if !list.iter().any(|m| m.id == msg_id) {
                    if message.role == ChatMessageRole::System {
                        let insert_pos = list
                            .iter()
                            .rposition(|m| m.role == ChatMessageRole::System)
                            .map(|idx| idx + 1)
                            .unwrap_or(0);
                        list.insert(insert_pos, message);
                    } else {
                        list.push(message);
                    }
                    if is_active && is_streaming {
                        self.stream_cursors.insert(
                            msg_id,
                            StreamCursorState {
                                session_id,
                                displayed_bytes: initial_len,
                                step_budget: if initial_len == 0 { 1.0 } else { 0.0 },
                            },
                        );
                    }
                }
                if is_active {
                    self.request_smooth_scroll_if_sticky(cx);
                } else {
                    should_notify = false;
                }
            }
            SessionEvent::AssistantTextDelta {
                session_id,
                message_id,
                delta,
            } => {
                let is_active = self.active_session_id == Some(session_id);
                let mut prev_len = 0;
                let mut new_len = 0;
                let mut found = false;
                if let Some(list) = self.messages.get_mut(&session_id)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    prev_len = msg.text.len();
                    msg.text.push_str(&delta);
                    new_len = msg.text.len();
                    found = true;
                }

                if is_active && found && new_len > prev_len {
                    let cursor = self
                        .stream_cursors
                        .entry(message_id)
                        .or_insert_with(|| StreamCursorState {
                            session_id,
                            displayed_bytes: prev_len,
                            step_budget: if prev_len == 0 { 1.0 } else { 0.0 },
                        });
                    // Reveal the very first word immediately so there is zero first-token delay.
                    if cursor.displayed_bytes == 0 {
                        if let Some(list) = self.messages.get(&session_id)
                            && let Some(msg) = list.iter().find(|m| m.id == message_id)
                        {
                            let next =
                                advance_stream_cursor(&msg.text, 0, STREAM_PACE_MODE, 1);
                            if next > 0 {
                                cursor.displayed_bytes = next;
                                cursor.step_budget = 0.0;
                                self.request_smooth_scroll_if_sticky(cx);
                                should_notify = true;
                            } else {
                                should_notify = false;
                            }
                        } else {
                            should_notify = false;
                        }
                    } else {
                        // Let the 60fps animation loop reveal words smoothly instead of
                        // forcing an immediate raw-chunk re-render.
                        should_notify = false;
                    }
                    self.ensure_stream_animation_running(cx);
                } else {
                    if !is_active {
                        self.stream_cursors.remove(&message_id);
                    }
                    should_notify = false;
                }
            }
            SessionEvent::AssistantThoughtDelta {
                session_id,
                message_id,
                delta,
            } => {
                if let Some(list) = self.messages.get_mut(&session_id)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.thoughts.push_str(&delta);
                }
                if self.active_session_id == Some(session_id) {
                    self.request_smooth_scroll_if_sticky(cx);
                } else {
                    should_notify = false;
                }
            }
            SessionEvent::ToolCallUpserted {
                session_id,
                message_id,
                tool_call,
            } => {
                if let Some(list) = self.messages.get_mut(&session_id)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.upsert_tool_call(tool_call);
                }
                if self.active_session_id == Some(session_id) {
                    self.request_smooth_scroll_if_sticky(cx);
                } else {
                    should_notify = false;
                }
            }
            SessionEvent::TurnCompleted {
                session_id,
                message_id,
                stop_reason,
            } => {
                let mut preview = String::new();
                let mut text_len = 0;
                if let Some(list) = self.messages.get_mut(&session_id)
                    && let Some(msg) = list.iter_mut().find(|m| m.id == message_id)
                {
                    msg.is_streaming = false;
                    msg.stop_reason = Some(stop_reason.clone());
                    text_len = msg.text.len();
                    preview = msg.text.trim().to_string();
                }
                self.pending_permissions.remove(&session_id);
                let is_active = self.active_session_id == Some(session_id);
                if stop_reason == "cancelled" || !is_active {
                    self.stream_cursors.remove(&message_id);
                } else if let Some(cursor) = self.stream_cursors.get(&message_id) {
                    if cursor.displayed_bytes >= text_len {
                        self.stream_cursors.remove(&message_id);
                    } else {
                        // Let the boosted finish pace smoothly reveal any remaining tail.
                        self.ensure_stream_animation_running(cx);
                    }
                }
                if is_active {
                    self.notice = None;
                    self.request_smooth_scroll_if_sticky(cx);
                }
                if stop_reason != "cancelled" && self.should_notify_for_session(session_id, cx) {
                    let session_name = self.session_display_name(session_id);
                    let body = if preview.is_empty() {
                        "Agent finished its turn.".to_string()
                    } else {
                        truncate_notification_text(&preview, 120)
                    };
                    send_native_notification(
                        "Orchestrator — Turn Complete".to_string(),
                        Some(session_name),
                        body,
                    );
                }
            }
            SessionEvent::TurnCheckpointRecorded {
                session_id,
                checkpoint,
            } => {
                let turn_num = checkpoint.turn_number;
                let list = self.turns.entry(session_id).or_default();
                if !list.iter().any(|t| t.turn_number == turn_num) {
                    list.push(checkpoint);
                }
                self.selected_turn.insert(session_id, turn_num);
                if self.active_session_id == Some(session_id) {
                    self.reload_active_diff();
                } else {
                    should_notify = false;
                }
            }
            SessionEvent::DiffUpdated { session_id } => {
                if self.active_session_id == Some(session_id) {
                    self.reload_active_diff();
                } else {
                    should_notify = false;
                }
            }
            SessionEvent::PermissionRequested { request } => {
                let sid = request.session_id;
                let perm_title = request.title.clone();
                let perm_kind = request.kind.clone();
                let list = self.pending_permissions.entry(sid).or_default();
                let inserted = !list.iter().any(|p| p.request_id == request.request_id);
                if inserted {
                    list.push(request);
                }
                if self.active_session_id == Some(sid) {
                    self.request_smooth_scroll_if_sticky(cx);
                }
                if inserted && self.should_notify_for_session(sid, cx) {
                    let session_name = self.session_display_name(sid);
                    send_native_notification(
                        "Orchestrator — Approval Needed".to_string(),
                        Some(session_name),
                        format!("{perm_title} ({perm_kind})"),
                    );
                }
            }
            SessionEvent::PermissionResolved {
                session_id,
                request_id,
                approved,
                label,
            } => {
                if let Some(list) = self.pending_permissions.get_mut(&session_id) {
                    list.retain(|p| p.request_id != request_id);
                    if list.is_empty() {
                        self.pending_permissions.remove(&session_id);
                    }
                }
                if self.active_session_id == Some(session_id) {
                    self.notice = Some(NoticeBanner {
                        is_error: false,
                        message: format!(
                            "Permission {}: {label}",
                            if approved { "approved" } else { "rejected" }
                        )
                        .into(),
                    });
                }
            }
            SessionEvent::PermissionBlocked {
                session_id,
                title,
                kind,
            } => {
                if self.active_session_id == Some(session_id) {
                    self.notice = Some(NoticeBanner {
                        is_error: false,
                        message: format!(
                            "Plan mode blocked `{title}` ({kind}) — switch to Edit or Auto to allow edits."
                        )
                        .into(),
                    });
                }
            }
            SessionEvent::TerminalOutput {
                session_id,
                terminal_id,
                data,
            } => {
                if let Some(tabs) = self.session_terminals.get(&session_id)
                    && let Some(entry) = tabs.iter().find(|t| t.summary.id == terminal_id)
                {
                    entry.view.update(cx, |view, cx| {
                        view.feed_output(&data, cx);
                    });
                }
                // TerminalView notifies itself; no need to re-render the entire shell.
                should_notify = false;
            }
            SessionEvent::TerminalExited {
                session_id,
                terminal_id,
                exit_code,
            } => {
                if let Some(tabs) = self.session_terminals.get(&session_id)
                    && let Some(entry) = tabs.iter().find(|t| t.summary.id == terminal_id)
                {
                    entry.view.update(cx, |view, cx| {
                        view.mark_exited(exit_code, cx);
                    });
                }
            }
            SessionEvent::Error {
                session_id,
                message,
            } => {
                if self.active_session_id == Some(session_id) {
                    self.notice = Some(NoticeBanner {
                        is_error: true,
                        message: message.into(),
                    });
                }
            }
        }
        should_notify
    }

    fn active_session(&self) -> Option<&AgentSessionSummary> {
        let id = self.active_session_id?;
        self.sessions.iter().find(|s| s.id == id)
    }

    fn session_display_name(&self, session_id: AgentSessionId) -> String {
        self.sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Agent".to_string())
    }

    fn should_notify_for_session(&self, session_id: AgentSessionId, cx: &App) -> bool {
        if !self.config.notifications_enabled {
            return false;
        }
        let app_focused = cx.active_window().is_some();
        !app_focused || self.active_session_id != Some(session_id)
    }

    fn set_info_notice(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(NoticeBanner {
            is_error: false,
            message: msg.into(),
        });
        cx.notify();
    }

    fn set_error_notice(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(NoticeBanner {
            is_error: true,
            message: msg.into(),
        });
        cx.notify();
    }

    fn submit_prompt(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            self.set_error_notice(
                "Create or select an agent worktree first before messaging.",
                cx,
            );
            return;
        };

        self.notice = None;
        self.force_scroll_chat_to_bottom();
        if let Err(err) = self.host.send_prompt_sync(session_id, text) {
            self.set_error_notice(err.to_string(), cx);
        } else {
            cx.notify();
        }
    }

    fn request_smooth_scroll_if_sticky(&mut self, cx: &mut Context<Self>) {
        if self.chat_auto_scroll && !self.chat_user_scrolled && !self.chat_scroll_pending {
            self.chat_smooth_scroll_active = true;
            self.chat_scroll_settle_ticks = SMOOTH_SCROLL_SETTLE_TICKS;
            self.ensure_stream_animation_running(cx);
        }
    }

    fn force_scroll_chat_to_bottom(&mut self) {
        self.chat_auto_scroll = true;
        self.chat_scroll_pending = true;
        self.chat_smooth_scroll_active = false;
        self.chat_scroll_settle_ticks = 0;
        self.chat_user_scrolled = false;
    }

    fn ensure_stream_animation_running(&mut self, cx: &mut Context<Self>) {
        if self.stream_anim_running {
            return;
        }
        self.stream_anim_running = true;
        cx.spawn(async move |this, cx| {
            let mut last_tick = Instant::now();
            loop {
                cx.background_executor().timer(STREAM_TICK_INTERVAL).await;
                let now = Instant::now();
                let dt = now
                    .saturating_duration_since(last_tick)
                    .as_secs_f32()
                    .clamp(0.004, 0.050);
                last_tick = now;

                let keep_running = cx.update(|cx| {
                    this.update(cx, |shell, cx| shell.tick_stream_and_scroll(dt, cx))
                });
                match keep_running {
                    Ok(true) => continue,
                    _ => break,
                }
            }
        })
        .detach();
    }

    fn tick_stream_and_scroll(&mut self, dt: f32, cx: &mut Context<Self>) -> bool {
        let mut needs_notify = false;
        let mut has_pending_stream = false;
        let mut finished_ids = Vec::new();
        let mut revealed_any = false;

        if let Some(active_sid) = self.active_session_id {
            for (&msg_id, cursor) in self.stream_cursors.iter_mut() {
                if cursor.session_id != active_sid {
                    finished_ids.push(msg_id);
                    continue;
                }
                let Some(msg) = self
                    .messages
                    .get(&active_sid)
                    .and_then(|list| list.iter().find(|m| m.id == msg_id))
                else {
                    finished_ids.push(msg_id);
                    continue;
                };

                let total_len = msg.text.len();
                cursor.displayed_bytes = clamp_to_char_boundary(&msg.text, cursor.displayed_bytes);

                if cursor.displayed_bytes < total_len {
                    let remaining = count_remaining_steps(
                        &msg.text,
                        cursor.displayed_bytes,
                        STREAM_PACE_MODE,
                        120,
                    );
                    let rate =
                        compute_steps_per_second(STREAM_PACE_MODE, remaining, msg.is_streaming);
                    cursor.step_budget += rate * dt;
                    let steps = cursor.step_budget.floor() as usize;
                    if steps > 0 {
                        cursor.step_budget -= steps as f32;
                        let next_bytes = advance_stream_cursor(
                            &msg.text,
                            cursor.displayed_bytes,
                            STREAM_PACE_MODE,
                            steps,
                        );
                        if next_bytes > cursor.displayed_bytes {
                            cursor.displayed_bytes = next_bytes;
                            revealed_any = true;
                            needs_notify = true;
                        }
                    }

                    if cursor.displayed_bytes < total_len {
                        has_pending_stream = true;
                    } else {
                        cursor.step_budget = 0.0;
                        if !msg.is_streaming {
                            finished_ids.push(msg_id);
                        }
                    }
                } else if !msg.is_streaming {
                    finished_ids.push(msg_id);
                }
            }
        } else {
            self.stream_cursors.clear();
        }

        for id in finished_ids {
            self.stream_cursors.remove(&id);
        }

        if revealed_any
            && self.chat_auto_scroll
            && !self.chat_user_scrolled
            && !self.chat_scroll_pending
        {
            self.chat_smooth_scroll_active = true;
            self.chat_scroll_settle_ticks = SMOOTH_SCROLL_SETTLE_TICKS;
        }

        let (scroll_moved, has_pending_scroll) =
            self.step_smooth_scroll(dt, has_pending_stream);
        if scroll_moved {
            needs_notify = true;
        }

        if needs_notify {
            cx.notify();
        }

        let keep_running = has_pending_stream || has_pending_scroll;
        if !keep_running {
            self.stream_anim_running = false;
        }
        keep_running
    }

    fn step_smooth_scroll(&mut self, dt: f32, has_pending_stream: bool) -> (bool, bool) {
        if !self.chat_auto_scroll
            || !self.chat_smooth_scroll_active
            || self.chat_scroll_pending
            || self.chat_user_scrolled
        {
            return (false, false);
        }

        let current = self.chat_scroll_handle.offset();
        let max_y = f32::from(self.chat_scroll_handle.max_offset().y).max(0.0);
        let target_y = -max_y;
        let current_y = f32::from(current.y);
        let diff = target_y - current_y;

        if diff < -0.75 {
            let alpha = 1.0 - (-18.0 * dt).exp();
            let step = (diff * alpha).min(-0.5);
            let next_y = (current_y + step).max(target_y);
            self.chat_scroll_handle
                .set_offset(point(current.x, px(next_y)));
            return (true, true);
        }

        if diff < 0.0 {
            self.chat_scroll_handle
                .set_offset(point(current.x, px(target_y)));
            let keep = if has_pending_stream {
                true
            } else if self.chat_scroll_settle_ticks > 0 {
                self.chat_scroll_settle_ticks -= 1;
                true
            } else {
                self.chat_smooth_scroll_active = false;
                false
            };
            return (true, keep);
        }

        if has_pending_stream {
            (false, true)
        } else if self.chat_scroll_settle_ticks > 0 {
            self.chat_scroll_settle_ticks -= 1;
            (false, true)
        } else {
            self.chat_smooth_scroll_active = false;
            (false, false)
        }
    }

    fn displayed_message_text<'a>(&self, msg: &'a ChatMessage) -> &'a str {
        if let Some(cursor) = self.stream_cursors.get(&msg.id) {
            let end = clamp_to_char_boundary(&msg.text, cursor.displayed_bytes);
            &msg.text[..end]
        } else {
            &msg.text
        }
    }

    fn sync_markdown_cache_for_active_session(&mut self) {
        let Some(active_sid) = self.active_session_id else {
            return;
        };
        let Some(list) = self.messages.get(&active_sid) else {
            return;
        };
        for msg in list {
            if msg.role != ChatMessageRole::Assistant {
                continue;
            }
            let cursor_end = self.stream_cursors.get(&msg.id).map(|c| c.displayed_bytes);
            let displayed = match cursor_end {
                Some(end) => &msg.text[..clamp_to_char_boundary(&msg.text, end)],
                None => msg.text.as_str(),
            };
            if displayed.is_empty() {
                continue;
            }
            let is_final = !msg.is_streaming && cursor_end.is_none();
            let cache_hit = self
                .markdown_cache
                .get(&msg.id)
                .map(|entry| {
                    if entry.is_final && is_final && entry.prepared.source_len() == displayed.len()
                    {
                        true
                    } else {
                        entry.prepared.matches(displayed)
                    }
                })
                .unwrap_or(false);
            if !cache_hit {
                self.markdown_cache.insert(
                    msg.id,
                    CachedMarkdown {
                        prepared: PreparedMarkdown::parse(displayed),
                        is_final,
                    },
                );
            } else if is_final
                && let Some(entry) = self.markdown_cache.get_mut(&msg.id)
            {
                entry.is_final = true;
            }
        }
    }

    fn copy_code_block(&mut self, block_key: String, code: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.copy_feedback_nonce = self.copy_feedback_nonce.wrapping_add(1);
        let nonce = self.copy_feedback_nonce;
        self.copied_code_block = Some((block_key, nonce));
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1800))
                .await;
            let _ = this.update(cx, |this, cx| {
                if matches!(this.copied_code_block, Some((_, active)) if active == nonce) {
                    this.copied_code_block = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_active_turn(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            return;
        };
        match self.host.cancel_turn_sync(session_id) {
            Ok(()) => self.set_info_notice("Cancelling active ACP turn…", cx),
            Err(err) => self.set_error_notice(err.to_string(), cx),
        }
    }

    fn select_session(&mut self, session_id: AgentSessionId, cx: &mut Context<Self>) {
        self.active_session_id = Some(session_id);
        self.permission_menu_open = false;
        self.open_config_menu = None;
        self.selected_diff_file = None;
        self.notice = None;
        self.stream_cursors.clear();
        // If this session is actively streaming, display already-received text immediately
        // and smoothly stream any subsequent deltas from this point forward.
        if let Some(list) = self.messages.get(&session_id) {
            for msg in list {
                if msg.is_streaming {
                    self.stream_cursors.insert(
                        msg.id,
                        StreamCursorState {
                            session_id,
                            displayed_bytes: msg.text.len(),
                            step_budget: 0.0,
                        },
                    );
                }
            }
        }
        self.force_scroll_chat_to_bottom();
        self.reload_active_diff();
        if self.terminal_open {
            self.ensure_terminal_for_session(session_id, cx);
        }
        let _ = self.host.connect_session_sync(session_id);
        cx.notify();
    }

    fn go_home(&mut self, cx: &mut Context<Self>) {
        self.active_session_id = None;
        self.permission_menu_open = false;
        self.open_config_menu = None;
        self.selected_diff_file = None;
        self.active_diff = DiffBundle::default();
        self.stream_cursors.clear();
        self.chat_smooth_scroll_active = false;
        self.chat_scroll_settle_ticks = 0;
        cx.notify();
    }

    fn set_active_config_option(
        &mut self,
        config_id: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session_id) = self.active_session_id else {
            return;
        };
        self.open_config_menu = None;
        match self
            .host
            .set_session_config_option_sync(session_id, config_id, value)
        {
            Ok(updated) => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    if let Some(model_opt) = updated
                        .iter()
                        .find(|opt| opt.category == SessionConfigCategory::Model)
                    {
                        session.model_id = Some(model_opt.current_value.clone());
                        session.model_name = Some(model_opt.current_choice_name().to_string());
                    }
                    if let Some(effort_opt) = updated
                        .iter()
                        .find(|opt| opt.category == SessionConfigCategory::ThoughtLevel)
                    {
                        session.effort_id = Some(effort_opt.current_value.clone());
                        session.effort_name = Some(effort_opt.current_choice_name().to_string());
                    }
                }
                self.session_config_options.insert(session_id, updated);
                cx.notify();
            }
            Err(err) => {
                self.set_error_notice(err.to_string(), cx);
            }
        }
    }

    fn ensure_terminal_for_session(
        &mut self,
        session_id: AgentSessionId,
        cx: &mut Context<Self>,
    ) {
        if self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_some_and(|s| s.worktree_missing)
        {
            return;
        }
        let already_has = self
            .session_terminals
            .get(&session_id)
            .is_some_and(|list| !list.is_empty());
        if already_has {
            return;
        }
        let _ = self.spawn_terminal_tab(session_id, None, cx);
    }

    fn spawn_terminal_tab(
        &mut self,
        session_id: AgentSessionId,
        focus_window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let summary = self
            .host
            .create_terminal_sync(session_id, 100, 16)
            .map_err(|e| e.to_string())?;
        let tid = summary.id;
        let host = self.host.clone();
        let theme = self.theme;
        let view = cx.new(|cx| TerminalView::new(tid, host, theme, cx));

        if let Some(window) = focus_window {
            let handle = view.focus_handle(cx);
            window.focus(&handle, cx);
        }

        self.session_terminals
            .entry(session_id)
            .or_default()
            .push(TerminalTabEntry { summary, view });
        self.active_terminal_for_session.insert(session_id, tid);
        cx.notify();
        Ok(())
    }

    fn close_terminal_tab(
        &mut self,
        session_id: AgentSessionId,
        terminal_id: TerminalId,
        cx: &mut Context<Self>,
    ) {
        let _ = self.host.close_terminal_sync(terminal_id);
        if let Some(tabs) = self.session_terminals.get_mut(&session_id) {
            tabs.retain(|t| t.summary.id != terminal_id);
            if self.active_terminal_for_session.get(&session_id) == Some(&terminal_id) {
                if let Some(first) = tabs.first() {
                    self.active_terminal_for_session
                        .insert(session_id, first.summary.id);
                } else {
                    self.active_terminal_for_session.remove(&session_id);
                }
            }
        }
        cx.notify();
    }

    fn reload_active_diff(&mut self) {
        let Some(session_id) = self.active_session_id else {
            self.active_diff = DiffBundle::default();
            self.selected_diff_file = None;
            return;
        };

        let result = match self.diff_tab {
            DiffTab::Branch => self.host.get_branch_diff_sync(session_id),
            DiffTab::Turn => {
                let turn_num = self.selected_turn.get(&session_id).copied().or_else(|| {
                    self.turns
                        .get(&session_id)
                        .and_then(|list| list.last())
                        .map(|t| t.turn_number)
                });
                match turn_num {
                    Some(n) => self.host.get_turn_diff_sync(session_id, n),
                    None => Ok(DiffBundle::default()),
                }
            }
        };

        self.active_diff = result.unwrap_or_default();
        if let Some(selected) = &self.selected_diff_file
            && !self.active_diff.files.iter().any(|f| &f.path == selected)
        {
            self.selected_diff_file = None;
        }
    }

    fn set_diff_tab(&mut self, tab: DiffTab, cx: &mut Context<Self>) {
        self.diff_tab = tab;
        self.selected_diff_file = None;
        self.reload_active_diff();
        cx.notify();
    }

    fn select_turn_number(&mut self, turn_number: usize, cx: &mut Context<Self>) {
        if let Some(session_id) = self.active_session_id {
            self.selected_turn.insert(session_id, turn_number);
            self.selected_diff_file = None;
            self.reload_active_diff();
            cx.notify();
        }
    }

    fn revert_diff_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            return;
        };
        match self.host.revert_file_sync(session_id, file_path.clone()) {
            Ok(()) => {
                self.sessions = self.host.sessions_snapshot();
                self.reload_active_diff();
                self.set_info_notice(format!("Reverted `{file_path}`."), cx);
            }
            Err(err) => self.set_error_notice(err.to_string(), cx),
        }
    }

    fn commit_active_worktree(&mut self, message: String, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            self.set_error_notice("Select an agent worktree first.", cx);
            return;
        };
        match self.host.commit_changes_sync(session_id, message) {
            Ok(sha) => {
                self.sessions = self.host.sessions_snapshot();
                self.reload_active_diff();
                self.set_info_notice(format!("Committed changes as `{sha}`."), cx);
            }
            Err(err) => self.set_error_notice(err.to_string(), cx),
        }
    }

    fn push_active_branch(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            self.set_error_notice("Select an agent worktree first.", cx);
            return;
        };
        match self.host.push_branch_sync(session_id) {
            Ok(msg) => self.set_info_notice(msg, cx),
            Err(err) => self.set_error_notice(err.to_string(), cx),
        }
    }

    fn set_permission_mode(&mut self, mode: PermissionMode, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            return;
        };
        match self.host.set_permission_mode_sync(session_id, mode) {
            Ok(()) => {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    session.permission_mode = mode;
                }
                self.set_info_notice(
                    format!(
                        "Permission mode set to {} ({})",
                        mode.label(),
                        mode.description()
                    ),
                    cx,
                );
            }
            Err(err) => self.set_error_notice(err.to_string(), cx),
        }
    }

    fn resolve_permission(
        &mut self,
        session_id: AgentSessionId,
        request_id: Uuid,
        option_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self
            .host
            .resolve_permission_sync(session_id, request_id, option_id)
        {
            self.set_error_notice(err.to_string(), cx);
        }
    }

    fn refresh_worktrees(&mut self, cx: &mut Context<Self>) {
        match self.host.refresh_worktree_statuses_sync() {
            Ok(updated) => {
                self.sessions = updated;
                self.reload_active_diff();
                self.set_info_notice("Refreshed Git worktree statuses and diffs.", cx);
            }
            Err(err) => {
                self.set_error_notice(err.to_string(), cx);
            }
        }
    }

    fn remove_project(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        match self.host.remove_project_sync(project_id) {
            Ok(()) => {
                self.projects = self.host.projects_snapshot();
                self.sessions = self.host.sessions_snapshot();
                if let Some(active) = self.active_session_id
                    && !self.sessions.iter().any(|s| s.id == active)
                {
                    self.active_session_id = self.sessions.first().map(|s| s.id);
                }
                self.set_info_notice("Removed repository from Orchestrator.", cx);
            }
            Err(err) => {
                self.set_error_notice(err.to_string(), cx);
            }
        }
    }

    fn launch_ide_for_active(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active_session().cloned() else {
            self.set_error_notice("Select or create an agent worktree first.", cx);
            return;
        };
        match launchers::open_in_ide(&self.config.external_tools, &session.worktree_path) {
            Ok(msg) => self.set_info_notice(msg, cx),
            Err(err) => self.set_error_notice(err, cx),
        }
    }

    fn launch_external_terminal_for_active(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active_session().cloned() else {
            self.set_error_notice("Select or create an agent worktree first.", cx);
            return;
        };
        match launchers::open_in_external_terminal(
            &self.config.external_tools,
            &session.worktree_path,
        ) {
            Ok(msg) => self.set_info_notice(msg, cx),
            Err(err) => self.set_error_notice(err, cx),
        }
    }

    fn open_settings_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_modal_on_tab(SettingsTab::Harnesses, window, cx);
    }

    fn open_settings_modal_on_tab(
        &mut self,
        initial_tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| SettingsView::new_on_tab(host, theme, initial_tab, cx));

        cx.subscribe(&modal, |this, _, event: &SettingsEvent, cx| match event {
            SettingsEvent::Saved(new_config) => {
                this.config = new_config.clone();
                this.refresh_theme(cx);
                if let Some(default_harness) = new_config.default_harness() {
                    this.set_info_notice(
                        format!(
                            "Settings saved • Default harness: {} ({}) • IDE: {}",
                            default_harness.name,
                            default_harness.command_preview(),
                            new_config.external_tools.ide_preset.label()
                        ),
                        cx,
                    );
                }
            }
            SettingsEvent::ThemePreview(mode) => {
                this.apply_theme_mode(*mode, cx);
            }
            SettingsEvent::RerunOnboarding => {
                this.launch_onboarding_wizard(true, cx);
            }
            SettingsEvent::RestartToUpdate => {
                this.active_modal = None;
                this.request_restart_to_update(cx);
            }
            SettingsEvent::Closed => {
                this.active_modal = None;
                this.refresh_theme(cx);
            }
        })
        .detach();

        let modal_focus = modal.focus_handle(cx);
        window.focus(&modal_focus, cx);
        self.active_modal = Some(ActiveModal::Settings(modal));
        cx.notify();
    }

    fn handle_update_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        self.update_status = status.clone();

        match status {
            UpdateStatus::Available { update } => {
                if self.auto_download_on_available && self.config.updates.auto_update {
                    self.auto_download_on_available = false;
                    let _ = self.host.download_update_async(update);
                }
            }
            UpdateStatus::ReadyToRestart { .. } => {
                let should_boot_restart = self.boot_auto_restart_pending
                    && self.onboarding_wizard.is_none()
                    && !self.host.has_active_agents()
                    && self.host.update_install_target().can_self_replace();
                self.boot_auto_restart_pending = false;

                if should_boot_restart {
                    self.perform_restart_to_update(cx);
                    return;
                }
            }
            UpdateStatus::UpToDate { .. } => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
                if self.boot_update_splash {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(450))
                            .await;
                        let _ = cx.update(|cx| {
                            this.update(cx, |shell, cx| {
                                if shell.boot_update_splash
                                    && matches!(shell.update_status, UpdateStatus::UpToDate { .. })
                                {
                                    shell.boot_update_splash = false;
                                    cx.notify();
                                }
                            })
                        });
                    })
                    .detach();
                }
            }
            UpdateStatus::Error { .. } => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
                if self.boot_update_splash {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(900))
                            .await;
                        let _ = cx.update(|cx| {
                            this.update(cx, |shell, cx| {
                                if shell.boot_update_splash
                                    && matches!(shell.update_status, UpdateStatus::Error { .. })
                                {
                                    shell.boot_update_splash = false;
                                    cx.notify();
                                }
                            })
                        });
                    })
                    .detach();
                }
            }
            UpdateStatus::Idle | UpdateStatus::FallbackRequired { .. } => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
            }
            UpdateStatus::Checking
            | UpdateStatus::Downloading { .. }
            | UpdateStatus::Verifying { .. } => {}
        }

        cx.notify();
    }

    fn request_restart_to_update(&mut self, cx: &mut Context<Self>) {
        let UpdateStatus::ReadyToRestart { update, .. } = &self.update_status else {
            return;
        };

        let active_count = self
            .sessions
            .iter()
            .filter(|s| matches!(s.status, AgentStatus::Running | AgentStatus::AwaitingPermission))
            .count();

        if active_count > 0 {
            self.active_modal = Some(ActiveModal::ConfirmUpdateRestart {
                version: update.version.clone(),
                active_count,
            });
            cx.notify();
            return;
        }

        self.perform_restart_to_update(cx);
    }

    fn perform_restart_to_update(&mut self, cx: &mut Context<Self>) {
        match self.host.apply_staged_update_sync() {
            Ok(()) => {
                cx.quit();
            }
            Err(err) => {
                self.active_modal = None;
                self.boot_update_splash = false;
                self.set_error_notice(err.to_string(), cx);
            }
        }
    }

    fn open_add_project_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| AddProjectModal::new(host, theme, cx));

        cx.subscribe(&modal, |this, _, event: &AddProjectEvent, cx| match event {
            AddProjectEvent::Added(project) => {
                this.projects = this.host.projects_snapshot();
                this.active_modal = None;
                this.set_info_notice(
                    format!(
                        "Added repository `{}` (default branch: `{}`). Click + Agent to spin up a worktree.",
                        project.name, project.default_branch
                    ),
                    cx,
                );
            }
            AddProjectEvent::Closed => {
                this.active_modal = None;
                cx.notify();
            }
        })
        .detach();

        let focus = modal.read(cx).initial_focus_handle(cx);
        window.focus(&focus, cx);
        self.active_modal = Some(ActiveModal::AddProject(modal));
        cx.notify();
    }

    fn open_new_agent_modal(
        &mut self,
        project_id: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target_project_id) =
            project_id.or_else(|| self.projects.first().map(|p| p.id))
        else {
            self.open_add_project_modal(window, cx);
            return;
        };

        let host = self.host.clone();
        let projects = self.projects.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| NewAgentModal::new(host, projects, target_project_id, theme, cx));

        cx.subscribe(&modal, |this, _, event: &NewAgentEvent, cx| match event {
            NewAgentEvent::Created(session) => {
                this.sessions = this.host.sessions_snapshot();
                this.messages
                    .insert(session.id, this.host.messages_snapshot(session.id));
                this.turns.insert(session.id, Vec::new());
                this.active_session_id = Some(session.id);
                this.selected_diff_file = None;
                this.reload_active_diff();
                if this.terminal_open {
                    this.ensure_terminal_for_session(session.id, cx);
                }
                let _ = this.host.connect_session_sync(session.id);
                this.active_modal = None;
                this.set_info_notice(
                    format!(
                        "Created worktree `{}` on branch `{}`.",
                        session.worktree_path.display(),
                        session.branch
                    ),
                    cx,
                );
            }
            NewAgentEvent::Closed => {
                this.active_modal = None;
                cx.notify();
            }
        })
        .detach();

        let focus = modal.read(cx).initial_focus_handle(cx);
        window.focus(&focus, cx);
        self.active_modal = Some(ActiveModal::NewAgent(modal));
        cx.notify();
    }

    fn open_delete_session_modal(
        &mut self,
        session: AgentSessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| DeleteSessionModal::new(host, session, theme, cx));

        cx.subscribe(
            &modal,
            |this, _, event: &DeleteSessionEvent, cx| match event {
                DeleteSessionEvent::Deleted(deleted_id) => {
                    this.sessions = this.host.sessions_snapshot();
                    if let Some(removed_msgs) = this.messages.remove(deleted_id) {
                        for msg in removed_msgs {
                            this.stream_cursors.remove(&msg.id);
                            this.markdown_cache.remove(&msg.id);
                        }
                    }
                    this.session_config_options.remove(deleted_id);
                    this.pending_permissions.remove(deleted_id);
                    this.turns.remove(deleted_id);
                    this.selected_turn.remove(deleted_id);
                    this.session_terminals.remove(deleted_id);
                    this.active_terminal_for_session.remove(deleted_id);
                    if this.active_session_id == Some(*deleted_id) {
                        this.active_session_id = this.sessions.first().map(|s| s.id);
                    }
                    this.selected_diff_file = None;
                    this.reload_active_diff();
                    this.active_modal = None;
                    this.set_info_notice("Deleted agent worktree cleanly.", cx);
                }
                DeleteSessionEvent::Closed => {
                    this.active_modal = None;
                    cx.notify();
                }
            },
        )
        .detach();

        let focus = modal.focus_handle(cx);
        window.focus(&focus, cx);
        self.active_modal = Some(ActiveModal::DeleteSession(modal));
        cx.notify();
    }

    fn open_rename_session_modal(
        &mut self,
        session: AgentSessionSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.host.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| RenameSessionModal::new(host, session, theme, cx));

        cx.subscribe(
            &modal,
            |this, _, event: &RenameSessionEvent, cx| match event {
                RenameSessionEvent::Renamed(updated) => {
                    if let Some(existing) =
                        this.sessions.iter_mut().find(|s| s.id == updated.id)
                    {
                        existing.name = updated.name.clone();
                    }
                    this.active_modal = None;
                    this.set_info_notice(format!("Renamed agent to `{}`.", updated.name), cx);
                }
                RenameSessionEvent::Closed => {
                    this.active_modal = None;
                    cx.notify();
                }
            },
        )
        .detach();

        let focus = modal.read(cx).initial_focus_handle(cx);
        window.focus(&focus, cx);
        self.active_modal = Some(ActiveModal::RenameSession(modal));
        cx.notify();
    }

    fn build_palette_commands(&self) -> Vec<PaletteCommand> {
        let mut cmds = Vec::new();
        let has_active = self.active_session_id.is_some();

        // Jump to Workspace Home
        if has_active {
            cmds.push(PaletteCommand {
                id: "nav-home".to_string(),
                category: "Navigate",
                title: "Go to Workspace Home".to_string(),
                subtitle: Some("View all repositories and agent worktrees".to_string()),
                shortcut: None,
                action: PaletteAction::GoHome,
            });
        }

        // Jump to any agent worktree
        for session in &self.sessions {
            let repo_name = self
                .projects
                .iter()
                .find(|p| p.id == session.project_id)
                .map(|p| p.name.as_str())
                .unwrap_or("repo");
            let is_current = self.active_session_id == Some(session.id);
            cmds.push(PaletteCommand {
                id: format!("jump-session-{}", session.id),
                category: "Agent",
                title: if is_current {
                    format!("{} (active)", session.name)
                } else {
                    session.name.clone()
                },
                subtitle: Some(format!(
                    "{repo_name} • {} • {}",
                    session.branch, session.harness_name
                )),
                shortcut: None,
                action: PaletteAction::SwitchSession(session.id),
            });
        }

        // Creation & management actions
        cmds.push(PaletteCommand {
            id: "act-new-agent".to_string(),
            category: "Action",
            title: "Create New Agent Worktree".to_string(),
            subtitle: Some("Spin up an isolated Git worktree for a new agent".to_string()),
            shortcut: None,
            action: PaletteAction::NewAgent,
        });
        cmds.push(PaletteCommand {
            id: "act-add-repo".to_string(),
            category: "Action",
            title: "Add Git Repository".to_string(),
            subtitle: Some("Register a local Git repository".to_string()),
            shortcut: None,
            action: PaletteAction::AddRepository,
        });

        if has_active {
            cmds.push(PaletteCommand {
                id: "act-rename-agent".to_string(),
                category: "Action",
                title: "Rename Active Agent".to_string(),
                subtitle: Some("Change the display name of the current agent session".to_string()),
                shortcut: None,
                action: PaletteAction::RenameActiveAgent,
            });
            cmds.push(PaletteCommand {
                id: "act-open-ide".to_string(),
                category: "Tools",
                title: format!("Open in {}", self.config.external_tools.ide_preset.label()),
                subtitle: Some("Launch your configured IDE in the active worktree".to_string()),
                shortcut: None,
                action: PaletteAction::OpenInIde,
            });
            cmds.push(PaletteCommand {
                id: "act-open-ext-term".to_string(),
                category: "Tools",
                title: format!(
                    "Open in External Terminal ({})",
                    self.config.external_tools.terminal_preset.label()
                ),
                subtitle: Some("Open your external terminal inside the active worktree".to_string()),
                shortcut: None,
                action: PaletteAction::OpenInExternalTerminal,
            });
            for mode in PermissionMode::ALL {
                cmds.push(PaletteCommand {
                    id: format!("mode-{}", mode.label().to_lowercase()),
                    category: "Mode",
                    title: format!("Switch Permission Mode: {}", mode.label()),
                    subtitle: Some(mode.description().to_string()),
                    shortcut: None,
                    action: PaletteAction::SetPermissionMode(mode),
                });
            }
            if let Some(sid) = self.active_session_id
                && let Some(opts) = self.session_config_options.get(&sid)
            {
                if let Some(model_opt) = opts
                    .iter()
                    .find(|o| o.category == SessionConfigCategory::Model)
                {
                    for choice in &model_opt.choices {
                        let is_current = choice.value == model_opt.current_value;
                        cmds.push(PaletteCommand {
                            id: format!("model-{}", choice.value),
                            category: "Model",
                            title: if is_current {
                                format!("Switch Model: {} (current)", choice.name)
                            } else {
                                format!("Switch Model: {}", choice.name)
                            },
                            subtitle: choice.description.clone().or_else(|| choice.group.clone()),
                            shortcut: None,
                            action: PaletteAction::SetConfigOption {
                                config_id: model_opt.id.clone(),
                                option_name: "model".to_string(),
                                value: choice.value.clone(),
                                label: choice.name.clone(),
                            },
                        });
                    }
                }
                if let Some(effort_opt) = opts
                    .iter()
                    .find(|o| o.category == SessionConfigCategory::ThoughtLevel)
                {
                    for choice in &effort_opt.choices {
                        let is_current = choice.value == effort_opt.current_value;
                        cmds.push(PaletteCommand {
                            id: format!("effort-{}", choice.value),
                            category: "Effort",
                            title: if is_current {
                                format!("Switch Effort: {} (current)", choice.name)
                            } else {
                                format!("Switch Effort: {}", choice.name)
                            },
                            subtitle: choice.description.clone().or_else(|| choice.group.clone()),
                            shortcut: None,
                            action: PaletteAction::SetConfigOption {
                                config_id: effort_opt.id.clone(),
                                option_name: "effort".to_string(),
                                value: choice.value.clone(),
                                label: choice.name.clone(),
                            },
                        });
                    }
                }
            }
        }

        // Panel toggles & app commands
        cmds.push(PaletteCommand {
            id: "view-sidebar".to_string(),
            category: "View",
            title: "Toggle Sidebar".to_string(),
            subtitle: None,
            shortcut: Some("⌘B"),
            action: PaletteAction::ToggleSidebar,
        });
        if has_active {
            cmds.push(PaletteCommand {
                id: "view-diff".to_string(),
                category: "View",
                title: "Toggle Diff Review Panel".to_string(),
                subtitle: None,
                shortcut: Some("⌘⇧D"),
                action: PaletteAction::ToggleDiffPanel,
            });
            cmds.push(PaletteCommand {
                id: "view-terminal".to_string(),
                category: "View",
                title: "Toggle Embedded Terminal".to_string(),
                subtitle: None,
                shortcut: Some("⌘J"),
                action: PaletteAction::ToggleTerminal,
            });
        }
        for mode in ThemeMode::ALL {
            let current = if self.config.theme == mode {
                " (current)"
            } else {
                ""
            };
            cmds.push(PaletteCommand {
                id: format!("theme-{}", mode.label().to_lowercase()),
                category: "Theme",
                title: format!("Theme: {}{current}", mode.label()),
                subtitle: Some(mode.description().to_string()),
                shortcut: None,
                action: PaletteAction::SetThemeMode(mode),
            });
        }
        cmds.push(PaletteCommand {
            id: "app-refresh".to_string(),
            category: "Action",
            title: "Refresh Worktree Statuses".to_string(),
            subtitle: Some("Re-check Git dirty status across all agent worktrees".to_string()),
            shortcut: None,
            action: PaletteAction::RefreshWorktrees,
        });
        cmds.push(PaletteCommand {
            id: "app-check-updates".to_string(),
            category: "App",
            title: "Check for Updates".to_string(),
            subtitle: Some("Check GitHub Releases for a newer version of Orchestrator".to_string()),
            shortcut: None,
            action: PaletteAction::CheckForUpdates,
        });
        if let UpdateStatus::ReadyToRestart { update, .. } = &self.update_status {
            cmds.push(PaletteCommand {
                id: "app-restart-update".to_string(),
                category: "App",
                title: format!("Restart to Update (v{})", update.version),
                subtitle: Some(
                    "Atomically replace Orchestrator.app and relaunch into the verified update"
                        .to_string(),
                ),
                shortcut: None,
                action: PaletteAction::RestartToUpdate,
            });
        }
        cmds.push(PaletteCommand {
            id: "app-settings".to_string(),
            category: "App",
            title: "Open Settings".to_string(),
            subtitle: Some(
                "Configure ACP harnesses, worktrees, tools, notifications, and updates".to_string(),
            ),
            shortcut: Some("⌘,"),
            action: PaletteAction::OpenSettings,
        });
        cmds.push(PaletteCommand {
            id: "app-onboarding".to_string(),
            category: "App",
            title: "Re-run Setup Wizard".to_string(),
            subtitle: Some("Walk through first-boot detection and ACP connection test".to_string()),
            shortcut: None,
            action: PaletteAction::RerunOnboarding,
        });

        cmds
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.onboarding_wizard.is_some() {
            return;
        }
        let commands = self.build_palette_commands();
        let theme = self.theme;
        let palette = cx.new(|cx| CommandPalette::new(commands, theme, cx));

        cx.subscribe_in(
            &palette,
            window,
            |this, _, event: &CommandPaletteEvent, window, cx| match event {
                CommandPaletteEvent::Execute(action) => {
                    this.active_modal = None;
                    this.execute_palette_action(action.clone(), window, cx);
                }
                CommandPaletteEvent::Closed => {
                    this.active_modal = None;
                    cx.notify();
                }
            },
        )
        .detach();

        let focus = palette.read(cx).initial_focus_handle(cx);
        window.focus(&focus, cx);
        self.active_modal = Some(ActiveModal::CommandPalette(palette));
        cx.notify();
    }

    fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PaletteAction::GoHome => self.go_home(cx),
            PaletteAction::SwitchSession(sid) => {
                self.select_session(sid, cx);
                let focus = self.composer.focus_handle(cx);
                window.focus(&focus, cx);
            }
            PaletteAction::NewAgent => self.open_new_agent_modal(None, window, cx),
            PaletteAction::AddRepository => self.open_add_project_modal(window, cx),
            PaletteAction::RenameActiveAgent => {
                if let Some(session) = self.active_session().cloned() {
                    self.open_rename_session_modal(session, window, cx);
                }
            }
            PaletteAction::OpenInIde => self.launch_ide_for_active(cx),
            PaletteAction::OpenInExternalTerminal => self.launch_external_terminal_for_active(cx),
            PaletteAction::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            PaletteAction::ToggleDiffPanel => {
                self.diff_open = !self.diff_open;
                cx.notify();
            }
            PaletteAction::ToggleTerminal => {
                self.terminal_open = !self.terminal_open;
                if self.terminal_open
                    && let Some(sid) = self.active_session_id
                {
                    self.ensure_terminal_for_session(sid, cx);
                }
                cx.notify();
            }
            PaletteAction::SetPermissionMode(mode) => self.set_permission_mode(mode, cx),
            PaletteAction::SetThemeMode(mode) => self.set_theme_mode(mode, cx),
            PaletteAction::SetConfigOption {
                config_id,
                option_name,
                value,
                label,
            } => {
                self.set_active_config_option(config_id, value, cx);
                self.set_info_notice(format!("Switched {option_name} to {label}."), cx);
            }
            PaletteAction::OpenSettings => self.open_settings_modal(window, cx),
            PaletteAction::CheckForUpdates => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
                let _ = self.host.check_for_updates_async(false);
                self.open_settings_modal_on_tab(SettingsTab::Updates, window, cx);
            }
            PaletteAction::RestartToUpdate => {
                if self.host.update_install_target().is_dev_build() {
                    self.open_settings_modal_on_tab(SettingsTab::Updates, window, cx);
                } else {
                    self.request_restart_to_update(cx);
                }
            }
            PaletteAction::RerunOnboarding => self.launch_onboarding_wizard(true, cx),
            PaletteAction::RefreshWorktrees => self.refresh_worktrees(cx),
        }
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    fn toggle_diff_panel(
        &mut self,
        _: &ToggleDiffPanel,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_open = !self.diff_open;
        cx.notify();
    }

    fn toggle_terminal(
        &mut self,
        _: &ToggleTerminal,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_open = !self.terminal_open;
        if self.terminal_open
            && let Some(sid) = self.active_session_id
        {
            self.ensure_terminal_for_session(sid, cx);
        }
        cx.notify();
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_modal(window, cx);
    }

    fn on_open_command_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.active_modal, Some(ActiveModal::CommandPalette(_))) {
            self.active_modal = None;
            cx.notify();
        } else {
            self.open_command_palette(window, cx);
        }
    }

    fn on_close_modal(&mut self, _: &CloseModal, _window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(closed) = self.active_modal.take() {
            if matches!(closed, ActiveModal::Settings(_)) {
                self.refresh_theme(cx);
            }
            changed = true;
        }
        if self.permission_menu_open {
            self.permission_menu_open = false;
            changed = true;
        }
        if self.open_config_menu.take().is_some() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn effective_shell(&self) -> &str {
        self.config
            .external_tools
            .shell_override
            .as_deref()
            .unwrap_or(&self.host_info.default_shell)
    }

    fn close_window(&mut self, _: &CloseWindow, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(resize) = self.active_resize else {
            return;
        };

        match resize.target {
            ResizeTarget::Sidebar => {
                let delta = f32::from(event.position.x) - resize.start_coord;
                let next = (resize.start_size + delta)
                    .clamp(f32::from(SIDEBAR_MIN_WIDTH), f32::from(SIDEBAR_MAX_WIDTH));
                self.sidebar_width = px(next);
            }
            ResizeTarget::DiffPanel => {
                let delta = resize.start_coord - f32::from(event.position.x);
                let next = (resize.start_size + delta)
                    .clamp(f32::from(DIFF_MIN_WIDTH), f32::from(DIFF_MAX_WIDTH));
                self.diff_width = px(next);
            }
            ResizeTarget::TerminalDrawer => {
                let delta = resize.start_coord - f32::from(event.position.y);
                let next = (resize.start_size + delta).clamp(
                    f32::from(TERMINAL_MIN_HEIGHT),
                    f32::from(TERMINAL_MAX_HEIGHT),
                );
                self.terminal_height = px(next);
            }
        }

        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_resize.take().is_some() {
            cx.notify();
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let shell_name = std::path::Path::new(self.effective_shell())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("zsh")
            .to_string();

        let has_active_session = self.active_session_id.is_some();
        let sidebar_open = self.sidebar_open;
        let diff_open = self.diff_open;
        let terminal_open = self.terminal_open;
        let settings_open = matches!(self.active_modal, Some(ActiveModal::Settings(_)));
        let ide_label = format!("Open in {}", self.config.external_tools.ide_preset.label());
        let term_label = self.config.external_tools.terminal_preset.label();

        let view_for_sidebar = cx.entity();
        let view_for_home = cx.entity();
        let view_for_ide = cx.entity();
        let view_for_ext_term = cx.entity();
        let view_for_diff = cx.entity();
        let view_for_term = cx.entity();
        let view_for_settings = cx.entity();

        let running_count = self
            .sessions
            .iter()
            .filter(|s| s.status == AgentStatus::Running)
            .count();
        let approval_count = self
            .sessions
            .iter()
            .filter(|s| s.status == AgentStatus::AwaitingPermission)
            .count();

        let left_inset = if cfg!(target_os = "macos") {
            px(76.0)
        } else {
            px(12.0)
        };

        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(HEADER_HEIGHT)
            .pl(left_inset)
            .pr(px(12.0))
            .bg(theme.bg_sidebar)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon_button(
                        "toggle-sidebar-btn",
                        ICON_MENU,
                        if sidebar_open {
                            "Hide Sidebar (⌘B)"
                        } else {
                            "Show Sidebar (⌘B)"
                        },
                        false,
                        &theme,
                        move |_, cx| {
                            view_for_sidebar.update(cx, |this, cx| {
                                this.sidebar_open = !this.sidebar_open;
                                cx.notify();
                            });
                        },
                    ))
                    .child(
                        div()
                            .id("header-home-btn")
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(13.0))
                            .text_color(theme.text_primary)
                            .bg(if !has_active_session {
                                theme.bg_active
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(move |s| {
                                if !has_active_session {
                                    s
                                } else {
                                    s.bg(theme.bg_hover)
                                }
                            })
                            .child("Orchestrator")
                            .on_click(move |_, _, cx| {
                                view_for_home.update(cx, |this, cx| {
                                    this.go_home(cx);
                                });
                            }),
                    )
                    .child(tag(
                        format!("{} • {}", self.host_info.name, shell_name),
                        theme.bg_elevated,
                        theme.text_secondary,
                        theme.border_default,
                    ))
                    .when(running_count > 0, |el| {
                        el.child(tag(
                            format!("{running_count} running"),
                            theme.diff_add_bg,
                            theme.diff_add_text,
                            theme.status_running,
                        ))
                    })
                    .when(approval_count > 0, |el| {
                        el.child(tag(
                            format!("{approval_count} approval"),
                            theme.bg_elevated,
                            theme.status_attention,
                            theme.status_attention,
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(has_active_session, |el| {
                        el.child(icon_button(
                            "open-ide-btn",
                            ICON_CODE,
                            ide_label,
                            false,
                            &theme,
                            move |_, cx| {
                                view_for_ide.update(cx, |this, cx| {
                                    this.launch_ide_for_active(cx);
                                });
                            },
                        ))
                        .child(icon_button(
                            "open-ext-term-btn",
                            ICON_EXTERNAL_TERMINAL,
                            format!("Open in External Terminal ({term_label})"),
                            false,
                            &theme,
                            move |_, cx| {
                                view_for_ext_term.update(cx, |this, cx| {
                                    this.launch_external_terminal_for_active(cx);
                                });
                            },
                        ))
                        .child(
                            div()
                                .mx(px(4.0))
                                .w(px(1.0))
                                .h(px(16.0))
                                .bg(theme.border_subtle),
                        )
                        .child(icon_button(
                            "toggle-diff-btn",
                            ICON_DIFF,
                            "Toggle Diff Review (⌘⇧D)",
                            diff_open,
                            &theme,
                            move |_, cx| {
                                view_for_diff.update(cx, |this, cx| {
                                    this.diff_open = !this.diff_open;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(icon_button(
                            "toggle-term-btn",
                            ICON_TERMINAL_PANEL,
                            "Toggle Embedded Terminal (⌘J)",
                            terminal_open,
                            &theme,
                            move |_, cx| {
                                view_for_term.update(cx, |this, cx| {
                                    this.terminal_open = !this.terminal_open;
                                    if this.terminal_open
                                        && let Some(sid) = this.active_session_id
                                    {
                                        this.ensure_terminal_for_session(sid, cx);
                                    }
                                    cx.notify();
                                });
                            },
                        ))
                    })
                    .when_some(self.render_header_update_indicator(cx), |el, badge| {
                        el.child(badge)
                    })
                    .child(icon_button(
                        "settings-btn",
                        ICON_SETTINGS,
                        "Settings (⌘,)",
                        settings_open,
                        &theme,
                        move |window, cx| {
                            view_for_settings.update(cx, |this, cx| {
                                this.open_settings_modal(window, cx);
                            });
                        },
                    )),
            )
    }

    fn render_header_update_indicator(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = self.theme;
        let view = cx.entity();
        let is_dev_build = self.host.update_install_target().is_dev_build();

        match &self.update_status {
            UpdateStatus::Available { update } => {
                let tooltip = SharedString::from(format!(
                    "Update Available: v{} — Click to review",
                    update.version
                ));
                Some(
                    div()
                        .id("header-update-available-btn")
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.0))
                        .rounded_md()
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.bg_hover))
                        .active(|s| s.opacity(0.85))
                        .tooltip(move |_window, cx| {
                            let text = tooltip.clone();
                            cx.new(move |_| HeaderTooltipView { text, theme }).into()
                        })
                        .child(svg().path(ICON_UPDATE).size(px(15.0)).text_color(theme.accent))
                        .child(
                            div()
                                .absolute()
                                .top(px(4.0))
                                .right(px(4.0))
                                .size(px(6.0))
                                .rounded_full()
                                .bg(theme.accent),
                        )
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.open_settings_modal_on_tab(SettingsTab::Updates, window, cx);
                            });
                        })
                        .into_any_element(),
                )
            }

            UpdateStatus::Downloading { update, .. } => {
                let label = match self.update_status.download_percent() {
                    Some(pct) => format!("v{} • {pct}%", update.version),
                    None => format!("v{}…", update.version),
                };
                let tooltip = SharedString::from(format!("Downloading update v{}…", update.version));
                Some(
                    div()
                        .id("header-update-downloading-btn")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(5.0))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded_md()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_default)
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.bg_hover))
                        .tooltip(move |_window, cx| {
                            let text = tooltip.clone();
                            cx.new(move |_| HeaderTooltipView { text, theme }).into()
                        })
                        .child(
                            svg()
                                .path(ICON_UPDATE)
                                .size(px(13.0))
                                .text_color(theme.accent),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .child(label),
                        )
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.open_settings_modal_on_tab(SettingsTab::Updates, window, cx);
                            });
                        })
                        .into_any_element(),
                )
            }

            UpdateStatus::Verifying { update } => {
                let tooltip = SharedString::from(format!(
                    "Verifying SHA-256 & Ed25519 signature for v{}…",
                    update.version
                ));
                Some(
                    div()
                        .id("header-update-verifying-btn")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(5.0))
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded_md()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_default)
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.bg_hover))
                        .tooltip(move |_window, cx| {
                            let text = tooltip.clone();
                            cx.new(move |_| HeaderTooltipView { text, theme }).into()
                        })
                        .child(
                            svg()
                                .path(ICON_UPDATE)
                                .size(px(13.0))
                                .text_color(theme.accent),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .child("Verifying…"),
                        )
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.open_settings_modal_on_tab(SettingsTab::Updates, window, cx);
                            });
                        })
                        .into_any_element(),
                )
            }

            UpdateStatus::ReadyToRestart { update, .. } => {
                let label = if is_dev_build {
                    format!("v{} Staged", update.version)
                } else {
                    format!("Restart to Update (v{})", update.version)
                };
                let tooltip = SharedString::from(if is_dev_build {
                    format!(
                        "Update v{} verified & staged (dev build — click to inspect)",
                        update.version
                    )
                } else {
                    format!("Update v{} ready — Click to restart and apply", update.version)
                });
                Some(
                    div()
                        .id("header-update-ready-btn")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(5.0))
                        .h(px(24.0))
                        .px(px(9.0))
                        .rounded_md()
                        .bg(theme.accent_soft)
                        .border_1()
                        .border_color(theme.accent)
                        .cursor_pointer()
                        .hover(move |s| s.opacity(0.9))
                        .tooltip(move |_window, cx| {
                            let text = tooltip.clone();
                            cx.new(move |_| HeaderTooltipView { text, theme }).into()
                        })
                        .child(
                            svg()
                                .path(ICON_UPDATE)
                                .size(px(13.0))
                                .text_color(theme.text_primary),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_primary)
                                .child(label),
                        )
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                if is_dev_build {
                                    this.open_settings_modal_on_tab(
                                        SettingsTab::Updates,
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.request_restart_to_update(cx);
                                }
                            });
                        })
                        .into_any_element(),
                )
            }

            UpdateStatus::FallbackRequired { update, .. } => {
                let tooltip = SharedString::from(format!(
                    "Update v{} Available (Manual Install) — Click for details",
                    update.version
                ));
                Some(
                    div()
                        .id("header-update-fallback-btn")
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.0))
                        .rounded_md()
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.bg_hover))
                        .tooltip(move |_window, cx| {
                            let text = tooltip.clone();
                            cx.new(move |_| HeaderTooltipView { text, theme }).into()
                        })
                        .child(
                            svg()
                                .path(ICON_UPDATE)
                                .size(px(15.0))
                                .text_color(theme.status_attention),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(4.0))
                                .right(px(4.0))
                                .size(px(6.0))
                                .rounded_full()
                                .bg(theme.status_attention),
                        )
                        .on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.open_settings_modal_on_tab(SettingsTab::Updates, window, cx);
                            });
                        })
                        .into_any_element(),
                )
            }

            UpdateStatus::Idle
            | UpdateStatus::Checking
            | UpdateStatus::UpToDate { .. }
            | UpdateStatus::Error { .. } => None,
        }
    }

    fn render_boot_update_splash(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view = cx.entity();
        let is_dev_build = self.host.update_install_target().is_dev_build();
        let is_busy = matches!(
            self.update_status,
            UpdateStatus::Idle
                | UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Verifying { .. }
        );

        let icon_badge = div()
            .id("boot-update-icon-badge")
            .flex()
            .items_center()
            .justify_center()
            .size(px(46.0))
            .rounded_xl()
            .bg(theme.accent_soft)
            .border_1()
            .border_color(theme.accent)
            .child(
                svg()
                    .path(ICON_UPDATE)
                    .size(px(22.0))
                    .text_color(theme.accent),
            );

        let icon_el = if is_busy {
            icon_badge
                .with_animation(
                    "boot-update-icon-pulse",
                    Animation::new(Duration::from_millis(1400)).repeat(),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                        el.opacity(0.6 + 0.4 * wave)
                    },
                )
                .into_any_element()
        } else {
            icon_badge.into_any_element()
        };

        let status_body: gpui::AnyElement = match &self.update_status {
            UpdateStatus::Idle | UpdateStatus::Checking => {
                let view_skip = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(Self::render_typing_dots(Uuid::nil(), theme))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_secondary)
                                    .child("Checking for updates…"),
                            ),
                    )
                    .child(button(
                        "boot-update-skip-btn",
                        "Skip",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_skip.update(cx, |this, cx| {
                                this.boot_update_splash = false;
                                this.boot_auto_restart_pending = false;
                                cx.notify();
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::UpToDate { current_version } => div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    div()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(theme.status_running),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.diff_add_text)
                        .child(format!("You're up to date (v{current_version})")),
                )
                .into_any_element(),

            UpdateStatus::Error { .. } => {
                let view_continue = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_muted)
                            .child("Couldn't check for updates — continuing…"),
                    )
                    .child(button(
                        "boot-update-err-continue-btn",
                        "Continue",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_continue.update(cx, |this, cx| {
                                this.boot_update_splash = false;
                                cx.notify();
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::Available { update } => {
                let version = update.version.clone();
                let update_for_dl = update.clone();
                let view_dl = view.clone();
                let view_notes = view.clone();
                let view_later = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.0))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child(format!("Update v{version} Available")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_muted)
                                    .child("A signed release is ready to download and install."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .child(button(
                                "boot-update-now-btn",
                                "Update Now",
                                ButtonVariant::Primary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_dl.update(cx, |this, cx| {
                                        this.boot_auto_restart_pending = true;
                                        let _ = this.host.download_update_async(update_for_dl.clone());
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(button(
                                "boot-update-notes-btn",
                                "View Notes",
                                ButtonVariant::Secondary,
                                ButtonSize::Sm,
                                &theme,
                                move |window, cx| {
                                    view_notes.update(cx, |this, cx| {
                                        this.boot_update_splash = false;
                                        this.boot_auto_restart_pending = false;
                                        this.open_settings_modal_on_tab(
                                            SettingsTab::Updates,
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .child(button(
                                "boot-update-later-btn",
                                "Later",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_later.update(cx, |this, cx| {
                                        this.boot_update_splash = false;
                                        this.boot_auto_restart_pending = false;
                                        cx.notify();
                                    });
                                },
                            )),
                    )
                    .into_any_element()
            }

            UpdateStatus::Downloading {
                update,
                total_bytes,
                ..
            } => {
                let pct = self.update_status.download_percent().unwrap_or(0);
                let has_total = total_bytes.is_some_and(|t| t > 0);
                let fraction = if has_total {
                    (pct as f32 / 100.0).clamp(0.03, 1.0)
                } else {
                    0.35
                };
                let label = if has_total {
                    format!("Downloading v{}… {pct}%", update.version)
                } else {
                    format!("Downloading v{}…", update.version)
                };
                let view_bg = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_primary)
                            .child(label),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded_full()
                            .bg(theme.bg_elevated)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(fraction))
                                    .rounded_full()
                                    .bg(theme.accent),
                            ),
                    )
                    .child(button(
                        "boot-update-bg-btn",
                        "Continue in Background",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_bg.update(cx, |this, cx| {
                                this.boot_update_splash = false;
                                this.boot_auto_restart_pending = false;
                                cx.notify();
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::Verifying { update } => {
                let view_bg = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(Self::render_typing_dots(Uuid::nil(), theme))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_secondary)
                                    .child(format!("Verifying v{} signature…", update.version)),
                            ),
                    )
                    .child(button(
                        "boot-update-verify-bg-btn",
                        "Continue in Background",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_bg.update(cx, |this, cx| {
                                this.boot_update_splash = false;
                                this.boot_auto_restart_pending = false;
                                cx.notify();
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::ReadyToRestart { update, .. } => {
                let version = update.version.clone();
                if is_dev_build {
                    let view_cont = view.clone();
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.diff_add_text)
                                .child(format!("Update v{version} Verified & Staged")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child("Dev build detected — in-place replacement is disabled."),
                        )
                        .child(button(
                            "boot-update-dev-continue-btn",
                            "Continue",
                            ButtonVariant::Secondary,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_cont.update(cx, |this, cx| {
                                    this.boot_update_splash = false;
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element()
                } else {
                    let view_restart = view.clone();
                    let view_later = view.clone();
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(theme.diff_add_text)
                                .child(if self.boot_auto_restart_pending {
                                    format!("Installing v{version} & restarting…")
                                } else {
                                    format!("Update v{version} is ready to install")
                                }),
                        )
                        .when(!self.boot_auto_restart_pending, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(button(
                                        "boot-update-restart-btn",
                                        "Restart to Update",
                                        ButtonVariant::Primary,
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_restart.update(cx, |this, cx| {
                                                this.request_restart_to_update(cx);
                                            });
                                        },
                                    ))
                                    .child(button(
                                        "boot-update-ready-later-btn",
                                        "Later",
                                        ButtonVariant::Ghost,
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_later.update(cx, |this, cx| {
                                                this.boot_update_splash = false;
                                                cx.notify();
                                            });
                                        },
                                    )),
                            )
                        })
                        .into_any_element()
                }
            }

            UpdateStatus::FallbackRequired {
                update,
                fallback_url,
                ..
            } => {
                let url = fallback_url.clone();
                let view_dmg = view.clone();
                let view_cont = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.status_attention)
                            .child(format!("Manual install required for v{}", update.version)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(button(
                                "boot-update-dmg-btn",
                                "Download DMG",
                                ButtonVariant::Primary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_dmg.update(cx, |this, cx| {
                                        let _ = this.host.open_fallback_download_sync(&url);
                                        this.boot_update_splash = false;
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(button(
                                "boot-update-fallback-later-btn",
                                "Continue",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_cont.update(cx, |this, cx| {
                                        this.boot_update_splash = false;
                                        cx.notify();
                                    });
                                },
                            )),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("boot-update-splash")
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .bg(theme.bg_app)
            .text_color(theme.text_primary)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::close_window))
            .on_action(cx.listener(|this, _: &CloseModal, _, cx| {
                this.boot_update_splash = false;
                this.boot_auto_restart_pending = false;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(18.0))
                    .w(px(400.0))
                    .max_w(gpui::relative(0.9))
                    .px(px(28.0))
                    .py(px(30.0))
                    .rounded_xl()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_default)
                    .shadow_lg()
                    .child(icon_el)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(18.0))
                                    .text_color(theme.text_primary)
                                    .child("Orchestrator"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_muted)
                                    .child(display_version()),
                            ),
                    )
                    .child(status_body),
            )
    }

    fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let theme = self.theme;
        let view = cx.entity();
        let is_dev_build = self.host.update_install_target().is_dev_build();

        if let Some(info) = self.update_status.update_info()
            && !matches!(
                self.update_status,
                UpdateStatus::Downloading { .. } | UpdateStatus::Verifying { .. }
            )
            && self.update_banner_dismissed_version.as_deref() == Some(info.version.as_str())
        {
            return None;
        }

        let (bg, border, icon_color, message, actions): (
            gpui::Hsla,
            gpui::Hsla,
            gpui::Hsla,
            String,
            gpui::AnyElement,
        ) = match &self.update_status {
            UpdateStatus::Available { update } => {
                let version = update.version.clone();
                let update_for_dl = update.clone();
                let ver_dismiss = version.clone();
                let view_dl = view.clone();
                let view_notes = view.clone();
                let view_dismiss = view.clone();
                (
                    theme.accent_soft,
                    theme.accent,
                    theme.accent,
                    format!("Orchestrator v{version} is available."),
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.0))
                        .child(button(
                            "update-banner-now-btn",
                            "Update Now",
                            ButtonVariant::Primary,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_dl.update(cx, |this, cx| {
                                    let _ = this.host.download_update_async(update_for_dl.clone());
                                    cx.notify();
                                });
                            },
                        ))
                        .child(button(
                            "update-banner-notes-btn",
                            "Details",
                            ButtonVariant::Secondary,
                            ButtonSize::Sm,
                            &theme,
                            move |window, cx| {
                                view_notes.update(cx, |this, cx| {
                                    this.open_settings_modal_on_tab(
                                        SettingsTab::Updates,
                                        window,
                                        cx,
                                    );
                                });
                            },
                        ))
                        .child(button(
                            "update-banner-dismiss-btn",
                            "×",
                            ButtonVariant::Ghost,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_dismiss.update(cx, |this, cx| {
                                    this.update_banner_dismissed_version =
                                        Some(ver_dismiss.clone());
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element(),
                )
            }

            UpdateStatus::Downloading {
                update,
                total_bytes,
                ..
            } => {
                let pct = self.update_status.download_percent().unwrap_or(0);
                let has_total = total_bytes.is_some_and(|t| t > 0);
                let fraction = if has_total {
                    (pct as f32 / 100.0).clamp(0.03, 1.0)
                } else {
                    0.35
                };
                let label = if has_total {
                    format!("Downloading Orchestrator v{}… {pct}%", update.version)
                } else {
                    format!("Downloading Orchestrator v{}…", update.version)
                };
                let view_details = view.clone();
                (
                    theme.bg_panel,
                    theme.border_default,
                    theme.accent,
                    label,
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(120.0))
                                .h(px(5.0))
                                .rounded_full()
                                .bg(theme.bg_elevated)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(fraction))
                                        .rounded_full()
                                        .bg(theme.accent),
                                ),
                        )
                        .child(button(
                            "update-banner-dl-details-btn",
                            "Details",
                            ButtonVariant::Ghost,
                            ButtonSize::Sm,
                            &theme,
                            move |window, cx| {
                                view_details.update(cx, |this, cx| {
                                    this.open_settings_modal_on_tab(
                                        SettingsTab::Updates,
                                        window,
                                        cx,
                                    );
                                });
                            },
                        ))
                        .into_any_element(),
                )
            }

            UpdateStatus::Verifying { update } => (
                theme.bg_panel,
                theme.border_default,
                theme.accent,
                format!("Verifying Orchestrator v{} signature…", update.version),
                div().into_any_element(),
            ),

            UpdateStatus::ReadyToRestart { update, .. } => {
                let version = update.version.clone();
                let ver_dismiss = version.clone();
                let view_action = view.clone();
                let view_dismiss = view.clone();
                (
                    theme.diff_add_bg,
                    theme.status_running,
                    theme.status_running,
                    if is_dev_build {
                        format!("Orchestrator v{version} verified & staged (dev build).")
                    } else {
                        format!("Orchestrator v{version} is ready to install.")
                    },
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.0))
                        .child(button(
                            "update-banner-restart-btn",
                            if is_dev_build {
                                "Details"
                            } else {
                                "Restart to Update"
                            },
                            ButtonVariant::Primary,
                            ButtonSize::Sm,
                            &theme,
                            move |window, cx| {
                                view_action.update(cx, |this, cx| {
                                    if is_dev_build {
                                        this.open_settings_modal_on_tab(
                                            SettingsTab::Updates,
                                            window,
                                            cx,
                                        );
                                    } else {
                                        this.request_restart_to_update(cx);
                                    }
                                });
                            },
                        ))
                        .child(button(
                            "update-banner-ready-dismiss-btn",
                            "×",
                            ButtonVariant::Ghost,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_dismiss.update(cx, |this, cx| {
                                    this.update_banner_dismissed_version =
                                        Some(ver_dismiss.clone());
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element(),
                )
            }

            UpdateStatus::FallbackRequired {
                update,
                fallback_url,
                ..
            } => {
                let version = update.version.clone();
                let ver_dismiss = version.clone();
                let url = fallback_url.clone();
                let view_dmg = view.clone();
                let view_dismiss = view.clone();
                (
                    theme.bg_panel,
                    theme.status_attention,
                    theme.status_attention,
                    format!("Orchestrator v{version} is available (manual install required)."),
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.0))
                        .child(button(
                            "update-banner-dmg-btn",
                            "Download DMG",
                            ButtonVariant::Secondary,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_dmg.update(cx, |this, _cx| {
                                    let _ = this.host.open_fallback_download_sync(&url);
                                });
                            },
                        ))
                        .child(button(
                            "update-banner-fallback-dismiss-btn",
                            "×",
                            ButtonVariant::Ghost,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_dismiss.update(cx, |this, cx| {
                                    this.update_banner_dismissed_version =
                                        Some(ver_dismiss.clone());
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element(),
                )
            }

            UpdateStatus::Idle
            | UpdateStatus::Checking
            | UpdateStatus::UpToDate { .. }
            | UpdateStatus::Error { .. } => return None,
        };

        Some(
            div()
                .flex()
                .flex_none()
                .w_full()
                .min_w_0()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .px(px(16.0))
                .py(px(6.0))
                .bg(bg)
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path(ICON_UPDATE)
                                .size(px(14.0))
                                .flex_none()
                                .text_color(icon_color),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(theme.text_primary)
                                .child(message),
                        ),
                )
                .child(actions)
                .into_any_element(),
        )
    }

    fn render_confirm_update_restart_modal(
        &self,
        version: String,
        active_count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let view_backdrop = cx.entity();
        let view_cancel = cx.entity();
        let view_confirm = cx.entity();
        let plural = if active_count == 1 {
            "session is"
        } else {
            "sessions are"
        };

        div()
            .id("confirm-update-restart-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_backdrop.update(cx, |this, cx| {
                    this.active_modal = None;
                    cx.notify();
                });
            })
            .child(
                div()
                    .id("confirm-update-restart-card")
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .w(px(460.0))
                    .p(px(20.0))
                    .rounded_lg()
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(theme.text_primary)
                            .child(format!("Restart to Update to v{version}?")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_secondary)
                            .child(format!(
                                "{active_count} active agent {plural} currently running or awaiting permission approval. Restarting now will stop in-flight agent turns before applying the update."
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .pt(px(4.0))
                            .child(button(
                                "confirm-update-cancel-btn",
                                "Cancel",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_cancel.update(cx, |this, cx| {
                                        this.active_modal = None;
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(button(
                                "confirm-update-proceed-btn",
                                "Restart & Update",
                                ButtonVariant::Primary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_confirm.update(cx, |this, cx| {
                                        this.active_modal = None;
                                        this.perform_restart_to_update(cx);
                                    });
                                },
                            )),
                    ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_id = self.active_session_id;
        let now_ms = now_epoch_millis();
        let view_add_project = cx.entity();
        let view_empty_add_project = cx.entity();
        let view_refresh = cx.entity();
        let view_settings = cx.entity();

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(self.sidebar_width)
            .h_full()
            .bg(theme.bg_sidebar)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.text_muted)
                            .child("Projects"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("add-project-btn")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(24.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.bg_hover))
                                    .tooltip(move |_, cx| {
                                        cx.new(move |_| HeaderTooltipView {
                                            text: SharedString::from("Add project"),
                                            theme,
                                        })
                                        .into()
                                    })
                                    .child(
                                        svg()
                                            .path(ICON_FOLDER_PLUS)
                                            .size(px(14.0))
                                            .text_color(theme.text_secondary),
                                    )
                                    .on_click(move |_, window, cx| {
                                        view_add_project.update(cx, |this, cx| {
                                            this.open_add_project_modal(window, cx);
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .id("refresh-worktrees-btn")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(24.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.bg_hover))
                                    .tooltip(move |_, cx| {
                                        cx.new(move |_| HeaderTooltipView {
                                            text: SharedString::from("Refresh projects"),
                                            theme,
                                        })
                                        .into()
                                    })
                                    .child(
                                        svg()
                                            .path(ICON_REFRESH)
                                            .size(px(13.0))
                                            .text_color(theme.text_muted),
                                    )
                                    .on_click(move |_, _, cx| {
                                        view_refresh.update(cx, |this, cx| {
                                            this.refresh_worktrees(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .when(self.projects.is_empty(), |el| {
                        el.child(
                            div()
                                .p(px(12.0))
                                .rounded_md()
                                .bg(theme.bg_panel)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.text_primary)
                                        .child("No projects yet"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child("Add a local Git repository to organize projects and spin up isolated threads."),
                                )
                                .child(button(
                                    "empty-add-project-btn",
                                    "Add project",
                                    ButtonVariant::Secondary,
                                    ButtonSize::Sm,
                                    &theme,
                                    move |window, cx| {
                                        view_empty_add_project.update(cx, |this, cx| {
                                            this.open_add_project_modal(window, cx);
                                        });
                                    },
                                )),
                        )
                    })
                    .children(self.projects.iter().map(|project| {
                        let project_id = project.id;
                        let is_collapsed = self.collapsed_projects.contains(&project_id);
                        let is_project_hovered = self.hovered_project == Some(project_id);
                        let project_sessions: Vec<_> = self
                            .sessions
                            .iter()
                            .filter(|s| s.project_id == project.id)
                            .cloned()
                            .collect();

                        let collapsed_status_dot = if is_collapsed {
                            let has_approval = project_sessions.iter().any(|s| {
                                s.status == AgentStatus::AwaitingPermission
                                    || self
                                        .pending_permissions
                                        .get(&s.id)
                                        .is_some_and(|p| !p.is_empty())
                            });
                            let has_running = project_sessions
                                .iter()
                                .any(|s| s.status == AgentStatus::Running);
                            if has_approval {
                                Some(theme.status_attention)
                            } else if has_running {
                                Some(theme.status_running)
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        let view_toggle_project = cx.entity();
                        let view_hover_project = cx.entity();
                        let view_new_thread = cx.entity();
                        let view_remove_project = cx.entity();

                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("project-row-{project_id}")))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .h(px(28.0))
                                    .px(px(6.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.bg_hover))
                                    .on_hover(move |hovered, _, cx| {
                                        view_hover_project.update(cx, |this, cx| {
                                            if *hovered {
                                                if this.hovered_project != Some(project_id) {
                                                    this.hovered_project = Some(project_id);
                                                    cx.notify();
                                                }
                                            } else if this.hovered_project == Some(project_id) {
                                                this.hovered_project = None;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .on_click(move |_, _, cx| {
                                        view_toggle_project.update(cx, |this, cx| {
                                            if !this.collapsed_projects.remove(&project_id) {
                                                this.collapsed_projects.insert(project_id);
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .min_w_0()
                                            .flex_1()
                                            .child(
                                                svg()
                                                    .path(if is_collapsed {
                                                        ICON_CHEVRON_RIGHT
                                                    } else {
                                                        ICON_CHEVRON_DOWN
                                                    })
                                                    .size(px(12.0))
                                                    .flex_none()
                                                    .text_color(theme.text_muted),
                                            )
                                            .child(
                                                svg()
                                                    .path(ICON_FOLDER)
                                                    .size(px(13.5))
                                                    .flex_none()
                                                    .text_color(theme.text_secondary),
                                            )
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_size(px(12.5))
                                                    .text_color(theme.text_primary)
                                                    .child(project.name.clone()),
                                            )
                                            .when_some(collapsed_status_dot, |el, dot| {
                                                el.child(
                                                    div()
                                                        .size(px(6.0))
                                                        .flex_none()
                                                        .rounded_full()
                                                        .bg(dot),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .flex_none()
                                            .gap(px(2.0))
                                            .when(is_project_hovered, |el| {
                                                el.child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "remove-project-{project_id}"
                                                        )))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .size(px(22.0))
                                                        .rounded_sm()
                                                        .cursor_pointer()
                                                        .text_color(theme.text_muted)
                                                        .hover(|s| {
                                                            s.bg(theme.diff_del_bg)
                                                                .text_color(theme.diff_del_text)
                                                        })
                                                        .tooltip(move |_, cx| {
                                                            cx.new(move |_| HeaderTooltipView {
                                                                text: SharedString::from(
                                                                    "Remove project",
                                                                ),
                                                                theme,
                                                            })
                                                            .into()
                                                        })
                                                        .child(
                                                            svg()
                                                                .path(ICON_TRASH)
                                                                .size(px(12.5))
                                                                .text_color(theme.text_muted),
                                                        )
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(move |_, _, cx| {
                                                            cx.stop_propagation();
                                                            view_remove_project.update(
                                                                cx,
                                                                |this, cx| {
                                                                    this.remove_project(
                                                                        project_id, cx,
                                                                    );
                                                                },
                                                            );
                                                        }),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "new-thread-for-{project_id}"
                                                    )))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .size(px(22.0))
                                                    .rounded_sm()
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme.bg_elevated))
                                                    .tooltip(move |_, cx| {
                                                        cx.new(move |_| HeaderTooltipView {
                                                            text: SharedString::from("New thread"),
                                                            theme,
                                                        })
                                                        .into()
                                                    })
                                                    .child(
                                                        svg()
                                                            .path(ICON_SQUARE_PEN)
                                                            .size(px(13.0))
                                                            .text_color(if is_project_hovered {
                                                                theme.text_primary
                                                            } else {
                                                                theme.text_muted
                                                            }),
                                                    )
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, _, cx| cx.stop_propagation(),
                                                    )
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        view_new_thread.update(cx, |this, cx| {
                                                            this.collapsed_projects
                                                                .remove(&project_id);
                                                            this.open_new_agent_modal(
                                                                Some(project_id),
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    }),
                                            ),
                                    ),
                            )
                            .when(!is_collapsed, |el| {
                                el.child(
                                    div()
                                        .ml(px(11.5))
                                        .pl(px(10.0))
                                        .border_l_1()
                                        .border_color(theme.border_subtle)
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .when(project_sessions.is_empty(), |inner| {
                                            inner.child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(5.0))
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_muted)
                                                    .child("No threads yet"),
                                            )
                                        })
                                        .children(project_sessions.into_iter().map(|session| {
                                            let is_selected = Some(session.id) == active_id;
                                            let is_hovered =
                                                self.hovered_session == Some(session.id);
                                            let session_id = session.id;
                                            let session_for_rename = session.clone();
                                            let session_for_delete = session.clone();
                                            let view_select = cx.entity();
                                            let view_hover = cx.entity();
                                            let view_rename = cx.entity();
                                            let view_delete = cx.entity();

                                            let needs_approval = session.status
                                                == AgentStatus::AwaitingPermission
                                                || self
                                                    .pending_permissions
                                                    .get(&session.id)
                                                    .is_some_and(|p| !p.is_empty());

                                            let status_dot = if needs_approval {
                                                Some(theme.status_attention)
                                            } else if session.status == AgentStatus::Running {
                                                Some(theme.status_running)
                                            } else if session.worktree_missing
                                                || session.status == AgentStatus::Error
                                            {
                                                Some(theme.status_error)
                                            } else {
                                                None
                                            };

                                            let (status_label, status_color) = if needs_approval {
                                                (
                                                    "Approval".to_string(),
                                                    theme.status_attention,
                                                )
                                            } else if session.status == AgentStatus::Running {
                                                (
                                                    "Running".to_string(),
                                                    theme.status_running,
                                                )
                                            } else if session.worktree_missing {
                                                ("Missing".to_string(), theme.diff_del_text)
                                            } else if session.status == AgentStatus::Error {
                                                ("Error".to_string(), theme.diff_del_text)
                                            } else {
                                                (
                                                    format_relative_time(
                                                        session.updated_at,
                                                        now_ms,
                                                    ),
                                                    theme.text_muted,
                                                )
                                            };

                                            div()
                                                .id(SharedString::from(format!(
                                                    "thread-{}",
                                                    session.id
                                                )))
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(6.0))
                                                .h(px(28.0))
                                                .px(px(8.0))
                                                .rounded_md()
                                                .cursor_pointer()
                                                .bg(if is_selected {
                                                    theme.bg_active
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .when(needs_approval, |row| {
                                                    row.border_1()
                                                        .border_color(theme.status_attention)
                                                })
                                                .hover(move |style| {
                                                    if is_selected {
                                                        style
                                                    } else {
                                                        style.bg(theme.bg_hover)
                                                    }
                                                })
                                                .on_hover(move |hovered, _, cx| {
                                                    view_hover.update(cx, |this, cx| {
                                                        if *hovered {
                                                            if this.hovered_session
                                                                != Some(session_id)
                                                            {
                                                                this.hovered_session =
                                                                    Some(session_id);
                                                                cx.notify();
                                                            }
                                                        } else if this.hovered_session
                                                            == Some(session_id)
                                                        {
                                                            this.hovered_session = None;
                                                            cx.notify();
                                                        }
                                                    });
                                                })
                                                .on_click(move |_, _, cx| {
                                                    view_select.update(cx, |this, cx| {
                                                        this.select_session(session_id, cx);
                                                    });
                                                })
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .min_w_0()
                                                        .flex_1()
                                                        .when_some(status_dot, |el, dot| {
                                                            el.child(
                                                                div()
                                                                    .size(px(6.0))
                                                                    .flex_none()
                                                                    .rounded_full()
                                                                    .bg(dot),
                                                            )
                                                        })
                                                        .child(
                                                            div()
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_size(px(12.5))
                                                                .text_color(if is_selected {
                                                                    theme.text_primary
                                                                } else {
                                                                    theme.text_secondary
                                                                })
                                                                .child(session.name.clone()),
                                                        ),
                                                )
                                                .child(if is_hovered {
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "rename-thread-{}",
                                                                    session.id
                                                                )))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .size(px(20.0))
                                                                .rounded_sm()
                                                                .cursor_pointer()
                                                                .hover(|s| {
                                                                    s.bg(theme.bg_elevated)
                                                                })
                                                                .tooltip(move |_, cx| {
                                                                    cx.new(move |_| {
                                                                        HeaderTooltipView {
                                                                            text: SharedString::from(
                                                                                "Rename thread",
                                                                            ),
                                                                            theme,
                                                                        }
                                                                    })
                                                                    .into()
                                                                })
                                                                .child(
                                                                    svg()
                                                                        .path(ICON_MODE_EDIT)
                                                                        .size(px(12.0))
                                                                        .text_color(
                                                                            theme.text_secondary,
                                                                        ),
                                                                )
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    |_, _, cx| {
                                                                        cx.stop_propagation()
                                                                    },
                                                                )
                                                                .on_click(move |_, window, cx| {
                                                                    cx.stop_propagation();
                                                                    view_rename.update(
                                                                        cx,
                                                                        |this, cx| {
                                                                            this.open_rename_session_modal(
                                                                                session_for_rename
                                                                                    .clone(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "delete-thread-{}",
                                                                    session.id
                                                                )))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .size(px(20.0))
                                                                .rounded_sm()
                                                                .cursor_pointer()
                                                                .hover(|s| {
                                                                    s.bg(theme.diff_del_bg)
                                                                })
                                                                .tooltip(move |_, cx| {
                                                                    cx.new(move |_| {
                                                                        HeaderTooltipView {
                                                                            text: SharedString::from(
                                                                                "Delete thread",
                                                                            ),
                                                                            theme,
                                                                        }
                                                                    })
                                                                    .into()
                                                                })
                                                                .child(
                                                                    svg()
                                                                        .path(ICON_TRASH)
                                                                        .size(px(12.0))
                                                                        .text_color(
                                                                            theme.text_secondary,
                                                                        ),
                                                                )
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    |_, _, cx| {
                                                                        cx.stop_propagation()
                                                                    },
                                                                )
                                                                .on_click(move |_, window, cx| {
                                                                    cx.stop_propagation();
                                                                    view_delete.update(
                                                                        cx,
                                                                        |this, cx| {
                                                                            this.open_delete_session_modal(
                                                                                session_for_delete
                                                                                    .clone(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                }),
                                                        )
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .flex_none()
                                                        .text_size(px(11.0))
                                                        .text_color(status_color)
                                                        .child(status_label)
                                                        .into_any_element()
                                                })
                                        })),
                                )
                            })
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .p(px(8.0))
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .id("sidebar-settings-btn")
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.bg_hover))
                            .tooltip(move |_, cx| {
                                cx.new(move |_| HeaderTooltipView {
                                    text: SharedString::from("Settings (⌘,)"),
                                    theme,
                                })
                                .into()
                            })
                            .child(
                                svg()
                                    .path(ICON_SETTINGS)
                                    .size(px(14.0))
                                    .flex_none()
                                    .text_color(theme.text_secondary),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_secondary)
                                    .child("Settings"),
                            )
                            .on_click(move |_, window, cx| {
                                view_settings.update(cx, |this, cx| {
                                    this.open_settings_modal(window, cx);
                                });
                            }),
                    ),
            )
    }

    fn render_workspace_home(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let has_projects = !self.projects.is_empty();
        let default_harness_name = self
            .config
            .default_harness()
            .map(|h| h.name.clone())
            .unwrap_or_else(|| "ACP Harness".to_string());
        let repo_count = self.projects.len();
        let agent_count = self.sessions.len();

        let view_add_repo = cx.entity();
        let view_new_agent = cx.entity();
        let view_empty_add_repo = cx.entity();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme.bg_app)
            .when_some(self.notice.clone(), |el, notice| {
                el.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .px(px(16.0))
                        .py(px(6.0))
                        .bg(if notice.is_error {
                            theme.diff_del_bg
                        } else {
                            theme.accent_soft
                        })
                        .border_b_1()
                        .border_color(if notice.is_error {
                            theme.status_error
                        } else {
                            theme.border_default
                        })
                        .text_size(px(12.0))
                        .text_color(if notice.is_error {
                            theme.diff_del_text
                        } else {
                            theme.text_primary
                        })
                        .child(notice.message),
                )
            })
            .child(
                div()
                    .id("workspace-home-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(24.0))
                            .w_full()
                            .max_w(px(900.0))
                            .mx_auto()
                            .px(px(32.0))
                            .py(px(28.0))
                            .child(
                                // Workspace Home Header
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(16.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(20.0))
                                                    .text_color(theme.text_primary)
                                                    .child("Workspace Home"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_muted)
                                                    .child(format!(
                                                        "{default_harness_name} • {} {} • {} {}",
                                                        repo_count,
                                                        if repo_count == 1 {
                                                            "repository"
                                                        } else {
                                                            "repositories"
                                                        },
                                                        agent_count,
                                                        if agent_count == 1 {
                                                            "agent worktree"
                                                        } else {
                                                            "agent worktrees"
                                                        }
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(button(
                                                "home-add-repo-btn",
                                                "+ Add Repository",
                                                if has_projects {
                                                    ButtonVariant::Secondary
                                                } else {
                                                    ButtonVariant::Primary
                                                },
                                                ButtonSize::Md,
                                                &theme,
                                                move |window, cx| {
                                                    view_add_repo.update(cx, |this, cx| {
                                                        this.open_add_project_modal(window, cx);
                                                    });
                                                },
                                            ))
                                            .when(has_projects, |el| {
                                                el.child(button(
                                                    "home-new-agent-btn",
                                                    "+ New Agent",
                                                    ButtonVariant::Primary,
                                                    ButtonSize::Md,
                                                    &theme,
                                                    move |window, cx| {
                                                        view_new_agent.update(cx, |this, cx| {
                                                            this.open_new_agent_modal(
                                                                None, window, cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                            }),
                                    ),
                            )
                            .child(if !has_projects {
                                // Clean Empty State when no repos are registered yet
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(12.0))
                                    .p(px(36.0))
                                    .rounded_lg()
                                    .bg(theme.bg_panel)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .text_color(theme.text_primary)
                                            .child("Add your first Git repository"),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(460.0))
                                            .text_size(px(12.0))
                                            .text_color(theme.text_muted)
                                            .child("Register a local Git repository to spin up isolated per-agent worktrees with built-in ACP chat, diff review, and embedded terminal."),
                                    )
                                    .child(
                                        div().pt(px(4.0)).child(button(
                                            "home-empty-add-repo-btn",
                                            "+ Add Repository",
                                            ButtonVariant::Primary,
                                            ButtonSize::Md,
                                            &theme,
                                            move |window, cx| {
                                                view_empty_add_repo.update(cx, |this, cx| {
                                                    this.open_add_project_modal(window, cx);
                                                });
                                            },
                                        )),
                                    )
                                    .into_any_element()
                            } else {
                                // Repository cards with their agent worktrees
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(14.0))
                                    .children(self.projects.iter().map(|project| {
                                        let project_id = project.id;
                                        let project_sessions: Vec<AgentSessionSummary> = self
                                            .sessions
                                            .iter()
                                            .filter(|s| s.project_id == project_id)
                                            .cloned()
                                            .collect();
                                        let view_new_agent_repo = cx.entity();

                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(12.0))
                                            .p(px(16.0))
                                            .rounded_lg()
                                            .bg(theme.bg_panel)
                                            .border_1()
                                            .border_color(theme.border_subtle)
                                            .child(
                                                // Repo Card Header
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(12.0))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(3.0))
                                                            .min_w_0()
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(8.0))
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(14.0))
                                                                            .text_color(
                                                                                theme.text_primary,
                                                                            )
                                                                            .child(
                                                                                project
                                                                                    .name
                                                                                    .clone(),
                                                                            ),
                                                                    )
                                                                    .child(tag(
                                                                        project
                                                                            .default_branch
                                                                            .clone(),
                                                                        theme.bg_elevated,
                                                                        theme.text_secondary,
                                                                        theme.border_default,
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(theme.text_muted)
                                                                    .child(
                                                                        project
                                                                            .root_path
                                                                            .display()
                                                                            .to_string(),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(button(
                                                        SharedString::from(format!(
                                                            "home-repo-new-agent-{}",
                                                            project_id
                                                        )),
                                                        "+ New Agent",
                                                        ButtonVariant::Secondary,
                                                        ButtonSize::Sm,
                                                        &theme,
                                                        move |window, cx| {
                                                            view_new_agent_repo.update(
                                                                cx,
                                                                |this, cx| {
                                                                    this.open_new_agent_modal(
                                                                        Some(project_id),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            );
                                                        },
                                                    )),
                                            )
                                            .child(if project_sessions.is_empty() {
                                                div()
                                                    .px(px(12.0))
                                                    .py(px(10.0))
                                                    .rounded_md()
                                                    .bg(theme.bg_app)
                                                    .border_1()
                                                    .border_color(theme.border_subtle)
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_muted)
                                                    .child("No agent worktrees yet — click + New Agent to create one.")
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(6.0))
                                                    .children(project_sessions.into_iter().map(
                                                        |session| {
                                                            let sid = session.id;
                                                            let view_select = cx.entity();
                                                            let needs_approval = session.status
                                                                == AgentStatus::AwaitingPermission;
                                                            let dot_color = match session.status {
                                                                AgentStatus::Idle => {
                                                                    theme.status_idle
                                                                }
                                                                AgentStatus::Running => {
                                                                    theme.status_running
                                                                }
                                                                AgentStatus::AwaitingPermission => {
                                                                    theme.status_attention
                                                                }
                                                                AgentStatus::Error => {
                                                                    theme.status_error
                                                                }
                                                            };

                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "home-agent-card-{sid}"
                                                                )))
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .gap(px(12.0))
                                                                .px(px(12.0))
                                                                .py(px(10.0))
                                                                .rounded_md()
                                                                .cursor_pointer()
                                                                .bg(theme.bg_app)
                                                                .border_1()
                                                                .border_color(theme.border_subtle)
                                                                .hover(move |s| {
                                                                    s.bg(theme.bg_hover)
                                                                        .border_color(
                                                                            theme.border_default,
                                                                        )
                                                                })
                                                                .on_click(move |_, _, cx| {
                                                                    view_select.update(
                                                                        cx,
                                                                        |this, cx| {
                                                                            this.select_session(
                                                                                sid, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                })
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(10.0))
                                                                        .min_w_0()
                                                                        .child(
                                                                            div()
                                                                                .size(px(8.0))
                                                                                .rounded_full()
                                                                                .bg(dot_color),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .flex()
                                                                                .flex_col()
                                                                                .gap(px(2.0))
                                                                                .child(
                                                                                    div()
                                                                                        .text_size(
                                                                                            px(13.0),
                                                                                        )
                                                                                        .text_color(
                                                                                            theme.text_primary,
                                                                                        )
                                                                                        .child(
                                                                                            session
                                                                                                .name
                                                                                                .clone(),
                                                                                        ),
                                                                                )
                                                                                .child(
                                                                                    div()
                                                                                        .text_size(
                                                                                            px(11.0),
                                                                                        )
                                                                                        .text_color(
                                                                                            theme.text_muted,
                                                                                        )
                                                                                        .child(
                                                                                            format!(
                                                                                                "{} • {}",
                                                                                                session.branch,
                                                                                                session.harness_name
                                                                                            ),
                                                                                        ),
                                                                                ),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap(px(6.0))
                                                                        .when(
                                                                            needs_approval,
                                                                            |el| {
                                                                                el.child(tag(
                                                                                    "Approval",
                                                                                    theme.bg_elevated,
                                                                                    theme.status_attention,
                                                                                    theme.status_attention,
                                                                                ))
                                                                            },
                                                                        )
                                                                        .when(
                                                                            !needs_approval
                                                                                && session.status
                                                                                    == AgentStatus::Running,
                                                                            |el| {
                                                                                el.child(tag(
                                                                                    "Running",
                                                                                    theme.diff_add_bg,
                                                                                    theme.diff_add_text,
                                                                                    theme.status_running,
                                                                                ))
                                                                            },
                                                                        )
                                                                        .when(
                                                                            session.worktree_missing,
                                                                            |el| {
                                                                                el.child(tag(
                                                                                    "Missing",
                                                                                    theme.diff_del_bg,
                                                                                    theme.diff_del_text,
                                                                                    theme.status_error,
                                                                                ))
                                                                            },
                                                                        )
                                                                        .when(
                                                                            session.is_dirty,
                                                                            |el| {
                                                                                el.child(
                                                                                    div()
                                                                                        .text_size(px(11.0))
                                                                                        .text_color(theme.status_attention)
                                                                                        .child(format!(
                                                                                            "• {} mod",
                                                                                            session.changed_files
                                                                                        )),
                                                                                )
                                                                            },
                                                                        )
                                                                        .child(mode_badge(
                                                                            session.permission_mode,
                                                                            &theme,
                                                                        )),
                                                                )
                                                        },
                                                    ))
                                                    .into_any_element()
                                            })
                                    }))
                                    .into_any_element()
                            }),
                    ),
            )
    }

    fn render_workspace(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_session = self.active_session().cloned();
        let active_mode = active_session
            .as_ref()
            .map(|s| s.permission_mode)
            .unwrap_or_default();

        let messages: &[ChatMessage] = self
            .active_session_id
            .and_then(|id| self.messages.get(&id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let pending_perms = self
            .active_session_id
            .and_then(|id| self.pending_permissions.get(&id))
            .cloned()
            .unwrap_or_default();

        let view_for_msgs = cx.entity();
        let view_for_perms = cx.entity();
        let composer_for_send = self.composer.clone();
        let view_for_send = cx.entity();
        let view_for_cancel = cx.entity();
        let view_empty_add_repo = cx.entity();
        let view_empty_new_agent = cx.entity();
        let is_running = active_session
            .as_ref()
            .map(|s| {
                matches!(
                    s.status,
                    AgentStatus::Running | AgentStatus::AwaitingPermission
                )
            })
            .unwrap_or(false);

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme.bg_app)
            .child(
                // Active agent metadata strip
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(16.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.bg_panel)
                    .child(if let Some(session) = &active_session {
                        let reveal_path = session.worktree_path.clone();
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_primary)
                                    .child(session.name.clone()),
                            )
                            .child(tag(
                                session.branch.clone(),
                                theme.bg_elevated,
                                theme.text_secondary,
                                theme.border_default,
                            ))
                            .child(tag(
                                session.harness_name.clone(),
                                theme.bg_elevated,
                                theme.text_muted,
                                theme.border_subtle,
                            ))
                            .child(
                                div()
                                    .id("reveal-worktree-path")
                                    .cursor_pointer()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .hover(|s| s.bg(theme.bg_hover).text_color(theme.text_primary))
                                    .child(format!("📂 {}", session.worktree_path.display()))
                                    .on_click(move |_, _, cx| {
                                        cx.reveal_path(&reveal_path);
                                    }),
                            )
                    } else {
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_muted)
                            .child("No active agent worktree selected")
                    })
                    .child(if let Some(session) = &active_session {
                        div().child(status_badge(session.status, &theme))
                    } else {
                        div()
                    }),
            )
            .when_some(self.notice.clone(), |el, notice| {
                let show_settings_action = notice.is_error
                    && (notice.message.contains("harness")
                        || notice.message.contains("ACP")
                        || notice.message.contains("command"));
                let view_notice_settings = cx.entity();

                el.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .px(px(16.0))
                        .py(px(6.0))
                        .bg(if notice.is_error {
                            theme.diff_del_bg
                        } else {
                            theme.accent_soft
                        })
                        .border_b_1()
                        .border_color(if notice.is_error {
                            theme.status_error
                        } else {
                            theme.border_default
                        })
                        .text_size(px(12.0))
                        .text_color(if notice.is_error {
                            theme.diff_del_text
                        } else {
                            theme.text_primary
                        })
                        .child(notice.message)
                        .when(show_settings_action, |r| {
                            r.child(button(
                                "notice-open-settings-btn",
                                "Open Settings",
                                ButtonVariant::Secondary,
                                ButtonSize::Sm,
                                &theme,
                                move |window, cx| {
                                    view_notice_settings.update(cx, |this, cx| {
                                        this.open_settings_modal(window, cx);
                                    });
                                },
                            ))
                        }),
                )
            })
            .when_some(
                active_session
                    .as_ref()
                    .filter(|s| s.worktree_missing)
                    .cloned(),
                |el, missing_session| {
                    let view_remove = cx.entity();
                    el.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .px(px(16.0))
                            .py(px(8.0))
                            .bg(theme.diff_del_bg)
                            .border_b_1()
                            .border_color(theme.status_error)
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.diff_del_text)
                                    .child(format!(
                                        "Worktree missing on disk: `{}`",
                                        missing_session.worktree_path.display()
                                    )),
                            )
                            .child(button(
                                "remove-missing-session-btn",
                                "Remove Missing Session",
                                ButtonVariant::Danger,
                                ButtonSize::Sm,
                                &theme,
                                move |window, cx| {
                                    view_remove.update(cx, |this, cx| {
                                        this.open_delete_session_modal(
                                            missing_session.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            )),
                    )
                },
            )
            .child(if active_session.is_none() {
                // Empty state onboarding
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.0))
                    .p(px(24.0))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .text_color(theme.text_primary)
                            .child(if self.projects.is_empty() {
                                "Add a Local Git Repository"
                            } else {
                                "Create an Agent Worktree"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_muted)
                            .child(if self.projects.is_empty() {
                                "Register any local Git repo to spin up isolated per-agent worktrees."
                            } else {
                                "Create an isolated Git worktree for your agent, then open it in your IDE or terminal."
                            }),
                    )
                    .child(if self.projects.is_empty() {
                        button(
                            "empty-add-repo-btn",
                            "+ Add Git Repository",
                            ButtonVariant::Primary,
                            ButtonSize::Md,
                            &theme,
                            move |window, cx| {
                                view_empty_add_repo.update(cx, |this, cx| {
                                    this.open_add_project_modal(window, cx);
                                });
                            },
                        )
                        .into_any_element()
                    } else {
                        button(
                            "empty-new-agent-btn",
                            "+ New Agent Worktree",
                            ButtonVariant::Primary,
                            ButtonSize::Md,
                            &theme,
                            move |window, cx| {
                                view_empty_new_agent.update(cx, |this, cx| {
                                    this.open_new_agent_modal(None, window, cx);
                                });
                            },
                        )
                        .into_any_element()
                    })
                    .into_any_element()
            } else {
                // Scrollable conversation stream with smart auto-scroll
                div()
                    .id("conversation-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.chat_scroll_handle)
                    .on_scroll(cx.listener(|this, _ev: &ScrollEvent, _window, cx| {
                        this.chat_user_scrolled = true;
                        this.chat_scroll_pending = false;
                        this.chat_smooth_scroll_active = false;
                        this.chat_scroll_settle_ticks = 0;
                        cx.notify();
                    }))
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .children(messages.iter().map(|msg| {
                        self.render_chat_message(msg, view_for_msgs.clone())
                    }))
                    .into_any_element()
            })
            .when(!pending_perms.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .py(px(10.0))
                        .bg(theme.bg_panel)
                        .border_t_1()
                        .border_color(theme.status_attention)
                        .children(pending_perms.into_iter().map(|perm| {
                            self.render_permission_card(perm, view_for_perms.clone())
                        })),
                )
            })
            .child(
                // Prompt composer dock with compact Permission <select> dropdown
                div()
                    .flex_none()
                    .flex()
                    .items_end()
                    .gap(px(8.0))
                    .p(px(12.0))
                    .bg(theme.bg_panel)
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(self.render_permission_select(active_mode, cx))
                    .child(self.render_model_selector(active_session.as_ref(), cx))
                    .child(self.render_effort_selector(active_session.as_ref(), cx))
                    .child(self.composer.clone())
                    .child(if is_running {
                        div()
                            .id("stop-turn-btn")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(32.0))
                            .rounded_md()
                            .bg(theme.diff_del_bg)
                            .border_1()
                            .border_color(theme.status_error)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.status_error))
                            .active(|s| s.opacity(0.85))
                            .child(
                                svg()
                                    .path(ICON_STOP)
                                    .size(px(14.0))
                                    .text_color(theme.diff_del_text),
                            )
                            .on_click(move |_, _, cx| {
                                view_for_cancel.update(cx, |this, cx| {
                                    this.cancel_active_turn(cx);
                                });
                            })
                            .into_any_element()
                    } else {
                        div()
                            .id("send-prompt-btn")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(32.0))
                            .rounded_md()
                            .bg(theme.accent)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.accent_hover))
                            .active(|s| s.opacity(0.85))
                            .child(
                                svg()
                                    .path(ICON_SEND)
                                    .size(px(15.0))
                                    .text_color(theme.text_on_accent),
                            )
                            .on_click(move |_, window, cx| {
                                let maybe_text = composer_for_send
                                    .update(cx, |input, cx| input.take_trimmed(window, cx));
                                if let Some(text) = maybe_text {
                                    view_for_send.update(cx, |this, cx| {
                                        this.submit_prompt(text, cx);
                                    });
                                }
                            })
                            .into_any_element()
                    }),
            )
    }

    fn render_permission_select(
        &self,
        active_mode: PermissionMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_open = self.permission_menu_open;
        let view_toggle = cx.entity();

        let mode_icon = |mode: PermissionMode| match mode {
            PermissionMode::Plan => ICON_MODE_PLAN,
            PermissionMode::Edit => ICON_MODE_EDIT,
            PermissionMode::Auto => ICON_MODE_AUTO,
        };

        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("permission-select-trigger")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .h(px(32.0))
                    .min_w(px(88.0))
                    .px(px(10.0))
                    .rounded_md()
                    .bg(theme.bg_elevated)
                    .border_1()
                    .border_color(if is_open {
                        theme.border_focus
                    } else {
                        theme.border_default
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        view_toggle.update(cx, |this, cx| {
                            this.permission_menu_open = !this.permission_menu_open;
                            if this.permission_menu_open {
                                this.open_config_menu = None;
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                svg()
                                    .path(mode_icon(active_mode))
                                    .size(px(13.0))
                                    .flex_none()
                                    .text_color(theme.text_secondary),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child(active_mode.label()),
                            ),
                    )
                    .child(
                        svg()
                            .path(ICON_CHEVRON_DOWN)
                            .size(px(12.0))
                            .flex_none()
                            .text_color(theme.text_muted),
                    ),
            )
            .when(is_open, |el| {
                el.child(
                    div()
                        .id("permission-select-menu")
                        .absolute()
                        .bottom(px(38.0))
                        .left_0()
                        .w(px(124.0))
                        .p(px(4.0))
                        .rounded_md()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_default)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(PermissionMode::ALL.into_iter().map(|mode| {
                            let is_selected = mode == active_mode;
                            let view_opt = cx.entity();

                            div()
                                .id(SharedString::from(format!(
                                    "perm-select-opt-{}",
                                    mode.label()
                                )))
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded_sm()
                                .cursor_pointer()
                                .bg(if is_selected {
                                    theme.bg_active
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(move |s| {
                                    if is_selected { s } else { s.bg(theme.bg_hover) }
                                })
                                .on_click(move |_, _, cx| {
                                    view_opt.update(cx, |this, cx| {
                                        this.permission_menu_open = false;
                                        this.set_permission_mode(mode, cx);
                                    });
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            svg()
                                                .path(mode_icon(mode))
                                                .size(px(13.0))
                                                .flex_none()
                                                .text_color(if is_selected {
                                                    theme.text_primary
                                                } else {
                                                    theme.text_secondary
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(theme.text_primary)
                                                .child(mode.label()),
                                        ),
                                )
                                .when(is_selected, |r| {
                                    r.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.border_focus)
                                            .child("✓"),
                                    )
                                })
                        })),
                )
            })
    }

    fn render_model_selector(
        &self,
        active_session: Option<&AgentSessionSummary>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let model_opt = self
            .active_session_id
            .and_then(|sid| self.session_config_options.get(&sid))
            .and_then(|opts| {
                opts.iter()
                    .find(|o| o.category == SessionConfigCategory::Model)
                    .cloned()
            });

        if let Some(opt) = model_opt {
            return self
                .render_config_option_select(opt, cx)
                .into_any_element();
        }

        // Before ACP `session/new` returns config options (or if harness doesn't advertise models),
        // show a subtle status pill with the saved model name (or "Model…") that retries connect on click.
        let theme = self.theme;
        let fallback_label = active_session
            .and_then(|s| s.model_name.clone())
            .unwrap_or_else(|| "Model".to_string());
        let menu_id = "__model_fallback__".to_string();
        let is_open = self.open_config_menu.as_deref() == Some(menu_id.as_str());
        let view_toggle = cx.entity();

        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("model-select-fallback-trigger")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .h(px(32.0))
                    .max_w(px(170.0))
                    .px(px(10.0))
                    .rounded_md()
                    .bg(theme.bg_elevated)
                    .border_1()
                    .border_color(if is_open {
                        theme.border_focus
                    } else {
                        theme.border_default
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        view_toggle.update(cx, |this, cx| {
                            this.permission_menu_open = false;
                            if this.open_config_menu.as_deref() == Some("__model_fallback__") {
                                this.open_config_menu = None;
                            } else {
                                this.open_config_menu = Some("__model_fallback__".to_string());
                                if let Some(sid) = this.active_session_id {
                                    let _ = this.host.connect_session_sync(sid);
                                }
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .child(fallback_label),
                    )
                    .child(
                        svg()
                            .path(ICON_CHEVRON_DOWN)
                            .size(px(12.0))
                            .flex_none()
                            .text_color(theme.text_muted),
                    ),
            )
            .when(is_open, |el| {
                el.child(
                    div()
                        .id("model-select-fallback-popover")
                        .absolute()
                        .left_0()
                        .bottom(px(36.0))
                        .w(px(260.0))
                        .p(px(10.0))
                        .rounded_md()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_default)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .text_size(px(11.5))
                        .line_height(px(17.0))
                        .text_color(theme.text_muted)
                        .child("Connecting to ACP harness for available models… If this harness doesn't advertise selectable models, its default model will be used."),
                )
            })
            .into_any_element()
    }

    fn render_effort_selector(
        &self,
        active_session: Option<&AgentSessionSummary>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let effort_opt = self
            .active_session_id
            .and_then(|sid| self.session_config_options.get(&sid))
            .and_then(|opts| {
                opts.iter()
                    .find(|o| o.category == SessionConfigCategory::ThoughtLevel)
                    .cloned()
            });

        if let Some(opt) = effort_opt {
            return self
                .render_config_option_select(opt, cx)
                .into_any_element();
        }

        // Only show a compact placeholder if the session is still warming up (no config options
        // received yet) or already has a saved effort preference; once connected, if the active
        // model/harness doesn't support effort levels, stay cleanly hidden.
        let has_loaded_options = self
            .active_session_id
            .and_then(|sid| self.session_config_options.get(&sid))
            .is_some_and(|opts| !opts.is_empty());

        if has_loaded_options {
            return div().into_any_element();
        }

        let Some(saved_effort) = active_session.and_then(|s| s.effort_name.clone()) else {
            return div().into_any_element();
        };

        let theme = self.theme;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .h(px(32.0))
            .px(px(10.0))
            .rounded_md()
            .bg(theme.bg_elevated)
            .border_1()
            .border_color(theme.border_default)
            .text_size(px(12.0))
            .text_color(theme.text_muted)
            .child(saved_effort)
            .into_any_element()
    }

    fn render_config_option_select(
        &self,
        opt: SessionSelectOption,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let opt_id = opt.id.clone();
        let is_open = self.open_config_menu.as_deref() == Some(opt_id.as_str());
        let trigger_label = opt.current_choice_name().to_string();
        let view_toggle = cx.entity();
        let opt_id_for_toggle = opt_id.clone();

        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id(SharedString::from(format!("config-select-trigger-{opt_id}")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .h(px(32.0))
                    .max_w(px(190.0))
                    .px(px(10.0))
                    .rounded_md()
                    .bg(theme.bg_elevated)
                    .border_1()
                    .border_color(if is_open {
                        theme.border_focus
                    } else {
                        theme.border_default
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_hover))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        let id = opt_id_for_toggle.clone();
                        view_toggle.update(cx, |this, cx| {
                            this.permission_menu_open = false;
                            if this.open_config_menu.as_deref() == Some(id.as_str()) {
                                this.open_config_menu = None;
                            } else {
                                this.open_config_menu = Some(id);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child(trigger_label),
                    )
                    .child(
                        svg()
                            .path(ICON_CHEVRON_DOWN)
                            .size(px(12.0))
                            .flex_none()
                            .text_color(theme.text_muted),
                    ),
            )
            .when(is_open, |el| {
                let current_val = opt.current_value.clone();
                let choices = opt.choices.clone();
                let header_title = opt.name.to_uppercase();
                let mut last_group: Option<String> = None;

                let mut rows = vec![
                    div()
                        .px(px(8.0))
                        .pt(px(4.0))
                        .pb(px(4.0))
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .text_size(px(10.0))
                        .text_color(theme.text_muted)
                        .child(header_title)
                        .into_any_element(),
                ];
                for (idx, choice) in choices.into_iter().enumerate() {
                    if choice.group.is_some() && choice.group != last_group {
                        if let Some(group_name) = choice.group.clone() {
                            rows.push(
                                div()
                                    .px(px(8.0))
                                    .pt(if idx == 0 { px(4.0) } else { px(8.0) })
                                    .pb(px(2.0))
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child(group_name.to_uppercase())
                                    .into_any_element(),
                            );
                        }
                        last_group = choice.group.clone();
                    }

                    let is_selected = choice.value == current_val;
                    let view_pick = cx.entity();
                    let cfg_id = opt_id.clone();
                    let val = choice.value.clone();

                    rows.push(
                        div()
                            .id(SharedString::from(format!(
                                "config-opt-{opt_id}-{idx}"
                            )))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded_sm()
                            .cursor_pointer()
                            .bg(if is_selected {
                                theme.bg_active
                            } else {
                                gpui::transparent_black()
                            })
                            .hover(move |s| {
                                if is_selected { s } else { s.bg(theme.bg_hover) }
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                let cid = cfg_id.clone();
                                let v = val.clone();
                                view_pick.update(cx, |this, cx| {
                                    this.set_active_config_option(cid, v, cx);
                                });
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child(choice.name),
                                    )
                                    .when_some(choice.description, |inner, desc| {
                                        inner.child(
                                            div()
                                                .text_size(px(10.5))
                                                .text_color(theme.text_muted)
                                                .child(desc),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(theme.accent)
                                    .child(if is_selected { "✓" } else { "" }),
                            )
                            .into_any_element(),
                    );
                }

                el.child(
                    div()
                        .id(SharedString::from(format!("config-select-popover-{opt_id}")))
                        .absolute()
                        .left_0()
                        .bottom(px(36.0))
                        .min_w(px(250.0))
                        .max_w(px(340.0))
                        .max_h(px(280.0))
                        .overflow_y_scroll()
                        .p(px(4.0))
                        .rounded_md()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_default)
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .children(rows),
                )
            })
    }

    fn render_permission_card(
        &self,
        perm: PendingPermission,
        view: Entity<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let session_id = perm.session_id;
        let request_id = perm.request_id;
        let options = perm.options;
        let has_options = !options.is_empty();
        let view_fallback = view.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded_md()
            .bg(theme.bg_elevated)
            .border_1()
            .border_color(theme.status_attention)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(tag(
                                "Permission Required",
                                theme.bg_panel,
                                theme.status_attention,
                                theme.status_attention,
                            ))
                            .child(tag(
                                perm.kind.clone(),
                                theme.bg_panel,
                                theme.text_secondary,
                                theme.border_default,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("Edit mode"),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.text_primary)
                    .child(perm.title),
            )
            .when_some(perm.detail, |el, detail| {
                el.child(
                    div()
                        .p(px(8.0))
                        .rounded_sm()
                        .bg(theme.bg_terminal)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(theme.text_secondary)
                        .child(detail),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.0))
                    .children(options.into_iter().enumerate().map(|(idx, choice)| {
                        let view_btn = view.clone();
                        let opt_id = choice.option_id.clone();
                        let variant = if choice.is_allow {
                            if idx == 0 {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            }
                        } else {
                            ButtonVariant::Danger
                        };

                        button(
                            SharedString::from(format!("perm-opt-{request_id}-{idx}")),
                            choice.label,
                            variant,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_btn.update(cx, |this, cx| {
                                    this.resolve_permission(
                                        session_id,
                                        request_id,
                                        Some(opt_id.clone()),
                                        cx,
                                    );
                                });
                            },
                        )
                    }))
                    .when(!has_options, |el| {
                        el.child(button(
                            SharedString::from(format!("perm-cancel-{request_id}")),
                            "Cancel",
                            ButtonVariant::Danger,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_fallback.update(cx, |this, cx| {
                                    this.resolve_permission(session_id, request_id, None, cx);
                                });
                            },
                        ))
                    }),
            )
    }

    fn render_chat_message(&self, msg: &ChatMessage, view: Entity<Self>) -> impl IntoElement {
        let theme = self.theme;
        let msg_id = msg.id;

        // System messages render as subtle centered status pills rather than chat boxes.
        if msg.role == ChatMessageRole::System {
            return div()
                .flex()
                .w_full()
                .justify_center()
                .py(px(2.0))
                .child(
                    div()
                        .max_w(px(640.0))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded_md()
                        .bg(theme.bg_sidebar)
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(theme.text_muted)
                        .child(msg.text.clone()),
                )
                .into_any_element();
        }

        // User messages render as crisp right-aligned accent bubbles, preserving newlines.
        if msg.role == ChatMessageRole::User {
            let user_body = if msg.text.contains('\n') {
                let lines: Vec<String> = msg.text.split('\n').map(ToString::to_string).collect();
                div()
                    .flex()
                    .flex_col()
                    .children(lines.into_iter().map(|line| {
                        div()
                            .min_h(px(20.0))
                            .child(if line.is_empty() {
                                " ".to_string()
                            } else {
                                line
                            })
                    }))
                    .into_any_element()
            } else {
                div().child(msg.text.clone()).into_any_element()
            };

            return div()
                .flex()
                .w_full()
                .justify_end()
                .child(
                    div()
                        .max_w(px(560.0))
                        .px(px(14.0))
                        .py(px(9.0))
                        .rounded_xl()
                        .bg(theme.accent)
                        .text_size(px(13.0))
                        .line_height(px(20.0))
                        .text_color(theme.text_on_accent)
                        .child(user_body),
                )
                .into_any_element();
        }

        // Error messages render as left-aligned red alert bubbles.
        if msg.role == ChatMessageRole::Error {
            return div()
                .flex()
                .w_full()
                .justify_start()
                .child(
                    div()
                        .max_w(px(680.0))
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded_xl()
                        .bg(theme.diff_del_bg)
                        .border_1()
                        .border_color(theme.status_error)
                        .text_size(px(12.5))
                        .line_height(px(19.0))
                        .text_color(theme.diff_del_text)
                        .child(msg.text.clone()),
                )
                .into_any_element();
        }

        // Assistant messages render as left-aligned elevated bubbles.
        let displayed_text = self.displayed_message_text(msg);
        let is_revealing_stream = self
            .stream_cursors
            .get(&msg_id)
            .map(|c| c.displayed_bytes < msg.text.len())
            .unwrap_or(false);
        let thoughts_expanded = self.expanded_thoughts.contains(&msg_id);
        let has_thoughts = !msg.thoughts.trim().is_empty();
        let thoughts_len = msg.thoughts.len();
        let view_thoughts = view.clone();
        let stop_note = (!msg.is_streaming && !is_revealing_stream)
            .then(|| msg.stop_reason.as_deref())
            .flatten()
            .filter(|r| *r != "end_turn")
            .map(|r| match r {
                "cancelled" => "Cancelled".to_string(),
                other => format!("Stopped ({other})"),
            });

        // Before any text, thoughts, or tool calls arrive, show a sleek animated `• • •` typing bubble.
        if msg.is_streaming
            && displayed_text.is_empty()
            && msg.tool_calls.is_empty()
            && !has_thoughts
        {
            return div()
                .flex()
                .w_full()
                .justify_start()
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded_xl()
                        .bg(theme.bg_panel)
                        .border_1()
                        .border_color(theme.border_default)
                        .child(Self::render_typing_dots(msg_id, theme)),
                )
                .into_any_element();
        }

        // If a turn ended (e.g. cancelled) before any content arrived, render a clean subtle caption — no nested box.
        if !msg.is_streaming
            && msg.text.is_empty()
            && msg.tool_calls.is_empty()
            && !has_thoughts
        {
            let label = stop_note.unwrap_or_else(|| "No response".to_string());
            return div()
                .flex()
                .w_full()
                .justify_center()
                .py(px(2.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(label),
                )
                .into_any_element();
        }

        div()
            .flex()
            .w_full()
            .justify_start()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .max_w(px(680.0))
                    .min_w_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded_xl()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_default)
                    .when(has_thoughts, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .rounded_sm()
                                .bg(theme.bg_app)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .id(SharedString::from(format!("thought-toggle-{msg_id}")))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.bg_hover))
                                        .on_click(move |_, _, cx| {
                                            view_thoughts.update(cx, |this, cx| {
                                                if !this.expanded_thoughts.remove(&msg_id) {
                                                    this.expanded_thoughts.insert(msg_id);
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_muted)
                                                .child(format!(
                                                    "{} Thinking ({thoughts_len} chars)",
                                                    if thoughts_expanded { "▾" } else { "▸" }
                                                )),
                                        ),
                                )
                                .when(thoughts_expanded, |inner| {
                                    inner.child(
                                        div()
                                            .px(px(10.0))
                                            .py(px(8.0))
                                            .border_t_1()
                                            .border_color(theme.border_subtle)
                                            .text_size(px(12.0))
                                            .line_height(px(18.0))
                                            .text_color(theme.text_muted)
                                            .child(msg.thoughts.clone()),
                                    )
                                }),
                        )
                    })
                    .when(!msg.tool_calls.is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .w_full()
                                .min_w_0()
                                .gap(px(6.0))
                                .children(msg.tool_calls.iter().map(|tc| {
                                    let tool_key = format!("{msg_id}:{}", tc.id);
                                    let is_expanded = self.expanded_tools.contains(&tool_key);
                                    let has_detail = tc.detail.is_some();
                                    let view_tool = view.clone();
                                    let title_text = if tc.title.contains(['\n', '\r']) {
                                        tc.title
                                            .lines()
                                            .map(str::trim)
                                            .filter(|l| !l.is_empty())
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                    } else {
                                        tc.title.clone()
                                    };

                                    let dot_color = match tc.status {
                                        ToolCallState::Pending => theme.status_idle,
                                        ToolCallState::InProgress => theme.status_attention,
                                        ToolCallState::Completed => theme.status_running,
                                        ToolCallState::Failed => theme.status_error,
                                    };

                                    div()
                                        .flex()
                                        .flex_col()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .rounded_sm()
                                        .bg(theme.bg_app)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "tool-card-{tool_key}"
                                                )))
                                                .flex()
                                                .w_full()
                                                .min_w_0()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .px(px(8.0))
                                                .py(px(6.0))
                                                .when(has_detail, |row| {
                                                    let key = tool_key.clone();
                                                    row.cursor_pointer()
                                                        .hover(|s| s.bg(theme.bg_hover))
                                                        .on_click(move |_, _, cx| {
                                                            view_tool.update(cx, |this, cx| {
                                                                if !this
                                                                    .expanded_tools
                                                                    .remove(&key)
                                                                {
                                                                    this.expanded_tools
                                                                        .insert(key.clone());
                                                                }
                                                                cx.notify();
                                                            });
                                                        })
                                                })
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_auto()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .flex_none()
                                                                .size(px(7.0))
                                                                .rounded_full()
                                                                .bg(dot_color),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_auto()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_size(px(12.0))
                                                                .text_color(theme.text_primary)
                                                                .child(title_text),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .when(!tc.kind.is_empty(), |r| {
                                                            r.child(tag(
                                                                tc.kind.clone(),
                                                                theme.bg_elevated,
                                                                theme.text_muted,
                                                                theme.border_subtle,
                                                            ))
                                                        })
                                                        .child(
                                                            div()
                                                                .whitespace_nowrap()
                                                                .text_size(px(11.0))
                                                                .text_color(theme.text_muted)
                                                                .child(if has_detail {
                                                                    format!(
                                                                        "{} {}",
                                                                        tc.status.label(),
                                                                        if is_expanded {
                                                                            "▾"
                                                                        } else {
                                                                            "▸"
                                                                        }
                                                                    )
                                                                } else {
                                                                    tc.status.label().to_string()
                                                                }),
                                                        ),
                                                ),
                                        )
                                        .when(is_expanded, |card| {
                                            card.when_some(tc.detail.clone(), |inner, detail| {
                                                inner.child(
                                                    div()
                                                        .w_full()
                                                        .min_w_0()
                                                        .px(px(10.0))
                                                        .py(px(8.0))
                                                        .border_t_1()
                                                        .border_color(theme.border_subtle)
                                                        .bg(theme.bg_terminal)
                                                        .text_size(px(11.0))
                                                        .line_height(px(16.0))
                                                        .text_color(theme.text_secondary)
                                                        .child(detail),
                                                )
                                            })
                                        })
                                })),
                        )
                    })
                    .child(if displayed_text.is_empty() && msg.is_streaming {
                        div().child(Self::render_typing_dots(msg_id, theme))
                    } else if !displayed_text.is_empty() {
                        let copied_key = self.copied_code_block.as_ref().map(|(k, _)| k.clone());
                        let view_copy = view.clone();
                        let on_copy = move |key, code, _window: &mut Window, cx: &mut App| {
                            view_copy.update(cx, |this, cx| {
                                this.copy_code_block(key, code, cx);
                            });
                        };
                        if let Some(cached) = self.markdown_cache.get(&msg_id) {
                            div().w_full().child(render_prepared_markdown(
                                msg_id.to_string(),
                                &cached.prepared,
                                copied_key,
                                theme,
                                on_copy,
                            ))
                        } else {
                            div().w_full().child(render_markdown(
                                msg_id.to_string(),
                                displayed_text,
                                copied_key,
                                theme,
                                on_copy,
                            ))
                        }
                    } else {
                        div()
                    })
                    .when_some(stop_note, |el, note| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(note),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_typing_dots(id_prefix: Uuid, theme: Theme) -> impl IntoElement {
        let dot_color = theme.text_secondary;
        div()
            .flex()
            .items_center()
            .gap(px(5.0))
            .h(px(18.0))
            .px(px(2.0))
            .children((0..3).map(move |idx| {
                let phase = idx as f32 * 0.22;
                div()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(dot_color)
                    .with_animation(
                        SharedString::from(format!("typing-dot-{id_prefix}-{idx}")),
                        Animation::new(Duration::from_millis(1050)).repeat(),
                        move |dot, delta| {
                            let t = (delta - phase).rem_euclid(1.0);
                            let wave = if t < 0.45 {
                                (t / 0.45 * std::f32::consts::PI).sin()
                            } else {
                                0.0
                            };
                            dot.opacity(0.3 + 0.7 * wave).mt(px(-3.5 * wave))
                        },
                    )
            }))
    }

    fn render_diff_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_tab = cx.entity();
        let view_refresh = cx.entity();
        let view_all_files = cx.entity();
        let view_commit = cx.entity();
        let view_push = cx.entity();
        let commit_input_for_btn = self.commit_input.clone();

        let active_session = self.active_session().cloned();
        let session_turns: Vec<TurnCheckpoint> = self
            .active_session_id
            .and_then(|sid| self.turns.get(&sid).cloned())
            .unwrap_or_default();
        let current_turn_num = self
            .active_session_id
            .and_then(|sid| self.selected_turn.get(&sid).copied())
            .or_else(|| session_turns.last().map(|t| t.turn_number));
        let active_turn_prompt = current_turn_num.and_then(|n| {
            session_turns
                .iter()
                .find(|t| t.turn_number == n)
                .map(|t| t.prompt_summary.clone())
        });

        let diff_tabs = vec![
            TabOption {
                id: "diff-tab-turn".into(),
                label: "Turn Diff".into(),
                value: DiffTab::Turn,
            },
            TabOption {
                id: "diff-tab-branch".into(),
                label: "Branch Diff".into(),
                value: DiffTab::Branch,
            },
        ];

        let diff = &self.active_diff;
        let visible_files: Vec<_> = diff
            .files
            .iter()
            .filter(|f| {
                self.selected_diff_file
                    .as_deref()
                    .map(|sel| sel == f.path.as_str())
                    .unwrap_or(true)
            })
            .cloned()
            .collect();

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(self.diff_width)
            .h_full()
            .bg(theme.bg_panel)
            .child(
                // Diff panel header: Title + Turn/Branch tabs + Refresh
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("DIFF REVIEW"),
                            )
                            .when(!diff.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(11.0))
                                        .child(
                                            div()
                                                .text_color(theme.diff_add_text)
                                                .child(format!("+{}", diff.total_additions)),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme.diff_del_text)
                                                .child(format!("-{}", diff.total_deletions)),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(tab_bar(
                                diff_tabs,
                                self.diff_tab,
                                &theme,
                                move |tab, _, cx| {
                                    view_tab.update(cx, |this, cx| {
                                        this.set_diff_tab(tab, cx);
                                    });
                                },
                            ))
                            .child(button(
                                "refresh-diff-btn",
                                "↻",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_refresh.update(cx, |this, cx| {
                                        this.reload_active_diff();
                                        cx.notify();
                                    });
                                },
                            )),
                    ),
            )
            .when(self.diff_tab == DiffTab::Turn && !session_turns.is_empty(), |el| {
                el.child(
                    // Turn selector bar
                    div()
                        .flex()
                        .flex_none()
                        .flex_col()
                        .gap(px(6.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .bg(theme.bg_sidebar)
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(4.0))
                                .children(session_turns.iter().map(|turn| {
                                    let is_selected = Some(turn.turn_number) == current_turn_num;
                                    let num = turn.turn_number;
                                    let view_turn = cx.entity();
                                    button(
                                        SharedString::from(format!("diff-turn-pill-{num}")),
                                        format!("Turn {num}"),
                                        if is_selected {
                                            ButtonVariant::Active
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_turn.update(cx, |this, cx| {
                                                this.select_turn_number(num, cx);
                                            });
                                        },
                                    )
                                })),
                        )
                        .when_some(active_turn_prompt.clone(), |inner, prompt| {
                            inner.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(format!("Prompt: {prompt}")),
                            )
                        }),
                )
            })
            .child(
                // Scrollable Changed Files + Unified Line-by-Line Diff Body
                div()
                    .id("diff-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .when(active_session.is_none(), |el| {
                        el.child(
                            div()
                                .p(px(12.0))
                                .rounded_md()
                                .bg(theme.bg_elevated)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child("Select or create an agent worktree to review diffs."),
                        )
                    })
                    .when(active_session.is_some() && diff.is_empty(), |el| {
                        el.child(
                            div()
                                .p(px(12.0))
                                .rounded_md()
                                .bg(theme.bg_elevated)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child(if self.diff_tab == DiffTab::Turn {
                                    if session_turns.is_empty() {
                                        "No agent turns recorded yet. Send a prompt to capture a Turn Diff, or switch to Branch Diff."
                                    } else {
                                        "No file changes were made during this turn."
                                    }
                                } else {
                                    "Working tree and branch have no changes compared to base branch."
                                }),
                        )
                    })
                    .when(!diff.is_empty(), |el| {
                        el.child(
                            // Changed files summary list
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .p(px(8.0))
                                .rounded_md()
                                .bg(theme.bg_sidebar)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .pb(px(4.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_muted)
                                                .child(format!(
                                                    "{} FILE(S) CHANGED",
                                                    diff.files.len()
                                                )),
                                        )
                                        .when(self.selected_diff_file.is_some(), |r| {
                                            r.child(button(
                                                "diff-show-all-files",
                                                "Show All",
                                                ButtonVariant::Ghost,
                                                ButtonSize::Sm,
                                                &theme,
                                                move |_, cx| {
                                                    view_all_files.update(cx, |this, cx| {
                                                        this.selected_diff_file = None;
                                                        cx.notify();
                                                    });
                                                },
                                            ))
                                        }),
                                )
                                .children(diff.files.iter().enumerate().map(|(idx, file)| {
                                    let is_selected = self
                                        .selected_diff_file
                                        .as_deref()
                                        .map(|p| p == file.path.as_str())
                                        .unwrap_or(false);
                                    let path_for_select = file.path.clone();
                                    let path_for_revert = file.path.clone();
                                    let view_select = cx.entity();
                                    let view_revert = cx.entity();

                                    let (badge_bg, badge_text, badge_border) = match file.status {
                                        FileChangeStatus::Added => (
                                            theme.diff_add_bg,
                                            theme.diff_add_text,
                                            theme.status_running,
                                        ),
                                        FileChangeStatus::Deleted => (
                                            theme.diff_del_bg,
                                            theme.diff_del_text,
                                            theme.status_error,
                                        ),
                                        FileChangeStatus::Renamed => (
                                            theme.bg_elevated,
                                            theme.status_attention,
                                            theme.status_attention,
                                        ),
                                        FileChangeStatus::Modified => (
                                            theme.accent_soft,
                                            theme.text_primary,
                                            theme.accent,
                                        ),
                                    };

                                    div()
                                        .id(SharedString::from(format!("diff-file-row-{idx}")))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.0))
                                        .px(px(6.0))
                                        .py(px(4.0))
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .bg(if is_selected {
                                            theme.bg_active
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .hover(move |s| {
                                            if is_selected { s } else { s.bg(theme.bg_hover) }
                                        })
                                        .on_click(move |_, _, cx| {
                                            view_select.update(cx, |this, cx| {
                                                if this.selected_diff_file.as_deref()
                                                    == Some(path_for_select.as_str())
                                                {
                                                    this.selected_diff_file = None;
                                                } else {
                                                    this.selected_diff_file =
                                                        Some(path_for_select.clone());
                                                }
                                                cx.notify();
                                            });
                                        })
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .min_w_0()
                                                .flex_1()
                                                .child(tag(
                                                    file.status.short_label(),
                                                    badge_bg,
                                                    badge_text,
                                                    badge_border,
                                                ))
                                                .child(
                                                    div()
                                                        .text_size(px(12.0))
                                                        .text_color(theme.text_primary)
                                                        .overflow_hidden()
                                                        .child(file.path.clone()),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(3.0))
                                                        .text_size(px(11.0))
                                                        .child(
                                                            div()
                                                                .text_color(theme.diff_add_text)
                                                                .child(format!(
                                                                    "+{}",
                                                                    file.additions
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_color(theme.diff_del_text)
                                                                .child(format!(
                                                                    "-{}",
                                                                    file.deletions
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "revert-file-{idx}"
                                                        )))
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded_sm()
                                                        .text_size(px(10.0))
                                                        .text_color(theme.text_muted)
                                                        .border_1()
                                                        .border_color(theme.border_subtle)
                                                        .hover(|s| {
                                                            s.bg(theme.diff_del_bg)
                                                                .border_color(theme.status_error)
                                                                .text_color(theme.diff_del_text)
                                                        })
                                                        .child("Revert")
                                                        .on_click(move |_, _, cx| {
                                                            cx.stop_propagation();
                                                            view_revert.update(cx, |this, cx| {
                                                                this.revert_diff_file(
                                                                    path_for_revert.clone(),
                                                                    cx,
                                                                );
                                                            });
                                                        }),
                                                ),
                                        )
                                })),
                        )
                    })
                    .children(visible_files.into_iter().map(|file| {
                        let header_label = if let Some(old) = &file.old_path {
                            format!("{old} → {}", file.path)
                        } else {
                            file.path.clone()
                        };

                        div()
                            .flex()
                            .flex_col()
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border_subtle)
                            .bg(theme.bg_terminal)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .bg(theme.bg_elevated)
                                    .border_b_1()
                                    .border_color(theme.border_subtle)
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child(header_label),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(11.0))
                                            .child(
                                                div()
                                                    .text_color(theme.diff_add_text)
                                                    .child(format!("+{}", file.additions)),
                                            )
                                            .child(
                                                div()
                                                    .text_color(theme.diff_del_text)
                                                    .child(format!("-{}", file.deletions)),
                                            ),
                                    ),
                            )
                            .when(file.is_binary, |el| {
                                el.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(8.0))
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child("Binary file changed (diff preview omitted)."),
                                )
                            })
                            .children(file.hunks.into_iter().map(|hunk| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .px(px(10.0))
                                            .py(px(3.0))
                                            .bg(theme.bg_sidebar)
                                            .border_y_1()
                                            .border_color(theme.border_subtle)
                                            .text_size(px(11.0))
                                            .text_color(theme.border_focus)
                                            .child(hunk.header),
                                    )
                                    .children(hunk.lines.into_iter().map(|line| {
                                        let (bg, text_color, prefix) = match line.kind {
                                            DiffLineKind::Added => {
                                                (theme.diff_add_bg, theme.diff_add_text, "+")
                                            }
                                            DiffLineKind::Removed => {
                                                (theme.diff_del_bg, theme.diff_del_text, "-")
                                            }
                                            DiffLineKind::Context => (
                                                gpui::transparent_black(),
                                                theme.text_secondary,
                                                " ",
                                            ),
                                        };
                                        let old_str = line
                                            .old_lineno
                                            .map(|n| n.to_string())
                                            .unwrap_or_default();
                                        let new_str = line
                                            .new_lineno
                                            .map(|n| n.to_string())
                                            .unwrap_or_default();

                                        div()
                                            .flex()
                                            .items_start()
                                            .w_full()
                                            .bg(bg)
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .font_family(mono_font_family())
                                            .text_size(px(11.0))
                                            .line_height(px(16.0))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(30.0))
                                                    .pr(px(4.0))
                                                    .text_color(theme.text_muted)
                                                    .child(old_str),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(30.0))
                                                    .pr(px(4.0))
                                                    .text_color(theme.text_muted)
                                                    .child(new_str),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .w(px(12.0))
                                                    .text_color(text_color)
                                                    .child(prefix),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_color(text_color)
                                                    .child(line.content),
                                            )
                                    }))
                            }))
                    })),
            )
            .when_some(active_session, |el, session| {
                // Git Actions Footer: Commit message + Commit + Push
                el.child(
                    div()
                        .flex()
                        .flex_none()
                        .flex_col()
                        .gap(px(6.0))
                        .p(px(10.0))
                        .bg(theme.bg_sidebar)
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(px(11.0))
                                .child(
                                    div()
                                        .text_color(if session.is_dirty {
                                            theme.status_attention
                                        } else {
                                            theme.text_muted
                                        })
                                        .child(if session.is_dirty {
                                            format!(
                                                "{} uncommitted change(s)",
                                                session.changed_files
                                            )
                                        } else {
                                            "Working tree clean".to_string()
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(theme.text_muted)
                                        .child(session.branch.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(self.commit_input.clone())
                                .child(button(
                                    "diff-commit-btn",
                                    "Commit",
                                    ButtonVariant::Primary,
                                    ButtonSize::Md,
                                    &theme,
                                    move |window, cx| {
                                        let maybe_msg = commit_input_for_btn.update(
                                            cx,
                                            |input, cx| input.take_trimmed(window, cx),
                                        );
                                        if let Some(msg) = maybe_msg {
                                            view_commit.update(cx, |this, cx| {
                                                this.commit_active_worktree(msg, cx);
                                            });
                                        } else {
                                            view_commit.update(cx, |this, cx| {
                                                this.set_error_notice(
                                                    "Enter a commit message first.",
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                ))
                                .child(button(
                                    "diff-push-btn",
                                    "Push",
                                    ButtonVariant::Secondary,
                                    ButtonSize::Md,
                                    &theme,
                                    move |_, cx| {
                                        view_push.update(cx, |this, cx| {
                                            this.push_active_branch(cx);
                                        });
                                    },
                                )),
                        ),
                )
            })
    }

    fn render_terminal_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_add = cx.entity();
        let view_close = cx.entity();

        let active_session = self.active_session().cloned();
        let active_session_id = active_session.as_ref().map(|s| s.id);

        let tabs: Vec<TerminalTabEntry> = active_session_id
            .and_then(|sid| self.session_terminals.get(&sid).cloned())
            .unwrap_or_default();

        let active_tid = active_session_id
            .and_then(|sid| self.active_terminal_for_session.get(&sid).copied())
            .or_else(|| tabs.first().map(|t| t.summary.id));

        let active_entry = active_tid.and_then(|tid| {
            tabs.iter()
                .find(|t| t.summary.id == tid)
                .cloned()
        });

        div()
            .flex()
            .flex_col()
            .flex_none()
            .h(self.terminal_height)
            .w_full()
            .bg(theme.bg_terminal)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(5.0))
                    .bg(theme.bg_panel)
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("TERMINAL"),
                            )
                            .children(tabs.iter().map(|entry| {
                                let tid = entry.summary.id;
                                let is_active = Some(tid) == active_tid;
                                let view_sel = cx.entity();
                                let view_kill = cx.entity();
                                let entry_view = entry.view.clone();
                                let sid = entry.summary.session_id;

                                div()
                                    .id(SharedString::from(format!("term-tab-{tid}")))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .bg(if is_active {
                                        theme.bg_active
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .border_1()
                                    .border_color(if is_active {
                                        theme.border_default
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(move |s| {
                                        if is_active { s } else { s.bg(theme.bg_hover) }
                                    })
                                    .on_click(move |_, window, cx| {
                                        let handle = entry_view.focus_handle(cx);
                                        window.focus(&handle, cx);
                                        view_sel.update(cx, |this, cx| {
                                            this.active_terminal_for_session.insert(sid, tid);
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(if is_active {
                                                theme.text_primary
                                            } else {
                                                theme.text_muted
                                            })
                                            .child(entry.summary.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("term-close-{tid}")))
                                            .px(px(3.0))
                                            .rounded_sm()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .hover(|s| {
                                                s.bg(theme.diff_del_bg)
                                                    .text_color(theme.diff_del_text)
                                            })
                                            .child("×")
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                view_kill.update(cx, |this, cx| {
                                                    this.close_terminal_tab(sid, tid, cx);
                                                });
                                            }),
                                    )
                            }))
                            .when_some(active_session_id, |el, sid| {
                                el.child(button(
                                    "add-term-tab-btn",
                                    "+",
                                    ButtonVariant::Ghost,
                                    ButtonSize::Sm,
                                    &theme,
                                    move |window, cx| {
                                        view_add.update(cx, |this, cx| {
                                            if let Err(err) =
                                                this.spawn_terminal_tab(sid, Some(window), cx)
                                            {
                                                this.set_error_notice(err, cx);
                                            }
                                        });
                                    },
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when_some(active_entry.as_ref(), |el, entry| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(entry.summary.shell.clone()),
                                )
                            })
                            .child(button(
                                "close-term-drawer-btn",
                                "Hide",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_close.update(cx, |this, cx| {
                                        this.terminal_open = false;
                                        cx.notify();
                                    });
                                },
                            )),
                    ),
            )
            .child(if let Some(entry) = active_entry {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(entry.view)
                    .into_any_element()
            } else if let Some(sid) = active_session_id {
                let view_spawn = cx.entity();
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("No open terminal tabs for this worktree."),
                    )
                    .child(button(
                        "open-first-term-btn",
                        "+ Open Shell",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |window, cx| {
                            view_spawn.update(cx, |this, cx| {
                                if let Err(err) = this.spawn_terminal_tab(sid, Some(window), cx) {
                                    this.set_error_notice(err, cx);
                                }
                            });
                        },
                    ))
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child("Select or create an agent worktree to launch an embedded shell.")
                    .into_any_element()
            })
    }

    fn render_vertical_resize_handle(
        &self,
        id: &'static str,
        target: ResizeTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_dragging = self
            .active_resize
            .map(|r| r.target == target)
            .unwrap_or(false);

        div()
            .id(id)
            .flex_none()
            .w(px(5.0))
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .bg(if is_dragging {
                theme.border_focus
            } else {
                theme.border_subtle
            })
            .hover(move |style| style.bg(theme.border_focus))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    let start_size = match target {
                        ResizeTarget::Sidebar => f32::from(this.sidebar_width),
                        ResizeTarget::DiffPanel => f32::from(this.diff_width),
                        ResizeTarget::TerminalDrawer => f32::from(this.terminal_height),
                    };
                    this.active_resize = Some(ResizeState {
                        target,
                        start_coord: f32::from(event.position.x),
                        start_size,
                    });
                    cx.notify();
                }),
            )
    }

    fn render_horizontal_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let is_dragging = self
            .active_resize
            .map(|r| r.target == ResizeTarget::TerminalDrawer)
            .unwrap_or(false);

        div()
            .id("terminal-resize-handle")
            .flex_none()
            .h(px(5.0))
            .w_full()
            .cursor(CursorStyle::ResizeUpDown)
            .bg(if is_dragging {
                theme.border_focus
            } else {
                theme.border_subtle
            })
            .hover(move |style| style.bg(theme.border_focus))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    this.active_resize = Some(ResizeState {
                        target: ResizeTarget::TerminalDrawer,
                        start_coord: f32::from(event.position.y),
                        start_size: f32::from(this.terminal_height),
                    });
                    cx.notify();
                }),
            )
    }
}

impl Focusable for OrchestratorShell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for OrchestratorShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        if let Some(wizard) = self.onboarding_wizard.clone() {
            return div()
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .font_family(ui_font_family())
                .bg(theme.bg_app)
                .text_color(theme.text_primary)
                .track_focus(&self.focus_handle)
                .on_action(cx.listener(Self::close_window))
                .child(wizard)
                .into_any_element();
        }

        if self.boot_update_splash {
            return self.render_boot_update_splash(cx).into_any_element();
        }

        let has_active_session = self.active_session_id.is_some();

        if has_active_session {
            self.sync_markdown_cache_for_active_session();

            if self.chat_user_scrolled {
                self.chat_user_scrolled = false;
                let max_y = f32::from(self.chat_scroll_handle.max_offset().y).abs();
                let scrolled = f32::from(self.chat_scroll_handle.offset().y).abs();
                let distance_from_bottom = (max_y - scrolled).max(0.0);
                self.chat_auto_scroll = max_y <= 1.0 || distance_from_bottom <= 48.0;
                if !self.chat_auto_scroll {
                    self.chat_smooth_scroll_active = false;
                    self.chat_scroll_settle_ticks = 0;
                }
            } else if self.chat_scroll_pending && self.chat_auto_scroll {
                self.chat_scroll_pending = false;
                self.chat_scroll_handle.scroll_to_bottom();
                let handle = self.chat_scroll_handle.clone();
                let entity = cx.entity().downgrade();
                window.on_next_frame(move |_window, cx| {
                    let still_sticky = entity
                        .upgrade()
                        .map(|e| e.read(cx).chat_auto_scroll)
                        .unwrap_or(false);
                    if still_sticky {
                        handle.scroll_to_bottom();
                    }
                });
            }
        }

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .font_family(ui_font_family())
            .bg(theme.bg_app)
            .text_color(theme.text_primary)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_diff_panel))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_open_command_palette))
            .on_action(cx.listener(Self::on_close_modal))
            .on_action(cx.listener(Self::close_window))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let mut changed = false;
                    if this.permission_menu_open {
                        this.permission_menu_open = false;
                        changed = true;
                    }
                    if this.open_config_menu.take().is_some() {
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(self.render_header(cx))
            .when_some(self.render_update_banner(cx), |el, banner| el.child(banner))
            .child(
                // Main horizontal split: Sidebar | (Workspace Home OR Active Workspace + Terminal) | Diff Review
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(self.sidebar_open, |el| {
                        el.child(self.render_sidebar(cx)).child(
                            self.render_vertical_resize_handle(
                                "sidebar-resize-handle",
                                ResizeTarget::Sidebar,
                                cx,
                            ),
                        )
                    })
                    .child(if has_active_session {
                        // Active Agent Workspace + collapsible Bottom Terminal Drawer
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.render_workspace(cx))
                            .when(self.terminal_open, |el| {
                                el.child(self.render_horizontal_resize_handle(cx))
                                    .child(self.render_terminal_drawer(cx))
                            })
                            .into_any_element()
                    } else {
                        // Clean Workspace Home (no dead composer, terminal drawer, or diff panel)
                        self.render_workspace_home(cx).into_any_element()
                    })
                    .when(has_active_session && self.diff_open, |el| {
                        el.child(self.render_vertical_resize_handle(
                            "diff-resize-handle",
                            ResizeTarget::DiffPanel,
                            cx,
                        ))
                        .child(self.render_diff_panel(cx))
                    }),
            )
            .when_some(self.active_modal.clone(), |el, modal| match modal {
                ActiveModal::Settings(view) => el.child(view),
                ActiveModal::AddProject(view) => el.child(view),
                ActiveModal::NewAgent(view) => el.child(view),
                ActiveModal::DeleteSession(view) => el.child(view),
                ActiveModal::RenameSession(view) => el.child(view),
                ActiveModal::CommandPalette(view) => el.child(view),
                ActiveModal::ConfirmUpdateRestart {
                    version,
                    active_count,
                } => el.child(self.render_confirm_update_restart_modal(version, active_count, cx)),
            })
            .into_any_element()
    }
}

struct HeaderTooltipView {
    text: SharedString,
    theme: Theme,
}

impl Render for HeaderTooltipView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded_md()
            .bg(self.theme.bg_elevated)
            .border_1()
            .border_color(self.theme.border_default)
            .shadow_md()
            .text_size(px(11.0))
            .text_color(self.theme.text_primary)
            .child(self.text.clone())
    }
}

fn truncate_notification_text(input: &str, max_chars: usize) -> String {
    let single_line: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn clamp_to_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn advance_one_word(text: &str, start: usize) -> usize {
    let start = clamp_to_char_boundary(text, start);
    if start >= text.len() {
        return text.len();
    }

    let rest = &text[start..];
    let mut ws_end = 0;
    for (rel, ch) in rest.char_indices() {
        if ch.is_whitespace() {
            ws_end = rel + ch.len_utf8();
        } else {
            break;
        }
    }
    if ws_end >= rest.len() {
        return text.len();
    }

    let word_slice = &rest[ws_end..];
    let mut chars_in_word = 0usize;
    for (rel, ch) in word_slice.char_indices() {
        if ch.is_whitespace() {
            return start + ws_end + rel;
        }
        chars_in_word += 1;
        let ch_end = start + ws_end + rel + ch.len_utf8();
        if chars_in_word >= MAX_WORD_STEP_CHARS {
            return ch_end;
        }
        if chars_in_word >= WORD_DELIMITER_BREAK_MIN_CHARS
            && matches!(
                ch,
                '/' | '.' | '_' | '-' | ':' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}'
            )
        {
            return ch_end;
        }
    }

    text.len()
}

fn advance_one_char(text: &str, start: usize) -> usize {
    let start = clamp_to_char_boundary(text, start);
    if start >= text.len() {
        return text.len();
    }
    let Some(ch) = text[start..].chars().next() else {
        return text.len();
    };
    start + ch.len_utf8()
}

fn advance_stream_cursor(text: &str, start: usize, mode: StreamPaceMode, steps: usize) -> usize {
    let mut pos = clamp_to_char_boundary(text, start);
    for _ in 0..steps {
        if pos >= text.len() {
            break;
        }
        pos = match mode {
            StreamPaceMode::Word => advance_one_word(text, pos),
            StreamPaceMode::Char => advance_one_char(text, pos),
        };
    }
    pos
}

fn count_remaining_steps(text: &str, start: usize, mode: StreamPaceMode, cap: usize) -> usize {
    let mut pos = clamp_to_char_boundary(text, start);
    let mut count = 0;
    while pos < text.len() && count < cap {
        let next = advance_stream_cursor(text, pos, mode, 1);
        if next <= pos {
            break;
        }
        pos = next;
        count += 1;
    }
    count
}

fn now_epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_relative_time(updated_at_ms: u64, now_ms: u64) -> String {
    if updated_at_ms == 0 {
        return String::new();
    }
    let elapsed_secs = now_ms.saturating_sub(updated_at_ms) / 1000;
    if elapsed_secs < 60 {
        "now".to_string()
    } else if elapsed_secs < 3600 {
        format!("{}m", elapsed_secs / 60)
    } else if elapsed_secs < 86_400 {
        format!("{}h", elapsed_secs / 3600)
    } else if elapsed_secs < 86_400 * 7 {
        format!("{}d", elapsed_secs / 86_400)
    } else {
        format!("{}w", elapsed_secs / (86_400 * 7))
    }
}

fn compute_steps_per_second(
    mode: StreamPaceMode,
    remaining_steps: usize,
    is_streaming: bool,
) -> f32 {
    let rem = remaining_steps as f32;
    match (mode, is_streaming) {
        (StreamPaceMode::Word, true) => (16.0 + rem * 3.2).clamp(16.0, 420.0),
        (StreamPaceMode::Word, false) => (40.0 + rem * 8.0).clamp(40.0, 600.0),
        (StreamPaceMode::Char, true) => (75.0 + rem * 3.5).clamp(75.0, 2400.0),
        (StreamPaceMode::Char, false) => (200.0 + rem * 8.0).clamp(200.0, 3600.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_stream_cursor_reveals_whole_words_preserving_whitespace() {
        let text = "Hello world!\n\nNext line";
        let p1 = advance_stream_cursor(text, 0, StreamPaceMode::Word, 1);
        assert_eq!(&text[..p1], "Hello");
        let p2 = advance_stream_cursor(text, p1, StreamPaceMode::Word, 1);
        assert_eq!(&text[..p2], "Hello world!");
        let p3 = advance_stream_cursor(text, p2, StreamPaceMode::Word, 1);
        assert_eq!(&text[..p3], "Hello world!\n\nNext");
        let p4 = advance_stream_cursor(text, p3, StreamPaceMode::Word, 1);
        assert_eq!(&text[..p4], text);
        assert_eq!(advance_stream_cursor(text, p4, StreamPaceMode::Word, 3), text.len());
    }

    #[test]
    fn word_stream_cursor_splits_long_unbroken_tokens_and_multibyte_utf8() {
        let long_path = "https://example.com/very/long/path/segment/file.rs";
        let p1 = advance_stream_cursor(long_path, 0, StreamPaceMode::Word, 1);
        assert!(p1 < long_path.len());
        assert!(long_path.is_char_boundary(p1));

        let cjk = "这是一段没有空格的很长的中文测试文本用来验证平滑流式输出不会越界";
        let mut pos = 0;
        let mut steps = 0;
        while pos < cjk.len() {
            let next = advance_stream_cursor(cjk, pos, StreamPaceMode::Word, 1);
            assert!(next > pos);
            assert!(cjk.is_char_boundary(next));
            pos = next;
            steps += 1;
        }
        assert!(steps >= 2);
    }

    #[test]
    fn adaptive_stream_rate_accelerates_with_backlog_and_on_finish() {
        let low = compute_steps_per_second(StreamPaceMode::Word, 2, true);
        let high = compute_steps_per_second(StreamPaceMode::Word, 40, true);
        let finishing = compute_steps_per_second(StreamPaceMode::Word, 10, false);
        let streaming = compute_steps_per_second(StreamPaceMode::Word, 10, true);
        assert!(high > low);
        assert!(finishing > streaming);
    }

    #[test]
    fn format_relative_time_renders_compact_units() {
        let now = 1_700_000_000_000u64;
        assert_eq!(format_relative_time(0, now), "");
        assert_eq!(format_relative_time(now - 15_000, now), "now");
        assert_eq!(format_relative_time(now - 5 * 60_000, now), "5m");
        assert_eq!(format_relative_time(now - 3 * 3_600_000, now), "3h");
        assert_eq!(format_relative_time(now - 2 * 86_400_000, now), "2d");
        assert_eq!(format_relative_time(now - 14 * 86_400_000, now), "2w");
    }
}
