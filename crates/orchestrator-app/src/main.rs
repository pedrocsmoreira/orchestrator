mod command_palette;
mod icons;
mod launchers;
mod modals;
mod notifications;
mod onboarding;
mod settings;
mod shell;
mod terminal_view;
mod theme;
mod ui;

use crate::command_palette::bind_command_palette_keys;
use crate::icons::Icons;
use crate::shell::{OrchestratorShell, Quit, bind_shell_keys};
use crate::terminal_view::bind_terminal_keys;
use crate::theme::init_fonts;
use crate::ui::{bind_text_area_keys, bind_text_input_keys};
use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use gpui_platform::application;
use orchestrator_host::LocalHost;
use std::sync::Arc;

fn main() {
    application().with_assets(Icons).run(|cx: &mut App| {
        init_fonts(cx.text_system());
        bind_shell_keys(cx);
        bind_text_input_keys(cx);
        bind_text_area_keys(cx);
        bind_terminal_keys(cx);
        bind_command_palette_keys(cx);

        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let host = Arc::new(LocalHost::new());
        let projects = host.projects_snapshot();
        let sessions = host.sessions_snapshot();

        let bounds = Bounds::centered(None, size(px(1360.0), px(840.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Orchestrator".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.0), px(12.0))),
            }),
            ..Default::default()
        };

        let opening = cx.open_window(options, move |window, cx| {
            cx.new(|cx| OrchestratorShell::new(host, projects, sessions, window, cx))
        });

        cx.spawn(async move |cx| {
            if let Ok(window) = opening.await {
                let _ = cx.update(|cx| {
                    let _ = window.update(cx, |shell, window, cx| {
                        let composer_focus = shell.composer_focus_handle(cx);
                        window.focus(&composer_focus, cx);
                    });
                    cx.activate(true);
                });
            }
        })
        .detach();
    });
}
