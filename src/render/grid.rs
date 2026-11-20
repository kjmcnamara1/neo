use crate::core::visual::layout_line;
use crate::render::style::Style;
use serde::{Deserialize, Serialize};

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
            self.cells[i].symbol = symbol.to_string();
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
}
