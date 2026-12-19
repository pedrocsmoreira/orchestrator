use crate::theme::{HEADER_HEIGHT, Theme};
use crate::ui::{ButtonSize, ButtonVariant, TextInput, TextInputEvent, button, tag};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, PathPromptOptions,
    SharedString, Window, div, prelude::*, px,
};
use orchestrator_host::LocalHost;
use orchestrator_protocol::{
    AppConfig, DetectedEnvironment, HarnessConfig, HarnessTestResult, IdePreset, PermissionMode,
    ProjectSummary, TerminalPreset,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum OnboardingEvent {
    Completed(AppConfig),
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnboardingStep {
    Welcome,
    AcpProvider,
    WorkspaceTools,
    FirstRepository,
}

impl OnboardingStep {
    const ALL: [OnboardingStep; 4] = [
        OnboardingStep::Welcome,
        OnboardingStep::AcpProvider,
        OnboardingStep::WorkspaceTools,
        OnboardingStep::FirstRepository,
    ];

    fn index(self) -> usize {
        match self {
            OnboardingStep::Welcome => 0,
            OnboardingStep::AcpProvider => 1,
            OnboardingStep::WorkspaceTools => 2,
            OnboardingStep::FirstRepository => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            OnboardingStep::Welcome => "Welcome",
            OnboardingStep::AcpProvider => "ACP Provider",
            OnboardingStep::WorkspaceTools => "Workspace & Tools",
            OnboardingStep::FirstRepository => "Repository",
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            OnboardingStep::Welcome => Some(OnboardingStep::AcpProvider),
            OnboardingStep::AcpProvider => Some(OnboardingStep::WorkspaceTools),
            OnboardingStep::WorkspaceTools => Some(OnboardingStep::FirstRepository),
            OnboardingStep::FirstRepository => None,
        }
    }

    fn prev(self) -> Option<Self> {
        match self {
            OnboardingStep::Welcome => None,
            OnboardingStep::AcpProvider => Some(OnboardingStep::Welcome),
            OnboardingStep::WorkspaceTools => Some(OnboardingStep::AcpProvider),
            OnboardingStep::FirstRepository => Some(OnboardingStep::WorkspaceTools),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProviderChoice {
    Preset(String),
    Custom,
}

#[derive(Debug, Clone)]
enum ConnectionTestState {
    Idle,
    Testing { nonce: u64 },
    Finished(HarnessTestResult),
}

pub struct OnboardingWizard {
    host: Arc<LocalHost>,
    theme: Theme,
    focus_handle: FocusHandle,
    can_cancel: bool,

    step: OnboardingStep,
    detected_env: DetectedEnvironment,
    existing_projects: Vec<ProjectSummary>,

    // Step 2: ACP Provider state
    provider_choice: ProviderChoice,
    selected_harness_id: String,
    harness_name_input: Entity<TextInput>,
    harness_cmd_input: Entity<TextInput>,
    harness_args_input: Entity<TextInput>,
    test_state: ConnectionTestState,
    test_nonce: u64,

    // Step 3: Workspace & Tools state
    ide_preset: IdePreset,
    ide_custom_input: Entity<TextInput>,
    terminal_preset: TerminalPreset,
    terminal_custom_input: Entity<TextInput>,
    worktree_dir_input: Entity<TextInput>,
    permission_mode: PermissionMode,

    // Step 4: First Repository state
    repo_path_input: Entity<TextInput>,
    added_repo: Option<ProjectSummary>,

    error: Option<SharedString>,
}

impl EventEmitter<OnboardingEvent> for OnboardingWizard {}

impl OnboardingWizard {
    pub fn new(
        host: Arc<LocalHost>,
        theme: Theme,
        can_cancel: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let current_cfg = host.config_snapshot();
        let detected_env = host.detect_environment_sync();
        let existing_projects = host.projects_snapshot();

        // Pick smart default ACP harness:
        // - If re-running onboarding (already completed), start from the current default harness.
        // - On first boot, prefer Antigravity CLI if installed, else first installed preset, else Antigravity CLI.
        let initial_harness = if current_cfg.onboarding_completed {
            current_cfg
                .default_harness()
                .cloned()
                .unwrap_or_else(HarnessConfig::antigravity_preset)
        } else if let Some(agy) = detected_env
            .harnesses
            .iter()
            .find(|h| h.preset.id == "antigravity-cli" && h.installed)
        {
            agy.preset.clone()
        } else if let Some(first_installed) = detected_env.harnesses.iter().find(|h| h.installed) {
            first_installed.preset.clone()
        } else {
            current_cfg
                .default_harness()
                .cloned()
                .unwrap_or_else(HarnessConfig::antigravity_preset)
        };

        let provider_choice = if detected_env
            .harnesses
            .iter()
            .any(|h| h.preset.id == initial_harness.id)
        {
            ProviderChoice::Preset(initial_harness.id.clone())
        } else {
            ProviderChoice::Custom
        };

        // Pick smart default IDE on first boot (Antigravity if installed, else first installed IDE).
        let ide_preset = if current_cfg.onboarding_completed {
            current_cfg.external_tools.ide_preset
        } else if detected_env
            .ides
            .iter()
            .any(|t| t.preset == IdePreset::Antigravity && t.installed)
        {
            IdePreset::Antigravity
        } else if let Some(first) = detected_env.ides.iter().find(|t| t.installed) {
            first.preset
        } else {
            current_cfg.external_tools.ide_preset
        };

        let terminal_preset = current_cfg.external_tools.terminal_preset;
        let permission_mode = current_cfg.defaults.permission_mode;

        let harness_name_input = cx.new(|cx| {
            TextInput::with_value(
                initial_harness.name.clone(),
                "e.g. Antigravity CLI",
                theme,
                cx,
            )
        });
        let harness_cmd_input = cx.new(|cx| {
            TextInput::with_value(initial_harness.command.clone(), "e.g. agy", theme, cx)
        });
        let harness_args_input = cx.new(|cx| {
            TextInput::with_value(initial_harness.args.join(" "), "e.g. acp", theme, cx)
        });

        let ide_custom_input = cx.new(|cx| {
            TextInput::with_value(
                current_cfg.external_tools.ide_custom_command.clone(),
                "e.g. nvim or /usr/local/bin/my-ide",
                theme,
                cx,
            )
        });
        let terminal_custom_input = cx.new(|cx| {
            TextInput::with_value(
                current_cfg.external_tools.terminal_custom_command.clone(),
                "e.g. open -a Warp",
                theme,
                cx,
            )
        });
        let worktree_dir_input = cx.new(|cx| {
            TextInput::with_value(
                current_cfg.worktrees.base_dir.display().to_string(),
                "~/.orchestrator/worktrees",
                theme,
                cx,
            )
        });
        let repo_path_input = cx.new(|cx| {
            TextInput::new(
                "Path to a local Git repository (e.g. ~/Documents/GitHub/my-app)",
                theme,
                cx,
            )
        });

        cx.subscribe(&harness_cmd_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(_) = ev {
                this.clear_test_state();
                this.error = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&harness_args_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(_) = ev {
                this.clear_test_state();
                this.error = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&harness_name_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(_) = ev {
                this.error = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&worktree_dir_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(_) = ev {
                this.error = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&ide_custom_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(_) = ev {
                this.error = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(
            &terminal_custom_input,
            |this, _, ev: &TextInputEvent, cx| {
                if let TextInputEvent::Change(_) = ev {
                    this.error = None;
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe(&repo_path_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(_) = ev {
                this.error = None;
                cx.notify();
            }
        })
        .detach();

        Self {
            host,
            theme,
            focus_handle: cx.focus_handle(),
            can_cancel,
            step: OnboardingStep::Welcome,
            detected_env,
            existing_projects,
            provider_choice,
            selected_harness_id: initial_harness.id,
            harness_name_input,
            harness_cmd_input,
            harness_args_input,
            test_state: ConnectionTestState::Idle,
            test_nonce: 0,
            ide_preset,
            ide_custom_input,
            terminal_preset,
            terminal_custom_input,
            worktree_dir_input,
            permission_mode,
            repo_path_input,
            added_repo: None,
            error: None,
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.harness_name_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        self.harness_cmd_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        self.harness_args_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        self.ide_custom_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        self.terminal_custom_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        self.worktree_dir_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        self.repo_path_input
            .update(cx, |input, cx| input.set_theme(theme, cx));
        cx.notify();
    }

    fn clear_test_state(&mut self) {
        self.test_nonce = self.test_nonce.wrapping_add(1);
        self.test_state = ConnectionTestState::Idle;
    }

    fn select_provider_preset(&mut self, preset: HarnessConfig, cx: &mut Context<Self>) {
        self.provider_choice = ProviderChoice::Preset(preset.id.clone());
        self.selected_harness_id = preset.id;
        self.harness_name_input
            .update(cx, |input, cx| input.set_value(preset.name, cx));
        self.harness_cmd_input
            .update(cx, |input, cx| input.set_value(preset.command, cx));
        self.harness_args_input
            .update(cx, |input, cx| input.set_value(preset.args.join(" "), cx));
        self.clear_test_state();
        self.error = None;
        cx.notify();
    }

    fn select_custom_provider(&mut self, cx: &mut Context<Self>) {
        self.provider_choice = ProviderChoice::Custom;
        self.selected_harness_id = "custom-acp".to_string();
        self.harness_name_input
            .update(cx, |input, cx| input.set_value("Custom ACP Agent".to_string(), cx));
        self.harness_cmd_input
            .update(cx, |input, cx| input.set_value(String::new(), cx));
        self.harness_args_input
            .update(cx, |input, cx| input.set_value(String::new(), cx));
        self.clear_test_state();
        self.error = None;
        cx.notify();
    }

    fn build_selected_harness(&self, cx: &App) -> HarnessConfig {
        let name = self.harness_name_input.read(cx).value().trim().to_string();
        let command = self.harness_cmd_input.read(cx).value().trim().to_string();
        let args = self
            .harness_args_input
            .read(cx)
            .value()
            .split_whitespace()
            .map(ToString::to_string)
            .collect();

        // Preserve any existing env vars if this harness ID already existed in config.
        let existing_env = self
            .host
            .config_snapshot()
            .harnesses
            .into_iter()
            .find(|h| h.id == self.selected_harness_id)
            .map(|h| h.env)
            .unwrap_or_else(BTreeMap::new);

        HarnessConfig {
            id: self.selected_harness_id.clone(),
            name,
            command,
            args,
            env: existing_env,
        }
    }

    fn run_connection_test(&mut self, cx: &mut Context<Self>) {
        let harness = self.build_selected_harness(cx);
        self.test_nonce = self.test_nonce.wrapping_add(1);
        let nonce = self.test_nonce;
        self.test_state = ConnectionTestState::Testing { nonce };
        self.error = None;
        cx.notify();

        let rx = self.host.test_harness_async(harness);
        cx.spawn(async move |this, cx| {
            if let Ok(result) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if matches!(
                        this.test_state,
                        ConnectionTestState::Testing { nonce: active } if active == nonce
                    ) {
                        this.test_state = ConnectionTestState::Finished(result);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn browse_worktree_dir(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Managed Worktree Directory".into()),
        });
        let input = self.worktree_dir_input.clone();

        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(first) = paths.into_iter().next()
            {
                let path_str = first.display().to_string();
                let _ = cx.update(|cx| {
                    input.update(cx, |field, cx| field.set_value(path_str, cx));
                    let _ = this.update(cx, |wizard, cx| {
                        wizard.error = None;
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    fn browse_first_repo(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Git Repository".into()),
        });
        let input = self.repo_path_input.clone();

        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(first) = paths.into_iter().next()
            {
                let path_str = first.display().to_string();
                let _ = cx.update(|cx| {
                    input.update(cx, |field, cx| field.set_value(path_str, cx));
                    let _ = this.update(cx, |wizard, cx| {
                        wizard.error = None;
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    fn add_entered_repository(&mut self, cx: &mut Context<Self>) -> bool {
        let raw_path = self.repo_path_input.read(cx).value().trim().to_string();
        if raw_path.is_empty() {
            return true;
        }

        match self.host.add_project_sync(PathBuf::from(raw_path), None) {
            Ok(project) => {
                self.added_repo = Some(project);
                self.existing_projects = self.host.projects_snapshot();
                self.repo_path_input
                    .update(cx, |input, cx| input.set_value(String::new(), cx));
                self.error = None;
                cx.notify();
                true
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
                false
            }
        }
    }

    fn validate_current_step(&self, cx: &App) -> Result<(), String> {
        match self.step {
            OnboardingStep::Welcome => Ok(()),
            OnboardingStep::AcpProvider => {
                let harness = self.build_selected_harness(cx);
                if harness.name.trim().is_empty() {
                    return Err("Please enter a display name for your ACP provider.".to_string());
                }
                if harness.command.trim().is_empty() {
                    return Err(
                        "Please enter an executable command for your ACP provider.".to_string()
                    );
                }
                Ok(())
            }
            OnboardingStep::WorkspaceTools => {
                let wt = self.worktree_dir_input.read(cx).value().trim().to_string();
                if wt.is_empty() {
                    return Err("Managed worktree directory cannot be empty.".to_string());
                }
                if self.ide_preset == IdePreset::Custom
                    && self.ide_custom_input.read(cx).value().trim().is_empty()
                {
                    return Err("Custom IDE preset requires a command.".to_string());
                }
                if self.terminal_preset == TerminalPreset::Custom
                    && self
                        .terminal_custom_input
                        .read(cx)
                        .value()
                        .trim()
                        .is_empty()
                {
                    return Err("Custom external terminal preset requires a command.".to_string());
                }
                Ok(())
            }
            OnboardingStep::FirstRepository => Ok(()),
        }
    }

    fn go_next(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = self.validate_current_step(cx) {
            self.error = Some(err.into());
            cx.notify();
            return;
        }

        self.error = None;
        if let Some(next) = self.step.next() {
            self.step = next;
            cx.notify();
        }
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        if let Some(prev) = self.step.prev() {
            self.step = prev;
            cx.notify();
        }
    }

    fn finish(&mut self, register_repo_input: bool, cx: &mut Context<Self>) {
        if register_repo_input && !self.add_entered_repository(cx) {
            return;
        }

        let selected_harness = self.build_selected_harness(cx);
        let mut config = self.host.config_snapshot();

        if let Some(existing) = config
            .harnesses
            .iter_mut()
            .find(|h| h.id == selected_harness.id)
        {
            *existing = selected_harness.clone();
        } else {
            config.harnesses.push(selected_harness.clone());
        }
        config.default_harness_id = selected_harness.id;

        config.worktrees.base_dir =
            PathBuf::from(self.worktree_dir_input.read(cx).value().trim());
        config.external_tools.ide_preset = self.ide_preset;
        config.external_tools.ide_custom_command =
            self.ide_custom_input.read(cx).value().trim().to_string();
        config.external_tools.terminal_preset = self.terminal_preset;
        config.external_tools.terminal_custom_command = self
            .terminal_custom_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        config.defaults.permission_mode = self.permission_mode;
        config.onboarding_completed = true;

        if let Err(err) = config.validate() {
            self.error = Some(err.into());
            cx.notify();
            return;
        }

        match self.host.save_config_sync(config.clone()) {
            Ok(()) => {
                cx.emit(OnboardingEvent::Completed(config));
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }

    fn render_stepper(&self) -> impl IntoElement {
        let theme = self.theme;
        let current_idx = self.step.index();

        div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(24.0))
            .py(px(14.0))
            .bg(theme.bg_sidebar)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .children(OnboardingStep::ALL.into_iter().enumerate().map(|(idx, step)| {
                        let is_active = idx == current_idx;
                        let is_done = idx < current_idx;
                        let dot_bg = if is_active {
                            theme.accent
                        } else if is_done {
                            theme.status_running
                        } else {
                            theme.bg_elevated
                        };
                        let label_color = if is_active {
                            theme.text_primary
                        } else if is_done {
                            theme.text_secondary
                        } else {
                            theme.text_muted
                        };

                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded_full()
                                    .bg(dot_bg)
                                    .text_size(px(10.0))
                                    .text_color(if is_active || is_done {
                                        theme.text_primary
                                    } else {
                                        theme.text_muted
                                    })
                                    .child(if is_done {
                                        "✓".to_string()
                                    } else {
                                        format!("{}", idx + 1)
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(label_color)
                                    .child(step.label()),
                            )
                            .when(idx < OnboardingStep::ALL.len() - 1, |el| {
                                el.child(
                                    div()
                                        .w(px(18.0))
                                        .h(px(1.0))
                                        .mx(px(4.0))
                                        .bg(theme.border_default),
                                )
                            })
                    })),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(format!("Step {} of {}", current_idx + 1, OnboardingStep::ALL.len())),
            )
    }

    fn render_welcome_step(&self) -> impl IntoElement {
        let theme = self.theme;
        let installed_harnesses = self
            .detected_env
            .harnesses
            .iter()
            .filter(|h| h.installed)
            .count();

        let feature_card = |title: &'static str, desc: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(14.0))
                .rounded_md()
                .bg(theme.bg_panel)
                .border_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child(desc),
                )
        };

        div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .py(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div().flex().child(tag(
                            "FIRST-TIME SETUP",
                            theme.accent_soft,
                            theme.text_primary,
                            theme.accent,
                        )),
                    )
                    .child(
                        div()
                            .text_size(px(24.0))
                            .text_color(theme.text_primary)
                            .child("Welcome to Orchestrator"),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_secondary)
                            .child("A native workspace for running parallel AI coding agents in isolated Git worktrees using the Agent Client Protocol (ACP)."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(feature_card(
                        "Standard ACP Providers",
                        "Connect Antigravity CLI, Claude Code, Codex, or any custom ACP-compatible harness—and verify the live handshake right here.",
                    ))
                    .child(feature_card(
                        "Isolated Git Worktrees",
                        "Every agent runs in its own branch and directory so parallel tasks never step on each other, with built-in diff review and revert.",
                    ))
                    .child(feature_card(
                        "Your IDE & Default Shell",
                        "Jump straight into any agent worktree from your preferred IDE or use your machine's standard login shell inside the embedded terminal.",
                    )),
            )
            .when(installed_harnesses > 0, |el| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded_md()
                        .bg(theme.diff_add_bg)
                        .border_1()
                        .border_color(theme.status_running)
                        .text_size(px(12.0))
                        .text_color(theme.diff_add_text)
                        .child(format!(
                            "Detected {} installed ACP {} on this machine. Let's configure your setup in under a minute.",
                            installed_harnesses,
                            if installed_harnesses == 1 {
                                "provider"
                            } else {
                                "providers"
                            }
                        )),
                )
            })
    }

    fn render_acp_provider_step(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let is_testing = matches!(self.test_state, ConnectionTestState::Testing { .. });
        let test_result = match &self.test_state {
            ConnectionTestState::Finished(res) => Some(res.clone()),
            _ => None,
        };
        let is_custom = self.provider_choice == ProviderChoice::Custom;
        let view_custom = cx.entity();
        let view_test = cx.entity();

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .text_color(theme.text_primary)
                            .child("Choose Your ACP Provider"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Select a detected agent harness or configure any custom ACP-compatible command. You can add more harnesses anytime in Settings."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(self.detected_env.harnesses.iter().map(|detected| {
                        let preset = detected.preset.clone();
                        let is_selected =
                            self.provider_choice == ProviderChoice::Preset(preset.id.clone());
                        let installed = detected.installed;
                        let view = cx.entity();

                        div()
                            .id(SharedString::from(format!(
                                "onboard-provider-{}",
                                preset.id
                            )))
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if is_selected {
                                theme.bg_active
                            } else {
                                theme.bg_panel
                            })
                            .border_1()
                            .border_color(if is_selected {
                                theme.accent
                            } else {
                                theme.border_subtle
                            })
                            .hover(move |s| if is_selected { s } else { s.bg(theme.bg_hover) })
                            .on_click(move |_, _, cx| {
                                let p = preset.clone();
                                view.update(cx, |this, cx| this.select_provider_preset(p, cx));
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme.text_primary)
                                            .child(detected.preset.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("$ {}", detected.preset.command_preview())),
                                    ),
                            )
                            .child(if installed {
                                div().child(tag(
                                    "Installed",
                                    theme.diff_add_bg,
                                    theme.diff_add_text,
                                    theme.status_running,
                                ))
                            } else {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Not detected")
                            })
                    }))
                    .child(
                        div()
                            .id("onboard-provider-custom")
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded_md()
                            .cursor_pointer()
                            .bg(if is_custom {
                                theme.bg_active
                            } else {
                                theme.bg_panel
                            })
                            .border_1()
                            .border_color(if is_custom {
                                theme.accent
                            } else {
                                theme.border_subtle
                            })
                            .hover(move |s| if is_custom { s } else { s.bg(theme.bg_hover) })
                            .on_click(move |_, _, cx| {
                                view_custom.update(cx, |this, cx| this.select_custom_provider(cx));
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme.text_primary)
                                            .child("Custom ACP Provider"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child("Specify any binary & arguments that speak standard ACP over stdio"),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .p(px(14.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_default)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child("PROVIDER COMMAND"),
                            )
                            .child(button(
                                "onboard-test-connection-btn",
                                if is_testing {
                                    "Testing..."
                                } else {
                                    "Test Connection"
                                },
                                ButtonVariant::Secondary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_test.update(cx, |this, cx| this.run_connection_test(cx));
                                },
                            )),
                    )
                    .when(is_custom, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.text_primary)
                                        .child("Display Name"),
                                )
                                .child(self.harness_name_input.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child("Executable Command"),
                                    )
                                    .child(self.harness_cmd_input.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.text_primary)
                                            .child("Arguments"),
                                    )
                                    .child(self.harness_args_input.clone()),
                            ),
                    )
                    .when(is_testing, |el| {
                        el.child(
                            div()
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded_md()
                                .bg(theme.bg_elevated)
                                .border_1()
                                .border_color(theme.border_default)
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child("Running live ACP v1 initialize handshake…"),
                        )
                    })
                    .when_some(test_result, |el, res| {
                        let (bg, border, text_color, prefix) = if res.ok {
                            (
                                theme.diff_add_bg,
                                theme.status_running,
                                theme.diff_add_text,
                                "✓",
                            )
                        } else {
                            (
                                theme.diff_del_bg,
                                theme.status_error,
                                theme.diff_del_text,
                                "✕",
                            )
                        };
                        let resolved_note = res
                            .resolved_path
                            .map(|p| format!("Executable: {}", p.display()));

                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded_md()
                                .bg(bg)
                                .border_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(text_color)
                                        .child(format!("{prefix} {}", res.message)),
                                )
                                .when_some(resolved_note, |inner, note| {
                                    inner.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(note),
                                    )
                                }),
                        )
                    }),
            )
    }

    fn render_workspace_tools_step(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_ide = self.ide_preset;
        let active_term = self.terminal_preset;
        let active_mode = self.permission_mode;
        let view_browse = cx.entity();

        div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .text_color(theme.text_primary)
                            .child("Workspace & Tools"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Choose your preferred IDE, external terminal, worktree storage path, and default agent permission mode."),
                    ),
            )
            .child(
                // Preferred IDE
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Preferred IDE / Editor"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .children(IdePreset::ALL.into_iter().map(|preset| {
                                let is_selected = preset == active_ide;
                                let is_installed = self
                                    .detected_env
                                    .ides
                                    .iter()
                                    .any(|t| t.preset == preset && t.installed);
                                let view = cx.entity();

                                div()
                                    .id(SharedString::from(format!(
                                        "onboard-ide-{}",
                                        preset.label()
                                    )))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .bg(if is_selected {
                                        theme.bg_active
                                    } else {
                                        theme.bg_panel
                                    })
                                    .border_1()
                                    .border_color(if is_selected {
                                        theme.accent
                                    } else {
                                        theme.border_default
                                    })
                                    .text_color(if is_selected {
                                        theme.text_primary
                                    } else {
                                        theme.text_secondary
                                    })
                                    .hover(move |s| {
                                        if is_selected { s } else { s.bg(theme.bg_hover) }
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.ide_preset = preset;
                                            this.error = None;
                                            cx.notify();
                                        });
                                    })
                                    .when(is_installed, |el| {
                                        el.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded_full()
                                                .bg(theme.status_running),
                                        )
                                    })
                                    .child(preset.label())
                            })),
                    )
                    .when(active_ide == IdePreset::Custom, |el| {
                        el.child(self.ide_custom_input.clone())
                    }),
            )
            .child(
                // Preferred External Terminal
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Preferred External Terminal"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .children(TerminalPreset::ALL.into_iter().map(|preset| {
                                let is_selected = preset == active_term;
                                let is_installed = self
                                    .detected_env
                                    .terminals
                                    .iter()
                                    .any(|t| t.preset == preset && t.installed);
                                let view = cx.entity();

                                div()
                                    .id(SharedString::from(format!(
                                        "onboard-term-{}",
                                        preset.label()
                                    )))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .bg(if is_selected {
                                        theme.bg_active
                                    } else {
                                        theme.bg_panel
                                    })
                                    .border_1()
                                    .border_color(if is_selected {
                                        theme.accent
                                    } else {
                                        theme.border_default
                                    })
                                    .text_color(if is_selected {
                                        theme.text_primary
                                    } else {
                                        theme.text_secondary
                                    })
                                    .hover(move |s| {
                                        if is_selected { s } else { s.bg(theme.bg_hover) }
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.terminal_preset = preset;
                                            this.error = None;
                                            cx.notify();
                                        });
                                    })
                                    .when(is_installed, |el| {
                                        el.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded_full()
                                                .bg(theme.status_running),
                                        )
                                    })
                                    .child(preset.label())
                            })),
                    )
                    .when(active_term == TerminalPreset::Custom, |el| {
                        el.child(self.terminal_custom_input.clone())
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("Green dot indicates an app detected on this machine."),
                    ),
            )
            .child(
                // Managed Worktree Directory
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Managed Worktree Directory"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().child(self.worktree_dir_input.clone()))
                            .child(button(
                                "onboard-browse-worktree-btn",
                                "Browse…",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_browse.update(cx, |this, cx| {
                                        this.browse_worktree_dir(cx);
                                    });
                                },
                            )),
                    ),
            )
            .child(
                // Default Permission Mode
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Default Permission Mode"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .children(PermissionMode::ALL.into_iter().map(|mode| {
                                let is_selected = mode == active_mode;
                                let view = cx.entity();

                                div()
                                    .id(SharedString::from(format!(
                                        "onboard-perm-{}",
                                        mode.label()
                                    )))
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .p(px(10.0))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .bg(if is_selected {
                                        theme.bg_active
                                    } else {
                                        theme.bg_panel
                                    })
                                    .border_1()
                                    .border_color(if is_selected {
                                        theme.accent
                                    } else {
                                        theme.border_subtle
                                    })
                                    .hover(move |s| {
                                        if is_selected { s } else { s.bg(theme.bg_hover) }
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.permission_mode = mode;
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme.text_primary)
                                            .child(mode.label()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(mode.description()),
                                    )
                            })),
                    ),
            )
    }

    fn render_first_repo_step(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_browse = cx.entity();
        let view_add = cx.entity();

        div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .text_color(theme.text_primary)
                            .child("Add Your First Repository (Optional)"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Point Orchestrator at a local Git repository to start spinning up isolated agent worktrees right away, or skip and add one later."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .p(px(14.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_default)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Local Git Repository Path"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().child(self.repo_path_input.clone()))
                            .child(button(
                                "onboard-browse-repo-btn",
                                "Browse…",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_browse.update(cx, |this, cx| {
                                        this.browse_first_repo(cx);
                                    });
                                },
                            ))
                            .child(button(
                                "onboard-add-repo-btn",
                                "Add",
                                ButtonVariant::Secondary,
                                ButtonSize::Md,
                                &theme,
                                move |_, cx| {
                                    view_add.update(cx, |this, cx| {
                                        this.add_entered_repository(cx);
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
            .when_some(self.added_repo.clone(), |el, project| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .py(px(10.0))
                        .rounded_md()
                        .bg(theme.diff_add_bg)
                        .border_1()
                        .border_color(theme.status_running)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(theme.diff_add_text)
                                        .child(format!("✓ Added {}", project.name)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(format!(
                                            "{} (default branch: {})",
                                            project.root_path.display(),
                                            project.default_branch
                                        )),
                                ),
                        ),
                )
            })
            .when(!self.existing_projects.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child("REGISTERED REPOSITORIES"),
                        )
                        .children(self.existing_projects.iter().map(|proj| {
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded_md()
                                .bg(theme.bg_panel)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(theme.text_primary)
                                                .child(proj.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_muted)
                                                .child(proj.root_path.display().to_string()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(theme.text_muted)
                                        .child(proj.default_branch.clone()),
                                )
                        })),
                )
            })
    }
}

