//! Terminal state: wraps the VT parser and keeps it in sync with the PTY.

use std::cell::RefCell;
use std::rc::Rc;

use crate::pty::Pty;

/// vt100 callbacks collecting the title requested with OSC 0/2.
pub struct TitleCallbacks {
    title: Rc<RefCell<Option<String>>>,
}

impl vt100::Callbacks for TitleCallbacks {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let text = String::from_utf8_lossy(title);
        let trimmed = text.trim();
        *self.title.borrow_mut() = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }
}

/// Inclusive cell range in viewport coordinates, normalized so start <= end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub start: (u16, u16),
    pub end: (u16, u16),
}

/// Owned copy of a cell, used when drawing rows from the scrollback context.
#[derive(Clone)]
pub struct CellSnapshot {
    pub text: String,
    pub fg: vt100::Color,
    pub bg: vt100::Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub dim: bool,
    pub inverse: bool,
    pub wide: bool,
    pub wide_cont: bool,
}

impl CellSnapshot {
    fn from_cell(cell: &vt100::Cell) -> Self {
        Self {
            text: cell.contents().to_string(),
            fg: cell.fgcolor(),
            bg: cell.bgcolor(),
            bold: cell.bold(),
            italic: cell.italic(),
            underline: cell.underline(),
            dim: cell.dim(),
            inverse: cell.inverse(),
            wide: cell.is_wide(),
            wide_cont: cell.is_wide_continuation(),
        }
    }
}

pub struct Terminal {
    parser: vt100::Parser<TitleCallbacks>,
    pty: Rc<Pty>,
    rows: u16,
    cols: u16,
    selection: Option<Selection>,
    hovered_link: Option<(u16, u16, u16)>,
    /// Continuous viewport scroll in lines back from the live bottom.
    scroll_pos: f64,
    /// Target for smooth scrolling animations.
    scroll_target: f64,
}

