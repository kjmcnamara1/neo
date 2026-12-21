use std::collections::VecDeque;
use std::path::PathBuf;

use anstyle_parse::{Params, Parser, Perform};
use ropey::Rope;
use unicode_width::UnicodeWidthChar;

use crate::render::CursorShape;
use crate::render::style::{Color, Style};

pub const MAX_SCROLLBACK: usize = 10_000;

/// One cell in a VT100/xterm terminal grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermCell {
    pub ch: char,
    /// Combining characters attached to this cell.
    pub extra: Option<Box<str>>,
    /// Display width: 1 normal, 2 wide lead, 0 wide continuation.
    pub width: u8,
    pub style: Style,
}

impl Default for TermCell {
    fn default() -> Self {
        TermCell {
            ch: ' ',
            extra: None,
            width: 1,
            style: Style::default(),
        }
    }
}

/// Combining marks kept per cell; later ones are dropped.
const MAX_EXTRA: usize = 16;

impl TermCell {
    fn is_default_blank(&self) -> bool {
        self.ch == ' ' && self.extra.is_none() && self.width == 1 && self.style == Style::default()
    }

    fn push_extra(&mut self, c: char) {
        // A flood of combining marks would make every append O(n).
        if self
            .extra
            .as_ref()
            .is_some_and(|e| e.chars().count() >= MAX_EXTRA)
        {
            return;
        }
        let mut s = self
            .extra
            .take()
            .map(|b| b.into_string())
            .unwrap_or_default();
        s.push(c);
        self.extra = Some(s.into_boxed_str());
    }

    fn append_to(&self, out: &mut String) {
        if self.width == 0 {
            return;
        }
        out.push(self.ch);
        if let Some(extra) = &self.extra {
            out.push_str(extra);
        }
    }

    fn char_count(&self) -> usize {
        if self.width == 0 {
            0
        } else {
            1 + self.extra.as_ref().map_or(0, |e| e.chars().count())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<TermCell>,
    pub wrapped: bool,
}

impl Row {
    fn blank(cols: usize) -> Self {
        Row {
            cells: vec![TermCell::default(); cols],
            wrapped: false,
        }
    }

    fn resize(&mut self, cols: usize) {
        if self.cells.len() < cols {
            self.cells.resize(cols, TermCell::default());
        } else if self.cells.len() > cols {
            self.cells.truncate(cols);
            if let Some(last) = self.cells.last_mut()
                && last.width == 2
            {
                *last = TermCell::default();
            }
        }
    }

    /// Resizes a primary/scrollback row without dropping non-blank overflow
    /// cells past `cols`, so narrowing a pane never destroys hidden text.
    fn resize_lossless(&mut self, cols: usize) {
        if self.cells.len() < cols {
            self.cells.resize(cols, TermCell::default());
        } else if self.cells.len() > cols {
            let mut keep = cols;
            for i in (cols..self.cells.len()).rev() {
                if !self.cells[i].is_default_blank() {
                    keep = i + 1;
                    break;
                }
            }
            self.cells.truncate(keep);
        }
    }
}

/// Absolute primary-buffer position (`row` counts from the start of history).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermPos {
    pub row: u64,
    pub col: usize,
}

/// Shell integration phase from OSC 133/633 markers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Plain,
    Prompt,
    Input,
    Running,
    Done,
}

/// One prompt/command/output cycle tracked via OSC 133/633.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub prompt_start: TermPos,
    pub input_start: Option<TermPos>,
    pub output_start: Option<TermPos>,
    pub output_end: Option<TermPos>,
    pub exit_code: Option<i32>,
}

/// Resolved buffer char ranges for one [`Zone`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneRanges {
    pub prompt: std::ops::Range<usize>,
    pub command: Option<std::ops::Range<usize>>,
    pub output_inner: Option<std::ops::Range<usize>>,
    pub output_outer: Option<std::ops::Range<usize>>,
    pub exit_code: Option<i32>,
}

#[derive(Clone, Debug)]
struct SavedCursor {
    row: usize,
    col: usize,
    style: Style,
    origin_mode: bool,
    auto_wrap: bool,
    dec_line_drawing: bool,
}

/// Pure VT100/xterm screen state + scrollback + OSC 133 shell zones.
pub struct Screen {
    parser: Parser,
    state: ScreenState,
}

struct ScreenState {
    cols: u16,
    rows: u16,
    primary: Vec<Row>,
    scrollback: VecDeque<Row>,
    scrollback_dropped: u64,
    alt: Vec<Row>,
    in_alt_screen: bool,
    cur_row: usize,
    cur_col: usize,
    pending_wrap: bool,
    style: Style,
    origin_mode: bool,
    auto_wrap: bool,
    insert_mode: bool,
    dec_line_drawing: bool,
    saved_primary: Option<SavedCursor>,
    saved_alt: Option<SavedCursor>,
    scroll_top: usize,
    scroll_bottom: usize,
    declrmm: bool,
    scroll_left: usize,
    scroll_right: usize,
    app_cursor: bool,
    app_keypad: bool,
    cursor_visible: bool,
    cursor_shape: CursorShape,
    bracketed_paste: bool,
    /// DECSET mouse reporting: 0 off, else 1000/1002/1003.
    mouse_mode: u16,
    /// DECSET 1006: SGR mouse encoding.
    mouse_sgr: bool,
    last_char: Option<char>,
    title: Option<String>,
    cwd: Option<PathBuf>,
    phase: Phase,
    zones: Vec<Zone>,
    reported_cmd: Option<(usize, String)>,
    indent_continuations: bool,
    replies: Vec<Vec<u8>>,
}

impl Screen {
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Screen {
            parser: Parser::<anstyle_parse::DefaultCharAccumulator>::new(),
            state: ScreenState {
                cols,
                rows,
                primary: vec![Row::blank(cols as usize); rows as usize],
                scrollback: VecDeque::new(),
                scrollback_dropped: 0,
                alt: vec![Row::blank(cols as usize); rows as usize],
                in_alt_screen: false,
                cur_row: 0,
                cur_col: 0,
                pending_wrap: false,
                style: Style::default(),
                origin_mode: false,
                auto_wrap: true,
                insert_mode: false,
                dec_line_drawing: false,
                saved_primary: None,
                saved_alt: None,
                scroll_top: 0,
                scroll_bottom: rows as usize - 1,
                declrmm: false,
                scroll_left: 0,
                scroll_right: cols as usize - 1,
                app_cursor: false,
                app_keypad: false,
                cursor_visible: true,
                cursor_shape: CursorShape::default(),
                bracketed_paste: false,
                mouse_mode: 0,
                mouse_sgr: false,
                last_char: None,
                title: None,
                cwd: None,
                phase: Phase::Plain,
                zones: Vec::new(),
                reported_cmd: None,
                indent_continuations: false,
                replies: Vec::new(),
            },
        }
    }

    pub fn set_indent_continuations(&mut self, yes: bool) {
        self.state.indent_continuations = yes;
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.parser.advance(&mut self.state, b);
        }
    }

    pub fn take_replies(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.state.replies)
    }

    pub fn cols(&self) -> u16 {
        self.state.cols
    }

    pub fn rows(&self) -> u16 {
        self.state.rows
    }

    pub fn in_alt_screen(&self) -> bool {
        self.state.in_alt_screen
    }

    pub fn scrollback_dropped(&self) -> u64 {
        self.state.scrollback_dropped
    }

    pub fn app_cursor(&self) -> bool {
        self.state.app_cursor
    }

    pub fn app_keypad(&self) -> bool {
        self.state.app_keypad
    }

    pub fn cursor_visible(&self) -> bool {
        self.state.cursor_visible
    }

    pub fn cursor_shape(&self) -> CursorShape {
        self.state.cursor_shape
    }

    pub fn bracketed_paste(&self) -> bool {
        self.state.bracketed_paste
    }

    /// The DECSET mouse-reporting mode the app asked for (0: none).
    pub fn mouse_mode(&self) -> u16 {
        self.state.mouse_mode
    }

    /// Whether the app asked for SGR (1006) mouse encoding.
    pub fn mouse_sgr(&self) -> bool {
        self.state.mouse_sgr
    }

    pub fn title(&self) -> Option<&str> {
        self.state.title.as_deref()
    }

    pub fn cwd(&self) -> Option<&PathBuf> {
        self.state.cwd.as_ref()
    }

    pub fn phase(&self) -> Phase {
        self.state.phase
    }

    pub fn zones(&self) -> &[Zone] {
        &self.state.zones
    }

    pub fn reported_cmd(&self) -> Option<(usize, &str)> {
        let (cursor, cmd) = self.state.reported_cmd.as_ref()?;
        let first = self
            .state
            .zones
            .last()
            .and_then(|z| z.input_start)
            .map_or(0, |p| p.col);
        Some((self.state.wrap_cmd(cmd, first, *cursor).1, cmd.as_str()))
    }

    pub fn continuation_indent(&self, buf_row: usize) -> usize {
        self.state.continuation_indent(buf_row)
    }

    pub fn clear_reported_cmd(&mut self) {
        self.state.reported_cmd = None;
    }

    #[cfg(test)]
    pub fn scrollback_len(&self) -> usize {
        self.state.scrollback.len()
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.state.resize(cols, rows);
    }

    pub fn row_count(&self) -> usize {
        self.state.row_count()
    }

    pub fn row_at(&self, buf_row: usize) -> Option<&Row> {
        self.state.row_at(buf_row)
    }

    pub fn project_text(&self, use_reported_cmd: bool) -> String {
        self.state.project_text(use_reported_cmd)
    }

    #[cfg(test)]
    pub fn row_styles(&self, buf_row: usize, line_len_chars: usize, normal: Style) -> Vec<Style> {
        self.state
            .row_styles_from(buf_row, 0, line_len_chars, normal)
    }

    pub fn row_styles_from(
        &self,
        buf_row: usize,
        skip_cols: usize,
        line_len_chars: usize,
        normal: Style,
    ) -> Vec<Style> {
        self.state
            .row_styles_from(buf_row, skip_cols, line_len_chars, normal)
    }

    pub fn term_pos_to_char(&self, text: &Rope, pos: TermPos) -> Option<usize> {
        self.state.term_pos_to_char(text, pos)
    }

    pub fn cursor_char(&self, text: &Rope) -> usize {
        self.state.cursor_char(text)
    }

    pub fn zone_ranges(&self, text: &Rope) -> Vec<ZoneRanges> {
        self.state.zone_ranges(text)
    }
}

