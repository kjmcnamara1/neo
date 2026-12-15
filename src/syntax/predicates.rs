//! Query compilation with nvim's predicates and directives, plus custom
//! predicates defined in Lua (`neo.api.add_predicate`).
//!
//! The crate evaluates `eq?`, `not-eq?`, `any-of?` and `not-any-of?` itself
//! while matching, and parses `set!` into `property_settings`. Everything
//! else arrives as a general predicate and is handled here. The `match?`
//! family is renamed (`neo-…vim-match?`) before `Query::new`, so the crate
//! passes it through instead of compiling it as a Rust regex: a vim regex
//! that fails to translate disables its pattern, not the whole query.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use mlua::{Function, Lua, Table, Value};
use regex::Regex;
use tree_sitter::{
    Language, Node, Query, QueryError, QueryErrorKind, QueryMatch, QueryPredicate,
    QueryPredicateArg,
};

use super::queries::QuerySource;
use crate::config::one_line;

/// Registry table (in the user's Lua state) of custom predicate functions,
/// keyed by name with its trailing `?` and without `#`.
pub const PREDICATES: &str = "neo.predicates";

/// Registry table (in the user's Lua state) of custom directive functions,
/// keyed by name with its trailing `!` and without `#`.
pub const DIRECTIVES: &str = "neo.directives";

/// Priority of a match without `(#set! priority N)`.
pub const DEFAULT_PRIORITY: u32 = 100;

/// A predicate or directive argument.
#[derive(Clone, Debug)]
pub enum Arg {
    Capture(u32),
    Str(String),
}

/// One general predicate or directive of a pattern, in source order.
#[derive(Debug)]
pub enum Pred {
    /// `match?`/`vim-match?` (vim regex translated to Rust).
    VimMatch {
        capture: u32,
        re: Regex,
        neg: bool,
        any: bool,
    },
    /// `lua-match?`: `string.find(text, pat) ~= nil`.
    LuaMatch {
        capture: u32,
        pat: String,
        neg: bool,
        any: bool,
    },
    /// `contains?`: the text contains any of the strings.
    Contains {
        capture: u32,
        needles: Vec<String>,
        neg: bool,
        any: bool,
    },
    /// `has-ancestor?`: a strict ancestor's kind is one of `kinds`.
    HasAncestor {
        capture: u32,
        kinds: Vec<String>,
        neg: bool,
    },
    /// `has-parent?`: the parent's kind is one of `kinds`.
    HasParent {
        capture: u32,
        kinds: Vec<String>,
        neg: bool,
    },
    /// `kind-eq?`: the node's kind is one of `kinds`.
    KindEq {
        capture: u32,
        kinds: Vec<String>,
        neg: bool,
    },
    /// Anything else ending in `?`: looked up in [`PREDICATES`] at match
    /// time. Without a function there, the match fails.
    Custom { name: String, args: Vec<Arg> },
    /// `offset!`: row/column deltas for start and end.
    Offset { capture: u32, delta: [i64; 4] },
    /// `gsub!`: `string.gsub(text, pat, repl)` into [`MatchMeta::texts`].
    Gsub {
        capture: u32,
        pat: String,
        repl: String,
    },
    /// `trim!`: start linewise, start charwise, end linewise, end charwise.
    Trim { capture: u32, flags: [bool; 4] },
    /// Any other `name!`: looked up in [`DIRECTIVES`] at match time (the
    /// built-in `set-tera-host-lang!` is handled by neo). Without a
    /// function there, the directive is a no-op.
    CustomDirective { name: String, args: Vec<Arg> },
}

impl Pred {
    fn is_directive(&self) -> bool {
        matches!(
            self,
            Pred::Offset { .. }
                | Pred::Gsub { .. }
                | Pred::Trim { .. }
                | Pred::CustomDirective { .. }
        )
    }
}

/// What neo knows about one pattern of a compiled query.
#[derive(Debug, Default)]
pub struct PatternInfo {
    /// The pattern never matches (a predicate failed to compile).
    pub disabled: bool,
    /// `(#set! priority N)`.
    pub priority: Option<u32>,
    /// Every other `set!`, as `(key, value)`.
    pub props: Vec<(String, Option<String>)>,
    /// General predicates and directives, in source order.
    pub preds: Vec<Pred>,
}

pub struct CompiledQuery {
    pub query: Query,
    /// One per pattern, by pattern index.
    pub patterns: Vec<PatternInfo>,
}

/// What predicates may look at for one match.
pub struct MatchEnv<'a> {
    pub text: &'a ropey::Rope,
    pub path: Option<&'a Path>,
    /// A string-library-only state for `lua-match?` and `gsub!`.
    pub patterns_lua: &'a Lua,
    /// The user's state, holding custom predicates.
    pub user_lua: Option<&'a Lua>,
}

/// A match that passed its predicates, after its directives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchMeta {
    pub priority: u32,
    pub props: Vec<(String, Option<String>)>,
    /// `(capture index, byte range)` per captured node, after `offset!`
    /// and `trim!`.
    pub ranges: Vec<(u32, Range<usize>)>,
    /// `gsub!` results by capture index.
    pub texts: Vec<(u32, String)>,
}

/// Compiles `src` with no custom predicates known: every predicate neo
/// doesn't implement warns as unknown. See [`compile_with`].
pub fn compile(
    lang: &Language,
    src: &QuerySource,
    ctx: &str,
) -> Result<(CompiledQuery, Vec<String>), String> {
    compile_with(lang, src, ctx, &|_| false)
}

/// Compiles `src` for `lang`. `ctx` is `<lang>/<kind>` for messages.
/// `is_custom` says which predicate names are defined in Lua, so they don't
/// warn as unknown. Compile errors name the source file and line.
pub fn compile_with(
    lang: &Language,
    src: &QuerySource,
    ctx: &str,
    is_custom: &dyn Fn(&str) -> bool,
) -> Result<(CompiledQuery, Vec<String>), String> {
    let text = rewrite_match_names(&src.text);
    let query = Query::new(lang, &text).map_err(|e| query_error(src, ctx, &e))?;
    let mut warnings = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut patterns = Vec::with_capacity(query.pattern_count());
    for i in 0..query.pattern_count() {
        let mut info = PatternInfo::default();
        let mut warn = |msg: String| warnings.push(format!("query: {ctx}: pattern {i}: {msg}"));
        for p in query.property_settings(i) {
            let value = p.value.as_deref().map(str::to_string);
            if &*p.key == "priority" {
                match value.as_deref().map(str::parse::<u32>) {
                    Some(Ok(n)) => info.priority = Some(n),
                    _ => warn(format!(
                        "invalid priority {:?}",
                        value.as_deref().unwrap_or("")
                    )),
                }
            } else {
                info.props.push((p.key.to_string(), value));
            }
        }
        for p in query.general_predicates(i) {
            match parse_pred(p) {
                Ok(Some(pred)) => {
                    if let Pred::Custom { name, .. } = &pred
                        && !is_custom(name)
                        && !unknown.contains(name)
                    {
                        unknown.push(name.clone());
                    }
                    info.preds.push(pred);
                }
                Ok(None) => {}
                Err(msg) => {
                    info.disabled = true;
                    // Show the name as written (`neo-` is neo's rename).
                    let name = p.operator.strip_prefix("neo-").unwrap_or(&p.operator);
                    warn(format!("#{name}: {msg}"));
                }
            }
        }
        patterns.push(info);
    }
    warnings.extend(
        unknown
            .iter()
            .map(|n| format!("query: {ctx}: unknown predicate #{n}")),
    );
    Ok((CompiledQuery { query, patterns }, warnings))
}

