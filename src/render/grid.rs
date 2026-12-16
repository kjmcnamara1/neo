use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::core::layout::Rect;
use crate::core::visual::layout_line;
use crate::render::style::Style;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrollOp {
    pub rect: Rect,
    /// Positive = content moves up (`SU`); negative = content moves down (`SD`).
    pub by: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollRegion {
    /// Full body rect of the scrollable region.
    pub rect: Rect,
    /// Text-only band (excluding gutter and scrollbar) used to match scrolled lines.
    pub text_rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    pub symbol: String,
    pub style: Style,
}

impl Cell {
    fn blank() -> Cell {
        Cell {
            symbol: " ".into(),
            style: Style::default(),
        }
    }

    /// Exposed-row placeholder that never equals a sanitized cell, so
    /// `diff` always redraws newly revealed lines after a scroll.
    pub fn sentinel() -> Cell {
        Cell {
            symbol: "\0".into(),
            style: Style::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellUpdate {
    pub x: u16,
    pub y: u16,
    pub cell: Cell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    pub width: u16,
    pub height: u16,
    cells: Vec<Cell>,
}

impl Grid {
    pub fn new(width: u16, height: u16) -> Grid {
        Grid {
            width,
            height,
            cells: vec![Cell::blank(); width as usize * height as usize],
        }
    }

    fn index(&self, x: u16, y: u16) -> Option<usize> {
        (x < self.width && y < self.height).then(|| y as usize * self.width as usize + x as usize)
    }

    /// Panics if out of bounds; callers pass in-range coordinates.
    pub fn get(&self, x: u16, y: u16) -> &Cell {
        let i = self.index(x, y).expect("Grid::get out of bounds");
        &self.cells[i]
    }

    /// Sets the symbol and resets the style. Silently ignores out-of-bounds writes.
    pub fn set(&mut self, x: u16, y: u16, symbol: &str) {
        if let Some(i) = self.index(x, y) {
            // Reuse the cell's buffer: a fresh String per write dominated render time.
            let s = &mut self.cells[i].symbol;
            s.clear();
            s.push_str(symbol);
            self.cells[i].style = Style::default();
        }
    }

    /// Silently ignores out-of-bounds writes.
    pub fn set_style(&mut self, x: u16, y: u16, style: Style) {
        if let Some(i) = self.index(x, y) {
            self.cells[i].style = style;
        }
    }

    pub fn put(&mut self, x: u16, y: u16, symbol: &str, style: Style) {
        self.set(x, y, symbol);
        self.set_style(x, y, style);
    }

    pub fn put_line(
        &mut self,
        x: u16,
        y: u16,
        max_width: u16,
        text: &str,
        style: Style,
        tab_width: usize,
    ) {
        if y >= self.height || x >= self.width {
            return;
        }
        let limit = (max_width as usize).min((self.width - x) as usize);
        let mut col = 0usize;
        for g in layout_line(text, tab_width) {
            if col + g.width > limit {
                // Out of room (or a truncated tab/wide glyph): the trailing
                // clear below blanks the remainder.
                break;
            }
            if g.symbol.chars().all(|c| c == ' ') {
                // A tab (or a plain space): one blank cell per column.
                for c in 0..g.width {
                    self.put(x + (col + c) as u16, y, " ", style);
                }
            } else {
                self.put(x + col as u16, y, &g.symbol, style);
                for c in 1..g.width {
                    self.put(x + (col + c) as u16, y, "", style);
                }
            }
            col += g.width;
        }
        // Clear the rest of the span so stale content never lingers.
        for c in col..limit {
            self.put(x + c as u16, y, " ", style);
        }
    }

    pub fn diff(&self, prev: &Grid) -> Vec<CellUpdate> {
        let same_size = self.width == prev.width && self.height == prev.height;
        let mut out = Vec::new();
        for y in 0..self.height {
            for x in 0..self.width {
                let cell = self.get(x, y);
                if !same_size || prev.get(x, y) != cell {
                    out.push(CellUpdate {
                        x,
                        y,
                        cell: cell.clone(),
                    });
                }
            }
        }
        out
    }

    pub fn lines(&self) -> Vec<String> {
        (0..self.height)
            .map(|y| {
                (0..self.width)
                    .map(|x| self.get(x, y).symbol.as_str())
                    .collect()
            })
            .collect()
    }

    /// Shifts cells inside `rect` vertically (`by > 0` moves content up)
    /// and fills the newly exposed rows with `Cell::sentinel()`.
    pub fn shift(&mut self, rect: Rect, by: i16) {
        if by == 0 || rect.width == 0 || rect.height == 0 {
            return;
        }
        let x0 = rect.x.min(self.width);
        let x1 = (rect.x as u32 + rect.width as u32).min(self.width as u32) as u16;
        let y0 = rect.y.min(self.height);
        let y1 = (rect.y as u32 + rect.height as u32).min(self.height as u32) as u16;
        let w = (x1 - x0) as usize;
        let h = (y1 - y0) as usize;
        if w == 0 || h == 0 {
            return;
        }
        let n = (by.unsigned_abs() as usize).min(h);
        let stride = self.width as usize;
        let sentinel = Cell::sentinel();
        if by > 0 {
            for r in 0..(h - n) {
                let dst = (y0 as usize + r) * stride + x0 as usize;
                let src = (y0 as usize + r + n) * stride + x0 as usize;
                for c in 0..w {
                    self.cells[dst + c] = self.cells[src + c].clone();
                }
            }
            for r in (h - n)..h {
                let dst = (y0 as usize + r) * stride + x0 as usize;
                for c in 0..w {
                    self.cells[dst + c] = sentinel.clone();
                }
            }
        } else {
            for r in (n..h).rev() {
                let dst = (y0 as usize + r) * stride + x0 as usize;
                let src = (y0 as usize + r - n) * stride + x0 as usize;
                for c in 0..w {
                    self.cells[dst + c] = self.cells[src + c].clone();
                }
            }
            for r in 0..n {
                let dst = (y0 as usize + r) * stride + x0 as usize;
                for c in 0..w {
                    self.cells[dst + c] = sentinel.clone();
                }
            }
        }
    }
}

fn row_band_hash(grid: &Grid, y: u16, x0: u16, w: u16) -> u64 {
    let mut h = DefaultHasher::new();
    for x in x0..x0 + w {
        let cell = grid.get(x, y);
        cell.symbol.hash(&mut h);
        cell.style.hash(&mut h);
    }
    h.finish()
}

fn row_band_eq(a: &Grid, ay: u16, b: &Grid, by: u16, x0: u16, w: u16) -> bool {
    (x0..x0 + w).all(|x| a.get(x, ay) == b.get(x, by))
}

#[allow(clippy::too_many_arguments)]
fn count_band_matches(
    old: &Grid,
    old_hashes: &[u64],
    new: &Grid,
    new_hashes: &[u64],
    y0: u16,
    x0: u16,
    w: u16,
    shift: isize,
) -> usize {
    let h = new_hashes.len() as isize;
    let mut matches = 0usize;
    for ny in 0..h {
        let oy = ny + shift;
        if (0..h).contains(&oy)
            && new_hashes[ny as usize] == old_hashes[oy as usize]
            && row_band_eq(new, y0 + ny as u16, old, y0 + oy as u16, x0, w)
        {
            matches += 1;
        }
    }
    matches
}

/// Detects vertical scroll shifts within candidate tiled pane regions.
pub fn detect_scroll_ops(
    old: &Grid,
    new: &Grid,
    regions: &[ScrollRegion],
    allow_margins: bool,
) -> Vec<ScrollOp> {
    if old.width != new.width || old.height != new.height {
        return Vec::new();
    }
    let mut ops = Vec::new();
    for region in regions {
        let rect = region.rect;
        if rect.height < 3
            || rect.width == 0
            || rect.right() > new.width as u32
            || rect.bottom() > new.height as u32
        {
            continue;
        }
        let full_width = rect.x == 0 && rect.width == new.width;
        if !allow_margins && !full_width {
            continue;
        }
        let text = if region.text_rect.width > 0
            && region.text_rect.y == rect.y
            && region.text_rect.height == rect.height
            && region.text_rect.x >= rect.x
            && region.text_rect.right() <= rect.right()
        {
            region.text_rect
        } else {
            rect
        };
        let h = rect.height as usize;
        let old_hashes: Vec<u64> = (0..rect.height)
            .map(|r| row_band_hash(old, rect.y + r, text.x, text.width))
            .collect();
        let new_hashes: Vec<u64> = (0..rect.height)
            .map(|r| row_band_hash(new, rect.y + r, text.x, text.width))
            .collect();

        let same_zero = count_band_matches(
            old,
            &old_hashes,
            new,
            &new_hashes,
            rect.y,
            text.x,
            text.width,
            0,
        );
        if same_zero == h {
            continue;
        }

        let mut best_by: isize = 0;
        let mut best_matches: usize = same_zero;
        for mag in 1..(h as isize) {
            for sign in [1isize, -1] {
                let by = mag * sign;
                let matches = count_band_matches(
                    old,
                    &old_hashes,
                    new,
                    &new_hashes,
                    rect.y,
                    text.x,
                    text.width,
                    by,
                );
                if matches > best_matches {
                    best_matches = matches;
                    best_by = by;
                }
            }
        }
        if best_by == 0 || best_matches <= same_zero || best_matches * 2 < h {
            continue;
        }

        let op_rect = if allow_margins && text != rect {
            // If the non-text margin (e.g. `number` gutter) also shifted, scroll
            // `rect` so line numbers shift with the text; if it stayed fixed or
            // changed independently (e.g. `relativenumber`), shift only `text`.
            let left_w = text.x - rect.x;
            let mut margin_shifted = 0usize;
            let mut margin_zero = 0usize;
            if left_w > 0 {
                for ny in 0..(h as isize) {
                    if row_band_eq(
                        new,
                        rect.y + ny as u16,
                        old,
                        rect.y + ny as u16,
                        rect.x,
                        left_w,
                    ) {
                        margin_zero += 1;
                    }
                    let oy = ny + best_by;
                    if (0..(h as isize)).contains(&oy)
                        && row_band_eq(
                            new,
                            rect.y + ny as u16,
                            old,
                            rect.y + oy as u16,
                            rect.x,
                            left_w,
                        )
                    {
                        margin_shifted += 1;
                    }
                }
            }
            if left_w == 0 || margin_shifted > margin_zero {
                rect
            } else {
                text
            }
        } else {
            rect
        };
        if !allow_margins && !(op_rect.x == 0 && op_rect.width == new.width) {
            continue;
        }
        ops.push(ScrollOp {
            rect: op_rect,
            by: best_by as i16,
        });
    }
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_expand_to_four() {
        let mut g = Grid::new(8, 1);
        g.put_line(0, 0, 8, "\tx", Style::default(), 4);
        assert_eq!(g.lines()[0], "    x   ");
    }

    #[test]
    fn control_chars_sanitized() {
        let mut g = Grid::new(6, 1);
        g.put_line(0, 0, 6, "a\x1b[2Jb", Style::default(), 4);
        assert_eq!(g.lines()[0], "a�[2Jb");
        assert!(
            g.cells
                .iter()
                .all(|c| !c.symbol.chars().any(|ch| ch.is_control()))
        );
    }

    #[test]
    fn zero_width_graphemes_sanitized() {
        let mut g = Grid::new(3, 1);
        g.put_line(0, 0, 3, "\u{feff}x", Style::default(), 4);
        assert_eq!(g.lines()[0], "�x ");
        let mut g = Grid::new(3, 1);
        g.put_line(0, 0, 3, "a\u{202e}b", Style::default(), 4);
        assert_eq!(g.lines()[0], "a�b");
    }

    #[test]
    fn c1_and_del_sanitized() {
        let mut g = Grid::new(3, 1);
        g.put_line(0, 0, 3, "\x7f\u{9b}\0", Style::default(), 4);
        assert_eq!(g.lines()[0], "���");
    }

    #[test]
    fn wide_char_truncated_at_edge() {
        let mut g = Grid::new(3, 1);
        g.put_line(0, 0, 3, "ab界", Style::default(), 4);
        assert_eq!(g.lines()[0], "ab ");
    }

    #[test]
    fn wide_char_has_continuation() {
        let mut g = Grid::new(4, 1);
        g.put_line(0, 0, 4, "界x", Style::default(), 4);
        assert_eq!(g.get(1, 0).symbol, "");
        assert_eq!(g.lines()[0], "界x ");
    }

    #[test]
    fn diff_reports_only_changes() {
        let a = Grid::new(3, 2);
        let mut b = a.clone();
        b.set(2, 1, "z");
        assert_eq!(
            b.diff(&a),
            vec![CellUpdate {
                x: 2,
                y: 1,
                cell: Cell {
                    symbol: "z".into(),
                    style: Style::default()
                }
            }]
        );
    }

    #[test]
    fn diff_size_change_is_full() {
        assert_eq!(Grid::new(3, 2).diff(&Grid::new(2, 2)).len(), 6);
    }

    #[test]
    fn out_of_bounds_writes_are_clipped() {
        let mut g = Grid::new(2, 1);
        g.set(5, 5, "x");
        g.put_line(1, 0, 10, "abc", Style::default(), 4);
        g.put_line(9, 9, 3, "abc", Style::default(), 4);
        assert_eq!(g.lines()[0], " a");
    }

    fn grid_from_rows(rows: &[&str]) -> Grid {
        let w = rows[0].chars().count() as u16;
        let h = rows.len() as u16;
        let mut g = Grid::new(w, h);
        for (y, row) in rows.iter().enumerate() {
            g.put_line(0, y as u16, w, row, Style::default(), 4);
        }
        g
    }

    #[test]
    fn grid_shift_moves_rows_and_marks_exposed_with_sentinel() {
        let base = grid_from_rows(&["aaaa", "bbbb", "cccc", "dddd", "eeee"]);
        let mut up = base.clone();
        let rect = Rect {
            x: 1,
            y: 1,
            width: 2,
            height: 3,
        };
        up.shift(rect, 1);
        // Outside rect untouched; inside rect shifted up and exposed row got sentinel.
        assert_eq!(up.get(1, 1).symbol, "c");
        assert_eq!(up.get(1, 2).symbol, "d");
        assert_eq!(up.get(1, 3), &Cell::sentinel());
        assert_eq!(up.get(0, 1).symbol, "b");
        assert_eq!(up.get(3, 2).symbol, "c");

        let mut down = base;
        down.shift(rect, -1);
        assert_eq!(down.get(1, 1), &Cell::sentinel());
        assert_eq!(down.get(1, 2).symbol, "b");
        assert_eq!(down.get(1, 3).symbol, "c");
        // Diff treats exposed sentinel cells as changed even against blank new cells.
        let mut blank_new = Grid::new(4, 5);
        blank_new.put_line(0, 0, 4, "aaaa", Style::default(), 4);
        assert!(blank_new.diff(&up).iter().any(|u| u.y == 3 && u.x == 1));
    }

    #[test]
    fn detect_scroll_ops_handles_vsplit_and_relativenumber() {
        // Two vertical splits separated by column 4 (`|`): left scrolls up by 1, right stays fixed.
        let old = grid_from_rows(&[" 1 a│R0", " 2 b│R1", " 3 c│R2", " 4 d│R3", " 5 e│R4"]);
        // `relativenumber`: gutter resets on same rows, text shifts up 1.
        let new_rel = grid_from_rows(&[" 1 b│R0", " 2 c│R1", " 3 d│R2", " 4 e│R3", " 5 f│R4"]);
        let left_full = Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 5,
        };
        let left_text = Rect {
            x: 3,
            y: 0,
            width: 1,
            height: 5,
        };
        let right_rect = Rect {
            x: 5,
            y: 0,
            width: 2,
            height: 5,
        };
        let regions = [
            ScrollRegion {
                rect: left_full,
                text_rect: left_text,
            },
            ScrollRegion {
                rect: right_rect,
                text_rect: right_rect,
            },
        ];

        // Without DECLRMM margins, narrow vsplits emit no scroll ops.
        assert!(detect_scroll_ops(&old, &new_rel, &regions, false).is_empty());

        // With DECLRMM + fixed relativenumber gutter, only left text_rect emits `by: 1`.
        let ops = detect_scroll_ops(&old, &new_rel, &regions, true);
        assert_eq!(
            ops,
            vec![ScrollOp {
                rect: left_text,
                by: 1,
            }]
        );

        // When gutter numbers move WITH text (normal number mode), full `left_full` is shifted.
        let new_abs = grid_from_rows(&[" 2 b│R0", " 3 c│R1", " 4 d│R2", " 5 e│R3", " 6 f│R4"]);
        let ops_abs = detect_scroll_ops(&old, &new_abs, &regions, true);
        assert_eq!(
            ops_abs,
            vec![ScrollOp {
                rect: left_full,
                by: 1,
            }]
        );
    }
}
