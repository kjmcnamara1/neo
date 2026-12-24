//! Tree-sitter syntax support.

pub mod edit;
pub mod filetype;
pub mod language;
pub mod predicates;
pub mod queries;
pub mod runtime;

use std::cell::Cell;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ropey::Rope;
use tree_sitter::StreamingIterator;
use tree_sitter::{
    Language, Node, ParseOptions, ParseState, Parser, Point, QueryCursor, QueryCursorOptions,
    QueryCursorState, Range as TsRange, Tree,
};

use crate::core::changeset::ChangeSet;
use crate::core::ids::BufferId;
use filetype::{Filetypes, lang_for_injection};
use language::{LangResult, Languages};
use predicates::{CompiledQuery, MatchEnv, MatchMeta, eval, text_of};
use queries::Queries;

/// Wall-clock time one [`Syntax::update`] may spend parsing and running
/// injection queries.
pub const PARSE_BUDGET: Duration = Duration::from_millis(200);
/// Injection layers nest at most this deep (the root is depth 0).
pub const MAX_INJECTION_DEPTH: u32 = 8;
/// In-progress matches one query cursor may hold (as nvim).
const MATCH_LIMIT: u32 = 256;
/// The highlights query bound, per match limit (as nvim).
pub const QUERY_MATCH_LIMIT: u32 = MATCH_LIMIT;
/// Wall-clock time one [`Syntax::spans`] call may spend in queries.
pub const SPANS_BUDGET: Duration = Duration::from_millis(50);

/// Session-wide syntax state: the runtime path, loaded languages, compiled
/// queries and a parser.
pub struct SyntaxLoader {
    pub languages: Languages,
    pub queries: Queries,
    /// A string-library-only state for `lua-match?` and `gsub!`.
    pub patterns_lua: mlua::Lua,
    dirs: Vec<PathBuf>,
    parser: Parser,
    budget: Duration,
    /// Wall-clock time one [`Syntax::matches`] call may spend in queries.
    match_budget: Duration,
    /// Language failures and update errors not yet taken.
    errors: Vec<String>,
    /// What was already queued in `errors`, so each is reported once.
    reported: HashSet<String>,
    /// Log-only notices (timeouts) already logged.
    logged: HashSet<String>,
    /// The same for [`Syntax::spans`], which only has `&self`.
    spans_logged: Mutex<HashSet<String>>,
    /// Languages resolved (not from the cache) as `Missing` or `Ready`
    /// since the last [`SyntaxLoader::take_resolved`]: the auto-install
    /// candidates.
    resolved: Vec<String>,
}

impl Default for SyntaxLoader {
    fn default() -> Self {
        SyntaxLoader::new()
    }
}

impl SyntaxLoader {
    pub fn new() -> SyntaxLoader {
        SyntaxLoader {
            languages: Languages::default(),
            queries: Queries::default(),
            patterns_lua: mlua::Lua::new_with(mlua::StdLib::STRING, mlua::LuaOptions::default())
                .expect("a string-only Lua state"),
            dirs: Vec::new(),
            parser: Parser::new(),
            budget: PARSE_BUDGET,
            match_budget: SPANS_BUDGET,
            errors: Vec::new(),
            reported: HashSet::new(),
            logged: HashSet::new(),
            spans_logged: Mutex::new(HashSet::new()),
            resolved: Vec::new(),
        }
    }

    /// The runtime path. Caches are keyed by language name only, so a
    /// different path clears them; `true` then, and the caller must reparse
    /// every syntax (clean ones would never re-warm their queries).
    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) -> bool {
        if dirs == self.dirs {
            return false;
        }
        self.dirs = dirs;
        self.clear();
        true
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// Forgets loaded languages, compiled queries and what was reported
    /// (`:reload-config`).
    pub fn clear(&mut self) {
        self.languages.clear();
        self.queries.clear();
        self.reported.clear();
        self.logged.clear();
        self.spans_logged
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Logs `msg` once per [`SyntaxLoader::clear`], from `&self`.
    fn log_once(&self, msg: String) {
        let mut seen = self.spans_logged.lock().unwrap_or_else(|e| e.into_inner());
        if seen.insert(msg.clone()) {
            eprintln!("{msg}");
        }
    }

    /// The one place a language is resolved. `Missing` is silent (the hook
    /// for installing grammars on first use); `Failed` is queued once for
    /// [`SyntaxLoader::take_errors`].
    pub fn language(&mut self, lang: &str) -> Option<Language> {
        let fresh = !self.languages.is_cached(lang);
        match self.languages.get(&self.dirs, lang) {
            LangResult::Ready(l) => {
                if fresh {
                    self.resolved.push(lang.to_string());
                }
                Some(l)
            }
            LangResult::Missing => {
                if fresh {
                    self.resolved.push(lang.to_string());
                }
                None
            }
            LangResult::Failed(msg) => {
                self.report(msg);
                None
            }
        }
    }

    /// Languages freshly resolved as `Missing` or `Ready` since the last
    /// call (each once per cache entry). A `Failed` one is never listed.
    pub fn take_resolved(&mut self) -> Vec<String> {
        std::mem::take(&mut self.resolved)
    }

    /// Forgets `lang`'s language and queries, so the next use reloads them
    /// (after it is installed).
    pub fn forget(&mut self, lang: &str) {
        self.languages.forget(lang);
        self.queries.forget(lang);
    }

    /// The compiled `kind` query of `lang`, if it has one.
    pub fn query(&mut self, lang: &str, kind: &str) -> Option<Arc<CompiledQuery>> {
        self.queries
            .get(&self.dirs, &mut self.languages, lang, kind)
    }

    /// The `kind` query of `lang` only if it is already compiled: never
    /// reads or compiles, so rendering (which holds `&Session`) can use it.
    /// [`Syntax::update`] warms the `highlights` and `injections` queries of
    /// every layer language, so a layer whose query isn't cached here is one
    /// with no query (or a broken one).
    pub fn cached_query(&self, lang: &str, kind: &str) -> Option<Arc<CompiledQuery>> {
        self.queries.cached(lang, kind)
    }

    /// Queues `msg` for [`SyntaxLoader::take_errors`] unless it was already
    /// reported since the last [`SyntaxLoader::clear`].
    pub fn report(&mut self, msg: String) {
        if self.reported.insert(msg.clone()) {
            self.errors.push(msg);
        }
    }

    /// Language failures, update errors and query errors not yet taken.
    pub fn take_errors(&mut self) -> Vec<String> {
        let mut out = std::mem::take(&mut self.errors);
        out.extend(self.queries.take_errors());
        out
    }

    pub fn parse_budget(&self) -> Duration {
        self.budget
    }

    pub fn report_timeout(&mut self, lang: &str, path: Option<&Path>) {
        let what = path.map_or_else(|| "[scratch]".to_string(), |p| p.display().to_string());
        if self.logged.insert(format!("timeout {what}")) {
            eprintln!(
                "treesitter: {lang}: parsing {what} took over {}ms; shown unhighlighted",
                self.budget.as_millis()
            );
        }
    }

    #[cfg(test)]
    pub fn set_budget(&mut self, budget: Duration) {
        self.budget = budget;
    }

    /// Sets the [`Syntax::matches`] budget (the parse budget is
    /// [`SyntaxLoader::set_budget`]).
    #[cfg(test)]
    pub fn set_match_budget(&mut self, budget: Duration) {
        self.match_budget = budget;
    }
}

/// One parsed tree: the root document, or an injection.
pub struct Layer {
    pub lang: String,
    pub tree: Tree,
    /// The byte ranges this layer parses. Empty for the root (the whole
    /// text).
    pub ranges: Vec<tree_sitter::Range>,
    pub depth: u32,
}

/// One highlight capture over chars `start..end`, as a group name like
/// `@keyword.lua`. Among the spans covering a char, the one with the
/// greatest `(priority, depth, order)` wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlSpan {
    pub start: usize,
    pub end: usize,
    pub group: Arc<str>,
    pub priority: u32,
    /// The layer's injection depth: deeper layers beat their parents.
    pub depth: u32,
    /// The pattern index: later patterns win ties.
    pub order: u32,
}

