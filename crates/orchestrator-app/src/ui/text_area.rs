use crate::theme::Theme;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ScrollHandle, ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

actions!(
    orchestrator_text_area,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Paste,
        Cut,
        Copy,
        Newline,
        Submit,
    ]
);

#[derive(Debug, Clone)]
pub enum TextAreaEvent {
    #[allow(dead_code)]
    Change(String),
    Submit(String),
}

pub fn bind_text_area_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("OrchestratorTextArea")),
        KeyBinding::new("delete", Delete, Some("OrchestratorTextArea")),
        KeyBinding::new("left", Left, Some("OrchestratorTextArea")),
        KeyBinding::new("right", Right, Some("OrchestratorTextArea")),
        KeyBinding::new("up", Up, Some("OrchestratorTextArea")),
        KeyBinding::new("down", Down, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-left", SelectLeft, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-right", SelectRight, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-up", SelectUp, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-down", SelectDown, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-a", SelectAll, Some("OrchestratorTextArea")),
        KeyBinding::new("ctrl-a", SelectAll, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-v", Paste, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-c", Copy, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-x", Cut, Some("OrchestratorTextArea")),
        KeyBinding::new("home", Home, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-left", Home, Some("OrchestratorTextArea")),
        KeyBinding::new("end", End, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-right", End, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-home", SelectHome, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-shift-left", SelectHome, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-end", SelectEnd, Some("OrchestratorTextArea")),
        KeyBinding::new("cmd-shift-right", SelectEnd, Some("OrchestratorTextArea")),
        KeyBinding::new("shift-enter", Newline, Some("OrchestratorTextArea")),
        KeyBinding::new("enter", Submit, Some("OrchestratorTextArea")),
    ]);
}

const TEXT_AREA_LINE_HEIGHT: f32 = 20.0;
const TEXT_AREA_MAX_VISIBLE_LINES: usize = 6;
const TEXT_AREA_VERTICAL_PAD: f32 = 6.0;

struct VisualRow {
    byte_range: Range<usize>,
    /// True if this visual row ends at a hard `\n` or EOF (not a soft wrap).
    hard_end: bool,
    shaped: ShapedLine,
}

