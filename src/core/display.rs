//! Display rows: how buffer lines land on screen rows for one pane.
//!
//! `Pane.scroll` is a buffer line; this module expands lines into the
//! rows a pane actually draws: one text segment per wrapped piece of a
//! line, one row per closed fold, and virtual lines below their mark's
//! line. With wrap off, no closed folds and no virtual lines it is the
//! plain 1:1 mapping rendering has always used.

use std::collections::HashMap;

use crate::core::buffer::Buffer;
use crate::core::visual::layout_line;

/// One wrapped piece of a buffer line: char offsets relative to the
/// line (line ending excluded) and the display column the piece starts
/// at in the whole line. Paint column is `indent + col - seg.col`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub char_start: usize,
    pub char_end: usize,
    pub col: usize,
}

/// The pane settings display rows depend on.
#[derive(Clone, Copy, Debug)]
pub struct Cfg<'a> {
    pub width: usize,
    pub tab_width: usize,
    pub wrap: bool,
    pub linebreak: bool,
    pub breakindent: bool,
    /// Closed fold ranges `(start, end)` inclusive, sorted by start.
    pub closed_folds: &'a [(usize, usize)],
    /// Buffer line -> number of virtual rows below it.
    pub virt_lines: &'a HashMap<usize, usize>,
}

impl<'a> Cfg<'a> {
    /// Whether rows can differ from the plain 1:1 line mapping.
    pub fn is_plain(&self) -> bool {
        !self.wrap && self.closed_folds.is_empty() && self.virt_lines.is_empty()
    }
}

/// One screen row: a text segment, a closed fold, or a virtual line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// `seg` of buffer line `line` (chars rel. to the line's start).
    Text { line: usize, seg: Seg },
    /// A closed fold spanning `start..=end`: one row showing `start`.
    Fold { start: usize, end: usize },
    /// The `k`-th virtual row below buffer line `line`.
    Virt { line: usize, k: usize },
}

impl Row {
    pub fn line(&self) -> usize {
        match *self {
            Row::Text { line, .. } => line,
            Row::Fold { start, .. } => start,
            Row::Virt { line, .. } => line,
        }
    }
}

/// Splits `line` (no line ending) into wrapped segments for a text
/// area `width` columns wide. Without wrap (or when it fits) there is
/// exactly one segment. With `linebreak`, a segment ends after the
/// last whitespace that fits instead of mid-word; a single word longer
/// than the width still hard-breaks. A glyph wider than the remaining
/// segment space starts the next segment (never split).
pub fn line_segments(line: &str, width: usize, tab_width: usize, wrap: bool, linebreak: bool) -> Vec<Seg> {
    let glyphs = layout_line(line, tab_width);
    let total = glyphs.last().map_or(0, |g| g.col + g.width);
    if !wrap || width == 0 || total <= width {
        return vec![Seg {
            char_start: 0,
            char_end: line.chars().count(),
            col: 0,
        }];
    }
    let mut segs = Vec::new();
    let mut start = 0usize; // glyph index of the segment's first glyph
    let mut seg_col = 0usize;
    while start < glyphs.len() {
        let mut end = start; // exclusive glyph index fitting from `start`
        while end < glyphs.len() && glyphs[end].col + glyphs[end].width - seg_col <= width {
            end += 1;
        }
        if end == start {
            // One glyph wider than a whole row: it gets the row alone.
            end = start + 1;
        }
        let mut cut = end;
        if linebreak && end < glyphs.len() {
            // Break after the last whitespace glyph inside the segment,
            // so the next row starts with the word that overflowed.
            let mut ws = None;
            for (i, g) in glyphs[start..end].iter().enumerate() {
                if g.symbol.starts_with(' ') && g.char_end - g.char_start == 1 {
                    ws = Some(start + i + 1);
                }
            }
            if let Some(w) = ws.filter(|&w| w > start) {
                cut = w;
            }
        }
        segs.push(Seg {
            char_start: glyphs[start].char_start,
            char_end: if cut < glyphs.len() {
                glyphs[cut].char_start
            } else {
                line.chars().count()
            },
            col: seg_col,
        });
        seg_col = glyphs[cut.saturating_sub(1)].col + glyphs[cut.saturating_sub(1)].width;
        if cut >= glyphs.len() {
            break;
        }
        start = cut;
    }
    if segs.is_empty() {
        segs.push(Seg {
            char_start: 0,
            char_end: line.chars().count(),
            col: 0,
        });
    }
    segs
}