#[derive(Clone, Debug)]
pub struct ParseRequest {
    pub buf: BufferId,
    pub version: i32,
    pub lang: String,
    pub text: Rope,
    pub language: Language,
    pub budget: Duration,
}

#[derive(Debug)]
pub struct ParseOutcome {
    pub buf: BufferId,
    pub version: i32,
    pub lang: String,
    pub tree: Option<Tree>,
    pub timed_out: bool,
    pub error: Option<String>,
}

/// Parses a cloned buffer off the server thread without touching `Session` or `SyntaxLoader`.
pub fn parse_async(req: ParseRequest) -> ParseOutcome {
    let mut parser = Parser::new();
    let deadline = Instant::now().checked_add(req.budget);
    match parse_tree(&mut parser, &req.text, &req.language, &[], None, deadline) {
        Ok(Some(tree)) => ParseOutcome {
            buf: req.buf,
            version: req.version,
            lang: req.lang,
            tree: Some(tree),
            timed_out: false,
            error: None,
        },
        Ok(None) => {
            let err = format!("treesitter: {}: parser rejected the language", req.lang);
            ParseOutcome {
                buf: req.buf,
                version: req.version,
                lang: req.lang,
                tree: None,
                timed_out: false,
                error: Some(err),
            }
        }
        Err(Stop::Timeout) => ParseOutcome {
            buf: req.buf,
            version: req.version,
            lang: req.lang,
            tree: None,
            timed_out: true,
            error: None,
        },
        Err(Stop::Error(e)) => ParseOutcome {
            buf: req.buf,
            version: req.version,
            lang: req.lang,
            tree: None,
            timed_out: false,
            error: Some(e),
        },
    }
}

/// A buffer's syntax: its root tree plus injection layers, ordered by depth.
static NEXT_SYNTAX_REV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_syntax_rev() -> u64 {
    NEXT_SYNTAX_REV.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct Syntax {
    pub lang: String,
    pub layers: Vec<Layer>,
    /// Incremented whenever the parse tree changes (used by render caches).
    pub rev: u64,
    /// The text changed since the last [`Syntax::update`].
    pub dirty: bool,
    /// An update ran out of time; layers stay empty. Edits don't retry
    /// (each would spend the whole budget again): only a new `Syntax`
    /// (reload, re-detect, runtime path change) does, or the text shrinking
    /// below half of [`Syntax::failed_len`].
    pub failed: bool,
    /// The text's byte length when the update failed.
    pub failed_len: usize,
}

impl Syntax {
    /// Dirty, so the first [`Syntax::update`] parses.
    pub fn new(lang: String) -> Syntax {
        Syntax {
            lang,
            layers: Vec::new(),
            rev: next_syntax_rev(),
            dirty: true,
            failed: false,
            failed_len: 0,
        }
    }

    pub fn timed_out(lang: String, failed_len: usize) -> Syntax {
        Syntax {
            lang,
            layers: Vec::new(),
            rev: next_syntax_rev(),
            dirty: false,
            failed: true,
            failed_len,
        }
    }

    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Tells every tree about `cs` before it is applied to `old`, and marks
    /// the syntax dirty. After a timeout, [`Syntax::update`] decides whether
    /// to retry.
    pub fn edit(&mut self, old: &Rope, cs: &ChangeSet) {
        if cs.is_identity() {
            return;
        }
        if !self.layers.is_empty() {
            let edits = edit::input_edits(old, cs);
            for layer in &mut self.layers {
                for e in &edits {
                    layer.tree.edit(e);
                    for r in &mut layer.ranges {
                        e.edit_range(r);
                    }
                }
            }
        }
        self.dirty = true;
    }

    /// Reparses a dirty syntax: the root incrementally, then the injection
    /// layers its `injections` query finds, recursively up to
    /// [`MAX_INJECTION_DEPTH`]. Warms the `highlights` and `injections`
    /// queries of every layer language. A language that isn't available
    /// leaves no layers. Running past the loader's budget drops every layer
    /// and sets `failed`; later updates don't parse until the text is under
    /// half its length at the failure. `Err` only for a root
    /// language the parser rejects.
    pub fn update(
        &mut self,
        text: &Rope,
        path: Option<&Path>,
        loader: &mut SyntaxLoader,
        user_lua: Option<&mlua::Lua>,
        filetypes: &Filetypes,
    ) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        self.dirty = false;
        if self.failed && text.len_bytes() >= self.failed_len.div_ceil(2) {
            return Ok(());
        }
        let old = std::mem::take(&mut self.layers);
        let Some(language) = loader.language(&self.lang) else {
            return Ok(());
        };
        let mut run = Run {
            text,
            path,
            user_lua,
            filetypes,
            deadline: Instant::now().checked_add(loader.budget),
            old: old.into_iter().map(Some).collect(),
        };
        match run.layers(loader, &self.lang, &language, None) {
            Ok(layers) => {
                self.layers = layers;
                self.failed = false;
                self.rev = next_syntax_rev();
                Ok(())
            }
            Err(Stop::Timeout) => {
                self.failed = true;
                self.failed_len = text.len_bytes();
                loader.report_timeout(&self.lang, path);
                Ok(())
            }
            Err(Stop::Error(e)) => Err(e),
        }
    }

    /// Installs a root `Tree` parsed off-thread, warms queries, runs injection layers, and bumps `gen`.
    pub fn finish_root_update(
        &mut self,
        tree: Tree,
        text: &Rope,
        path: Option<&Path>,
        loader: &mut SyntaxLoader,
        user_lua: Option<&mlua::Lua>,
        filetypes: &Filetypes,
    ) -> Result<(), String> {
        let Some(language) = loader.language(&self.lang) else {
            return Ok(());
        };
        self.dirty = false;
        self.failed = false;
        let mut run = Run {
            text,
            path,
            user_lua,
            filetypes,
            deadline: Instant::now().checked_add(loader.budget),
            old: Vec::new(),
        };
        match run.layers(loader, &self.lang, &language, Some(tree)) {
            Ok(layers) => {
                self.layers = layers;
                self.rev = next_syntax_rev();
                Ok(())
            }
            Err(Stop::Timeout) => {
                self.failed = true;
                self.failed_len = text.len_bytes();
                loader.report_timeout(&self.lang, path);
                Ok(())
            }
            Err(Stop::Error(e)) => Err(e),
        }
    }
}

