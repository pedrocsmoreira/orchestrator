use crate::theme::{Theme, mono_font_family};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, Entity, FocusHandle,
    Focusable, Font, FontFeatures, FontStyle, FontWeight, GlobalElementId, Hsla, KeyBinding,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, ScrollDelta, ScrollEvent, ShapedLine, Style, TextAlign, TextRun,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, rgb, size,
};
use orchestrator_host::LocalHost;
use orchestrator_protocol::TerminalId;
use orchestrator_pty::{DEFAULT_BG, DEFAULT_FG, RgbColor, TerminalEmulator};
use std::sync::Arc;

actions!(orchestrator_terminal, [TerminalCopy, TerminalPaste]);

pub fn bind_terminal_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", TerminalCopy, Some("OrchestratorTerminal")),
        KeyBinding::new("cmd-v", TerminalPaste, Some("OrchestratorTerminal")),
    ]);
}

const TERM_FONT_SIZE: Pixels = px(12.5);
const TERM_LINE_HEIGHT: Pixels = px(17.5);

fn mono_font(bold: bool, italic: bool) -> Font {
    Font {
        family: mono_font_family(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight: if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        },
        style: if italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
    }
}

fn rgb_to_hsla(c: RgbColor) -> Hsla {
    rgb(c.to_u32()).into()
}

/// Interactive raw GPUI terminal emulator view bound to a single host PTY.
pub struct TerminalView {
    terminal_id: TerminalId,
    host: Arc<LocalHost>,
    emulator: TerminalEmulator,
    focus_handle: FocusHandle,
    theme: Theme,
    exited: Option<Option<i32>>,

    selection: Option<((usize, usize), (usize, usize))>,
    is_selecting: bool,
    last_bounds: Option<Bounds<Pixels>>,
    cell_width: Pixels,
    cell_height: Pixels,
}

