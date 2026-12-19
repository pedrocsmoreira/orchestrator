use crate::theme::Theme;
use crate::ui::{
    ButtonSize, ButtonVariant, TextInput, TextInputEvent, button, render_markdown, tag,
};
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    MouseButton, SharedString, Window, div, prelude::*, px,
};
use orchestrator_host::{InstallTarget, LocalHost};
use orchestrator_protocol::{
    AppConfig, CURRENT_PLATFORM, DetectedEnvironment, HarnessConfig, HarnessTestResult, IdePreset,
    PermissionMode, TerminalPreset, ThemeMode, UpdateInfo, UpdateStatus, display_version,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Saved(AppConfig),
    ThemePreview(ThemeMode),
    RerunOnboarding,
    RestartToUpdate,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Harnesses,
    Worktrees,
    ExternalTools,
    Defaults,
    Updates,
}

impl SettingsTab {
    const ALL: [SettingsTab; 5] = [
        SettingsTab::Harnesses,
        SettingsTab::Worktrees,
        SettingsTab::ExternalTools,
        SettingsTab::Defaults,
        SettingsTab::Updates,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsTab::Harnesses => "ACP Harnesses",
            SettingsTab::Worktrees => "Worktrees",
            SettingsTab::ExternalTools => "External Tools",
            SettingsTab::Defaults => "Appearance & Defaults",
            SettingsTab::Updates => "Updates",
        }
    }
}

#[derive(Debug, Clone)]
enum HarnessTestState {
    Idle,
    Testing {
        harness_id: String,
        nonce: u64,
    },
    Finished {
        harness_id: String,
        result: HarnessTestResult,
    },
}

pub struct SettingsView {
    host: Arc<LocalHost>,
    theme: Theme,
    focus_handle: FocusHandle,

    active_tab: SettingsTab,
    draft: AppConfig,
    detected_env: DetectedEnvironment,
    selected_harness_idx: usize,
    dirty: bool,
    validation_error: Option<SharedString>,
    saved_message: Option<SharedString>,
    harness_test_state: HarnessTestState,
    harness_test_nonce: u64,

    // Harness editor inputs
    harness_name_input: Entity<TextInput>,
    harness_id_input: Entity<TextInput>,
    harness_cmd_input: Entity<TextInput>,
    harness_args_input: Entity<TextInput>,
    harness_env_input: Entity<TextInput>,

    // Worktree inputs
    worktree_dir_input: Entity<TextInput>,
    branch_prefix_input: Entity<TextInput>,

    // External tools inputs
    ide_custom_input: Entity<TextInput>,
    terminal_custom_input: Entity<TextInput>,
    shell_override_input: Entity<TextInput>,

