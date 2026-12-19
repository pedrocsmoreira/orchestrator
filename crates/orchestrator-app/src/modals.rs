use crate::theme::Theme;
use crate::ui::{ButtonSize, ButtonVariant, TextInput, TextInputEvent, button, tag};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, MouseButton,
    PathPromptOptions, SharedString, Window, div, prelude::*, px,
};
use orchestrator_host::LocalHost;
use orchestrator_protocol::{
    AgentSessionSummary, AppConfig, CreateSessionRequest, PermissionMode, ProjectId, ProjectSummary,
};
use std::path::PathBuf;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Add Repository Modal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum AddProjectEvent {
    Added(ProjectSummary),
    Closed,
}

pub struct AddProjectModal {
    host: Arc<LocalHost>,
    theme: Theme,
    focus_handle: FocusHandle,
    path_input: Entity<TextInput>,
    worktree_override_input: Entity<TextInput>,
    error: Option<SharedString>,
}

impl EventEmitter<AddProjectEvent> for AddProjectModal {}

impl AddProjectModal {
    pub fn new(host: Arc<LocalHost>, theme: Theme, cx: &mut Context<Self>) -> Self {
        let path_input = cx.new(|cx| {
            TextInput::new(
                "Path to local Git repository (e.g. ~/Documents/GitHub/my-app)",
                theme,
                cx,
            )
        });
        let worktree_override_input = cx.new(|cx| {
            TextInput::new(
                "Optional per-project worktree root (leave blank for default)",
                theme,
                cx,
            )
        });

        cx.subscribe(&path_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Change(_) => {
                if this.error.take().is_some() {
                    cx.notify();
                }
            }
            TextInputEvent::Submit(_) => {
                this.submit(cx);
            }
        })
        .detach();

