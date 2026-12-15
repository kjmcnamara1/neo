//! The explorer: an editable file tree. Each line is an entry, indented
//! two spaces per level, with a hidden suffix ` /<id>[+]` tying it to the
//! entry it was listed from (`+`: an open directory). Lines the user
//! types have no suffix and are new. `diff` turns the edited text into
//! file operations.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::core::items::ItemLayer;
use crate::fsops::Op;
use crate::git::GitStatus;

/// What an id was listed as (the flags as of its last listing).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub dir: bool,
    pub link: bool,
    pub exec: bool,
    pub ignored: bool,
}

/// Where the file under the cursor is previewed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preview {
    /// In the pane the explorer's panel returns focus to.
    #[default]
    Main,
    /// In a float beside the explorer.
    Float,
    Off,
}

/// An explorer's options: which entries listings show and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExplorerOpts {
    /// Dotfiles.
    pub hidden: bool,
    /// Entries `.gitignore` and friends would hide.
    pub ignored: bool,
    /// eza's `-F` marks: `*` after executables, `@` after links.
    pub classify: bool,
    /// A chain of directories each holding only the next shows as one
    /// line (`lua/neo/`).
    pub collapse: bool,
    pub preview: Preview,
    /// Glob patterns (see `finder::excluded`) never listed or walked.
    pub exclude: Vec<String>,
}

impl Default for ExplorerOpts {
    fn default() -> Self {
        ExplorerOpts {
            hidden: false,
            ignored: false,
            classify: true,
            collapse: true,
            preview: Preview::Main,
            exclude: vec![".jj".into(), ".pytest_cache".into(), ".ruff_cache".into()],
        }
    }
}

/// A directory listing to render: `children` is `Some` for an open
/// directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub dir: bool,
    pub link: bool,
    pub exec: bool,
    pub ignored: bool,
    pub children: Option<Vec<Node>>,
    /// Directories collapsed into this line, top first: each held only
    /// the next (and the last only `path`).
    pub chain: Vec<PathBuf>,
}

impl Node {
    /// The path this line starts at: its chain's top, else its own.
    pub fn top(&self) -> &Path {
        self.chain.first().unwrap_or(&self.path)
    }
}

pub struct Explorer {
    pub root: PathBuf,
    pub root_id: u64,
    pub opts: ExplorerOpts,
    /// The window whose own explorer this is (its sidebar); `None`:
    /// shared, like a file's buffer.
    pub owner: Option<crate::core::ids::WindowId>,
    /// Every id this explorer assigned, with what it was listed as.
    pub entries: HashMap<u64, Entry>,
    pub by_path: HashMap<PathBuf, u64>,
    /// Ids written into the text since the last render. Only these can
    /// be deleted by removing their line.
    pub listed: HashSet<u64>,
    /// Expanded directories.
    pub open: BTreeSet<PathBuf>,
    /// A collapsed line's id → the ids of the directories collapsed into
    /// it, top first (listed like the rest).
    pub chains: HashMap<u64, Vec<u64>>,
    /// The whole tree's files, filtered by the query (`F`).
    pub walk: Option<ItemLayer>,
    /// The filter's query is a regex.
    pub regex: bool,
    /// Git status of changed paths (from the last `git status`).
    pub git: HashMap<PathBuf, GitStatus>,
}

/// One line of explorer text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLine<'a> {
    pub id: Option<u64>,
    pub open: bool,
    /// Leading spaces; `None` when the indentation holds a tab.
    pub indent: Option<usize>,
    /// The name without its trailing `/`.
    pub name: &'a str,
    pub dir: bool,
    /// Chars before the hidden suffix.
    pub visible: usize,
}

/// The byte where the hidden suffix ` /<digits>[+]` starts, if any.
fn suffix_start(line: &str) -> Option<usize> {
    let body = line.strip_suffix('+').unwrap_or(line);
    let digits = body.len() - body.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let start = body.len() - digits;
    body[..start].strip_suffix(" /").map(|s| s.len())
}

pub fn parse_line(line: &str) -> ParsedLine<'_> {
    let (body, id, open) = match suffix_start(line) {
        Some(at) => {
            let tail = &line[at + 2..];
            let open = tail.ends_with('+');
            let id = tail.trim_end_matches('+').parse().ok();
            (&line[..at], id, open)
        }
        None => (line, None, false),
    };
    let lead = body.len() - body.trim_start_matches([' ', '\t']).len();
    let indent = (!body[..lead].contains('\t')).then_some(lead);
    let mut name = &body[lead..];
    if id.is_none() {
        name = name.trim_end();
    }
    let dir = name.ends_with('/');
    ParsedLine {
        id,
        open,
        indent,
        name: name.strip_suffix('/').unwrap_or(name),
        dir,
        visible: body.chars().count(),
    }
}

/// Chars of `line` before its hidden suffix.
pub fn visible_len(line: &str) -> usize {
    match suffix_start(line) {
        Some(at) => line[..at].chars().count(),
        None => line.chars().count(),
    }
}

pub fn format_line(depth: usize, name: &str, dir: bool, id: u64, open: bool) -> String {
    format!(
        "{}{name}{} /{id}{}",
        "  ".repeat(depth),
        if dir { "/" } else { "" },
        if open { "+" } else { "" }
    )
}