impl Syntax {
    /// The highlight captures of every layer over `chars` (clamped to the
    /// text), as `@<capture>.<layer lang>` groups. Captures named `_…` are
    /// skipped. Uses only queries the loader already compiled (see
    /// [`SyntaxLoader::cached_query`]): [`Syntax::update`] warms them, so
    /// rendering never compiles. A layer without a cached query, or one that
    /// runs past [`SPANS_BUDGET`], adds no spans this call; one that hits
    /// [`QUERY_MATCH_LIMIT`] keeps the matches it found. Bounds are logged
    /// once.
    pub fn spans(
        &self,
        text: &Rope,
        chars: std::ops::Range<usize>,
        loader: &SyntaxLoader,
        env: &MatchEnv,
    ) -> Vec<HlSpan> {
        let len = text.len_chars();
        let chars = chars.start.min(len)..chars.end.min(len);
        if chars.is_empty() {
            return Vec::new();
        }
        let bytes = text.char_to_byte(chars.start)..text.char_to_byte(chars.end);
        let deadline = Instant::now().checked_add(SPANS_BUDGET);
        let expired = || deadline.is_some_and(|d| Instant::now() >= d);
        let mut out = Vec::new();
        for layer in &self.layers {
            let visible = layer.ranges.is_empty()
                || layer
                    .ranges
                    .iter()
                    .any(|r| r.start_byte < bytes.end && bytes.start < r.end_byte);
            if !visible {
                continue;
            }
            let Some(q) = loader.cached_query(&layer.lang, "highlights") else {
                continue;
            };
            // One group name per capture, built once per layer.
            let groups: Vec<Option<Arc<str>>> = q
                .query
                .capture_names()
                .iter()
                .map(|n| (!n.starts_with('_')).then(|| format!("@{n}.{}", layer.lang).into()))
                .collect();
            let timed_out = Cell::new(false);
            let mut progress = |_: &QueryCursorState| {
                if expired() {
                    timed_out.set(true);
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let mut cursor = QueryCursor::new();
            cursor.set_match_limit(QUERY_MATCH_LIMIT);
            cursor.set_byte_range(bytes.clone());
            let provider = |node: Node| bytes_of(text, node.byte_range());
            let mut matches = cursor.matches_with_options(
                &q.query,
                layer.tree.root_node(),
                provider,
                QueryCursorOptions::new().progress_callback(&mut progress),
            );
            let mut spans = Vec::new();
            while let Some(m) = matches.next() {
                let Some(meta) = eval(&q.patterns[m.pattern_index], m, &q.query, env) else {
                    continue;
                };
                for (idx, r) in &meta.ranges {
                    let Some(group) = groups.get(*idx as usize).and_then(Option::clone) else {
                        continue;
                    };
                    let r = r.start.min(text.len_bytes())..r.end.min(text.len_bytes());
                    if r.start >= r.end || r.end <= bytes.start || bytes.end <= r.start {
                        continue;
                    }
                    spans.push(HlSpan {
                        start: text.byte_to_char(r.start),
                        end: text.byte_to_char(r.end),
                        group,
                        priority: meta.priority,
                        depth: layer.depth,
                        order: m.pattern_index as u32,
                    });
                }
            }
            drop(matches);
            if timed_out.get() {
                loader.log_once(format!(
                    "treesitter: {}: highlighting took over {}ms; shown unhighlighted",
                    layer.lang,
                    SPANS_BUDGET.as_millis()
                ));
                // Every later layer would time out too.
                break;
            }
            if cursor.did_exceed_match_limit() {
                // Some matches were dropped; keep the rest (as nvim).
                loader.log_once(format!(
                    "treesitter: {}: highlights query hit the match limit ({QUERY_MATCH_LIMIT}); \
                     highlighting may be incomplete",
                    layer.lang
                ));
            }
            out.extend(spans);
        }
        out
    }

    /// The `folds.scm` `@fold` captures of every layer as inclusive
    /// line ranges, for `foldmethod=syntax`. Uses only cached
    /// queries; patterns run without predicate evaluation (a
    /// `folds.scm` that predicates on text may over- or under-match).
    pub fn fold_ranges(&self, text: &Rope, loader: &SyntaxLoader) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for layer in &self.layers {
            let Some(q) = loader.cached_query(&layer.lang, "folds") else {
                continue;
            };
            let Some(fold_idx) = q.query.capture_names().iter().position(|n| *n == "fold") else {
                continue;
            };
            let mut cursor = QueryCursor::new();
            cursor.set_match_limit(QUERY_MATCH_LIMIT);
            let provider = |node: Node| bytes_of(text, node.byte_range());
            let mut matches = cursor.matches_with_options(
                &q.query,
                layer.tree.root_node(),
                provider,
                QueryCursorOptions::default(),
            );
            while let Some(m) = matches.next() {
                for cap in m.captures() {
                    if cap.index as usize != fold_idx {
                        continue;
                    }
                    let r = cap.node.byte_range();
                    let end = r.end.min(text.len_bytes());
                    let start_line = text.byte_to_line(r.start.min(text.len_bytes()));
                    let mut end_line = text.byte_to_line(end);
                    // A node ending at column 0 of the next line folds
                    // up to the line before.
                    if end_line > start_line && text.line_to_byte(end_line) == end {
                        end_line -= 1;
                    }
                    if end_line > start_line {
                        out.push((start_line, end_line));
                    }
                }
            }
        }
        crate::core::fold::normalize(out)
    }

    /// The `indents.scm` captures of every layer as
    /// `(start_line, end_line, name, start_col)` with `name` one of
    /// `indent`/`auto`/`stop` (byte columns become char columns), for
    /// smart auto-indent, for nodes intersecting `bytes`. Cached
    /// queries only, no predicate evaluation.
    pub fn indent_captures(
        &self,
        text: &Rope,
        loader: &SyntaxLoader,
        bytes: std::ops::Range<usize>,
    ) -> Vec<(usize, usize, String, usize)> {
        let mut out = Vec::new();
        for layer in &self.layers {
            let Some(q) = loader.cached_query(&layer.lang, "indents") else {
                continue;
            };
            let names = q.query.capture_names();
            let mut cursor = QueryCursor::new();
            cursor.set_match_limit(QUERY_MATCH_LIMIT);
            cursor.set_byte_range(bytes.clone());
            let provider = |node: Node| bytes_of(text, node.byte_range());
            let mut matches = cursor.matches_with_options(
                &q.query,
                layer.tree.root_node(),
                provider,
                QueryCursorOptions::default(),
            );
            while let Some(m) = matches.next() {
                for cap in m.captures() {
                    let name = names[cap.index as usize];
                    if !matches!(name, "indent" | "auto" | "stop") {
                        continue;
                    }
                    let r = cap.node.byte_range();
                    let end = r.end.min(text.len_bytes());
                    let start_line = text.byte_to_line(r.start.min(text.len_bytes()));
                    let mut end_line = text.byte_to_line(end);
                    if end_line > start_line && text.line_to_byte(end_line) == end {
                        end_line -= 1;
                    }
                    let start_col = text.byte_to_char(r.start.min(text.len_bytes()))
                        - text.line_to_char(start_line);
                    out.push((start_line, end_line, name.to_string(), start_col));
                }
            }
        }
        out
    }

    /// The node path at `byte`: `(kind, lang, (start_row, start_col,
    /// end_row, end_col))` per node, outermost first, from the deepest
    /// layer holding a node there. Empty when nothing covers it.
    pub fn node_path(&self, byte: usize) -> Vec<NodePathEntry> {
        let mut best: Option<(usize, &Layer, Node)> = None;
        for layer in &self.layers {
            let Some(node) = layer.tree.root_node().descendant_for_byte_range(byte, byte) else {
                continue;
            };
            let span = node.end_byte() - node.start_byte();
            if best.as_ref().is_none_or(|(s, _, _)| span < *s) {
                best = Some((span, layer, node));
            }
        }
        let Some((_, layer, node)) = best else {
            return Vec::new();
        };
        let mut path = Vec::new();
        let mut cur = Some(node);
        while let Some(n) = cur {
            let s = n.start_position();
            let e = n.end_position();
            path.push((
                n.kind().to_string(),
                layer.lang.clone(),
                (s.row, s.column, e.row, e.column),
            ));
            cur = n.parent();
        }
        path.reverse();
        path
    }

    /// The smallest named node containing bytes `from..to` among the layers
    /// shallower than `below` whose ranges cover them, with its layer's
    /// depth; on a tie the deeper layer wins.
    fn node_covering(&self, from: usize, to: usize, below: u32) -> Option<(u32, Node<'_>)> {
        let mut best: Option<(u32, Node)> = None;
        for l in &self.layers {
            let covers = l.ranges.is_empty()
                || l.ranges
                    .iter()
                    .any(|r| r.start_byte <= from && to <= r.end_byte);
            if l.depth >= below || !covers {
                continue;
            }
            let Some(n) = l.tree.root_node().named_descendant_for_byte_range(from, to) else {
                continue;
            };
            if n.start_byte() > from || n.end_byte() < to {
                continue;
            }
            let len = n.end_byte() - n.start_byte();
            if best.is_none_or(|(d, b)| {
                let blen = b.end_byte() - b.start_byte();
                len < blen || (len == blen && l.depth > d)
            }) {
                best = Some((l.depth, n));
            }
        }
        best
    }

    /// `n`'s parent, or for an injection's root the host node around it.
    fn parent_across<'a>(&'a self, depth: u32, n: Node<'a>) -> Option<(u32, Node<'a>)> {
        match n.parent() {
            Some(p) => Some((depth, p)),
            None => self.node_covering(n.start_byte(), n.end_byte(), depth),
        }
    }

