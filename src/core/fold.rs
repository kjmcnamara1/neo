//! Folding: pure line-range computation and navigation over closed
//! folds. Ranges are `(start, end)` inclusive buffer-line pairs with
//! `start < end`, sorted by start.

use ropey::Rope;
use std::sync::Arc;

use crate::core::changeset::{ChangeSet, Operation};

/// One line as indent folds see it: `None` when blank, else its indent
/// column and whether it starts with `}`/`]`/`)`.
type LineIndent = Option<(usize, bool)>;

/// `count` lines from `first`, walking each line's leading whitespace
/// only (no per-line String).
fn scan_lines(text: &Rope, first: usize, count: usize, tab_width: usize) -> Vec<LineIndent> {
    let tab_width = tab_width.max(1);
    let mut out = Vec::with_capacity(count);
    for line in text.lines_at(first).take(count) {
        let mut col = 0usize;
        let mut first = None;
        for c in line.chars() {
            match c {
                ' ' => col += 1,
                '\t' => col += tab_width - col % tab_width,
                c => {
                    first = Some(c);
                    break;
                }
            }
        }
        let blank = matches!(first, None | Some('\n' | '\r'));
        out.push((!blank).then_some((col, matches!(first, Some('}' | ']' | ')')))));
    }
    out
}

/// Indent-based fold ranges: a non-blank line starts a fold when the
/// next non-blank line is more indented; the fold runs to the last
/// non-blank line before the first line indented no deeper, plus that
/// line itself when it only closes the block (`}`/`]`/`)` at the same
/// indent). Blank lines inside are hidden with it; trailing blanks
/// stay visible. One pass with a stack of open lines (indents strictly
/// increasing), so levels come out with the ranges.
fn derive(lines: &[LineIndent]) -> Folds {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut levels = Vec::new();
    // (line, indent, its slot in `ranges` once a deeper line followed).
    let mut stack: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut prev = 0;
    for (j, line) in lines.iter().enumerate() {
        let Some((k, closer)) = *line else { continue };
        while let Some(&(_, d, slot)) = stack.last()
            && d >= k
        {
            stack.pop();
            if let Some(s) = slot {
                ranges[s].1 = if d == k && closer { j } else { prev };
            }
        }
        if let Some(top) = stack.last_mut()
            && top.0 == prev
            && top.2.is_none()
        {
            top.2 = Some(ranges.len());
            ranges.push((prev, prev));
            levels.push(stack.len());
        }
        stack.push((j, k, None));
        prev = j;
    }
    for (_, _, slot) in stack {
        if let Some(s) = slot {
            ranges[s].1 = prev;
        }
    }
    let depth = levels.iter().copied().max().unwrap_or(0);
    Folds {
        ranges,
        levels,
        depth,
    }
}

/// A buffer's indent folds plus the per-line facts they come from, so an
/// edit rescans only the lines it touched (`note`, then `update`).
#[derive(Debug)]
pub struct IndentFolds {
    pub tab_width: usize,
    /// The buffer version `lines` and `folds` describe.
    version: i32,
    lines: Vec<LineIndent>,
    pub folds: Arc<Folds>,
    /// Edits noted since `version`: the first `.0` and last `.1` lines
    /// are unchanged as of buffer version `.2`.
    dirty: Option<(usize, usize, i32)>,
}

impl IndentFolds {
    pub fn new(text: &Rope, tab_width: usize, version: i32) -> IndentFolds {
        let lines = scan_lines(text, 0, text.len_lines(), tab_width);
        IndentFolds {
            tab_width,
            version,
            folds: Arc::new(derive(&lines)),
            lines,
            dirty: None,
        }
    }

    /// Records `cs`, about to turn `old` (buffer version `version`) into
    /// version `version + 1`. A gap in the versions makes `update`
    /// rescan everything.
    pub fn note(&mut self, old: &Rope, cs: &ChangeSet, version: i32) {
        let (head, tail, at) = self.dirty.unwrap_or((usize::MAX, usize::MAX, self.version));
        if at != version {
            return;
        }
        let next = version.wrapping_add(1);
        if cs.is_identity() {
            self.dirty = Some((head, tail, next));
            return;
        }
        // shortcut: one span from the first change to the last, so
        // cursors far apart rescan the lines between; track spans per
        // change if multi-cursor edits on huge files show up as slow.
        let ops = cs.ops();
        let lead = match ops.first() {
            Some(Operation::Retain(n)) => *n,
            _ => 0,
        };
        let trail = match ops.last() {
            Some(Operation::Retain(n)) => *n,
            _ => 0,
        };
        let last = old.char_to_line(cs.len_before() - trail);
        let n = old.len_lines();
        self.dirty = Some((
            head.min(old.char_to_line(lead)),
            tail.min(n - 1 - last),
            next,
        ));
    }