    // Updates state
    update_status: UpdateStatus,
    install_target: InstallTarget,
    copied_notes_block: Option<String>,
    copied_notes_nonce: u64,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new_on_tab(
        host: Arc<LocalHost>,
        theme: Theme,
        initial_tab: SettingsTab,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = host.config_snapshot();
        let detected_env = host.detect_environment_sync();
        let update_status = host.update_status_snapshot();
        let install_target = host.update_install_target();
        let selected_harness_idx = draft
            .harnesses
            .iter()
            .position(|h| h.id == draft.default_harness_id)
            .unwrap_or(0);

        let initial_harness = draft
            .harnesses
            .get(selected_harness_idx)
            .cloned()
            .unwrap_or_else(HarnessConfig::antigravity_preset);

        let harness_name_input =
            cx.new(|cx| TextInput::with_value(initial_harness.name.clone(), "e.g. Antigravity CLI", theme, cx));
        let harness_id_input =
            cx.new(|cx| TextInput::with_value(initial_harness.id.clone(), "e.g. antigravity-cli", theme, cx));
        let harness_cmd_input =
            cx.new(|cx| TextInput::with_value(initial_harness.command.clone(), "e.g. agy", theme, cx));
        let harness_args_input = cx.new(|cx| {
            TextInput::with_value(initial_harness.args.join(" "), "e.g. acp", theme, cx)
        });
        let harness_env_input = cx.new(|cx| {
            TextInput::with_value(
                format_env_map(&initial_harness.env),
                "KEY=VALUE, KEY2=VALUE2 (optional)",
                theme,
                cx,
            )
        });

        let worktree_dir_input = cx.new(|cx| {
            TextInput::with_value(
                draft.worktrees.base_dir.display().to_string(),
                "~/.orchestrator/worktrees",
                theme,
                cx,
            )
        });
        let branch_prefix_input = cx.new(|cx| {
            TextInput::with_value(
                draft.worktrees.branch_prefix.clone(),
                "orchestrator/",
                theme,
                cx,
            )
        });

        let ide_custom_input = cx.new(|cx| {
            TextInput::with_value(
                draft.external_tools.ide_custom_command.clone(),
                "e.g. nvim or /usr/local/bin/my-ide",
                theme,
                cx,
            )
        });
        let terminal_custom_input = cx.new(|cx| {
            TextInput::with_value(
                draft.external_tools.terminal_custom_command.clone(),
                "e.g. open -a Warp",
                theme,
                cx,
            )
        });
        let shell_override_input = cx.new(|cx| {
            TextInput::with_value(
                draft
                    .external_tools
                    .shell_override
                    .clone()
                    .unwrap_or_default(),
                "Leave blank to use machine default ($SHELL)",
                theme,
                cx,
            )
        });

        // Subscribe all form fields so draft state stays live as the user edits.
        cx.subscribe(&harness_name_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                if let Some(h) = this.draft.harnesses.get_mut(this.selected_harness_idx) {
                    h.name = val.clone();
                }
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&harness_id_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                if let Some(h) = this.draft.harnesses.get_mut(this.selected_harness_idx) {
                    let was_default = this.draft.default_harness_id == h.id;
                    h.id = val.trim().to_string();
                    if was_default {
                        this.draft.default_harness_id = h.id.clone();
                    }
                }
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&harness_cmd_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                if let Some(h) = this.draft.harnesses.get_mut(this.selected_harness_idx) {
                    h.command = val.trim().to_string();
                }
                this.clear_harness_test_state();
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&harness_args_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                if let Some(h) = this.draft.harnesses.get_mut(this.selected_harness_idx) {
                    h.args = parse_args(val);
                }
                this.clear_harness_test_state();
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&harness_env_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                match parse_env_map(val) {
                    Ok(env) => {
                        if let Some(h) = this.draft.harnesses.get_mut(this.selected_harness_idx) {
                            h.env = env;
                        }
                        this.validation_error = None;
                    }
                    Err(err) => {
                        this.validation_error = Some(err.into());
                    }
                }
                this.clear_harness_test_state();
                this.dirty = true;
                this.saved_message = None;
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&worktree_dir_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                this.draft.worktrees.base_dir = PathBuf::from(val.trim());
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&branch_prefix_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                this.draft.worktrees.branch_prefix = val.trim().to_string();
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&ide_custom_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                this.draft.external_tools.ide_custom_command = val.clone();
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&terminal_custom_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                this.draft.external_tools.terminal_custom_command = val.clone();
                this.mark_dirty(cx);
            }
        })
        .detach();

        cx.subscribe(&shell_override_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Change(val) = ev {
                let trimmed = val.trim();
                this.draft.external_tools.shell_override = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
                this.mark_dirty(cx);
            }
        })
        .detach();

        let update_rx = host.subscribe_update_status();
        cx.spawn(async move |this, cx| {
            while let Ok(status) = update_rx.recv().await {
                let res = cx.update(|cx| {
                    this.update(cx, |view, cx| {
                        view.update_status = status;
                        cx.notify();
                    })
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            host,
            theme,
            focus_handle: cx.focus_handle(),
            active_tab: initial_tab,
            draft,
            detected_env,
            selected_harness_idx,
            dirty: false,
            validation_error: None,
            saved_message: None,
            harness_test_state: HarnessTestState::Idle,
            harness_test_nonce: 0,
            harness_name_input,
            harness_id_input,
            harness_cmd_input,
            harness_args_input,
            harness_env_input,
            worktree_dir_input,
            branch_prefix_input,
            ide_custom_input,
            terminal_custom_input,
            shell_override_input,
            update_status,
            install_target,
            copied_notes_block: None,
            copied_notes_nonce: 0,
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        for input in [
            &self.harness_name_input,
            &self.harness_id_input,
            &self.harness_cmd_input,
            &self.harness_args_input,
            &self.harness_env_input,
            &self.worktree_dir_input,
            &self.branch_prefix_input,
            &self.ide_custom_input,
            &self.terminal_custom_input,
            &self.shell_override_input,
        ] {
            input.update(cx, |inp, cx| inp.set_theme(theme, cx));
        }
        cx.notify();
    }

    fn mark_dirty(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.saved_message = None;
        self.validation_error = None;
        cx.notify();
    }

    fn sync_selected_harness_inputs(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = self.draft.harnesses.get(self.selected_harness_idx).cloned() {
            self.harness_name_input
                .update(cx, |input, cx| input.set_value(h.name, cx));
            self.harness_id_input
                .update(cx, |input, cx| input.set_value(h.id, cx));
            self.harness_cmd_input
                .update(cx, |input, cx| input.set_value(h.command, cx));
            self.harness_args_input
                .update(cx, |input, cx| input.set_value(h.args.join(" "), cx));
            self.harness_env_input
                .update(cx, |input, cx| input.set_value(format_env_map(&h.env), cx));
        }
    }

    fn sync_all_inputs(&mut self, cx: &mut Context<Self>) {
        self.sync_selected_harness_inputs(cx);
        let worktree_dir = self.draft.worktrees.base_dir.display().to_string();
        let branch_prefix = self.draft.worktrees.branch_prefix.clone();
        let ide_custom = self.draft.external_tools.ide_custom_command.clone();
        let term_custom = self.draft.external_tools.terminal_custom_command.clone();
        let shell_override = self
            .draft
            .external_tools
            .shell_override
            .clone()
            .unwrap_or_default();

        self.worktree_dir_input
            .update(cx, |i, cx| i.set_value(worktree_dir, cx));
        self.branch_prefix_input
            .update(cx, |i, cx| i.set_value(branch_prefix, cx));
        self.ide_custom_input
            .update(cx, |i, cx| i.set_value(ide_custom, cx));
        self.terminal_custom_input
            .update(cx, |i, cx| i.set_value(term_custom, cx));
        self.shell_override_input
            .update(cx, |i, cx| i.set_value(shell_override, cx));
    }

    fn clear_harness_test_state(&mut self) {
        self.harness_test_nonce = self.harness_test_nonce.wrapping_add(1);
        self.harness_test_state = HarnessTestState::Idle;
    }

    fn test_selected_harness(&mut self, cx: &mut Context<Self>) {
        let Some(mut harness) = self.draft.harnesses.get(self.selected_harness_idx).cloned() else {
            return;
        };

        // Ensure any typed env var edits are validated before probing.
        let env_raw = self.harness_env_input.read(cx).value().to_string();
        match parse_env_map(&env_raw) {
            Ok(env) => harness.env = env,
            Err(err) => {
                self.harness_test_state = HarnessTestState::Finished {
                    harness_id: harness.id,
                    result: HarnessTestResult {
                        ok: false,
                        resolved_path: None,
                        agent_name: None,
                        agent_version: None,
                        protocol_version: None,
                        elapsed_ms: 0,
                        message: err,
                    },
                };
                cx.notify();
                return;
            }
        }

        self.harness_test_nonce = self.harness_test_nonce.wrapping_add(1);
        let nonce = self.harness_test_nonce;
        let harness_id = harness.id.clone();
        self.harness_test_state = HarnessTestState::Testing {
            harness_id: harness_id.clone(),
            nonce,
        };
        cx.notify();

        let rx = self.host.test_harness_async(harness);
        cx.spawn(async move |this, cx| {
            if let Ok(result) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if matches!(
                        this.harness_test_state,
                        HarnessTestState::Testing { nonce: active_nonce, .. }
                            if active_nonce == nonce
                    ) {
                        this.harness_test_state = HarnessTestState::Finished {
                            harness_id,
                            result,
                        };
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn select_harness(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.draft.harnesses.len() {
            self.selected_harness_idx = idx;
            self.clear_harness_test_state();
            self.sync_selected_harness_inputs(cx);
            cx.notify();
        }
    }

    fn add_harness_preset(&mut self, mut preset: HarnessConfig, cx: &mut Context<Self>) {
        let base_id = preset.id.clone();
        let mut candidate = base_id.clone();
        let mut suffix = 2usize;
        while self.draft.harnesses.iter().any(|h| h.id == candidate) {
            candidate = format!("{base_id}-{suffix}");
            suffix += 1;
        }
        if candidate != base_id {
            preset.name = format!("{} ({})", preset.name, suffix - 1);
            preset.id = candidate;
        }

        self.draft.harnesses.push(preset);
        self.selected_harness_idx = self.draft.harnesses.len() - 1;
        self.clear_harness_test_state();
        self.sync_selected_harness_inputs(cx);
        self.mark_dirty(cx);
    }

    fn delete_selected_harness(&mut self, cx: &mut Context<Self>) {
        if self.draft.harnesses.len() <= 1 {
            self.validation_error =
                Some("At least one ACP harness must remain configured.".into());
            cx.notify();
            return;
        }

        let removed = self.draft.harnesses.remove(self.selected_harness_idx);
        if self.selected_harness_idx >= self.draft.harnesses.len() {
            self.selected_harness_idx = self.draft.harnesses.len() - 1;
        }
        if self.draft.default_harness_id == removed.id {
            self.draft.default_harness_id = self.draft.harnesses[0].id.clone();
        }
        self.clear_harness_test_state();
        self.sync_selected_harness_inputs(cx);
        self.mark_dirty(cx);
    }

    fn set_selected_as_default(&mut self, cx: &mut Context<Self>) {
        if let Some(h) = self.draft.harnesses.get(self.selected_harness_idx) {
            self.draft.default_harness_id = h.id.clone();
            self.mark_dirty(cx);
        }
    }

    fn reset_draft(&mut self, cx: &mut Context<Self>) {
        self.draft = self.host.config_snapshot();
        self.selected_harness_idx = self
            .draft
            .harnesses
            .iter()
            .position(|h| h.id == self.draft.default_harness_id)
            .unwrap_or(0);
        self.dirty = false;
        self.validation_error = None;
        self.saved_message = None;
        self.clear_harness_test_state();
        self.sync_all_inputs(cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        // Re-validate env field text explicitly in case the user typed invalid KEY=VAL syntax.
        let env_raw = self.harness_env_input.read(cx).value().to_string();
        if let Err(err) = parse_env_map(&env_raw) {
            self.validation_error = Some(err.into());
            cx.notify();
            return;
        }

        if let Err(err) = self.draft.validate() {
            self.validation_error = Some(err.into());
            cx.notify();
            return;
        }

        match self.host.save_config_sync(self.draft.clone()) {
            Ok(()) => {
                self.dirty = false;
                self.validation_error = None;
                self.saved_message = Some(
                    format!("Saved to {}", self.host.config_path().display()).into(),
                );
                cx.emit(SettingsEvent::Saved(self.draft.clone()));
                cx.notify();
            }
            Err(err) => {
                self.validation_error = Some(err.to_string().into());
                cx.notify();
            }
        }
    }

    fn field_group(
        &self,
        label: &'static str,
        hint: impl Into<SharedString>,
        input: Entity<TextInput>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_primary)
                    .child(label),
            )
            .child(input)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(hint.into()),
            )
    }

    fn render_harnesses_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selected_idx = self.selected_harness_idx;
        let default_id = self.draft.default_harness_id.clone();
        let can_delete = self.draft.harnesses.len() > 1;
        let selected_harness = self.draft.harnesses.get(selected_idx);
        let selected_id = selected_harness.map(|h| h.id.as_str()).unwrap_or("");
        let selected_is_default = selected_id == default_id;
        let is_testing_selected = matches!(
            &self.harness_test_state,
            HarnessTestState::Testing { harness_id, .. } if harness_id == selected_id
        );
        let finished_test_result = match &self.harness_test_state {
            HarnessTestState::Finished { harness_id, result } if harness_id == selected_id => {
                Some(result.clone())
            }
            _ => None,
        };

        let view_agy = cx.entity();
        let view_claude = cx.entity();
        let view_codex = cx.entity();
        let view_custom = cx.entity();
        let view_test = cx.entity();
        let view_set_default = cx.entity();
        let view_delete = cx.entity();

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
                            .text_size(px(15.0))
                            .text_color(theme.text_primary)
                            .child("ACP Harnesses"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Configure any ACP-compatible agent CLI. No harness-specific code required."),
                    ),
            )
            .child(
                // Quick-add preset bar
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("Add preset:"),
                    )
                    .child(button(
                        "add-preset-agy",
                        "+ Antigravity CLI",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_agy.update(cx, |this, cx| {
                                this.add_harness_preset(HarnessConfig::antigravity_preset(), cx);
                            });
                        },
                    ))
                    .child(button(
                        "add-preset-claude",
                        "+ Claude Code",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_claude.update(cx, |this, cx| {
                                this.add_harness_preset(HarnessConfig::claude_code_preset(), cx);
                            });
                        },
                    ))
                    .child(button(
                        "add-preset-codex",
                        "+ Codex",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_codex.update(cx, |this, cx| {
                                this.add_harness_preset(HarnessConfig::codex_preset(), cx);
                            });
                        },
                    ))
                    .child(button(
                        "add-preset-custom",
                        "+ Custom ACP",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_custom.update(cx, |this, cx| {
                                this.add_harness_preset(
                                    HarnessConfig {
                                        id: "custom-acp".to_string(),
                                        name: "Custom ACP Agent".to_string(),
                                        command: "".to_string(),
                                        args: Vec::new(),
                                        env: BTreeMap::new(),
                                    },
                                    cx,
                                );
                            });
                        },
                    )),
            )
            .child(
                // Configured harness selector list
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .children(self.draft.harnesses.iter().enumerate().map(|(idx, harness)| {
                        let is_selected = idx == selected_idx;
                        let is_default = harness.id == default_id;
                        let is_detected_installed = self
                            .detected_env
                            .harnesses
                            .iter()
                            .any(|d| d.installed && d.preset.command == harness.command);
                        let view = cx.entity();

                        div()
                            .id(SharedString::from(format!("settings-harness-row-{idx}")))
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(10.0))
                            .py(px(8.0))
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
                                view.update(cx, |this, cx| this.select_harness(idx, cx));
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
                                            .child(if harness.name.is_empty() {
                                                "(unnamed harness)".to_string()
                                            } else {
                                                harness.name.clone()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("$ {}", harness.command_preview())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when(is_detected_installed, |el| {
                                        el.child(tag(
                                            "Installed",
                                            theme.diff_add_bg,
                                            theme.diff_add_text,
                                            theme.status_running,
                                        ))
                                    })
                                    .when(is_default, |el| {
                                        el.child(tag(
                                            "Default",
                                            theme.accent_soft,
                                            theme.text_primary,
                                            theme.accent,
                                        ))
                                    }),
                            )
                    })),
            )
            .child(
                // Selected harness form editor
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
                                    .child("SELECTED HARNESS DETAILS"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(button(
                                        "test-harness-btn",
                                        if is_testing_selected {
                                            "Testing..."
                                        } else {
                                            "Test Connection"
                                        },
                                        ButtonVariant::Secondary,
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_test.update(cx, |this, cx| {
                                                this.test_selected_harness(cx);
                                            });
                                        },
                                    ))
                                    .when(!selected_is_default, |el| {
                                        el.child(button(
                                            "set-default-harness-btn",
                                            "Set as Default",
                                            ButtonVariant::Secondary,
                                            ButtonSize::Sm,
                                            &theme,
                                            move |_, cx| {
                                                view_set_default.update(cx, |this, cx| {
                                                    this.set_selected_as_default(cx);
                                                });
                                            },
                                        ))
                                    })
                                    .when(can_delete, |el| {
                                        el.child(button(
                                            "delete-harness-btn",
                                            "Delete",
                                            ButtonVariant::Danger,
                                            ButtonSize::Sm,
                                            &theme,
                                            move |_, cx| {
                                                view_delete.update(cx, |this, cx| {
                                                    this.delete_selected_harness(cx);
                                                });
                                            },
                                        ))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .child(div().flex_1().child(self.field_group(
                                "Display Name",
                                "Shown in the sidebar and session header",
                                self.harness_name_input.clone(),
                            )))
                            .child(div().flex_1().child(self.field_group(
                                "Harness ID",
                                "Unique identifier stored in config.toml",
                                self.harness_id_input.clone(),
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.0))
                            .child(div().flex_1().child(self.field_group(
                                "Executable Command",
                                "Binary on PATH or full path (e.g. agy)",
                                self.harness_cmd_input.clone(),
                            )))
                            .child(div().flex_1().child(self.field_group(
                                "Arguments",
                                "Space-separated flags/subcommands (e.g. acp)",
                                self.harness_args_input.clone(),
                            ))),
                    )
                    .child(self.field_group(
                        "Environment Variables",
                        "Optional comma-separated pairs (e.g. RUST_LOG=info, FOO=bar)",
                        self.harness_env_input.clone(),
                    ))
                    .when(is_testing_selected, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded_md()
                                .bg(theme.bg_elevated)
                                .border_1()
                                .border_color(theme.border_default)
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child("Running ACP v1 initialize handshake…"),
                        )
                    })
                    .when_some(finished_test_result, |el, result| {
                        let (bg, border, text_color, prefix) = if result.ok {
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
                        let resolved_note = result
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
                                        .child(format!("{prefix} {}", result.message)),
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

    fn render_worktrees_tab(&self) -> impl IntoElement {
        let theme = self.theme;
        let preview_path = format!(
            "{}/my-repo/{}example-task",
            self.draft.worktrees.base_dir.display(),
            self.draft.worktrees.branch_prefix
        );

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
                            .text_size(px(15.0))
                            .text_color(theme.text_primary)
                            .child("Git Worktrees"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Each agent runs in an isolated Git worktree (T3Code-style) so parallel agents never collide."),
                    ),
            )
            .child(self.field_group(
                "Managed Worktree Directory",
                "Base folder where isolated per-agent worktrees are created (supports ~)",
                self.worktree_dir_input.clone(),
            ))
            .child(self.field_group(
                "Branch Prefix",
                "Prefix automatically prepended to newly created agent branches",
                self.branch_prefix_input.clone(),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("WORKTREE PATH PREVIEW"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.diff_add_text)
                            .child(preview_path),
                    ),
            )
    }

    fn render_external_tools_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_ide = self.draft.external_tools.ide_preset;
        let active_term = self.draft.external_tools.terminal_preset;
        let resolved_ide = self.draft.external_tools.resolved_ide_command();
        let detected_shell = self.host.info().default_shell.clone();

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
                            .text_size(px(15.0))
                            .text_color(theme.text_primary)
                            .child("External Tools & Shell"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Configure how worktrees open in your IDE or external terminal, and optionally override the embedded terminal shell."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Preferred IDE / Editor (Open in IDE)"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .children(IdePreset::ALL.into_iter().map(|preset| {
                                let is_selected = preset == active_ide;
                                let view = cx.entity();
                                button(
                                    SharedString::from(format!("ide-preset-{}", preset.label())),
                                    preset.label(),
                                    if is_selected {
                                        ButtonVariant::Active
                                    } else {
                                        ButtonVariant::Secondary
                                    },
                                    ButtonSize::Sm,
                                    &theme,
                                    move |_, cx| {
                                        view.update(cx, |this, cx| {
                                            this.draft.external_tools.ide_preset = preset;
                                            this.mark_dirty(cx);
                                        });
                                    },
                                )
                            })),
                    )
                    .when(active_ide == IdePreset::Custom, |el| {
                        el.child(self.field_group(
                            "Custom IDE Command",
                            "Executable launched with the worktree path as argument",
                            self.ide_custom_input.clone(),
                        ))
                    })
                    .when(active_ide != IdePreset::Custom, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(format!("Will launch: {} <worktree-path>", resolved_ide)),
                        )
                    }),
            )
            .child(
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
                                let view = cx.entity();
                                button(
                                    SharedString::from(format!("term-preset-{}", preset.label())),
                                    preset.label(),
                                    if is_selected {
                                        ButtonVariant::Active
                                    } else {
                                        ButtonVariant::Secondary
                                    },
                                    ButtonSize::Sm,
                                    &theme,
                                    move |_, cx| {
                                        view.update(cx, |this, cx| {
                                            this.draft.external_tools.terminal_preset = preset;
                                            this.mark_dirty(cx);
                                        });
                                    },
                                )
                            })),
                    )
                    .when(active_term == TerminalPreset::Custom, |el| {
                        el.child(self.field_group(
                            "Custom External Terminal Command",
                            "Command invoked to open a new external terminal in the worktree",
                            self.terminal_custom_input.clone(),
                        ))
                    }),
            )
            .child(self.field_group(
                "Embedded Terminal Shell Override",
                format!(
                    "Leave blank to automatically spawn this machine's default login shell ({detected_shell})"
                ),
                self.shell_override_input.clone(),
            ))
    }

    fn render_defaults_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_theme_mode = self.draft.theme;
        let active_mode = self.draft.defaults.permission_mode;
        let notifications_enabled = self.draft.notifications_enabled;
        let config_path = self.host.config_path().display().to_string();
        let view_notif = cx.entity();
        let view_rerun = cx.entity();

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
                            .text_size(px(15.0))
                            .text_color(theme.text_primary)
                            .child("Appearance & Defaults"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Choose your theme mode and default behavior for new threads."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child("Theme"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .children(ThemeMode::ALL.into_iter().map(|mode| {
                                let is_selected = mode == active_theme_mode;
                                let view = cx.entity();

                                div()
                                    .id(SharedString::from(format!(
                                        "settings-theme-{}",
                                        mode.label()
                                    )))
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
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
                                    .hover(move |s| {
                                        if is_selected { s } else { s.bg(theme.bg_hover) }
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.draft.theme = mode;
                                            this.mark_dirty(cx);
                                            cx.emit(SettingsEvent::ThemePreview(mode));
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme.text_primary)
                                                    .child(mode.label()),
                                            )
                                            .when(is_selected, |el| {
                                                el.child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(theme.accent)
                                                        .child("✓"),
                                                )
                                            }),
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
            .child(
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
                            .flex_col()
                            .gap(px(6.0))
                            .children(PermissionMode::ALL.into_iter().map(|mode| {
                                let is_selected = mode == active_mode;
                                let view = cx.entity();

                                div()
                                    .id(SharedString::from(format!(
                                        "default-perm-{}",
                                        mode.label()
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
                                    .hover(move |s| {
                                        if is_selected { s } else { s.bg(theme.bg_hover) }
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            this.draft.defaults.permission_mode = mode;
                                            this.mark_dirty(cx);
                                        });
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
                                                    .child(mode.label()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.text_muted)
                                                    .child(mode.description()),
                                            ),
                                    )
                                    .child(if is_selected {
                                        div().child(tag(
                                            "Selected",
                                            theme.accent_soft,
                                            theme.text_primary,
                                            theme.accent,
                                        ))
                                    } else {
                                        div()
                                    })
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child("Desktop Notifications"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Notify when an unfocused or background agent needs permission approval or finishes a turn."),
                            ),
                    )
                    .child(button(
                        "toggle-notifications-btn",
                        if notifications_enabled {
                            "Enabled"
                        } else {
                            "Disabled"
                        },
                        if notifications_enabled {
                            ButtonVariant::Active
                        } else {
                            ButtonVariant::Secondary
                        },
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_notif.update(cx, |this, cx| {
                                this.draft.notifications_enabled =
                                    !this.draft.notifications_enabled;
                                this.mark_dirty(cx);
                            });
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child("Setup Wizard"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Re-run the guided first-boot wizard to detect tools and test your ACP provider."),
                            ),
                    )
                    .child(button(
                        "rerun-onboarding-btn",
                        "Re-run Setup Wizard",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_rerun.update(cx, |_, cx| {
                                cx.emit(SettingsEvent::RerunOnboarding);
                            });
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("CONFIG FILE LOCATION"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .child(config_path),
                    ),
            )
    }

    fn trigger_check_for_updates(&mut self, cx: &mut Context<Self>) {
        let _ = self.host.check_for_updates_async(false);
        cx.notify();
    }

    fn trigger_download_update(&mut self, update: UpdateInfo, cx: &mut Context<Self>) {
        let _ = self.host.download_update_async(update);
        cx.notify();
    }

    fn copy_notes_block(&mut self, key: String, code: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.copied_notes_nonce = self.copied_notes_nonce.wrapping_add(1);
        let nonce = self.copied_notes_nonce;
        self.copied_notes_block = Some(key);
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(2))
                .await;
            let _ = cx.update(|cx| {
                this.update(cx, |view, cx| {
                    if view.copied_notes_nonce == nonce {
                        view.copied_notes_block = None;
                        cx.notify();
                    }
                })
            });
        })
        .detach();
    }

    fn render_release_notes_card(
        &self,
        update: &UpdateInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let view_copy = cx.entity();
        let copied_key = self.copied_notes_block.clone();
        let notes_text = if update.notes.trim().is_empty() {
            "No release notes were attached to this release.".to_string()
        } else {
            update.notes.clone()
        };
        let pub_date_short = update
            .pub_date
            .split('T')
            .next()
            .unwrap_or(&update.pub_date)
            .to_string();

        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(10.0))
            .p(px(14.0))
            .rounded_md()
            .bg(theme.bg_panel)
            .border_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_primary)
                            .child(format!("What's New in v{}", update.version)),
                    )
                    .when(!pub_date_short.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(pub_date_short),
                        )
                    }),
            )
            .child(render_markdown(
                format!("update-notes-{}", update.version),
                &notes_text,
                copied_key,
                theme,
                move |key, code, _, cx| {
                    view_copy.update(cx, |this, cx| {
                        this.copy_notes_block(key, code, cx);
                    });
                },
            ))
    }

    fn render_updates_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let auto_update = self.draft.updates.auto_update;
        let is_checking = matches!(self.update_status, UpdateStatus::Checking);
        let version_label = format!("{} ({})", display_version(), CURRENT_PLATFORM);
        let is_dev_build = self.install_target.is_dev_build();

        let view_check = cx.entity();
        let view_toggle = cx.entity();

        let status_section = match &self.update_status {
            UpdateStatus::Idle => div()
                .p(px(12.0))
                .rounded_md()
                .bg(theme.bg_panel)
                .border_1()
                .border_color(theme.border_subtle)
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child("Click Check for Updates to check GitHub Releases for a newer version.")
                .into_any_element(),

            UpdateStatus::Checking => div()
                .p(px(12.0))
                .rounded_md()
                .bg(theme.bg_panel)
                .border_1()
                .border_color(theme.border_subtle)
                .text_size(px(12.0))
                .text_color(theme.text_secondary)
                .child("Checking GitHub Releases for updates…")
                .into_any_element(),

            UpdateStatus::UpToDate { current_version } => div()
                .flex()
                .items_center()
                .justify_between()
                .p(px(12.0))
                .rounded_md()
                .bg(theme.bg_panel)
                .border_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.diff_add_text)
                        .child(format!("You're up to date (v{current_version}).")),
                )
                .child(tag(
                    "Latest",
                    theme.diff_add_bg,
                    theme.diff_add_text,
                    theme.status_running,
                ))
                .into_any_element(),

            UpdateStatus::Available { update } => {
                let update_for_dl = update.clone();
                let view_dl = cx.entity();
                let dmg_url = update.asset.dmg_url.clone();
                let view_dmg = cx.entity();

                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .p(px(12.0))
                            .rounded_md()
                            .bg(theme.bg_panel)
                            .border_1()
                            .border_color(theme.accent)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme.text_primary)
                                            .child(format!("Update v{} Available", update.version)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child("Signed with Ed25519 and verified before installing."),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when_some(dmg_url, |el, url| {
                                        el.child(button(
                                            "update-open-dmg-btn",
                                            "Download DMG",
                                            ButtonVariant::Secondary,
                                            ButtonSize::Sm,
                                            &theme,
                                            move |_, cx| {
                                                view_dmg.update(cx, |this, cx| {
                                                    if let Err(err) =
                                                        this.host.open_fallback_download_sync(&url)
                                                    {
                                                        this.validation_error =
                                                            Some(err.to_string().into());
                                                        cx.notify();
                                                    }
                                                });
                                            },
                                        ))
                                    })
                                    .child(button(
                                        "update-download-now-btn",
                                        "Update Now",
                                        ButtonVariant::Primary,
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_dl.update(cx, |this, cx| {
                                                this.trigger_download_update(
                                                    update_for_dl.clone(),
                                                    cx,
                                                );
                                            });
                                        },
                                    )),
                            ),
                    )
                    .child(self.render_release_notes_card(update, cx))
                    .into_any_element()
            }

            UpdateStatus::Downloading {
                update,
                bytes_downloaded,
                total_bytes,
            } => {
                let pct = self.update_status.download_percent().unwrap_or(0);
                let progress_label = match total_bytes {
                    Some(total) if *total > 0 => format!(
                        "{} / {} • {pct}%",
                        format_bytes(*bytes_downloaded),
                        format_bytes(*total)
                    ),
                    _ => format!("{} downloaded…", format_bytes(*bytes_downloaded)),
                };
                let bar_fraction = if total_bytes.is_some_and(|t| t > 0) {
                    (pct as f32 / 100.0).clamp(0.02, 1.0)
                } else {
                    0.35
                };

                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .p(px(12.0))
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
                                            .text_color(theme.text_primary)
                                            .child(format!("Downloading v{}…", update.version)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .child(progress_label),
                                    ),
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
                                            .w(gpui::relative(bar_fraction))
                                            .rounded_full()
                                            .bg(theme.accent),
                                    ),
                            ),
                    )
                    .child(self.render_release_notes_card(update, cx))
                    .into_any_element()
            }

            UpdateStatus::Verifying { update } => div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .p(px(12.0))
                        .rounded_md()
                        .bg(theme.bg_panel)
                        .border_1()
                        .border_color(theme.border_default)
                        .text_size(px(12.0))
                        .text_color(theme.text_primary)
                        .child(format!(
                            "Verifying SHA-256 checksum & Ed25519 signature for v{}…",
                            update.version
                        )),
                )
                .child(self.render_release_notes_card(update, cx))
                .into_any_element(),

            UpdateStatus::ReadyToRestart {
                update,
                staged_path,
            } => {
                let view_restart = cx.entity();
                let staged_display = staged_path.display().to_string();

                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .p(px(12.0))
                            .rounded_md()
                            .bg(theme.bg_panel)
                            .border_1()
                            .border_color(theme.status_running)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme.diff_add_text)
                                            .child(format!(
                                                "Update v{} Verified & Ready",
                                                update.version
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(if is_dev_build {
                                                format!(
                                                    "Dev build detected (cargo run) — verified bundle staged at {staged_display}. In-place replacement is disabled for dev builds."
                                                )
                                            } else {
                                                "Orchestrator will atomically replace the app bundle and relaunch cleanly.".to_string()
                                            }),
                                    ),
                            )
                            .when(!is_dev_build, |el| {
                                el.child(button(
                                    "update-restart-btn",
                                    "Restart to Update",
                                    ButtonVariant::Primary,
                                    ButtonSize::Sm,
                                    &theme,
                                    move |_, cx| {
                                        view_restart.update(cx, |_, cx| {
                                            cx.emit(SettingsEvent::RestartToUpdate);
                                        });
                                    },
                                ))
                            }),
                    )
                    .child(self.render_release_notes_card(update, cx))
                    .into_any_element()
            }

            UpdateStatus::FallbackRequired {
                update,
                reason,
                fallback_url,
            } => {
                let url = fallback_url.clone();
                let view_open = cx.entity();

                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .p(px(12.0))
                            .rounded_md()
                            .bg(theme.bg_panel)
                            .border_1()
                            .border_color(theme.status_attention)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(theme.status_attention)
                                            .child(format!(
                                                "Manual Install Required for v{}",
                                                update.version
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(reason.clone()),
                                    ),
                            )
                            .child(button(
                                "update-fallback-dmg-btn",
                                "Download DMG",
                                ButtonVariant::Primary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_open.update(cx, |this, cx| {
                                        if let Err(err) = this.host.open_fallback_download_sync(&url)
                                        {
                                            this.validation_error = Some(err.to_string().into());
                                            cx.notify();
                                        }
                                    });
                                },
                            )),
                    )
                    .child(self.render_release_notes_card(update, cx))
                    .into_any_element()
            }

            UpdateStatus::Error { message } => {
                let view_retry = cx.entity();
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.diff_del_text)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.diff_del_text)
                                    .child("Update check failed"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(message.clone()),
                            ),
                    )
                    .child(button(
                        "update-retry-btn",
                        "Retry",
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_retry.update(cx, |this, cx| {
                                this.trigger_check_for_updates(cx);
                            });
                        },
                    ))
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(16.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(theme.text_primary)
                            .child("Updates"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child("Signed updates served directly from GitHub Releases."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("CURRENT VERSION"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_primary)
                                    .child(version_label),
                            ),
                    )
                    .child(button(
                        "check-updates-btn",
                        if is_checking {
                            "Checking…"
                        } else {
                            "Check for Updates"
                        },
                        ButtonVariant::Secondary,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_check.update(cx, |this, cx| {
                                if !matches!(this.update_status, UpdateStatus::Checking) {
                                    this.trigger_check_for_updates(cx);
                                }
                            });
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .p(px(12.0))
                    .rounded_md()
                    .bg(theme.bg_panel)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_primary)
                                    .child("Automatic Updates"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child("Always checks on boot. When enabled, Orchestrator automatically downloads and applies updates when idle. When disabled, an update icon appears in the top-right bar."),
                            ),
                    )
                    .child(button(
                        "toggle-auto-update-btn",
                        if auto_update { "Enabled" } else { "Disabled" },
                        if auto_update {
                            ButtonVariant::Active
                        } else {
                            ButtonVariant::Secondary
                        },
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_toggle.update(cx, |this, cx| {
                                this.draft.updates.auto_update = !this.draft.updates.auto_update;
                                this.mark_dirty(cx);
                            });
                        },
                    )),
            )
            .child(status_section)
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view_close_backdrop = cx.entity();
        let view_close_btn = cx.entity();
        let view_reset = cx.entity();
        let view_save = cx.entity();

        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.scrim)
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_close_backdrop.update(cx, |_, cx| {
                    cx.emit(SettingsEvent::Closed);
                });
            })
            .child(
                // Stop clicks inside the dialog card from closing the backdrop.
                div()
                    .id("settings-modal-card")
                    .flex()
                    .flex_col()
                    .w(px(860.0))
                    .h(px(600.0))
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        // Modal Header
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .py(px(12.0))
                            .bg(theme.bg_sidebar)
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .text_color(theme.text_primary)
                                            .child("Settings"),
                                    )
                                    .when(self.dirty, |el| {
                                        el.child(tag(
                                            "Unsaved",
                                            theme.bg_elevated,
                                            theme.status_attention,
                                            theme.status_attention,
                                        ))
                                    }),
                            )
                            .child(button(
                                "settings-close-top-btn",
                                "Close (Esc)",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_close_btn.update(cx, |_, cx| {
                                        cx.emit(SettingsEvent::Closed);
                                    });
                                },
                            )),
                    )
                    .child(
                        // Modal Body: Left nav rail + Right scrollable content
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .w(px(180.0))
                                    .p(px(10.0))
                                    .gap(px(4.0))
                                    .bg(theme.bg_sidebar)
                                    .border_r_1()
                                    .border_color(theme.border_subtle)
                                    .children(SettingsTab::ALL.into_iter().map(|tab| {
                                        let is_active = tab == self.active_tab;
                                        let show_update_dot = tab == SettingsTab::Updates
                                            && self.update_status.update_info().is_some();
                                        let view = cx.entity();
                                        div()
                                            .id(SharedString::from(format!(
                                                "settings-tab-{}",
                                                tab.label()
                                            )))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .px(px(10.0))
                                            .py(px(8.0))
                                            .rounded_md()
                                            .cursor_pointer()
                                            .text_size(px(13.0))
                                            .bg(if is_active {
                                                theme.bg_active
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .text_color(if is_active {
                                                theme.text_primary
                                            } else {
                                                theme.text_secondary
                                            })
                                            .hover(move |s| {
                                                if is_active {
                                                    s
                                                } else {
                                                    s.bg(theme.bg_hover)
                                                        .text_color(theme.text_primary)
                                                }
                                            })
                                            .child(tab.label())
                                            .when(show_update_dot, |el| {
                                                el.child(
                                                    div()
                                                        .size(px(7.0))
                                                        .rounded_full()
                                                        .bg(theme.accent),
                                                )
                                            })
                                            .on_click(move |_, _, cx| {
                                                view.update(cx, |this, cx| {
                                                    this.active_tab = tab;
                                                    cx.notify();
                                                });
                                            })
                                    })),
                            )
                            .child(
                                div()
                                    .id("settings-body-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .overflow_y_scroll()
                                    .p(px(20.0))
                                    .child(match self.active_tab {
                                        SettingsTab::Harnesses => {
                                            self.render_harnesses_tab(cx).into_any_element()
                                        }
                                        SettingsTab::Worktrees => {
                                            self.render_worktrees_tab().into_any_element()
                                        }
                                        SettingsTab::ExternalTools => {
                                            self.render_external_tools_tab(cx).into_any_element()
                                        }
                                        SettingsTab::Defaults => {
                                            self.render_defaults_tab(cx).into_any_element()
                                        }
                                        SettingsTab::Updates => {
                                            self.render_updates_tab(cx).into_any_element()
                                        }
                                    }),
                            ),
                    )
                    .child(
                        // Modal Footer: Status / Validation + Reset / Save
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .px(px(16.0))
                            .py(px(10.0))
                            .bg(theme.bg_sidebar)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.0))
                                    .child(if let Some(err) = &self.validation_error {
                                        div().text_color(theme.diff_del_text).child(err.clone())
                                    } else if let Some(saved) = &self.saved_message {
                                        div().text_color(theme.diff_add_text).child(saved.clone())
                                    } else {
                                        div()
                                            .text_color(theme.text_muted)
                                            .child("Changes are persisted to config.toml on Save.")
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(button(
                                        "settings-reset-btn",
                                        "Reset",
                                        ButtonVariant::Secondary,
                                        ButtonSize::Md,
                                        &theme,
                                        move |_, cx| {
                                            view_reset.update(cx, |this, cx| {
                                                this.reset_draft(cx);
                                            });
                                        },
                                    ))
                                    .child(button(
                                        "settings-save-btn",
                                        "Save Changes",
                                        ButtonVariant::Primary,
                                        ButtonSize::Md,
                                        &theme,
                                        move |_, cx| {
                                            view_save.update(cx, |this, cx| {
                                                this.save(cx);
                                            });
                                        },
                                    )),
                            ),
                    ),
            )
    }
}

fn parse_args(input: &str) -> Vec<String> {
    input
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_env_map(env: &BTreeMap<String, String>) -> String {
    env.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_env_map(input: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(map);
    }

    for part in trimmed.split(',') {
        let entry = part.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((key, val)) = entry.split_once('=') else {
            return Err(format!(
                "Invalid environment entry '{entry}'. Expected KEY=VALUE."
            ));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err("Environment variable key cannot be empty.".to_string());
        }
        map.insert(key.to_string(), val.trim().to_string());
    }

    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_map_round_trips_and_validates() {
        let parsed = parse_env_map("RUST_LOG=debug, API_MODE=acp").unwrap();
        assert_eq!(parsed.get("RUST_LOG").map(String::as_str), Some("debug"));
        assert_eq!(parsed.get("API_MODE").map(String::as_str), Some("acp"));
        assert_eq!(format_env_map(&parsed), "API_MODE=acp, RUST_LOG=debug");

        assert!(parse_env_map("").unwrap().is_empty());
        assert!(parse_env_map("INVALID_ENTRY").is_err());
        assert!(parse_env_map("=value").is_err());
    }
}
