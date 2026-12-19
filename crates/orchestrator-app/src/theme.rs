use gpui::{Hsla, Pixels, SharedString, TextSystem, WindowAppearance, px, rgb, rgba};
use orchestrator_protocol::ThemeMode;
use std::sync::OnceLock;

static UI_FONT_FAMILY: OnceLock<SharedString> = OnceLock::new();
static MONO_FONT_FAMILY: OnceLock<SharedString> = OnceLock::new();

/// Resolves the closest installed fonts to Zed Editor's defaults once at app startup:
/// - UI font: `.SystemUIFont` on macOS (Zed's default `ui_font_family`), or Zed/IBM Plex Sans.
/// - Monospace font: Zed Plex Mono / Zed Mono / Lilex / IBM Plex Mono / SF Mono / Menlo.
pub fn init_fonts(text_system: &TextSystem) {
    let available = text_system.all_font_names();
    let has_font = |candidate: &str| available.iter().any(|name| name.eq_ignore_ascii_case(candidate));

    let ui_choice = if cfg!(target_os = "macos") {
        // Zed Editor's default `ui_font_family` on macOS is `.SystemUIFont` (SF Pro).
        ".SystemUIFont".to_string()
    } else {
        ["Zed Plex Sans", "Zed Sans", "IBM Plex Sans", "Inter"]
            .into_iter()
            .find(|name| has_font(name))
            .unwrap_or(".SystemUIFont")
            .to_string()
    };
    let _ = UI_FONT_FAMILY.set(SharedString::from(ui_choice));

    let mono_candidates = [
        "Zed Plex Mono",
        "Zed Mono",
        "Lilex",
        "IBM Plex Mono",
        "JetBrains Mono",
        "SF Mono",
        ".SF NS Mono",
        "Menlo",
        "Monaco",
    ];
    let mono_choice = mono_candidates
        .into_iter()
        .find(|name| has_font(name))
        .unwrap_or(if cfg!(target_os = "macos") {
            "Menlo"
        } else {
            "monospace"
        })
        .to_string();
    let _ = MONO_FONT_FAMILY.set(SharedString::from(mono_choice));
}

pub fn ui_font_family() -> SharedString {
    UI_FONT_FAMILY
        .get()
        .cloned()
        .unwrap_or_else(|| SharedString::from(".SystemUIFont"))
}

pub fn mono_font_family() -> SharedString {
    MONO_FONT_FAMILY.get().cloned().unwrap_or_else(|| {
        SharedString::from(if cfg!(target_os = "macos") {
            "Menlo"
        } else {
            "monospace"
        })
    })
}

/// Centralized design tokens modeled after Zed Editor's default One Dark & One Light themes.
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
    pub text_on_accent: Hsla,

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
    pub scrim: Hsla,
}

impl Theme {
    /// Resolve the active color palette from the user's [`ThemeMode`] and OS [`WindowAppearance`].
    pub fn resolve(mode: ThemeMode, appearance: WindowAppearance) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark(),
            ThemeMode::Light => Self::light(),
            ThemeMode::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            },
        }
    }

    /// Deep midnight dark palette matched to the Zed Tokyo Night aesthetic.
    pub fn dark() -> Self {
        Self {
            bg_app: rgb(0x1a1b25).into(),
            bg_sidebar: rgb(0x16161d).into(),
            bg_panel: rgb(0x16161d).into(),
            bg_elevated: rgb(0x1f202c).into(),
            bg_input: rgb(0x14151c).into(),
            bg_hover: rgb(0x232535).into(),
            bg_active: rgb(0x292d40).into(),
            bg_terminal: rgb(0x16161d).into(),

            border_subtle: rgb(0x222433).into(),
            border_default: rgb(0x2d2e3b).into(),
            border_focus: rgb(0x7aa2f7).into(),

            text_primary: rgb(0xc7cef6).into(),
            text_secondary: rgb(0xa9b1d6).into(),
            text_muted: rgb(0x787c99).into(),
            text_on_accent: rgb(0xffffff).into(),

            accent: rgb(0x5176d6).into(),
            accent_hover: rgb(0x6187e6).into(),
            accent_soft: rgba(0x7aa2f724).into(),

            status_idle: rgb(0x565f89).into(),
            status_running: rgb(0x9ece6a).into(),
            status_attention: rgb(0xe0af68).into(),
            status_error: rgb(0xf7768e).into(),

            diff_add_bg: rgba(0x9ece6a1c).into(),
            diff_add_text: rgb(0x9ece6a).into(),
            diff_del_bg: rgba(0xf7768e1c).into(),
            diff_del_text: rgb(0xf7768e).into(),

            selection: rgba(0x7aa2f738).into(),
            scrim: rgba(0x0b0c1299).into(),
        }
    }

    /// Crisp daylight light palette paired with Zed Tokyo Night (Tokyo Night Light / Day).
    pub fn light() -> Self {
        Self {
            bg_app: rgb(0xeef0f6).into(),
            bg_sidebar: rgb(0xe1e3ec).into(),
            bg_panel: rgb(0xe1e3ec).into(),
            bg_elevated: rgb(0xf7f8fc).into(),
            bg_input: rgb(0xffffff).into(),
            bg_hover: rgb(0xd6d9e6).into(),
            bg_active: rgb(0xcbd0e2).into(),
            bg_terminal: rgb(0xeef0f6).into(),

            border_subtle: rgb(0xcfd3e2).into(),
            border_default: rgb(0xbfc5d8).into(),
            border_focus: rgb(0x3760bf).into(),

            text_primary: rgb(0x2b314a).into(),
            text_secondary: rgb(0x545c7e).into(),
            text_muted: rgb(0x7982a9).into(),
            text_on_accent: rgb(0xffffff).into(),

            accent: rgb(0x3760bf).into(),
            accent_hover: rgb(0x2d52a8).into(),
            accent_soft: rgba(0x3760bf1f).into(),

            status_idle: rgb(0x7982a9).into(),
            status_running: rgb(0x3f7d3a).into(),
            status_attention: rgb(0x9c6f19).into(),
            status_error: rgb(0xc64343).into(),

            diff_add_bg: rgba(0x3f7d3a1c).into(),
            diff_add_text: rgb(0x2f682b).into(),
            diff_del_bg: rgba(0xc643431a).into(),
            diff_del_text: rgb(0xb43333).into(),

            selection: rgba(0x3760bf30).into(),
            scrim: rgba(0x16161d48).into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_resolve_respects_system_dark_and_light_modes() {
        let dark_bg = Theme::dark().bg_app;
        let light_bg = Theme::light().bg_app;
        assert_ne!(dark_bg, light_bg);
        assert_eq!(Theme::resolve(ThemeMode::System, WindowAppearance::Light).bg_app, light_bg);
        assert_eq!(
            Theme::resolve(ThemeMode::System, WindowAppearance::VibrantLight).bg_app,
            light_bg
        );
        assert_eq!(Theme::resolve(ThemeMode::System, WindowAppearance::Dark).bg_app, dark_bg);
        assert_eq!(
            Theme::resolve(ThemeMode::System, WindowAppearance::VibrantDark).bg_app,
            dark_bg
        );
        assert_eq!(Theme::resolve(ThemeMode::Dark, WindowAppearance::Light).bg_app, dark_bg);
        assert_eq!(Theme::resolve(ThemeMode::Light, WindowAppearance::Dark).bg_app, light_bg);
    }
}
