use crate::theme::Theme;
use gpui::{
    App, Context, ElementId, IntoElement, SharedString, Window, div, prelude::*, px, svg,
};

struct TooltipView {
    text: SharedString,
    theme: Theme,
}

impl Render for TooltipView {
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

/// Square icon-only toolbar button with active state styling and hover tooltip.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    tooltip_text: impl Into<SharedString>,
    is_active: bool,
    theme: &Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme_copy = *theme;
    let tooltip_text: SharedString = tooltip_text.into();

    let (bg, hover_bg, border, icon_color) = if is_active {
        (
            theme.accent_soft,
            theme.accent_soft,
            theme.accent,
            theme.text_primary,
        )
    } else {
        (
            gpui::transparent_black(),
            theme.bg_hover,
            gpui::transparent_black(),
            theme.text_secondary,
        )
    };

    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded_md()
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.85))
        .tooltip(move |_window, cx| {
            let text = tooltip_text.clone();
            cx.new(move |_| TooltipView {
                text,
                theme: theme_copy,
            })
            .into()
        })
        .child(svg().path(icon_path).size(px(15.0)).text_color(icon_color))
        .on_click(move |_, window, cx| on_click(window, cx))
}
