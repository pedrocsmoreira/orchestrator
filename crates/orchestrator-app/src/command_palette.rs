use crate::theme::Theme;
use crate::ui::{TextInput, TextInputEvent, tag};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    MouseButton, SharedString, Window, actions, div, prelude::*, px,
};
use orchestrator_protocol::{AgentSessionId, PermissionMode, ThemeMode};

actions!(
    orchestrator_command_palette,
    [PaletteUp, PaletteDown, PaletteConfirm]
);

pub fn bind_command_palette_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PaletteUp, Some("OrchestratorCommandPalette")),
        KeyBinding::new("down", PaletteDown, Some("OrchestratorCommandPalette")),
        KeyBinding::new("enter", PaletteConfirm, Some("OrchestratorCommandPalette")),
    ]);
}

/// Actions executable from the `⌘K` Command Palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    GoHome,
    SwitchSession(AgentSessionId),
    NewAgent,
    AddRepository,
    RenameActiveAgent,
    OpenInIde,
    OpenInExternalTerminal,
    ToggleSidebar,
    ToggleDiffPanel,
    ToggleTerminal,
    SetPermissionMode(PermissionMode),
    SetThemeMode(ThemeMode),
    SetConfigOption {
        config_id: String,
        option_name: String,
        value: String,
        label: String,
    },
    OpenSettings,
    CheckForUpdates,
    RestartToUpdate,
    RerunOnboarding,
    RefreshWorktrees,
}

#[derive(Debug, Clone)]
pub struct PaletteCommand {
    pub id: String,
    pub category: &'static str,
    pub title: String,
    pub subtitle: Option<String>,
    pub shortcut: Option<&'static str>,
    pub action: PaletteAction,
}

#[derive(Debug, Clone)]
pub enum CommandPaletteEvent {
    Execute(PaletteAction),
    Closed,
}

pub struct CommandPalette {
    theme: Theme,
    focus_handle: FocusHandle,
    query_input: Entity<TextInput>,
    commands: Vec<PaletteCommand>,
    filtered_indices: Vec<usize>,
    selected_pos: usize,
}

impl EventEmitter<CommandPaletteEvent> for CommandPalette {}

impl CommandPalette {
    pub fn new(commands: Vec<PaletteCommand>, theme: Theme, cx: &mut Context<Self>) -> Self {
        let query_input = cx.new(|cx| {
            TextInput::new(
                "Type a command or jump to an agent worktree…",
                theme,
                cx,
            )
        });

        cx.subscribe(&query_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Change(query) => {
                this.refilter(query);
                cx.notify();
            }
            TextInputEvent::Submit(_) => {
                this.confirm_selected(cx);
            }
        })
        .detach();

        let filtered_indices: Vec<usize> = (0..commands.len()).collect();