/// The root's label: its path with `$HOME` as `~`, ending in `/`.
pub fn root_label(root: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let shown = match home.as_deref().and_then(|h| root.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => root.display().to_string(),
    };
    if shown.ends_with('/') {
        shown
    } else {
        format!("{shown}/")
    }
}

/// A directory's nerd-font folder icon.
pub fn folder_icon(open: bool) -> &'static str {
    if open { "\u{f07c}" } else { "\u{f07b}" }
}

/// nvim-web-devicons' icon and colour for a file `name`: the lowercased
/// name, then each compound extension (`a.test.ts`: `test.ts`, `ts`),
/// else its default.
pub fn devicon(name: &str) -> (&'static str, u32) {
    use crate::core::devicons::ICONS;
    let name = name.to_lowercase();
    let find = |k: &str| {
        ICONS
            .binary_search_by(|(key, _, _)| (*key).cmp(k))
            .ok()
            .map(|i| (ICONS[i].1, ICONS[i].2))
    };
    let mut rest = name.as_str();
    if let Some(hit) = find(rest) {
        return hit;
    }
    while let Some((_, ext)) = rest.split_once('.') {
        if let Some(hit) = find(ext) {
            return hit;
        }
        rest = ext;
    }
    ("\u{f0f6}", 0x6d8086)
}

/// How a decorated cell is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    Group(&'static str),
    /// A foreground colour (`0xRRGGBB`).
    Rgb(u32),
}

/// Cells drawn left of an explorer row's text, over its indentation.
pub const GUTTER: u16 = 2;

/// How render draws one explorer row. The text is drawn `GUTTER` cells
/// right and only up to char `visible` (the hidden suffix never shows);
/// `prefix` cells start at the gutter's left edge and cover the
/// indentation: guides, the row's connector, its icon and a space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowDecor {
    pub visible: usize,
    pub prefix: Vec<(char, Option<Paint>)>,
    /// Chars of the name (with a directory's `/`).
    pub name: std::ops::Range<usize>,
    /// Paints over the name, in order.
    pub name_paint: Vec<Paint>,
    /// Drawn one cell after the name (eza's `-F` mark).
    pub mark: Option<(char, Paint)>,
    /// Drawn at the pane's right edge (the git status icon).
    pub right: Option<(char, Paint)>,
    /// Chars of the name the filter's query matched.
    pub hits: Vec<usize>,
}

/// Each row's depth (`None`: blank, or indentation that isn't an even
/// number of spaces).
fn row_depth(line: &str) -> Option<usize> {
    if line.trim().is_empty() {
        return None;
    }
    parse_line(line)
        .indent
        .filter(|n| n % 2 == 0)
        .map(|n| n / 2)
}

/// The decoration of `rows` of an explorer's text.
pub fn decor_rows(
    text: &ropey::Rope,
    ex: &Explorer,
    rows: std::ops::Range<usize>,
) -> Vec<RowDecor> {
    let lines = text.len_lines();
    let end = rows.end.min(lines);
    if rows.start >= end {
        return Vec::new();
    }
    let line = |r: usize| {
        text.line(r)
            .to_string()
            .trim_end_matches(['\n', '\r'])
            .to_string()
    };
    // `later[k]`: a row after the current one sits at depth `k` before any
    // shallower row. Found for the last row by looking ahead, then carried
    // up a row at a time.
    let mut later: Vec<bool> = Vec::new();
    let set = |later: &mut Vec<bool>, k: usize, v: bool| {
        if later.len() <= k {
            later.resize(k + 1, false);
        }
        later[k] = v;
    };
    let mut open = usize::MAX;
    for r in end..lines {
        let Some(e) = row_depth(&line(r)) else {
            continue;
        };
        if e == 0 {
            break;
        }
        if e <= open {
            set(&mut later, e, true);
            open = e - 1;
        }
        if open == 0 {
            break;
        }
    }
    let mut out = Vec::with_capacity(end - rows.start);
    let mut next_depth = None;
    let walk = ex.walk.as_ref().filter(|l| !l.query().is_empty());
    let mut matcher = walk.map(|_| ItemLayer::matcher());
    for r in (rows.start..end).rev() {
        let l = line(r);
        if let Some(e) = next_depth {
            // The row below: deeper levels end at it, its own level goes on.
            later.truncate(e);
            set(&mut later, e, true);
        }
        let depth = row_depth(&l);
        if depth.is_some() {
            next_depth = depth;
        }
        let mut d = row_decor(&l, r == 0, depth, &later, ex);
        if let (Some(walk), Some(m)) = (walk, matcher.as_mut())
            && r > 0
        {
            d.hits = name_hits(&l, &d, ex, walk, m);
        }
        out.push(d);
    }
    out.reverse();
    out
}