impl Terminal {
    pub fn new(
        pty: Rc<Pty>,
        rows: u16,
        cols: u16,
        title: Rc<RefCell<Option<String>>>,
    ) -> Self {
        Self {
            parser: vt100::Parser::new_with_callbacks(
                rows,
                cols,
                2000,
                TitleCallbacks { title },
            ),
            pty,
            rows,
            cols,
            selection: None,
            hovered_link: None,
            scroll_pos: 0.0,
            scroll_target: 0.0,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if rows == self.rows && cols == self.cols {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        self.parser.screen_mut().set_size(rows, cols);
        self.pty.resize(rows, cols);
        self.selection = None;
        let max = self.max_scroll();
        self.scroll_pos = self.scroll_pos.min(max);
        self.scroll_target = self.scroll_target.min(max);
        self.sync_scroll_base();
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    /// Snapshot the rows drawn behind the topbar (scrollback lines directly
    /// above the current viewport) and the active viewport rows.
    pub fn snapshot_rows(
        &mut self,
        hist_wanted: usize,
    ) -> (Vec<Vec<CellSnapshot>>, Vec<Vec<CellSnapshot>>) {
        let saved = self.parser.screen().scrollback();
        let (rows, cols) = self.parser.screen().size();

        self.parser.screen_mut().set_scrollback(saved + hist_wanted);
        let actual = self.parser.screen().scrollback();
        let hist_count = actual.saturating_sub(saved);

        let mut history = Vec::with_capacity(hist_count);
        if hist_count > 0 {
            let screen = self.parser.screen();
            for r in 0..hist_count as u16 {
                let mut row = Vec::with_capacity(cols as usize);
                for c in 0..cols {
                    if let Some(cell) = screen.cell(r, c) {
                        row.push(CellSnapshot::from_cell(cell));
                    }
                }
                history.push(row);
            }
        }
        self.parser.screen_mut().set_scrollback(saved);

        let mut active = Vec::with_capacity(rows as usize);
        {
            let screen = self.parser.screen();
            for r in 0..rows {
                let mut row = Vec::with_capacity(cols as usize);
                for c in 0..cols {
                    if let Some(cell) = screen.cell(r, c) {
                        row.push(CellSnapshot::from_cell(cell));
                    }
                }
                active.push(row);
            }
        }

        (history, active)
    }

    pub fn write(&self, data: &[u8]) -> std::io::Result<()> {
        self.pty.write(data)
    }

    fn max_scroll(&mut self) -> f64 {
        let saved = self.parser.screen().scrollback();
        self.parser.screen_mut().set_scrollback(usize::MAX);
        let max = self.parser.screen().scrollback();
        self.parser.screen_mut().set_scrollback(saved);
        max as f64
    }

    fn sync_scroll_base(&mut self) {
        let base = self.scroll_pos.floor().max(0.0) as usize;
        if self.parser.screen().scrollback() != base {
            self.parser.screen_mut().set_scrollback(base);
        }
    }

    /// Positive `lines` scrolls up into the scrollback, negative scrolls down.
    /// The movement is animated by `animate_scroll`.
    pub fn scroll_by(&mut self, lines: i32) {
        let max = self.max_scroll();
        let next = (self.scroll_target + lines as f64).clamp(0.0, max);
        if (next - self.scroll_target).abs() > f64::EPSILON {
            self.selection = None;
        }
        self.scroll_target = next;
    }

    pub fn scroll_page(&mut self, pages: i32) {
        let page = self.rows.saturating_sub(2).max(1) as i32;
        self.scroll_by(pages * page);
    }

    pub fn scroll_to_top(&mut self) {
        let max = self.max_scroll();
        self.scroll_target = max;
        self.selection = None;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_target = 0.0;
        self.selection = None;
    }

    /// Advance the smooth scroll animation by `dt` seconds.
    /// Returns true while the viewport is still moving.
    pub fn animate_scroll(&mut self, dt: f64) -> bool {
        let diff = self.scroll_target - self.scroll_pos;
        if diff.abs() < 0.0005 {
            if self.scroll_pos != self.scroll_target {
                self.scroll_pos = self.scroll_target;
                self.sync_scroll_base();
                return true;
            }
            return false;
        }
        // Exponential ease-out; time constant gives a quick but smooth glide.
        let alpha = 1.0 - (-16.0 * dt.clamp(0.0, 0.1)).exp();
        self.scroll_pos += diff * alpha;
        if (self.scroll_target - self.scroll_pos).abs() < 0.01 {
            self.scroll_pos = self.scroll_target;
        }
        self.sync_scroll_base();
        true
    }

    pub fn reset_scroll(&mut self) {
        let was_scrolled = self.scroll_pos != 0.0
            || self.scroll_target != 0.0
            || self.parser.screen().scrollback() != 0;
        self.scroll_pos = 0.0;
        self.scroll_target = 0.0;
        if self.parser.screen().scrollback() != 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
        if was_scrolled {
            self.selection = None;
        }
    }

    pub fn scrollback(&self) -> f64 {
        self.scroll_pos
    }

    /// Fractional part of the smooth scroll position, in rows.
    pub fn scroll_fraction(&self) -> f64 {
        self.scroll_pos - self.scroll_pos.floor()
    }

    pub fn is_scrolled(&self) -> bool {
        self.scroll_pos > 0.0005
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    pub fn set_selection(&mut self, anchor: (u16, u16), focus: (u16, u16)) {
        let (start, end) = if anchor <= focus {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        self.selection = Some(Selection { start, end });
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn hovered_link(&self) -> Option<(u16, u16, u16)> {
        self.hovered_link
    }

    pub fn set_hovered_link(&mut self, link: Option<(u16, u16, u16)>) {
        self.hovered_link = link;
    }

    pub fn selection_text(&self) -> Option<String> {
        let sel = self.selection?;
        let (rows, cols) = self.parser.screen().size();
        let (sr, sc) = sel.start;
        let (er, ec) = sel.end;
        if sr >= rows || er >= rows || sc >= cols || ec >= cols {
            return None;
        }
        let end_exclusive = ec + 1;
        let mut text = if sr == er {
            if end_exclusive <= sc {
                String::new()
            } else {
                self.parser
                    .screen()
                    .contents_between(sr, sc, sr, end_exclusive)
            }
        } else {
            self.parser
                .screen()
                .contents_between(sr, sc, er, end_exclusive.min(cols))
        };
        if text.is_empty() {
            return None;
        }
        // Trim trailing padding on each line, common when selecting across rows.
        text = text
            .split('\n')
            .map(|line| line.trim_end())
            .collect::<Vec<_>>()
            .join("\n");
        Some(text)
    }

    /// Paste text, converting newlines and honoring bracketed paste mode.
    pub fn paste(&self, text: &str) {
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self.parser.screen().bracketed_paste();
        let mut bytes = Vec::with_capacity(normalized.len() + 12);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(normalized.as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        let _ = self.pty.write(&bytes);
    }
}