/// Reusable raw GPUI multi-line text editor with `Shift+Enter` newlines, `Enter` submission,
/// auto-grow up to 6 lines with internal scroll, soft word-wrapping, multi-line selection,
/// clipboard copy/paste preserving newlines, and native IME support.
pub struct TextArea {
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    preferred_x: Option<Pixels>,
    last_rows: Vec<VisualRow>,
    last_bounds: Option<Bounds<Pixels>>,
    last_visual_row_count: usize,
    pending_scroll_to_cursor: bool,
    is_selecting: bool,
    theme: Theme,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl TextArea {
    pub fn new(
        placeholder: impl Into<SharedString>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
            content: "".into(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            preferred_x: None,
            last_rows: Vec::new(),
            last_bounds: None,
            last_visual_row_count: 1,
            pending_scroll_to_cursor: false,
            is_selecting: false,
            theme,
        }
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn take_trimmed(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<String> {
        let trimmed = self.content.trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        self.clear(window, cx);
        Some(trimmed)
    }

    pub fn clear(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.preferred_x = None;
        self.last_rows.clear();
        self.last_bounds = None;
        self.last_visual_row_count = 1;
        self.pending_scroll_to_cursor = false;
        self.is_selecting = false;
        self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_move_offset(-1);
        self.move_to(target, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_move_offset(1);
        self.move_to(target, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_move_offset(-1);
        self.select_to(target, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_move_offset(1);
        self.select_to(target, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        let offset = self.current_row_start(self.cursor_offset());
        self.move_to(offset, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        let offset = self.current_row_end(self.cursor_offset());
        self.move_to(offset, window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        let offset = self.current_row_start(self.cursor_offset());
        self.select_to(offset, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        let offset = self.current_row_end(self.cursor_offset());
        self.select_to(offset, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let normalized = normalize_newlines(&text);
            self.replace_text_in_range(None, &normalized, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.take_trimmed(window, cx) {
            cx.emit(TextAreaEvent::Submit(text));
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preferred_x = None;
        self.is_selecting = true;
        window.focus(&self.focus_handle, cx);
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.content.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        self.pending_scroll_to_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.content.len());
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.pending_scroll_to_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn row_index_for_offset(&self, offset: usize) -> usize {
        for (idx, row) in self.last_rows.iter().enumerate() {
            if offset >= row.byte_range.start
                && (offset < row.byte_range.end
                    || (row.hard_end && offset == row.byte_range.end)
                    || idx + 1 == self.last_rows.len())
            {
                return idx;
            }
        }
        self.last_rows.len().saturating_sub(1)
    }

    fn current_row_start(&self, offset: usize) -> usize {
        if !self.last_rows.is_empty() {
            let idx = self.row_index_for_offset(offset);
            return self.last_rows[idx].byte_range.start;
        }
        logical_line_start(&self.content, offset)
    }

    fn current_row_end(&self, offset: usize) -> usize {
        if !self.last_rows.is_empty() {
            let idx = self.row_index_for_offset(offset);
            return self.last_rows[idx].byte_range.end;
        }
        logical_line_end(&self.content, offset)
    }

    fn vertical_move_offset(&mut self, delta: isize) -> usize {
        let cursor = self.cursor_offset();
        if !self.last_rows.is_empty() {
            let cur_idx = self.row_index_for_offset(cursor);
            let cur_row = &self.last_rows[cur_idx];
            let local_offset = cursor
                .saturating_sub(cur_row.byte_range.start)
                .min(cur_row.byte_range.len());
            let target_x = match self.preferred_x {
                Some(x) => x,
                None => {
                    let x = cur_row.shaped.x_for_index(local_offset);
                    self.preferred_x = Some(x);
                    x
                }
            };

            if delta < 0 {
                if cur_idx == 0 {
                    return 0;
                }
                let prev = &self.last_rows[cur_idx - 1];
                let local = prev.shaped.closest_index_for_x(target_x);
                return (prev.byte_range.start + local).min(prev.byte_range.end);
            } else {
                if cur_idx + 1 >= self.last_rows.len() {
                    return self.content.len();
                }
                let next = &self.last_rows[cur_idx + 1];
                let local = next.shaped.closest_index_for_x(target_x);
                return (next.byte_range.start + local).min(next.byte_range.end);
            }
        }

        vertical_move_logical(&self.content, cursor, delta)
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() || self.last_rows.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return 0;
        };

        let rel_y = f32::from(position.y - bounds.top());
        if rel_y < 0.0 {
            return 0;
        }
        let row_idx = ((rel_y / TEXT_AREA_LINE_HEIGHT).floor() as usize)
            .min(self.last_rows.len().saturating_sub(1));
        let row = &self.last_rows[row_idx];
        let local = row.shaped.closest_index_for_x(position.x - bounds.left());
        (row.byte_range.start + local).min(row.byte_range.end)
    }

    fn ensure_cursor_visible(&mut self) {
        if !self.pending_scroll_to_cursor {
            return;
        }
        self.pending_scroll_to_cursor = false;

        let total_rows = self.last_visual_row_count.max(1);
        if total_rows <= TEXT_AREA_MAX_VISIBLE_LINES {
            self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
            return;
        }

        let cursor_row = if !self.last_rows.is_empty() {
            self.row_index_for_offset(self.cursor_offset())
        } else {
            logical_line_index(&self.content, self.cursor_offset())
        };

        let cursor_top = cursor_row as f32 * TEXT_AREA_LINE_HEIGHT;
        let cursor_bottom = cursor_top + TEXT_AREA_LINE_HEIGHT;
        let viewport_h = TEXT_AREA_MAX_VISIBLE_LINES as f32 * TEXT_AREA_LINE_HEIGHT;
        let max_scroll = ((total_rows as f32 * TEXT_AREA_LINE_HEIGHT) - viewport_h).max(0.0);

        // GPUI scroll offset.y is negative when scrolled down.
        let current_scroll_top = (-f32::from(self.scroll_handle.offset().y)).clamp(0.0, max_scroll);
        let mut next_scroll_top = current_scroll_top;

        if cursor_top < current_scroll_top {
            next_scroll_top = cursor_top;
        } else if cursor_bottom > current_scroll_top + viewport_h {
            next_scroll_top = (cursor_bottom - viewport_h).clamp(0.0, max_scroll);
        }

        self.scroll_handle
            .set_offset(point(px(0.0), px(-next_scroll_top)));
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        self.pending_scroll_to_cursor = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextAreaEvent::Change(self.content.to_string()));
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let normalized = normalize_newlines(new_text);
        self.content =
            (self.content[0..range.start].to_owned() + &normalized + &self.content[range.end..])
                .into();
        let new_cursor = range.start + normalized.len();
        self.selected_range = new_cursor..new_cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        self.preferred_x = None;
        self.pending_scroll_to_cursor = true;

        // Immediately keep logical row count floor up to date so auto-grow feels instant.
        let min_logical = logical_line_ranges(&self.content).len().max(1);
        if self.last_visual_row_count < min_logical {
            self.last_visual_row_count = min_logical;
        }

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextAreaEvent::Change(self.content.to_string()));
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        let normalized = normalize_newlines(new_text);
        self.content =
            (self.content[0..range.start].to_owned() + &normalized + &self.content[range.end..])
                .into();
        if !normalized.is_empty() {
            self.marked_range = Some(range.start..range.start + normalized.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = normalized.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + normalized.len()..range.start + normalized.len());
        self.selection_reversed = false;
        self.preferred_x = None;
        self.pending_scroll_to_cursor = true;

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextAreaEvent::Change(self.content.to_string()));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if self.last_rows.is_empty() {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let row_idx = self.row_index_for_offset(range.start);
        let row = &self.last_rows[row_idx];
        let local_start = range
            .start
            .saturating_sub(row.byte_range.start)
            .min(row.byte_range.len());
        let local_end = range
            .end
            .saturating_sub(row.byte_range.start)
            .min(row.byte_range.len());
        let top = bounds.top() + px(row_idx as f32 * TEXT_AREA_LINE_HEIGHT);
        Some(Bounds::from_corners(
            point(bounds.left() + row.shaped.x_for_index(local_start), top),
            point(
                bounds.left() + row.shaped.x_for_index(local_end),
                top + px(TEXT_AREA_LINE_HEIGHT),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let utf8_index = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextAreaElement {
    input: Entity<TextArea>,
}

struct TextAreaPrepaint {
    rows: Vec<VisualRow>,
    placeholder_line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
}

impl Element for TextAreaElement {
    type RequestLayoutState = ();
    type PrepaintState = TextAreaPrepaint;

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
        let input = self.input.read(cx);
        let rows = input.last_visual_row_count.max(1);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(rows as f32 * TEXT_AREA_LINE_HEIGHT).into();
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
        let input = self.input.read(cx);
        let content = input.content.clone();
        let placeholder = input.placeholder.clone();
        let selected_range = input.selected_range.clone();
        let marked_range = input.marked_range.clone();
        let cursor_offset = input.cursor_offset();
        let theme = input.theme;

        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let avail_width = (bounds.size.width - px(4.0)).max(px(60.0));

        let placeholder_line = if content.is_empty() {
            let run = TextRun {
                len: placeholder.len(),
                font: font.clone(),
                color: theme.text_muted,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            Some(
                window
                    .text_system()
                    .shape_line(placeholder, font_size, &[run], None),
            )
        } else {
            None
        };

        let mut rows = Vec::new();
        for logical_range in logical_line_ranges(&content) {
            let line_str = &content[logical_range.clone()];
            if line_str.is_empty() {
                let shaped = window
                    .text_system()
                    .shape_line("".into(), font_size, &[], None);
                rows.push(VisualRow {
                    byte_range: logical_range,
                    hard_end: true,
                    shaped,
                });
                continue;
            }

            // Soft-wrap long logical lines cleanly on word boundaries if they exceed box width.
            let mut seg_start = logical_range.start;
            while seg_start < logical_range.end {
                let remaining = &content[seg_start..logical_range.end];
                let runs = build_line_runs(
                    seg_start..logical_range.end,
                    &font,
                    theme.text_primary,
                    marked_range.as_ref(),
                );
                let shaped_full = window.text_system().shape_line(
                    SharedString::from(remaining.to_string()),
                    font_size,
                    &runs,
                    None,
                );

                if shaped_full.width <= avail_width {
                    rows.push(VisualRow {
                        byte_range: seg_start..logical_range.end,
                        hard_end: true,
                        shaped: shaped_full,
                    });
                    break;
                }

                let raw_split = shaped_full.closest_index_for_x(avail_width);
                let mut split_local = find_wrap_split(remaining, raw_split);
                if split_local == 0 {
                    split_local = remaining
                        .grapheme_indices(true)
                        .nth(1)
                        .map(|(i, _)| i)
                        .unwrap_or(remaining.len());
                }
                let seg_end = seg_start + split_local;
                let seg_text = &content[seg_start..seg_end];
                let seg_runs = build_line_runs(
                    seg_start..seg_end,
                    &font,
                    theme.text_primary,
                    marked_range.as_ref(),
                );
                let shaped_seg = window.text_system().shape_line(
                    SharedString::from(seg_text.to_string()),
                    font_size,
                    &seg_runs,
                    None,
                );
                rows.push(VisualRow {
                    byte_range: seg_start..seg_end,
                    hard_end: seg_end == logical_range.end,
                    shaped: shaped_seg,
                });
                seg_start = seg_end;
            }
        }

        if rows.is_empty() {
            let shaped = window
                .text_system()
                .shape_line("".into(), font_size, &[], None);
            rows.push(VisualRow {
                byte_range: 0..0,
                hard_end: true,
                shaped,
            });
        }

        // Compute selection quads and cursor quad across visual rows.
        let mut selections = Vec::new();
        let mut cursor = None;

        if selected_range.is_empty() {
            let row_idx = rows
                .iter()
                .enumerate()
                .find_map(|(idx, r)| {
                    (cursor_offset >= r.byte_range.start
                        && (cursor_offset < r.byte_range.end
                            || (r.hard_end && cursor_offset == r.byte_range.end)
                            || idx + 1 == rows.len()))
                        .then_some(idx)
                })
                .unwrap_or(rows.len().saturating_sub(1));
            let row = &rows[row_idx];
            let local = cursor_offset
                .saturating_sub(row.byte_range.start)
                .min(row.byte_range.len());
            let cursor_x = row.shaped.x_for_index(local);
            let row_top = bounds.top() + px(row_idx as f32 * TEXT_AREA_LINE_HEIGHT);
            cursor = Some(fill(
                Bounds::new(
                    point(bounds.left() + cursor_x, row_top + px(2.0)),
                    size(px(1.5), px(TEXT_AREA_LINE_HEIGHT - 4.0)),
                ),
                theme.border_focus,
            ));
        } else {
            for (row_idx, row) in rows.iter().enumerate() {
                let start = selected_range.start.max(row.byte_range.start);
                let end = selected_range.end.min(row.byte_range.end);
                let spans_newline = selected_range.start <= row.byte_range.end
                    && selected_range.end > row.byte_range.end;

                if start < end || spans_newline {
                    let local_start = start.saturating_sub(row.byte_range.start);
                    let local_end = end.saturating_sub(row.byte_range.start);
                    let x1 = bounds.left() + row.shaped.x_for_index(local_start);
                    let mut x2 = bounds.left() + row.shaped.x_for_index(local_end);
                    if spans_newline {
                        x2 += px(6.0);
                    }
                    let row_top = bounds.top() + px(row_idx as f32 * TEXT_AREA_LINE_HEIGHT);
                    selections.push(fill(
                        Bounds::from_corners(
                            point(x1, row_top),
                            point(x2, row_top + px(TEXT_AREA_LINE_HEIGHT)),
                        ),
                        theme.selection,
                    ));
                }
            }
        }

        TextAreaPrepaint {
            rows,
            placeholder_line,
            cursor,
            selections,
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
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        for quad in prepaint.selections.drain(..) {
            window.paint_quad(quad);
        }

        if let Some(placeholder) = prepaint.placeholder_line.take() {
            let _ = placeholder.paint(
                bounds.origin,
                px(TEXT_AREA_LINE_HEIGHT),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        } else {
            for (row_idx, row) in prepaint.rows.iter().enumerate() {
                let origin = point(
                    bounds.left(),
                    bounds.top() + px(row_idx as f32 * TEXT_AREA_LINE_HEIGHT),
                );
                let _ = row.shaped.paint(
                    origin,
                    px(TEXT_AREA_LINE_HEIGHT),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }

        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }

        let new_rows = std::mem::take(&mut prepaint.rows);
        let new_count = new_rows.len().max(1);
        self.input.update(cx, |input, cx| {
            let height_changed = input.last_visual_row_count != new_count;
            input.last_rows = new_rows;
            input.last_bounds = Some(bounds);
            input.last_visual_row_count = new_count;
            input.ensure_cursor_visible();
            if height_changed {
                cx.notify();
            }
        });
    }
}

impl Render for TextArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_focused = self.focus_handle.is_focused(window);
        let visible_lines = self
            .last_visual_row_count
            .clamp(1, TEXT_AREA_MAX_VISIBLE_LINES);
        let inner_viewport_height = px(visible_lines as f32 * TEXT_AREA_LINE_HEIGHT);

        div()
            .flex()
            .flex_1()
            .min_w_0()
            .key_context("OrchestratorTextArea")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::submit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .bg(self.theme.bg_input)
            .border_1()
            .border_color(if is_focused {
                self.theme.border_focus
            } else {
                self.theme.border_default
            })
            .rounded_md()
            .px(px(10.0))
            .py(px(TEXT_AREA_VERTICAL_PAD))
            .line_height(px(TEXT_AREA_LINE_HEIGHT))
            .text_size(px(13.0))
            .child(
                div()
                    .id("composer-textarea-scroll")
                    .w_full()
                    .h(inner_viewport_height)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .child(TextAreaElement { input: cx.entity() }),
            )
    }
}

fn build_line_runs(
    seg_range: Range<usize>,
    font: &gpui::Font,
    color: gpui::Hsla,
    marked_range: Option<&Range<usize>>,
) -> Vec<TextRun> {
    let base = TextRun {
        len: seg_range.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    let Some(marked) = marked_range else {
        return vec![base];
    };

    let m_start = marked.start.max(seg_range.start);
    let m_end = marked.end.min(seg_range.end);
    if m_start >= m_end {
        return vec![base];
    }

    vec![
        TextRun {
            len: m_start - seg_range.start,
            ..base.clone()
        },
        TextRun {
            len: m_end - m_start,
            underline: Some(UnderlineStyle {
                color: Some(color),
                thickness: px(1.0),
                wavy: false,
            }),
            ..base.clone()
        },
        TextRun {
            len: seg_range.end - m_end,
            ..base
        },
    ]
    .into_iter()
    .filter(|r| r.len > 0)
    .collect()
}

fn find_wrap_split(slice: &str, approx_idx: usize) -> usize {
    let clamped = approx_idx.min(slice.len());
    if clamped == 0 {
        return 0;
    }
    // Snap to a valid char boundary <= clamped.
    let mut boundary = clamped;
    while boundary > 0 && !slice.is_char_boundary(boundary) {
        boundary -= 1;
    }
    // Prefer breaking right after whitespace so words don't split mid-word.
    if let Some(ws_pos) = slice[..boundary].rfind(|c: char| c.is_whitespace()) {
        let after_ws = ws_pos + slice[ws_pos..].chars().next().map_or(1, char::len_utf8);
        if after_ws > 0 && after_ws <= slice.len() {
            return after_ws;
        }
    }
    boundary
}

pub(crate) fn normalize_newlines(input: &str) -> String {
    input.replace("\r\n", "\n").replace('\r', "\n")
}

/// Returns byte ranges for every logical line separated by `\n` (excluding the `\n` itself).
/// Always returns at least one range (even for empty input: `0..0`).
pub(crate) fn logical_line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            ranges.push(start..idx);
            start = idx + 1;
        }
    }
    ranges.push(start..text.len());
    ranges
}

pub(crate) fn logical_line_index(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    text[..clamped].bytes().filter(|&b| b == b'\n').count()
}

pub(crate) fn logical_line_start(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    text[..clamped].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

pub(crate) fn logical_line_end(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    text[clamped..]
        .find('\n')
        .map(|rel| clamped + rel)
        .unwrap_or(text.len())
}

pub(crate) fn vertical_move_logical(text: &str, offset: usize, delta: isize) -> usize {
    let ranges = logical_line_ranges(text);
    let line_idx = logical_line_index(text, offset).min(ranges.len().saturating_sub(1));
    let cur = &ranges[line_idx];
    let col_chars = text[cur.start..offset.min(cur.end)].chars().count();

    if delta < 0 {
        if line_idx == 0 {
            return 0;
        }
        let prev = &ranges[line_idx - 1];
        byte_offset_at_char_col(&text[prev.clone()], col_chars) + prev.start
    } else {
        if line_idx + 1 >= ranges.len() {
            return text.len();
        }
        let next = &ranges[line_idx + 1];
        byte_offset_at_char_col(&text[next.clone()], col_chars) + next.start
    }
}

fn byte_offset_at_char_col(line: &str, col: usize) -> usize {
    line.char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(line.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_line_ranges_handles_empty_trailing_and_blank_lines() {
        assert_eq!(logical_line_ranges(""), vec![0..0]);
        assert_eq!(logical_line_ranges("hello"), vec![0..5]);
        assert_eq!(logical_line_ranges("a\nb\n"), vec![0..1, 2..3, 4..4]);
        assert_eq!(logical_line_ranges("a\n\nb"), vec![0..1, 2..2, 3..4]);
    }

    #[test]
    fn logical_navigation_moves_across_lines_and_clamps_columns() {
        let text = "first line\nhi\nthird line";
        // Cursor at column 6 on line 0 ('l' in "line")
        let down1 = vertical_move_logical(text, 6, 1);
        assert_eq!(down1, 13); // end of "hi" (11..13)
        let down2 = vertical_move_logical(text, down1, 1);
        assert_eq!(down2, 16); // col 2 on "third line" (14..24)
        let up1 = vertical_move_logical(text, 16, -1);
        assert_eq!(up1, 13);
        assert_eq!(logical_line_start(text, 16), 14);
        assert_eq!(logical_line_end(text, 16), 24);
    }

    #[test]
    fn normalize_newlines_converts_crlf_and_cr() {
        assert_eq!(normalize_newlines("a\r\nb\rc\nd"), "a\nb\nc\nd");
    }
}