    /// Helix's `expand_selection`: the smallest node strictly containing
    /// bytes `from..to`, in the innermost layer (climbing out of
    /// injections).
    pub fn expand_node(&self, from: usize, to: usize) -> Option<std::ops::Range<usize>> {
        let (mut d, mut n) = self.node_covering(from, to, u32::MAX)?;
        while n.byte_range() == (from..to) {
            (d, n) = self.parent_across(d, n)?;
        }
        Some(n.byte_range())
    }

    /// Helix's `shrink_selection`: the first non-empty named child of the
    /// smallest node containing bytes `from..to`.
    pub fn shrink_node(&self, from: usize, to: usize) -> Option<std::ops::Range<usize>> {
        let (_, n) = self.node_covering(from, to, u32::MAX)?;
        let mut c = n.walk();
        n.named_children(&mut c)
            .map(|c| c.byte_range())
            .find(|r| !r.is_empty())
    }

    /// Helix's `select_next_sibling`/`select_prev_sibling`: the next or
    /// previous non-empty named sibling of the smallest node containing
    /// bytes `from..to`, else of its nearest ancestor that has one.
    pub fn sibling_node(
        &self,
        from: usize,
        to: usize,
        forward: bool,
    ) -> Option<std::ops::Range<usize>> {
        fn step(n: Node<'_>, forward: bool) -> Option<Node<'_>> {
            if forward {
                n.next_named_sibling()
            } else {
                n.prev_named_sibling()
            }
        }
        let (mut d, mut n) = self.node_covering(from, to, u32::MAX)?;
        loop {
            let mut s = step(n, forward);
            while let Some(x) = s.filter(|x| x.byte_range().is_empty()) {
                s = step(x, forward);
            }
            if let Some(s) = s {
                return Some(s.byte_range());
            }
            (d, n) = self.parent_across(d, n)?;
        }
    }
}

/// One entry of [`Syntax::node_path`]: node kind, layer language, and
/// `(start_row, start_col, end_row, end_col)` in bytes.
pub type NodePathEntry = (String, String, (usize, usize, usize, usize));

/// One query match: the layer's language and its captures by name (no
/// `@`), as byte ranges. All ranges one capture got in the match (several
/// nodes of a quantified capture) are merged into their spanning range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TsMatch {
    pub lang: String,
    pub captures: Vec<(String, std::ops::Range<usize>)>,
}

impl Syntax {
    /// The `kind` query's (e.g. `textobjects`) matches in every layer that
    /// intersects `bytes`, compiling the query on demand. Predicates and
    /// directives apply as for highlighting. `None` when the queries ran
    /// past the loader's match budget ([`SPANS_BUDGET`]). A layer without
    /// the query has no matches.
    pub fn matches(
        &self,
        text: &Rope,
        bytes: std::ops::Range<usize>,
        kind: &str,
        loader: &mut SyntaxLoader,
        env: &MatchEnv,
    ) -> Option<Vec<TsMatch>> {
        let deadline = Instant::now().checked_add(loader.match_budget);
        let expired = || deadline.is_some_and(|d| Instant::now() >= d);
        let mut out = Vec::new();
        for layer in &self.layers {
            let visible = layer.ranges.is_empty()
                || layer
                    .ranges
                    .iter()
                    .any(|r| r.start_byte < bytes.end && bytes.start < r.end_byte);
            if !visible {
                continue;
            }
            let Some(q) = loader.query(&layer.lang, kind) else {
                continue;
            };
            // The progress callback may never run on a small tree.
            let timed_out = Cell::new(expired());
            let mut progress = |_: &QueryCursorState| {
                if expired() {
                    timed_out.set(true);
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let mut cursor = QueryCursor::new();
            cursor.set_match_limit(QUERY_MATCH_LIMIT);
            cursor.set_byte_range(bytes.clone());
            let provider = |node: Node| bytes_of(text, node.byte_range());
            let mut found = cursor.matches_with_options(
                &q.query,
                layer.tree.root_node(),
                provider,
                QueryCursorOptions::new().progress_callback(&mut progress),
            );
            while !timed_out.get()
                && let Some(m) = found.next()
            {
                let Some(meta) = eval(&q.patterns[m.pattern_index], m, &q.query, env) else {
                    continue;
                };
                let mut merged: Vec<(u32, std::ops::Range<usize>)> = Vec::new();
                for (idx, r) in &meta.ranges {
                    match merged.iter_mut().find(|(i, _)| i == idx) {
                        Some((_, span)) => {
                            span.start = span.start.min(r.start);
                            span.end = span.end.max(r.end);
                        }
                        None => merged.push((*idx, r.clone())),
                    }
                }
                let names = q.query.capture_names();
                let captures = merged
                    .into_iter()
                    .filter_map(|(i, r)| Some((names.get(i as usize)?.to_string(), r)))
                    .collect();
                out.push(TsMatch {
                    lang: layer.lang.clone(),
                    captures,
                });
            }
            drop(found);
            if timed_out.get() {
                loader.log_once(format!(
                    "treesitter: {}: {kind} query took over {}ms",
                    layer.lang,
                    loader.match_budget.as_millis()
                ));
                return None;
            }
        }
        Some(out)
    }
}

/// Why an update stopped early.
enum Stop {
    Timeout,
    Error(String),
}

/// One [`Syntax::update`] in progress.
struct Run<'a> {
    text: &'a Rope,
    path: Option<&'a Path>,
    user_lua: Option<&'a mlua::Lua>,
    filetypes: &'a Filetypes,
    /// `None` when the budget is too large to represent: no limit.
    deadline: Option<Instant>,
    /// The previous layers (already edited), taken as they are reused.
    old: Vec<Option<Layer>>,
}

/// An injection one match asks for.
struct Found {
    lang: String,
    ranges: Vec<TsRange>,
    combined: bool,
}

impl Run<'_> {
    fn expired(&self) -> bool {
        self.deadline.is_some_and(|d| Instant::now() >= d)
    }

    /// [`warm`]s `lang`, outside the budget: compiling is once per cache
    /// lifetime, and counting it would time out the first parse of a file
    /// whose languages are new (markdown's are slow to compile).
    fn warm(&mut self, loader: &mut SyntaxLoader, lang: &str) {
        let started = Instant::now();
        warm(loader, lang);
        self.deadline = self.deadline.and_then(|d| d.checked_add(started.elapsed()));
    }

    /// Every layer, breadth first, so layers are ordered by depth.
    fn layers(
        &mut self,
        loader: &mut SyntaxLoader,
        lang: &str,
        language: &Language,
        prefetched_root: Option<Tree>,
    ) -> Result<Vec<Layer>, Stop> {
        self.warm(loader, lang);
        let tree = match prefetched_root {
            Some(t) => t,
            None => {
                let old_root = match self.old.first_mut() {
                    Some(slot)
                        if slot
                            .as_ref()
                            .is_some_and(|l| l.depth == 0 && l.lang == lang) =>
                    {
                        slot.take()
                    }
                    _ => None,
                };
                self.parse(loader, language, &[], old_root.as_ref().map(|l| &l.tree))?
                    .ok_or_else(|| {
                        Stop::Error(format!("treesitter: {lang}: parser rejected the language"))
                    })?
            }
        };
        let mut layers = vec![Layer {
            lang: lang.to_string(),
            tree,
            ranges: Vec::new(),
            depth: 0,
        }];
        // Index of each layer's parent (the root is its own).
        let mut parents = vec![0];
        let mut i = 0;
        while i < layers.len() {
            if self.expired() {
                return Err(Stop::Timeout);
            }
            let depth = layers[i].depth + 1;
            if depth <= MAX_INJECTION_DEPTH {
                let parent_lang = layers[parents[i]].lang.clone();
                let found = self.injections(loader, &layers[i], &parent_lang)?;
                for (lang, ranges) in group(found) {
                    let Some(language) = loader.language(&lang) else {
                        continue;
                    };
                    self.warm(loader, &lang);
                    let ranges = clip(normalize(ranges), &layers[i].ranges);
                    let Some(first) = ranges.first().map(|r| r.start_byte) else {
                        continue;
                    };
                    let old = self.take_old(&lang, depth, first);
                    let Some(tree) =
                        self.parse(loader, &language, &ranges, old.as_ref().map(|l| &l.tree))?
                    else {
                        continue;
                    };
                    layers.push(Layer {
                        lang,
                        tree,
                        ranges,
                        depth,
                    });
                    parents.push(i);
                }
            }
            i += 1;
        }
        Ok(layers)
    }

