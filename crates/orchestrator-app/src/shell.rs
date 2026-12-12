use crate::settings::{SettingsEvent, SettingsView};
use crate::theme::{
    DIFF_DEFAULT_WIDTH, DIFF_MAX_WIDTH, DIFF_MIN_WIDTH, HEADER_HEIGHT, SIDEBAR_DEFAULT_WIDTH,
    SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, TERMINAL_DEFAULT_HEIGHT, TERMINAL_MAX_HEIGHT,
    TERMINAL_MIN_HEIGHT, Theme,
};
use crate::ui::{
    ButtonSize, ButtonVariant, TabOption, TextInput, TextInputEvent, button, mode_badge,
    status_badge, tab_bar, tag,
};
use gpui::{
    App, Context, CursorStyle, Entity, FocusHandle, Focusable, IntoElement, KeyBinding,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Window, actions, div,
    prelude::*, px,
};
use orchestrator_host::LocalHost;
use orchestrator_protocol::{
    AgentSessionId, AgentSessionSummary, AgentStatus, AppConfig, HostClient, HostInfo,
    PermissionMode, ProjectSummary,
};
use std::collections::HashMap;
use std::sync::Arc;

actions!(
    orchestrator_shell,
    [
        ToggleSidebar,
        ToggleDiffPanel,
        ToggleTerminal,
        OpenSettings,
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

#[derive(Debug, Clone)]
struct DemoMessage {
    role: &'static str,
    body: String,
}

pub struct OrchestratorShell {
    host: Arc<LocalHost>,
    host_info: HostInfo,
    config: AppConfig,
    projects: Vec<ProjectSummary>,
    sessions: Vec<AgentSessionSummary>,
    active_session_id: Option<AgentSessionId>,
    messages: HashMap<AgentSessionId, Vec<DemoMessage>>,

    focus_handle: FocusHandle,
    composer: Entity<TextInput>,
    settings_modal: Option<Entity<SettingsView>>,
    theme: Theme,

    sidebar_open: bool,
    sidebar_width: Pixels,

    diff_open: bool,
    diff_width: Pixels,
    diff_tab: DiffTab,

    terminal_open: bool,
    terminal_height: Pixels,
    terminal_tabs: Vec<String>,
    active_terminal_tab: usize,

    active_resize: Option<ResizeState>,
    status_notice: Option<SharedString>,
}

impl OrchestratorShell {
    pub fn new(
        host: Arc<LocalHost>,
        projects: Vec<ProjectSummary>,
        sessions: Vec<AgentSessionSummary>,
        cx: &mut Context<Self>,
    ) -> Self {
        let theme = Theme::dark();
        let host_info = host.info().clone();
        let config = host.config_snapshot();
        let active_session_id = sessions.first().map(|s| s.id);

        let mut messages = HashMap::new();
        for session in &sessions {
            messages.insert(
                session.id,
                vec![
                    DemoMessage {
                        role: "System",
                        body: format!(
                            "Step 1.1 shell preview — worktree `{}` on branch `{}` (harness: {}).",
                            session.worktree_path.display(),
                            session.branch,
                            session.harness_name
                        ),
                    },
                    DemoMessage {
                        role: "Assistant",
                        body: "Type a message below and press Enter (or click Send) to test raw GPUI text input, focus, and scrollable conversation layout. Real ACP streaming arrives in Step 1.4.".to_string(),
                    },
                ],
            );
        }

        let composer = cx.new(|cx| {
            TextInput::new(
                "Message agent (press Enter to test input & scroll)...",
                theme,
                cx,
            )
        });

        cx.subscribe(&composer, |this, _input, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submit(text) = event {
                this.append_user_message(text.clone(), cx);
            }
        })
        .detach();

        let effective_shell = config
            .external_tools
            .shell_override
            .as_deref()
            .unwrap_or(&host_info.default_shell);
        let shell_name = std::path::Path::new(effective_shell)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("zsh")
            .to_string();

        Self {
            host,
            host_info,
            config,
            projects,
            sessions,
            active_session_id,
            messages,
            focus_handle: cx.focus_handle(),
            composer,
            settings_modal: None,
            theme,
            sidebar_open: true,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            diff_open: true,
            diff_width: DIFF_DEFAULT_WIDTH,
            diff_tab: DiffTab::Turn,
            terminal_open: true,
            terminal_height: TERMINAL_DEFAULT_HEIGHT,
            terminal_tabs: vec![format!("{shell_name} (1)")],
            active_terminal_tab: 0,
            active_resize: None,
            status_notice: None,
        }
    }

    pub fn composer_focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }

    fn active_session(&self) -> Option<&AgentSessionSummary> {
        let id = self.active_session_id?;
        self.sessions.iter().find(|s| s.id == id)
    }

    fn append_user_message(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            return;
        };
        let mode = self
            .active_session()
            .map(|s| s.permission_mode)
            .unwrap_or_default();

        let entry = self.messages.entry(session_id).or_default();
        entry.push(DemoMessage {
            role: "You",
            body: text.clone(),
        });
        entry.push(DemoMessage {
            role: "Assistant",
            body: format!(
                "[Step 1.1 echo • {} mode] Received: \"{}\"",
                mode.label(),
                text
            ),
        });
        self.status_notice = None;
        cx.notify();
    }

    fn select_session(&mut self, session_id: AgentSessionId, cx: &mut Context<Self>) {
        self.active_session_id = Some(session_id);
        self.status_notice = None;
        cx.notify();
    }

    fn set_permission_mode(&mut self, mode: PermissionMode, cx: &mut Context<Self>) {
        let Some(session_id) = self.active_session_id else {
            return;
        };
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            session.permission_mode = mode;
        }
        let host = self.host.clone();
        cx.background_spawn(async move {
            let _ = host.set_permission_mode(session_id, mode).await;
        })
        .detach();
        self.status_notice = Some(format!("Permission mode set to {} ({})", mode.label(), mode.description()).into());
        cx.notify();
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
        cx.notify();
    }

    fn open_settings_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_modal.is_some() {
            return;
        }
        let host = self.host.clone();
        let theme = self.theme;
        let modal = cx.new(|cx| SettingsView::new(host, theme, cx));

        cx.subscribe(&modal, |this, _, event: &SettingsEvent, cx| match event {
            SettingsEvent::Saved(new_config) => {
                this.config = new_config.clone();
                if let Some(default_harness) = new_config.default_harness() {
                    this.status_notice = Some(
                        format!(
                            "Settings saved • Default harness: {} ({}) • IDE: {}",
                            default_harness.name,
                            default_harness.command_preview(),
                            new_config.external_tools.ide_preset.label()
                        )
                        .into(),
                    );
                }
                cx.notify();
            }
            SettingsEvent::Closed => {
                this.settings_modal = None;
                cx.notify();
            }
        })
        .detach();

        let modal_focus = modal.focus_handle(cx);
        window.focus(&modal_focus, cx);
        self.settings_modal = Some(modal);
        cx.notify();
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_modal(window, cx);
    }

    fn on_close_modal(&mut self, _: &CloseModal, _window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_modal.take().is_some() {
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

        let sidebar_open = self.sidebar_open;
        let diff_open = self.diff_open;
        let terminal_open = self.terminal_open;
        let settings_open = self.settings_modal.is_some();
        let ide_label = format!("Open in {}", self.config.external_tools.ide_preset.label());
        let term_label = self.config.external_tools.terminal_preset.label();

        let view_for_sidebar = cx.entity();
        let view_for_ide = cx.entity();
        let view_for_ext_term = cx.entity();
        let view_for_diff = cx.entity();
        let view_for_term = cx.entity();
        let view_for_settings = cx.entity();

        // Reserve space for native macOS traffic lights when using an integrated titlebar.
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
                    .child(button(
                        "toggle-sidebar-btn",
                        if sidebar_open { "Sidebar" } else { "Sidebar ▸" },
                        if sidebar_open {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Ghost
                        },
                        ButtonSize::Sm,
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
                            .text_size(px(13.0))
                            .text_color(theme.text_primary)
                            .child("Orchestrator"),
                    )
                    .child(tag(
                        format!("{} • {}", self.host_info.name, shell_name),
                        theme.bg_elevated,
                        theme.text_secondary,
                        theme.border_default,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(button(
                        "open-ide-btn",
                        ide_label,
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_for_ide.update(cx, |this, cx| {
                                let cmd = this.config.external_tools.resolved_ide_command();
                                this.status_notice = Some(
                                    format!(
                                        "Open in IDE (configured: `{cmd}`) will launch on real worktrees in Step 1.3."
                                    )
                                    .into(),
                                );
                                cx.notify();
                            });
                        },
                    ))
                    .child(button(
                        "open-ext-term-btn",
                        format!("Terminal: {term_label}"),
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_for_ext_term.update(cx, |this, cx| {
                                this.status_notice = Some(
                                    format!(
                                        "External terminal ({}) will open in real worktrees in Step 1.3.",
                                        this.config.external_tools.terminal_preset.label()
                                    )
                                    .into(),
                                );
                                cx.notify();
                            });
                        },
                    ))
                    .child(button(
                        "toggle-diff-btn",
                        "Diff",
                        if diff_open {
                            ButtonVariant::Active
                        } else {
                            ButtonVariant::Ghost
                        },
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_for_diff.update(cx, |this, cx| {
                                this.diff_open = !this.diff_open;
                                cx.notify();
                            });
                        },
                    ))
                    .child(button(
                        "toggle-term-btn",
                        "Terminal",
                        if terminal_open {
                            ButtonVariant::Active
                        } else {
                            ButtonVariant::Ghost
                        },
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_for_term.update(cx, |this, cx| {
                                this.terminal_open = !this.terminal_open;
                                cx.notify();
                            });
                        },
                    ))
                    .child(button(
                        "settings-btn",
                        "Settings",
                        if settings_open {
                            ButtonVariant::Active
                        } else {
                            ButtonVariant::Secondary
                        },
                        ButtonSize::Sm,
                        &theme,
                        move |window, cx| {
                            view_for_settings.update(cx, |this, cx| {
                                this.open_settings_modal(window, cx);
                            });
                        },
                    )),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_id = self.active_session_id;
        let view_new_agent = cx.entity();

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
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("WORKSPACES & AGENTS"),
                    )
                    .child(button(
                        "new-agent-btn",
                        "+ Agent",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_new_agent.update(cx, |this, cx| {
                                this.status_notice = Some(
                                    "Creating isolated Git worktrees per agent arrives in Step 1.3."
                                        .into(),
                                );
                                cx.notify();
                            });
                        },
                    )),
            )
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .children(self.projects.iter().map(|project| {
                        let project_sessions: Vec<_> = self
                            .sessions
                            .iter()
                            .filter(|s| s.project_id == project.id)
                            .cloned()
                            .collect();

                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_secondary)
                                            .child(project.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(project.default_branch.clone()),
                                    ),
                            )
                            .children(project_sessions.into_iter().map(|session| {
                                let is_selected = Some(session.id) == active_id;
                                let session_id = session.id;
                                let view = cx.entity();
                                let dot_color = match session.status {
                                    AgentStatus::Idle => theme.status_idle,
                                    AgentStatus::Running => theme.status_running,
                                    AgentStatus::AwaitingPermission => theme.status_attention,
                                    AgentStatus::Error => theme.status_error,
                                };

                                div()
                                    .id(SharedString::from(format!("agent-{}", session.id)))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .px(px(8.0))
                                    .py(px(7.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if is_selected {
                                        theme.bg_active
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .border_1()
                                    .border_color(if is_selected {
                                        theme.border_default
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(move |style| {
                                        if is_selected {
                                            style
                                        } else {
                                            style.bg(theme.bg_hover)
                                        }
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.select_session(session_id, cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .size(px(7.0))
                                                            .rounded_full()
                                                            .bg(dot_color),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme.text_primary)
                                                            .child(session.name.clone()),
                                                    ),
                                            )
                                            .child(mode_badge(session.permission_mode, &theme)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(session.branch.clone()),
                                    )
                            }))
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child("⌘B Sidebar • ⌘⇧D Diff • ⌘J Term • ⌘, Settings"),
            )
    }

    fn render_workspace(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_session = self.active_session().cloned();
        let active_mode = active_session
            .as_ref()
            .map(|s| s.permission_mode)
            .unwrap_or_default();

        let messages = self
            .active_session_id
            .and_then(|id| self.messages.get(&id))
            .cloned()
            .unwrap_or_default();

        let composer_for_send = self.composer.clone();
        let view_for_send = cx.entity();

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
                        div()
                            .flex()
                            .items_center()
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
                    } else {
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_muted)
                            .child("No active agent selected")
                    })
                    .child(if let Some(session) = &active_session {
                        div().child(status_badge(session.status, &theme))
                    } else {
                        div()
                    }),
            )
            .when_some(self.status_notice.clone(), |el, notice| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(16.0))
                        .py(px(6.0))
                        .bg(theme.accent_soft)
                        .border_b_1()
                        .border_color(theme.border_default)
                        .text_size(px(12.0))
                        .text_color(theme.text_primary)
                        .child(notice),
                )
            })
            .child(
                // Scrollable conversation stream
                div()
                    .id("conversation-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .children(messages.into_iter().map(|msg| {
                        let is_user = msg.role == "You";
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .p(px(12.0))
                            .rounded_md()
                            .bg(if is_user {
                                theme.bg_elevated
                            } else {
                                theme.bg_panel
                            })
                            .border_1()
                            .border_color(if is_user {
                                theme.border_default
                            } else {
                                theme.border_subtle
                            })
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(if is_user {
                                        theme.border_focus
                                    } else {
                                        theme.text_muted
                                    })
                                    .child(msg.role),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_primary)
                                    .child(msg.body),
                            )
                    })),
            )
            .child(
                // Prompt composer dock + Plan / Edit / Auto mode switcher
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .p(px(12.0))
                    .bg(theme.bg_panel)
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(self.composer.clone())
                            .child(button(
                                "send-prompt-btn",
                                "Send",
                                ButtonVariant::Primary,
                                ButtonSize::Md,
                                &theme,
                                move |window, cx| {
                                    let maybe_text = composer_for_send
                                        .update(cx, |input, cx| input.take_trimmed(window, cx));
                                    if let Some(text) = maybe_text {
                                        view_for_send.update(cx, |this, cx| {
                                            this.append_user_message(text, cx);
                                        });
                                    }
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child("Permission Mode:"),
                                    )
                                    .children(PermissionMode::ALL.into_iter().map(|mode| {
                                        let is_selected = mode == active_mode;
                                        let view = cx.entity();
                                        button(
                                            SharedString::from(format!("mode-{}", mode.label())),
                                            mode.label(),
                                            if is_selected {
                                                ButtonVariant::Active
                                            } else {
                                                ButtonVariant::Ghost
                                            },
                                            ButtonSize::Sm,
                                            &theme,
                                            move |_, cx| {
                                                view.update(cx, |this, cx| {
                                                    this.set_permission_mode(mode, cx);
                                                });
                                            },
                                        )
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(active_mode.description()),
                            ),
                    ),
            )
    }

    fn render_diff_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view = cx.entity();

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

        let preview_lines: Vec<(&str, &str)> = match self.diff_tab {
            DiffTab::Turn => vec![
                ("ctx", "  pub enum PermissionMode {"),
                ("del", "-     Supervised,"),
                ("add", "+     Plan,"),
                ("add", "+     Edit,"),
                ("add", "+     Auto,"),
                ("ctx", "  }"),
            ],
            DiffTab::Branch => vec![
                ("ctx", "  // Aggregate branch changes (placeholder)"),
                ("add", "+ crates/orchestrator-protocol/src/lib.rs"),
                ("add", "+ crates/orchestrator-host/src/lib.rs"),
                ("add", "+ crates/orchestrator-app/src/shell.rs"),
                ("ctx", "  // Real Git turn/branch diffs arrive in Step 1.6"),
            ],
        };

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(self.diff_width)
            .h_full()
            .bg(theme.bg_panel)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("DIFF REVIEW"),
                    )
                    .child(tab_bar(diff_tabs, self.diff_tab, &theme, move |tab, _, cx| {
                        view.update(cx, |this, cx| {
                            this.diff_tab = tab;
                            cx.notify();
                        });
                    })),
            )
            .child(
                div()
                    .id("diff-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded_sm()
                            .bg(theme.bg_elevated)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child("crates/orchestrator-protocol/src/lib.rs"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.diff_add_text)
                                    .child("+3  -1"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border_subtle)
                            .bg(theme.bg_terminal)
                            .children(preview_lines.into_iter().map(|(kind, line)| {
                                let (bg, text_color) = match kind {
                                    "add" => (theme.diff_add_bg, theme.diff_add_text),
                                    "del" => (theme.diff_del_bg, theme.diff_del_text),
                                    _ => (gpui::transparent_black(), theme.text_secondary),
                                };
                                div()
                                    .px(px(10.0))
                                    .py(px(3.0))
                                    .bg(bg)
                                    .text_size(px(12.0))
                                    .text_color(text_color)
                                    .child(line)
                            })),
                    ),
            )
    }

    fn render_terminal_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_tab = cx.entity();
        let view_add = cx.entity();
        let view_close = cx.entity();

        let tabs: Vec<TabOption<usize>> = self
            .terminal_tabs
            .iter()
            .enumerate()
            .map(|(idx, title)| TabOption {
                id: SharedString::from(format!("term-tab-{idx}")).into(),
                label: title.clone().into(),
                value: idx,
            })
            .collect();

        let active_worktree = self
            .active_session()
            .map(|s| s.worktree_path.display().to_string())
            .unwrap_or_else(|| "~".to_string());

        let active_tab_title = self
            .terminal_tabs
            .get(self.active_terminal_tab)
            .cloned()
            .unwrap_or_else(|| "shell".to_string());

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
                    .py(px(6.0))
                    .bg(theme.bg_panel)
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("TERMINAL"),
                            )
                            .child(tab_bar(
                                tabs,
                                self.active_terminal_tab,
                                &theme,
                                move |idx, _, cx| {
                                    view_tab.update(cx, |this, cx| {
                                        this.active_terminal_tab = idx;
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(button(
                                "add-term-tab-btn",
                                "+",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_add.update(cx, |this, cx| {
                                        let shell_name = std::path::Path::new(
                                            &this.host_info.default_shell,
                                        )
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("zsh");
                                        let next_num = this.terminal_tabs.len() + 1;
                                        this.terminal_tabs
                                            .push(format!("{shell_name} ({next_num})"));
                                        this.active_terminal_tab = this.terminal_tabs.len() - 1;
                                        cx.notify();
                                    });
                                },
                            )),
                    )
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
            )
            .child(
                div()
                    .id("terminal-body-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .text_size(px(12.0))
                    .child(
                        div()
                            .text_color(theme.diff_add_text)
                            .child(format!(
                                "[{active_tab_title}] active shell: {}",
                                self.effective_shell()
                            )),
                    )
                    .child(
                        div()
                            .text_color(theme.text_secondary)
                            .child(format!("cwd: {active_worktree}")),
                    )
                    .child(
                        div()
                            .text_color(theme.text_muted)
                            .child("Step 1.7 will attach a live PTY + alacritty_terminal canvas running your default shell here."),
                    ),
            )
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.bg_app)
            .text_color(theme.text_primary)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_diff_panel))
            .on_action(cx.listener(Self::toggle_terminal))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_close_modal))
            .on_action(cx.listener(Self::close_window))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(self.render_header(cx))
            .child(
                // Main horizontal split: Sidebar | (Workspace + Terminal Drawer) | Diff Review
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
                    .child(
                        // Center column: Agent Workspace + collapsible Bottom Terminal Drawer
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
                            }),
                    )
                    .when(self.diff_open, |el| {
                        el.child(self.render_vertical_resize_handle(
                            "diff-resize-handle",
                            ResizeTarget::DiffPanel,
                            cx,
                        ))
                        .child(self.render_diff_panel(cx))
                    }),
            )
            .when_some(self.settings_modal.clone(), |el, modal| el.child(modal))
    }
}