    /// Brings the folds up to `text` at `version`.
    pub fn update(&mut self, text: &Rope, version: i32) {
        if self.version == version {
            return;
        }
        let (old_n, new_n) = (self.lines.len(), text.len_lines());
        match self.dirty {
            Some((head, tail, at))
                if at == version && head.saturating_add(tail) <= old_n.min(new_n) =>
            {
                let fresh = scan_lines(text, head, new_n - tail - head, self.tab_width);
                self.lines.splice(head..old_n - tail, fresh);
            }
            _ => self.lines = scan_lines(text, 0, new_n, self.tab_width),
        }
        self.folds = Arc::new(derive(&self.lines));
        self.version = version;
        self.dirty = None;
    }
}

/// One fold method's ranges with their nesting levels (parallel to
/// `ranges`, from [`with_levels`]) and the deepest level.
#[derive(Debug, Default)]
pub struct Folds {
    pub ranges: Vec<(usize, usize)>,
    pub levels: Vec<usize>,
    pub depth: usize,
}

impl Folds {
    pub fn new(ranges: Vec<(usize, usize)>) -> Folds {
        let levels: Vec<usize> = with_levels(&ranges).into_iter().map(|(_, l)| l).collect();
        let depth = levels.iter().copied().max().unwrap_or(0);
        Folds {
            ranges,
            levels,
            depth,
        }
    }

    /// The folds nested deeper than `level` (closed by `foldlevel`).
    pub fn deeper_than(&self, level: usize) -> Vec<(usize, usize)> {
        if self.depth <= level {
            return Vec::new();
        }
        self.ranges
            .iter()
            .zip(&self.levels)
            .filter(|(_, l)| **l > level)
            .map(|(r, _)| *r)
            .collect()
    }
}

/// A buffer's fold ranges, computed on first use: indent folds updated
/// per edit (see [`IndentFolds`]), `folds.scm` ranges kept while their
/// `(version, syntax rev)` key holds.
#[derive(Debug, Default)]
pub struct FoldCache {
    pub indent: Option<IndentFolds>,
    pub syntax: Option<((i32, u64), Arc<Folds>)>,
}

/// Sorts by start (then wider first) and drops duplicates.
pub fn normalize(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.retain(|&(s, e)| e > s);
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    ranges.dedup();
    ranges
}

/// Each range with its nesting level (1 = outermost), in input order.
/// A stack over the ranges sorted outer-first: render calls this every
/// frame, and the pairwise count was quadratic (milliseconds on a big
/// file). Fold ranges nest (they may only share a boundary line).
pub fn with_levels(ranges: &[(usize, usize)]) -> Vec<((usize, usize), usize)> {
    let mut order: Vec<usize> = (0..ranges.len()).collect();
    order.sort_by(|&a, &b| {
        ranges[a]
            .0
            .cmp(&ranges[b].0)
            .then(ranges[b].1.cmp(&ranges[a].1))
    });
    let mut levels = vec![0; ranges.len()];
    let mut stack: Vec<((usize, usize), usize)> = Vec::new();
    for i in order {
        let r = ranges[i];
        while stack
            .last()
            .is_some_and(|&((s, e), _)| !(s <= r.0 && r.1 <= e))
        {
            stack.pop();
        }
        // A duplicate shares its twin's level.
        let level = match stack.last() {
            Some(&(t, l)) if t == r => l,
            Some(&(_, l)) => l + 1,
            None => 1,
        };
        levels[i] = level;
        stack.push((r, level));
    }
    ranges.iter().copied().zip(levels).collect()
}

/// The closed fold hiding `line`, if any (the widest such fold).
pub fn containing_closed(closed: &[(usize, usize)], line: usize) -> Option<(usize, usize)> {
    closed
        .iter()
        .filter(|&&(s, e)| s < line && line <= e)
        .max_by_key(|&&(s, e)| e - s)
        .copied()
}

/// The fold a cursor on `line` acts on: the innermost range covering
/// it (its start line included).
pub fn innermost_at(ranges: &[(usize, usize)], line: usize) -> Option<(usize, usize)> {
    ranges
        .iter()
        .filter(|&&(s, e)| s <= line && line <= e)
        .min_by_key(|&&(s, e)| e - s)
        .copied()
}

/// One visible-line step from `line` over closed folds: down skips to
/// just past a hidden stretch, up lands on its fold's start line.
pub fn step_visible(closed: &[(usize, usize)], line: usize, down: bool) -> usize {
    if down {
        let mut l = line + 1;
        while let Some((_, e)) = containing_closed(closed, l) {
            l = e + 1;
        }
        l
    } else {
        let mut l = line.saturating_sub(1);
        while let Some((s, _)) = containing_closed(closed, l) {
            l = s;
        }
        l
    }
}

