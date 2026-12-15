//! Item buffers: a buffer whose lines are items (picker rows), filtered by
//! a fuzzy query. The buffer's text is the shown items, one per line.

use std::path::PathBuf;

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::core::ids::{BufferId, PaneId};

/// A highlight group over the bytes `start..end` of an item's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub group: String,
}

/// What an item points at, for preview and confirm.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// An absolute path.
    Path(PathBuf),
    Buffer(BufferId),
}

/// A 0-based row and byte column, as the Lua API counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ItemPos {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// One line: no `\n` or `\r`.
    pub text: String,
    pub spans: Vec<Span>,
    pub target: Option<Target>,
    pub pos: Option<ItemPos>,
    pub end: Option<ItemPos>,
    /// Index of the Lua table this item came from (`neo.items.set`).
    pub lua: Option<u32>,
}

impl Item {
    pub fn plain(text: &str) -> Item {
        Item {
            text: one_line(text),
            spans: Vec::new(),
            target: None,
            pos: None,
            end: None,
            lua: None,
        }
    }
}

/// The char index of `pos` in `text`, clamped to the line.
pub fn pos_char(text: &ropey::Rope, pos: ItemPos) -> usize {
    let row = pos.row.min(text.len_lines().saturating_sub(1));
    let start = text.line_to_char(row);
    let line = crate::core::text::line_end(text, row) - start;
    let mut bytes = 0;
    let mut chars = 0;
    for c in text.slice(start..start + line).chars() {
        if bytes >= pos.col {
            break;
        }
        bytes += c.len_utf8();
        chars += 1;
    }
    start + chars
}

/// `text` with line breaks turned into spaces.
pub fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

fn matcher() -> Matcher {
    Matcher::new(Config::DEFAULT.match_paths())
}

/// A source that re-runs with each query instead of being filtered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Live {
    Grep(crate::finder::WalkOpts),
    /// `workspace/symbol` from this client.
    WorkspaceSymbols(crate::lsp::ClientId),
}

/// Shown items the buffer's text holds before a pane scrolls near its end.
pub const TEXT_ROWS: usize = if cfg!(test) { 50 } else { 1000 };

/// How long a query change or new items wait for nucleo before showing
/// what is matched so far (the rest comes from `tick`). Tests wait longer,
/// so results there are complete.
const MATCH_WAIT_MS: u64 = if cfg!(test) { 2000 } else { 10 };

#[derive(Default)]
pub struct ItemLayer {
    items: Vec<Item>,
    /// The indices of the shown items, in display order.
    shown: Vec<u32>,
    /// Fuzzy matching on worker threads (item indices, matched on their
    /// text); made on the first fuzzy query, then fed every item.
    nucleo: Option<nucleo::Nucleo<u32>>,
    /// nucleo is still matching: `tick` has more to show.
    matching: bool,
    /// Extra shown rows put in the buffer's text past `TEXT_ROWS` (grown as
    /// a pane scrolls near the end, by `want_rows`; reset by a new query).
    extra_rows: usize,
    query: String,
    pattern: Option<Pattern>,
    /// The query is a regex (smart case) instead of fuzzy.
    regex_mode: bool,
    /// The compiled regex query (`None`: empty, or it doesn't compile).
    regex: Option<regex::Regex>,
    /// The pane that previews the item under the cursor.
    pub preview: Option<PaneId>,
    /// A finder is still adding items.
    pub running: bool,
    pub live: Option<Live>,
    /// What the preview pane shows now (`None`: not set up yet).
    pub(crate) previewed: Option<Option<(Target, Option<ItemPos>)>>,
}

impl ItemLayer {
    pub fn new() -> ItemLayer {
        ItemLayer::default()
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }

    pub fn shown_len(&self) -> usize {
        self.shown.len()
    }

    /// How many shown items the buffer's text holds: building text for
    /// every match of a huge list would cost every keystroke, so it holds
    /// the best `TEXT_ROWS` and grows on demand.
    pub fn text_rows(&self) -> usize {
        self.shown.len().min(TEXT_ROWS + self.extra_rows)
    }

    /// Makes the text hold at least `rows` shown items (doubling, so
    /// scrolling through a long list rebuilds it rarely). Whether it grew.
    pub fn want_rows(&mut self, rows: usize) -> bool {
        let have = self.text_rows();
        if rows <= have || have == self.shown.len() {
            return false;
        }
        let total = (TEXT_ROWS + self.extra_rows).max(rows) * 2;
        self.extra_rows = total - TEXT_ROWS;
        true
    }

    /// The item shown on `row`.
    pub fn item_at_row(&self, row: usize) -> Option<&Item> {
        self.shown.get(row).map(|&i| &self.items[i as usize])
    }

    pub fn set_items(&mut self, items: Vec<Item>) {
        self.items = items;
        self.shown.clear();
        if let Some(n) = self.nucleo.as_mut() {
            n.restart(true);
            self.inject(0);
        }
        if self.fuzzy() {
            self.tick(MATCH_WAIT_MS);
            return;
        }
        let all: Vec<u32> = (0..self.items.len() as u32).collect();
        self.shown = self.matching(&all);
    }

