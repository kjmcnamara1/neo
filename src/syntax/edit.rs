//! `ChangeSet` (char offsets) → tree-sitter `InputEdit` (bytes and
//! `(row, byte column)` points).
//!
//! Rows count `\n` only, as tree-sitter does. That differs from ropey's
//! lines, which also break on lone `\r`, form feeds and Unicode separators,
//! so points are computed by scanning bytes rather than from ropey's line
//! index.

use ropey::Rope;
use tree_sitter::{InputEdit, Point};

use crate::core::changeset::{ChangeSet, Operation};

/// The edits `cs` makes to `old`, in order. Each edit's positions are in
/// the text as it stands after the edits before it, which is how
/// `Tree::edit` must receive them. An insert directly followed by a delete
/// (a replacement) becomes one edit.
pub fn input_edits(old: &Rope, cs: &ChangeSet) -> Vec<InputEdit> {
    // Applied op by op to a copy (cheap with ropey), so every edit sees the
    // text as tree-sitter will after the edits before it.
    let mut text = old.clone();
    let mut out: Vec<InputEdit> = Vec::new();
    let mut pos = 0;
    // A known (byte, point) at or before every later edit: ops ascend, and
    // nothing before the current op changes again.
    let mut known = (0, Point { row: 0, column: 0 });
    for op in cs.ops() {
        match op {
            Operation::Retain(n) => pos += n,
            Operation::Insert(s) => {
                let start = text.char_to_byte(pos);
                let start_pos = point_near(&text, known, start);
                let end_pos = advance(start_pos, std::iter::once(s.as_bytes()));
                out.push(InputEdit {
                    start_byte: start,
                    old_end_byte: start,
                    new_end_byte: start + s.len(),
                    start_position: start_pos,
                    old_end_position: start_pos,
                    new_end_position: end_pos,
                });
                text.insert(pos, s);
                pos += s.chars().count();
                known = (start + s.len(), end_pos);
            }
            Operation::Delete(n) => {
                let start = text.char_to_byte(pos);
                let end = text.char_to_byte(pos + n);
                let start_pos = point_near(&text, known, start);
                match out.last_mut() {
                    // An insert ending right here: one replacement edit.
                    Some(e) if e.new_end_byte == start && e.old_end_byte == e.start_byte => {
                        e.old_end_byte = e.start_byte + (end - start);
                        e.old_end_position = advance(e.start_position, bytes_in(&text, start, end));
                    }
                    _ => out.push(InputEdit {
                        start_byte: start,
                        old_end_byte: end,
                        new_end_byte: start,
                        start_position: start_pos,
                        old_end_position: advance(start_pos, bytes_in(&text, start, end)),
                        new_end_position: start_pos,
                    }),
                }
                text.remove(pos..pos + n);
                known = (start, start_pos);
            }
        }
    }
    out
}

/// `p` moved past `chunks`.
fn advance<'a>(mut p: Point, chunks: impl Iterator<Item = &'a [u8]>) -> Point {
    for bytes in chunks {
        match bytes.iter().rposition(|&b| b == b'\n') {
            Some(last) => {
                p.row += bytes.iter().filter(|&&b| b == b'\n').count();
                p.column = bytes.len() - last - 1;
            }
            None => p.column += bytes.len(),
        }
    }
    p
}

/// The bytes `a..b` of `text` as chunk slices. Unlike `Rope::byte_slice`,
/// `a` and `b` need not be char boundaries (`offset!` can produce those).
fn bytes_in(text: &Rope, a: usize, b: usize) -> impl Iterator<Item = &[u8]> {
    let b = b.min(text.len_bytes());
    let a = a.min(b);
    let (chunks, first, _, _) = text.chunks_at_byte(a);
    chunks
        .scan(first, move |start, chunk| {
            let s = *start;
            *start += chunk.len();
            (s < b).then(|| &chunk.as_bytes()[a.saturating_sub(s)..(b - s).min(chunk.len())])
        })
        .filter(|c| !c.is_empty())
}