/// The leading-whitespace width of `line` (columns), for `breakindent`.
pub fn line_indent(line: &str, tab_width: usize) -> usize {
    let mut col = 0usize;
    for c in line.chars() {
        match c {
            ' ' => col += 1,
            '\t' => col += tab_width - col % tab_width,
            _ => break,
        }
    }
    col
}

/// Display rows starting at buffer line `from`, at most `max`
/// (0 = unbounded), for buffer lines before `stop` and never past
/// `shown`. Lines hidden by a closed fold are skipped wholesale;
/// virtual rows follow their line.
pub fn rows_from(
    get_line: impl Fn(usize) -> String,
    cfg: &Cfg,
    from: usize,
    max: usize,
    stop: usize,
    shown: usize,
) -> Vec<Row> {
    let mut out = Vec::new();
    let mut line = from;
    let mut fi = 0usize;
    let stop = stop.min(shown);
    while line < stop {
        if max > 0 && out.len() >= max {
            break;
        }
        // Skip folds that ended before this line; catch one starting here.
        while fi < cfg.closed_folds.len() && cfg.closed_folds[fi].1 < line {
            fi += 1;
        }
        if let Some(&(start, end)) = cfg.closed_folds.get(fi) {
            if start == line {
                fi += 1;
                out.push(Row::Fold { start, end });
                push_virt(cfg, &mut out, start, max);
                line = end + 1;
                continue;
            }
            if start < line && line <= end {
                // Inside a closed fold (the fold row was above `from`).
                line = end + 1;
                continue;
            }
        }
        let text_line = get_line(line);
        let segs = line_segments(&text_line, cfg.width, cfg.tab_width, cfg.wrap, cfg.linebreak);
        let last_seg = segs.len() - 1;
        for (i, seg) in segs.into_iter().enumerate() {
            if max > 0 && out.len() >= max {
                break;
            }
            out.push(Row::Text { line, seg });
            if i == last_seg {
                push_virt(cfg, &mut out, line, max);
            }
        }
        line += 1;
    }
    out
}

fn push_virt(cfg: &Cfg, out: &mut Vec<Row>, line: usize, max: usize) {
    for k in 0..cfg.virt_lines.get(&line).copied().unwrap_or(0) {
        if max > 0 && out.len() >= max {
            break;
        }
        out.push(Row::Virt { line, k });
    }
}

/// How many display rows buffer lines `from..to` occupy (the row of
/// `to` relative to `from`), for scroll computations. Stops early once
/// past `cap` rows so distant targets stay cheap.
pub fn rows_between(
    get_line: impl Fn(usize) -> String,
    cfg: &Cfg,
    from: usize,
    to: usize,
    shown: usize,
) -> usize {
    if to <= from {
        return 0;
    }
    rows_from(get_line, cfg, from, 0, to, shown).len()
}

/// The buffer line whose first display row is `row` rows below `from`
/// (clamped to the last shown line), walking forward from `from`.
pub fn line_at_row(
    get_line: impl Fn(usize) -> String,
    cfg: &Cfg,
    from: usize,
    row: usize,
    shown: usize,
) -> usize {
    if shown == 0 {
        return 0;
    }
    let rows = rows_from(get_line, cfg, from, row + 1, shown, shown);
    rows.get(row).map_or(shown - 1, |r| r.line())
}