    /// Whether the query is a fuzzy pattern (matched by nucleo).
    fn fuzzy(&self) -> bool {
        self.pattern.is_some() && !self.regex_mode
    }

    /// Hands nucleo the items from `first` on.
    fn inject(&self, first: usize) {
        let Some(n) = &self.nucleo else { return };
        let inj = n.injector();
        for (i, item) in self.items.iter().enumerate().skip(first) {
            inj.push(i as u32, |_, cols| cols[0] = item.text.as_str().into());
        }
    }

    /// Takes nucleo's latest results, waiting up to `wait_ms` for it to
    /// finish. Whether the shown items changed.
    pub fn tick(&mut self, wait_ms: u64) -> bool {
        let Some(n) = self
            .nucleo
            .as_mut()
            .filter(|_| self.pattern.is_some() && !self.regex_mode)
        else {
            self.matching = false;
            return false;
        };
        // A tick collects the last run and starts the next, so tick until
        // nothing runs or the wait is up.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
        let mut changed = false;
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            let status = n.tick(left.as_millis() as u64);
            changed |= status.changed;
            self.matching = status.running;
            if !status.running || left.is_zero() {
                break;
            }
        }
        if changed {
            let snap = n.snapshot();
            self.shown = snap.matched_items(..).map(|it| *it.data).collect();
        }
        changed
    }

    /// nucleo is still matching (call `tick` again soon).
    pub fn busy(&self) -> bool {
        self.matching
    }

    /// Adds items after the others, merging the matching ones in by score.
    pub fn push_items(&mut self, items: Vec<Item>) {
        let first = self.items.len() as u32;
        self.items.extend(items);
        self.inject(first as usize);
        if self.fuzzy() {
            self.tick(MATCH_WAIT_MS);
            return;
        }
        let new: Vec<u32> = (first..self.items.len() as u32).collect();
        let new = self.matching(&new);
        self.shown.extend(new);
    }

    pub fn set_query(&mut self, query: &str) {
        self.extra_rows = 0;
        let old = std::mem::replace(&mut self.query, query.to_string());
        let active = !query.trim().is_empty();
        self.pattern = (active && !self.regex_mode)
            .then(|| Pattern::parse(query, CaseMatching::Smart, Normalization::Smart));
        if self.fuzzy() {
            if self.nucleo.is_none() {
                self.nucleo = Some(nucleo::Nucleo::new(
                    Config::DEFAULT.match_paths(),
                    std::sync::Arc::new(|| {}),
                    None,
                    1,
                ));
                self.inject(0);
            }
            let append = query.starts_with(&old) && !old.ends_with('\\');
            let n = self.nucleo.as_mut().expect("made above");
            n.pattern
                .reparse(0, query, CaseMatching::Smart, Normalization::Smart, append);
            self.regex = None;
            self.tick(MATCH_WAIT_MS);
            return;
        }
        self.regex = (active && self.regex_mode)
            .then(|| {
                regex::RegexBuilder::new(query)
                    .case_insensitive(!query.chars().any(char::is_uppercase))
                    .build()
                    .ok()
            })
            .flatten();
        let all: Vec<u32> = (0..self.items.len() as u32).collect();
        self.shown = self.matching(&all);
    }

    pub fn regex(&self) -> bool {
        self.regex_mode
    }

    /// Switches between fuzzy and regex matching, keeping the query.
    pub fn set_regex(&mut self, on: bool) {
        self.regex_mode = on;
        let q = std::mem::take(&mut self.query);
        self.set_query(&q);
    }

    /// Records the query of a live source, which filters nothing itself.
    pub fn set_live_query(&mut self, query: &str) {
        self.query = query.to_string();
        self.pattern = None;
    }

    /// The items of `idxs` (ascending) that match without a fuzzy query
    /// (all, or the regex's), in source order.
    fn matching(&self, idxs: &[u32]) -> Vec<u32> {
        if !self.regex_mode || self.query.trim().is_empty() {
            return idxs.to_vec();
        }
        // A query that doesn't compile matches nothing.
        let Some(re) = &self.regex else {
            return Vec::new();
        };
        idxs.iter()
            .copied()
            .filter(|&idx| re.is_match(&self.items[idx as usize].text))
            .collect()
    }

    /// The char indices of `row`'s text that the query matched, sorted.
    pub fn hits(&self, row: usize, m: &mut Matcher) -> Vec<u32> {
        match self.item_at_row(row) {
            Some(item) => self.match_indices(&item.text, m),
            None => Vec::new(),
        }
    }

    /// The char indices of `text` the query matches, sorted: the fuzzy
    /// match, or the regex's first match.
    pub fn match_indices(&self, text: &str, m: &mut Matcher) -> Vec<u32> {
        if let Some(re) = &self.regex {
            return re.find(text).map_or_else(Vec::new, |hit| {
                let start = text[..hit.start()].chars().count() as u32;
                (start..start + hit.as_str().chars().count() as u32).collect()
            });
        }
        let Some(pattern) = &self.pattern else {
            return Vec::new();
        };
        let mut buf = Vec::new();
        let mut out = Vec::new();
        pattern.indices(Utf32Str::new(text, &mut buf), m, &mut out);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// A matcher for `hits`.
    pub fn matcher() -> Matcher {
        matcher()
    }

    /// The shown items' text, one per line.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for (i, s) in self.shown[..self.text_rows()].iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&self.items[*s as usize].text);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(texts: &[&str]) -> ItemLayer {
        let mut l = ItemLayer::new();
        l.set_items(texts.iter().map(|t| Item::plain(t)).collect());
        l
    }

    fn shown(l: &ItemLayer) -> Vec<String> {
        (0..l.shown_len())
            .map(|r| l.item_at_row(r).unwrap().text.clone())
            .collect()
    }

    #[test]
    fn fuzzy_query_filters_and_ranks() {
        let mut l = layer(&["zzz", "fab", "foo/bar.rs"]);
        l.set_query("fb");
        // A segment start after `/` scores higher.
        assert_eq!(shown(&l), vec!["foo/bar.rs", "fab"]);
        let mut m = ItemLayer::matcher();
        assert_eq!(l.hits(0, &mut m), vec![0, 4]);
        assert_eq!(l.hits(1, &mut m), vec![0, 2]);
        l.set_query("!foo");
        assert_eq!(shown(&l), vec!["zzz", "fab"]);
        l.set_query("'bar");
        assert_eq!(shown(&l), vec!["foo/bar.rs"]);
        l.set_query("");
        assert_eq!(shown(&l), vec!["zzz", "fab", "foo/bar.rs"]);
        assert_eq!(l.hits(0, &mut m), Vec::<u32>::new());
    }

    #[test]
    fn regex_mode_filters_in_source_order() {
        let mut l = layer(&["b.lua", "a.rs", "x.LUA", "lua.md"]);
        l.set_query("l.a$");
        assert!(shown(&l).is_empty(), "fuzzy: no item ends in `l.a`");
        l.set_regex(true);
        assert!(l.regex());
        assert_eq!(shown(&l), vec!["b.lua", "x.LUA"]);
        let mut m = ItemLayer::matcher();
        assert_eq!(l.hits(0, &mut m), vec![2, 3, 4]);
        l.set_query("LUA");
        assert_eq!(shown(&l), vec!["x.LUA"], "smart case");
        l.set_query("(");
        assert!(shown(&l).is_empty(), "a bad regex matches nothing");
        assert_eq!(l.match_indices("(", &mut m), Vec::<u32>::new());
        l.push_items(vec![Item::plain("(")]);
        assert!(shown(&l).is_empty());
        l.set_query("");
        assert_eq!(shown(&l).len(), 5);
        l.set_query("a");
        l.set_regex(false);
        assert_eq!(l.match_indices("xa", &mut m), vec![1]);
    }

    #[test]
    fn pushed_items_merge_by_score() {
        let mut l = layer(&["abc", "xyz"]);
        l.set_query("abc");
        l.push_items(vec![Item::plain("a_b_c"), Item::plain("abc!")]);
        let s = shown(&l);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0], "abc");
        assert!(s.contains(&"a_b_c".to_string()));
        assert_eq!(l.total(), 4);
    }

    #[test]
    fn many_items_keep_order_when_a_batch_arrives() {
        let mut l = ItemLayer::new();
        l.set_items(
            (0..20_000)
                .map(|i| Item::plain(&format!("f{i}.rs")))
                .collect(),
        );
        l.set_query("f1");
        let before = shown(&l);
        l.push_items(
            (20_000..21_000)
                .map(|i| Item::plain(&format!("f{i}.rs")))
                .collect(),
        );
        let after: Vec<String> = shown(&l)
            .into_iter()
            .filter(|t| before.contains(t))
            .collect();
        assert_eq!(after, before);
        // Without a query, a batch simply appends.
        l.set_query("");
        l.push_items(vec![Item::plain("last")]);
        assert_eq!(l.item_at_row(21_000).unwrap().text, "last");
    }

    #[test]
    fn text_is_one_line_per_shown_item() {
        let mut l = layer(&["a\nb", "c\r\nd"]);
        assert_eq!(l.text(), "a b\nc  d");
        l.set_query("cd");
        assert_eq!(l.text(), "c  d");
    }

    #[test]
    fn text_holds_the_best_rows_and_grows_on_demand() {
        let texts: Vec<String> = (0..300).map(|i| format!("item{i}")).collect();
        let mut l = ItemLayer::new();
        l.set_items(texts.iter().map(|t| Item::plain(t)).collect());
        assert_eq!(l.text_rows(), TEXT_ROWS);
        assert_eq!(l.text().lines().count(), TEXT_ROWS);
        assert!(!l.want_rows(TEXT_ROWS - 1));
        assert!(l.want_rows(TEXT_ROWS + 10));
        assert_eq!(l.text_rows(), (TEXT_ROWS + 10) * 2);
        assert!(l.want_rows(1000));
        assert_eq!(l.text_rows(), 300);
        assert!(!l.want_rows(5000), "all shown already");
        l.set_query("item1");
        assert!(l.text_rows() <= TEXT_ROWS);
    }
}
