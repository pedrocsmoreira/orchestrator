use crate::theme::Theme;
use gpui::{Hsla, IntoElement, SharedString, div, prelude::*, px};
use orchestrator_protocol::{AgentStatus, PermissionMode};

pub fn tag(label: impl Into<SharedString>, bg: Hsla, text: Hsla, border: Hsla) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .px(px(6.0))
        .py(px(2.0))
        .rounded_sm()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.0))
        .text_color(text)
        .child(label.into())
}

pub fn status_badge(status: AgentStatus, theme: &Theme) -> impl IntoElement {
    let dot_color = match status {
        AgentStatus::Idle => theme.status_idle,
        AgentStatus::Running => theme.status_running,
        AgentStatus::AwaitingPermission => theme.status_attention,
        AgentStatus::Error => theme.status_error,
    };

    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded_full()
        .bg(theme.bg_elevated)
        .border_1()
        .border_color(theme.border_default)
        .text_size(px(11.0))
        .text_color(theme.text_secondary)
        .child(div().size(px(6.0)).rounded_full().bg(dot_color))
        .child(status.label())
}

pub fn mode_badge(mode: PermissionMode, theme: &Theme) -> impl IntoElement {
    let (bg, border, text) = match mode {
        PermissionMode::Plan => (
            theme.bg_elevated,
            theme.border_default,
            theme.text_secondary,
        ),
        PermissionMode::Edit => (theme.accent_soft, theme.accent, theme.text_primary),
        PermissionMode::Auto => (
            theme.diff_add_bg,
            theme.status_running,
            theme.diff_add_text,
        ),
    };

    tag(mode.label(), bg, text, border)
}
