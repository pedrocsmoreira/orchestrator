use alacritty_terminal::Term;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config as TermConfig, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn dimmed(self) -> Self {
        Self {
            r: ((self.r as u16 * 2) / 3) as u8,
            g: ((self.g as u16 * 2) / 3) as u8,
            b: ((self.b as u16 * 2) / 3) as u8,
        }
    }
}

pub const DEFAULT_FG: RgbColor = RgbColor::new(0xe6, 0xea, 0xf2);
pub const DEFAULT_BG: RgbColor = RgbColor::new(0x0c, 0x0e, 0x12);

/// A single visible cell ready for GPU/canvas rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCell {
    pub ch: char,
    pub fg: RgbColor,
    pub bg: RgbColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub wide_spacer: bool,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            bold: false,
            italic: false,
            underline: false,
            wide_spacer: false,
        }
    }
}

/// Snapshot of the currently visible terminal viewport (including scrollback offset).
#[derive(Debug, Clone)]
pub struct TerminalSnapshot {
    pub cols: usize,
    pub rows: usize,
    pub grid: Vec<Vec<TerminalCell>>,
    pub cursor: Option<(usize, usize)>,
    pub display_offset: usize,
}

impl TerminalSnapshot {
    /// Extracts plain text between two `(row, col)` viewport coordinates (inclusive).
    pub fn extract_text(&self, start: (usize, usize), end: (usize, usize)) -> String {
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if self.grid.is_empty() {
            return String::new();
        }

        let r0 = start.0.min(self.grid.len() - 1);
        let r1 = end.0.min(self.grid.len() - 1);
        let mut lines = Vec::new();

        for r in r0..=r1 {
            let row = &self.grid[r];
            if row.is_empty() {
                lines.push(String::new());
                continue;
            }
            let c0 = if r == r0 {
                start.1.min(row.len() - 1)
            } else {
                0
            };
            let c1 = if r == r1 {
                end.1.min(row.len() - 1)
            } else {
                row.len() - 1
            };

            let mut line = String::new();
            for cell in &row[c0..=c1] {
                if !cell.wide_spacer {
                    line.push(cell.ch);
                }
            }
            lines.push(line.trim_end().to_string());
        }

        lines.join("\n")
    }
}

#[derive(Debug, Clone, Copy)]
struct SimpleSize {
    cols: usize,
    rows: usize,
}

impl Dimensions for SimpleSize {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Client-side VT100/ANSI terminal emulator backed by `alacritty_terminal`.
///
/// Decoupled from `PtySession` so both local PTYs and Phase 2 remote WebSocket
/// PTY streams feed raw bytes into the exact same emulator.
pub struct TerminalEmulator {
    term: Term<VoidListener>,
    processor: Processor,
    cols: usize,
    rows: usize,
}

impl TerminalEmulator {
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = (cols as usize).max(10);
        let rows = (rows as usize).max(4);
        let mut config = TermConfig::default();
        config.scrolling_history = 5_000;

        let size = SimpleSize { cols, rows };
        let term = Term::new(config, &size, VoidListener);

        Self {
            term,
            processor: Processor::new(),
            cols,
            rows,
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.processor.advance(&mut self.term, bytes);
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let next_cols = (cols as usize).max(10);
        let next_rows = (rows as usize).max(4);
        if next_cols == self.cols && next_rows == self.rows {
            return;
        }
        self.cols = next_cols;
        self.rows = next_rows;
        self.term.resize(SimpleSize {
            cols: next_cols,
            rows: next_rows,
        });
    }

    pub fn scroll_lines(&mut self, delta: i32) {
        self.term.scroll_display(Scroll::Delta(delta));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    pub fn app_cursor_mode(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
    }

    pub fn bracketed_paste_mode(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn snapshot(&self) -> TerminalSnapshot {
        let content = self.term.renderable_content();
        let display_offset = content.display_offset;
        let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR) && display_offset == 0;

        let mut grid = vec![vec![TerminalCell::default(); self.cols]; self.rows];

        for indexed in content.display_iter {
            let row_idx = indexed.point.line.0 + display_offset as i32;
            let col_idx = indexed.point.column.0;
            if row_idx < 0 || row_idx as usize >= self.rows || col_idx >= self.cols {
                continue;
            }
            let cell = indexed.cell;
            let flags = cell.flags;

            let mut fg = resolve_color(cell.fg);
            let mut bg = resolve_color(cell.bg);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = fg.dimmed();
            }

            let ch = if flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };

            grid[row_idx as usize][col_idx] = TerminalCell {
                ch,
                fg,
                bg,
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underline: flags.contains(Flags::UNDERLINE),
                wide_spacer: flags.contains(Flags::WIDE_CHAR_SPACER),
            };
        }

