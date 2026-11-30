//! A multibuffer (Zed style): excerpts of several file buffers laid out
//! one after another, each under a header line. Pure: the session side
//! is `multi_buffers.rs`.
//!
//! The text of excerpt `i` is its header (`label` and a line break), then
//! the source's chars `[start, end)` (whole lines), then a synthetic `\n`
//! when those don't end in a line break (a file with no final newline).

use ropey::Rope;

use crate::core::changeset::{Assoc, ChangeSet};
use crate::core::ids::{BufferId, WindowId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excerpt {
    pub buf: BufferId,
    /// Source chars `[start, end)`: `start` is a line start, `end` a line
    /// start or the end of the text.
    pub start: usize,
    pub end: usize,
    /// The content doesn't end in a line break, so the multibuffer adds
    /// a `\n` that belongs to no file.
    pub synthetic: bool,
    /// The header line's text: a file label, or empty for a separator
    /// between excerpts of the same file.
    pub label: String,
}

/// Where an excerpt sits in the multibuffer's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Header start.
    pub hs: usize,
    /// Content start (after the header's line break).
    pub ms: usize,
    /// Content end, before any synthetic `\n`.
    pub me: usize,
    /// After the synthetic `\n`: the next header's start.
    pub end: usize,
}

/// What one source took from one undoable multibuffer edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepBuf {
    pub buf: BufferId,
    /// Source revisions to undo (or redo) for this step.
    pub revs: usize,
    /// The source's version right after the step: undo needs it unchanged.
    pub version: i32,
}

/// One undoable multibuffer edit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub bufs: Vec<StepBuf>,
    /// The window whose insert session is still adding to this step.
    pub open: Option<WindowId>,
}

/// What a line of the multibuffer is, for drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// A file header (`false`) or a separator between excerpts of one
    /// file (`true`).
    Header { separator: bool },
    /// A line of a file: its 1-based line number there.
    Line(usize),
    /// The empty line after the last excerpt.
    End,
}

/// A change to one source: `(from, to, inserted)` in its chars.
pub type SourceChange = (usize, usize, String);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Multi {
    pub excerpts: Vec<Excerpt>,
    pub undo: Vec<Step>,
    pub redo: Vec<Step>,
}

pub const HEADER_EDIT: &str = "can't edit an excerpt header";

fn is_break(c: char) -> bool {
    c == '\n' || c == '\r'
}

/// `[start, end)` grown to whole lines of `text`.
pub fn whole_lines(text: &Rope, start: usize, end: usize) -> (usize, usize) {
    let len = text.len_chars();
    let (start, end) = (start.min(len), end.min(len).max(start.min(len)));
    let start = text.line_to_char(text.char_to_line(start));
    let line = text.char_to_line(end);
    let end = if end == len || text.line_to_char(line) == end {
        end
    } else {
        text.line_to_char(line + 1)
    };
    (start, end)
}

/// Whether `[start, end)` of `text` needs a synthetic line break.
pub fn needs_break(text: &Rope, start: usize, end: usize) -> bool {
    end > start && !is_break(text.char(end - 1))
}

/// `[start, end)` of `text` plus the synthetic `\n` when needed.
pub fn content(text: &Rope, start: usize, end: usize) -> String {
    let mut s = text.slice(start..end).to_string();
    if needs_break(text, start, end) {
        s.push('\n');
    }
    s
}

/// The excerpt's range in `new`, after `cs` changed its source to `new`:
/// insertions at either edge join it, and it stays whole lines.
pub fn follow(ex: &Excerpt, cs: &ChangeSet, new: &Rope) -> (usize, usize) {
    let start = cs.map_pos(ex.start, Assoc::Before);
    let end = cs.map_pos(ex.end, Assoc::After);
    whole_lines(new, start, end)
}