        Self {
            theme,
            focus_handle: cx.focus_handle(),
            query_input,
            commands,
            filtered_indices,
            selected_pos: 0,
        }
    }

    pub fn initial_focus_handle(&self, cx: &App) -> FocusHandle {
        self.query_input.focus_handle(cx)
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        self.query_input.update(cx, |input, cx| input.set_theme(theme, cx));
        cx.notify();
    }

    fn refilter(&mut self, query: &str) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            self.filtered_indices = (0..self.commands.len()).collect();
            self.selected_pos = 0;
            return;
        }

        let mut scored: Vec<(usize, i32)> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(idx, cmd)| {
                let haystack = match &cmd.subtitle {
                    Some(sub) => format!("{} {} {}", cmd.title, cmd.category, sub),
                    None => format!("{} {}", cmd.title, cmd.category),
                };
                fuzzy_score(trimmed, &haystack).map(|score| (idx, score))
            })
            .collect();

        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.filtered_indices = scored.into_iter().map(|(idx, _)| idx).collect();
        self.selected_pos = 0;
    }

    fn move_up(&mut self, _: &PaletteUp, _window: &mut Window, cx: &mut Context<Self>) {
        if self.filtered_indices.is_empty() {
            return;
        }
        if self.selected_pos == 0 {
            self.selected_pos = self.filtered_indices.len() - 1;
        } else {
            self.selected_pos -= 1;
        }
        cx.notify();
    }

    fn move_down(&mut self, _: &PaletteDown, _window: &mut Window, cx: &mut Context<Self>) {
        if self.filtered_indices.is_empty() {
            return;
        }
        self.selected_pos = (self.selected_pos + 1) % self.filtered_indices.len();
        cx.notify();
    }

    fn on_confirm(&mut self, _: &PaletteConfirm, _window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_selected(cx);
    }

    fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(&cmd_idx) = self.filtered_indices.get(self.selected_pos)
            && let Some(cmd) = self.commands.get(cmd_idx)
        {
            cx.emit(CommandPaletteEvent::Execute(cmd.action.clone()));
        }
    }

    fn execute_at(&mut self, filtered_pos: usize, cx: &mut Context<Self>) {
        if let Some(&cmd_idx) = self.filtered_indices.get(filtered_pos)
            && let Some(cmd) = self.commands.get(cmd_idx)
        {
            cx.emit(CommandPaletteEvent::Execute(cmd.action.clone()));
        }
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selected_pos = self.selected_pos;
        let view_backdrop = cx.entity();

        div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(88.0))
            .bg(theme.scrim)
            .key_context("OrchestratorCommandPalette")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::on_confirm))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                view_backdrop.update(cx, |_, cx| cx.emit(CommandPaletteEvent::Closed));
            })
            .child(
                div()
                    .id("command-palette-card")
                    .flex()
                    .flex_col()
                    .w(px(580.0))
                    .max_h(px(460.0))
                    .bg(theme.bg_app)
                    .border_1()
                    .border_color(theme.border_default)
                    .rounded_lg()
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        // Search input bar
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.0))
                            .p(px(12.0))
                            .bg(theme.bg_sidebar)
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(self.query_input.clone())
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded_sm()
                                    .bg(theme.bg_elevated)
                                    .border_1()
                                    .border_color(theme.border_default)
                                    .text_size(px(10.0))
                                    .text_color(theme.text_muted)
                                    .child("ESC"),
                            ),
                    )
                    .child(
                        // Filtered command list
                        div()
                            .id("command-palette-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(if self.filtered_indices.is_empty() {
                                div()
                                    .py(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_muted)
                                    .child("No matching commands.")
                                    .into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .children(self.filtered_indices.iter().enumerate().map(
                                        |(pos, &cmd_idx)| {
                                            let cmd = &self.commands[cmd_idx];
                                            let is_selected = pos == selected_pos;
                                            let view_click = cx.entity();

                                            div()
                                                .id(SharedString::from(format!(
                                                    "palette-item-{}",
                                                    cmd.id
                                                )))
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(10.0))
                                                .px(px(10.0))
                                                .py(px(8.0))
                                                .rounded_md()
                                                .cursor_pointer()
                                                .bg(if is_selected {
                                                    theme.bg_active
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .border_1()
                                                .border_color(if is_selected {
                                                    theme.accent
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .hover(move |s| {
                                                    if is_selected {
                                                        s
                                                    } else {
                                                        s.bg(theme.bg_hover)
                                                    }
                                                })
                                                .on_click(move |_, _, cx| {
                                                    view_click.update(cx, |this, cx| {
                                                        this.execute_at(pos, cx);
                                                    });
                                                })
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .min_w_0()
                                                        .child(tag(
                                                            cmd.category,
                                                            theme.bg_elevated,
                                                            theme.text_muted,
                                                            theme.border_subtle,
                                                        ))
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .flex_col()
                                                                .gap(px(1.0))
                                                                .min_w_0()
                                                                .child(
                                                                    div()
                                                                        .text_size(px(13.0))
                                                                        .text_color(
                                                                            theme.text_primary,
                                                                        )
                                                                        .child(cmd.title.clone()),
                                                                )
                                                                .when_some(
                                                                    cmd.subtitle.clone(),
                                                                    |el, sub| {
                                                                        el.child(
                                                                            div()
                                                                                .text_size(px(11.0))
                                                                                .text_color(
                                                                                    theme.text_muted,
                                                                                )
                                                                                .child(sub),
                                                                        )
                                                                    },
                                                                ),
                                                        ),
                                                )
                                                .when_some(cmd.shortcut, |el, shortcut| {
                                                    el.child(
                                                        div()
                                                            .flex_none()
                                                            .px(px(6.0))
                                                            .py(px(2.0))
                                                            .rounded_sm()
                                                            .bg(theme.bg_panel)
                                                            .border_1()
                                                            .border_color(theme.border_subtle)
                                                            .text_size(px(10.0))
                                                            .text_color(theme.text_muted)
                                                            .child(shortcut),
                                                    )
                                                })
                                        },
                                    ))
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .py(px(6.0))
                            .bg(theme.bg_sidebar)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child("↑↓ Navigate  •  ↵ Run  •  Esc Close")
                            .child(format!("{} command(s)", self.filtered_indices.len())),
                    ),
            )
    }
}

/// Lightweight fuzzy matcher returning higher scores for prefix, word-boundary,
/// and contiguous matches, or `None` if not all query characters match in order.
pub fn fuzzy_score(query: &str, haystack: &str) -> Option<i32> {
    let q_chars: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if q_chars.is_empty() {
        return Some(0);
    }

    let h_chars: Vec<char> = haystack.chars().map(|c| c.to_ascii_lowercase()).collect();

    // Strong boost for exact contiguous substring matches.
    let q_str: String = q_chars.iter().collect();
    let h_str: String = h_chars.iter().collect();
    if let Some(pos) = h_str.find(&q_str) {
        let prefix_bonus = if pos == 0 { 120 } else { 60 };
        return Some(prefix_bonus + (q_chars.len() as i32 * 10) - (pos as i32));
    }

    // Subsequence match with word-boundary and consecutive-run bonuses.
    let mut score = 0i32;
    let mut q_idx = 0usize;
    let mut prev_match: Option<usize> = None;

    for (h_idx, &ch) in h_chars.iter().enumerate() {
        if q_idx < q_chars.len() && ch == q_chars[q_idx] {
            score += 10;
            if prev_match == Some(h_idx.saturating_sub(1)) {
                score += 12;
            }
            if h_idx == 0
                || matches!(
                    h_chars[h_idx - 1],
                    ' ' | '-' | '_' | '/' | ':' | '.' | '('
                )
            {
                score += 15;
            }
            prev_match = Some(h_idx);
            q_idx += 1;
        }
    }

    if q_idx == q_chars.len() {
        Some(score - (h_chars.len() as i32 / 8))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matcher_ranks_prefix_and_subsequence_matches() {
        let exact = fuzzy_score("diff", "Toggle Diff Review").unwrap();
        let fuzzy = fuzzy_score("tdr", "Toggle Diff Review").unwrap();
        assert!(exact > fuzzy);
        assert!(fuzzy_score("xyz", "Toggle Diff Review").is_none());

        let prefix = fuzzy_score("open", "Open Settings").unwrap();
        let mid = fuzzy_score("open", "Re-open Settings").unwrap();
        assert!(prefix > mid);
    }
}