impl TerminalView {
    pub fn new(
        terminal_id: TerminalId,
        host: Arc<LocalHost>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            terminal_id,
            host,
            emulator: TerminalEmulator::new(100, 24),
            focus_handle: cx.focus_handle(),
            theme,
            exited: None,
            selection: None,
            is_selecting: false,
            last_bounds: None,
            cell_width: px(7.6),
            cell_height: TERM_LINE_HEIGHT,
        }
    }

    pub fn feed_output(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.emulator.feed(bytes);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn mark_exited(&mut self, exit_code: Option<i32>, cx: &mut Context<Self>) {
        self.exited = Some(exit_code);
        cx.notify();
    }

    fn write_bytes(&mut self, data: &[u8], cx: &mut Context<Self>) {
        if self.exited.is_some() || data.is_empty() {
            return;
        }
        self.emulator.scroll_to_bottom();
        self.selection = None;
        let _ = self.host.write_terminal_sync(self.terminal_id, data);
        cx.notify();
    }

    fn resize_if_needed(&mut self, cols: u16, rows: u16) {
        let cols = cols.max(10);
        let rows = rows.max(4);
        if cols as usize != self.emulator.cols() || rows as usize != self.emulator.rows() {
            self.emulator.resize(cols, rows);
            let _ = self.host.resize_terminal_sync(self.terminal_id, cols, rows);
        }
    }

    fn cell_for_position(&self, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let bounds = self.last_bounds?;
        let rel_x = (f32::from(pos.x) - f32::from(bounds.left())).max(0.0);
        let rel_y = (f32::from(pos.y) - f32::from(bounds.top())).max(0.0);
        let cw = f32::from(self.cell_width).max(1.0);
        let ch = f32::from(self.cell_height).max(1.0);
        let col = ((rel_x / cw) as usize).min(self.emulator.cols().saturating_sub(1));
        let row = ((rel_y / ch) as usize).min(self.emulator.rows().saturating_sub(1));
        Some((row, col))
    }

    fn on_copy(&mut self, _: &TerminalCopy, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some((start, end)) = self.selection {
            let text = self.emulator.snapshot().extract_text(start, end);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn on_paste(&mut self, _: &TerminalPaste, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            if self.emulator.bracketed_paste_mode() {
                let mut payload = Vec::with_capacity(text.len() + 12);
                payload.extend_from_slice(b"\x1b[200~");
                payload.extend_from_slice(text.as_bytes());
                payload.extend_from_slice(b"\x1b[201~");
                self.write_bytes(&payload, cx);
            } else {
                self.write_bytes(text.as_bytes(), cx);
            }
        }
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;

        // Let macOS Command shortcuts (⌘B, ⌘J, ⌘C, ⌘V, ⌘Q, etc.) propagate normally.
        if ks.modifiers.platform {
            return;
        }

        let app_cursor = self.emulator.app_cursor_mode();
        let bytes = encode_keystroke(ks, app_cursor);
        if !bytes.is_empty() {
            cx.stop_propagation();
            self.write_bytes(&bytes, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        if let Some(cell) = self.cell_for_position(event.position) {
            self.is_selecting = true;
            self.selection = Some((cell, cell));
            cx.notify();
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting
            && let Some(cell) = self.cell_for_position(event.position)
        {
            if let Some((start, _)) = self.selection {
                self.selection = Some((start, cell));
                cx.notify();
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.is_selecting = false;
            if let Some((a, b)) = self.selection
                && a == b
            {
                self.selection = None;
            }
            cx.notify();
        }
    }

    fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta_lines = match event.delta {
            ScrollDelta::Lines(pt) => pt.y.round() as i32,
            ScrollDelta::Pixels(pt) => {
                let ch = f32::from(self.cell_height).max(1.0);
                (f32::from(pt.y) / ch).round() as i32
            }
        };
        if delta_lines != 0 {
            self.emulator.scroll_lines(delta_lines);
            cx.notify();
        }
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn encode_keystroke(ks: &gpui::Keystroke, app_cursor: bool) -> Vec<u8> {
    let key = ks.key.as_str();

    // Control + letter/symbol combinations (Ctrl+C, Ctrl+D, Ctrl+L, Ctrl+R, etc.)
    if ks.modifiers.control && !ks.modifiers.alt {
        if key.len() == 1 {
            let b = key.as_bytes()[0].to_ascii_lowercase();
            if b.is_ascii_lowercase() {
                return vec![b - b'a' + 1];
            }
            match b {
                b'[' => return vec![0x1b],
                b'\\' => return vec![0x1c],
                b']' => return vec![0x1d],
                b'^' | b'6' => return vec![0x1e],
                b'_' | b'-' => return vec![0x1f],
                b' ' | b'@' => return vec![0x00],
                _ => {}
            }
        } else if key == "space" {
            return vec![0x00];
        }
    }

    match key {
        "enter" => return vec![b'\r'],
        "backspace" => return vec![0x7f],
        "delete" => return b"\x1b[3~".to_vec(),
        "tab" => {
            return if ks.modifiers.shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            };
        }
        "escape" => return vec![0x1b],
        "up" => {
            return if app_cursor {
                b"\x1bOA".to_vec()
            } else {
                b"\x1b[A".to_vec()
            };
        }
        "down" => {
            return if app_cursor {
                b"\x1bOB".to_vec()
            } else {
                b"\x1b[B".to_vec()
            };
        }
        "right" => {
            return if app_cursor {
                b"\x1bOC".to_vec()
            } else {
                b"\x1b[C".to_vec()
            };
        }
        "left" => {
            return if app_cursor {
                b"\x1bOD".to_vec()
            } else {
                b"\x1b[D".to_vec()
            };
        }
        "home" => return b"\x1b[H".to_vec(),
        "end" => return b"\x1b[F".to_vec(),
        "pageup" => return b"\x1b[5~".to_vec(),
        "pagedown" => return b"\x1b[6~".to_vec(),
        "space" => return vec![b' '],
        _ => {}
    }

    if let Some(ch) = ks.key_char.as_deref()
        && !ch.is_empty()
    {
        return ch.as_bytes().to_vec();
    }

    Vec::new()
}

struct TerminalCanvas {
    view: Entity<TerminalView>,
}

struct TerminalPrepaint {
    bg_quads: Vec<PaintQuad>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PaintQuad>,
    cell_width: Pixels,
    cell_height: Pixels,
}

impl Element for TerminalCanvas {
    type RequestLayoutState = ();
    type PrepaintState = TerminalPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Measure monospace cell width accurately from the platform font system.
        let measure_run = TextRun {
            len: 1,
            font: mono_font(false, false),
            color: gpui::white(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let measured = window
            .text_system()
            .shape_line("M".into(), TERM_FONT_SIZE, &[measure_run], None);
        let cell_width = px(f32::from(measured.width).max(7.0));
        let cell_height = TERM_LINE_HEIGHT;

        let cols = (f32::from(bounds.size.width) / f32::from(cell_width))
            .floor()
            .max(10.0) as u16;
        let rows = (f32::from(bounds.size.height) / f32::from(cell_height))
            .floor()
            .max(4.0) as u16;

        let (snapshot, selection, is_focused, theme) = self.view.update(cx, |view, _| {
            view.resize_if_needed(cols, rows);
            let snap = view.emulator.snapshot();
            let focused = view.focus_handle.is_focused(window);
            (snap, view.selection, focused, view.theme)
        });

        let sel_norm = selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let is_selected = |row: usize, col: usize| -> bool {
            let Some((start, end)) = sel_norm else {
                return false;
            };
            (row, col) >= start && (row, col) <= end
        };

        let mut bg_quads = Vec::new();
        let mut lines = Vec::with_capacity(snapshot.rows);

        for (row_idx, row_cells) in snapshot.grid.iter().enumerate() {
            let y = bounds.top() + cell_height * row_idx as f32;

            // 1. Background & selection highlight quads
            let mut col = 0;
            while col < row_cells.len() {
                let selected = is_selected(row_idx, col);
                let cell_bg = row_cells[col].bg;
                let paint_bg = if selected {
                    Some(theme.selection)
                } else if cell_bg != DEFAULT_BG {
                    Some(rgb_to_hsla(cell_bg))
                } else {
                    None
                };

                if let Some(color) = paint_bg {
                    let start_col = col;
                    col += 1;
                    while col < row_cells.len() {
                        let next_sel = is_selected(row_idx, col);
                        let next_bg = if next_sel {
                            Some(theme.selection)
                        } else if row_cells[col].bg != DEFAULT_BG {
                            Some(rgb_to_hsla(row_cells[col].bg))
                        } else {
                            None
                        };
                        if next_bg == Some(color) {
                            col += 1;
                        } else {
                            break;
                        }
                    }
                    let x = bounds.left() + cell_width * start_col as f32;
                    let w = cell_width * (col - start_col) as f32;
                    bg_quads.push(fill(Bounds::new(point(x, y), size(w, cell_height)), color));
                } else {
                    col += 1;
                }
            }

            // 2. Build styled runs for the visible row text
            let mut row_text = String::with_capacity(row_cells.len());
            let mut runs: Vec<TextRun> = Vec::new();

            for cell in row_cells {
                if cell.wide_spacer {
                    continue;
                }
                let ch = if cell.ch == '\0' { ' ' } else { cell.ch };
                let ch_len = ch.len_utf8();
                row_text.push(ch);

                let color = if cell.fg == DEFAULT_FG {
                    theme.text_primary
                } else if cell.fg == DEFAULT_FG.dimmed() {
                    theme.text_muted
                } else {
                    rgb_to_hsla(cell.fg)
                };
                let font = mono_font(cell.bold, cell.italic);
                let underline = cell.underline.then_some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.0),
                    wavy: false,
                });

                if let Some(last) = runs.last_mut()
                    && last.color == color
                    && last.font == font
                    && last.underline == underline
                {
                    last.len += ch_len;
                } else {
                    runs.push(TextRun {
                        len: ch_len,
                        font,
                        color,
                        background_color: None,
                        underline,
                        strikethrough: None,
                    });
                }
            }

            if !row_text.trim_end().is_empty() {
                let shaped = window.text_system().shape_line(
                    row_text.into(),
                    TERM_FONT_SIZE,
                    &runs,
                    Some(cell_width),
                );
                lines.push((point(bounds.left(), y), shaped));
            }
        }

        // 3. Cursor quad
        let cursor = snapshot.cursor.map(|(row, col)| {
            let x = bounds.left() + cell_width * col as f32;
            let y = bounds.top() + cell_height * row as f32;
            let cursor_color = if is_focused {
                theme.border_focus.opacity(0.85)
            } else {
                theme.text_muted.opacity(0.45)
            };
            let cursor_width = if is_focused { cell_width } else { px(2.0) };
            fill(
                Bounds::new(point(x, y), size(cursor_width, cell_height)),
                cursor_color,
            )
        });

        TerminalPrepaint {
            bg_quads,
            lines,
            cursor,
            cell_width,
            cell_height,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for quad in prepaint.bg_quads.drain(..) {
            window.paint_quad(quad);
        }

        for (origin, line) in prepaint.lines.drain(..) {
            let _ = line.paint(
                origin,
                prepaint.cell_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }

        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }

        let cell_width = prepaint.cell_width;
        let cell_height = prepaint.cell_height;
        self.view.update(cx, |view, _| {
            view.last_bounds = Some(bounds);
            view.cell_width = cell_width;
            view.cell_height = cell_height;
        });
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_focused = self.focus_handle.is_focused(window);
        let theme = self.theme;

        div()
            .id(gpui::SharedString::from(format!(
                "term-canvas-{}",
                self.terminal_id
            )))
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .key_context("OrchestratorTerminal")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .bg(theme.bg_terminal)
            .p(px(8.0))
            .border_t_1()
            .border_color(if is_focused {
                theme.border_focus
            } else {
                gpui::transparent_black()
            })
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(TerminalCanvas { view: cx.entity() })
            .when_some(self.exited, |el, code| {
                let msg = match code {
                    Some(c) => format!("Shell exited (code {c}) — click + to open a new tab."),
                    None => "Shell exited — click + to open a new tab.".to_string(),
                };
                el.child(
                    div()
                        .absolute()
                        .bottom(px(8.0))
                        .right(px(12.0))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded_sm()
                        .bg(theme.bg_elevated)
                        .border_1()
                        .border_color(theme.border_default)
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(msg),
                )
            })
    }
}
