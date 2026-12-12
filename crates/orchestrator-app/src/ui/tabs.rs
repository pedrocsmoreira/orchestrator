use crate::theme::Theme;
use gpui::{App, ElementId, IntoElement, SharedString, Window, div, prelude::*, px};

pub struct TabOption<T> {
    pub id: ElementId,
    pub label: SharedString,
    pub value: T,
}

pub fn tab_bar<T: Copy + PartialEq + 'static>(
    options: Vec<TabOption<T>>,
    active: T,
    theme: &Theme,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = std::rc::Rc::new(on_select);
    let bg_active = theme.bg_active;
    let bg_hover = theme.bg_hover;
    let text_primary = theme.text_primary;
    let text_muted = theme.text_muted;
    let border_default = theme.border_default;

    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .children(options.into_iter().map(move |opt| {
            let is_active = opt.value == active;
            let on_select = on_select.clone();
            let value = opt.value;

            div()
                .id(opt.id)
                .flex()
                .items_center()
                .px(px(8.0))
                .py(px(4.0))
                .rounded_sm()
                .text_size(px(12.0))
                .cursor_pointer()
                .bg(if is_active {
                    bg_active
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if is_active {
                    border_default
                } else {
                    gpui::transparent_black()
                })
                .text_color(if is_active { text_primary } else { text_muted })
                .hover(move |style| {
                    if is_active {
                        style
                    } else {
                        style.bg(bg_hover).text_color(text_primary)
                    }
                })
                .child(opt.label)
                .on_click(move |_, window, cx| on_select(value, window, cx))
        }))
}