    /// An unused old layer to reparse incrementally from: same language and
    /// depth, starting at the same (edited) byte.
    fn take_old(&mut self, lang: &str, depth: u32, start: usize) -> Option<Layer> {
        self.old
            .iter_mut()
            .find(|slot| {
                slot.as_ref().is_some_and(|l| {
                    l.lang == lang
                        && l.depth == depth
                        && l.ranges.first().is_some_and(|r| r.start_byte == start)
                })
            })
            .and_then(Option::take)
    }

    /// Parses `ranges` (empty: the whole text). `Ok(None)` when the parser
    /// rejects the language or ranges.
    fn parse(
        &self,
        loader: &mut SyntaxLoader,
        language: &Language,
        ranges: &[TsRange],
        old: Option<&Tree>,
    ) -> Result<Option<Tree>, Stop> {
        parse_tree(
            &mut loader.parser,
            self.text,
            language,
            ranges,
            old,
            self.deadline,
        )
    }

    /// What `layer`'s `injections` query asks for.
    fn injections(
        &self,
        loader: &mut SyntaxLoader,
        layer: &Layer,
        parent_lang: &str,
    ) -> Result<Vec<Found>, Stop> {
        let Some(q) = loader.query(&layer.lang, "injections") else {
            return Ok(Vec::new());
        };
        let Some(content) = q.query.capture_index_for_name("injection.content") else {
            return Ok(Vec::new());
        };
        let lang_capture = q.query.capture_index_for_name("injection.language");
        let text = self.text;
        let env = MatchEnv {
            text,
            path: self.path,
            patterns_lua: &loader.patterns_lua,
            user_lua: self.user_lua,
        };
        let timed_out = Cell::new(false);
        let mut progress = |_: &QueryCursorState| {
            if self.expired() {
                timed_out.set(true);
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(MATCH_LIMIT);
        let provider = |node: Node| bytes_of(text, node.byte_range());
        let mut matches = cursor.matches_with_options(
            &q.query,
            layer.tree.root_node(),
            provider,
            QueryCursorOptions::new().progress_callback(&mut progress),
        );
        let mut found = Vec::new();
        while let Some(m) = matches.next() {
            let Some(meta) = eval(&q.patterns[m.pattern_index], m, &q.query, &env) else {
                continue;
            };
            let name = if let Some(Some(v)) = prop(&meta, "injection.language") {
                Some(v.to_string())
            } else if prop(&meta, "injection.self").is_some() {
                Some(layer.lang.clone())
            } else if prop(&meta, "injection.parent").is_some() {
                Some(parent_lang.to_string())
            } else {
                lang_capture.and_then(|c| capture_text(&meta, c, text))
            };
            let Some(lang) = name.and_then(|n| lang_for_injection(&n, self.filetypes)) else {
                continue;
            };
            let include_children = prop(&meta, "injection.include-children").is_some();
            let mut ranges = Vec::new();
            // `meta.ranges` follows `m.captures`, adjusted by directives.
            for (cap, (idx, r)) in m.captures().iter().zip(&meta.ranges) {
                if *idx == content {
                    ranges.extend(node_ranges(text, cap.node, r.clone(), include_children));
                }
            }
            if !ranges.is_empty() {
                found.push(Found {
                    lang,
                    ranges,
                    combined: prop(&meta, "injection.combined").is_some(),
                });
            }
        }
        drop(matches);
        if timed_out.get() {
            return Err(Stop::Timeout);
        }
        Ok(found)
    }
}

fn parse_tree(
    parser: &mut Parser,
    text: &Rope,
    language: &Language,
    ranges: &[TsRange],
    old: Option<&Tree>,
    deadline: Option<Instant>,
) -> Result<Option<Tree>, Stop> {
    if parser.set_language(language).is_err() || parser.set_included_ranges(ranges).is_err() {
        return Ok(None);
    }
    let timed_out = Cell::new(false);
    let mut progress = |_: &ParseState| {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            timed_out.set(true);
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let mut read = |byte: usize, _: Point| read_at(text, byte);
    let tree = parser.parse_with_options(
        &mut read,
        old,
        Some(ParseOptions::new().progress_callback(&mut progress)),
    );
    match tree {
        Some(t) => Ok(Some(t)),
        None => {
            // A cancelled parse would otherwise resume on the next call.
            parser.reset();
            if timed_out.get() {
                Err(Stop::Timeout)
            } else {
                Ok(None)
            }
        }
    }
}

/// Compiles both queries `spans` will need, so rendering never compiles.
fn warm(loader: &mut SyntaxLoader, lang: &str) {
    loader.query(lang, "highlights");
    loader.query(lang, "injections");
    loader.query(lang, "folds");
    loader.query(lang, "indents");
}

/// `Some(value)` when the match `set!` `key`.
fn prop<'m>(meta: &'m MatchMeta, key: &str) -> Option<Option<&'m str>> {
    meta.props
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_deref())
}

/// The capture's text: its `gsub!` result, else the (directive-adjusted)
/// captured text.
fn capture_text(meta: &MatchMeta, capture: u32, text: &Rope) -> Option<String> {
    if let Some((_, t)) = meta.texts.iter().find(|(c, _)| *c == capture) {
        return Some(t.clone());
    }
    let (_, r) = meta.ranges.iter().find(|(c, _)| *c == capture)?;
    Some(text_of(text, r.clone()))
}

/// One layer per non-combined match; one per language for every combined
/// match, in first-seen order.
fn group(found: Vec<Found>) -> Vec<(String, Vec<TsRange>)> {
    let mut out: Vec<(String, Vec<TsRange>)> = Vec::new();
    let mut combined: Vec<(String, Vec<TsRange>)> = Vec::new();
    for f in found {
        if !f.combined {
            out.push((f.lang, f.ranges));
        } else if let Some((_, rs)) = combined.iter_mut().find(|(l, _)| *l == f.lang) {
            rs.extend(f.ranges);
        } else {
            combined.push((f.lang, f.ranges));
        }
    }
    out.extend(combined);
    out
}

/// The captured `node` (as adjusted to `r`) as ranges. Without
/// `include_children`, the named children's spans are cut out, as in nvim.
fn node_ranges(
    text: &Rope,
    node: Node,
    r: std::ops::Range<usize>,
    include_children: bool,
) -> Vec<TsRange> {
    let mut spans = Vec::new();
    if include_children || node.named_child_count() == 0 {
        spans.push((r.start, r.end));
    } else {
        let mut start = r.start;
        let mut walk = node.walk();
        for child in node.named_children(&mut walk) {
            let (cs, ce) = (child.start_byte(), child.end_byte());
            if cs > start {
                spans.push((start, cs.min(r.end)));
            }
            start = start.max(ce);
        }
        if r.end > start {
            spans.push((start, r.end));
        }
    }
    // Points are found by walking from the node's own (exact) position.
    let mut known = (node.start_byte(), node.start_position());
    spans
        .into_iter()
        .filter(|(s, e)| s < e)
        .map(|(s, e)| {
            let start_point = edit::point_near(text, known, s);
            let end_point = edit::point_near(text, (s, start_point), e);
            known = (e, end_point);
            TsRange {
                start_byte: s,
                end_byte: e,
                start_point,
                end_point,
            }
        })
        .collect()
}

/// Sorted by start, empties dropped, overlaps trimmed: what
/// `set_included_ranges` accepts.
fn normalize(mut ranges: Vec<TsRange>) -> Vec<TsRange> {
    ranges.sort_by_key(|r| (r.start_byte, r.end_byte));
    let mut out: Vec<TsRange> = Vec::with_capacity(ranges.len());
    for mut r in ranges {
        if let Some(prev) = out.last()
            && r.start_byte < prev.end_byte
        {
            r.start_byte = prev.end_byte;
            r.start_point = prev.end_point;
        }
        if r.start_byte < r.end_byte {
            out.push(r);
        }
    }
    out
}