/// The chars of `line`'s name that `walk`'s query matches in its path
/// (relative to the root, as the filter matched it).
fn name_hits(
    line: &str,
    d: &RowDecor,
    ex: &Explorer,
    walk: &ItemLayer,
    m: &mut nucleo_matcher::Matcher,
) -> Vec<usize> {
    let pl = parse_line(line);
    let Some(e) = pl.id.and_then(|id| ex.entries.get(&id)) else {
        return Vec::new();
    };
    let rel = e
        .path
        .strip_prefix(&ex.root)
        .unwrap_or(&e.path)
        .to_string_lossy();
    let name_len = pl.name.chars().count();
    let Some(off) = rel.chars().count().checked_sub(name_len) else {
        return Vec::new();
    };
    walk.match_indices(&rel, m)
        .into_iter()
        .filter_map(|i| (i as usize).checked_sub(off))
        .map(|i| d.name.start + i)
        .collect()
}

fn row_decor(
    line: &str,
    root: bool,
    depth: Option<usize>,
    later: &[bool],
    ex: &Explorer,
) -> RowDecor {
    let pl = parse_line(line);
    let mut d = RowDecor {
        visible: pl.visible,
        ..RowDecor::default()
    };
    let dir = Paint::Group("Directory");
    if root {
        d.prefix = vec![
            (folder_icon(true).chars().next().unwrap_or(' '), Some(dir)),
            (' ', None),
        ];
        d.name = 0..pl.visible;
        d.name_paint = vec![dir];
        return d;
    }
    let Some(depth) = depth.filter(|d| *d >= 1) else {
        return d;
    };
    let tree = Some(Paint::Group("ExplorerTree"));
    let on = |k: usize| later.get(k).copied().unwrap_or(false);
    for k in 1..depth {
        d.prefix.push((if on(k) { '\u{2502}' } else { ' ' }, tree));
        d.prefix.push((' ', None));
    }
    d.prefix
        .push((if on(depth) { '\u{251c}' } else { '\u{2570}' }, tree));
    d.prefix.push(('\u{2574}', tree));
    let entry = pl.id.and_then(|id| ex.entries.get(&id));
    let base = pl.name.rsplit('/').next().unwrap_or(pl.name);
    let (icon, paint) = if pl.dir {
        (folder_icon(pl.open), dir)
    } else {
        let (i, c) = devicon(base);
        (i, Paint::Rgb(c))
    };
    d.prefix
        .push((icon.chars().next().unwrap_or(' '), Some(paint)));
    d.prefix.push((' ', None));
    d.name = 2 * depth..pl.visible;
    let (link, exec, ignored) =
        entry.map_or((false, false, false), |e| (e.link, e.exec, e.ignored));
    if pl.dir {
        d.name_paint.push(dir);
    } else if link {
        d.name_paint.push(Paint::Group("ExplorerLink"));
    } else if exec {
        d.name_paint.push(Paint::Group("ExplorerExec"));
    }
    // A collapsed line is hidden when any of its parts is.
    if pl.name.split('/').any(|part| part.starts_with('.')) {
        d.name_paint.push(Paint::Group("ExplorerHidden"));
    }
    if ignored {
        d.name_paint.push(Paint::Group("ExplorerIgnored"));
    }
    if let Some(st) = entry.and_then(|e| ex.git_of(&e.path, e.dir)) {
        d.name_paint.push(Paint::Group(st.group()));
        d.right = Some((st.icon(), Paint::Group(st.group())));
    }
    if ex.opts.classify {
        d.mark = if link {
            Some(('@', Paint::Group("ExplorerLink")))
        } else if exec {
            Some(('*', Paint::Group("ExplorerExec")))
        } else {
            None
        };
    }
    d
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Directories first, then by lowercased name, then by name.
pub fn sort_nodes(nodes: &mut [Node]) {
    nodes.sort_by_cached_key(|n| {
        let name = file_name(n.top());
        (!n.dir, name.to_lowercase(), name)
    });
}

impl Explorer {
    pub fn new(root: PathBuf, opts: ExplorerOpts, alloc: &mut dyn FnMut() -> u64) -> Explorer {
        let mut ex = Explorer {
            root: root.clone(),
            root_id: 0,
            opts,
            owner: None,
            entries: HashMap::new(),
            by_path: HashMap::new(),
            listed: HashSet::new(),
            open: BTreeSet::new(),
            chains: HashMap::new(),
            walk: None,
            regex: false,
            git: HashMap::new(),
        };
        ex.root_id = ex.id_for(&root, true, alloc);
        ex
    }

    /// The id of `path` listed as `dir`, reusing one this explorer gave it.
    pub fn id_for(&mut self, path: &Path, dir: bool, alloc: &mut dyn FnMut() -> u64) -> u64 {
        if let Some(&id) = self.by_path.get(path)
            && self.entries.get(&id).is_some_and(|e| e.dir == dir)
        {
            return id;
        }
        let id = alloc();
        self.entries.insert(
            id,
            Entry {
                path: path.to_path_buf(),
                dir,
                ..Entry::default()
            },
        );
        self.by_path.insert(path.to_path_buf(), id);
        id
    }

    /// `path`'s git status: its own, an untracked ancestor's, or for a
    /// directory its most important descendant's.
    pub fn git_of(&self, path: &Path, dir: bool) -> Option<GitStatus> {
        let own = self.git.get(path).copied();
        let above = path
            .ancestors()
            .skip(1)
            .any(|a| self.git.get(a) == Some(&GitStatus::Untracked))
            .then_some(GitStatus::Untracked);
        let below = dir
            .then(|| {
                self.git
                    .iter()
                    .filter(|(p, _)| p.starts_with(path) && *p != path)
                    .map(|(_, s)| *s)
                    .min()
            })
            .flatten();
        [own, above, below].into_iter().flatten().min()
    }

    /// The root line.
    pub fn root_line(&self) -> String {
        format!("{} /{}+", root_label(&self.root), self.root_id)
    }

    /// The text for `tree` (the root's children), sorted directories
    /// first; `listed` becomes what it shows.
    pub fn render_text(&mut self, tree: &[Node], alloc: &mut dyn FnMut() -> u64) -> String {
        self.listed.clear();
        self.chains.clear();
        self.listed.insert(self.root_id);
        let mut out = self.root_line();
        self.render_nodes(tree, 1, alloc, &mut out);
        out
    }

    /// Lines for `nodes` at `depth`, each after a `\n`.
    pub fn render_nodes(
        &mut self,
        nodes: &[Node],
        depth: usize,
        alloc: &mut dyn FnMut() -> u64,
        out: &mut String,
    ) {
        let mut nodes = nodes.to_vec();
        sort_nodes(&mut nodes);
        for n in &nodes {
            let id = self.id_for(&n.path, n.dir, alloc);
            self.listed.insert(id);
            let e = self.entries.get_mut(&id).expect("id_for made it");
            (e.link, e.exec, e.ignored) = (n.link, n.exec, n.ignored);
            let mut name = file_name(&n.path);
            if !n.chain.is_empty() {
                let ids: Vec<u64> = n
                    .chain
                    .iter()
                    .map(|c| self.id_for(c, true, alloc))
                    .collect();
                self.listed.extend(&ids);
                self.chains.insert(id, ids);
                let parent = n.top().parent().unwrap_or(Path::new(""));
                name = n
                    .path
                    .strip_prefix(parent)
                    .unwrap_or(&n.path)
                    .to_string_lossy()
                    .into_owned();
            }
            out.push('\n');
            out.push_str(&format_line(depth, &name, n.dir, id, n.children.is_some()));
            if let Some(children) = &n.children {
                self.render_nodes(children, depth + 1, alloc, out);
            }
        }
    }
}

/// Whether `name` holds what looks like an entry marker (` /<digit>`),
/// left behind by an edit that broke a line's suffix.
fn damaged(name: &str) -> bool {
    name.match_indices(" /")
        .any(|(i, _)| name[i + 2..].starts_with(|c: char| c.is_ascii_digit()))
}

/// The file operations that make the disk look like `text`. Errors are
/// `line N: <msg>`.
pub fn diff(text: &ropey::Rope, ex: &Explorer) -> Result<Vec<Op>, String> {
    // Present ids: their paths in text order, and whether a line shows
    // them open (the one at the original path, else the first).
    let mut occurrences: Vec<(u64, Vec<PathBuf>)> = Vec::new();
    let mut slot: HashMap<u64, usize> = HashMap::new();
    let mut open_of: HashMap<u64, bool> = HashMap::new();
    let mut creates = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<(usize, PathBuf, bool)> = vec![(0, ex.root.clone(), true)];
    let mut root_seen = false;
    for (row, line) in text.lines().enumerate() {
        let line = line.to_string();
        let line = line.trim_end_matches(['\n', '\r']);
        let err = |msg: &str| Err(format!("line {}: {msg}", row + 1));
        if !root_seen {
            if line != ex.root_line() {
                return err("the root line can't change");
            }
            root_seen = true;
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let pl = parse_line(line);
        let Some(indent) = pl.indent.filter(|i| i % 2 == 0) else {
            return err("bad indentation");
        };
        if indent == 0 {
            return err("outside the root");
        }
        if damaged(pl.name) {
            return err("damaged entry marker");
        }
        let parts: Vec<&str> = pl.name.split('/').collect();
        if parts
            .iter()
            .any(|c| c.is_empty() || *c == "." || *c == ".." || c.contains('\0'))
        {
            return err("bad name");
        }
        let depth = indent / 2;
        while stack.last().is_some_and(|(d, _, _)| *d >= depth) {
            stack.pop();
        }
        let Some((d, parent, true)) = stack.last() else {
            return err("no parent directory");
        };
        if *d != depth - 1 {
            return err("no parent directory");
        }
        let path = parts.iter().fold(parent.clone(), |p, c| p.join(c));
        if let Some(id) = pl.id {
            if id == ex.root_id {
                return err("the root can't appear twice");
            }
            let Some(entry) = ex.entries.get(&id) else {
                return err("unknown entry (pasted from elsewhere?)");
            };
            if entry.dir != pl.dir {
                return err(if entry.dir {
                    "can't turn a directory into a file"
                } else {
                    "can't turn a file into a directory"
                });
            }
        }
        if !seen.insert(path.clone()) {
            return err("duplicate name");
        }
        // A collapsed line keeping its number of directories stands for
        // each of them, so a component's rename moves that directory.
        let chain = pl.id.and_then(|id| ex.chains.get(&id));
        if let Some(chain) = chain.filter(|c| c.len() + 1 == parts.len()) {
            let mut at = parent.clone();
            for (cid, part) in chain.iter().zip(&parts) {
                at = at.join(part);
                if !seen.insert(at.clone()) {
                    return err("duplicate name");
                }
                let i = *slot.entry(*cid).or_insert_with(|| {
                    occurrences.push((*cid, Vec::new()));
                    occurrences.len() - 1
                });
                open_of.insert(*cid, true);
                occurrences[i].1.push(at.clone());
            }
        }
        stack.push((depth, path.clone(), pl.dir));
        match pl.id {
            Some(id) => {
                let i = *slot.entry(id).or_insert_with(|| {
                    occurrences.push((id, Vec::new()));
                    occurrences.len() - 1
                });
                if occurrences[i].1.is_empty() || path == ex.entries[&id].path {
                    open_of.insert(id, pl.open);
                }
                occurrences[i].1.push(path);
            }
            None => creates.push(Op::Create { path, dir: pl.dir }),
        }
    }
    if !root_seen {
        return Err("line 1: the root line can't change".into());
    }
    let present = |id: &u64| slot.contains_key(id) || *id == ex.root_id;
    let mut deletes: Vec<&PathBuf> = Vec::new();
    for id in &ex.listed {
        if present(id) {
            continue;
        }
        let Some(entry) = ex.entries.get(id) else {
            continue;
        };
        let mut keep = false;
        for a in entry.path.ancestors().skip(1) {
            if !a.starts_with(&ex.root) {
                break;
            }
            let Some(aid) = ex.by_path.get(a) else {
                continue;
            };
            if present(aid) {
                // Folded away when its nearest shown ancestor is closed.
                keep = *aid != ex.root_id && !open_of.get(aid).copied().unwrap_or(true);
                break;
            }
            if ex.listed.contains(aid) {
                // Covered by the ancestor's own delete (or fold).
                keep = true;
                break;
            }
        }
        if !keep {
            deletes.push(&entry.path);
        }
    }
    deletes.sort();
    let mut ops: Vec<Op> = deletes.into_iter().map(|p| Op::Delete(p.clone())).collect();
    let mut copies = Vec::new();
    for (id, paths) in occurrences {
        let orig = &ex.entries[&id].path;
        let mut rest: Vec<&PathBuf> = paths.iter().filter(|p| *p != orig).collect();
        if rest.len() == paths.len() {
            ops.push(Op::Move(orig.clone(), rest.remove(0).clone()));
        }
        copies.extend(rest.into_iter().map(|p| Op::Copy(orig.clone(), p.clone())));
    }
    ops.extend(copies);
    // A child line that followed its moved (or copied) directory needs
    // no operation of its own.
    let implied = |op: &Op| {
        ops.iter().any(|other| match (op, other) {
            (Op::Move(o, n), Op::Move(ao, an)) | (Op::Copy(o, n), Op::Copy(ao, an)) => {
                o != ao && o.strip_prefix(ao).is_ok_and(|rest| *n == an.join(rest))
            }
            _ => false,
        })
    };
    let mut ops: Vec<Op> = ops.iter().filter(|op| !implied(op)).cloned().collect();
    ops.extend(creates);
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/r";

    fn p(s: &str) -> PathBuf {
        if s.is_empty() {
            PathBuf::from(ROOT)
        } else {
            Path::new(ROOT).join(s)
        }
    }

    fn file(s: &str) -> Node {
        Node {
            path: p(s),
            ..Node::default()
        }
    }

    fn dir(s: &str, children: Option<Vec<Node>>) -> Node {
        Node {
            path: p(s),
            dir: true,
            children,
            ..Node::default()
        }
    }

    /// An explorer over `/r` with `src/` open (`main.rs`, `lib/` folded
    /// with listed child `lib/x.rs` from an earlier render), `docs/` open
    /// (`a.md`) and `README.md`; ids 1.. in render order.
    fn fixture() -> (Explorer, String) {
        let mut n = 0;
        let mut alloc = move || {
            n += 1;
            n
        };
        let mut ex = Explorer::new(p(""), ExplorerOpts::default(), &mut alloc);
        let tree = vec![
            file("README.md"),
            dir("src", Some(vec![file("src/main.rs"), dir("src/lib", None)])),
            dir("docs", Some(vec![file("docs/a.md")])),
        ];
        let text = ex.render_text(&tree, &mut alloc);
        (ex, text)
    }

    fn ops(ex: &Explorer, text: &str) -> Result<Vec<Op>, String> {
        diff(&ropey::Rope::from_str(text), ex)
    }

    /// The fixture text with `f` applied to its lines.
    fn edit(text: &str, f: impl FnOnce(&mut Vec<String>)) -> String {
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        f(&mut lines);
        lines.join("\n")
    }

    fn row(text: &str, name: &str) -> usize {
        text.lines()
            .position(|l| parse_line(l).name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn lines_round_trip() {
        let l = format_line(2, "my file+.rs", false, 42, false);
        assert_eq!(l, "    my file+.rs /42");
        let pl = parse_line(&l);
        assert_eq!(
            pl,
            ParsedLine {
                id: Some(42),
                open: false,
                indent: Some(4),
                name: "my file+.rs",
                dir: false,
                visible: 15,
            }
        );
        let l = format_line(1, "src", true, 7, true);
        assert_eq!(l, "  src/ /7+");
        let pl = parse_line(&l);
        assert!(pl.dir && pl.open && pl.name == "src" && pl.visible == 6);
        let new = parse_line("  new.rs  ");
        assert_eq!((new.id, new.name, new.dir), (None, "new.rs", false));
        assert_eq!(parse_line("\tx").indent, None);
        assert_eq!(visible_len("  a.rs /3"), 6);
        assert_eq!(visible_len("  a.rs"), 6);
    }

    #[test]
    fn render_sorts_dirs_first_and_lists() {
        let (ex, text) = fixture();
        assert_eq!(
            text,
            "/r/ /1+\n  docs/ /2+\n    a.md /3\n  src/ /4+\n    lib/ /5\n    main.rs /6\n  README.md /7"
        );
        assert_eq!(ex.listed.len(), 7);
        assert_eq!(
            ex.entries[&6],
            Entry {
                path: p("src/main.rs"),
                ..Entry::default()
            }
        );
    }

    #[test]
    fn unchanged_text_has_no_ops() {
        let (ex, text) = fixture();
        assert_eq!(ops(&ex, &text), Ok(vec![]));
    }

    #[test]
    fn rename_delete_and_folded_delete() {
        let (ex, text) = fixture();
        let t = text.replace("main.rs /6", "app.rs /6");
        assert_eq!(
            ops(&ex, &t),
            Ok(vec![Op::Move(p("src/main.rs"), p("src/app.rs"))])
        );
        let t = edit(&text, |l| {
            l.remove(row(&text, "README.md"));
        });
        assert_eq!(ops(&ex, &t), Ok(vec![Op::Delete(p("README.md"))]));
        let t = edit(&text, |l| {
            l.remove(row(&text, "lib"));
        });
        assert_eq!(ops(&ex, &t), Ok(vec![Op::Delete(p("src/lib"))]));
    }

    #[test]
    fn deleting_an_open_dir_line_reparents_its_children() {
        let (ex, text) = fixture();
        let t = edit(&text, |l| {
            l.remove(row(&text, "src"));
        });
        // lib/ and main.rs now sit under docs/ by indentation.
        assert_eq!(
            ops(&ex, &t),
            Ok(vec![
                Op::Delete(p("src")),
                Op::Move(p("src/lib"), p("docs/lib")),
                Op::Move(p("src/main.rs"), p("docs/main.rs")),
            ])
        );
        let t = edit(&text, |l| {
            l.remove(row(&text, "docs"));
            l.insert(1, "  first.txt".into());
        });
        assert_eq!(ops(&ex, &t), Err("line 3: no parent directory".into()));
    }

    #[test]
    fn paste_copies_and_cut_paste_moves() {
        let (ex, text) = fixture();
        let readme = text
            .lines()
            .nth(row(&text, "README.md"))
            .unwrap()
            .to_string();
        let t = edit(&text, |l| {
            l.insert(row(&text, "a.md") + 1, format!("  {readme}"))
        });
        assert_eq!(
            ops(&ex, &t),
            Ok(vec![Op::Copy(p("README.md"), p("docs/README.md"))])
        );
        let t = edit(&text, |l| {
            l.remove(row(&text, "README.md"));
            l.insert(row(&text, "a.md") + 1, format!("  {readme}"));
        });
        assert_eq!(
            ops(&ex, &t),
            Ok(vec![Op::Move(p("README.md"), p("docs/README.md"))])
        );
        // Indented under the folded lib/: moves into it.
        let t = edit(&text, |l| {
            l.remove(row(&text, "README.md"));
            l.insert(row(&text, "lib") + 1, format!("    {readme}"));
        });
        assert_eq!(
            ops(&ex, &t),
            Ok(vec![Op::Move(p("README.md"), p("src/lib/README.md"))])
        );
    }

    #[test]
    fn new_lines_create() {
        let (ex, text) = fixture();
        let t = edit(&text, |l| {
            l.push("  new.rs".into());
            l.push("  lib/".into());
            l.push("    inner.rs".into());
            l.push("  a/b/c.rs".into());
        });
        assert_eq!(
            ops(&ex, &t),
            Ok(vec![
                Op::Create {
                    path: p("new.rs"),
                    dir: false
                },
                Op::Create {
                    path: p("lib"),
                    dir: true
                },
                Op::Create {
                    path: p("lib/inner.rs"),
                    dir: false
                },
                Op::Create {
                    path: p("a/b/c.rs"),
                    dir: false
                },
            ])
        );
    }

    #[test]
    fn folded_children_are_not_deleted() {
        let (mut ex, text) = fixture();
        // src/lib/x.rs was listed (lib/ open earlier), then lib/ folded.
        let mut n = 100;
        let id = ex.id_for(&p("src/lib/x.rs"), false, &mut || {
            n += 1;
            n
        });
        ex.listed.insert(id);
        assert_eq!(ops(&ex, &text), Ok(vec![]));
        // Folding docs/ (its `+` gone and a.md's line with it).
        let t = edit(&text, |l| {
            let r = row(&text, "docs");
            l[r] = "  docs/ /2".into();
            l.remove(r + 1);
        });
        assert_eq!(ops(&ex, &t), Ok(vec![]));
    }

    #[test]
    fn errors_name_the_line() {
        let (ex, text) = fixture();
        let err = |f: &dyn Fn(&mut Vec<String>)| ops(&ex, &edit(&text, |l| f(l))).unwrap_err();
        assert_eq!(err(&|l| l.push("   odd".into())), "line 8: bad indentation");
        assert_eq!(err(&|l| l.push("top".into())), "line 8: outside the root");
        assert_eq!(
            err(&|l| l[0] = "/x/ /1+".into()),
            "line 1: the root line can't change"
        );
        assert_eq!(
            err(&|l| l.push("  README.md".into())),
            "line 8: duplicate name"
        );
        assert_eq!(err(&|l| l.push("  ../x".into())), "line 8: bad name");
        assert_eq!(
            err(&|l| l.push("  y /999".into())),
            "line 8: unknown entry (pasted from elsewhere?)"
        );
        assert_eq!(
            err(&|l| l[6] = "  README.md/ /7".into()),
            "line 7: can't turn a file into a directory"
        );
        // `J` joining a.md and src/.
        assert_eq!(
            err(&|l| {
                let next = l.remove(3);
                l[2] = format!("{} {}", l[2], next.trim_start());
            }),
            "line 3: damaged entry marker"
        );
    }

    #[test]
    fn devicons_match_names_then_extensions() {
        assert_eq!(devicon("x.RS"), ("\u{e68b}", 0xdea584));
        assert_eq!(devicon("a.test.ts").1, 0x519aba);
        assert_eq!(devicon("a.ts").1, devicon("b.ts").1);
        assert_ne!(devicon("a.test.ts").0, devicon("a.ts").0);
        assert_eq!(devicon(".bashrc").1, 0x89e051);
        assert_eq!(devicon("Makefile"), devicon("makefile"));
        assert_eq!(devicon("noext"), ("\u{f0f6}", 0x6d8086));
    }

    /// The prefix symbols of each row of the fixture.
    fn prefixes(ex: &Explorer, text: &str) -> Vec<String> {
        let rope = ropey::Rope::from_str(text);
        decor_rows(&rope, ex, 0..rope.len_lines())
            .iter()
            .map(|d| d.prefix.iter().map(|(c, _)| *c).collect::<String>())
            .collect()
    }

    #[test]
    fn decor_draws_connectors_and_last_child_corner() {
        let (ex, text) = fixture();
        // /r/ · docs/ · a.md · src/ · lib/ · main.rs · README.md
        let p = prefixes(&ex, &text);
        let icon = |s: &str| s.chars().nth_back(1).unwrap();
        let shape = |s: &str| s.chars().take(s.chars().count() - 2).collect::<String>();
        assert_eq!(shape(&p[0]), "");
        assert_eq!(shape(&p[1]), "\u{251c}\u{2574}");
        assert_eq!(shape(&p[2]), "\u{2502} \u{2570}\u{2574}");
        assert_eq!(shape(&p[3]), "\u{251c}\u{2574}");
        assert_eq!(shape(&p[4]), "\u{2502} \u{251c}\u{2574}");
        assert_eq!(shape(&p[5]), "\u{2502} \u{2570}\u{2574}");
        assert_eq!(shape(&p[6]), "\u{2570}\u{2574}");
        assert_eq!(icon(&p[1]), '\u{f07c}');
        assert_eq!(icon(&p[4]), '\u{f07b}');
        assert_eq!(icon(&p[5]).to_string(), devicon("main.rs").0);
        // A window of rows alone draws the same as the whole.
        let rope = ropey::Rope::from_str(&text);
        assert_eq!(
            decor_rows(&rope, &ex, 2..3),
            decor_rows(&rope, &ex, 0..7)[2..3]
        );
        let d = &decor_rows(&rope, &ex, 5..6)[0];
        assert_eq!((d.name.clone(), d.visible), (4..11, 11));
        // Odd indentation draws nothing but the text.
        let odd = ropey::Rope::from_str("/r/ /1+\n   x");
        assert!(decor_rows(&odd, &ex, 1..2)[0].prefix.is_empty());
    }

    #[test]
    fn decor_paints_kinds_and_marks() {
        let (mut ex, _) = fixture();
        ex.entries.get_mut(&6).unwrap().exec = true;
        ex.entries.get_mut(&7).unwrap().link = true;
        ex.entries.get_mut(&3).unwrap().ignored = true;
        let text = "/r/ /1+\n  docs/ /2+\n    a.md /3\n  src/ /4+\n    lib/ /5\n    main.rs /6\n  README.md /7\n  .env";
        let rope = ropey::Rope::from_str(text);
        let d = decor_rows(&rope, &ex, 0..8);
        let g = Paint::Group;
        assert_eq!(d[5].mark, Some(('*', g("ExplorerExec"))));
        assert_eq!(d[5].name_paint, [g("ExplorerExec")]);
        assert_eq!(d[6].mark, Some(('@', g("ExplorerLink"))));
        assert_eq!(d[2].name_paint, [g("ExplorerIgnored")]);
        assert_eq!(d[7].name_paint, [g("ExplorerHidden")]);
        assert_eq!(d[1].name_paint, [g("Directory")]);
        ex.opts.classify = false;
        assert_eq!(decor_rows(&rope, &ex, 5..6)[0].mark, None);
        // Git status: own, a directory's most important descendant, and
        // everything under an untracked directory.
        ex.git.insert(p("src/main.rs"), GitStatus::Staged);
        ex.git.insert(p("src/lib/x.rs"), GitStatus::Modified);
        ex.git.insert(p("docs"), GitStatus::Untracked);
        let d = decor_rows(&rope, &ex, 0..8);
        let git = |s: GitStatus| Some((s.icon(), g(s.group())));
        assert_eq!(d[5].right, git(GitStatus::Staged));
        assert_eq!(d[5].name_paint.last(), Some(&g("ExplorerGitStaged")));
        assert_eq!(
            d[3].right,
            git(GitStatus::Modified),
            "src/ shows lib's change"
        );
        assert_eq!(
            d[2].right,
            git(GitStatus::Untracked),
            "inside untracked docs/"
        );
        assert_eq!(d[6].right, None);
    }

    /// `a/b/c/` collapsed (open, holding `f.rs`) and `z.md`.
    fn collapsed() -> (Explorer, String) {
        let mut n = 0;
        let mut alloc = move || {
            n += 1;
            n
        };
        let mut ex = Explorer::new(p(""), ExplorerOpts::default(), &mut alloc);
        let mut c = dir("a/b/c", Some(vec![file("a/b/c/f.rs")]));
        c.chain = vec![p("a"), p("a/b")];
        let text = ex.render_text(&[file("z.md"), c], &mut alloc);
        (ex, text)
    }

    #[test]
    fn collapsed_chains_render_as_one_line() {
        let (ex, text) = collapsed();
        let id = |path: &str| ex.by_path[&p(path)];
        let c = id("a/b/c");
        assert_eq!(
            text,
            format!(
                "/r/ /1+\n  a/b/c/ /{c}+\n    f.rs /{}\n  z.md /{}",
                id("a/b/c/f.rs"),
                id("z.md")
            )
        );
        assert_eq!(ex.chains[&c], [id("a"), id("a/b")]);
        assert!(ex.listed.contains(&id("a")) && ex.listed.contains(&id("a/b")));
        assert_eq!(ops(&ex, &text), Ok(vec![]));
    }

    #[test]
    fn collapsed_lines_rename_delete_and_flatten() {
        let (ex, text) = collapsed();
        let row = row(&text, "a/b/c");
        let set = |name: &str| {
            edit(&text, |l| {
                let tail = &l[row][l[row].find(" /").unwrap()..];
                l[row] = format!("  {name}{tail}");
            })
        };
        assert_eq!(
            ops(&ex, &set("a/x/c/")),
            Ok(vec![Op::Move(p("a/b"), p("a/x"))])
        );
        assert_eq!(
            ops(&ex, &set("a/b/d/")),
            Ok(vec![Op::Move(p("a/b/c"), p("a/b/d"))])
        );
        assert_eq!(
            ops(&ex, &set("c/")),
            Ok(vec![Op::Delete(p("a")), Op::Move(p("a/b/c"), p("c"))])
        );
        let gone = edit(&text, |l| {
            l.remove(row + 1);
            l.remove(row);
        });
        assert_eq!(ops(&ex, &gone), Ok(vec![Op::Delete(p("a"))]));
        // A copy of the line copies the chain's top.
        let copied = edit(&text, |l| {
            let line = l[row].replace("a/b/c/", "q/b/c/");
            l.push(line);
        });
        assert_eq!(ops(&ex, &copied), Ok(vec![Op::Copy(p("a"), p("q"))]));
    }

    #[test]
    fn filtered_names_mark_their_matches() {
        let (mut ex, text) = fixture();
        let mut walk = ItemLayer::new();
        walk.set_query("srm");
        ex.walk = Some(walk);
        let rope = ropey::Rope::from_str(&text);
        let d = decor_rows(&rope, &ex, 0..7);
        // `src/main.rs`: `s`, `r` in `src/`, `m` of `main.rs` (col 4).
        assert_eq!(d[5].hits, vec![4]);
        assert!(d[3].hits.is_empty(), "`src` alone doesn't match");
        ex.walk.as_mut().unwrap().set_regex(true);
        ex.walk.as_mut().unwrap().set_query("a.n");
        let d = decor_rows(&rope, &ex, 0..7);
        assert_eq!(d[5].hits, vec![5, 6, 7]);
    }

    #[test]
    fn icons_and_label() {
        assert_eq!(folder_icon(false), "\u{f07b}");
        assert_eq!(folder_icon(true), "\u{f07c}");
        assert_eq!(root_label(Path::new("/")), "/");
        assert_eq!(root_label(Path::new("/opt/x")), "/opt/x/");
    }

    #[test]
    fn renaming_an_open_dir_moves_only_the_dir() {
        let (ex, text) = fixture();
        let t = text.replace("  docs/ /2+", "  doc/ /2+");
        assert_eq!(ops(&ex, &t), Ok(vec![Op::Move(p("docs"), p("doc"))]));
        // Yanking an open dir with its children and pasting copies the dir once.
        let t = edit(&text, |l| {
            l.push("  docs/ /2+".into());
            l.push("    a.md /3".into());
            let r = l.len() - 2;
            l[r] = "  docs2/ /2+".into();
        });
        assert_eq!(ops(&ex, &t), Ok(vec![Op::Copy(p("docs"), p("docs2"))]));
    }
}
