use crate::icons::ICON_UPDATE;
use crate::theme::{Theme, ui_font_family};
use crate::ui::{ButtonSize, ButtonVariant, button};
use gpui::{
    Animation, AnimationExt, App, Context, FocusHandle, Focusable, IntoElement, Window,
    WindowAppearance, div, prelude::*, px, svg,
};
use orchestrator_host::LocalHost;
use orchestrator_protocol::{UpdateStatus, display_version};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default)]
pub struct BootSplashOutcome {
    pub open_updates_tab: bool,
}

type FinishCallback = Box<dyn FnOnce(BootSplashOutcome, &mut App)>;

/// Compact, chromeless boot splash window that runs the startup update check
/// before opening the main Orchestrator workspace window.
pub struct BootSplashView {
    host: Arc<LocalHost>,
    window_appearance: WindowAppearance,
    theme: Theme,
    focus_handle: FocusHandle,
    update_status: UpdateStatus,
    auto_download_on_available: bool,
    boot_auto_restart_pending: bool,
    on_finish: Option<FinishCallback>,
}

impl BootSplashView {
    pub fn new(
        host: Arc<LocalHost>,
        window: &mut Window,
        on_finish: impl FnOnce(BootSplashOutcome, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = host.config_snapshot();
        let window_appearance = window.appearance();
        let theme = Theme::resolve(config.theme, window_appearance);
        let auto_update = config.updates.auto_update;
        let initial_status = host.update_status_snapshot();

        // Prevent accidental manual closing of the splash window while it boots.
        window.on_window_should_close(cx, |_, _| false);

        // React live to macOS Light/Dark mode transitions.
        cx.observe_window_appearance(window, |this, window, cx| {
            this.window_appearance = window.appearance();
            let cfg = this.host.config_snapshot();
            this.theme = Theme::resolve(cfg.theme, this.window_appearance);
            cx.notify();
        })
        .detach();

        // Subscribe to live update status transitions.
        let update_rx = host.subscribe_update_status();
        cx.spawn(async move |this, cx| {
            while let Ok(status) = update_rx.recv().await {
                let keep_going = cx.update(|cx| {
                    this.update(cx, |splash, cx| {
                        splash.handle_update_status(status, cx);
                    })
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Kick off the startup update check.
        let _ = host.check_for_updates_async(false);

        // Safety timeout: never trap the user on the splash if the network hangs.
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(4))
                .await;
            let _ = cx.update(|cx| {
                this.update(cx, |splash, cx| {
                    if matches!(
                        splash.update_status,
                        UpdateStatus::Idle | UpdateStatus::Checking
                    ) {
                        splash.finish(BootSplashOutcome::default(), cx);
                    }
                })
            });
        })
        .detach();

        Self {
            host,
            window_appearance,
            theme,
            focus_handle: cx.focus_handle(),
            update_status: initial_status,
            auto_download_on_available: auto_update,
            boot_auto_restart_pending: auto_update,
            on_finish: Some(Box::new(on_finish)),
        }
    }

    fn finish(&mut self, outcome: BootSplashOutcome, cx: &mut Context<Self>) {
        self.boot_auto_restart_pending = false;
        if let Some(cb) = self.on_finish.take() {
            cb(outcome, cx);
        }
    }

    fn perform_restart_to_update(&mut self, cx: &mut Context<Self>) {
        match self.host.apply_staged_update_sync() {
            Ok(()) => {
                cx.quit();
            }
            Err(_) => {
                self.finish(
                    BootSplashOutcome {
                        open_updates_tab: true,
                    },
                    cx,
                );
            }
        }
    }

    fn handle_update_status(&mut self, status: UpdateStatus, cx: &mut Context<Self>) {
        self.update_status = status.clone();

        match status {
            UpdateStatus::Available { update } => {
                let config = self.host.config_snapshot();
                if self.auto_download_on_available && config.updates.auto_update {
                    self.auto_download_on_available = false;
                    let _ = self.host.download_update_async(update);
                }
            }
            UpdateStatus::ReadyToRestart { .. } => {
                let should_boot_restart = self.boot_auto_restart_pending
                    && !self.host.has_active_agents()
                    && self.host.update_install_target().can_self_replace();
                self.boot_auto_restart_pending = false;

                if should_boot_restart {
                    self.perform_restart_to_update(cx);
                    return;
                }
            }
            UpdateStatus::UpToDate { .. } => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(450))
                        .await;
                    let _ = cx.update(|cx| {
                        this.update(cx, |splash, cx| {
                            if matches!(splash.update_status, UpdateStatus::UpToDate { .. }) {
                                splash.finish(BootSplashOutcome::default(), cx);
                            }
                        })
                    });
                })
                .detach();
            }
            UpdateStatus::Error { .. } => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(900))
                        .await;
                    let _ = cx.update(|cx| {
                        this.update(cx, |splash, cx| {
                            if matches!(splash.update_status, UpdateStatus::Error { .. }) {
                                splash.finish(BootSplashOutcome::default(), cx);
                            }
                        })
                    });
                })
                .detach();
            }
            UpdateStatus::Idle | UpdateStatus::FallbackRequired { .. } => {
                self.auto_download_on_available = false;
                self.boot_auto_restart_pending = false;
            }
            UpdateStatus::Checking
            | UpdateStatus::Downloading { .. }
            | UpdateStatus::Verifying { .. } => {}
        }

        cx.notify();
    }

    fn render_loading_dots(theme: Theme) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children((0..3usize).map(|idx| {
                let phase = idx as f32 / 3.0;
                div()
                    .id(("boot-splash-dot", idx))
                    .size(px(5.0))
                    .rounded_full()
                    .bg(theme.accent)
                    .with_animation(
                        ("boot-splash-dot-anim", idx),
                        Animation::new(Duration::from_millis(960)).repeat(),
                        move |el, delta| {
                            let shifted = (delta + 1.0 - phase) % 1.0;
                            let wave = (shifted * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                            el.opacity(0.25 + 0.75 * wave)
                        },
                    )
            }))
    }
}