/// The point of byte `target` in `text`, given the point of byte
/// `known.0`. Costs the distance between them (plus the target's line
/// prefix when moving backward), not the whole text.
pub fn point_near(text: &Rope, known: (usize, Point), target: usize) -> Point {
    let (at, p) = known;
    let target = target.min(text.len_bytes());
    if target >= at {
        return advance(p, bytes_in(text, at, target));
    }
    let rows = bytes_in(text, target, at)
        .map(|c| c.iter().filter(|&&b| b == b'\n').count())
        .sum::<usize>();
    if rows == 0 {
        return Point {
            row: p.row,
            column: p.column - (at - target),
        };
    }
    let mut column = 0;
    let mut bytes = text.bytes_at(target);
    while let Some(b) = bytes.prev() {
        if b == b'\n' {
            break;
        }
        column += 1;
    }
    Point {
        row: p.row - rows,
        column,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cs(len: usize, from: usize, to: usize, ins: Option<&str>) -> ChangeSet {
        ChangeSet::from_changes(len, [(from, to, ins.map(str::to_string))])
    }

    #[test]
    fn input_edits_multibyte() {
        let old = Rope::from_str("aé\r\nb");
        let edits = input_edits(&old, &cs(5, 4, 4, Some("é")));
        assert_eq!(edits.len(), 1);
        let e = edits[0];
        assert_eq!(e.start_byte, 5);
        assert_eq!(e.old_end_byte, 5);
        assert_eq!(e.new_end_byte, 7);
        assert_eq!(e.start_position, Point { row: 1, column: 0 });
        assert_eq!(e.old_end_position, Point { row: 1, column: 0 });
        assert_eq!(e.new_end_position, Point { row: 1, column: 2 });
    }

    #[test]
    fn deletion_across_lines() {
        let old = Rope::from_str("ab\ncé\nef");
        // Deletes "b\ncé\ne".
        let edits = input_edits(&old, &cs(8, 1, 7, None));
        assert_eq!(
            edits,
            [InputEdit {
                start_byte: 1,
                old_end_byte: 8,
                new_end_byte: 1,
                start_position: Point { row: 0, column: 1 },
                old_end_position: Point { row: 2, column: 1 },
                new_end_position: Point { row: 0, column: 1 },
            }]
        );
    }

    #[test]
    fn replacement_is_one_edit_and_later_edits_see_earlier_ones() {
        let old = Rope::from_str("x\ny\nz");
        // "y" → "日本\n", then insert "!" at the end.
        let cs = ChangeSet::from_changes(
            5,
            [
                (2, 3, Some("日本\n".to_string())),
                (5, 5, Some("!".to_string())),
            ],
        );
        let edits = input_edits(&old, &cs);
        assert_eq!(edits.len(), 2);
        assert_eq!(
            edits[0],
            InputEdit {
                start_byte: 2,
                old_end_byte: 3,
                new_end_byte: 9,
                start_position: Point { row: 1, column: 0 },
                old_end_position: Point { row: 1, column: 1 },
                new_end_position: Point { row: 2, column: 0 },
            }
        );
        // New text: "x\n日本\n\nz"; "!" goes after "z" at byte 11.
        assert_eq!(edits[1].start_byte, 11);
        assert_eq!(edits[1].start_position, Point { row: 3, column: 1 });
        assert_eq!(edits[1].new_end_byte, 12);
    }

    #[test]
    fn point_near_both_directions() {
        let t = Rope::from_str("ab\ncé\r\nxyz");
        let end = Point { row: 2, column: 3 };
        assert_eq!(point_near(&t, (0, Point::default()), 11), end);
        assert_eq!(point_near(&t, (11, end), 4), Point { row: 1, column: 1 });
        assert_eq!(point_near(&t, (11, end), 9), Point { row: 2, column: 1 });
        assert_eq!(point_near(&t, (11, end), 0), Point::default());
        // Mid-char targets (from `offset!`) don't panic.
        assert_eq!(
            point_near(&t, (0, Point::default()), 5),
            Point { row: 1, column: 2 }
        );
        assert_eq!(point_near(&t, (11, end), 5), Point { row: 1, column: 2 });
    }

    #[test]
    fn lone_cr_is_not_a_row() {
        let old = Rope::from_str("a\rb");
        let edits = input_edits(&old, &cs(3, 3, 3, Some("c")));
        assert_eq!(edits[0].start_position, Point { row: 0, column: 3 });
    }
}