fn query_error(src: &QuerySource, ctx: &str, e: &QueryError) -> String {
    let loc = match src.segments.iter().rev().find(|(first, _)| *first <= e.row) {
        Some((first, path)) => format!("{}:{}", path.display(), e.row - first + 1),
        None => format!("line {}", e.row + 1),
    };
    let msg = match e.kind {
        QueryErrorKind::Syntax => format!("invalid syntax at column {}", e.column + 1),
        QueryErrorKind::NodeType => format!("invalid node type {}", e.message),
        QueryErrorKind::Field => format!("invalid field name {}", e.message),
        QueryErrorKind::Capture => format!("invalid capture name {}", e.message),
        QueryErrorKind::Structure => "impossible pattern".to_string(),
        QueryErrorKind::Predicate | QueryErrorKind::Language => one_line(&e.message),
    };
    format!("query: {ctx}: {loc}: {msg}")
}

/// Splits `not-` and `any-` (either order) off a predicate name.
fn split_name(name: &str) -> (bool, bool, &str) {
    let (mut neg, mut any, mut base) = (false, false, name);
    loop {
        if let Some(rest) = base.strip_prefix("not-").filter(|_| !neg) {
            (neg, base) = (true, rest);
        } else if let Some(rest) = base.strip_prefix("any-").filter(|_| !any) {
            (any, base) = (true, rest);
        } else {
            return (neg, any, base);
        }
    }
}

/// Whether `name` is handled by neo or the crate, so Lua can't define it.
pub fn is_builtin(name: &str) -> bool {
    if name.starts_with("neo-") {
        return true;
    }
    let (_, _, base) = split_name(name);
    matches!(
        base,
        "eq?"
            | "match?"
            | "vim-match?"
            | "lua-match?"
            | "contains?"
            | "has-ancestor?"
            | "has-parent?"
            | "kind-eq?"
            | "any-of?"
            | "offset!"
            | "gsub!"
            | "trim!"
            | "set-tera-host-lang!"
            | "is?"
    ) || name == "is-not?"
}

/// `Ok(None)` for an unknown directive (ignored).
fn parse_pred(p: &QueryPredicate) -> Result<Option<Pred>, String> {
    let op = &*p.operator;
    let args = &p.args[..];
    let capture = || match args.first() {
        Some(QueryPredicateArg::Capture(c)) => Ok(*c),
        _ => Err("expected a capture first".to_string()),
    };
    let strings = |min: usize, max: usize| -> Result<Vec<String>, String> {
        let rest = args.get(1..).unwrap_or_default();
        if rest.len() < min || rest.len() > max {
            let plural = |n: usize| if n == 1 { "argument" } else { "arguments" };
            let want = match (min, max) {
                (a, b) if a == b => format!("{a} {}", plural(a)),
                (a, usize::MAX) => format!("at least {a} {}", plural(a)),
                (a, b) => format!("{a} to {b} {}", plural(b)),
            };
            return Err(format!(
                "expected {want} after the capture, got {}",
                rest.len()
            ));
        }
        rest.iter()
            .map(|a| match a {
                QueryPredicateArg::String(s) => Ok(s.to_string()),
                QueryPredicateArg::Capture(_) => Err("unexpected capture".to_string()),
            })
            .collect()
    };
    let ints = |max: usize| -> Result<Vec<i64>, String> {
        strings(0, max)?
            .iter()
            .map(|s| {
                s.parse()
                    .map_err(|_| format!("expected a number, got {s:?}"))
            })
            .collect()
    };
    let (neg, any, base) = split_name(op.strip_prefix("neo-").unwrap_or(op));
    let pred = match base {
        "vim-match?" if op.starts_with("neo-") => {
            let pat = strings(1, 1)?.remove(0);
            let re = vim_to_rust(&pat)
                .and_then(|r| Regex::new(&r).map_err(|e| one_line(&e.to_string())))
                .map_err(|e| format!("regex {pat:?}: {e}"))?;
            Pred::VimMatch {
                capture: capture()?,
                re,
                neg,
                any,
            }
        }
        "lua-match?" => Pred::LuaMatch {
            capture: capture()?,
            pat: strings(1, 1)?.remove(0),
            neg,
            any,
        },
        "contains?" => Pred::Contains {
            capture: capture()?,
            needles: strings(1, usize::MAX)?,
            neg,
            any,
        },
        "has-ancestor?" | "has-parent?" | "kind-eq?" if !any => {
            let (capture, kinds) = (capture()?, strings(1, usize::MAX)?);
            match base {
                "has-ancestor?" => Pred::HasAncestor {
                    capture,
                    kinds,
                    neg,
                },
                "has-parent?" => Pred::HasParent {
                    capture,
                    kinds,
                    neg,
                },
                _ => Pred::KindEq {
                    capture,
                    kinds,
                    neg,
                },
            }
        }
        _ => match op {
            "offset!" => {
                let n = ints(4)?;
                let d = |i: usize| n.get(i).copied().unwrap_or(0);
                Pred::Offset {
                    capture: capture()?,
                    delta: [d(0), d(1), d(2), d(3)],
                }
            }
            "gsub!" => {
                let mut s = strings(2, 2)?;
                let repl = s.pop().unwrap_or_default();
                Pred::Gsub {
                    capture: capture()?,
                    pat: s.pop().unwrap_or_default(),
                    repl,
                }
            }
            "trim!" => {
                let n = ints(4)?;
                let f = |i: usize| n.get(i) == Some(&1);
                // Only a capture: trim blank lines at the end (nvim).
                Pred::Trim {
                    capture: capture()?,
                    flags: [f(0), f(1), f(2) || n.is_empty(), f(3)],
                }
            }
            _ if op.ends_with('!') => Pred::CustomDirective {
                name: op.to_string(),
                args: args
                    .iter()
                    .map(|a| match a {
                        QueryPredicateArg::Capture(c) => Arg::Capture(*c),
                        QueryPredicateArg::String(s) => Arg::Str(s.to_string()),
                    })
                    .collect(),
            },
            _ => Pred::Custom {
                name: op.to_string(),
                args: args
                    .iter()
                    .map(|a| match a {
                        QueryPredicateArg::Capture(c) => Arg::Capture(*c),
                        QueryPredicateArg::String(s) => Arg::Str(s.to_string()),
                    })
                    .collect(),
            },
        },
    };
    Ok(Some(pred))
}