impl Focusable for BootSplashView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for BootSplashView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let view = cx.entity();
        let is_dev_build = self.host.update_install_target().is_dev_build();
        let is_busy = matches!(
            self.update_status,
            UpdateStatus::Idle
                | UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Verifying { .. }
        );

        let icon_badge = div()
            .id("boot-update-icon-badge")
            .flex()
            .items_center()
            .justify_center()
            .size(px(46.0))
            .rounded_xl()
            .bg(theme.accent_soft)
            .border_1()
            .border_color(theme.accent)
            .child(
                svg()
                    .path(ICON_UPDATE)
                    .size(px(22.0))
                    .text_color(theme.accent),
            );

        let icon_el = if is_busy {
            icon_badge
                .with_animation(
                    "boot-update-icon-pulse",
                    Animation::new(Duration::from_millis(1400)).repeat(),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                        el.opacity(0.6 + 0.4 * wave)
                    },
                )
                .into_any_element()
        } else {
            icon_badge.into_any_element()
        };

        let status_body: gpui::AnyElement = match &self.update_status {
            UpdateStatus::Idle | UpdateStatus::Checking => {
                let view_skip = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(Self::render_loading_dots(theme))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_secondary)
                                    .child("Checking for updates…"),
                            ),
                    )
                    .child(button(
                        "boot-update-skip-btn",
                        "Skip",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_skip.update(cx, |this, cx| {
                                this.finish(BootSplashOutcome::default(), cx);
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::UpToDate { current_version } => div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    div()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(theme.status_running),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.diff_add_text)
                        .child(format!("You're up to date (v{current_version})")),
                )
                .into_any_element(),

            UpdateStatus::Error { .. } => {
                let view_continue = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_muted)
                            .child("Couldn't check for updates — continuing…"),
                    )
                    .child(button(
                        "boot-update-err-continue-btn",
                        "Continue",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_continue.update(cx, |this, cx| {
                                this.finish(BootSplashOutcome::default(), cx);
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::Available { update } => {
                let version = update.version.clone();
                let update_for_dl = update.clone();
                let view_dl = view.clone();
                let view_notes = view.clone();
                let view_later = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(theme.text_primary)
                                    .child(format!("Update v{version} Available")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_muted)
                                    .child("A signed release is ready to download and install."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .child(button(
                                "boot-update-now-btn",
                                "Update Now",
                                ButtonVariant::Primary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_dl.update(cx, |this, cx| {
                                        this.boot_auto_restart_pending = true;
                                        let _ = this
                                            .host
                                            .download_update_async(update_for_dl.clone());
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(button(
                                "boot-update-notes-btn",
                                "View Notes",
                                ButtonVariant::Secondary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_notes.update(cx, |this, cx| {
                                        this.finish(
                                            BootSplashOutcome {
                                                open_updates_tab: true,
                                            },
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .child(button(
                                "boot-update-later-btn",
                                "Later",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_later.update(cx, |this, cx| {
                                        this.finish(BootSplashOutcome::default(), cx);
                                    });
                                },
                            )),
                    )
                    .into_any_element()
            }

            UpdateStatus::Downloading {
                update,
                total_bytes,
                ..
            } => {
                let pct = self.update_status.download_percent().unwrap_or(0);
                let has_total = total_bytes.is_some_and(|t| t > 0);
                let fraction = if has_total {
                    (pct as f32 / 100.0).clamp(0.03, 1.0)
                } else {
                    0.35
                };
                let label = if has_total {
                    format!("Downloading v{}… {pct}%", update.version)
                } else {
                    format!("Downloading v{}…", update.version)
                };
                let view_bg = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .w_full()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_primary)
                            .child(label),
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
                                    .w(gpui::relative(fraction))
                                    .rounded_full()
                                    .bg(theme.accent),
                            ),
                    )
                    .child(button(
                        "boot-update-bg-btn",
                        "Continue in Background",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_bg.update(cx, |this, cx| {
                                this.finish(BootSplashOutcome::default(), cx);
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::Verifying { update } => {
                let view_bg = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(Self::render_loading_dots(theme))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.text_secondary)
                                    .child(format!("Verifying v{} signature…", update.version)),
                            ),
                    )
                    .child(button(
                        "boot-update-verify-bg-btn",
                        "Continue in Background",
                        ButtonVariant::Ghost,
                        ButtonSize::Sm,
                        &theme,
                        move |_, cx| {
                            view_bg.update(cx, |this, cx| {
                                this.finish(BootSplashOutcome::default(), cx);
                            });
                        },
                    ))
                    .into_any_element()
            }

            UpdateStatus::ReadyToRestart { update, .. } => {
                let version = update.version.clone();
                if is_dev_build {
                    let view_cont = view.clone();
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.diff_add_text)
                                .child(format!("Update v{version} Verified & Staged")),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child("Dev build detected — in-place replacement is disabled."),
                        )
                        .child(button(
                            "boot-update-dev-continue-btn",
                            "Continue",
                            ButtonVariant::Secondary,
                            ButtonSize::Sm,
                            &theme,
                            move |_, cx| {
                                view_cont.update(cx, |this, cx| {
                                    this.finish(BootSplashOutcome::default(), cx);
                                });
                            },
                        ))
                        .into_any_element()
                } else {
                    let view_restart = view.clone();
                    let view_later = view.clone();
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(theme.diff_add_text)
                                .child(if self.boot_auto_restart_pending {
                                    format!("Installing v{version} & restarting…")
                                } else {
                                    format!("Update v{version} is ready to install")
                                }),
                        )
                        .when(!self.boot_auto_restart_pending, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(button(
                                        "boot-update-restart-btn",
                                        "Restart to Update",
                                        ButtonVariant::Primary,
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_restart.update(cx, |this, cx| {
                                                this.perform_restart_to_update(cx);
                                            });
                                        },
                                    ))
                                    .child(button(
                                        "boot-update-ready-later-btn",
                                        "Later",
                                        ButtonVariant::Ghost,
                                        ButtonSize::Sm,
                                        &theme,
                                        move |_, cx| {
                                            view_later.update(cx, |this, cx| {
                                                this.finish(BootSplashOutcome::default(), cx);
                                            });
                                        },
                                    )),
                            )
                        })
                        .into_any_element()
                }
            }

            UpdateStatus::FallbackRequired {
                update,
                fallback_url,
                ..
            } => {
                let url = fallback_url.clone();
                let view_dmg = view.clone();
                let view_cont = view.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.status_attention)
                            .child(format!("Manual install required for v{}", update.version)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(button(
                                "boot-update-dmg-btn",
                                "Download DMG",
                                ButtonVariant::Primary,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_dmg.update(cx, |this, cx| {
                                        let _ = this.host.open_fallback_download_sync(&url);
                                        this.finish(BootSplashOutcome::default(), cx);
                                    });
                                },
                            ))
                            .child(button(
                                "boot-update-fallback-later-btn",
                                "Continue",
                                ButtonVariant::Ghost,
                                ButtonSize::Sm,
                                &theme,
                                move |_, cx| {
                                    view_cont.update(cx, |this, cx| {
                                        this.finish(BootSplashOutcome::default(), cx);
                                    });
                                },
                            )),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("boot-update-splash")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.0))
            .size_full()
            .px(px(28.0))
            .py(px(24.0))
            .font_family(ui_font_family())
            .bg(theme.bg_panel)
            .border_1()
            .border_color(theme.border_default)
            .text_color(theme.text_primary)
            .track_focus(&self.focus_handle)
            .child(icon_el)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .text_color(theme.text_primary)
                            .child("Orchestrator"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child(display_version()),
                    ),
            )
            .child(status_body)
    }
}