        Self {
            host,
            theme,
            focus_handle: cx.focus_handle(),
            path_input,
            worktree_override_input,
            error: None,
        }
    }

    pub fn initial_focus_handle(&self, cx: &App) -> FocusHandle {
        self.path_input.focus_handle(cx)
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.path_input.update(cx, |input, cx| input.set_theme(theme, cx));
        self.worktree_override_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        cx.notify();
    }

    fn browse_folder(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Git Repository".into()),
        });
        let path_input = self.path_input.clone();

        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(first) = paths.into_iter().next()
            {
                let path_str = first.display().to_string();
                let _ = cx.update(|cx| {
                    path_input.update(cx, |input, cx| input.set_value(path_str, cx));
                    let _ = this.update(cx, |modal, cx| {
                        modal.error = None;
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let raw_path = self.path_input.read(cx).value().trim().to_string();
        if raw_path.is_empty() {
            self.error = Some("Please select or enter a repository path.".into());
            cx.notify();
            return;
        }

        let override_raw = self
            .worktree_override_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let override_path = if override_raw.is_empty() {
            None
        } else {
            Some(PathBuf::from(override_raw))
        };

        match self
            .host
            .add_project_sync(PathBuf::from(raw_path), override_path)
        {
            Ok(project) => {
                cx.emit(AddProjectEvent::Added(project));
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }
}

impl Focusable for AddProjectModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AddProjectModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_backdrop = cx.entity();
        let view_cancel = cx.entity();
        let view_browse = cx.entity();
        let view_submit = cx.entity();

        div()
            .id("add-project-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_backdrop.update(cx, |_, cx| cx.emit(AddProjectEvent::Closed));
            })
            .child(
                div()
                    .id("add-project-card")
                    .flex()
                    .flex_col()
                    .w(px(560.0))
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .py(px(12.0))
                            .bg(theme.bg_sidebar)
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child("Add Git Repository"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Esc to close"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .p(px(18.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child("Repository Directory"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(self.path_input.clone())
                                            .child(button(
                                                "browse-repo-btn",
                                                "Browse…",
                                                ButtonVariant::Secondary,
                                                ButtonSize::Md,
                                                &theme,
                                                move |_, cx| {
                                                    view_browse.update(cx, |this, cx| {
                                                        this.browse_folder(cx);
                                                    });
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child("Must be an initialized Git repository with at least one commit."),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child("Worktree Base Override (Optional)"),
                                    )
                                    .child(self.worktree_override_input.clone())
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child("Overrides the global managed worktrees folder for this repository only."),
                                    ),
                            )
                            .when_some(self.error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .p(px(10.0))
                                        .rounded_md()
                                        .bg(theme.diff_del_bg)
                                        .border_1()
                                        .border_color(theme.status_error)
                                        .text_size(px(12.0))
                                        .text_color(theme.diff_del_text)
                                        .child(err),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .px(px(16.0))
                            .py(px(10.0))
                            .bg(theme.bg_sidebar)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(button(
                                "cancel-add-repo-btn",
                                "Cancel",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_cancel.update(cx, |_, cx| {
                                        cx.emit(AddProjectEvent::Closed);
                                    });
                                },
                            ))
                            .child(button(
                                "confirm-add-repo-btn",
                                "Add Repository",
                                ButtonVariant::Primary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_submit.update(cx, |this, cx| this.submit(cx));
                                },
                            )),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// New Agent / Worktree Modal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum NewAgentEvent {
    Created(AgentSessionSummary),
    Closed,
}

pub struct NewAgentModal {
    host: Arc<LocalHost>,
    config: AppConfig,
    projects: Vec<ProjectSummary>,
    selected_project_id: ProjectId,
    selected_harness_id: String,
    selected_mode: PermissionMode,
    theme: Theme,
    focus_handle: FocusHandle,
    name_input: Entity<TextInput>,
    base_branch_input: Entity<TextInput>,
    error: Option<SharedString>,
}

impl EventEmitter<NewAgentEvent> for NewAgentModal {}

impl NewAgentModal {
    pub fn new(
        host: Arc<LocalHost>,
        projects: Vec<ProjectSummary>,
        initial_project_id: ProjectId,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = host.config_snapshot();
        let selected_harness_id = config.default_harness_id.clone();
        let selected_mode = config.defaults.permission_mode;

        let default_branch = projects
            .iter()
            .find(|p| p.id == initial_project_id)
            .map(|p| p.default_branch.clone())
            .unwrap_or_else(|| "main".to_string());

        let name_input = cx.new(|cx| {
            TextInput::new(
                "Agent / task name (e.g. fix-auth, refactor-sidebar)",
                theme,
                cx,
            )
        });
        let base_branch_input = cx.new(|cx| {
            TextInput::with_value(default_branch, "Base branch (e.g. main)", theme, cx)
        });

        cx.subscribe(&name_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Change(_) => {
                this.error = None;
                cx.notify();
            }
            TextInputEvent::Submit(_) => {
                this.submit(cx);
            }
        })
        .detach();

        Self {
            host,
            config,
            projects,
            selected_project_id: initial_project_id,
            selected_harness_id,
            selected_mode,
            theme,
            focus_handle: cx.focus_handle(),
            name_input,
            base_branch_input,
            error: None,
        }
    }

    pub fn initial_focus_handle(&self, cx: &App) -> FocusHandle {
        self.name_input.focus_handle(cx)
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.name_input.update(cx, |input, cx| input.set_theme(theme, cx));
        self.base_branch_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        cx.notify();
    }

    fn selected_project(&self) -> Option<&ProjectSummary> {
        self.projects
            .iter()
            .find(|p| p.id == self.selected_project_id)
    }

    fn select_project(&mut self, project_id: ProjectId, cx: &mut Context<Self>) {
        self.selected_project_id = project_id;
        if let Some(branch) = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .map(|p| p.default_branch.clone())
        {
            self.base_branch_input
                .update(cx, |input, cx| input.set_value(branch, cx));
        }
        self.error = None;
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.error = Some("Please enter an agent / task name.".into());
            cx.notify();
            return;
        }

        let base_branch = self.base_branch_input.read(cx).value().trim().to_string();
        let req = CreateSessionRequest {
            project_id: self.selected_project_id,
            name,
            base_branch: (!base_branch.is_empty()).then_some(base_branch),
            harness_id: Some(self.selected_harness_id.clone()),
            permission_mode: Some(self.selected_mode),
        };

        match self.host.create_session_sync(req) {
            Ok(session) => {
                cx.emit(NewAgentEvent::Created(session));
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }
}

impl Focusable for NewAgentModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for NewAgentModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_backdrop = cx.entity();
        let view_cancel = cx.entity();
        let view_submit = cx.entity();

        let raw_name = self.name_input.read(cx).value().to_string();
        let slug_preview = orchestrator_git::sanitize_slug(&raw_name)
            .unwrap_or_else(|_| "task-name".to_string());
        let prefix = self.config.worktrees.branch_prefix.trim();
        let branch_preview = if prefix.is_empty() {
            slug_preview.clone()
        } else if prefix.ends_with('/') || prefix.ends_with('-') {
            format!("{prefix}{slug_preview}")
        } else {
            format!("{prefix}/{slug_preview}")
        };

        let (repo_name, base_dir) = if let Some(proj) = self.selected_project() {
            let dir = proj
                .worktree_dir_override
                .clone()
                .unwrap_or_else(|| self.config.worktrees.base_dir.clone());
            (proj.name.clone(), dir)
        } else {
            ("repo".to_string(), self.config.worktrees.base_dir.clone())
        };
        let path_preview = orchestrator_git::compute_worktree_path(&base_dir, &repo_name, &slug_preview)
            .display()
            .to_string();

        div()
            .id("new-agent-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_backdrop.update(cx, |_, cx| cx.emit(NewAgentEvent::Closed));
            })
            .child(
                div()
                    .id("new-agent-card")
                    .flex()
                    .flex_col()
                    .w(px(600.0))
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .py(px(12.0))
                            .bg(theme.bg_sidebar)
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child("New Agent Worktree"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Esc to close"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .p(px(18.0))
                            .when(self.projects.len() > 1, |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(theme.text_primary)
                                                .child("Repository"),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap(px(6.0))
                                                .children(self.projects.iter().map(|proj| {
                                                    let is_selected =
                                                        proj.id == self.selected_project_id;
                                                    let pid = proj.id;
                                                    let view = cx.entity();
                                                    button(
                                                        SharedString::from(format!(
                                                            "new-agent-repo-{pid}"
                                                        )),
                                                        proj.name.clone(),
                                                        if is_selected {
                                                            ButtonVariant::Active
                                                        } else {
                                                            ButtonVariant::Secondary
                                                        },
                                                        ButtonSize::Sm,
                                                        &theme,
                                                        move |_, cx| {
                                                            view.update(cx, |this, cx| {
                                                                this.select_project(pid, cx);
                                                            });
                                                        },
                                                    )
                                                })),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_primary)
                                                    .child("Agent / Task Name"),
                                            )
                                            .child(self.name_input.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(170.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_primary)
                                                    .child("Base Branch"),
                                            )
                                            .child(self.base_branch_input.clone()),
                                    ),
                            )
                            .child(
                                // Live branch + worktree path preview
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .p(px(10.0))
                                    .rounded_md()
                                    .bg(theme.bg_panel)
                                    .border_1()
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
                                                    .child("Branch:"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_primary)
                                                    .child(branch_preview),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_muted)
                                                    .child("Worktree:"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.diff_add_text)
                                                    .child(path_preview),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child("ACP Harness"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .children(self.config.harnesses.iter().map(|h| {
                                                let is_selected = h.id == self.selected_harness_id;
                                                let hid = h.id.clone();
                                                let view = cx.entity();
                                                button(
                                                    SharedString::from(format!(
                                                        "new-agent-harness-{}",
                                                        h.id
                                                    )),
                                                    h.name.clone(),
                                                    if is_selected {
                                                        ButtonVariant::Active
                                                    } else {
                                                        ButtonVariant::Secondary
                                                    },
                                                    ButtonSize::Sm,
                                                    &theme,
                                                    move |_, cx| {
                                                        view.update(cx, |this, cx| {
                                                            this.selected_harness_id = hid.clone();
                                                            cx.notify();
                                                        });
                                                    },
                                                )
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child("Initial Permission Mode"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .children(PermissionMode::ALL.into_iter().map(|mode| {
                                                let is_selected = mode == self.selected_mode;
                                                let view = cx.entity();
                                                button(
                                                    SharedString::from(format!(
                                                        "new-agent-mode-{}",
                                                        mode.label()
                                                    )),
                                                    mode.label(),
                                                    if is_selected {
                                                        ButtonVariant::Active
                                                    } else {
                                                        ButtonVariant::Secondary
                                                    },
                                                    ButtonSize::Sm,
                                                    &theme,
                                                    move |_, cx| {
                                                        view.update(cx, |this, cx| {
                                                            this.selected_mode = mode;
                                                            cx.notify();
                                                        });
                                                    },
                                                )
                                            }))
                                            .child(
                                                div()
                                                    .ml(px(6.0))
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_muted)
                                                    .child(self.selected_mode.description()),
                                            ),
                                    ),
                            )
                            .when_some(self.error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .p(px(10.0))
                                        .rounded_md()
                                        .bg(theme.diff_del_bg)
                                        .border_1()
                                        .border_color(theme.status_error)
                                        .text_size(px(12.0))
                                        .text_color(theme.diff_del_text)
                                        .child(err),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .px(px(16.0))
                            .py(px(10.0))
                            .bg(theme.bg_sidebar)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(button(
                                "cancel-new-agent-btn",
                                "Cancel",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_cancel.update(cx, |_, cx| {
                                        cx.emit(NewAgentEvent::Closed);
                                    });
                                },
                            ))
                            .child(button(
                                "confirm-new-agent-btn",
                                "Create Worktree",
                                ButtonVariant::Primary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_submit.update(cx, |this, cx| this.submit(cx));
                                },
                            )),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Delete Agent / Worktree Confirmation Modal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum DeleteSessionEvent {
    Deleted(orchestrator_protocol::AgentSessionId),
    Closed,
}

pub struct DeleteSessionModal {
    host: Arc<LocalHost>,
    session: AgentSessionSummary,
    delete_branch: bool,
    theme: Theme,
    focus_handle: FocusHandle,
    error: Option<SharedString>,
}

impl EventEmitter<DeleteSessionEvent> for DeleteSessionModal {}

impl DeleteSessionModal {
    pub fn new(
        host: Arc<LocalHost>,
        session: AgentSessionSummary,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            host,
            session,
            delete_branch: true,
            theme,
            focus_handle: cx.focus_handle(),
            error: None,
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        match self
            .host
            .delete_session_sync(self.session.id, self.delete_branch)
        {
            Ok(()) => {
                cx.emit(DeleteSessionEvent::Deleted(self.session.id));
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }
}

impl Focusable for DeleteSessionModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DeleteSessionModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_backdrop = cx.entity();
        let view_toggle = cx.entity();
        let view_cancel = cx.entity();
        let view_confirm = cx.entity();

        div()
            .id("delete-session-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_backdrop.update(cx, |_, cx| cx.emit(DeleteSessionEvent::Closed));
            })
            .child(
                div()
                    .id("delete-session-card")
                    .flex()
                    .flex_col()
                    .w(px(500.0))
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .py(px(12.0))
                            .bg(theme.bg_sidebar)
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child(format!("Delete Agent `{}`?", self.session.name)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .p(px(18.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("This will remove the isolated Git worktree directory and unregister it from Git:"),
                            )
                            .child(
                                div()
                                    .p(px(10.0))
                                    .rounded_md()
                                    .bg(theme.bg_panel)
                                    .border_1()
                                    .border_color(theme.border_subtle)
                                    .text_size(px(11.0))
                                    .text_color(theme.text_primary)
                                    .child(self.session.worktree_path.display().to_string()),
                            )
                            .when(self.session.is_dirty, |el| {
                                el.child(
                                    div()
                                        .p(px(10.0))
                                        .rounded_md()
                                        .bg(theme.bg_elevated)
                                        .border_1()
                                        .border_color(theme.status_attention)
                                        .text_size(px(12.0))
                                        .text_color(theme.status_attention)
                                        .child(format!(
                                            "Warning: this worktree has {} uncommitted change(s) that will be discarded.",
                                            self.session.changed_files
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .id("toggle-delete-branch")
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        view_toggle.update(cx, |this, cx| {
                                            this.delete_branch = !this.delete_branch;
                                            cx.notify();
                                        });
                                    })
                                    .child(tag(
                                        if self.delete_branch { "✓" } else { " " },
                                        if self.delete_branch {
                                            theme.accent_soft
                                        } else {
                                            theme.bg_panel
                                        },
                                        theme.text_primary,
                                        if self.delete_branch {
                                            theme.accent
                                        } else {
                                            theme.border_default
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child(format!(
                                                "Also delete local branch `{}`",
                                                self.session.branch
                                            )),
                                    ),
                            )
                            .when_some(self.error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .p(px(10.0))
                                        .rounded_md()
                                        .bg(theme.diff_del_bg)
                                        .border_1()
                                        .border_color(theme.status_error)
                                        .text_size(px(12.0))
                                        .text_color(theme.diff_del_text)
                                        .child(err),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .px(px(16.0))
                            .py(px(10.0))
                            .bg(theme.bg_sidebar)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(button(
                                "cancel-delete-session-btn",
                                "Cancel",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_cancel.update(cx, |_, cx| {
                                        cx.emit(DeleteSessionEvent::Closed);
                                    });
                                },
                            ))
                            .child(button(
                                "confirm-delete-session-btn",
                                "Delete Worktree",
                                ButtonVariant::Danger,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_confirm.update(cx, |this, cx| this.confirm(cx));
                                },
                            )),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Rename Agent Session Modal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum RenameSessionEvent {
    Renamed(AgentSessionSummary),
    Closed,
}

pub struct RenameSessionModal {
    host: Arc<LocalHost>,
    session: AgentSessionSummary,
    theme: Theme,
    focus_handle: FocusHandle,
    name_input: Entity<TextInput>,
    error: Option<SharedString>,
}

impl EventEmitter<RenameSessionEvent> for RenameSessionModal {}

impl RenameSessionModal {
    pub fn new(
        host: Arc<LocalHost>,
        session: AgentSessionSummary,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = session.name.clone();
        let name_input = cx.new(|cx| TextInput::with_value(initial, "Agent session name", theme, cx));

        cx.subscribe(&name_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Change(_) => {
                if this.error.take().is_some() {
                    cx.notify();
                }
            }
            TextInputEvent::Submit(_) => {
                this.submit(cx);
            }
        })
        .detach();

        Self {
            host,
            session,
            theme,
            focus_handle: cx.focus_handle(),
            name_input,
            error: None,
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.name_input.update(cx, |input, cx| input.set_theme(theme, cx));
        cx.notify();
    }

    pub fn initial_focus_handle(&self, cx: &App) -> FocusHandle {
        self.name_input.focus_handle(cx)
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let new_name = self.name_input.read(cx).value().trim().to_string();
        if new_name.is_empty() {
            self.error = Some("Please enter a non-empty name.".into());
            cx.notify();
            return;
        }

        match self.host.rename_session_sync(self.session.id, new_name) {
            Ok(updated) => cx.emit(RenameSessionEvent::Renamed(updated)),
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }
}

impl Focusable for RenameSessionModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RenameSessionModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_backdrop = cx.entity();
        let view_cancel = cx.entity();
        let view_save = cx.entity();

        div()
            .id("rename-session-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_backdrop.update(cx, |_, cx| cx.emit(RenameSessionEvent::Closed));
            })
            .child(
                div()
                    .id("rename-session-card")
                    .flex()
                    .flex_col()
                    .w(px(460.0))
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .py(px(12.0))
                            .bg(theme.bg_sidebar)
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child("Rename Agent Session"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Esc to close"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .p(px(18.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child("Display Name"),
                            )
                            .child(self.name_input.clone())
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(format!(
                                        "Updates the display label in Orchestrator without changing Git branch `{}`.",
                                        self.session.branch
                                    )),
                            )
                            .when_some(self.error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .p(px(8.0))
                                        .rounded_md()
                                        .bg(theme.diff_del_bg)
                                        .border_1()
                                        .border_color(theme.status_error)
                                        .text_size(px(12.0))
                                        .text_color(theme.diff_del_text)
                                        .child(err),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .px(px(16.0))
                            .py(px(10.0))
                            .bg(theme.bg_sidebar)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(button(
                                "cancel-rename-session-btn",
                                "Cancel",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_cancel.update(cx, |_, cx| {
                                        cx.emit(RenameSessionEvent::Closed);
                                    });
                                },
                            ))
                            .child(button(
                                "confirm-rename-session-btn",
                                "Save Name",
                                ButtonVariant::Primary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_save.update(cx, |this, cx| this.submit(cx));
                                },
                            )),
                    ),
            )
    }
}
