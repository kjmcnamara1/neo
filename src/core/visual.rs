use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// One rendered grapheme: the char range it covers (relative to the line),
/// its starting column, display width and the symbol to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub char_start: usize,
    pub char_end: usize,
    pub col: usize,
    pub width: usize,
    pub symbol: String,
}

fn is_control(g: &str) -> bool {
    g.chars()
        .any(|c| matches!(c, '\0'..='\x1f' | '\x7f' | '\u{80}'..='\u{9f}'))
}

/// Lays out one line (without its line ending) into glyphs.
pub fn layout_line(line: &str, tab_width: usize) -> Vec<Glyph> {
    debug_assert!(tab_width >= 1);
    let mut out = Vec::new();
    let (mut col, mut chars) = (0usize, 0usize);
    for g in line.graphemes(true) {
        let n = g.chars().count();
        let (symbol, width) = if g == "\t" {
            let w = tab_width - col % tab_width;
            (" ".repeat(w), w)
        } else if is_control(g) || UnicodeWidthStr::width(g) == 0 {
            ("\u{FFFD}".to_string(), 1)
        } else {
            (g.to_string(), UnicodeWidthStr::width(g))
        };
        out.push(Glyph {
            char_start: chars,
            char_end: chars + n,
            col,
            width,
            symbol,
        });
        col += width;
        chars += n;
    }
    out
}

/// Column of the glyph containing `char_idx`; at or past the end, the column
/// after the last glyph.
pub fn char_col(line: &str, char_idx: usize, tab_width: usize) -> usize {
    let glyphs = layout_line(line, tab_width);
    glyphs
        .iter()
        .find(|g| g.char_start <= char_idx && char_idx < g.char_end)
        .map(|g| g.col)
        .unwrap_or_else(|| glyphs.last().map_or(0, |g| g.col + g.width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_width_is_a_parameter() {
        assert_eq!(layout_line("\ta", 2)[1].col, 2);
        assert_eq!(char_col("\ta", 1, 8), 8);
    }

    #[test]
    fn layout_and_char_col() {
        let g = layout_line("\tä界x", 4);
        assert_eq!(
            g.iter().map(|g| (g.col, g.width)).collect::<Vec<_>>(),
            vec![(0, 4), (4, 1), (5, 2), (7, 1)]
        );
        assert_eq!(char_col("\tä界x", 3, 4), 7);
        assert_eq!(char_col("ab", 2, 4), 2);
    }

    #[test]
    fn control_and_zero_width_become_replacement() {
        let g = layout_line("a\x1b\u{feff}", 4);
        assert_eq!(g[1].symbol, "\u{FFFD}");
        assert_eq!(g[2].symbol, "\u{FFFD}");
        assert_eq!((g[2].col, g[2].width), (2, 1));
    }

    #[test]
    fn tab_aligns_to_next_stop() {
        let g = layout_line("ab\tc", 4);
        assert_eq!((g[2].col, g[2].width, g[2].symbol.as_str()), (2, 2, "  "));
        assert_eq!(g[3].col, 4);
    }
}