/// `child` limited to `parent`'s ranges (none: the whole text). Both are
/// sorted and disjoint.
fn clip(child: Vec<TsRange>, parent: &[TsRange]) -> Vec<TsRange> {
    if parent.is_empty() {
        return child;
    }
    let mut out = Vec::new();
    for c in child {
        for p in parent {
            if p.end_byte <= c.start_byte {
                continue;
            }
            if p.start_byte >= c.end_byte {
                break;
            }
            let (start_byte, start_point) = if c.start_byte >= p.start_byte {
                (c.start_byte, c.start_point)
            } else {
                (p.start_byte, p.start_point)
            };
            let (end_byte, end_point) = if c.end_byte <= p.end_byte {
                (c.end_byte, c.end_point)
            } else {
                (p.end_byte, p.end_point)
            };
            if start_byte < end_byte {
                out.push(TsRange {
                    start_byte,
                    end_byte,
                    start_point,
                    end_point,
                });
            }
        }
    }
    out
}

/// The text from `byte` to the end of its chunk; empty at the end.
fn read_at(text: &Rope, byte: usize) -> &[u8] {
    if byte >= text.len_bytes() {
        return &[];
    }
    let (chunk, start, _, _) = text.chunk_at_byte(byte);
    &chunk.as_bytes()[byte - start..]
}