impl Focusable for OnboardingWizard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for OnboardingWizard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let step = self.step;
        let can_cancel = self.can_cancel;
        let has_repo_path_typed = !self.repo_path_input.read(cx).value().trim().is_empty();

        let view_cancel = cx.entity();
        let view_back = cx.entity();
        let view_next = cx.entity();
        let view_skip = cx.entity();
        let view_finish = cx.entity();

        div()
            .id("onboarding-root")
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.bg_app)
            .text_color(theme.text_primary)
            .track_focus(&self.focus_handle)
            .child(
                // Integrated macOS titlebar drag region so traffic lights have breathing room.
                div()
                    .flex_none()
                    .h(HEADER_HEIGHT)
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Orchestrator Setup"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(24.0))
                    .pb(px(28.0))
                    .child(
                        div()
                            .id("onboarding-card")
                            .flex()
                            .flex_col()
                            .w(px(720.0))
                            .max_h(px(650.0))
                            .bg(theme.bg_app)
                            .border_1()
                            .border_color(theme.border_default)
                            .rounded_lg()
                            .shadow_lg()
                            .overflow_hidden()
                            .child(self.render_stepper())
                            .child(
                                div()
                                    .id("onboarding-body-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p(px(24.0))
                                    .child(match step {
                                        OnboardingStep::Welcome => {
                                            self.render_welcome_step().into_any_element()
                                        }
                                        OnboardingStep::AcpProvider => {
                                            self.render_acp_provider_step(cx).into_any_element()
                                        }
                                        OnboardingStep::WorkspaceTools => {
                                            self.render_workspace_tools_step(cx).into_any_element()
                                        }
                                        OnboardingStep::FirstRepository => {
                                            self.render_first_repo_step(cx).into_any_element()
                                        }
                                    }),
                            )
                            .child(
                                // Wizard Footer
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .px(px(20.0))
                                    .py(px(12.0))
                                    .bg(theme.bg_sidebar)
                                    .border_t_1()
                                    .border_color(theme.border_subtle)
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .when(step != OnboardingStep::Welcome, |el| {
                                                el.child(button(
                                                    "onboard-back-btn",
                                                    "Back",
                                                    ButtonVariant::Secondary,
                                                    ButtonSize::Md,
                                                    &theme,
                                                    move |_, cx| {
                                                        view_back.update(cx, |this, cx| {
                                                            this.go_back(cx);
                                                        });
                                                    },
                                                ))
                                            })
                                            .when(can_cancel, |el| {
                                                el.child(button(
                                                    "onboard-cancel-btn",
                                                    "Cancel",
                                                    ButtonVariant::Ghost,
                                                    ButtonSize::Md,
                                                    &theme,
                                                    move |_, cx| {
                                                        view_cancel.update(cx, |_, cx| {
                                                            cx.emit(OnboardingEvent::Cancelled);
                                                        });
                                                    },
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(12.0))
                                            .when_some(self.error.clone(), |el, err| {
                                                el.text_color(theme.diff_del_text).child(err)
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .when(step == OnboardingStep::Welcome, |el| {
                                                el.child(button(
                                                    "onboard-get-started-btn",
                                                    "Get Started",
                                                    ButtonVariant::Primary,
                                                    ButtonSize::Md,
                                                    &theme,
                                                    move |_, cx| {
                                                        view_next.update(cx, |this, cx| {
                                                            this.go_next(cx);
                                                        });
                                                    },
                                                ))
                                            })
                                            .when(
                                                matches!(
                                                    step,
                                                    OnboardingStep::AcpProvider
                                                        | OnboardingStep::WorkspaceTools
                                                ),
                                                |el| {
                                                    let v_next = cx.entity();
                                                    el.child(button(
                                                        "onboard-continue-btn",
                                                        "Continue",
                                                        ButtonVariant::Primary,
                                                        ButtonSize::Md,
                                                        &theme,
                                                        move |_, cx| {
                                                            v_next.update(cx, |this, cx| {
                                                                this.go_next(cx);
                                                            });
                                                        },
                                                    ))
                                                },
                                            )
                                            .when(step == OnboardingStep::FirstRepository, |el| {
                                                el.when(
                                                    self.added_repo.is_none()
                                                        && self.existing_projects.is_empty(),
                                                    |inner| {
                                                        inner.child(button(
                                                            "onboard-skip-repo-btn",
                                                            "Skip for now",
                                                            ButtonVariant::Ghost,
                                                            ButtonSize::Md,
                                                            &theme,
                                                            move |_, cx| {
                                                                view_skip.update(cx, |this, cx| {
                                                                    this.finish(false, cx);
                                                                });
                                                            },
                                                        ))
                                                    },
                                                )
                                                .child(button(
                                                    "onboard-finish-btn",
                                                    if has_repo_path_typed {
                                                        "Add & Open Orchestrator"
                                                    } else {
                                                        "Finish & Open Orchestrator"
                                                    },
                                                    ButtonVariant::Primary,
                                                    ButtonSize::Md,
                                                    &theme,
                                                    move |_, cx| {
                                                        view_finish.update(cx, |this, cx| {
                                                            this.finish(true, cx);
                                                        });
                                                    },
                                                ))
                                            }),
                                    ),
                            ),
                    ),
            )
    }
}