impl ScreenState {
    fn active_grid_mut(&mut self) -> &mut Vec<Row> {
        if self.in_alt_screen {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    fn abs_row(&self, grid_row: usize) -> u64 {
        self.scrollback_dropped + self.scrollback.len() as u64 + grid_row as u64
    }

    fn current_term_pos(&self) -> TermPos {
        TermPos {
            row: self.abs_row(self.cur_row),
            col: self.cur_col,
        }
    }

    fn top_limit(&self) -> usize {
        if self.origin_mode { self.scroll_top } else { 0 }
    }

    fn bottom_limit(&self) -> usize {
        if self.origin_mode {
            self.scroll_bottom
        } else {
            self.rows as usize - 1
        }
    }

    fn clear_cell_pair_at(row: &mut Row, col: usize) {
        if col >= row.cells.len() {
            return;
        }
        match row.cells[col].width {
            0 if col > 0 => {
                row.cells[col - 1] = TermCell::default();
                row.cells[col] = TermCell::default();
            }
            2 if col + 1 < row.cells.len() => {
                row.cells[col] = TermCell::default();
                row.cells[col + 1] = TermCell::default();
            }
            _ => {
                row.cells[col] = TermCell::default();
            }
        }
    }

    fn clear_cells_range(&mut self, r: usize, from_col: usize, to_col: usize) {
        let cols = self.cols as usize;
        let to_eol = to_col == usize::MAX;
        let to_col = to_col.min(cols);
        let style = self.style;
        let row = &mut self.active_grid_mut()[r];
        if to_eol && row.cells.len() > cols {
            row.cells.truncate(cols);
        }
        if from_col < cols && row.cells[from_col].width == 0 && from_col > 0 {
            row.cells[from_col - 1] = TermCell::default();
        }
        if to_col > 0 && to_col < row.cells.len() && row.cells[to_col].width == 0 {
            row.cells[to_col] = TermCell::default();
        }
        for cell in row.cells.iter_mut().take(to_col).skip(from_col) {
            *cell = TermCell {
                ch: ' ',
                extra: None,
                width: 1,
                style,
            };
        }
    }

    fn push_scrollback(&mut self, row: Row) {
        if self.scrollback.len() >= MAX_SCROLLBACK {
            self.scrollback.pop_front();
            self.scrollback_dropped += 1;
            self.prune_dropped_zones();
        }
        self.scrollback.push_back(row);
    }

    fn prune_dropped_zones(&mut self) {
        let floor = self.scrollback_dropped;
        self.zones.retain(|z| {
            let end_row = z
                .output_end
                .or(z.output_start)
                .or(z.input_start)
                .map_or(z.prompt_start.row, |p| p.row);
            end_row >= floor
        });
    }

    fn scroll_up(&mut self, n: usize) {
        let top = self.scroll_top;
        let bottom = self.scroll_bottom.min(self.rows as usize - 1);
        let cols = self.cols as usize;
        let left = if self.declrmm { self.scroll_left } else { 0 };
        let right = if self.declrmm {
            self.scroll_right.min(cols - 1)
        } else {
            cols - 1
        };
        if top > bottom || left > right || n == 0 {
            return;
        }
        let region_len = bottom - top + 1;
        let n = n.min(region_len);
        if left == 0 && right + 1 == cols {
            let to_scrollback = !self.in_alt_screen && top == 0;
            for _ in 0..n {
                let removed = self.active_grid_mut().remove(top);
                if to_scrollback {
                    self.push_scrollback(removed);
                }
                self.active_grid_mut().insert(bottom, Row::blank(cols));
            }
        } else {
            let grid = self.active_grid_mut();
            for r in top..(bottom + 1 - n) {
                for c in left..=right {
                    grid[r].cells[c] = grid[r + n].cells[c].clone();
                }
            }
            for row in &mut grid[(bottom + 1 - n)..=bottom] {
                row.cells[left..=right].fill(TermCell::default());
            }
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let top = self.scroll_top;
        let bottom = self.scroll_bottom.min(self.rows as usize - 1);
        let cols = self.cols as usize;
        let left = if self.declrmm { self.scroll_left } else { 0 };
        let right = if self.declrmm {
            self.scroll_right.min(cols - 1)
        } else {
            cols - 1
        };
        if top > bottom || left > right || n == 0 {
            return;
        }
        let region_len = bottom - top + 1;
        let n = n.min(region_len);
        if left == 0 && right + 1 == cols {
            for _ in 0..n {
                self.active_grid_mut().remove(bottom);
                self.active_grid_mut().insert(top, Row::blank(cols));
            }
        } else {
            let grid = self.active_grid_mut();
            for r in (top + n..=bottom).rev() {
                for c in left..=right {
                    grid[r].cells[c] = grid[r - n].cells[c].clone();
                }
            }
            for row in &mut grid[top..(top + n)] {
                row.cells[left..=right].fill(TermCell::default());
            }
        }
    }

    fn linefeed(&mut self) {
        if self.cur_row == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.cur_row + 1 < self.rows as usize {
            self.cur_row += 1;
        }
    }

    fn reverse_index(&mut self) {
        if self.cur_row == self.scroll_top {
            self.scroll_down(1);
        } else {
            self.cur_row = self.cur_row.saturating_sub(1);
        }
    }

    fn move_cursor(&mut self, row: usize, col: usize) {
        self.pending_wrap = false;
        self.cur_row = row.clamp(self.top_limit(), self.bottom_limit());
        self.cur_col = col.min(self.cols as usize - 1);
    }

    fn save_cursor(&mut self) {
        let saved = SavedCursor {
            row: self.cur_row,
            col: self.cur_col,
            style: self.style,
            origin_mode: self.origin_mode,
            auto_wrap: self.auto_wrap,
            dec_line_drawing: self.dec_line_drawing,
        };
        if self.in_alt_screen {
            self.saved_alt = Some(saved);
        } else {
            self.saved_primary = Some(saved);
        }
    }

    fn restore_cursor(&mut self) {
        let saved = if self.in_alt_screen {
            self.saved_alt.clone()
        } else {
            self.saved_primary.clone()
        };
        if let Some(s) = saved {
            self.cur_row = s.row.min(self.rows as usize - 1);
            self.cur_col = s.col.min(self.cols as usize - 1);
            self.style = s.style;
            self.origin_mode = s.origin_mode;
            self.auto_wrap = s.auto_wrap;
            self.dec_line_drawing = s.dec_line_drawing;
            self.pending_wrap = false;
        }
    }

    fn enter_alt_screen(&mut self, clear: bool) {
        if self.in_alt_screen {
            return;
        }
        self.in_alt_screen = true;
        if clear {
            let cols = self.cols as usize;
            let rows = self.rows as usize;
            self.alt = vec![Row::blank(cols); rows];
        }
        self.cur_row = self.cur_row.min(self.rows as usize - 1);
        self.cur_col = self.cur_col.min(self.cols as usize - 1);
        self.pending_wrap = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows as usize - 1;
        self.declrmm = false;
        self.scroll_left = 0;
        self.scroll_right = self.cols as usize - 1;
    }

    fn leave_alt_screen(&mut self) {
        if !self.in_alt_screen {
            return;
        }
        self.in_alt_screen = false;
        self.cur_row = self.cur_row.min(self.rows as usize - 1);
        self.cur_col = self.cur_col.min(self.cols as usize - 1);
        self.pending_wrap = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows as usize - 1;
        self.declrmm = false;
        self.scroll_left = 0;
        self.scroll_right = self.cols as usize - 1;
    }

    fn reset(&mut self) {
        let cols = self.cols as usize;
        let rows = self.rows as usize;
        self.primary = vec![Row::blank(cols); rows];
        self.alt = vec![Row::blank(cols); rows];
        self.in_alt_screen = false;
        self.cur_row = 0;
        self.cur_col = 0;
        self.pending_wrap = false;
        self.style = Style::default();
        self.origin_mode = false;
        self.auto_wrap = true;
        self.insert_mode = false;
        self.dec_line_drawing = false;
        self.saved_primary = None;
        self.saved_alt = None;
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
        self.declrmm = false;
        self.scroll_left = 0;
        self.scroll_right = cols - 1;
        self.app_cursor = false;
        self.app_keypad = false;
        self.cursor_visible = true;
        self.cursor_shape = CursorShape::default();
        self.bracketed_paste = false;
        self.mouse_mode = 0;
        self.mouse_sgr = false;
        self.last_char = None;
        self.reported_cmd = None;
        self.phase = Phase::Plain;
        self.zones.clear();
    }

    fn put_char(&mut self, mut c: char) {
        if self.dec_line_drawing {
            c = map_dec_line_drawing(c);
        }
        let width = c.width().unwrap_or(0);
        if width == 0 {
            if c.is_control() {
                return;
            }
            let target_col = if self.pending_wrap {
                self.cur_col
            } else {
                self.cur_col.saturating_sub(1)
            };
            let row = self.cur_row;
            let grid = self.active_grid_mut();
            let cells = &mut grid[row].cells;
            let lead = if target_col < cells.len() && cells[target_col].width == 0 && target_col > 0
            {
                target_col - 1
            } else {
                target_col
            };
            if lead < cells.len() && cells[lead].width > 0 {
                cells[lead].push_extra(c);
            }
            return;
        }
        self.last_char = Some(c);
        let cols = self.cols as usize;
        let w = width.min(2);
        if w == 2 && cols < 2 {
            return;
        }
        if self.pending_wrap {
            if self.auto_wrap {
                let r = self.cur_row;
                self.active_grid_mut()[r].wrapped = true;
                self.cur_col = 0;
                self.linefeed();
            }
            self.pending_wrap = false;
        }
        if w == 2 && self.cur_col + 1 >= cols {
            if self.auto_wrap {
                let r = self.cur_row;
                self.active_grid_mut()[r].wrapped = true;
                let col = self.cur_col;
                Self::clear_cell_pair_at(&mut self.active_grid_mut()[r], col);
                self.cur_col = 0;
                self.linefeed();
            } else {
                return;
            }
        }
        if self.insert_mode {
            self.insert_blank_cells(w);
        }
        let row = self.cur_row;
        let col = self.cur_col;
        let style = self.style;
        let grid_row = &mut self.active_grid_mut()[row];
        Self::clear_cell_pair_at(grid_row, col);
        if w == 2 && col + 1 < cols {
            Self::clear_cell_pair_at(grid_row, col + 1);
            grid_row.cells[col] = TermCell {
                ch: c,
                extra: None,
                width: 2,
                style,
            };
            grid_row.cells[col + 1] = TermCell {
                ch: ' ',
                extra: None,
                width: 0,
                style,
            };
        } else {
            grid_row.cells[col] = TermCell {
                ch: c,
                extra: None,
                width: 1,
                style,
            };
        }
        if col + w >= cols {
            self.cur_col = cols - w;
            self.pending_wrap = true;
        } else {
            self.cur_col = col + w;
        }
    }

    fn insert_blank_cells(&mut self, n: usize) {
        let cols = self.cols as usize;
        let n = n.min(cols.saturating_sub(self.cur_col));
        if n == 0 {
            return;
        }
        let r = self.cur_row;
        let c = self.cur_col;
        let row = &mut self.active_grid_mut()[r];
        if c < cols && row.cells[c].width == 0 && c > 0 {
            row.cells[c - 1] = TermCell::default();
            row.cells[c] = TermCell::default();
        }
        let end = cols.min(row.cells.len());
        if end < row.cells.len() && row.cells[end].width == 0 {
            if end > 0 {
                row.cells[end - 1] = TermCell::default();
            }
            row.cells[end] = TermCell::default();
        }
        for _ in 0..n {
            row.cells.remove(end - 1);
            row.cells.insert(c, TermCell::default());
        }
        if end > 0 && row.cells[end - 1].width == 2 {
            row.cells[end - 1] = TermCell::default();
        }
    }

    fn delete_cells(&mut self, n: usize) {
        let cols = self.cols as usize;
        let n = n.min(cols.saturating_sub(self.cur_col));
        if n == 0 {
            return;
        }
        let r = self.cur_row;
        let c = self.cur_col;
        let row = &mut self.active_grid_mut()[r];
        if c < cols && row.cells[c].width == 0 && c > 0 {
            row.cells[c - 1] = TermCell::default();
        }
        let end = cols.min(row.cells.len());
        if end < row.cells.len() && row.cells[end].width == 0 {
            if end > 0 {
                row.cells[end - 1] = TermCell::default();
            }
            row.cells[end] = TermCell::default();
        }
        for _ in 0..n {
            if c < end {
                row.cells.remove(c);
                row.cells.insert(end - 1, TermCell::default());
            }
        }
        if c < row.cells.len() && row.cells[c].width == 0 {
            row.cells[c] = TermCell::default();
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let new_cols = cols.max(1) as usize;
        let new_rows = rows.max(1) as usize;
        let old_rows = self.rows as usize;
        if new_cols == self.cols as usize && new_rows == old_rows {
            return;
        }
        for r in &mut self.primary {
            r.resize_lossless(new_cols);
        }
        for r in &mut self.alt {
            r.resize(new_cols);
        }
        for r in &mut self.scrollback {
            r.resize_lossless(new_cols);
        }
        if new_rows < old_rows {
            let primary_cur = if !self.in_alt_screen {
                self.cur_row
            } else {
                self.saved_primary.as_ref().map_or(0, |s| s.row)
            };
            let max_drop = self
                .used_primary_rows_with(primary_cur)
                .saturating_sub(new_rows);
            let drop_primary = max_drop.min(old_rows - new_rows);
            for _ in 0..drop_primary {
                let removed = self.primary.remove(0);
                self.push_scrollback(removed);
            }
            self.primary.truncate(new_rows);
            self.alt.truncate(new_rows);
            if !self.in_alt_screen {
                self.cur_row = self.cur_row.saturating_sub(drop_primary);
            } else if let Some(saved) = &mut self.saved_primary {
                saved.row = saved.row.saturating_sub(drop_primary);
            }
        } else if new_rows > old_rows {
            let add = new_rows - old_rows;
            if !self.in_alt_screen {
                let pull = add.min(self.scrollback.len());
                for _ in 0..pull {
                    if let Some(row) = self.scrollback.pop_back() {
                        self.primary.insert(0, row);
                    }
                }
                self.cur_row += pull;
                while self.primary.len() < new_rows {
                    self.primary.push(Row::blank(new_cols));
                }
            } else {
                self.primary.resize_with(new_rows, || Row::blank(new_cols));
            }
            self.alt.resize_with(new_rows, || Row::blank(new_cols));
        }
        self.cols = new_cols as u16;
        self.rows = new_rows as u16;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.declrmm = false;
        self.scroll_left = 0;
        self.scroll_right = new_cols - 1;
        self.cur_row = self.cur_row.min(new_rows - 1);
        self.cur_col = self.cur_col.min(new_cols - 1);
        self.pending_wrap = false;
    }

    fn used_primary_rows(&self) -> usize {
        self.used_primary_rows_with(self.cur_row)
    }

    fn used_primary_rows_with(&self, cur_row: usize) -> usize {
        let mut last = cur_row;
        for (i, r) in self.primary.iter().enumerate() {
            if r.cells.iter().any(|c| !c.is_default_blank()) {
                last = last.max(i);
            }
        }
        let base = self.scrollback_dropped + self.scrollback.len() as u64;
        for z in &self.zones {
            for pos in [
                Some(z.prompt_start),
                z.input_start,
                z.output_start,
                z.output_end,
            ]
            .into_iter()
            .flatten()
            {
                if pos.row >= base {
                    last = last.max((pos.row - base) as usize);
                }
            }
        }
        (last + 1).clamp(1, self.rows as usize)
    }

    fn row_count(&self) -> usize {
        if self.in_alt_screen {
            self.rows as usize
        } else {
            self.scrollback.len() + self.used_primary_rows()
        }
    }

    fn row_at(&self, buf_row: usize) -> Option<&Row> {
        if self.in_alt_screen {
            return self.alt.get(buf_row);
        }
        if buf_row < self.scrollback.len() {
            self.scrollback.get(buf_row)
        } else {
            self.primary.get(buf_row - self.scrollback.len())
        }
    }

    /// Number of display cells to emit for `buf_row` (trims trailing default
    /// spaces while keeping styled spaces, the active `input_start` column,
    /// and the active cursor column).
    fn effective_cell_len(&self, buf_row: usize) -> usize {
        let Some(row) = self.row_at(buf_row) else {
            return 0;
        };
        let mut len = row.cells.len();
        while len > 0 && row.cells[len - 1].is_default_blank() {
            len -= 1;
        }
        if !self.in_alt_screen {
            let abs = self.scrollback_dropped + buf_row as u64;
            if buf_row == self.scrollback.len() + self.cur_row {
                len = len.max(self.cur_col.min(row.cells.len()));
            }
            if self.phase == Phase::Input
                && let Some(pos) = self.zones.last().and_then(|z| z.input_start)
                && pos.row == abs
            {
                len = len.max(pos.col.min(row.cells.len()));
            }
        }
        // Keep both halves of a trailing wide char intact, and trim any
        // trailing space that was only kept because of an earlier `len` jump.
        if len > 0 && len < row.cells.len() && row.cells[len].width == 0 {
            len += 1;
        }
        len
    }

    /// Lays the reported command line out the way the shell printed it: a
    /// buffer line per screen row, wrapping at `cols` from `first_col`.
    /// When `indent_continuations` is enabled (fish), lines after `\n` start
    /// at `first_col`. Returns the text, `cursor`'s offset within it, and for
    /// each line after the first whether it came from `\n` (not a soft wrap).
    fn wrap_cmd(&self, cmd: &str, first_col: usize, cursor: usize) -> (String, usize, Vec<bool>) {
        let cols = self.cols as usize;
        let cont = if self.indent_continuations {
            first_col.min(cols.saturating_sub(1))
        } else {
            0
        };
        let mut out = String::new();
        let mut used = first_col.min(cols);
        let mut at = 0;
        let mut mapped = None;
        let mut explicit = Vec::new();
        for (i, ch) in cmd.chars().enumerate() {
            let w = ch.width().unwrap_or(0);
            if ch != '\n' && w > 0 && used + w > cols {
                out.push('\n');
                at += 1;
                used = 0;
                explicit.push(false);
            }
            if i == cursor {
                mapped = Some(at);
            }
            out.push(ch);
            at += 1;
            if ch == '\n' {
                used = cont;
                explicit.push(true);
            } else {
                used += w;
            }
        }
        (out, mapped.unwrap_or(at), explicit)
    }

    fn continuation_indent(&self, buf_row: usize) -> usize {
        if !self.indent_continuations || self.in_alt_screen || self.phase != Phase::Input {
            return 0;
        }
        let Some((_, cmd)) = self.reported_cmd.as_ref() else {
            return 0;
        };
        let Some(pos) = self.zones.last().and_then(|z| z.input_start) else {
            return 0;
        };
        let Some(ir) = pos
            .row
            .checked_sub(self.scrollback_dropped)
            .map(|r| r as usize)
        else {
            return 0;
        };
        let indent = pos.col.min((self.cols as usize).saturating_sub(1));
        if buf_row <= ir || indent == 0 {
            return 0;
        }
        let (_, _, explicit) = self.wrap_cmd(cmd, pos.col, 0);
        let rel = buf_row - ir - 1;
        if explicit.get(rel).copied().unwrap_or(true) {
            indent
        } else {
            0
        }
    }

    fn project_text(&self, use_reported_cmd: bool) -> String {
        let total = self.row_count();
        let reported = if use_reported_cmd && !self.in_alt_screen && self.phase == Phase::Input {
            self.reported_cmd
                .as_ref()
                .zip(self.zones.last().and_then(|z| z.input_start))
                .and_then(|((_, cmd), pos)| {
                    pos.row
                        .checked_sub(self.scrollback_dropped)
                        .map(|r| (r as usize, pos.col, cmd.as_str()))
                })
        } else {
            None
        };
        let mut out = String::new();
        let limit = reported.map_or(total, |(ir, _, _)| (ir + 1).min(total));
        for r in 0..limit {
            if r > 0 {
                out.push('\n');
            }
            if let Some((ir, ic, cmd)) = reported
                && r == ir
            {
                if let Some(row) = self.row_at(r) {
                    let take = ic.min(row.cells.len());
                    for c in &row.cells[..take] {
                        c.append_to(&mut out);
                    }
                }
                out.push_str(&self.wrap_cmd(cmd, ic, 0).0);
                break;
            }
            let Some(row) = self.row_at(r) else { continue };
            let len = self.effective_cell_len(r);
            for c in &row.cells[..len] {
                c.append_to(&mut out);
            }
        }
        out
    }

    fn row_styles_from(
        &self,
        buf_row: usize,
        skip_cols: usize,
        line_len_chars: usize,
        normal: Style,
    ) -> Vec<Style> {
        let mut out = Vec::with_capacity(line_len_chars);
        if let Some(row) = self.row_at(buf_row) {
            let len = self.effective_cell_len(buf_row);
            let start = skip_cols.min(len);
            for cell in &row.cells[start..len] {
                let st = normal.overlaid(cell.style);
                let count = cell.char_count();
                for _ in 0..count {
                    if out.len() >= line_len_chars {
                        break;
                    }
                    out.push(st);
                }
            }
        }
        out.resize(line_len_chars, normal);
        out
    }

    fn term_pos_to_char(&self, text: &Rope, pos: TermPos) -> Option<usize> {
        if self.in_alt_screen {
            return None;
        }
        let buf_row = pos.row.checked_sub(self.scrollback_dropped)? as usize;
        if buf_row >= text.len_lines() {
            return Some(text.len_chars());
        }
        let line_start = text.line_to_char(buf_row);
        let line_end = crate::core::text::line_end(text, buf_row);
        let Some(row) = self.row_at(buf_row) else {
            return Some((line_start + pos.col).min(line_end));
        };
        let target_col = pos.col.min(row.cells.len());
        let mut chars = 0usize;
        for cell in &row.cells[..target_col] {
            chars += cell.char_count();
        }
        Some((line_start + chars).min(line_end))
    }

    fn cursor_char(&self, text: &Rope) -> usize {
        let buf_row = if self.in_alt_screen {
            self.cur_row
        } else {
            self.scrollback.len() + self.cur_row
        };
        if buf_row >= text.len_lines() {
            return text.len_chars();
        }
        let line_start = text.line_to_char(buf_row);
        let line_end = crate::core::text::line_end(text, buf_row);
        let Some(row) = self.row_at(buf_row) else {
            return line_start;
        };
        let target_col = self.cur_col.min(row.cells.len());
        let mut chars = 0usize;
        for cell in &row.cells[..target_col] {
            chars += cell.char_count();
        }
        (line_start + chars).min(line_end)
    }

    fn zone_ranges(&self, text: &Rope) -> Vec<ZoneRanges> {
        if self.in_alt_screen {
            return Vec::new();
        }
        let len = text.len_chars();
        let mut out = Vec::with_capacity(self.zones.len());
        for z in &self.zones {
            let p_start = if z.prompt_start.row < self.scrollback_dropped {
                0
            } else {
                self.term_pos_to_char(text, z.prompt_start)
                    .unwrap_or(len)
                    .min(len)
            };
            let i_start = z
                .input_start
                .and_then(|p| self.term_pos_to_char(text, p))
                .map(|c| c.clamp(p_start, len));
            let o_start = z
                .output_start
                .and_then(|p| self.term_pos_to_char(text, p))
                .map(|c| c.clamp(p_start, len));
            let cmd_end = match o_start {
                Some(os) => {
                    let mut end = os;
                    if end > p_start && text.char(end - 1) == '\n' {
                        end -= 1;
                    }
                    end.max(i_start.unwrap_or(p_start))
                }
                None => len,
            };
            let prompt = p_start..cmd_end.max(p_start);
            let command = i_start.map(|s| s..cmd_end.max(s));
            let (output_inner, output_outer) = match o_start {
                Some(os) => {
                    let raw_end = z
                        .output_end
                        .and_then(|p| self.term_pos_to_char(text, p))
                        .unwrap_or(len)
                        .clamp(os, len);
                    let mut inner_end = raw_end;
                    while inner_end > os && matches!(text.char(inner_end - 1), '\n' | '\r') {
                        inner_end -= 1;
                    }
                    if inner_end > os {
                        (Some(os..inner_end), Some(os..raw_end))
                    } else {
                        (None, None)
                    }
                }
                None => (None, None),
            };
            out.push(ZoneRanges {
                prompt,
                command,
                output_inner,
                output_outer,
                exit_code: z.exit_code,
            });
        }
        out
    }

    fn apply_sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.style = Style::default();
            return;
        }
        let mut iter = params.iter();
        while let Some(sub) = iter.next() {
            match sub[0] {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.reverse = true,
                9 => self.style.strikethrough = true,
                22 => self.style.bold = false,
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.reverse = false,
                29 => self.style.strikethrough = false,
                30..=37 => self.style.fg = Color::Indexed((sub[0] - 30) as u8),
                39 => self.style.fg = Color::Reset,
                40..=47 => self.style.bg = Color::Indexed((sub[0] - 40) as u8),
                49 => self.style.bg = Color::Reset,
                90..=97 => self.style.fg = Color::Indexed((sub[0] - 90 + 8) as u8),
                100..=107 => self.style.bg = Color::Indexed((sub[0] - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = sub[0] == 38;
                    if let Some(color) = parse_extended_color(sub, &mut iter) {
                        if is_fg {
                            self.style.fg = color;
                        } else {
                            self.style.bg = color;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_osc_133(&mut self, params: &[&[u8]]) {
        let Some(kind) = params.get(1).and_then(|b| std::str::from_utf8(b).ok()) else {
            return;
        };
        let pos = self.current_term_pos();
        match kind {
            "A" => {
                // Transient prompt repaints (e.g. fish + starship) emit A again
                // before any command started running: update that zone in place.
                if matches!(self.phase, Phase::Prompt | Phase::Input)
                    && let Some(last) = self.zones.last_mut()
                    && last.output_start.is_none()
                {
                    last.prompt_start = pos;
                    last.input_start = None;
                    self.phase = Phase::Prompt;
                    self.reported_cmd = None;
                    return;
                }
                if let Some(last) = self.zones.last_mut()
                    && last.output_start.is_some()
                    && last.output_end.is_none()
                {
                    last.output_end = Some(pos);
                }
                self.zones.push(Zone {
                    prompt_start: pos,
                    input_start: None,
                    output_start: None,
                    output_end: None,
                    exit_code: None,
                });
                self.phase = Phase::Prompt;
                self.reported_cmd = None;
            }
            "B" => {
                if let Some(last) = self.zones.last_mut()
                    && last.output_start.is_none()
                {
                    last.input_start = Some(pos);
                } else {
                    self.zones.push(Zone {
                        prompt_start: pos,
                        input_start: Some(pos),
                        output_start: None,
                        output_end: None,
                        exit_code: None,
                    });
                }
                self.phase = Phase::Input;
                self.reported_cmd = None;
            }
            "C" => {
                if let Some(last) = self.zones.last_mut() {
                    last.output_start = Some(pos);
                }
                self.phase = Phase::Running;
                self.reported_cmd = None;
            }
            "D" => {
                let code = params
                    .get(2)
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .and_then(|s| s.parse::<i32>().ok());
                if let Some(last) = self.zones.last_mut() {
                    if last.output_start.is_some() && last.output_end.is_none() {
                        last.output_end = Some(pos);
                    }
                    if code.is_some() {
                        last.exit_code = code;
                    }
                }
                self.phase = Phase::Done;
            }
            _ => {}
        }
    }

    fn handle_osc_1337(&mut self, params: &[&[u8]]) {
        let Some(arg) = params.get(1).and_then(|b| std::str::from_utf8(b).ok()) else {
            return;
        };
        if let Some(rest) = arg.strip_prefix("neo_cmd=") {
            // Remember anstyle_parse splits OSC payloads on `;` as well!
            // So `OSC 1337;neo_cmd=6;echo%20u` yields params[1]="neo_cmd=6" and params[2]="echo%20u".
            let (cur_s, enc) = match (rest.split_once(';'), params.get(2)) {
                (Some((c, e)), _) => (c, Some(e.to_string())),
                (None, Some(b)) => (rest, std::str::from_utf8(b).ok().map(|s| s.to_string())),
                (None, None) => return,
            };
            if let (Ok(cursor), Some(enc)) = (cur_s.parse::<usize>(), enc) {
                self.reported_cmd = Some((cursor, percent_decode(&enc)));
            }
        }
    }
}

impl Perform for ScreenState {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x08 => {
                self.pending_wrap = false;
                self.cur_col = self.cur_col.saturating_sub(1);
            }
            0x09 => {
                self.pending_wrap = false;
                let next = ((self.cur_col / 8) + 1) * 8;
                self.cur_col = next.min(self.cols as usize - 1);
            }
            0x0a..=0x0c => {
                self.pending_wrap = false;
                self.linefeed();
            }
            0x0d => {
                self.pending_wrap = false;
                self.cur_col = 0;
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        let Some(cmd) = params.first().and_then(|b| std::str::from_utf8(b).ok()) else {
            return;
        };
        match cmd {
            "0" | "2" => {
                if let Some(title) = params.get(1).and_then(|b| std::str::from_utf8(b).ok()) {
                    self.title = Some(title.to_string());
                }
            }
            "7" => {
                if let Some(uri) = params.get(1).and_then(|b| std::str::from_utf8(b).ok())
                    && let Some(path) = parse_osc7_uri(uri)
                {
                    self.cwd = Some(path);
                }
            }
            "133" | "633" => self.handle_osc_133(params),
            "1337" => self.handle_osc_1337(params),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: u8) {
        if ignore {
            return;
        }
        let first_nz = |idx: usize, default: usize| -> usize {
            params
                .iter()
                .nth(idx)
                .and_then(|s| s.first().copied())
                .filter(|&v| v != 0)
                .map_or(default, usize::from)
        };
        let first_z = |idx: usize, default: usize| -> usize {
            params
                .iter()
                .nth(idx)
                .and_then(|s| s.first().copied())
                .map_or(default, usize::from)
        };
        let cols = self.cols as usize;
        let rows = self.rows as usize;
        let private = intermediates == b"?";

        match (intermediates, action) {
            (b"", b'@') => {
                let n = first_nz(0, 1);
                self.insert_blank_cells(n);
            }
            (b"", b'A') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                let top = if self.cur_row >= self.scroll_top {
                    self.scroll_top
                } else {
                    0
                };
                self.cur_row = self.cur_row.saturating_sub(n).max(top);
            }
            (b"", b'B') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                let bot = if self.cur_row <= self.scroll_bottom {
                    self.scroll_bottom
                } else {
                    rows - 1
                };
                self.cur_row = (self.cur_row + n).min(bot);
            }
            (b"", b'C') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                self.cur_col = (self.cur_col + n).min(cols - 1);
            }
            (b"", b'D') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                self.cur_col = self.cur_col.saturating_sub(n);
            }
            (b"", b'E') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                self.cur_row = (self.cur_row + n).min(self.bottom_limit());
                self.cur_col = 0;
            }
            (b"", b'F') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                self.cur_row = self.cur_row.saturating_sub(n).max(self.top_limit());
                self.cur_col = 0;
            }
            (b"", b'G') => {
                let c = first_nz(0, 1) - 1;
                self.pending_wrap = false;
                self.cur_col = c.min(cols - 1);
            }
            (b"", b'H' | b'f') => {
                let r = first_nz(0, 1) - 1;
                let c = first_nz(1, 1) - 1;
                let target_r = if self.origin_mode {
                    self.scroll_top + r
                } else {
                    r
                };
                self.move_cursor(target_r, c);
            }
            (b"", b'I') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                let mut col = self.cur_col;
                for _ in 0..n {
                    col = ((col / 8) + 1) * 8;
                }
                self.cur_col = col.min(cols - 1);
            }
            (b"", b'J') => {
                self.pending_wrap = false;
                match first_z(0, 0) {
                    0 => {
                        self.clear_cells_range(self.cur_row, self.cur_col, usize::MAX);
                        for r in self.cur_row + 1..rows {
                            self.clear_cells_range(r, 0, usize::MAX);
                        }
                    }
                    1 => {
                        for r in 0..self.cur_row {
                            self.clear_cells_range(r, 0, usize::MAX);
                        }
                        self.clear_cells_range(self.cur_row, 0, self.cur_col + 1);
                    }
                    2 => {
                        for r in 0..rows {
                            self.clear_cells_range(r, 0, usize::MAX);
                        }
                        if !self.in_alt_screen {
                            let grid_base = self.scrollback_dropped + self.scrollback.len() as u64;
                            self.zones.retain(|z| z.prompt_start.row < grid_base);
                        }
                    }
                    3 if !self.in_alt_screen => {
                        self.scrollback_dropped += self.scrollback.len() as u64;
                        self.scrollback.clear();
                        self.prune_dropped_zones();
                    }
                    _ => {}
                }
            }
            (b"", b'K') => {
                self.pending_wrap = false;
                match first_z(0, 0) {
                    0 => self.clear_cells_range(self.cur_row, self.cur_col, usize::MAX),
                    1 => self.clear_cells_range(self.cur_row, 0, self.cur_col + 1),
                    2 => self.clear_cells_range(self.cur_row, 0, usize::MAX),
                    _ => {}
                }
            }
            (b"", b'L') => {
                if (self.scroll_top..=self.scroll_bottom).contains(&self.cur_row) {
                    let n = first_nz(0, 1).min(self.scroll_bottom - self.cur_row + 1);
                    let (row, bot) = (self.cur_row, self.scroll_bottom);
                    for _ in 0..n {
                        let grid = self.active_grid_mut();
                        grid.remove(bot);
                        grid.insert(row, Row::blank(cols));
                    }
                }
                self.pending_wrap = false;
            }
            (b"", b'M') => {
                if (self.scroll_top..=self.scroll_bottom).contains(&self.cur_row) {
                    let n = first_nz(0, 1).min(self.scroll_bottom - self.cur_row + 1);
                    let (row, bot) = (self.cur_row, self.scroll_bottom);
                    for _ in 0..n {
                        let grid = self.active_grid_mut();
                        grid.remove(row);
                        grid.insert(bot, Row::blank(cols));
                    }
                }
                self.pending_wrap = false;
            }
            (b"", b'P') => {
                let n = first_nz(0, 1);
                self.delete_cells(n);
                self.pending_wrap = false;
            }
            (b"", b'S') => self.scroll_up(first_nz(0, 1)),
            (b"", b'T') => self.scroll_down(first_nz(0, 1)),
            (b"", b'X') => {
                let n = first_nz(0, 1);
                self.clear_cells_range(self.cur_row, self.cur_col, self.cur_col + n);
            }
            (b"", b'Z') => {
                let n = first_nz(0, 1);
                self.pending_wrap = false;
                let mut col = self.cur_col;
                for _ in 0..n {
                    col = col.saturating_sub(1);
                    col = (col / 8) * 8;
                }
                self.cur_col = col;
            }
            (b"", b'b') => {
                let n = first_nz(0, 1).min(cols * rows);
                if let Some(ch) = self.last_char {
                    for _ in 0..n {
                        self.put_char(ch);
                    }
                }
            }
            (b"", b'd') => {
                let r = first_nz(0, 1) - 1;
                let target_r = if self.origin_mode {
                    self.scroll_top + r
                } else {
                    r
                };
                self.move_cursor(target_r, self.cur_col);
            }
            (b"", b'm') => self.apply_sgr(params),
            (b"", b'r') => {
                let top = first_nz(0, 1).saturating_sub(1);
                let bot = first_nz(1, rows).saturating_sub(1).min(rows - 1);
                if top < bot {
                    self.scroll_top = top;
                    self.scroll_bottom = bot;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = rows - 1;
                }
                self.move_cursor(self.top_limit(), 0);
            }
            (b"", b's') => {
                if self.declrmm {
                    let left = first_nz(0, 1).saturating_sub(1);
                    let right = first_nz(1, cols).saturating_sub(1).min(cols - 1);
                    if left < right {
                        self.scroll_left = left;
                        self.scroll_right = right;
                    } else {
                        self.scroll_left = 0;
                        self.scroll_right = cols - 1;
                    }
                    let col = if self.origin_mode {
                        self.scroll_left
                    } else {
                        0
                    };
                    self.move_cursor(self.top_limit(), col);
                } else {
                    self.save_cursor();
                }
            }
            (b"", b'u') => self.restore_cursor(),
            (b"", b'c') if first_z(0, 0) == 0 => {
                self.replies.push(b"\x1b[?62;22c".to_vec());
            }
            (b">", b'c') if first_z(0, 0) == 0 => {
                self.replies.push(b"\x1b[>0;10;1c".to_vec());
            }
            (b"", b'n') => match first_z(0, 0) {
                5 => self.replies.push(b"\x1b[0n".to_vec()),
                6 => self
                    .replies
                    .push(format!("\x1b[{};{}R", self.cur_row + 1, self.cur_col + 1).into_bytes()),
                _ => {}
            },
            (b"?", b'u') => self.replies.push(b"\x1b[?0u".to_vec()),
            (b"?$", b'p') if first_z(0, 0) == 69 => {
                let pm = if self.declrmm { 1 } else { 2 };
                self.replies.push(format!("\x1b[?69;{pm}$y").into_bytes());
            }
            (b">", b'q') if first_z(0, 0) == 0 => {
                self.replies.push(b"\x1bP>|neo 0.1\x1b\\".to_vec());
            }
            (b"", b't') if first_z(0, 0) == 18 => {
                self.replies
                    .push(format!("\x1b[8;{};{}t", self.rows, self.cols).into_bytes());
            }
            (b" ", b'q') => {
                self.cursor_shape = match first_z(0, 0) {
                    0..=2 => CursorShape::Block,
                    3..=4 => CursorShape::Underline,
                    5..=6 => CursorShape::Bar,
                    _ => self.cursor_shape,
                };
            }
            (b"", b'h' | b'l') => {
                let set = action == b'h';
                for sub in params.iter() {
                    if sub[0] == 4 {
                        self.insert_mode = set;
                    }
                }
            }
            (_, b'h' | b'l') if private => {
                let set = action == b'h';
                for sub in params.iter() {
                    match sub[0] {
                        1 => self.app_cursor = set,
                        6 => {
                            self.origin_mode = set;
                            self.move_cursor(self.top_limit(), 0);
                        }
                        7 => self.auto_wrap = set,
                        25 => self.cursor_visible = set,
                        69 => {
                            self.declrmm = set;
                            if !set {
                                self.scroll_left = 0;
                                self.scroll_right = cols - 1;
                            }
                        }
                        47 | 1047 => {
                            if set {
                                self.enter_alt_screen(false);
                            } else {
                                self.leave_alt_screen();
                            }
                        }
                        1048 => {
                            if set {
                                self.save_cursor();
                            } else {
                                self.restore_cursor();
                            }
                        }
                        1049 => {
                            if set {
                                self.save_cursor();
                                self.enter_alt_screen(true);
                            } else {
                                self.leave_alt_screen();
                                self.restore_cursor();
                            }
                        }
                        2004 => self.bracketed_paste = set,
                        1000 | 1002 | 1003 => {
                            if set {
                                self.mouse_mode = sub[0];
                            } else if self.mouse_mode == sub[0] {
                                self.mouse_mode = 0;
                            }
                        }
                        1006 => self.mouse_sgr = set,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        match (intermediates, byte) {
            (b"", b'7') => self.save_cursor(),
            (b"", b'8') => self.restore_cursor(),
            (b"", b'D') => {
                self.pending_wrap = false;
                self.linefeed();
            }
            (b"", b'E') => {
                self.pending_wrap = false;
                self.cur_col = 0;
                self.linefeed();
            }
            (b"", b'M') => {
                self.pending_wrap = false;
                self.reverse_index();
            }
            (b"", b'c') => self.reset(),
            (b"", b'=') => self.app_keypad = true,
            (b"", b'>') => self.app_keypad = false,
            (b"(", b'0') => self.dec_line_drawing = true,
            (b"(", b'B') => self.dec_line_drawing = false,
            _ => {}
        }
    }
}

fn parse_extended_color<'a>(
    first: &[u16],
    iter: &mut impl Iterator<Item = &'a [u16]>,
) -> Option<Color> {
    if first.len() >= 3 && first[1] == 5 {
        return Some(Color::Indexed(first[2] as u8));
    }
    if first.len() >= 5 && first[1] == 2 {
        let (r, g, b) = if first.len() >= 6 {
            (first[3], first[4], first[5])
        } else {
            (first[2], first[3], first[4])
        };
        return Some(Color::Rgb(r as u8, g as u8, b as u8));
    }
    let kind = iter.next()?[0];
    match kind {
        5 => {
            let idx = iter.next()?[0];
            Some(Color::Indexed(idx as u8))
        }
        2 => {
            let r = iter.next()?[0] as u8;
            let g = iter.next()?[0] as u8;
            let b = iter.next()?[0] as u8;
            Some(Color::Rgb(r, g, b))
        }
        _ => None,
    }
}

fn map_dec_line_drawing(c: char) -> char {
    match c {
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'q' => '─',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        _ => c,
    }
}

fn parse_osc7_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (_, path) = rest.split_once('/')?;
    let decoded = percent_decode(path);
    Some(PathBuf::from(format!("/{decoded}")))
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_wrap_does_not_double_newline() {
        let mut s = Screen::new(4, 3);
        s.feed(b"abcd");
        assert_eq!(s.state.cur_row, 0);
        assert_eq!(s.state.cur_col, 3);
        assert!(s.state.pending_wrap);
        assert_eq!(s.project_text(false), "abcd");
        s.feed(b"e");
        assert_eq!(s.state.cur_row, 1);
        assert_eq!(s.state.cur_col, 1);
        assert_eq!(s.project_text(false), "abcd\ne");
    }

    #[test]
    fn wide_chars_and_overwrite() {
        let mut s = Screen::new(6, 2);
        s.feed("a世b".as_bytes());
        assert_eq!(s.project_text(false), "a世b");
        assert_eq!(s.state.primary[0].cells[1].width, 2);
        assert_eq!(s.state.primary[0].cells[2].width, 0);
        // Overwrite continuation half of '世' clears both cells -> "a x b".
        // At row 0 col 2 (1-based `1;3H`), cell 1 becomes ' ', cell 2 becomes 'x',
        // followed by 'b' at col 3!
        s.feed(b"\x1b[1;3Hx");
        assert_eq!(s.project_text(false), "a xb");
    }

    #[test]
    fn sgr_colors_both_semicolon_and_colon() {
        let mut s = Screen::new(20, 2);
        s.feed(b"\x1b[38;2;1;2;3;48;5;200;1mAB\x1b[0m \x1b[38:2::4:5:6mC\x1b[0m");
        let text = Rope::from_str(&s.project_text(false));
        let styles = s.row_styles(0, text.len_chars(), Style::default());
        assert_eq!(styles[0].fg, Color::Rgb(1, 2, 3));
        assert_eq!(styles[0].bg, Color::Indexed(200));
        assert!(styles[0].bold);
        assert_eq!(styles[2], Style::default());
        assert_eq!(styles[3].fg, Color::Rgb(4, 5, 6));
    }

    #[test]
    fn alt_screen_preserves_primary_and_scrollback() {
        let mut s = Screen::new(20, 3);
        s.feed(b"line1\r\nline2\r\nline3\r\nline4\r\n");
        let sb_before = s.scrollback_len();
        assert!(sb_before >= 1);
        s.feed(b"\x1b[?1049h\x1b[1;1HTOP_APP");
        assert!(s.in_alt_screen());
        assert_eq!(
            s.project_text(false),
            "TOP_APP             \n                    \n                    "
                .lines()
                .map(|l| l.trim_end())
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert_eq!(s.scrollback_len(), sb_before);
        s.feed(b"\x1b[?1049l");
        assert!(!s.in_alt_screen());
        let text = s.project_text(false);
        assert!(text.contains("line1"));
        assert!(text.contains("line4"));
    }

    #[test]
    fn styled_trailing_spaces_preserved() {
        let mut s = Screen::new(6, 2);
        s.feed(b"\x1b[44mhi    \x1b[0m");
        assert_eq!(s.project_text(false), "hi    ");
    }

    #[test]
    fn osc_133_zones_and_transient_repaint_and_ghost_strip() {
        let mut s = Screen::new(40, 10);
        // Transient prompt A -> repaint A -> B -> input + ghost -> C -> out -> D
        s.feed(b"\x1b]133;A\x1b\\old_prompt\r\x1b[K\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo hi");
        assert_eq!(s.zones().len(), 1);
        assert_eq!(s.phase(), Phase::Input);
        s.feed(b"\r\n\x1b]133;C\x1b\\hi\r\n\x1b]133;D;0\x1b\\");
        s.feed(b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo u\x1b[90mniquetest\x1b[0m\x1b[10D");
        assert_eq!(s.zones().len(), 2);
        // Without reported_cmd, ghost text appears in raw screen.
        assert!(s.project_text(false).contains("uniquetest"));
        // With neo_cmd report, Normal-mode projection strips ghost text cleanly.
        s.feed(b"\x1b]1337;neo_cmd=6;echo%20u\x1b\\");
        let clean = s.project_text(true);
        assert!(!clean.contains("uniquetest"));
        assert!(clean.ends_with("$ echo u"));

        let rope = Rope::from_str(&clean);
        let zr = s.zone_ranges(&rope);
        assert_eq!(zr.len(), 2);
        assert_eq!(
            rope.slice(zr[0].command.clone().unwrap()).to_string(),
            "echo hi"
        );
        assert_eq!(
            rope.slice(zr[0].output_inner.clone().unwrap()).to_string(),
            "hi"
        );
        assert_eq!(zr[0].exit_code, Some(0));
        assert_eq!(
            rope.slice(zr[1].command.clone().unwrap()).to_string(),
            "echo u"
        );
        assert!(zr[1].output_inner.is_none());
    }

    #[test]
    fn reported_cmd_wraps_like_the_screen() {
        let mut s = Screen::new(10, 6);
        s.feed(b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo abcdefghijklmnop");
        let raw = s.project_text(false);
        assert_eq!(raw, "$ echo abc\ndefghijklm\nnop");
        s.feed(b"\x1b]1337;neo_cmd=21;echo%20abcdefghijklmnop\x1b\\");
        assert_eq!(s.project_text(true), raw);
        // The reported cursor now counts the command's inserted line breaks.
        assert_eq!(s.reported_cmd().unwrap().0, 23);
    }

    #[test]
    fn queries_generate_expected_replies() {
        let mut s = Screen::new(80, 24);
        s.feed(b"\x1b[3;5H\x1b[c\x1b[6n\x1b[?u\x1b[>0q\x1b[18t");
        assert_eq!(
            s.take_replies(),
            vec![
                b"\x1b[?62;22c".to_vec(),
                b"\x1b[3;5R".to_vec(),
                b"\x1b[?0u".to_vec(),
                b"\x1bP>|neo 0.1\x1b\\".to_vec(),
                b"\x1b[8;24;80t".to_vec(),
            ]
        );
    }

    #[test]
    fn resize_scrollback_pull_and_push() {
        let mut s = Screen::new(10, 4);
        s.feed(b"a\r\nb\r\nc\r\nd\r\ne");
        assert_eq!(s.scrollback_len(), 1);
        s.resize(10, 2);
        assert_eq!(s.scrollback_len(), 3);
        s.resize(10, 5);
        assert_eq!(s.scrollback_len(), 0);
        let txt = s.project_text(false);
        assert_eq!(txt, "a\nb\nc\nd\ne");
    }

    #[test]
    fn narrow_and_widen_preserves_scrollback_and_primary_text_and_styles() {
        let mut s = Screen::new(20, 3);
        // Line 0 goes into scrollback; lines 1-2 stay in primary.
        // Wide char '世' sits at cols 9..11, straddling a narrow width of 10.
        s.feed(
            "\x1b[31m012345678世ABCDEFGHI\x1b[0m\r\n\
             \x1b[32mabcdefghijklmnopqrst\x1b[0m\r\n\
             \x1b[34mLINE_TWO_OVERFLOW_XY\x1b[0m\r\n\
             $ "
            .as_bytes(),
        );
        assert_eq!(s.scrollback_len(), 1);
        let before_text = s.project_text(false);
        let before_lines: Vec<&str> = before_text.lines().collect();
        let before_s0 = s.row_styles(0, before_lines[0].chars().count(), Style::default());
        let before_s1 = s.row_styles(1, before_lines[1].chars().count(), Style::default());
        let before_s2 = s.row_styles(2, before_lines[2].chars().count(), Style::default());

        // Narrow both width and height (pushes line 1 into scrollback).
        s.resize(10, 2);
        assert_eq!(s.project_text(false), before_text);
        let narrow_lines: Vec<&str> = before_text.lines().collect();
        assert_eq!(
            s.row_styles(0, narrow_lines[0].chars().count(), Style::default()),
            before_s0
        );
        assert_eq!(
            s.row_styles(1, narrow_lines[1].chars().count(), Style::default()),
            before_s1
        );
        assert_eq!(
            s.row_styles(2, narrow_lines[2].chars().count(), Style::default()),
            before_s2
        );

        // Grow height while still narrow (pulls scrollback back into primary).
        s.resize(10, 6);
        assert_eq!(s.scrollback_len(), 0);
        assert_eq!(s.project_text(false), before_text);
        assert_eq!(
            s.row_styles(0, narrow_lines[0].chars().count(), Style::default()),
            before_s0
        );

        // Widen back to 20 cols: everything must remain identical.
        s.resize(20, 3);
        assert_eq!(s.project_text(false), before_text);
        assert_eq!(
            s.row_styles(0, before_lines[0].chars().count(), Style::default()),
            before_s0
        );
        assert_eq!(
            s.row_styles(1, before_lines[1].chars().count(), Style::default()),
            before_s1
        );
        assert_eq!(
            s.row_styles(2, before_lines[2].chars().count(), Style::default()),
            before_s2
        );
    }

    #[test]
    fn narrow_during_alt_screen_preserves_primary_rows() {
        let mut s = Screen::new(20, 4);
        s.feed(b"row0_xxxxxxxxxxxxxxx\r\nrow1_yyyyyyyyyyyyyyy\r\nrow2_zzzzzzzzzzzzzzz\r\nrow3_wwwwwwwwwwwwwww");
        s.feed(b"\x1b[?1049h\x1b[1;1HALT_SCREEN_12345678");
        s.resize(10, 2);
        // Alt screen truncates strictly to the new width.
        assert_eq!(s.project_text(false), "ALT_SCREEN\n");
        s.feed(b"\x1b[?1049l");
        let after = s.project_text(false);
        assert!(after.contains("row0_xxxxxxxxxxxxxxx"), "{after:?}");
        assert!(after.contains("row1_yyyyyyyyyyyyyyy"), "{after:?}");
        assert!(after.contains("row2_zzzzzzzzzzzzzzz"), "{after:?}");
        assert!(after.contains("row3_wwwwwwwwwwwwwww"), "{after:?}");
    }

    #[test]
    fn erase_to_eol_clears_hidden_overflow_without_styled_tail() {
        let mut s = Screen::new(20, 2);
        s.feed(b"0123456789abcdefghij\r\nOLD_OVERFLOW_1234567");
        s.resize(10, 2);
        // ECH (`\x1b[X`) inside row 0 leaves overflow intact.
        s.feed(b"\x1b[1;1H\x1b[2X");
        assert_eq!(
            s.project_text(false).lines().next().unwrap(),
            "  23456789abcdefghij"
        );
        // EL (`\x1b[K`) with a background color drops hidden overflow instead of leaving stale text or styled spaces past cols.
        s.feed(b"\x1b[2;1H\x1b[44m$ \x1b[K\x1b[0m");
        assert_eq!(s.project_text(false).lines().nth(1).unwrap(), "$         ");
        s.resize(20, 2);
        assert_eq!(s.project_text(false).lines().nth(1).unwrap(), "$         ");
        // Row 0 still has its overflow.
        assert_eq!(
            s.project_text(false).lines().next().unwrap(),
            "  23456789abcdefghij"
        );
    }

    #[test]
    fn declrmm_and_decslrm_scroll_only_margin_band_and_reply_to_decrqm() {
        let mut s = Screen::new(8, 4);
        s.feed(b"\x1b[?69$p");
        assert_eq!(s.take_replies(), vec![b"\x1b[?69;2$y".to_vec()]);

        s.feed(b"\x1b[1;1H00AAAA11\r\n00BBBB11\r\n00CCCC11\r\n00DDDD11");
        s.feed(b"\x1b[?69h\x1b[?69$p");
        assert_eq!(s.take_replies(), vec![b"\x1b[?69;1$y".to_vec()]);

        s.feed(b"\x1b[3;6s\x1b[1;4r\x1b[1S\x1b[r\x1b[s\x1b[?69l");
        assert_eq!(
            s.project_text(false),
            "00BBBB11\n00CCCC11\n00DDDD11\n00    11"
        );
        // Save/restore cursor still works once `?69l` turned off DECLRMM.
        s.feed(b"\x1b[2;3H\x1b[s\x1b[4;1H\x1b[uZ");
        assert_eq!(s.row_at(1).unwrap().cells[2].ch, 'Z');
    }

    #[test]
    fn margin_scroll_by_whole_region_does_not_underflow() {
        let mut s = Screen::new(12, 1);
        s.feed(b"abcdefghijkl");
        s.feed(b"\x1b[?69h\x1b[2;10s\x1b[1;1H\x1b[9S\n");
        assert_eq!(s.project_text(false), "a         kl");
    }

    #[test]
    fn random_csi_sequences_never_panic() {
        const FINALS: &[u8] = b"@ABCDEFGHIJKLMPSTXZ`abcdefghlmnqrsu";
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |m: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % m
        };
        let mut s = Screen::new(80, 24);
        for _ in 0..20_000 {
            let mut seq = b"\x1b[".to_vec();
            if next(4) == 0 {
                seq.push(b'?');
            }
            for i in 0..next(4) {
                if i > 0 {
                    seq.push(b';');
                }
                let v = match next(3) {
                    0 => next(4),
                    1 => next(30),
                    _ => next(70_000),
                };
                seq.extend(v.to_string().bytes());
            }
            seq.push(FINALS[next(FINALS.len() as u64) as usize]);
            match next(4) {
                0 => seq.push(b'\n'),
                1 => seq.extend(b"x\xcc\x81"),
                _ => {}
            }
            s.feed(&seq);
        }
    }

    #[test]
    fn combining_marks_are_capped_per_cell() {
        let mut s = Screen::new(10, 2);
        s.feed(b"a");
        let marks = "\u{301}".repeat(200_000);
        let start = std::time::Instant::now();
        s.feed(marks.as_bytes());
        // Generous for debug builds under a parallel test run; uncapped is quadratic.
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        let extra = s.row_at(0).unwrap().cells[0].extra.clone().unwrap();
        assert!(extra.chars().count() <= 16);
    }
}