        let cursor = if show_cursor {
            let line = content.cursor.point.line.0 + display_offset as i32;
            let col = content.cursor.point.column.0;
            if line >= 0 && (line as usize) < self.rows && col < self.cols {
                Some((line as usize, col))
            } else {
                None
            }
        } else {
            None
        };

        TerminalSnapshot {
            cols: self.cols,
            rows: self.rows,
            grid,
            cursor,
            display_offset,
        }
    }
}

fn resolve_color(color: Color) -> RgbColor {
    match color {
        Color::Spec(rgb) => RgbColor::new(rgb.r, rgb.g, rgb.b),
        Color::Indexed(idx) => indexed_color(idx),
        Color::Named(named) => named_color(named),
    }
}

fn named_color(named: NamedColor) -> RgbColor {
    match named {
        NamedColor::Black => RgbColor::new(0x1e, 0x22, 0x2a),
        NamedColor::Red => RgbColor::new(0xef, 0x59, 0x6f),
        NamedColor::Green => RgbColor::new(0x89, 0xca, 0x78),
        NamedColor::Yellow => RgbColor::new(0xe5, 0xc0, 0x7b),
        NamedColor::Blue => RgbColor::new(0x61, 0xaf, 0xef),
        NamedColor::Magenta => RgbColor::new(0xd5, 0x5f, 0xde),
        NamedColor::Cyan => RgbColor::new(0x2b, 0xba, 0xc5),
        NamedColor::White => RgbColor::new(0xab, 0xb2, 0xbf),
        NamedColor::BrightBlack => RgbColor::new(0x5c, 0x63, 0x70),
        NamedColor::BrightRed => RgbColor::new(0xf7, 0x76, 0x8e),
        NamedColor::BrightGreen => RgbColor::new(0x9e, 0xce, 0x6a),
        NamedColor::BrightYellow => RgbColor::new(0xe0, 0xaf, 0x68),
        NamedColor::BrightBlue => RgbColor::new(0x7a, 0xa2, 0xf7),
        NamedColor::BrightMagenta => RgbColor::new(0xbb, 0x9a, 0xf7),
        NamedColor::BrightCyan => RgbColor::new(0x7d, 0xcf, 0xff),
        NamedColor::BrightWhite => RgbColor::new(0xf1, 0xf5, 0xf9),
        NamedColor::Foreground | NamedColor::BrightForeground => DEFAULT_FG,
        NamedColor::DimForeground => DEFAULT_FG.dimmed(),
        NamedColor::Background => DEFAULT_BG,
        NamedColor::Cursor => DEFAULT_FG,
        NamedColor::DimBlack => RgbColor::new(0x16, 0x19, 0x20),
        NamedColor::DimRed => RgbColor::new(0xb8, 0x43, 0x54),
        NamedColor::DimGreen => RgbColor::new(0x68, 0x9b, 0x5b),
        NamedColor::DimYellow => RgbColor::new(0xae, 0x92, 0x5d),
        NamedColor::DimBlue => RgbColor::new(0x49, 0x84, 0xb5),
        NamedColor::DimMagenta => RgbColor::new(0xa1, 0x48, 0xa8),
        NamedColor::DimCyan => RgbColor::new(0x21, 0x8d, 0x96),
        NamedColor::DimWhite => RgbColor::new(0x80, 0x86, 0x91),
    }
}

fn indexed_color(idx: u8) -> RgbColor {
    match idx {
        0 => named_color(NamedColor::Black),
        1 => named_color(NamedColor::Red),
        2 => named_color(NamedColor::Green),
        3 => named_color(NamedColor::Yellow),
        4 => named_color(NamedColor::Blue),
        5 => named_color(NamedColor::Magenta),
        6 => named_color(NamedColor::Cyan),
        7 => named_color(NamedColor::White),
        8 => named_color(NamedColor::BrightBlack),
        9 => named_color(NamedColor::BrightRed),
        10 => named_color(NamedColor::BrightGreen),
        11 => named_color(NamedColor::BrightYellow),
        12 => named_color(NamedColor::BrightBlue),
        13 => named_color(NamedColor::BrightMagenta),
        14 => named_color(NamedColor::BrightCyan),
        15 => named_color(NamedColor::BrightWhite),
        16..=231 => {
            let n = idx - 16;
            let r = n / 36;
            let g = (n % 36) / 6;
            let b = n % 6;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            RgbColor::new(level(r), level(g), level(b))
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            RgbColor::new(gray, gray, gray)
        }
    }
}