/// Fold-start lines enclosing `line` (strictly above it), outermost
/// first, for sticky context.
pub fn ancestors(ranges: &[(usize, usize)], line: usize) -> Vec<usize> {
    let mut starts: Vec<usize> = ranges
        .iter()
        .filter(|&&(s, e)| s < line && line <= e)
        .map(|&(s, _)| s)
        .collect();
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// The indent `indents.scm` captures imply for a new line created by
/// splitting `head_line` (Enter): the deepest capture with
/// `start <= head_line < end` wins. `@indent` adds one `unit` to the
/// capture start line's indent, `@auto` aligns to the capture's start
/// column, `@stop` resets to empty. `indent_of` returns a line's
/// leading whitespace. `None` when no capture covers the split.
pub fn indents_indent(
    captures: &[(usize, usize, String, usize)],
    head_line: usize,
    indent_of: &dyn Fn(usize) -> String,
    unit: &str,
) -> Option<String> {
    let best = captures
        .iter()
        .filter(|(s, e, _, _)| *s <= head_line && head_line < *e)
        .min_by_key(|(s, e, _, _)| (e - s, std::cmp::Reverse(*s)))?;
    let (start, _, name, start_col) = best;
    match name.as_str() {
        "indent" => Some(format!("{}{unit}", indent_of(*start))),
        "auto" => Some(" ".repeat(*start_col)),
        "stop" => Some(String::new()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indents_indent_picks_deepest_covering_capture() {
        let caps = vec![
            (0, 5, "indent".to_string(), 0),
            (2, 4, "auto".to_string(), 3),
            (6, 8, "stop".to_string(), 0),
        ];
        let indent_of = |l: usize| {
            match l {
                0 => "",
                2 => "  ",
                _ => "    ",
            }
            .to_string()
        };
        // Split inside the outer @indent node.
        assert_eq!(
            indents_indent(&caps, 1, &indent_of, "    ").as_deref(),
            Some("    ")
        );
        // Deepest (auto, span 2) beats outer indent (span 5).
        assert_eq!(
            indents_indent(&caps, 3, &indent_of, "    ").as_deref(),
            Some("   ")
        );
        // @stop resets.
        assert_eq!(
            indents_indent(&caps, 7, &indent_of, "    ").as_deref(),
            Some("")
        );
        // On/after the end line, and outside every node: no override.
        assert_eq!(indents_indent(&caps, 5, &indent_of, "    "), None);
        assert_eq!(indents_indent(&caps, 9, &indent_of, "    "), None);
        // @indent under an indented start line adds one unit to it.
        let caps2 = vec![(2, 4, "indent".to_string(), 2)];
        assert_eq!(
            indents_indent(&caps2, 2, &indent_of, "    ").as_deref(),
            Some("      ")
        );
    }

    fn folds(src: &str) -> Vec<(usize, usize)> {
        IndentFolds::new(&Rope::from_str(src), 4, 0)
            .folds
            .ranges
            .clone()
    }

    /// The whole-file loop `derive` replaced, kept as the oracle.
    /// Indent-based fold ranges: a non-blank line starts a fold when the
    /// next non-blank line is more indented; the fold runs to the last
    /// non-blank line before the first line indented no deeper, plus that
    /// line itself when it only closes the block (`}`/`]`/`)` at the same
    /// indent). Blank lines inside are hidden with it; trailing blanks
    /// stay visible.
    fn reference_indent_folds(text: &Rope, tab_width: usize) -> Vec<(usize, usize)> {
        let n = text.len_lines();
        let mut indents: Vec<Option<usize>> = Vec::with_capacity(n);
        let mut closer: Vec<bool> = Vec::with_capacity(n);
        let tab_width = tab_width.max(1);
        // Walks each line's leading whitespace only: no per-line String.
        for line in text.lines() {
            let mut col = 0usize;
            let mut first = None;
            for c in line.chars() {
                match c {
                    ' ' => col += 1,
                    '\t' => col += tab_width - col % tab_width,
                    c => {
                        first = Some(c);
                        break;
                    }
                }
            }
            closer.push(matches!(first, Some('}' | ']' | ')')));
            let blank = matches!(first, None | Some('\n' | '\r'));
            indents.push((!blank).then_some(col));
        }
        let mut out = Vec::new();
        for i in 0..n {
            let Some(d) = indents[i] else { continue };
            // First non-blank line after `i` deeper than `d` starts it;
            // the first at or above `d` ends it.
            let mut j = i + 1;
            let mut deeper = false;
            let mut end = i;
            while j < n {
                match indents[j] {
                    None => {}
                    Some(k) if k > d => {
                        deeper = true;
                        end = j;
                    }
                    Some(_) => break,
                }
                j += 1;
            }
            if deeper && j < n && indents[j] == Some(d) && closer[j] {
                end = j;
            }
            if deeper && end > i {
                out.push((i, end));
            }
        }
        out
    }

    /// Edits noted one by one and applied give the same folds (ranges,
    /// levels, depth) as a fresh computation and as the reference loop.
    #[test]
    fn incremental_indent_folds_match_a_full_recompute() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut rand = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let pieces = [
            "", " ", "  ", "\t", "\n", "\r\n", "\r", "x", "}", ")", "  }", "    y", "\n  a\n",
            "\n}\n",
        ];
        for _ in 0..300 {
            let tab = 1 + rand(4);
            let mut text = Rope::new();
            for _ in 0..rand(30) {
                text.insert(text.len_chars(), pieces[rand(pieces.len())]);
            }
            let mut version = 0;
            let mut inc = IndentFolds::new(&text, tab, version);
            for _ in 0..1 + rand(6) {
                // 1-3 edits per update, like one key's actions.
                for _ in 0..1 + rand(3) {
                    let len = text.len_chars();
                    let mut changes = Vec::new();
                    let mut at = 0;
                    for _ in 0..1 + rand(3) {
                        if at > len {
                            break;
                        }
                        let from = at + rand(len - at + 1);
                        let to = from + rand(len - from + 1).min(4);
                        let mut ins = String::new();
                        for _ in 0..rand(3) {
                            ins.push_str(pieces[rand(pieces.len())]);
                        }
                        changes.push((from, to, Some(ins)));
                        at = to + 1;
                    }
                    let cs = ChangeSet::from_changes(text.len_chars(), changes);
                    inc.note(&text, &cs, version);
                    cs.apply(&mut text);
                    version += 1;
                }
                inc.update(&text, version);
                let full = IndentFolds::new(&text, tab, version);
                let want = Folds::new(reference_indent_folds(&text, tab));
                let got = &inc.folds;
                assert_eq!(
                    (&got.ranges, &got.levels, got.depth),
                    (&full.folds.ranges, &full.folds.levels, full.folds.depth),
                    "{text:?}"
                );
                assert_eq!(
                    (&got.ranges, &got.levels, got.depth),
                    (&want.ranges, &want.levels, want.depth),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn indent_folds_nested_blocks() {
        let src = "fn a() {\n    x();\n    if y {\n        z();\n    }\n}\nlet b = 1;\n";
        assert_eq!(folds(src), vec![(0, 5), (2, 4)]);
    }

    #[test]
    fn indent_folds_skip_blank_and_shallow() {
        let src = "a\n\n  b\n\nc\n";
        assert_eq!(folds(src), vec![(0, 2)]);
        assert_eq!(folds("a\nb\nc\n"), Vec::<(usize, usize)>::new());
        assert_eq!(folds(""), Vec::<(usize, usize)>::new());
        // One deeper line is a one-line fold.
        assert_eq!(folds("a\n  b\nc\n"), vec![(0, 1)]);
    }

    #[test]
    fn levels_count_containers() {
        let r = vec![(0, 5), (2, 4), (6, 7)];
        assert_eq!(with_levels(&r), vec![((0, 5), 1), ((2, 4), 2), ((6, 7), 1)]);
        // Input order kept, duplicates share a level, a shared boundary
        // line is not nesting.
        let r = [(6, 7), (2, 4), (0, 5), (2, 4), (4, 9)];
        assert_eq!(
            with_levels(&r),
            vec![
                ((6, 7), 2),
                ((2, 4), 2),
                ((0, 5), 1),
                ((2, 4), 2),
                ((4, 9), 1)
            ]
        );
    }

    #[test]
    fn visible_steps_skip_closed() {
        let closed = vec![(1, 4), (6, 8)];
        assert_eq!(step_visible(&closed, 0, true), 1);
        assert_eq!(step_visible(&closed, 1, true), 5);
        assert_eq!(step_visible(&closed, 5, true), 6);
        assert_eq!(step_visible(&closed, 6, true), 9);
        assert_eq!(step_visible(&closed, 5, false), 1);
        assert_eq!(step_visible(&closed, 9, false), 6);
        assert_eq!(step_visible(&closed, 6, false), 5);
    }

    #[test]
    fn ancestors_outermost_first() {
        let r = vec![(0, 9), (2, 7), (4, 5)];
        assert_eq!(ancestors(&r, 5), vec![0, 2, 4]);
        assert_eq!(ancestors(&r, 4), vec![0, 2]);
        assert_eq!(ancestors(&r, 0), Vec::<usize>::new());
    }
}