/// The bytes of `r` (clamped) as chunk slices, for query text predicates.
fn bytes_of(text: &Rope, r: std::ops::Range<usize>) -> impl Iterator<Item = &[u8]> {
    let end = r.end.min(text.len_bytes());
    let mut at = r.start.min(end);
    std::iter::from_fn(move || {
        if at >= end {
            return None;
        }
        let piece = read_at(text, at);
        let piece = &piece[..piece.len().min(end - at)];
        at += piece.len();
        Some(piece)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture_runtime;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest")
    }

    fn loader(dirs: Vec<PathBuf>) -> SyntaxLoader {
        let mut l = SyntaxLoader::new();
        l.set_dirs(dirs);
        l
    }

    fn parsed(text: &Rope, l: &mut SyntaxLoader) -> Syntax {
        let mut s = Syntax::new("neotest".into());
        s.update(text, None, l, None, &Filetypes::default())
            .unwrap();
        s
    }

    /// Every layer as `(depth, ranges, sexp)`.
    fn shape(s: &Syntax) -> Vec<(u32, Vec<std::ops::Range<usize>>, String)> {
        s.layers
            .iter()
            .map(|l| {
                (
                    l.depth,
                    l.ranges.iter().map(|r| r.start_byte..r.end_byte).collect(),
                    l.tree.root_node().to_sexp(),
                )
            })
            .collect()
    }

    #[test]
    fn node_path_and_indent_captures() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let text = Rope::from_str("((a) b)\n");
        let s = parsed(&text, &mut l);
        // Byte 2 is `a`: document > list > list > word, outermost first.
        let path = s.node_path(2);
        let kinds: Vec<&str> = path.iter().map(|(k, _, _)| k.as_str()).collect();
        assert_eq!(kinds, ["document", "list", "list", "word"], "{path:?}");
        assert!(path.iter().all(|(_, lang, _)| lang == "neotest"));
        let (sr, sc, er, ec) = path.last().unwrap().2;
        assert_eq!((sr, sc, er, ec), (0, 2, 0, 3));
        // `indents.scm` @indent on both lists.
        let caps = s.indent_captures(&text, &l, 0..text.len_bytes());
        assert!(caps.contains(&(0, 0, "indent".to_string(), 0)), "{caps:?}");
        assert!(caps.contains(&(0, 0, "indent".to_string(), 1)), "{caps:?}");
    }

    #[test]
    fn inspect_popup_edit_query_and_indents_enter() {
        use crate::core::action::tests::fx;
        let Some(rt) = fixture_runtime() else { return };
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
        let mut f = fx(80, 24);
        f.s.set_system_runtime(runtime);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "runtimepath = [{:?}, {:?}]\n[filetype.extension]\nnt = \"neotest\"\n",
                rt.display().to_string(),
                fixture_dir().display().to_string()
            ),
        )
        .unwrap();
        f.s.load_config(dir);
        let p = f._tmp.path().join("f.nt");
        std::fs::write(&p, "(a\nb)\n").unwrap();
        f.s.apply(
            f.w,
            crate::core::action::Action::OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        f.s.update_syntax();
        use crate::core::selection::{Range, Selection};
        let set_cursor = |f: &mut crate::core::action::tests::Fx, c: usize| {
            let focus = f.s.window(f.w).unwrap().focus;
            f.s.pane_mut(focus).unwrap().selection = Selection::new(vec![Range::new(c, c)], 0);
        };
        // :inspect at `a` (char 1): the @variable capture, in a popup.
        set_cursor(&mut f, 1);
        f.s.apply(f.w, crate::core::action::Action::Inspect { tree: false })
            .unwrap();
        let lines =
            f.s.window(f.w)
                .unwrap()
                .popup
                .as_ref()
                .unwrap()
                .lines
                .clone();
        assert!(
            lines.iter().any(|l| l.contains("@variable.neotest")),
            "{lines:?}"
        );
        // A forward selection covering `a` (head past it, Normal mode)
        // still inspects `a`, not the char after it.
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().selection = Selection::new(vec![Range::new(1, 2)], 0);
        f.s.apply(f.w, crate::core::action::Action::Inspect { tree: false })
            .unwrap();
        let lines =
            f.s.window(f.w)
                .unwrap()
                .popup
                .as_ref()
                .unwrap()
                .lines
                .clone();
        assert!(
            lines.iter().any(|l| l.contains("@variable.neotest")),
            "{lines:?}"
        );
        // :inspect-tree: the node path ends at the word node.
        f.s.apply(f.w, crate::core::action::Action::Inspect { tree: true })
            .unwrap();
        let lines =
            f.s.window(f.w)
                .unwrap()
                .popup
                .as_ref()
                .unwrap()
                .lines
                .clone();
        assert!(lines.last().unwrap().contains("word"), "{lines:?}");
        // Enter at the end of line 0 (`(a`): indents.scm @indent on the
        // list adds one unit (4 spaces, expandtab default).
        set_cursor(&mut f, 2);
        f.s.apply(f.w, crate::core::action::Action::InsertNewline)
            .unwrap();
        let buf = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let text = f.s.buffer(buf).unwrap().text.to_string();
        assert_eq!(text, "(a\n    \nb)\n", "{text:?}");
        // :edit-query opens the fixture's highlights.scm.
        f.s.apply(f.w, crate::core::action::Action::EditQuery)
            .unwrap();
        let buf = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let path = f.s.buffer(buf).unwrap().path.clone().unwrap();
        assert!(
            path.ends_with("queries/neotest/highlights.scm"),
            "{}",
            path.display()
        );
    }

    #[test]
    fn incremental_matches_fresh_parse() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let mut text =
            Rope::from_str("(let x 1)\r\n(neo \"(if y 2)\")\n; comment é\n(a (b c) \"str\")\n");
        let mut s = parsed(&text, &mut l);
        assert!(!s.layers.is_empty());
        // (from, to, insert) in chars, clamped to the text.
        let script: [(usize, usize, Option<&str>); 20] = [
            (0, 0, Some("(é ")),
            (3, 3, Some(")")),
            (10, 14, None),
            (5, 5, Some("\r\n")),
            (0, 20, None),
            (2, 2, Some("日本 \"x\"")),
            (8, 8, Some("\n(neo \"(z 3)\")\r\n")),
            (12, 13, Some("Ω")),
            (1, 30, None),
            (0, 0, Some("; ü\r\n(neo \"(if \")")),
            (14, 14, Some("1)")),
            (3, 9, Some("\n\n")),
            (0, 1, None),
            (6, 6, Some("\"")),
            (6, 7, None),
            (2, 2, Some("(neo \"(a (b \"")),
            (0, 0, Some("ä\r\n")),
            (4, 12, Some("x")),
            (9, 9, Some("é\r\né")),
            (0, 100, Some("(neo \"(é 1)\")")),
        ];
        for (i, (from, to, ins)) in script.into_iter().enumerate() {
            let len = text.len_chars();
            let (from, to) = (from.min(len), to.min(len));
            let cs = ChangeSet::from_changes(len, [(from, to, ins.map(str::to_string))]);
            s.edit(&text, &cs);
            cs.apply(&mut text);
            assert!(s.dirty);
            s.update(&text, None, &mut l, None, &Filetypes::default())
                .unwrap();
            let fresh = parsed(&text, &mut l);
            assert_eq!(shape(&s), shape(&fresh), "edit {i}: {text:?}");
        }
        // The last text has an injection.
        assert_eq!(s.layers.len(), 2);
    }

    #[test]
    fn injection_layer_created() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let s = parsed(&Rope::from_str("(neo \"(x 1)\")"), &mut l);
        assert_eq!(s.layers.len(), 2);
        let inj = &s.layers[1];
        assert_eq!((inj.lang.as_str(), inj.depth), ("neotest", 1));
        assert_eq!(inj.ranges.len(), 1);
        let r = inj.ranges[0];
        assert_eq!((r.start_byte, r.end_byte), (6, 11));
        assert_eq!(r.start_point, tree_sitter::Point { row: 0, column: 6 });
        assert_eq!(
            inj.tree.root_node().to_sexp(),
            "(document (list (word) (number)))"
        );
        // Both queries are warmed for every layer language.
        assert!(l.queries.take_errors().is_empty());
    }

    #[test]
    fn injection_depth_limited() {
        let Some(rt) = fixture_runtime() else { return };
        // A user injections file (no `; extends`) replacing the fixture's:
        // each top-level list injects its inside, minus the parens. The
        // inside is the child list, so children must be included.
        let user = tempfile::tempdir().unwrap();
        let q = user.path().join("queries/neotest");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(
            q.join("injections.scm"),
            "((document (list) @injection.content)\n\
             (#offset! @injection.content 0 1 0 -1)\n\
             (#set! injection.include-children)\n\
             (#set! injection.language \"neotest\"))\n",
        )
        .unwrap();
        let mut l = loader(vec![user.path().to_path_buf(), rt, fixture_dir()]);
        let text = format!("{}x{}", "(".repeat(12), ")".repeat(12));
        let s = parsed(&Rope::from_str(&text), &mut l);
        let depths: Vec<u32> = s.layers.iter().map(|l| l.depth).collect();
        assert!(l.take_errors().is_empty(), "{:?}", l.take_errors());
        assert_eq!(depths, (0..=MAX_INJECTION_DEPTH).collect::<Vec<_>>());
        let deepest = s.layers.last().unwrap().ranges[0];
        assert_eq!((deepest.start_byte, deepest.end_byte), (8, 17));
    }

    #[test]
    fn injection_language_from_capture_and_combined() {
        let Some(rt) = fixture_runtime() else { return };
        let user = tempfile::tempdir().unwrap();
        let q = user.path().join("queries/neotest");
        std::fs::create_dir_all(&q).unwrap();
        // `(lang "...")`: the word names the language (after gsub!), and
        // every such string joins one combined layer. `bad/` names and
        // missing languages are skipped.
        std::fs::write(
            q.join("injections.scm"),
            "((list (word) @injection.language (string (string_content) @injection.content))\n\
             (#gsub! @injection.language \"^x\" \"\")\n\
             (#set! injection.combined))\n",
        )
        .unwrap();
        let mut l = loader(vec![user.path().to_path_buf(), rt, fixture_dir()]);
        let s = parsed(
            &Rope::from_str("(xneotest \"(a\") (nope \"b\") (neotest \" c)\")"),
            &mut l,
        );
        assert_eq!(s.layers.len(), 2, "{:?}", shape(&s));
        let ranges: Vec<_> = s.layers[1]
            .ranges
            .iter()
            .map(|r| (r.start_byte, r.end_byte))
            .collect();
        assert_eq!(ranges, [(11, 13), (37, 40)]);
        // Combined ranges parse as one text: "(a" + " c)".
        assert_eq!(
            s.layers[1].tree.root_node().to_sexp(),
            "(document (list (word) (word)))"
        );
    }

    #[test]
    fn named_children_excluded_without_include_children() {
        let Some(rt) = fixture_runtime() else { return };
        let user = tempfile::tempdir().unwrap();
        let q = user.path().join("queries/neotest");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(
            q.join("injections.scm"),
            "((document (list) @injection.content)\n\
             (#set! injection.language \"neotest\"))\n",
        )
        .unwrap();
        let mut l = loader(vec![user.path().to_path_buf(), rt, fixture_dir()]);
        let s = parsed(&Rope::from_str("(a (b)\nc)"), &mut l);
        // "( )" injects itself again, down to the depth limit.
        assert_eq!(s.layers[1].depth, 1);
        let ranges: Vec<_> = s.layers[1]
            .ranges
            .iter()
            .map(|r| {
                (
                    r.start_byte,
                    r.end_byte,
                    r.start_point.row,
                    r.start_point.column,
                )
            })
            .collect();
        assert_eq!(
            ranges,
            [(0, 1, 0, 0), (2, 3, 0, 2), (6, 7, 0, 6), (8, 9, 1, 1)]
        );
        assert_eq!(s.layers[1].tree.root_node().to_sexp(), "(document (list))");
    }

    #[test]
    fn parse_budget_exceeded_leaves_unhighlighted() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        l.set_budget(Duration::ZERO);
        let text = Rope::from_str(&"(a 1 \"s\") ".repeat(100_000));
        assert!(text.len_bytes() >= 1_000_000);
        let mut s = Syntax::new("neotest".into());
        let started = std::time::Instant::now();
        s.update(&text, None, &mut l, None, &Filetypes::default())
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(s.failed && !s.dirty && s.layers.is_empty());
        assert_eq!(s.failed_len, text.len_bytes());
        // Not retried without an edit.
        s.update(&text, None, &mut l, None, &Filetypes::default())
            .unwrap();
        assert!(s.failed);
        // Nor after a small edit, even with time to spare: no reparse.
        l.set_budget(Duration::from_secs(60));
        let mut text = text;
        let cs = ChangeSet::from_changes(text.len_chars(), [(0, 0, Some("x".into()))]);
        s.edit(&text, &cs);
        cs.apply(&mut text);
        let started = std::time::Instant::now();
        s.update(&text, None, &mut l, None, &Filetypes::default())
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(50));
        assert!(s.failed && !s.dirty && s.layers.is_empty());
        // Deleting half the text isn't enough; deleting most of it retries.
        let half = text.len_chars() / 2;
        let cs = ChangeSet::from_changes(text.len_chars(), [(0, half - 100, None)]);
        s.edit(&text, &cs);
        cs.apply(&mut text);
        s.update(&text, None, &mut l, None, &Filetypes::default())
            .unwrap();
        assert!(s.failed && s.layers.is_empty());
        let cs = ChangeSet::from_changes(text.len_chars(), [(0, text.len_chars() - 10, None)]);
        s.edit(&text, &cs);
        cs.apply(&mut text);
        s.update(&text, None, &mut l, None, &Filetypes::default())
            .unwrap();
        assert!(!s.failed && !s.layers.is_empty());
    }

    #[test]
    fn missing_language_has_no_layers_and_no_error() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt]);
        let mut s = Syntax::new("nosuch".into());
        s.update(
            &Rope::from_str("x"),
            None,
            &mut l,
            None,
            &Filetypes::default(),
        )
        .unwrap();
        assert!(s.layers.is_empty() && !s.failed && !s.dirty);
        assert!(l.take_errors().is_empty());
    }

    fn env<'a>(text: &'a Rope, l: &'a SyntaxLoader) -> MatchEnv<'a> {
        MatchEnv {
            text,
            path: None,
            patterns_lua: &l.patterns_lua,
            user_lua: None,
        }
    }

    /// `(start, end, group, priority, depth, order)`, sorted.
    fn span_list(
        s: &Syntax,
        text: &Rope,
        chars: std::ops::Range<usize>,
        l: &SyntaxLoader,
    ) -> Vec<(usize, usize, String, u32, u32, u32)> {
        let mut v: Vec<_> = s
            .spans(text, chars, l, &env(text, l))
            .into_iter()
            .map(|h| {
                (
                    h.start,
                    h.end,
                    h.group.to_string(),
                    h.priority,
                    h.depth,
                    h.order,
                )
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn cached_query_only_returns_compiled() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        assert!(l.cached_query("neotest", "highlights").is_none());
        let _ = parsed(&Rope::from_str("(a)"), &mut l);
        assert!(l.cached_query("neotest", "highlights").is_some());
        assert!(l.cached_query("neotest", "injections").is_some());
        assert!(l.cached_query("neotest", "folds").is_none());
    }

    #[test]
    fn spans_in_char_range_with_layers() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        // `é` is two bytes: char and byte offsets differ after it.
        let text = Rope::from_str("é 12\n(neo \"if\")\n7");
        let s = parsed(&text, &mut l);
        let all = span_list(&s, &text, 0..text.len_chars(), &l);
        let num = |a, b| (a, b, "@number.neotest".to_string(), 100, 0, 3);
        assert!(all.contains(&num(2, 4)), "{all:?}");
        assert!(all.contains(&num(16, 17)), "{all:?}");
        // The injected `if` is a keyword at depth 1 (pattern 4).
        assert!(
            all.contains(&(11, 13, "@keyword.neotest".to_string(), 100, 1, 6)),
            "{all:?}"
        );
        // The parent's string covers it at depth 0.
        assert!(
            all.contains(&(10, 14, "@string.neotest".to_string(), 100, 0, 4)),
            "{all:?}"
        );
        // Only line 0: nothing from later lines.
        let first = span_list(&s, &text, 0..5, &l);
        assert_eq!(first, vec![num(2, 4)]);
    }

    #[test]
    fn spans_skip_underscore_captures_and_keep_priority() {
        let Some(rt) = fixture_runtime() else { return };
        let user = tempfile::tempdir().unwrap();
        let q = user.path().join("queries/neotest");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(
            q.join("highlights.scm"),
            "((number) @_hidden)\n((word) @string (#set! priority 110))\n",
        )
        .unwrap();
        let mut l = loader(vec![user.path().to_path_buf(), rt, fixture_dir()]);
        let text = Rope::from_str("x 1");
        let s = parsed(&text, &mut l);
        assert_eq!(
            span_list(&s, &text, 0..3, &l),
            vec![(0, 1, "@string.neotest".to_string(), 110, 0, 1)]
        );
    }

    fn match_env<'a>(text: &'a Rope, pl: &'a mlua::Lua) -> MatchEnv<'a> {
        MatchEnv {
            text,
            path: None,
            patterns_lua: pl,
            user_lua: None,
        }
    }

    /// Every match, captures sorted by name.
    fn match_texts(s: &Syntax, text: &Rope, l: &mut SyntaxLoader) -> Option<Vec<TsMatch>> {
        let pl = l.patterns_lua.clone();
        let ms = s.matches(
            text,
            0..text.len_bytes(),
            "textobjects",
            l,
            &match_env(text, &pl),
        )?;
        Some(
            ms.into_iter()
                .map(|mut m| {
                    m.captures.sort_by_key(|(n, r)| (n.clone(), r.start, r.end));
                    m
                })
                .collect(),
        )
    }

    #[test]
    fn matches_merge_multi_node_capture() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let text = Rope::from_str("(a b c)");
        let s = parsed(&text, &mut l);
        let ms = match_texts(&s, &text, &mut l).unwrap();
        let m = ms
            .iter()
            .find(|m| m.captures.iter().any(|(n, _)| n == "list.inner"))
            .expect("list.inner match");
        assert!(
            m.captures.contains(&("list.inner".to_string(), 1..6)),
            "{m:?}"
        );
        assert!(
            ms.iter()
                .any(|m| m.captures.contains(&("list.outer".to_string(), 0..7)))
        );
    }

    #[test]
    fn matches_apply_offset() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let text = Rope::from_str("; hi");
        let s = parsed(&text, &mut l);
        let ms = match_texts(&s, &text, &mut l).unwrap();
        let c = ms
            .iter()
            .flat_map(|m| &m.captures)
            .find(|(n, _)| n == "comment.inner")
            .expect("comment.inner");
        assert_eq!(c.1.start, 1, "{ms:?}");
        assert!(
            ms.iter()
                .flat_map(|m| &m.captures)
                .any(|(n, r)| n == "comment.outer" && r.start == 0)
        );
    }

    #[test]
    fn matches_in_injection_layer() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let text = Rope::from_str("(neo \"(x 1)\")");
        let s = parsed(&text, &mut l);
        assert_eq!(s.layers.len(), 2);
        let ms = match_texts(&s, &text, &mut l).unwrap();
        // The injected layer's list (6..11) is a match of the second layer.
        assert!(
            ms.iter()
                .any(|m| m.captures.contains(&("list.outer".to_string(), 6..11))),
            "{ms:?}"
        );
        // Restricting the bytes to the injected range still reaches it.
        let pl = l.patterns_lua.clone();
        let ms = s
            .matches(&text, 7..8, "textobjects", &mut l, &match_env(&text, &pl))
            .unwrap();
        assert!(ms.iter().all(|m| m.lang == "neotest"));
        assert!(!ms.is_empty());
    }

    #[test]
    fn matches_timeout_is_none() {
        let Some(rt) = fixture_runtime() else { return };
        let mut l = loader(vec![rt, fixture_dir()]);
        let text = Rope::from_str("(a b c)");
        let s = parsed(&text, &mut l);
        l.set_match_budget(Duration::ZERO);
        assert!(match_texts(&s, &text, &mut l).is_none());
    }

    #[test]
    fn loader_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<SyntaxLoader>();
        assert_send::<Syntax>();
        assert_send::<ParseRequest>();
        assert_send::<ParseOutcome>();
    }

    #[test]
    fn session_off_thread_first_parse_installs_and_drops_stale() {
        let Some(rt) = fixture_runtime() else { return };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let file_path = root.join("big.neotest");
        let body = "(a b)\n".repeat(40);
        std::fs::write(&file_path, &body).unwrap();

        let mut s = crate::core::session::Session::new("t");
        s.async_parse_threshold = 20;
        s.config.runtimepath.push(rt);
        s.config.runtimepath.push(fixture_dir());
        s.config
            .filetype
            .extension
            .insert("neotest".into(), "neotest".into());
        let w = s.attach(&root, &crate::core::session::SpaceRequest::Auto, 80, 24);
        s.open_file(w, &file_path).unwrap();
        s.update_syntax();

        let spawns = s.take_parse_spawns();
        assert_eq!(spawns.len(), 1);
        let b = s.focused_buffer(w);
        assert!(
            s.buffer(b).unwrap().syntax.is_none(),
            "pending while parsing"
        );

        // Stale edit before completion drops the first parse outcome cleanly.
        let v0 = s.buffer(b).unwrap().version;
        let outcome0 = parse_async(spawns.into_iter().next().unwrap());
        assert_eq!(outcome0.version, v0);
        let len = s.buffer(b).unwrap().text.len_chars();
        s.edit_buffer(b, ChangeSet::from_changes(len, [(0, 0, Some(" ".into()))]));
        s.parse_finished(outcome0);
        assert!(s.buffer(b).unwrap().syntax.is_none());

        // Subsequent update_syntax queues parse at new version -> parse_finished installs Syntax.
        s.update_syntax();
        let spawns2 = s.take_parse_spawns();
        assert_eq!(spawns2.len(), 1);
        let outcome1 = parse_async(spawns2.into_iter().next().unwrap());
        s.parse_finished(outcome1);
        assert!(s.buffer(b).unwrap().syntax.is_some());
    }
}
