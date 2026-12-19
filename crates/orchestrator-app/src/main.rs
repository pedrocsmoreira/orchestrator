mod boot_splash;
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

use crate::boot_splash::BootSplashView;
use crate::command_palette::bind_command_palette_keys;
use crate::icons::Icons;
use crate::shell::{OrchestratorShell, Quit, bind_shell_keys};
use crate::terminal_view::bind_terminal_keys;
use crate::theme::init_fonts;
use crate::ui::{bind_text_area_keys, bind_text_input_keys};
use gpui::{
    AnyWindowHandle, App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;
use orchestrator_host::LocalHost;
use std::sync::Arc;

fn open_main_window(
    host: Arc<LocalHost>,
    open_updates_tab: bool,
    splash_to_close: Option<AnyWindowHandle>,
    cx: &mut App,
) {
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
        cx.new(|cx| OrchestratorShell::new(host, projects, sessions, open_updates_tab, window, cx))
    });

    cx.spawn(async move |cx| {
        if let Ok(window) = opening.await {
            let _ = cx.update(|cx| {
                let _ = window.update(cx, |shell, window, cx| {
                    let focus = shell.composer_focus_handle(cx);
                    window.focus(&focus, cx);
                });
                if let Some(splash) = splash_to_close {
                    let _ = splash.update(cx, |_, window, _| {
                        window.remove_window();
                    });
                }
                cx.activate(true);
            });
        }
    })
    .detach();
}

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
        let needs_onboarding = !host.config_snapshot().onboarding_completed;

        if needs_onboarding {
            open_main_window(host, false, None, cx);
            return;
        }

        // Boot into a compact, non-closable, chromeless update splash window first.
        // Once update checks/staging complete, open the full workspace window and close the splash.
        let splash_bounds = Bounds::centered(None, size(px(400.0), px(270.0)), cx);
        let splash_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(splash_bounds)),
            titlebar: None,
            is_resizable: false,
            is_minimizable: false,
            is_movable: true,
            ..Default::default()
        };

        let host_for_splash = host.clone();
        let opening_splash = cx.open_window(splash_options, move |window, cx| {
            let splash_handle = window.window_handle();
            let host_for_main = host_for_splash.clone();
            cx.new(|cx| {
                BootSplashView::new(
                    host_for_splash,
                    window,
                    move |outcome, cx| {
                        open_main_window(
                            host_for_main,
                            outcome.open_updates_tab,
                            Some(splash_handle),
                            cx,
                        );
                    },
                    cx,
                )
            })
        });

        cx.spawn(async move |cx| {
            if opening_splash.await.is_ok() {
                let _ = cx.update(|cx| {
                    cx.activate(true);
                });
            }
        })
        .detach();
    });
}