/// Virtual-row counts per buffer line from a buffer's extmarks.
pub fn virt_line_counts(buffer: &Buffer) -> HashMap<usize, usize> {
    let mut out: HashMap<usize, usize> = HashMap::new();
    for m in buffer.extmarks.all() {
        if !m.virt_lines.is_empty() {
            let line = buffer.text.char_to_line(m.start.min(buffer.text.len_chars()));
            *out.entry(line).or_insert(0) += m.virt_lines.len();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(line: &str, width: usize) -> Vec<(usize, usize, usize)> {
        line_segments(line, width, 4, true, false)
            .iter()
            .map(|s| (s.char_start, s.char_end, s.col))
            .collect()
    }

    #[test]
    fn nowrap_is_one_segment() {
        assert_eq!(line_segments("abcdefgh", 3, 4, false, false).len(), 1);
        assert_eq!(line_segments("abcdefgh", 3, 4, false, true).len(), 1);
        assert_eq!(line_segments("", 3, 4, true, false), vec![Seg { char_start: 0, char_end: 0, col: 0 }]);
    }

    #[test]
    fn wraps_at_width() {
        assert_eq!(segs("abcdefgh", 3), vec![(0, 3, 0), (3, 6, 3), (6, 8, 6)]);
        assert_eq!(segs("abc", 3), vec![(0, 3, 0)]);
        // A glyph ending exactly at the edge fits; the next starts over.
        assert_eq!(segs("a界b", 3), vec![(0, 2, 0), (2, 3, 3)]);
    }

    #[test]
    fn linebreak_prefers_whitespace() {
        let got = line_segments("aa bb cc", 4, 4, true, true);
        assert_eq!(
            got.iter().map(|s| (s.char_start, s.char_end)).collect::<Vec<_>>(),
            vec![(0, 3), (3, 6), (6, 8)]
        );
        // No whitespace to break at: hard break like nowrap mode.
        let got = line_segments("aaaaaa", 4, 4, true, true);
        assert_eq!(
            got.iter().map(|s| (s.char_start, s.char_end)).collect::<Vec<_>>(),
            vec![(0, 4), (4, 6)]
        );
    }

    #[test]
    fn tab_glyphs_keep_whole_line_widths() {
        // "a\tb": tab occupies cols 1..4; it fills its segment alone.
        assert_eq!(segs("a\tb", 3), vec![(0, 1, 0), (1, 2, 1), (2, 3, 4)]);
    }

    #[test]
    fn rows_skip_folded_and_emit_virtual() {
        let lines = ["abcdefgh", "b", "c", "d", "e"];
        let get = |i: usize| lines[i].to_string();
        let plain = Cfg {
            width: 3,
            tab_width: 4,
            wrap: true,
            linebreak: false,
            breakindent: false,
            closed_folds: &[(1, 3)],
            virt_lines: &HashMap::new(),
        };
        let rows = rows_from(get, &plain, 0, 0, lines.len(), lines.len());
        assert_eq!(
            rows.iter().map(|r| r.line()).collect::<Vec<_>>(),
            vec![0, 0, 0, 1, 4]
        );
        assert!(matches!(rows[3], Row::Fold { start: 1, end: 3 }));
        let mut virt = HashMap::new();
        virt.insert(0, 2);
        let cfg = Cfg {
            virt_lines: &virt,
            ..plain
        };
        let rows = rows_from(get, &cfg, 0, 0, lines.len(), lines.len());
        assert_eq!(
            rows.iter().filter(|r| matches!(r, Row::Virt { .. })).count(),
            2
        );
        // Starting inside the fold jumps past it.
        let rows = rows_from(get, &cfg, 2, 0, lines.len(), lines.len());
        assert_eq!(rows.first().map(|r| r.line()), Some(4));
        // rows_between counts only rows before `to`.
        assert_eq!(rows_between(get, &cfg, 0, 4, lines.len()), 3 + 2 + 1);
    }

    #[test]
    fn indent_measures_leading_spaces() {
        assert_eq!(line_indent("  x", 4), 2);
        assert_eq!(line_indent("\tx", 4), 4);
        assert_eq!(line_indent("x", 4), 0);
        assert_eq!(line_indent("", 4), 0);
    }
}
