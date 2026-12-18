use anyhow::Result;
use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

pub const ICON_MENU: &str = "icons/menu.svg";
pub const ICON_CODE: &str = "icons/code.svg";
pub const ICON_EXTERNAL_TERMINAL: &str = "icons/external-terminal.svg";
pub const ICON_DIFF: &str = "icons/diff.svg";
pub const ICON_TERMINAL_PANEL: &str = "icons/terminal-panel.svg";
pub const ICON_SETTINGS: &str = "icons/settings.svg";
pub const ICON_UPDATE: &str = "icons/update.svg";
pub const ICON_CHEVRON_DOWN: &str = "icons/chevron-down.svg";
pub const ICON_SEND: &str = "icons/send.svg";
pub const ICON_STOP: &str = "icons/stop.svg";
pub const ICON_MODE_PLAN: &str = "icons/mode-plan.svg";
pub const ICON_MODE_EDIT: &str = "icons/mode-edit.svg";
pub const ICON_MODE_AUTO: &str = "icons/mode-auto.svg";

const MENU_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="4" x2="20" y1="6" y2="6"/><line x1="4" x2="20" y1="12" y2="12"/><line x1="4" x2="20" y1="18" y2="18"/></svg>"##;

const CODE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/></svg>"##;

const EXTERNAL_TERMINAL_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="m7 15 3-3-3-3"/><path d="M13 15h4"/></svg>"##;

const DIFF_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M12 3v18"/><path d="M7 9h2"/><path d="M8 8v2"/><path d="M15 15h2"/></svg>"##;

const TERMINAL_PANEL_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M3 15h18"/></svg>"##;

const SETTINGS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.01a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##;

const UPDATE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8v8"/><path d="m8 12 4 4 4-4"/></svg>"##;

const CHEVRON_DOWN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"##;

const SEND_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5"/><path d="m5 12 7-7 7 7"/></svg>"##;

const STOP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="#000000" stroke="#000000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/></svg>"##;

const MODE_PLAN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="6" height="6" rx="1"/><path d="m3 17 2 2 4-4"/><path d="M13 7h8"/><path d="M13 17h8"/></svg>"##;

const MODE_EDIT_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 3a2.83 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z"/><path d="m15 5 4 4"/></svg>"##;

const MODE_AUTO_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>"##;

/// Zero-IO embedded SVG icon provider for GPUI's `AssetSource`.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let bytes = match path {
            ICON_MENU => Some(MENU_SVG),
            ICON_CODE => Some(CODE_SVG),
            ICON_EXTERNAL_TERMINAL => Some(EXTERNAL_TERMINAL_SVG),
            ICON_DIFF => Some(DIFF_SVG),
            ICON_TERMINAL_PANEL => Some(TERMINAL_PANEL_SVG),
            ICON_SETTINGS => Some(SETTINGS_SVG),
            ICON_UPDATE => Some(UPDATE_SVG),
            ICON_CHEVRON_DOWN => Some(CHEVRON_DOWN_SVG),
            ICON_SEND => Some(SEND_SVG),
            ICON_STOP => Some(STOP_SVG),
            ICON_MODE_PLAN => Some(MODE_PLAN_SVG),
            ICON_MODE_EDIT => Some(MODE_EDIT_SVG),
            ICON_MODE_AUTO => Some(MODE_AUTO_SVG),
            _ => None,
        };
        Ok(bytes.map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![
            ICON_MENU.into(),
            ICON_CODE.into(),
            ICON_EXTERNAL_TERMINAL.into(),
            ICON_DIFF.into(),
            ICON_TERMINAL_PANEL.into(),
            ICON_SETTINGS.into(),
            ICON_UPDATE.into(),
            ICON_CHEVRON_DOWN.into(),
            ICON_SEND.into(),
            ICON_STOP.into(),
            ICON_MODE_PLAN.into(),
            ICON_MODE_EDIT.into(),
            ICON_MODE_AUTO.into(),
        ])
    }
}
