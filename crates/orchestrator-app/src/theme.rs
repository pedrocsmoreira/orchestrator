use gpui::{Hsla, Pixels, px, rgb, rgba};

/// Centralized design tokens for the raw GPUI interface.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub bg_app: Hsla,
    pub bg_sidebar: Hsla,
    pub bg_panel: Hsla,
    pub bg_elevated: Hsla,
    pub bg_input: Hsla,
    pub bg_hover: Hsla,
    pub bg_active: Hsla,
    pub bg_terminal: Hsla,

    pub border_subtle: Hsla,
    pub border_default: Hsla,
    pub border_focus: Hsla,

    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,

    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_soft: Hsla,

    pub status_idle: Hsla,
    pub status_running: Hsla,
    pub status_attention: Hsla,
    pub status_error: Hsla,

    pub diff_add_bg: Hsla,
    pub diff_add_text: Hsla,
    pub diff_del_bg: Hsla,
    pub diff_del_text: Hsla,

    pub selection: Hsla,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            bg_app: rgb(0x111318).into(),
            bg_sidebar: rgb(0x151820).into(),
            bg_panel: rgb(0x161922).into(),
            bg_elevated: rgb(0x1d212c).into(),
            bg_input: rgb(0x0d0f14).into(),
            bg_hover: rgb(0x222734).into(),
            bg_active: rgb(0x283042).into(),
            bg_terminal: rgb(0x0c0e12).into(),

            border_subtle: rgb(0x202430).into(),
            border_default: rgb(0x2a3040).into(),
            border_focus: rgb(0x528bff).into(),

            text_primary: rgb(0xe6eaf2).into(),
            text_secondary: rgb(0xa3adc2).into(),
            text_muted: rgb(0x6b7489).into(),

            accent: rgb(0x3b82f6).into(),
            accent_hover: rgb(0x2563eb).into(),
            accent_soft: rgba(0x3b82f626).into(),

            status_idle: rgb(0x6b7489).into(),
            status_running: rgb(0x22c55e).into(),
            status_attention: rgb(0xf59e0b).into(),
            status_error: rgb(0xef4444).into(),

            diff_add_bg: rgba(0x22c55e1c).into(),
            diff_add_text: rgb(0x86efac).into(),
            diff_del_bg: rgba(0xef44441c).into(),
            diff_del_text: rgb(0xfca5a5).into(),

            selection: rgba(0x3b82f644).into(),
        }
    }
}

pub const HEADER_HEIGHT: Pixels = px(40.0);
pub const SIDEBAR_DEFAULT_WIDTH: Pixels = px(250.0);
pub const SIDEBAR_MIN_WIDTH: Pixels = px(180.0);
pub const SIDEBAR_MAX_WIDTH: Pixels = px(420.0);

pub const DIFF_DEFAULT_WIDTH: Pixels = px(380.0);
pub const DIFF_MIN_WIDTH: Pixels = px(260.0);
pub const DIFF_MAX_WIDTH: Pixels = px(720.0);

pub const TERMINAL_DEFAULT_HEIGHT: Pixels = px(210.0);
pub const TERMINAL_MIN_HEIGHT: Pixels = px(120.0);
pub const TERMINAL_MAX_HEIGHT: Pixels = px(520.0);