/// Renames the `match?` family to `neo-[not-][any-]vim-match?` outside
/// strings and comments, so the crate leaves it to neo.
pub fn rewrite_match_names(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let b = text.as_bytes();
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b';' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'#' => {
                let start = i + 1;
                let mut end = start;
                while end < b.len() && !b[end].is_ascii_whitespace() && !b"()\";".contains(&b[end])
                {
                    end += 1;
                }
                let renamed = match &text[start..end] {
                    "match?" | "vim-match?" => Some("neo-vim-match?"),
                    "not-match?" | "not-vim-match?" => Some("neo-not-vim-match?"),
                    "any-match?" | "any-vim-match?" => Some("neo-any-vim-match?"),
                    "any-not-match?" | "not-any-match?" | "any-not-vim-match?"
                    | "not-any-vim-match?" => Some("neo-not-any-vim-match?"),
                    // nvim's `(#set! @a key @b)` (a capture as the value,
                    // e.g. markdown's link `url`) fails the crate's `set!`;
                    // renamed, it is an ignored directive.
                    "set!" if set_value_is_capture(&text[end..]) => Some("neo-set!"),
                    _ => None,
                };
                if let Some(new) = renamed {
                    out.push_str(&text[copied..start]);
                    out.push_str(new);
                    copied = end;
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    out.push_str(&text[copied.min(text.len())..]);
    out
}

/// Whether the `set!` arguments starting `rest` (up to its `)`) hold two
/// captures: `@capture key @value`.
fn set_value_is_capture(rest: &str) -> bool {
    let args = rest.split(')').next().unwrap_or_default();
    args.split_whitespace()
        .filter(|t| t.starts_with('@'))
        .count()
        >= 2
}

/// Translates the vim regex subset nvim-treesitter uses (magic mode) to a
/// Rust regex. `\c` anywhere makes the whole pattern ignore case; `\C` is
/// dropped (case is matched by default).
pub fn vim_to_rust(vim: &str) -> Result<String, String> {
    let c: Vec<char> = vim.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut branch_start = true;
    let mut ignore_case = false;
    let lit =
        |out: &mut String, ch: char| out.push_str(&regex::escape(ch.encode_utf8(&mut [0; 4])));
    while i < c.len() {
        let at_start = std::mem::replace(&mut branch_start, false);
        match c[i] {
            '\\' => {
                let n = *c.get(i + 1).ok_or("trailing backslash")?;
                i += 2;
                let class = match n {
                    'c' | 'C' => {
                        ignore_case |= n == 'c';
                        branch_start = at_start; // matches no text
                        continue;
                    }
                    '(' => {
                        branch_start = true;
                        "("
                    }
                    ')' => ")",
                    '|' => {
                        branch_start = true;
                        "|"
                    }
                    '<' | '>' => r"\b",
                    '+' => "+",
                    '=' | '?' => "?",
                    's' => r"[ \t]",
                    'S' => r"[^ \t]",
                    'd' => "[0-9]",
                    'D' => "[^0-9]",
                    'w' => "[0-9A-Za-z_]",
                    'W' => "[^0-9A-Za-z_]",
                    'a' => "[A-Za-z]",
                    'A' => "[^A-Za-z]",
                    'l' => "[a-z]",
                    'L' => "[^a-z]",
                    'u' => "[A-Z]",
                    'U' => "[^A-Z]",
                    'x' => "[0-9A-Fa-f]",
                    'X' => "[^0-9A-Fa-f]",
                    'h' => "[A-Za-z_]",
                    'H' => "[^A-Za-z_]",
                    'o' => "[0-7]",
                    'O' => "[^0-7]",
                    'n' => r"\n",
                    't' => r"\t",
                    'r' => r"\r",
                    'e' => r"\x1b",
                    '.' | '*' | '[' | ']' | '~' | '/' | '\\' | '^' | '$' => {
                        lit(&mut out, n);
                        continue;
                    }
                    '{' => {
                        let close = (i..c.len())
                            .find(|&k| c[k] == '}')
                            .ok_or("unterminated \\{")?;
                        let mut body: String = c[i..close].iter().collect();
                        if body.ends_with('\\') {
                            body.pop();
                        }
                        i = close + 1;
                        let (lazy, body) = match body.strip_prefix('-') {
                            Some(b) => (true, b.to_string()),
                            None => (false, body),
                        };
                        let valid = body.chars().all(|ch| ch.is_ascii_digit() || ch == ',')
                            && body.matches(',').count() <= 1;
                        if !valid {
                            return Err(format!("invalid \\{{{body}}}"));
                        }
                        match body.as_str() {
                            "" | "," => out.push('*'),
                            b if b.starts_with(',') => out.push_str(&format!("{{0{b}}}")),
                            b => out.push_str(&format!("{{{b}}}")),
                        }
                        if lazy {
                            out.push('?');
                        }
                        continue;
                    }
                    other => return Err(format!("unsupported \\{other}")),
                };
                out.push_str(class);
                continue;
            }
            '^' if at_start => out.push('^'),
            '$' if i + 1 == c.len()
                || (c[i + 1] == '\\' && matches!(c.get(i + 2), Some(')') | Some('|'))) =>
            {
                out.push('$')
            }
            '*' if at_start => out.push_str(r"\*"),
            '.' | '*' => out.push(c[i]),
            '~' => return Err("unsupported ~".to_string()),
            '[' => {
                i = vim_class(&c, i, &mut out)?;
                continue;
            }
            ch => lit(&mut out, ch),
        }
        i += 1;
    }
    if ignore_case {
        out.insert_str(0, "(?i)");
    }
    Ok(out)
}

/// Translates the collection starting at `c[i] == '['`. Returns the index
/// after its `]`.
fn vim_class(c: &[char], i: usize, out: &mut String) -> Result<usize, String> {
    let mut j = i + 1;
    out.push('[');
    if c.get(j) == Some(&'^') {
        out.push('^');
        j += 1;
    }
    if c.get(j) == Some(&']') {
        out.push_str(r"\]");
        j += 1;
    }
    loop {
        let ch = *c.get(j).ok_or("unterminated [")?;
        match ch {
            ']' => {
                out.push(']');
                return Ok(j + 1);
            }
            '[' if c.get(j + 1) == Some(&':') => {
                let end = (j + 2..c.len().saturating_sub(1))
                    .find(|&k| c[k] == ':' && c[k + 1] == ']')
                    .ok_or("unterminated [:")?;
                out.extend(&c[j..end + 2]);
                j = end + 2;
                continue;
            }
            '\\' => match c.get(j + 1) {
                Some(&n @ (']' | '\\' | '^' | '-')) => {
                    out.push('\\');
                    out.push(n);
                    j += 2;
                    continue;
                }
                Some('n') => out.push_str(r"\n"),
                Some('t') => out.push_str(r"\t"),
                Some('r') => out.push_str(r"\r"),
                Some('e') => out.push_str(r"\x1b"),
                // Anything else: a literal backslash (vim).
                _ => {
                    out.push_str(r"\\");
                    j += 1;
                    continue;
                }
            },
            '[' | '&' | '~' => {
                out.push('\\');
                out.push(ch);
                j += 1;
                continue;
            }
            '-' if c.get(j + 1) == Some(&'-') => out.push_str(r"\-"),
            ch => out.push(ch),
        }
        j += 1;
        if ch == '\\' {
            j += 1;
        }
    }
}

thread_local! {
    /// Keys already logged by [`log_once`]. Per thread: the session (and
    /// every Lua state predicates run in) lives on the server thread, and
    /// tests running in parallel don't share it.
    static LOGGED: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
}

/// Logs `msg` to stderr (the session log) the first time `key` is seen
/// since the last [`clear_logged`].
fn log_once(key: &str, msg: &str) {
    if LOGGED.with_borrow_mut(|seen| seen.insert(key.to_string())) {
        eprintln!("{msg}");
    }
}

/// Forget what was logged, so errors show again (`Queries::clear`, run on
/// `:reload-config`).
pub fn clear_logged() {
    LOGGED.with_borrow_mut(BTreeSet::clear);
}

#[cfg(test)]
pub(crate) fn was_logged(key: &str) -> bool {
    LOGGED.with_borrow(|seen| seen.contains(key))
}

/// The bytes of `r` (clamped) as text, lossily.
pub(crate) fn text_of(rope: &ropey::Rope, r: Range<usize>) -> String {
    let end = r.end.min(rope.len_bytes());
    let start = r.start.min(end);
    let bytes: Vec<u8> = rope.bytes_at(start).take(end - start).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Applies `test` to the capture's nodes: all must pass (any one, with
/// `any`). `neg` inverts each node's result. No nodes passes.
fn check_nodes(
    m: &QueryMatch,
    capture: u32,
    neg: bool,
    any: bool,
    mut test: impl FnMut(Node) -> bool,
) -> bool {
    let mut nodes = m.nodes_for_capture_index(capture).peekable();
    if nodes.peek().is_none() {
        return true;
    }
    let mut one = |n: Node| test(n) != neg;
    if any {
        nodes.any(&mut one)
    } else {
        nodes.all(&mut one)
    }
}

fn string_fn(lua: &Lua, name: &str) -> mlua::Result<Function> {
    lua.globals().get::<Table>("string")?.get(name)
}

fn lua_find(lua: &Lua, text: &str, pat: &str) -> bool {
    let found = string_fn(lua, "find").and_then(|f| f.call::<Value>((text, pat)));
    match found {
        Ok(v) => !v.is_nil(),
        Err(e) => {
            log_once(
                &format!("lua-match? {pat}"),
                &format!("query: lua-match? {pat:?}: {}", one_line(&e.to_string())),
            );
            false
        }
    }
}

fn check(p: &Pred, m: &QueryMatch, q: &Query, env: &MatchEnv) -> bool {
    let text = |n: Node| text_of(env.text, n.byte_range());
    let kind_in =
        |n: Option<Node>, kinds: &[String]| n.is_some_and(|n| kinds.iter().any(|k| k == n.kind()));
    match p {
        Pred::VimMatch {
            capture,
            re,
            neg,
            any,
        } => check_nodes(m, *capture, *neg, *any, |n| re.is_match(&text(n))),
        Pred::LuaMatch {
            capture,
            pat,
            neg,
            any,
        } => check_nodes(m, *capture, *neg, *any, |n| {
            lua_find(env.patterns_lua, &text(n), pat)
        }),
        Pred::Contains {
            capture,
            needles,
            neg,
            any,
        } => check_nodes(m, *capture, *neg, *any, |n| {
            let t = text(n);
            needles.iter().any(|s| t.contains(s.as_str()))
        }),
        Pred::HasAncestor {
            capture,
            kinds,
            neg,
        } => check_nodes(m, *capture, *neg, false, |n| {
            std::iter::successors(n.parent(), Node::parent).any(|a| kind_in(Some(a), kinds))
        }),
        Pred::HasParent {
            capture,
            kinds,
            neg,
        } => check_nodes(m, *capture, *neg, false, |n| kind_in(n.parent(), kinds)),
        Pred::KindEq {
            capture,
            kinds,
            neg,
        } => check_nodes(m, *capture, *neg, false, |n| kind_in(Some(n), kinds)),
        Pred::Custom { name, args } => custom(name, args, m, q, env),
        Pred::Offset { .. }
        | Pred::Gsub { .. }
        | Pred::Trim { .. }
        | Pred::CustomDirective { .. } => true,
    }
}

/// Calls the Lua function `name` from registry table `registry` as
/// `fn(ctx, args)`. `None` when no such function is registered (or there
/// is no user state).
fn call_user_fn(
    registry: &str,
    name: &str,
    args: &[Arg],
    m: &QueryMatch,
    q: &Query,
    env: &MatchEnv,
) -> Option<mlua::Result<Value>> {
    let lua = env.user_lua?;
    let f = lua
        .named_registry_value::<Table>(registry)
        .and_then(|t| t.get::<Option<Function>>(name));
    let Ok(Some(f)) = f else {
        return None;
    };
    let names = q.capture_names();
    let node = move |capture: String| {
        let capture = capture.strip_prefix('@').unwrap_or(&capture);
        q.capture_index_for_name(capture)
            .and_then(|i| m.nodes_for_capture_index(i).next())
    };
    Some(lua.scope(|scope| {
        let ctx = lua.create_table()?;
        ctx.set("path", env.path.map(|p| p.to_string_lossy().into_owned()))?;
        ctx.set(
            "text",
            scope.create_function(move |_, c: String| {
                Ok(node(c).map(|n| text_of(env.text, n.byte_range())))
            })?,
        )?;
        ctx.set(
            "kind",
            scope.create_function(move |_, c: String| Ok(node(c).map(|n| n.kind())))?,
        )?;
        ctx.set(
            "range",
            scope.create_function(move |lua, c: String| {
                node(c)
                    .map(|n| {
                        let (s, e) = (n.start_position(), n.end_position());
                        lua.create_sequence_from([s.row, s.column, e.row, e.column])
                    })
                    .transpose()
            })?,
        )?;
        let args = lua.create_sequence_from(args.iter().map(|a| match a {
            Arg::Capture(c) => format!("@{}", names[*c as usize]),
            Arg::Str(s) => s.clone(),
        }))?;
        f.call::<Value>((ctx, args))
    }))
}

/// Calls the Lua predicate `name` as `fn(ctx, args)`. Errors fail the match
/// and are logged once per name.
fn custom(name: &str, args: &[Arg], m: &QueryMatch, q: &Query, env: &MatchEnv) -> bool {
    match call_user_fn(PREDICATES, name, args, m, q, env) {
        Some(Ok(v)) => !matches!(v, Value::Nil | Value::Boolean(false)),
        Some(Err(e)) => {
            log_once(
                name,
                &format!("predicate #{name}: {}", one_line(&e.to_string())),
            );
            false
        }
        None => false,
    }
}

/// Calls the Lua directive `name` as `fn(ctx, args)`: a returned table
/// merges into the match's props (`key = "value"` sets, `key = false`
/// removes). Errors are logged once per name and otherwise ignored.
fn custom_directive(
    name: &str,
    args: &[Arg],
    m: &QueryMatch,
    q: &Query,
    env: &MatchEnv,
    props: &mut Vec<(String, Option<String>)>,
) {
    let Value::Table(t) = (match call_user_fn(DIRECTIVES, name, args, m, q, env) {
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            log_once(
                &format!("directive {name}"),
                &format!("directive #{name}: {}", one_line(&e.to_string())),
            );
            return;
        }
        None => return,
    }) else {
        return;
    };
    for kv in t.pairs::<String, Value>() {
        let Ok((k, v)) = kv else { continue };
        match v {
            Value::String(s) => {
                if let Ok(s) = s.to_str() {
                    props.retain(|(ek, _)| ek != &k);
                    props.push((k, Some(s.to_string())));
                }
            }
            Value::Boolean(false) => props.retain(|(ek, _)| ek != &k),
            Value::Boolean(true) => props.push((k, None)),
            _ => {}
        }
    }
}

/// Start of the line holding byte `b` (lines end at `\n`, as in tree-sitter).
fn line_start(rope: &ropey::Rope, b: usize) -> usize {
    let mut it = rope.bytes_at(b);
    let mut i = b;
    while let Some(ch) = it.prev() {
        if ch == b'\n' {
            break;
        }
        i -= 1;
    }
    i
}

/// Byte `b` moved by `rows` lines and `cols` bytes, the way nvim's
/// `offset!` moves a point. Clamped to the text.
fn shift(rope: &ropey::Rope, b: usize, rows: i64, cols: i64) -> usize {
    let len = rope.len_bytes();
    // The tree may lag the rope (an edit not yet reparsed).
    let b = b.min(len);
    let start = line_start(rope, b);
    let col = (b - start) as i64 + cols;
    let mut line = start;
    if rows > 0 {
        let mut left = rows;
        let mut pos = start;
        line = len;
        for ch in rope.bytes_at(start) {
            pos += 1;
            if ch == b'\n' {
                left -= 1;
                if left == 0 {
                    line = pos;
                    break;
                }
            }
        }
        if left > 0 {
            return len;
        }
    } else {
        for _ in 0..-rows {
            if line == 0 {
                break;
            }
            line = line_start(rope, line - 1);
        }
    }
    (line as i64 + col.max(0)).clamp(0, len as i64) as usize
}

fn trim(
    rope: &ropey::Rope,
    r: Range<usize>,
    [start_lw, start_cw, end_lw, end_cw]: [bool; 4],
) -> Range<usize> {
    let end = r.end.min(rope.len_bytes());
    let begin = r.start.min(end);
    let t: Vec<u8> = rope.bytes_at(begin).take(end - begin).collect();
    let Some(first) = t.iter().position(|c| !c.is_ascii_whitespace()) else {
        return r;
    };
    let last = t
        .iter()
        .rposition(|c| !c.is_ascii_whitespace())
        .unwrap_or(first);
    let (mut s, mut e) = (0, t.len());
    if start_lw {
        s = t[..first]
            .iter()
            .rposition(|&c| c == b'\n')
            .map_or(0, |p| p + 1);
    }
    if start_cw {
        s = first;
    }
    if end_lw {
        e = t[last + 1..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(t.len(), |p| last + 1 + p);
    }
    if end_cw {
        e = last + 1;
    }
    begin + s..begin + e
}

/// Runs a match through its pattern's predicates and directives. `None`
/// when the pattern is disabled or a predicate fails.
pub fn eval(info: &PatternInfo, m: &QueryMatch, q: &Query, env: &MatchEnv) -> Option<MatchMeta> {
    if info.disabled || !info.preds.iter().all(|p| check(p, m, q, env)) {
        return None;
    }
    let mut meta = MatchMeta {
        priority: info.priority.unwrap_or(DEFAULT_PRIORITY),
        props: info.props.clone(),
        ranges: m
            .captures()
            .iter()
            .map(|c| (c.index, c.node.byte_range()))
            .collect(),
        texts: Vec::new(),
    };
    for p in info.preds.iter().filter(|p| p.is_directive()) {
        match p {
            Pred::Offset {
                capture,
                delta: [sr, sc, er, ec],
            } => {
                for (_, r) in meta.ranges.iter_mut().filter(|(c, _)| c == capture) {
                    let start = shift(env.text, r.start, *sr, *sc);
                    let end = shift(env.text, r.end, *er, *ec);
                    // An inverted range keeps the old one (nvim).
                    if start <= end {
                        *r = start..end;
                    }
                }
            }
            Pred::Trim { capture, flags } => {
                for (_, r) in meta.ranges.iter_mut().filter(|(c, _)| c == capture) {
                    *r = trim(env.text, r.clone(), *flags);
                }
            }
            Pred::Gsub { capture, pat, repl } => {
                let Some((_, r)) = meta.ranges.iter().find(|(c, _)| c == capture) else {
                    continue;
                };
                let text = text_of(env.text, r.clone());
                let out = string_fn(env.patterns_lua, "gsub")
                    .and_then(|f| f.call::<String>((text, pat.as_str(), repl.as_str())));
                match out {
                    Ok(s) => meta.texts.push((*capture, s)),
                    Err(e) => log_once(
                        &format!("gsub! {pat} {repl}"),
                        &format!("query: gsub! {pat:?}: {}", one_line(&e.to_string())),
                    ),
                }
            }
            Pred::CustomDirective { name, args } => {
                if name == "set-tera-host-lang!" {
                    // (#set-tera-host-lang! @content "html"): the rest of
                    // the file is the host language.
                    let host = match args.get(1) {
                        Some(Arg::Str(s)) => Some(s.clone()),
                        Some(Arg::Capture(c)) => m
                            .nodes_for_capture_index(*c)
                            .next()
                            .map(|n| text_of(env.text, n.byte_range())),
                        None => None,
                    };
                    if let Some(host) = host.filter(|h| !h.is_empty()) {
                        meta.props.push(("injection.language".into(), Some(host)));
                    }
                } else {
                    custom_directive(name, args, m, q, env, &mut meta.props);
                }
            }
            _ => {}
        }
    }
    Some(meta)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use streaming_iterator::StreamingIterator;
    use tree_sitter::{Parser, QueryCursor};

    use super::*;
    use crate::syntax::language::{LangResult, Languages};
    use crate::syntax::queries::resolve_query;
    use crate::test_support::fixture_runtime;

    pub(crate) fn neotest(rt: &Path) -> Language {
        let mut langs = Languages::default();
        let lang = match langs.get(&[rt.to_path_buf()], "neotest") {
            LangResult::Ready(l) => l,
            other => panic!("{other:?}"),
        };
        // The library must outlive every Language taken from it.
        std::mem::forget(langs);
        lang
    }

    pub(crate) fn src(text: &str) -> QuerySource {
        QuerySource {
            text: text.to_string(),
            segments: vec![(0, PathBuf::from("t.scm"))],
        }
    }

    pub(crate) fn patterns_lua() -> mlua::Lua {
        mlua::Lua::new_with(mlua::StdLib::STRING, mlua::LuaOptions::default()).unwrap()
    }

    /// Every surviving match as its metadata, with capture names resolved.
    pub(crate) fn metas(
        lang: &Language,
        q: &CompiledQuery,
        text: &str,
        path: Option<&Path>,
        user_lua: Option<&mlua::Lua>,
    ) -> Vec<MatchMeta> {
        let mut parser = Parser::new();
        parser.set_language(lang).unwrap();
        let tree = parser.parse(text, None).unwrap();
        let rope = ropey::Rope::from_str(text);
        let plua = patterns_lua();
        let env = MatchEnv {
            text: &rope,
            path,
            patterns_lua: &plua,
            user_lua,
        };
        let mut cursor = QueryCursor::new();
        let mut ms = cursor.matches(&q.query, tree.root_node(), text.as_bytes());
        let mut out = Vec::new();
        while let Some(m) = ms.next() {
            if let Some(meta) = eval(&q.patterns[m.pattern_index], m, &q.query, &env) {
                out.push(meta);
            }
        }
        out
    }

    /// `(capture name, text)` for every capture of every surviving match.
    pub(crate) fn caps(
        lang: &Language,
        q: &CompiledQuery,
        text: &str,
        path: Option<&Path>,
        user_lua: Option<&mlua::Lua>,
    ) -> Vec<(String, String)> {
        let names = q.query.capture_names();
        metas(lang, q, text, path, user_lua)
            .into_iter()
            .flat_map(|m| m.ranges)
            .map(|(i, r)| (names[i as usize].to_string(), text[r].to_string()))
            .collect()
    }

    fn has(caps: &[(String, String)], name: &str, text: &str) -> bool {
        caps.iter().any(|(n, t)| n == name && t == text)
    }

    fn compiled(lang: &Language, text: &str) -> (CompiledQuery, Vec<String>) {
        compile(lang, &src(text), "neotest/highlights").unwrap()
    }

    #[test]
    fn lua_match_and_any_of() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        let s = resolve_query(&[dir], "neotest", "highlights")
            .unwrap()
            .unwrap();
        let (q, warnings) = compile(&lang, &s, "neotest/highlights").unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let c = caps(&lang, &q, "if FOO bar", None, None);
        assert!(has(&c, "keyword", "if"), "{c:?}");
        assert!(has(&c, "constant", "FOO"), "{c:?}");
        assert!(!has(&c, "constant", "bar"), "{c:?}");
        assert!(!has(&c, "keyword", "FOO"), "{c:?}");
    }

    #[test]
    fn vim_regex_translated() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(&lang, r#"((word) @x (#match? @x "^\\(ab\\|cd\\)$"))"#);
        assert!(w.is_empty(), "{w:?}");
        let c = caps(&lang, &q, "ab cd abc", None, None);
        assert!(has(&c, "x", "ab") && has(&c, "x", "cd"), "{c:?}");
        assert!(!has(&c, "x", "abc"), "{c:?}");
        let (q, _) = compiled(&lang, r#"((word) @x (#not-match? @x "^\\(ab\\|cd\\)$"))"#);
        let c = caps(&lang, &q, "ab cd abc", None, None);
        assert_eq!(c, vec![("x".to_string(), "abc".to_string())]);
    }

    #[test]
    fn untranslatable_regex_disables_pattern_only() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(
            &lang,
            "((word) @x (#match? @x \"\\\\%[abc]\"))\n(number) @n\n",
        );
        assert!(q.patterns[0].disabled);
        assert!(!q.patterns[1].disabled);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].starts_with("query: neotest/highlights: pattern 0: "),
            "{w:?}"
        );
        let c = caps(&lang, &q, "a 1", None, None);
        assert_eq!(c, vec![("n".to_string(), "1".to_string())]);
    }

    #[test]
    fn unknown_predicate_degrades() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(
            &lang,
            "((word) @x (#frob? @x))\n((word) @y (#frob? @y))\n(number) @n\n",
        );
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("frob?"), "{w:?}");
        let c = caps(&lang, &q, "a 1", None, None);
        assert_eq!(c, vec![("n".to_string(), "1".to_string())]);
    }

    #[test]
    fn unknown_directive_ignored() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(&lang, "((word) @x (#frob! @x 1))");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(caps(&lang, &q, "a", None, None).len(), 1);
    }

    #[test]
    fn offset_and_trim() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, _) = compiled(&lang, "((string) @s (#offset! @s 0 1 0 -1))");
        let c = caps(&lang, &q, "x \"abc\"", None, None);
        assert_eq!(c, vec![("s".to_string(), "abc".to_string())]);
        let (q, _) = compiled(&lang, "((string_content) @c (#trim! @c 1 1 1 1))");
        let c = caps(&lang, &q, "\"  a b \n \"", None, None);
        assert_eq!(c, vec![("c".to_string(), "a b".to_string())]);
        // Only a capture: trims blank lines at the end.
        let (q, _) = compiled(&lang, "((string_content) @c (#trim! @c))");
        let c = caps(&lang, &q, "\" a \n  \n\"", None, None);
        assert_eq!(c, vec![("c".to_string(), " a ".to_string())]);
        // Linewise start: from the start of the first non-blank line.
        let (q, _) = compiled(&lang, "((string_content) @c (#trim! @c 1 0 0 0))");
        let c = caps(&lang, &q, "\"\n  \n  a\"", None, None);
        assert_eq!(c, vec![("c".to_string(), "  a".to_string())]);
    }

    #[test]
    fn directives_on_a_rope_shorter_than_the_tree() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, _) = compiled(
            &lang,
            "((string) @s (#offset! @s 1 1 1 -1) (#trim! @s 1 1 1 1) (#gsub! @s \"a\" \"b\"))",
        );
        let text = "x \"abc\"\n\"def\"";
        let mut parser = Parser::new();
        parser.set_language(&lang).unwrap();
        let tree = parser.parse(text, None).unwrap();
        // The buffer was edited after the parse: the tree lags the rope.
        let rope = ropey::Rope::from_str("x");
        let plua = patterns_lua();
        let env = MatchEnv {
            text: &rope,
            path: None,
            patterns_lua: &plua,
            user_lua: None,
        };
        let mut cursor = QueryCursor::new();
        let mut ms = cursor.matches(&q.query, tree.root_node(), text.as_bytes());
        let mut n = 0;
        while let Some(m) = ms.next() {
            let meta = eval(&q.patterns[m.pattern_index], m, &q.query, &env).unwrap();
            assert!(meta.ranges.iter().all(|(_, r)| r.end <= 1), "{meta:?}");
            n += 1;
        }
        assert_eq!(n, 2);
    }

    #[test]
    fn arity_message_counts_arguments_after_the_capture() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(&lang, "((word) @w (#lua-match? @w))");
        assert!(q.patterns[0].disabled);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].ends_with("#lua-match?: expected 1 argument after the capture, got 0"),
            "{w:?}"
        );
        let (_, w) = compiled(&lang, "((word) @w (#offset! @w 1 2 3 4 5))");
        assert!(
            w[0].ends_with("#offset!: expected 0 to 4 arguments after the capture, got 5"),
            "{w:?}"
        );
        let (_, w) = compiled(&lang, "((word) @w (#contains? @w))");
        assert!(
            w[0].ends_with("#contains?: expected at least 1 argument after the capture, got 0"),
            "{w:?}"
        );
    }

    #[test]
    fn offset_across_lines() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, _) = compiled(&lang, "((list) @l (#offset! @l 1 0 -1 1))");
        let text = "(\nab\ncd\n)";
        let c = caps(&lang, &q, text, None, None);
        assert_eq!(c, vec![("l".to_string(), "ab\ncd".to_string())]);
        // An inverted result keeps the node's own range.
        let (q, _) = compiled(&lang, "((word) @w (#offset! @w 0 3 0 -3))");
        let c = caps(&lang, &q, "abcd", None, None);
        assert_eq!(c, vec![("w".to_string(), "abcd".to_string())]);
    }

    #[test]
    fn gsub_text() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, _) = compiled(
            &lang,
            r#"((string_content) @s (#gsub! @s "^(%a+).*" "%1"))"#,
        );
        let m = metas(&lang, &q, "\"abc def\"", None, None);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].texts, vec![(0, "abc".to_string())]);
    }

    #[test]
    fn priority_default_and_set() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(
            &lang,
            "(number) @n\n((word) @w (#set! priority 110) (#set! injection.language \"x\"))\n",
        );
        assert!(w.is_empty(), "{w:?}");
        let m = metas(&lang, &q, "1 a", None, None);
        assert_eq!(m[0].priority, 100);
        assert_eq!(m[1].priority, 110);
        assert_eq!(
            m[1].props,
            vec![("injection.language".to_string(), Some("x".to_string()))]
        );
        let (_, w) = compiled(&lang, "((word) @w (#set! priority \"high\"))");
        assert_eq!(w.len(), 1, "{w:?}");
    }

    #[test]
    fn set_with_a_capture_value_is_ignored() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(
            &lang,
            "((list (word) @_u) @l (#set! @l url @_u) (#set! @l kind \"x)\"))",
        );
        assert!(w.is_empty(), "{w:?}");
        let m = metas(&lang, &q, "(a)", None, None);
        assert_eq!(
            m[0].props,
            vec![("kind".to_string(), Some("x)".to_string()))]
        );
    }

    #[test]
    fn node_predicates() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let text = "a (b (c)) \"s\"";
        let run = |query: &str| {
            let (q, w) = compiled(&lang, query);
            assert!(w.is_empty(), "{w:?}");
            let mut c: Vec<String> = caps(&lang, &q, text, None, None)
                .into_iter()
                .map(|(_, t)| t)
                .collect();
            c.sort();
            c
        };
        assert_eq!(run("((word) @w (#has-ancestor? @w list))"), ["b", "c"]);
        assert_eq!(run("((word) @w (#not-has-ancestor? @w list))"), ["a"]);
        assert_eq!(run("((word) @w (#has-parent? @w document))"), ["a"]);
        assert_eq!(
            run("((word) @w (#not-has-parent? @w document))"),
            ["b", "c"]
        );
        assert_eq!(run("((_) @w (#kind-eq? @w string number))"), ["\"s\""]);
        assert_eq!(run("((word) @w (#contains? @w \"x\" \"b\"))"), ["b"]);
        assert_eq!(run("((word) @w (#not-contains? @w \"b\"))"), ["a", "c"]);
        assert_eq!(run("((word) @w (#lua-match? @w \"^[ab]$\"))"), ["a", "b"]);
        assert_eq!(run("((word) @w (#not-lua-match? @w \"^[ab]$\"))"), ["c"]);
    }

    #[test]
    fn quantified_captures_all_and_any() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let text = "(a b) (a 1)";
        let n = |query: &str| {
            let (q, w) = compiled(&lang, query);
            assert!(w.is_empty(), "{w:?}");
            metas(&lang, &q, text, None, None).len()
        };
        assert_eq!(
            n("(list (word) @w (word) @w (#lua-match? @w \"^a$\")) @l"),
            0
        );
        assert_eq!(
            n("(list (word) @w (word) @w (#any-lua-match? @w \"^a$\")) @l"),
            1
        );
        assert_eq!(
            n("(list (word) @w (word) @w (#any-match? @w \"^b$\")) @l"),
            1
        );
    }

    #[test]
    fn match_names_only_rewritten_as_predicates() {
        assert_eq!(
            rewrite_match_names(
                "((x) @a (#match? @a \"#match?\") (#not-match? @a \"y\"))\n; #match? here\n"
            ),
            "((x) @a (#neo-vim-match? @a \"#match?\") (#neo-not-vim-match? @a \"y\"))\n; #match? here\n"
        );
        assert_eq!(
            rewrite_match_names("(#any-match? @a \"\\\"\")(#vim-match? @a)(#matches? @a)"),
            "(#neo-any-vim-match? @a \"\\\"\")(#neo-vim-match? @a)(#matches? @a)"
        );
    }

    #[test]
    fn vim_regex_subset() {
        let ok = |vim: &str| vim_to_rust(vim).unwrap();
        assert_eq!(ok(r"^\(ab\|cd\)$"), "^(ab|cd)$");
        assert_eq!(ok(r"a\{2,3}"), "a{2,3}");
        assert_eq!(ok(r"\<x\>"), r"\bx\b");
        assert_eq!(ok(r"a+b?(c)|{"), r"a\+b\?\(c\)\|\{");
        assert_eq!(ok(r"a\+b\=c\?"), "a+b?c?");
        assert_eq!(ok(r"[a-z_]\.\*"), r"[a-z_]\.\*");
        assert_eq!(ok(r"[]a]"), r"[\]a]");
        assert_eq!(ok(r"[^[:upper:]&]"), r"[^[:upper:]\&]");
        assert_eq!(ok(r"x^$y"), r"x\^\$y");
        assert_eq!(ok(r"\d\s\w"), r"[0-9][ \t][0-9A-Za-z_]");
        for bad in [r"\%[abc]", r"\v(a)", r"\zs", r"a\@=", "[abc", r"\"] {
            assert!(vim_to_rust(bad).is_err(), "{bad}");
        }
        assert!(regex::Regex::new(&ok(r"^\(ab\|cd\)$")).is_ok());
    }

    #[test]
    fn vim_regex_case_flags() {
        let ok = |vim: &str| vim_to_rust(vim).unwrap();
        assert_eq!(ok(r"\cabc"), "(?i)abc");
        assert_eq!(ok(r"ab\cc"), "(?i)abc");
        assert_eq!(ok(r"\c^ab$"), "(?i)^ab$");
        assert_eq!(ok(r"\Cabc"), "abc");
        assert_eq!(ok(r"\C^ab"), "^ab");
        let re = regex::Regex::new(&ok(r"^\cset\(_property\)\=$")).unwrap();
        assert!(re.is_match("SET_Property") && re.is_match("set"));
        assert!(!regex::Regex::new(&ok(r"\Cset")).unwrap().is_match("SET"));
    }

    #[test]
    fn tera_host_lang_and_custom_directives_merge_props() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let (q, w) = compiled(&lang, r#"((word) @w (#set-tera-host-lang! @w "html"))"#);
        assert!(w.is_empty(), "{w:?}");
        let ms = metas(&lang, &q, "ab cd", None, None);
        assert_eq!(ms.len(), 2);
        assert!(ms.iter().all(|m| {
            m.props
                .contains(&("injection.language".to_string(), Some("html".to_string())))
        }));

        // A capture as the host names it by its text.
        let (q, _) = compiled(&lang, r#"((word) @w (#set-tera-host-lang! @w @w))"#);
        let ms = metas(&lang, &q, "ab", None, None);
        assert!(
            ms[0]
                .props
                .contains(&("injection.language".to_string(), Some("ab".to_string())))
        );

        // An unregistered custom directive is a no-op (match survives).
        let (q, w) = compiled(&lang, r#"((word) @w (#wat! @w "x"))"#);
        assert!(w.is_empty(), "{w:?}");
        let ms = metas(&lang, &q, "ab", None, None);
        assert_eq!(ms.len(), 1);
        assert!(ms[0].props.is_empty());

        // Registered in Lua: its returned table merges into the props.
        let user = mlua::Lua::new();
        let table = user.create_table().unwrap();
        let f = user
            .create_function(|lua, (_ctx, _args): (Table, Table)| {
                let t = lua.create_table()?;
                t.set("injection.language", "hostlang")?;
                t.set("custom.flag", true)?;
                Ok(Value::Table(t))
            })
            .unwrap();
        table.set("lang!", f).unwrap();
        user.set_named_registry_value(DIRECTIVES, table).unwrap();
        let ms = metas(&lang, &q, "ab", None, Some(&user));
        assert!(
            ms[0].props.is_empty(),
            "wat! is not lang!, got {:?}",
            ms[0].props
        );
        let (q, _) = compiled(&lang, r#"((word) @w (#lang! @w))"#);
        let ms = metas(&lang, &q, "ab", None, Some(&user));
        assert!(ms[0].props.contains(&(
            "injection.language".to_string(),
            Some("hostlang".to_string())
        )));
        assert!(ms[0].props.contains(&("custom.flag".to_string(), None)));
    }

    #[test]
    fn query_compile_error_maps_file_line() {
        let Some(rt) = fixture_runtime() else { return };
        let lang = neotest(&rt);
        let tmp = tempfile::tempdir().unwrap();
        let d: Vec<PathBuf> = (0..2).map(|i| tmp.path().join(format!("d{i}"))).collect();
        let write = |dir: &Path, text: &str| {
            let q = dir.join("queries/neotest");
            std::fs::create_dir_all(&q).unwrap();
            std::fs::write(q.join("highlights.scm"), text).unwrap();
            q.join("highlights.scm")
        };
        write(&d[0], "(word) @w\n(number) @n\n");
        let p2 = write(&d[1], "; extends\n((word) @x))\n");
        let s = resolve_query(&d, "neotest", "highlights").unwrap().unwrap();
        let e = compile(&lang, &s, "neotest/highlights").err().unwrap();
        let want = format!("query: neotest/highlights: {}:2: ", p2.display());
        assert!(e.starts_with(&want), "{e}");
        assert!(!e.contains('\n'), "{e}");
    }
}