/// `old` → `new` as one replacement trimmed to the part that differs:
/// `(from, to, inserted)` in `old`'s chars, or `None` when equal.
pub fn trimmed(old: &str, new: &str) -> Option<(usize, usize, String)> {
    if old == new {
        return None;
    }
    let (o, n): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let prefix = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
    let room = o.len().min(n.len()) - prefix;
    let suffix = o
        .iter()
        .rev()
        .zip(n.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    let middle: String = n[prefix..n.len() - suffix].iter().collect();
    Some((prefix, o.len() - suffix, middle))
}

/// A lone `\n` (not after `\r`) as `\r\n`.
fn to_crlf(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev = None;
    for c in s.chars() {
        if c == '\n' && prev != Some('\r') {
            out.push('\r');
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

impl Multi {
    pub fn new(excerpts: Vec<Excerpt>) -> Multi {
        Multi {
            excerpts,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Each excerpt's place in the text, in order.
    pub fn places(&self) -> Vec<Place> {
        let mut pos = 0;
        self.excerpts
            .iter()
            .map(|e| {
                let hs = pos;
                let ms = hs + e.label.chars().count() + 1;
                let me = ms + (e.end - e.start);
                pos = me + usize::from(e.synthetic);
                Place {
                    hs,
                    ms,
                    me,
                    end: pos,
                }
            })
            .collect()
    }

    /// The whole text, from each excerpt's source text (`src`). Sets each
    /// excerpt's `synthetic` and clamps its range to its source.
    pub fn render<'a>(&mut self, src: impl Fn(BufferId) -> Option<&'a Rope>) -> String {
        let mut out = String::new();
        for e in &mut self.excerpts {
            out.push_str(&e.label);
            out.push('\n');
            let Some(text) = src(e.buf) else { continue };
            (e.start, e.end) = whole_lines(text, e.start, e.end);
            e.synthetic = needs_break(text, e.start, e.end);
            out.push_str(&content(text, e.start, e.end));
        }
        out
    }

    /// What each of `lines` of the multibuffer's `text` is; `src` gives
    /// the sources' texts.
    pub fn rows<'a>(
        &self,
        text: &Rope,
        lines: std::ops::Range<usize>,
        src: impl Fn(BufferId) -> Option<&'a Rope>,
    ) -> Vec<Row> {
        let places = self.places();
        lines
            .map(|line| {
                let pos = text.line_to_char(line.min(text.len_lines()));
                let Some(i) = Self::excerpt_at(&places, pos) else {
                    return Row::End;
                };
                let (p, e) = (places[i], &self.excerpts[i]);
                if pos < p.ms {
                    return Row::Header {
                        separator: e.label.is_empty(),
                    };
                }
                if pos >= p.end {
                    return Row::End;
                }
                let Some(t) = src(e.buf) else { return Row::End };
                Row::Line(t.char_to_line((e.start + pos - p.ms).min(t.len_chars())) + 1)
            })
            .collect()
    }

    /// The excerpt holding `pos` (a header belongs to the excerpt below).
    pub fn excerpt_at(places: &[Place], pos: usize) -> Option<usize> {
        places.partition_point(|p| p.hs <= pos).checked_sub(1)
    }

    /// The excerpt and source char at multibuffer char `pos`; on a header,
    /// the excerpt's first char.
    pub fn locate(&self, pos: usize) -> Option<(usize, usize)> {
        let places = self.places();
        let i = Self::excerpt_at(&places, pos)?;
        let (p, e) = (places[i], &self.excerpts[i]);
        Some((i, e.start + pos.clamp(p.ms, p.me) - p.ms))
    }

    /// The multibuffer change `cs` as changes to each source, in order of
    /// first appearance, each list sorted. `crlf(buf)` says whether a
    /// source's line breaks are `\r\n`. Refused whole when a change
    /// touches a header, two land on the same source text, or lines are
    /// added after an excerpt without ending in a line break.
    pub fn translate(
        &self,
        cs: &ChangeSet,
        crlf: impl Fn(BufferId) -> bool,
    ) -> Result<Vec<(BufferId, Vec<SourceChange>)>, String> {
        let places = self.places();
        let mut out: Vec<(BufferId, Vec<SourceChange>)> = Vec::new();
        for (a, b, text) in cs.changes() {
            if a == b && text.is_empty() {
                continue;
            }
            let i = Self::excerpt_at(&places, a).ok_or(HEADER_EDIT)?;
            let (p, e) = (places[i], &self.excerpts[i]);
            let conv = |s: &str, buf: BufferId| {
                if crlf(buf) { to_crlf(s) } else { s.to_string() }
            };
            let change = if a == b {
                if a < p.ms {
                    // The start of a header line: lines after the excerpt
                    // above.
                    match i.checked_sub(1) {
                        Some(j) if a == p.hs => self.append(j, &text, &conv)?,
                        _ => return Err(HEADER_EDIT.into()),
                    }
                } else if a < p.me || (a == p.me && e.synthetic) {
                    (
                        e.buf,
                        e.start + a - p.ms,
                        e.start + a - p.ms,
                        conv(&text, e.buf),
                    )
                } else {
                    self.append(i, &text, &conv)?
                }
            } else {
                if a < p.ms || b > p.end {
                    return Err(HEADER_EDIT.into());
                }
                // The synthetic line break can't be deleted.
                let (a, b) = (a.min(p.me), b.min(p.me));
                if a == b && text.is_empty() {
                    continue;
                }
                let (from, to) = (e.start + a - p.ms, e.start + b - p.ms);
                (e.buf, from, to, conv(&text, e.buf))
            };
            let (buf, from, to, text) = change;
            match out.iter_mut().find(|(b, _)| *b == buf) {
                Some((_, list)) => list.push((from, to, text)),
                None => out.push((buf, vec![(from, to, text)])),
            }
        }
        for (_, list) in &mut out {
            list.sort_by_key(|(a, b, _)| (*a, *b));
            for w in list.windows(2) {
                let ((a1, b1, _), (a2, b2, _)) = (&w[0], &w[1]);
                if a2 < b1 || (a1 == b1 && a2 == b2 && a1 == a2) {
                    return Err("edits overlap in one file".into());
                }
            }
        }
        Ok(out)
    }

    /// Inserting `text` after excerpt `i`'s last line.
    fn append(
        &self,
        i: usize,
        text: &str,
        conv: &impl Fn(&str, BufferId) -> String,
    ) -> Result<(BufferId, usize, usize, String), String> {
        let e = &self.excerpts[i];
        let Some(body) = text.strip_suffix('\n').or_else(|| text.strip_suffix('\r')) else {
            return Err(HEADER_EDIT.into());
        };
        let text = if e.synthetic {
            // The file has no final line break: start a line instead.
            let body = body.strip_suffix('\r').unwrap_or(body);
            format!("\n{body}")
        } else {
            text.to_string()
        };
        Ok((e.buf, e.end, e.end, conv(&text, e.buf)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: BufferId = BufferId(1);
    const B: BufferId = BufferId(2);

    fn ex(buf: BufferId, start: usize, end: usize, label: &str) -> Excerpt {
        Excerpt {
            buf,
            start,
            end,
            synthetic: false,
            label: label.into(),
        }
    }

    /// `a`: "a0\na1\na2\na3\n"; `b`: "b0\nb1" (no final newline).
    fn fixture() -> (Multi, Rope, Rope, String) {
        let (ta, tb) = (Rope::from_str("a0\na1\na2\na3\n"), Rope::from_str("b0\nb1"));
        let mut m = Multi::new(vec![
            ex(A, 3, 6, "a"), // a1
            ex(A, 9, 12, ""), // a3
            ex(B, 0, 5, "b"), // b0, b1 (+ synthetic)
        ]);
        let text = m.render(|b| Some(if b == A { &ta } else { &tb }));
        (m, ta, tb, text)
    }

    fn cs(len: usize, changes: &[(usize, usize, &str)]) -> ChangeSet {
        ChangeSet::from_changes(
            len,
            changes
                .iter()
                .map(|(a, b, t)| (*a, *b, (!t.is_empty()).then(|| t.to_string()))),
        )
    }

    #[test]
    fn renders_headers_content_and_synthetic_break() {
        let (m, _, _, text) = fixture();
        assert_eq!(text, "a\na1\n\na3\nb\nb0\nb1\n");
        assert!(m.excerpts[2].synthetic && !m.excerpts[0].synthetic);
        assert_eq!(
            m.places()[2],
            Place {
                hs: 9,
                ms: 11,
                me: 16,
                end: 17
            }
        );
    }

    #[test]
    fn edits_inside_excerpts_map_to_sources() {
        let (m, _, _, text) = fixture();
        let n = text.chars().count();
        // "X" before "a1", delete "a3", "Y" at the end of "b1".
        let out = m
            .translate(&cs(n, &[(2, 2, "X"), (6, 8, ""), (16, 16, "Y")]), |_| false)
            .unwrap();
        assert_eq!(
            out,
            vec![
                (A, vec![(3, 3, "X".into()), (9, 11, String::new())]),
                (B, vec![(5, 5, "Y".into())]),
            ]
        );
    }

    #[test]
    fn headers_are_refused() {
        let (m, _, _, text) = fixture();
        let n = text.chars().count();
        let err = |c: &[(usize, usize, &str)]| m.translate(&cs(n, c), |_| false).unwrap_err();
        assert_eq!(err(&[(1, 1, "x")]), HEADER_EDIT); // inside "a\n"
        assert_eq!(err(&[(0, 0, "x\n")]), HEADER_EDIT); // before the first
        assert_eq!(err(&[(4, 6, "")]), HEADER_EDIT); // a1's "\n" and the separator
        assert_eq!(err(&[(5, 5, "x")]), HEADER_EDIT); // typed at a separator
    }

    #[test]
    fn lines_append_after_an_excerpt() {
        let (m, _, _, text) = fixture();
        let n = text.chars().count();
        // A line pasted at the separator's start goes after "a1\n".
        let out = m.translate(&cs(n, &[(5, 5, "new\n")]), |_| false).unwrap();
        assert_eq!(out, vec![(A, vec![(6, 6, "new\n".into())])]);
        // After "b1" (no final newline) it starts a line instead.
        let out = m
            .translate(&cs(n, &[(17, 17, "new\n")]), |_| false)
            .unwrap();
        assert_eq!(out, vec![(B, vec![(5, 5, "\nnew".into())])]);
    }

    #[test]
    fn synthetic_break_is_not_deleted() {
        let (m, _, _, text) = fixture();
        let n = text.chars().count();
        // Deleting the line "b1\n" deletes only "b1".
        let out = m.translate(&cs(n, &[(14, 17, "")]), |_| false).unwrap();
        assert_eq!(out, vec![(B, vec![(3, 5, String::new())])]);
    }

    #[test]
    fn crlf_sources_get_crlf_breaks() {
        let (m, _, _, text) = fixture();
        let n = text.chars().count();
        let out = m
            .translate(&cs(n, &[(2, 2, "x\ny\r\n")]), |b| b == A)
            .unwrap();
        assert_eq!(out, vec![(A, vec![(3, 3, "x\r\ny\r\n".into())])]);
    }

    #[test]
    fn overlapping_source_edits_are_refused() {
        // Two excerpts showing the same line.
        let t = Rope::from_str("x\n");
        let mut m = Multi::new(vec![ex(A, 0, 2, "a"), ex(A, 0, 2, "")]);
        let text = m.render(|_| Some(&t));
        assert_eq!(text, "a\nx\n\nx\n");
        let n = text.chars().count();
        let err = m.translate(&cs(n, &[(2, 2, "1"), (5, 5, "2")]), |_| false);
        assert_eq!(err.unwrap_err(), "edits overlap in one file");
    }

    #[test]
    fn rows_name_headers_lines_and_the_end() {
        let (m, ta, tb, text) = fixture();
        let rope = Rope::from_str(&text);
        let rows = m.rows(&rope, 0..rope.len_lines(), |b| {
            Some(if b == A { &ta } else { &tb })
        });
        let header = |separator| Row::Header { separator };
        assert_eq!(
            rows,
            [
                header(false),
                Row::Line(2),
                header(true),
                Row::Line(4),
                header(false),
                Row::Line(1),
                Row::Line(2),
                Row::End
            ]
        );
    }

    #[test]
    fn locate_maps_content_and_headers() {
        let (m, _, _, _) = fixture();
        assert_eq!(m.locate(0), Some((0, 3)));
        assert_eq!(m.locate(3), Some((0, 4)));
        assert_eq!(m.locate(7), Some((1, 10)));
        assert_eq!(m.locate(16), Some((2, 5)));
    }

    #[test]
    fn follow_keeps_whole_lines_and_takes_edge_inserts() {
        let old = Rope::from_str("a0\na1\na2\n");
        let e = ex(A, 3, 6, "a");
        // A line inserted right after the excerpt joins it.
        let c = cs(9, &[(6, 6, "n\n")]);
        let mut new = old.clone();
        c.apply(&mut new);
        assert_eq!(follow(&e, &c, &new), (3, 8));
        // Joining a1 with a2 pulls the rest of a2 in.
        let c = cs(9, &[(5, 6, "")]);
        let mut new = old.clone();
        c.apply(&mut new);
        assert_eq!(new.to_string(), "a0\na1a2\n");
        assert_eq!(follow(&e, &c, &new), (3, 8));
        // Deleting its line empties it.
        let c = cs(9, &[(3, 6, "")]);
        let mut new = old.clone();
        c.apply(&mut new);
        assert_eq!(follow(&e, &c, &new), (3, 3));
    }

    #[test]
    fn trimmed_keeps_the_differing_middle() {
        assert_eq!(trimmed("abc", "abc"), None);
        assert_eq!(trimmed("abc", "aXc"), Some((1, 2, "X".into())));
        assert_eq!(trimmed("ab", "abab"), Some((2, 2, "ab".into())));
        assert_eq!(trimmed("éé", "é"), Some((1, 2, String::new())));
    }

    #[test]
    fn whole_lines_snaps_out_including_crlf() {
        let t = Rope::from_str("ab\r\ncd\r\n");
        assert_eq!(whole_lines(&t, 1, 3), (0, 4));
        assert_eq!(whole_lines(&t, 4, 4), (4, 4));
        assert_eq!(whole_lines(&t, 5, 8), (4, 8));
    }
}
