use crate::theme::Theme;
use gpui::{App, ElementId, IntoElement, SharedString, Window, div, prelude::*, px};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Active,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    Sm,
    Md,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    size: ButtonSize,
    theme: &Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (bg, hover_bg, border, text_color) = match variant {
        ButtonVariant::Primary => (
            theme.accent,
            theme.accent_hover,
            theme.accent,
            theme.text_on_accent,
        ),
        ButtonVariant::Secondary => (
            theme.bg_elevated,
            theme.bg_hover,
            theme.border_default,
            theme.text_primary,
        ),
        ButtonVariant::Ghost => (
            gpui::transparent_black(),
            theme.bg_hover,
            gpui::transparent_black(),
            theme.text_secondary,
        ),
        ButtonVariant::Active => (
            theme.accent_soft,
            theme.accent_soft,
            theme.accent,
            theme.text_primary,
        ),
        ButtonVariant::Danger => (
            theme.diff_del_bg,
            theme.status_error.opacity(0.24),
            theme.status_error,
            theme.diff_del_text,
        ),
    };

    let (height, px_pad, text_size) = match size {
        ButtonSize::Sm => (px(24.0), px(8.0), px(12.0)),
        ButtonSize::Md => (px(30.0), px(12.0), px(13.0)),
    };

    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(height)
        .px(px_pad)
        .rounded_md()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(text_size)
        .text_color(text_color)
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .active(|style| style.opacity(0.85))
        .child(label.into())
        .on_click(move |_, window, cx| on_click(window, cx))
}
