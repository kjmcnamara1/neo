//! The Lua runtime: `init.lua`, the `neo` API and Lua key bindings.
//!
//! One Lua state per session, run on the server's main thread. Lua reaches
//! the session only through `with_host`, which installs the `neo.*`
//! callbacks as scoped functions borrowing a `Host` for one call into Lua.
//! A callback that Lua keeps and calls later fails with a Lua error.

mod ui;

pub(crate) use ui::drop_items;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table, Value, Variadic};

use crate::config::one_line;
use crate::core::action::{Action, ActionError, Ctx};
use crate::core::bindings::{KeyEntry, SCOPES, Scope, binding_by_name, check_entry};
use crate::core::ids::{BufferId, PaneId, WindowId};
use crate::core::keymap::{Binding, CharAction};
use crate::core::keyparse::parse_keys;
use crate::core::mode::Mode;
use crate::core::options::{OptionValue, Options, OptionsLayer};
use crate::core::prompt::Prompt;
use crate::core::selection::{Range, Selection};
use crate::core::session::{Flash, FlashMatch, Session};
use crate::core::text;
use crate::core::typed;
use crate::highlight::{HlAttrs, find_theme};
use crate::syntax::predicates::{DIRECTIVES, PREDICATES, is_builtin};

/// Options and keys set from Lua. Sits between `config.toml` and env.
#[derive(Clone, Debug, Default)]
pub struct LuaLayer {
    pub options: OptionsLayer,
    pub keys: Vec<KeyEntry>,
    /// Which-key labels (`desc` / `group`) set from Lua, applied in order
    /// after every key (`None` clears one).
    pub labels: Vec<(Scope, Vec<crate::core::key::Key>, Option<String>)>,
    /// Theme chosen from Lua; wins over `config.toml`'s `theme`.
    pub theme: Option<String>,
    /// Highlight groups set from Lua, by namespace (0 is global).
    pub highlights: std::collections::BTreeMap<u32, crate::highlight::Groups>,
    /// Filetypes added from Lua; win over `config.toml`'s.
    pub filetype: crate::syntax::filetype::Filetypes,
    /// Per-filetype option overrides set from Lua; win over `config.toml`'s.
    pub filetype_options: BTreeMap<String, OptionsLayer>,
    /// Grammars added from Lua; win over `config.toml`'s by name.
    pub grammar: std::collections::BTreeMap<String, crate::config::GrammarSpec>,
    pub auto_install: Option<bool>,
    /// Language servers configured from Lua; win over `config.toml`'s per
    /// field.
    pub lsp: std::collections::BTreeMap<String, crate::lsp::config::ServerLayer>,
    /// Custom actions (`neo.api.add_action`) by name.
    pub actions: BTreeMap<String, CustomAction>,
}

/// A `neo.api.add_action` action.
#[derive(Clone, Debug)]
pub struct CustomAction {
    /// The function's index in the `FNS` registry table.
    pub func: usize,
    pub desc: String,
}

impl LuaLayer {
    /// `binding_by_name`, falling back to this layer's custom actions.
    pub fn binding_by_name(&self, name: &str) -> Result<Binding, String> {
        binding_by_name(name).or_else(|e| match self.actions.contains_key(name) {
            true => Ok(Binding::Action(Action::Custom(name.to_string()))),
            false => Err(e),
        })
    }
}

pub enum LuaCall {
    /// A bound function (registry index) and the count.
    Function(usize, usize),
    /// A chunk of source (`:lua <code>`).
    Chunk(String),
    /// A `neo.getkey` callback (pending id) and the key's name.
    Key(u32, String),
    /// A `neo.prompt` callback (pending id) and the submitted text.
    Prompt(u32, String),
    /// A `"=` expression; its value becomes register `=`.
    Expr(String),
}

/// Registry table holding the functions bound to keys.
const FNS: &str = "neo.fns";
/// Registry table of one-shot `getkey`/`prompt` callbacks by id.
const PENDING: &str = "neo.pending";
/// Registry table of autocmd entries `{ id, event, pattern, fn }` keyed by id.
const AUTOCMDS: &str = "neo.autocmds";
/// Registry table of custom `neo.icons.add` overrides.
pub(super) const ICONS_REG: &str = "neo.icons";
/// The last pending id handed out. Process-wide, so an id never repeats
/// across states: a window still waiting on an old state's callback (an
/// open prompt survives a reload) can't run a new state's.
static PENDING_NEXT: AtomicU32 = AtomicU32::new(0);
static AUTOCMD_NEXT: AtomicU32 = AtomicU32::new(0);
const INIT: &str = "init.lua";
const CHUNK: &str = ":lua";

enum Host<'a> {
    /// `init.lua` is running: changes go to a staging layer.
    Init {
        layer: &'a mut LuaLayer,
        base: &'a OptionsLayer,
        /// Runtime dirs, for `set_theme`.
        dirs: &'a [PathBuf],
        namespaces: &'a mut Vec<String>,
    },
    /// A key binding or `:lua` is running in window `w`.
    Run {
        session: &'a mut Session,
        w: WindowId,
        switch_pos: usize,
    },
}

impl Host<'_> {
    fn layer(&mut self) -> &mut LuaLayer {
        match self {
            Host::Init { layer, .. } => layer,
            Host::Run { session, .. } => &mut session.lua_layer,
        }
    }

    /// Applies a layer change made at runtime.
    fn changed(&mut self) -> mlua::Result<()> {
        if let Host::Run { session, .. } = self {
            session.rebuild_config_raw().map_err(rt)?;
        }
        Ok(())
    }

    fn namespaces(&mut self) -> &mut Vec<String> {
        match self {
            Host::Init { namespaces, .. } => namespaces,
            Host::Run { session, .. } => &mut session.hl_namespaces,
        }
    }

    fn check_ns(&mut self, ns: u32) -> mlua::Result<()> {
        if ns as usize > self.namespaces().len() {
            return Err(rt(format!("unknown namespace {ns}")));
        }
        Ok(())
    }

    fn dirs(&self) -> Vec<PathBuf> {
        match self {
            Host::Init { dirs, .. } => dirs.to_vec(),
            Host::Run { session, .. } => session.runtime_dirs(),
        }
    }

    fn option(&self, name: &str) -> Option<OptionValue> {
        match self {
            Host::Init { layer, base, .. } => {
                Options::resolve(&[base, &layer.options]).get_value(name)
            }
            Host::Run {
                session,
                w,
                switch_pos,
            } => {
                let w = session.window_after(*w, *switch_pos);
                session.window(w)?.options.get_value(name)
            }
        }
    }

    fn run(&mut self) -> mlua::Result<(&mut Session, WindowId)> {
        match self {
            Host::Run {
                session,
                w,
                switch_pos,
            } => {
                *w = session.window_after(*w, *switch_pos);
                *switch_pos = session.window_switches.len();
                Ok((session, *w))
            }
            Host::Init { .. } => Err(rt("no window while init.lua runs")),
        }
    }
}

/// Stores a one-shot callback and returns its id.
fn add_pending(lua: &Lua, f: Function) -> mlua::Result<u32> {
    let id = PENDING_NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let pending: Table = lua.named_registry_value(PENDING)?;
    pending.raw_set(id, f)?;
    Ok(id)
}

/// Removes and returns a pending callback; `None` when the state was rebuilt.
fn take_pending(lua: &Lua, id: u32) -> mlua::Result<Option<Function>> {
    let pending: Table = lua.named_registry_value(PENDING)?;
    let f: Option<Function> = pending.raw_get(id)?;
    if f.is_some() {
        pending.raw_set(id, Value::Nil)?;
    }
    Ok(f)
}

/// Returns a pending callback without removing it (used for streaming job chunks).
fn get_pending(lua: &Lua, id: u32) -> mlua::Result<Option<Function>> {
    let pending: Table = lua.named_registry_value(PENDING)?;
    pending.raw_get(id)
}

fn rt(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(msg.into())
}

/// A one-line message for `e`. Positions in `chunk` become `line N: `.
fn flatten(e: &mlua::Error, chunk: &str) -> String {
    let mut e = e;
    while let mlua::Error::CallbackError { cause, .. } = e {
        e = cause;
    }
    let msg = match e {
        mlua::Error::RuntimeError(m) | mlua::Error::SyntaxError { message: m, .. } => {
            m.lines().next().unwrap_or_default().to_string()
        }
        other => one_line(&other.to_string()),
    };
    if let Some(rest) = msg.strip_prefix(chunk).and_then(|r| r.strip_prefix(':'))
        && let Some((n, m)) = rest.split_once(": ")
        && n.parse::<u32>().is_ok()
    {
        return format!("line {n}: {m}");
    }
    msg
}

/// An empty table whose metatable `with_host` fills in.
fn proxy(lua: &Lua) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set_metatable(Some(lua.create_table()?))?;
    Ok(t)
}

fn metatable(t: &Table) -> mlua::Result<Table> {
    t.metatable()
        .ok_or_else(|| rt("neo proxy lost its metatable"))
}

/// A fresh state with the `neo` table. Each of `dirs` adds `dir/lua` to
/// `package.path`, in order, ahead of the defaults. `plugin_root` and
/// `config_dir` become the plain string fields `neo.plugin_root` /
/// `neo.config_dir` (nil when unset), for the plugin manager.
fn new_state(
    dirs: &[PathBuf],
    plugin_root: Option<&Path>,
    config_dir: Option<&Path>,
) -> mlua::Result<Lua> {
    let lua = Lua::new();
    let neo = lua.create_table()?;
    neo.set("o", proxy(&lua)?)?;
    neo.set("bo", proxy(&lua)?)?;
    match plugin_root {
        Some(p) => neo.set("plugin_root", p.display().to_string())?,
        None => neo.set("plugin_root", Value::Nil)?,
    }
    match config_dir {
        Some(p) => neo.set("config_dir", p.display().to_string())?,
        None => neo.set("config_dir", Value::Nil)?,
    }
    let keys = lua.create_table()?;
    for (name, _) in SCOPES {
        keys.set(name, proxy(&lua)?)?;
    }
    neo.set("keys", keys)?;
    let api = lua.create_table()?;
    // Needs no host: it works in init.lua, at runtime, and is kept with the
    // state (a failed init.lua keeps the previous state's predicates).
    api.set("add_predicate", lua.create_function(add_predicate)?)?;
    api.set("add_directive", lua.create_function(add_directive)?)?;
    // Called while rendering, outside any host: it gets a table of facts.
    api.set(
        "set_statusline",
        lua.create_function(|lua, f: Option<mlua::Function>| {
            lua.set_named_registry_value(crate::render::statusline::STATUSLINE, f)
        })?,
    )?;
    neo.set("api", api)?;
    neo.set("treesitter", lua.create_table()?)?;
    neo.set("flash", lua.create_table()?)?;
    neo.set("on", lua.create_function(register_autocmd)?)?;
    neo.set("off", lua.create_function(unregister_autocmd)?)?;
    // Monotonic milliseconds for animation timing (os.clock is CPU time
    // and stalls while the server idles).
    neo.set(
        "now",
        lua.create_function(|_, ()| {
            static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
            Ok(START
                .get_or_init(std::time::Instant::now)
                .elapsed()
                .as_millis() as u64)
        })?,
    )?;
    let g = lua.globals();
    g.set("neo", neo)?;
    lua.set_named_registry_value(FNS, lua.create_table()?)?;
    lua.set_named_registry_value(PENDING, lua.create_table()?)?;
    lua.set_named_registry_value(AUTOCMDS, lua.create_table()?)?;
    lua.set_named_registry_value(ICONS_REG, lua.create_table()?)?;
    lua.set_named_registry_value(PREDICATES, lua.create_table()?)?;
    lua.set_named_registry_value(DIRECTIVES, lua.create_table()?)?;
    lua.set_named_registry_value(ui::ITEMS, lua.create_table()?)?;
    ui::install_stateless(&lua)?;
    // The server's stdout is /dev/null; stderr is the session log.
    let print = lua.create_function(|_, args: Variadic<Value>| {
        let parts: mlua::Result<Vec<String>> = args.iter().map(|v| v.to_string()).collect();
        eprintln!("lua: {}", parts?.join("\t"));
        Ok(())
    })?;
    g.set("print", print)?;
    let package: Table = g.get("package")?;
    let mut path: String = package.get("path")?;
    for dir in dirs.iter().rev() {
        let d = dir.join("lua");
        let d = d.display();
        path = format!("{d}/?.lua;{d}/?/init.lua;{path}");
    }
    package.set("path", path)?;
    Ok(lua)
}

/// `neo.api.add_predicate(name, fn)`: `name` without `#`, with its `?`.
fn add_predicate(lua: &Lua, (name, f): (String, Value)) -> mlua::Result<()> {
    let valid = name.len() > 1
        && name.ends_with('?')
        && !name.starts_with('#')
        && !name.contains(|c: char| c.is_whitespace() || "()\"@;".contains(c));
    if !valid {
        return Err(rt(format!(
            "add_predicate: invalid name \"{name}\" (no #, ending in ?)"
        )));
    }
    if is_builtin(&name) {
        return Err(rt(format!("add_predicate: #{name} is built in")));
    }
    let Value::Function(f) = f else {
        return Err(rt("add_predicate: expected a function"));
    };
    lua.named_registry_value::<Table>(PREDICATES)?.set(name, f)
}

/// `neo.api.add_directive(name, fn)`: `name` without `#`, with its `!`.
/// `fn(ctx, args)` may return a props table merged into the match.
fn add_directive(lua: &Lua, (name, f): (String, Value)) -> mlua::Result<()> {
    let valid = name.len() > 1
        && name.ends_with('!')
        && !name.starts_with('#')
        && !name.contains(|c: char| c.is_whitespace() || "()\"@;".contains(c));
    if !valid {
        return Err(rt(format!(
            "add_directive: invalid name \"{name}\" (no #, ending in !)"
        )));
    }
    if is_builtin(&name) {
        return Err(rt(format!("add_directive: #{name} is built in")));
    }
    let Value::Function(f) = f else {
        return Err(rt("add_directive: expected a function"));
    };
    lua.named_registry_value::<Table>(DIRECTIVES)?.set(name, f)
}

/// Names of the predicates defined with `neo.api.add_predicate`.
pub fn predicate_names(lua: &Lua) -> HashSet<String> {
    let Ok(t) = lua.named_registry_value::<Table>(PREDICATES) else {
        return HashSet::new();
    };
    t.pairs::<String, Value>()
        .filter_map(|kv| kv.ok().map(|(k, _)| k))
        .collect()
}

/// Runs `body` with the `neo` callbacks bound to `host`.
fn with_host<R>(
    lua: &Lua,
    host: Host<'_>,
    body: impl FnOnce() -> mlua::Result<R>,
) -> mlua::Result<R> {
    let host = RefCell::new(host);
    let host = &host;
    lua.scope(|scope| {
        let borrow = || {
            host.try_borrow_mut()
                .map_err(|_| rt("neo API called while another neo call runs"))
        };
        let neo: Table = lua.globals().get("neo")?;

        let o = metatable(&neo.get("o")?)?;
        o.set(
            "__index",
            scope.create_function(move |lua, (_, name): (Table, String)| {
                let v = borrow()?
                    .option(&name)
                    .ok_or_else(|| rt(format!("unknown option: {name}")))?;
                option_to_lua(lua, v)
            })?,
        )?;
        o.set(
            "__newindex",
            scope.create_function(move |lua, (_, name, v): (Table, String, Value)| {
                let value = lua_opt_string(lua, &name, v)?;
                let mut h = borrow()?;
                let prev = h.layer().options.clone();
                let layer = &mut h.layer().options;
                match value {
                    None => layer.clear(&name),
                    Some(v) => layer.set(&name, &v),
                }
                .map_err(rt)?;
                // A rejected change must not stay in the layer.
                h.changed().inspect_err(|_| h.layer().options = prev)
            })?,
        )?;

        let bo = metatable(&neo.get("bo")?)?;
        bo.set(
            "__index",
            scope.create_function(move |lua, (_, name): (Table, String)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let buf = focused_buf_id(s, w)?;
                get_buf_option(lua, s, w, buf, &name)
            })?,
        )?;
        bo.set(
            "__newindex",
            scope.create_function(move |lua, (_, name, v): (Table, String, Value)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let buf = focused_buf_id(s, w)?;
                set_buf_option(lua, s, buf, &name, v)
            })?,
        )?;

        let keys: Table = neo.get("keys")?;
        for (table, scope_kind) in SCOPES {
            let mt = metatable(&keys.get(table)?)?;
            let bind = move |lua: &Lua, (_, keystr, v): (Table, String, Value)| {
                let at = |e: &str| rt(format!("keys.{table}[\"{keystr}\"]: {e}"));
                bind_key(lua, scope_kind, &keystr, v, &mut *borrow()?).map_err(|e| at(&e))
            };
            mt.set("__newindex", scope.create_function(bind)?)?;
        }

        neo.set(
            "cmd",
            scope.create_function(move |lua, line: String| {
                let line = line.strip_prefix(':').unwrap_or(&line);
                let custom = custom_action_fn(lua, &mut *borrow()?, line.trim())?;
                if let Some(f) = custom {
                    return f.call(1);
                }
                let mut h = borrow()?;
                let (s, mut w) = h.run()?;
                for a in typed::parse(line).map_err(rt)? {
                    let sw = s.window_switches.len();
                    s.apply_with(w, a, Ctx::default())
                        .map_err(|e| rt(e.to_string()))?;
                    w = s.window_after(w, sw);
                }
                Ok(())
            })?,
        )?;
        neo.set(
            "actions",
            scope.create_function(move |lua, ()| {
                use crate::core::bindings::{ACTIONS, binding_label};
                let mut h = borrow()?;
                let (s, _w) = h.run()?;
                let k = &s.keymaps;
                let scopes = [
                    ("normal", k.mode(Mode::Normal)),
                    ("extend", k.mode(Mode::Extend)),
                    ("insert", k.mode(Mode::Insert)),
                    ("explorer", k.explorer()),
                    ("terminal", k.terminal()),
                ];
                // Action name → its key sequences and `:` commands.
                let mut keys: BTreeMap<String, Vec<(&str, String)>> = BTreeMap::new();
                for (mode, map) in scopes {
                    for (ks, b) in map.leaves() {
                        let seq: Vec<String> =
                            ks.iter().map(crate::core::keyparse::key_name).collect();
                        keys.entry(binding_label(b))
                            .or_default()
                            .push((mode, seq.join(" ")));
                    }
                }
                let mut cmds: BTreeMap<String, Vec<&str>> = BTreeMap::new();
                for c in typed::COMMANDS {
                    if let Ok(mut v) = typed::parse(c)
                        && v.len() == 1
                    {
                        let label = binding_label(&Binding::Action(v.remove(0)));
                        cmds.entry(label).or_default().push(c);
                    }
                }
                let out = lua.create_table()?;
                let custom = s
                    .lua_layer
                    .actions
                    .iter()
                    .map(|(n, a)| (n.as_str(), a.desc.as_str()));
                for (name, desc) in ACTIONS.iter().copied().chain(custom) {
                    let e = lua.create_table()?;
                    e.set("name", name)?;
                    e.set("desc", desc)?;
                    let ks = lua.create_table()?;
                    for (mode, seq) in keys.get(name).into_iter().flatten() {
                        let t = lua.create_table()?;
                        t.set("mode", *mode)?;
                        t.set("keys", seq.as_str())?;
                        ks.push(t)?;
                    }
                    e.set("keys", ks)?;
                    let cs = cmds.get(name).cloned().unwrap_or_default();
                    e.set("commands", lua.create_sequence_from(cs)?)?;
                    out.push(e)?;
                }
                Ok(out)
            })?,
        )?;
        neo.set(
            "keymaps",
            scope.create_function(move |lua, ()| {
                let mut h = borrow()?;
                let (s, _w) = h.run()?;
                let k = &s.keymaps;
                let fns: Table = lua.named_registry_value(FNS)?;
                let out = lua.create_table()?;
                let scopes = [
                    ("normal", k.mode(crate::core::mode::Mode::Normal)),
                    ("extend", k.mode(crate::core::mode::Mode::Extend)),
                    ("insert", k.mode(crate::core::mode::Mode::Insert)),
                    ("explorer", k.explorer()),
                    ("terminal", k.terminal()),
                ];
                for (mode, map) in scopes {
                    for (ks, b) in map.leaves() {
                        let e = lua.create_table()?;
                        let keys: Vec<String> =
                            ks.iter().map(crate::core::keyparse::key_name).collect();
                        e.set("mode", mode)?;
                        e.set("keys", keys.join(" "))?;
                        let desc = map.label_at(&ks).map_or_else(
                            || crate::core::bindings::binding_label(b),
                            str::to_string,
                        );
                        e.set("desc", desc)?;
                        if let Binding::Action(Action::CallLua(i)) = b {
                            e.set("fn", fns.raw_get::<Value>(*i)?)?;
                        }
                        out.push(e)?;
                    }
                }
                Ok(out)
            })?,
        )?;
        neo.set(
            "action",
            scope.create_function(move |lua, name: String| {
                let custom = custom_action_fn(lua, &mut *borrow()?, &name)?;
                if let Some(f) = custom {
                    return f.call(1);
                }
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                match binding_by_name(&name).map_err(rt)? {
                    Binding::Action(a) => s
                        .apply_with(w, a, Ctx::default())
                        .map_err(|e| rt(e.to_string())),
                    _ => Err(rt(format!("{name} needs a key to act on"))),
                }
            })?,
        )?;
        neo.set(
            "notify",
            scope.create_function(move |_, (msg, error): (String, Option<bool>)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                s.set_message(w, msg, error.unwrap_or(false));
                Ok(())
            })?,
        )?;
        neo.set(
            "toast",
            scope.create_function(move |_, (msg, opts): (String, Option<Table>)| {
                use crate::core::notify::{Level, TOAST_TIMEOUT};
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let (mut level, mut title, mut timeout) = (Level::Info, None, TOAST_TIMEOUT);
                if let Some(o) = opts {
                    if let Some(l) = o.get::<Option<String>>("level")? {
                        level =
                            Level::parse(&l).ok_or_else(|| rt(format!("unknown level \"{l}\"")))?;
                    }
                    title = o.get("title")?;
                    if let Some(ms) = o.get::<Option<u64>>("timeout")? {
                        timeout = std::time::Duration::from_millis(ms);
                    }
                }
                s.toast(w, msg, level, title, timeout);
                Ok(())
            })?,
        )?;
        neo.set(
            "breadcrumbs",
            scope.create_function(move |lua, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let pane = s.window(w).ok_or_else(|| rt("window closed"))?.focus;
                let t = &focused_buffer(s, w)?.text;
                let out = lua.create_table()?;
                for c in s.breadcrumbs(w, pane) {
                    let e = lua.create_table()?;
                    e.set("text", c.text)?;
                    if let Some(at) = c.at {
                        let (r, col) = text::char_to_pos(t, at);
                        e.set("pos", lua.create_sequence_from([r, col])?)?;
                    }
                    out.push(e)?;
                }
                Ok(out)
            })?,
        )?;
        neo.set(
            "toast_history",
            scope.create_function(move |lua, ()| {
                let mut h = borrow()?;
                let (s, _) = h.run()?;
                let out = lua.create_table()?;
                for t in &s.toast_history {
                    let e = lua.create_table()?;
                    e.set("msg", t.text.as_str())?;
                    e.set("level", t.level.name())?;
                    e.set("title", t.title.as_deref())?;
                    out.push(e)?;
                }
                Ok(out)
            })?,
        )?;
        neo.set(
            "defer_fn",
            scope.create_function(move |lua, (ms, f): (u64, Function)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let id = add_pending(lua, f)?;
                s.timers.push(crate::core::session::Timer {
                    at: std::time::Instant::now() + std::time::Duration::from_millis(ms),
                    w,
                    id,
                });
                Ok(id)
            })?,
        )?;
        neo.set(
            "defer_cancel",
            scope.create_function(move |lua, id: u32| {
                let mut h = borrow()?;
                let (s, _) = h.run()?;
                let before = s.timers.len();
                s.timers.retain(|t| t.id != id);
                if s.timers.len() != before {
                    let _ = take_pending(lua, id);
                    Ok(true)
                } else {
                    Ok(false)
                }
            })?,
        )?;
        neo.set(
            "getkey",
            scope.create_function(move |lua, f: Function| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let id = add_pending(lua, f)?;
                let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
                win.keys.awaiting = Some(CharAction::Lua(id));
                Ok(())
            })?,
        )?;
        neo.set(
            "prompt",
            scope.create_function(move |lua, (spec, f): (Value, Function)| {
                let (label, secret) = match spec {
                    Value::String(s) => (s.to_str()?.to_string(), false),
                    Value::Table(t) => (
                        t.get::<String>("label")?,
                        t.get::<Option<bool>>("secret")?.unwrap_or(false),
                    ),
                    _ => {
                        return Err(rt(
                            "neo.prompt: expected label string or { label, secret? }",
                        ));
                    }
                };
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let id = add_pending(lua, f)?;
                let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
                win.prompt = Some(Prompt::lua_secret(id, label, secret));
                Ok(())
            })?,
        )?;
        neo.set(
            "text",
            scope.create_function(move |_, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                Ok(focused_buffer(s, w)?.text.to_string())
            })?,
        )?;
        neo.set(
            "line_count",
            scope.create_function(move |_, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                Ok(focused_buffer(s, w)?.text.len_lines())
            })?,
        )?;
        neo.set(
            "lines",
            scope.create_function(move |lua, (first, last): (usize, usize)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                ui::buf_lines(lua, s, w, 0, Some(first), Some(last))
            })?,
        )?;
        neo.set(
            "diagnostics",
            scope.create_function(move |lua, (first, last): (usize, usize)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let b = focused_buffer(s, w)?;
                let t = &b.text;
                let out = lua.create_table()?;
                // Those touching rows `[first, last)`, like `neo.lines`.
                for d in b.diagnostics() {
                    let (sr, sc) = text::char_to_pos(t, d.range.start);
                    let (er, ec) = text::char_to_pos(t, d.range.end);
                    if sr >= last || er < first {
                        continue;
                    }
                    let e = lua.create_table()?;
                    e.set("range", lua.create_sequence_from([sr, sc, er, ec])?)?;
                    e.set("severity", d.severity.name())?;
                    e.set("message", d.message.as_str())?;
                    e.set("source", d.source.as_deref())?;
                    out.push(e)?;
                }
                Ok(out)
            })?,
        )?;
        let ts: Table = neo.get("treesitter")?;
        ts.set(
            "matches",
            scope.create_function(
                move |lua,
                      (kind, first, last): (String, usize, usize)|
                      -> mlua::Result<MultiValue> {
                    let mut h = borrow()?;
                    let (s, w) = h.run()?;
                    let win = s.window(w).ok_or_else(|| rt("window closed"))?;
                    let buf = s
                        .pane(win.focus)
                        .ok_or_else(|| rt("no focused pane"))?
                        .buffer;
                    // Rows `[first, last)`, like `neo.lines`.
                    let rows = first..last.max(first);
                    let found = match s.buffer_matches(buf, &kind, rows).map_err(rt)? {
                        Some(found) => found,
                        None => {
                            return (Value::Nil, "timeout").into_lua_multi(lua);
                        }
                    };
                    let t = &focused_buffer(s, w)?.text;
                    let pos =
                        |byte: usize| text::char_to_pos(t, t.byte_to_char(byte.min(t.len_bytes())));
                    let out = lua.create_table()?;
                    for m in found {
                        let caps = lua.create_table()?;
                        for (name, r) in m.captures {
                            let (sr, sc) = pos(r.start);
                            let (er, ec) = pos(r.end);
                            caps.set(name, lua.create_sequence_from([sr, sc, er, ec])?)?;
                        }
                        let e = lua.create_table()?;
                        e.set("lang", m.lang)?;
                        e.set("captures", caps)?;
                        out.push(e)?;
                    }
                    out.into_lua_multi(lua)
                },
            )?,
        )?;
        ts.set(
            "ancestors",
            scope.create_function(move |lua, (row, col): (usize, usize)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let b = focused_buffer(s, w)?;
                let out = lua.create_table()?;
                let Some(syn) = &b.syntax else {
                    return Ok(out);
                };
                let t = &b.text;
                let byte = t.char_to_byte(text::pos_to_char(t, row, col).map_err(rt)?);
                // Every named node containing `byte`, in each layer that
                // covers it, smallest first; equal ranges once.
                let mut ranges: Vec<(usize, usize)> = Vec::new();
                for l in &syn.layers {
                    let mut node = l.tree.root_node().descendant_for_byte_range(byte, byte);
                    while let Some(n) = node {
                        if n.is_named() && n.start_byte() <= byte && byte <= n.end_byte() {
                            ranges.push((n.start_byte(), n.end_byte()));
                        }
                        node = n.parent();
                    }
                }
                ranges.sort_by_key(|&(a, b)| (b - a, a));
                ranges.dedup();
                let pos =
                    |byte: usize| text::char_to_pos(t, t.byte_to_char(byte.min(t.len_bytes())));
                for (a, b) in ranges {
                    let ((sr, sc), (er, ec)) = (pos(a), pos(b));
                    out.push(lua.create_sequence_from([sr, sc, er, ec])?)?;
                }
                Ok(out)
            })?,
        )?;
        ts.set(
            "lang_at",
            scope.create_function(move |_, (row, col): (usize, usize)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let b = focused_buffer(s, w)?;
                let Some(syn) = &b.syntax else {
                    return Ok(None);
                };
                let at = text::pos_to_char(&b.text, row, col).map_err(rt)?;
                let byte = b.text.char_to_byte(at);
                // The deepest layer covering `byte` (the root covers all).
                let lang = syn
                    .layers
                    .iter()
                    .filter(|l| {
                        l.ranges.is_empty()
                            || l.ranges
                                .iter()
                                .any(|r| r.start_byte <= byte && byte < r.end_byte)
                    })
                    .max_by_key(|l| l.depth)
                    .map(|l| l.lang.clone());
                Ok(lang)
            })?,
        )?;
        neo.set(
            "highlight",
            scope.create_function(move |_, (list, ms): (Table, Option<u64>)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let t = &focused_buffer(s, w)?.text;
                let mut ranges = Vec::with_capacity(list.raw_len());
                for r in list.sequence_values::<Table>() {
                    let r = r?;
                    let (sr, sc, er, ec): (usize, usize, usize, usize) =
                        (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
                    let a = text::pos_to_char(t, sr, sc).map_err(rt)?;
                    let b = text::pos_to_char(t, er, ec).map_err(rt)?;
                    ranges.push((a.min(b), a.max(b)));
                }
                let dur = std::time::Duration::from_millis(ms.unwrap_or(500));
                s.flash_ranges(w, ranges, dur);
                Ok(())
            })?,
        )?;
        let flash: Table = neo.get("flash")?;
        flash.set(
            "show",
            scope.create_function(move |_, (list, backdrop): (Table, Option<bool>)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let focus = s.window(w).ok_or_else(|| rt("window closed"))?.focus;
                let mut panes: Vec<(PaneId, BufferId)> = Vec::new();
                let mut matches = Vec::with_capacity(list.raw_len());
                for i in 1..=list.raw_len() {
                    let e: Table = list.get(i)?;
                    let (row, col, end_col): (usize, usize, usize) =
                        (e.get("row")?, e.get("col")?, e.get("end_col")?);
                    let end_row: Option<usize> = e.get("end_row")?;
                    let label: Option<String> = e.get("label")?;
                    let current: Option<bool> = e.get("current")?;
                    let rainbow: Option<u8> = e.get("rainbow")?;
                    let pane = e.get::<Option<u64>>("pane")?.map_or(focus, PaneId);
                    if !s
                        .window(w)
                        .is_some_and(|win| win.layout.panes().contains(&pane))
                    {
                        return Err(rt(format!(
                            "flash.show: pane {} is not in this window",
                            pane.0
                        )));
                    }
                    let buf = s.pane(pane).ok_or_else(|| rt("no such pane"))?.buffer;
                    let t = &s.buffer(buf).ok_or_else(|| rt("no such buffer"))?.text;
                    let start = text::pos_to_char(t, row, col).map_err(rt)?;
                    let end = text::pos_to_char(t, end_row.unwrap_or(row), end_col).map_err(rt)?;
                    if !panes.iter().any(|(p, _)| *p == pane) {
                        panes.push((pane, buf));
                    }
                    matches.push(FlashMatch {
                        pane,
                        start,
                        end: end.max(start),
                        label: label.and_then(|l| l.chars().next()),
                        current: current.unwrap_or(false),
                        rainbow,
                    });
                }
                if matches.is_empty() {
                    return Err(rt("flash.show: no matches"));
                }
                let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
                win.flash = Some(Flash {
                    panes,
                    backdrop: backdrop.unwrap_or(true),
                    matches,
                });
                Ok(())
            })?,
        )?;
        flash.set(
            "clear",
            scope.create_function(move |_, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                if let Some(win) = s.window_mut(w) {
                    win.flash = None;
                }
                Ok(())
            })?,
        )?;
        neo.set(
            "selections",
            scope.create_function(move |lua, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let t = &focused_buffer(s, w)?.text;
                let win = s.window(w).ok_or_else(|| rt("window closed"))?;
                let sel = &s
                    .pane(win.focus)
                    .ok_or_else(|| rt("no focused pane"))?
                    .selection;
                let pos = |ch| -> mlua::Result<Table> {
                    let (r, c) = text::char_to_pos(t, ch);
                    lua.create_sequence_from([r, c])
                };
                let out = lua.create_table()?;
                for r in sel.ranges() {
                    let e = lua.create_table()?;
                    e.set("anchor", pos(r.anchor)?)?;
                    e.set("head", pos(r.head)?)?;
                    out.push(e)?;
                }
                out.set("primary", sel.primary_index() + 1)?;
                Ok(out)
            })?,
        )?;
        neo.set(
            "set_selections",
            scope.create_function(move |_, (list, primary): (Table, Option<usize>)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let n = list.raw_len();
                if n == 0 {
                    return Err(rt("set_selections: empty list"));
                }
                let win = s.window(w).ok_or_else(|| rt("window closed"))?;
                let (focus, extend) = (win.focus, win.mode == Mode::Extend);
                let pane = s.pane(focus).ok_or_else(|| rt("no focused pane"))?;
                let t = &focused_buffer(s, w)?.text;
                let len = t.len_chars();
                let pos = |v: Value| -> mlua::Result<usize> {
                    let Value::Table(p) = v else {
                        return Err(rt("set_selections: position must be {row, col}"));
                    };
                    let (r, c): (usize, usize) = (p.get(1)?, p.get(2)?);
                    text::pos_to_char(t, r, c).map_err(rt)
                };
                let mut ranges = Vec::with_capacity(n);
                for i in 1..=n {
                    let e: Table = list.get(i)?;
                    let cursor: Value = e.get("cursor")?;
                    ranges.push(if matches!(cursor, Value::Nil) {
                        let r = Range::new(pos(e.get("anchor")?)?, pos(e.get("head")?)?);
                        // Only the EOF cell may be empty.
                        if r.is_empty() {
                            Range::point(r.head.min(len), len)
                        } else {
                            r
                        }
                    } else {
                        let sel = &pane.selection;
                        let cur = sel.ranges().get(i - 1).copied();
                        cur.unwrap_or_else(|| sel.primary())
                            .put_cursor(pos(cursor)?, len, extend)
                    });
                }
                let primary = primary.unwrap_or(1).clamp(1, n) - 1;
                let mut sel = text::crlf_safe(t, Selection::new(ranges, primary).clamp(len));
                if !extend && let Some(cs) = s.term_cmd_start(w).filter(|&cs| cs > 0) {
                    sel = text::crlf_safe(
                        t,
                        sel.transform(|r| {
                            if r.from() < cs && r.to() > cs {
                                Range::new(cs, r.head)
                            } else {
                                r
                            }
                        })
                        .clamp(len),
                    );
                }
                let pane = s.pane_mut(focus).ok_or_else(|| rt("no focused pane"))?;
                pane.selection = sel;
                pane.select_all_split = false;
                s.ensure_cursor_visible(w);
                Ok(())
            })?,
        )?;
        neo.set(
            "replace_selections",
            scope.create_function(move |_, values: Value| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let vals = match values {
                    Value::String(st) => vec![st.to_str()?.to_string()],
                    Value::Table(tbl) => {
                        let mut out = Vec::with_capacity(tbl.raw_len());
                        for v in tbl.sequence_values::<Value>() {
                            match v? {
                                Value::String(st) => out.push(st.to_str()?.to_string()),
                                _ => {
                                    return Err(rt(
                                        "replace_selections: array entries must be strings",
                                    ));
                                }
                            }
                        }
                        if out.is_empty() {
                            return Err(rt(
                                "replace_selections: expected a string or non-empty array",
                            ));
                        }
                        out
                    }
                    _ => {
                        return Err(rt(
                            "replace_selections: expected a string or non-empty array",
                        ));
                    }
                };
                let win = s.window(w).ok_or_else(|| rt("window closed"))?;
                let pane = s.pane(win.focus).ok_or_else(|| rt("no focused pane"))?;
                let sel = pane.selection.clone();
                let b = s.buffer(pane.buffer).ok_or_else(|| rt("no buffer"))?;
                let (cs, after) =
                    crate::core::edit::replace_selections(&b.text, &sel, &vals, b.line_ending);
                if !s.edit(w, cs, after, None) {
                    return Err(rt("buffer cannot be edited"));
                }
                Ok(())
            })?,
        )?;
        neo.set(
            "path",
            scope.create_function(move |_, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let path = focused_buffer(s, w)?.path.as_ref();
                Ok(path.map(|p| p.display().to_string()))
            })?,
        )?;
        neo.set(
            "mode",
            scope.create_function(move |_, ()| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let win = s.window(w).ok_or_else(|| rt("window closed"))?;
                Ok(format!("{:?}", win.mode).to_lowercase())
            })?,
        )?;

        let api: Table = neo.get("api")?;
        api.set(
            "create_namespace",
            scope.create_function(move |_, name: String| {
                let mut h = borrow()?;
                let list = h.namespaces();
                let i = match list.iter().position(|n| *n == name) {
                    Some(i) => i,
                    None => {
                        list.push(name);
                        list.len() - 1
                    }
                };
                Ok(i + 1)
            })?,
        )?;
        api.set(
            "set_hl",
            scope.create_function(move |_, (ns, name, attrs): (u32, String, Table)| {
                let mut h = borrow()?;
                h.check_ns(ns)?;
                let attrs = hl_attrs(&attrs)?;
                let prev = h.layer().highlights.clone();
                let groups = h.layer().highlights.entry(ns).or_default();
                match attrs {
                    Some(a) => groups.insert(name, a),
                    None => groups.remove(&name),
                };
                // A rejected change (a link cycle) must not stay in the layer.
                h.changed().inspect_err(|_| h.layer().highlights = prev)
            })?,
        )?;
        api.set(
            "pane_set_hl_ns",
            scope.create_function(move |_, ns: u32| {
                let mut h = borrow()?;
                h.run()?;
                h.check_ns(ns)?;
                let (s, w) = h.run()?;
                let focus = s.window(w).ok_or_else(|| rt("window closed"))?.focus;
                s.pane_mut(focus)
                    .ok_or_else(|| rt("no focused pane"))?
                    .hl_ns = ns;
                Ok(())
            })?,
        )?;
        api.set(
            "filetype_add",
            scope.create_function(move |lua, spec: Table| {
                let mut h = borrow()?;
                let (add, opts) = filetypes_from_lua(lua, &spec)?;
                add.validate()
                    .map_err(|e| rt(format!("filetype_add: {e}")))?;
                h.layer().filetype.extend(&add);
                for (lang, layer) in opts {
                    apply_ft_options(&mut h.layer().filetype_options, lang, &layer);
                }
                Ok(())
            })?,
        )?;
        api.set(
            "filetype_options",
            scope.create_function(move |lua, (lang, spec): (String, Table)| {
                if !crate::syntax::language::valid_lang_name(&lang) {
                    return Err(rt(format!(
                        "filetype_options: invalid language name \"{lang}\""
                    )));
                }
                let layer = options_layer_from_lua(lua, &spec)?;
                let mut h = borrow()?;
                apply_ft_options(&mut h.layer().filetype_options, lang, &layer);
                Ok(())
            })?,
        )?;
        api.set(
            "add_grammar",
            scope.create_function(move |_, (name, spec): (String, Table)| {
                let mut h = borrow()?;
                let spec: crate::config::GrammarSpec =
                    grammar_toml(&spec)?
                        .try_into()
                        .map_err(|e: toml::de::Error| {
                            rt(format!("add_grammar: {}", one_line(e.message())))
                        })?;
                spec.validate(&name)
                    .map_err(|e| rt(format!("add_grammar: {e}")))?;
                h.layer().grammar.insert(name, spec);
                Ok(())
            })?,
        )?;
        api.set(
            "lsp_config",
            scope.create_function(move |_, (name, spec): (String, Table)| {
                let mut h = borrow()?;
                let json = crate::lsp::config::lua_to_json(&Value::Table(spec))
                    .map_err(|e| rt(format!("lsp_config: {e}")))?;
                let layer: crate::lsp::config::ServerLayer = serde_json::from_value(json)
                    .map_err(|e| rt(format!("lsp_config: {name}: {e}")))?;
                layer
                    .validate(&name)
                    .map_err(|e| rt(format!("lsp_config: {e}")))?;
                h.layer().lsp.entry(name).or_default().overlay(&layer);
                Ok(())
            })?,
        )?;
        api.set(
            "add_action",
            scope.create_function(
                move |lua, (name, f, opts): (String, Function, Option<Table>)| {
                    let builtin =
                        binding_by_name(&name).is_ok() || typed::COMMANDS.contains(&&*name);
                    if builtin {
                        return Err(rt(format!(
                            "add_action: {name} is a built-in action or command"
                        )));
                    }
                    if !crate::core::bindings::valid_action_name(&name) {
                        return Err(rt(format!(
                            "add_action: invalid name \"{name}\" (lowercase letters, digits, _ - .)"
                        )));
                    }
                    let desc = match opts {
                        Some(t) => t.get::<Option<String>>("desc")?.unwrap_or_default(),
                        None => String::new(),
                    };
                    let fns: Table = lua.named_registry_value(FNS)?;
                    let func = fns.raw_len() + 1;
                    fns.raw_set(func, f)?;
                    borrow()?
                        .layer()
                        .actions
                        .insert(name, CustomAction { func, desc });
                    Ok(())
                },
            )?,
        )?;
        api.set(
            "set_auto_install",
            scope.create_function(move |_, on: bool| {
                borrow()?.layer().auto_install = Some(on);
                Ok(())
            })?,
        )?;
        api.set(
            "set_theme",
            scope.create_function(move |_, name: String| {
                let mut h = borrow()?;
                find_theme(&h.dirs(), &name).map_err(rt)?;
                let prev = h.layer().theme.replace(name);
                h.changed().inspect_err(|_| h.layer().theme = prev)
            })?,
        )?;

        ui::install(lua, scope, &neo, host)?;

        body()
    })
}

/// `filetype_add` spec: `{ extension = {k = lang}, filename = {k = lang}, options = {lang = {...}} }`.
fn filetypes_from_lua(
    lua: &Lua,
    spec: &Table,
) -> mlua::Result<(
    crate::syntax::filetype::Filetypes,
    BTreeMap<String, OptionsLayer>,
)> {
    let mut out = crate::syntax::filetype::Filetypes::default();
    let mut opts = BTreeMap::new();
    for pair in spec.pairs::<String, Value>() {
        let (table, v) = pair?;
        if table == "options" {
            let Value::Table(t) = v else {
                return Err(rt("filetype_add: options must be a table"));
            };
            for kv in t.pairs::<String, Value>() {
                let (lang, val) = kv?;
                if !crate::syntax::language::valid_lang_name(&lang) {
                    return Err(rt(format!(
                        "filetype_add: invalid language name \"{lang}\""
                    )));
                }
                let Value::Table(opt_tbl) = val else {
                    return Err(rt(format!("filetype_add: options.{lang} must be a table")));
                };
                opts.insert(lang, options_layer_from_lua(lua, &opt_tbl)?);
            }
            continue;
        }
        let target = match table.as_str() {
            "extension" => &mut out.extension,
            "filename" => &mut out.filename,
            other => return Err(rt(format!("filetype_add: unknown key \"{other}\""))),
        };
        let Value::Table(t) = v else {
            return Err(rt(format!("filetype_add: {table} must be a table")));
        };
        for kv in t.pairs::<String, String>() {
            let (k, lang) = kv?;
            target.insert(k, lang);
        }
    }
    Ok((out, opts))
}

fn option_to_lua(lua: &Lua, v: OptionValue) -> mlua::Result<Value> {
    Ok(match v {
        OptionValue::Int(n) => Value::Integer(n as i64),
        OptionValue::Bool(b) => Value::Boolean(b),
        OptionValue::Str(s) => Value::String(lua.create_string(&s)?),
    })
}

fn lua_opt_string(lua: &Lua, name: &str, v: Value) -> mlua::Result<Option<String>> {
    match v {
        Value::Nil => Ok(None),
        Value::Boolean(b) => Ok(Some(b.to_string())),
        v => Ok(Some(
            lua.coerce_string(v)?
                .ok_or_else(|| rt(format!("invalid value for {name}")))?
                .to_str()?
                .to_string(),
        )),
    }
}

fn options_layer_from_lua(lua: &Lua, t: &Table) -> mlua::Result<OptionsLayer> {
    let mut layer = OptionsLayer::default();
    for pair in t.pairs::<String, Value>() {
        let (k, v) = pair?;
        let Some(val) = lua_opt_string(lua, &k, v)? else {
            continue;
        };
        layer.set(&k, &val).map_err(rt)?;
    }
    Ok(layer)
}

fn apply_ft_options(map: &mut BTreeMap<String, OptionsLayer>, lang: String, src: &OptionsLayer) {
    map.entry(lang).or_default().overlay(src);
}

pub(super) fn focused_buf_id(s: &Session, w: WindowId) -> mlua::Result<BufferId> {
    let win = s.window(w).ok_or_else(|| rt("window closed"))?;
    let pane = s.pane(win.focus).ok_or_else(|| rt("no focused pane"))?;
    Ok(pane.buffer)
}

pub(super) fn get_buf_option(
    lua: &Lua,
    s: &Session,
    w: WindowId,
    buf: BufferId,
    name: &str,
) -> mlua::Result<Value> {
    if s.buffer(buf).is_none() {
        return Err(rt(format!("no buffer {}", buf.0)));
    }
    if let Some(b) = s.buffer(buf) {
        match name {
            "ephemeral" => return Ok(Value::Boolean(b.ephemeral)),
            "listed" => return Ok(Value::Boolean(b.listed)),
            _ => {}
        }
    }
    if name == "filetype" {
        let ft = s.buffer_language(buf).unwrap_or_default();
        return Ok(Value::String(lua.create_string(&ft)?));
    }
    let v = s
        .buffer_options(w, buf)
        .get_value(name)
        .ok_or_else(|| rt(format!("unknown option: {name}")))?;
    option_to_lua(lua, v)
}

pub(super) fn set_buf_option(
    lua: &Lua,
    s: &mut Session,
    buf: BufferId,
    name: &str,
    v: Value,
) -> mlua::Result<()> {
    if name == "ephemeral" || name == "listed" {
        let on = match v {
            Value::Nil => name == "listed",
            Value::Boolean(on) => on,
            _ => return Err(rt(format!("{name} must be a boolean"))),
        };
        let b = s
            .buffer_mut(buf)
            .ok_or_else(|| rt(format!("no buffer {}", buf.0)))?;
        *if name == "listed" {
            &mut b.listed
        } else {
            &mut b.ephemeral
        } = on;
        return Ok(());
    }
    if name == "filetype" {
        let override_ft = match lua_opt_string(lua, name, v)? {
            None => None,
            Some(ft) if ft.is_empty() => None,
            Some(ft) => {
                if !crate::syntax::language::valid_lang_name(&ft) {
                    return Err(rt(format!("invalid language name \"{ft}\"")));
                }
                Some(ft)
            }
        };
        let b = s
            .buffer_mut(buf)
            .ok_or_else(|| rt(format!("no buffer {}", buf.0)))?;
        b.filetype_override = override_ft;
        b.syntax = None;
        return Ok(());
    }
    let val = lua_opt_string(lua, name, v)?;
    let b = s
        .buffer_mut(buf)
        .ok_or_else(|| rt(format!("no buffer {}", buf.0)))?;
    match val {
        None => b.options.clear(name),
        Some(v) => b.options.set(name, &v),
    }
    .map_err(rt)
}

/// An `add_grammar` table as TOML, so serde checks keys and types.
fn grammar_toml(t: &Table) -> mlua::Result<toml::Value> {
    let mut out = toml::Table::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let Value::String(k) = k else {
            return Err(rt("add_grammar: keys must be strings"));
        };
        let k = k.to_str()?.to_string();
        let v = match v {
            Value::String(s) => toml::Value::String(s.to_str()?.to_string()),
            Value::Integer(i) => toml::Value::Integer(i),
            Value::Boolean(b) => toml::Value::Boolean(b),
            Value::Table(list) => {
                let mut items = Vec::new();
                for item in list.sequence_values::<Value>() {
                    match item? {
                        Value::String(s) => {
                            items.push(toml::Value::String(s.to_str()?.to_string()))
                        }
                        _ => return Err(rt(format!("add_grammar: {k}: expected strings"))),
                    }
                }
                toml::Value::Array(items)
            }
            _ => return Err(rt(format!("add_grammar: {k}: unsupported value"))),
        };
        out.insert(k, v);
    }
    Ok(toml::Value::Table(out))
}

/// `set_hl` attrs: `None` for an empty table (clears the group).
fn hl_attrs(t: &Table) -> mlua::Result<Option<HlAttrs>> {
    let mut out = toml::Table::new();
    for pair in t.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let Value::String(k) = k else {
            return Err(rt("set_hl: attribute keys must be strings"));
        };
        let k = k.to_str()?.to_string();
        let v = match v {
            Value::String(s) => toml::Value::String(s.to_str()?.to_string()),
            Value::Integer(i) => toml::Value::Integer(i),
            Value::Boolean(b) => toml::Value::Boolean(b),
            _ => return Err(rt(format!("{k}: expected a string, integer or boolean"))),
        };
        out.insert(k, v);
    }
    if out.is_empty() {
        return Ok(None);
    }
    HlAttrs::from_toml(&out).map(Some).map_err(rt)
}

fn focused_buffer(s: &Session, w: WindowId) -> mlua::Result<&crate::core::buffer::Buffer> {
    let win = s.window(w).ok_or_else(|| rt("window closed"))?;
    let pane = s.pane(win.focus).ok_or_else(|| rt("no focused pane"))?;
    s.buffer(pane.buffer).ok_or_else(|| rt("no buffer"))
}

/// The function of custom action `name`, for `neo.action`/`neo.cmd` to
/// call directly: running it through `apply` would re-enter Lua.
fn custom_action_fn(lua: &Lua, h: &mut Host, name: &str) -> mlua::Result<Option<Function>> {
    let (s, _) = h.run()?;
    match s.lua_layer.actions.get(name) {
        Some(a) => lua
            .named_registry_value::<Table>(FNS)?
            .raw_get(a.func)
            .map(Some),
        None => Ok(None),
    }
}

/// `neo.keys.<scope>[keystr] = v`: an action name or `:command`, a
/// function, or nil/false to unbind.
fn bind_key(lua: &Lua, scope: Scope, keystr: &str, v: Value, h: &mut Host) -> Result<(), String> {
    let seq = parse_keys(keystr)?;
    let lua_err = |e: mlua::Error| e.to_string();
    // `{ action_or_fn, desc = "…" }`, or `{ group = "…" }` to name a prefix.
    let (v, label) = match v {
        Value::Table(t) => {
            let desc: Option<String> = t.get("desc").map_err(lua_err)?;
            let group: Option<String> = t.get("group").map_err(lua_err)?;
            let v: Value = t.raw_get(1).map_err(lua_err)?;
            if v.is_nil() {
                let Some(group) = group.or(desc) else {
                    return Err("a table needs [1] (the binding) or group".to_string());
                };
                h.layer().labels.push((scope, seq, Some(group)));
                return h.changed().map_err(|e| {
                    h.layer().labels.pop();
                    flatten(&e, CHUNK)
                });
            }
            (v, desc)
        }
        v => (v, None),
    };
    let (binding, name) = match &v {
        Value::Nil | Value::Boolean(false) => (None, String::new()),
        Value::String(name) => {
            let name = name.to_str().map_err(lua_err)?.to_string();
            (Some(h.layer().binding_by_name(&name)?), name)
        }
        // Checked as a plain action; registered only once the rules pass.
        Value::Function(_) => (Some(Binding::Action(Action::CallLua(0))), String::new()),
        _ => return Err("expected an action name, a function or nil".to_string()),
    };
    check_entry(scope, &seq, binding.as_ref(), &name)?;
    let binding = match v {
        Value::Function(f) => {
            let fns: Table = lua.named_registry_value(FNS).map_err(lua_err)?;
            let i = fns.raw_len() + 1;
            fns.raw_set(i, f).map_err(lua_err)?;
            Some(Binding::Action(Action::CallLua(i)))
        }
        _ => binding,
    };
    h.layer().keys.push((scope, seq.clone(), binding));
    h.layer().labels.push((scope, seq, label));
    h.changed().map_err(|e| {
        h.layer().keys.pop();
        h.layer().labels.pop();
        flatten(&e, CHUNK)
    })
}

/// Runs the system runtime's `plugin/*.lua` (sorted by file name), each
/// against `layer`. A failing file's layer changes are rolled back and its
/// error returned; loading continues.
fn source_plugins(
    lua: &Lua,
    layer: &mut LuaLayer,
    base: &OptionsLayer,
    dirs: &[PathBuf],
    namespaces: &mut Vec<String>,
    system: Option<&Path>,
) -> Vec<String> {
    let Some(system) = system else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(system.join("plugin")) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "lua"))
        .collect();
    files.sort();
    let mut errors = Vec::new();
    for path in files {
        let name = path.display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("runtime: {name}: {e}"));
                continue;
            }
        };
        let saved = layer.clone();
        let host = Host::Init {
            layer,
            base,
            dirs,
            namespaces,
        };
        let result = with_host(lua, host, || {
            lua.load(text.as_str()).set_name(format!("@{name}")).exec()
        });
        if let Err(e) = result {
            *layer = saved;
            errors.push(format!("runtime: {name}: {}", flatten(&e, &name)));
        }
    }
    errors
}

/// A fresh state that ran the system runtime's plugins, then `init` when
/// given, and its layer. Plugin errors go to `session.runtime_errors`.
fn build_state(session: &mut Session, init: Option<&str>) -> Result<(Lua, LuaLayer), String> {
    let dirs = session.runtime_dirs();
    let plugin_root = session.plugins_dir().map(Path::to_path_buf);
    let config_dir = session.config_dir_path().map(Path::to_path_buf);
    let lua = new_state(&dirs, plugin_root.as_deref(), config_dir.as_deref())
        .map_err(|e| flatten(&e, INIT))?;
    let mut layer = LuaLayer::default();
    let base = session.config.options.clone();
    // Namespaces outlive reloads, so they are lent to init and put back.
    let mut namespaces = std::mem::take(&mut session.hl_namespaces);
    let system = session.system_runtime().map(Path::to_path_buf);
    let plugin_errors = source_plugins(
        &lua,
        &mut layer,
        &base,
        &dirs,
        &mut namespaces,
        system.as_deref(),
    );
    let result = match init {
        Some(text) => {
            let host = Host::Init {
                layer: &mut layer,
                base: &base,
                dirs: &dirs,
                namespaces: &mut namespaces,
            };
            with_host(&lua, host, || {
                lua.load(text).set_name(format!("@{INIT}")).exec()
            })
        }
        None => Ok(()),
    };
    session.hl_namespaces = namespaces;
    session.runtime_errors = plugin_errors;
    // The plugin manager collects install/load failures instead of raising
    // them; startup has no message line yet, so show them like these.
    if let Ok(errors) = lua
        .load(r#"local m = package.loaded["neo.plugins"]; return m and m.errors or {}"#)
        .eval::<Vec<String>>()
    {
        session
            .runtime_errors
            .extend(errors.into_iter().map(|e| format!("plugins: {e}")));
    }
    result.map_err(|e| flatten(&e, INIT))?;
    Ok((lua, layer))
}

/// Makes `lua` and `layer` the session's, unless the layer breaks the
/// highlight stack (then the whole layer is rejected).
fn install_state(session: &mut Session, lua: Lua, layer: LuaLayer) -> Result<(), String> {
    session.highlights = session.build_highlights(&session.config, &layer)?;
    if session.lua.is_some() {
        session.lua_state_replaced();
    }
    session.lua = Some(lua);
    session.lua_layer = layer;
    Ok(())
}

/// Runs `dir/init.lua` in a fresh state, after the system runtime's
/// plugins. On success the state and its layer replace the session's; on
/// an `init.lua` error both stay as they were, or, when there is no state
/// yet (startup), a state that ran only the plugins is installed so their
/// keys still work. A missing file gives an empty layer. Plugin errors go
/// to `session.runtime_errors`.
pub(crate) fn load_init(session: &mut Session, dir: &Path) -> Result<(), String> {
    let path = dir.join(INIT);
    let result = match std::fs::read_to_string(&path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
    .and_then(|text| build_state(session, text.as_deref()))
    .and_then(|(lua, layer)| install_state(session, lua, layer));
    if result.is_err()
        && session.lua.is_none()
        && let Ok((lua, layer)) = build_state(session, None)
    {
        let _ = install_state(session, lua, layer);
    }
    result
}

impl Session {
    /// Forgets a `getkey`/`prompt` callback that will never be called.
    pub(crate) fn drop_pending(&mut self, id: u32) {
        if let Some(lua) = &self.lua {
            let _ = take_pending(lua, id);
        }
    }

    pub(crate) fn run_lua(&mut self, w: WindowId, call: LuaCall) -> Result<(), ActionError> {
        let fail = |e: String| ActionError::Failed(format!("lua: {e}"));
        if self.in_lua {
            return Err(fail("can't run lua from lua".to_string()));
        }
        let lua = match &self.lua {
            Some(l) => l.clone(),
            None => {
                let l = new_state(
                    &self.runtime_dirs(),
                    self.plugins_dir(),
                    self.config_dir_path(),
                )
                .map_err(|e| fail(flatten(&e, CHUNK)))?;
                self.lua = Some(l.clone());
                l
            }
        };
        let chunk = match call {
            LuaCall::Function(..) | LuaCall::Key(..) | LuaCall::Prompt(..) => INIT,
            LuaCall::Chunk(_) | LuaCall::Expr(_) => CHUNK,
        };
        let switch_pos = self.window_switches.len();
        self.in_lua = true;
        let result = with_host(
            &lua,
            Host::Run {
                session: self,
                w,
                switch_pos,
            },
            || match call {
                LuaCall::Function(i, count) => {
                    let fns: Table = lua.named_registry_value(FNS)?;
                    let f: Function = fns.raw_get(i)?;
                    f.call::<()>(count).map(|()| None)
                }
                LuaCall::Key(id, name) | LuaCall::Prompt(id, name) => match take_pending(&lua, id)?
                {
                    Some(f) => f.call::<()>(name).map(|()| None),
                    None => Ok(None),
                },
                LuaCall::Chunk(code) => lua
                    .load(code)
                    .set_name(format!("={CHUNK}"))
                    .exec()
                    .map(|()| None),
                LuaCall::Expr(code) => expr_values(&lua, &code).map(Some),
            },
        );
        self.in_lua = false;
        flush_events(self);
        if let Some(values) = result.map_err(|e| fail(flatten(&e, chunk)))? {
            self.registers_mut()
                .set('=', values)
                .expect("= is a register");
        }
        Ok(())
    }
}

/// The value of a `"=` expression: a table's sequence gives one string per
/// selection, anything else its `tostring`, nil nothing.
fn expr_values(lua: &Lua, code: &str) -> mlua::Result<Vec<String>> {
    let value: Value = lua
        .load(format!("return {code}"))
        .set_name(format!("={CHUNK}"))
        .eval()?;
    let tostring: Function = lua.globals().get("tostring")?;
    match value {
        Value::Nil => Ok(Vec::new()),
        Value::Table(t) => t
            .sequence_values::<Value>()
            .map(|v| tostring.call::<String>(v?))
            .collect(),
        v => Ok(vec![tostring.call::<String>(v)?]),
    }
}

fn register_autocmd(lua: &Lua, (event, spec): (String, Value)) -> mlua::Result<u32> {
    if !crate::core::session::AUTOCMD_EVENTS.contains(&event.as_str()) {
        return Err(rt(format!("neo.on: unknown event \"{event}\"")));
    }
    let (pattern, f) = match spec {
        Value::Function(f) => (None, f),
        Value::Table(t) => {
            let pattern: Option<String> = t.get("pattern")?;
            let cb = match t.get::<Value>("callback")? {
                Value::Function(f) => f,
                Value::Nil => match t.get::<Value>(1)? {
                    Value::Function(f) => f,
                    _ => return Err(rt("neo.on: expected callback function")),
                },
                _ => return Err(rt("neo.on: callback must be a function")),
            };
            (pattern, cb)
        }
        _ => return Err(rt("neo.on: expected function or { pattern?, callback }")),
    };
    let id = AUTOCMD_NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let tbl: Table = lua.named_registry_value(AUTOCMDS)?;
    let entry = lua.create_table()?;
    entry.set("id", id)?;
    entry.set("event", event)?;
    entry.set("pattern", pattern)?;
    entry.set("fn", f)?;
    tbl.raw_set(id, entry)?;
    Ok(id)
}

fn unregister_autocmd(lua: &Lua, id: u32) -> mlua::Result<bool> {
    let tbl: Table = lua.named_registry_value(AUTOCMDS)?;
    let existed = !matches!(tbl.raw_get::<Value>(id)?, Value::Nil);
    tbl.raw_set(id, Value::Nil)?;
    Ok(existed)
}

fn glob_match(pat: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut match_ti) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            match_ti = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn matches_autocmd_pattern(
    pat: &str,
    event: &str,
    path: Option<&str>,
    filetype: Option<&str>,
    detail: Option<&str>,
) -> bool {
    let target = match event {
        "FileType" => filetype.or(detail).or(path),
        "ModeChanged" => detail,
        _ => path,
    };
    let Some(t) = target else {
        return false;
    };
    if glob_match(pat, t) {
        return true;
    }
    if event != "FileType"
        && event != "ModeChanged"
        && !pat.contains('/')
        && let Some(name) = Path::new(t).file_name().and_then(|n| n.to_str())
    {
        return glob_match(pat, name);
    }
    false
}

pub(crate) fn flush_events(session: &mut Session) {
    if session.in_lua || session.pending_events.is_empty() {
        return;
    }
    if session.autocmd_depth >= 16 {
        session.pending_events.clear();
        return;
    }
    session.autocmd_depth += 1;
    let mut processed = 0usize;
    while processed < 64 {
        let Some(ev) = session.pending_events.pop_front() else {
            break;
        };
        processed += 1;
        let Some(lua) = session.lua.clone() else {
            break;
        };
        // A windowless event runs in a window whose space holds its buffer,
        // so `neo.buffers()`/`neo.cwd()` see it.
        let in_space = |w: &&crate::core::session::Window| {
            ev.buf.is_none_or(|b| {
                session
                    .space(w.space)
                    .is_some_and(|sp| sp.buffers.contains(&b))
            })
        };
        let Some(w) =
            ev.w.filter(|id| session.window(*id).is_some())
                .or_else(|| session.windows_iter().find(in_space).map(|w| w.id))
                .or_else(|| session.windows_iter().map(|w| w.id).next())
        else {
            continue;
        };
        let buf_id = ev.buf;
        if let Some(b) = buf_id
            && session.buffer(b).is_none()
        {
            continue;
        }
        let path = buf_id
            .and_then(|b| session.buffer(b))
            .and_then(|b| b.path.as_ref())
            .map(|p| p.display().to_string());
        let filetype = buf_id.and_then(|b| session.buffer_language(b));
        let mode = session
            .window(w)
            .map(|win| format!("{:?}", win.mode).to_lowercase());

        let Ok(tbl) = lua.named_registry_value::<Table>(AUTOCMDS) else {
            continue;
        };
        // Handlers registered while this event runs (a plugin lazy-loaded
        // by it, as in lazy.nvim) get it too: ids only grow, so each round
        // takes the ones newer than the last.
        let mut after = 0u32;
        for _round in 0..8 {
            let mut callbacks: Vec<(u32, Function)> = Vec::new();
            for pair in tbl.pairs::<u32, Table>() {
                let Ok((id, entry)) = pair else { continue };
                if id <= after {
                    continue;
                }
                let Ok(name) = entry.get::<String>("event") else {
                    continue;
                };
                if name != ev.event {
                    continue;
                }
                let pat = entry.get::<Option<String>>("pattern").ok().flatten();
                if let Some(p) = pat.as_deref()
                    && !matches_autocmd_pattern(
                        p,
                        ev.event,
                        path.as_deref(),
                        filetype.as_deref(),
                        ev.detail.as_deref(),
                    )
                {
                    continue;
                }
                if let Ok(f) = entry.get::<Function>("fn") {
                    callbacks.push((id, f));
                }
            }
            callbacks.sort_by_key(|(id, _)| *id);
            let Some(&(last, _)) = callbacks.last() else {
                break;
            };
            after = last;

            for (_, f) in callbacks {
                if session.window(w).is_none() {
                    break;
                }
                let Ok(info) = lua.create_table() else {
                    continue;
                };
                let _ = info.set("event", ev.event);
                let _ = info.set("buf", buf_id.map(|b| b.0));
                let _ = info.set("path", path.as_deref());
                let _ = info.set("filetype", filetype.as_deref());
                let _ = info.set("mode", mode.as_deref());
                let _ = info.set("win", w.0);
                let _ = info.set("detail", ev.detail.as_deref());

                session.in_lua = true;
                let switch_pos = session.window_switches.len();
                let res = with_host(
                    &lua,
                    Host::Run {
                        session,
                        w,
                        switch_pos,
                    },
                    || f.call::<()>(info),
                );
                session.in_lua = false;
                if let Err(e) = res {
                    let err_msg = format!("lua: autocmd {}: {}", ev.event, flatten(&e, INIT));
                    eprintln!("{err_msg}");
                    session.push_error(w, err_msg);
                }
            }
        }
    }
    session.autocmd_depth -= 1;
}

/// Delivers the result of an async `neo.job` to its pending Lua callback.
pub(crate) fn finish_job(
    session: &mut Session,
    w: WindowId,
    cb_id: u32,
    result: crate::core::session::JobResult,
) {
    let Some(lua) = session.lua.clone() else {
        return;
    };
    let Ok(Some(f)) = take_pending(&lua, cb_id) else {
        return;
    };
    let Ok(res_tbl) = lua.create_table() else {
        return;
    };
    let _ = res_tbl.set("status", result.status);
    let _ = res_tbl.set("code", result.status);
    if let Ok(s) = lua.create_string(&result.stdout) {
        let _ = res_tbl.set("stdout", s);
    }
    if let Ok(s) = lua.create_string(&result.stderr) {
        let _ = res_tbl.set("stderr", s);
    }
    let _ = res_tbl.set("timed_out", result.timed_out);
    let _ = res_tbl.set("error", result.error);

    let was_in_lua = session.in_lua;
    session.in_lua = true;
    let switch_pos = session.window_switches.len();
    let res = with_host(
        &lua,
        Host::Run {
            session,
            w,
            switch_pos,
        },
        || f.call::<()>(res_tbl),
    );
    session.in_lua = was_in_lua;
    if !session.in_lua {
        flush_events(session);
    }
    if let Err(e) = res {
        let msg = format!("lua: job: {}", flatten(&e, INIT));
        eprintln!("{msg}");
        session.push_error(w, msg);
    }
}

/// Delivers one streamed stdout or stderr chunk of a running `neo.job`.
pub(crate) fn deliver_job_output(session: &mut Session, w: WindowId, cb_id: u32, bytes: Vec<u8>) {
    let Some(lua) = session.lua.clone() else {
        return;
    };
    let Ok(Some(f)) = get_pending(&lua, cb_id) else {
        return;
    };
    let Ok(chunk) = lua.create_string(&bytes) else {
        return;
    };
    let was_in_lua = session.in_lua;
    session.in_lua = true;
    let switch_pos = session.window_switches.len();
    let res = with_host(
        &lua,
        Host::Run {
            session,
            w,
            switch_pos,
        },
        || f.call::<()>(chunk),
    );
    session.in_lua = was_in_lua;
    if !session.in_lua {
        flush_events(session);
    }
    if let Err(e) = res {
        let msg = format!("lua: job output: {}", flatten(&e, INIT));
        eprintln!("{msg}");
        session.push_error(w, msg);
    }
}

/// Fires due `neo.defer_fn` callbacks (at most 64 per reconcile; the
/// rest are pushed 16 ms out so a 0 ms self-rescheduling callback can
/// not spin the server loop). Run before rendering.
pub(crate) fn fire_timers(session: &mut Session) {
    let now = std::time::Instant::now();
    let mut due = Vec::new();
    let mut keep = Vec::new();
    for t in std::mem::take(&mut session.timers) {
        if t.at <= now && due.len() < 64 {
            due.push(t);
        } else if t.at <= now {
            keep.push(crate::core::session::Timer {
                at: now + std::time::Duration::from_millis(16),
                ..t
            });
        } else {
            keep.push(t);
        }
    }
    session.timers = keep;
    due.sort_by_key(|t| t.at);
    let Some(lua) = session.lua.clone() else {
        return;
    };
    for t in due {
        if session.window(t.w).is_none() {
            continue;
        }
        let Ok(Some(f)) = take_pending(&lua, t.id) else {
            continue;
        };
        session.in_lua = true;
        let switch_pos = session.window_switches.len();
        let res = with_host(
            &lua,
            Host::Run {
                session,
                w: t.w,
                switch_pos,
            },
            || f.call::<()>(()),
        );
        session.in_lua = false;
        flush_events(session);
        if let Err(e) = res {
            let msg = format!("lua: timer: {}", flatten(&e, INIT));
            eprintln!("{msg}");
            session.push_error(t.w, msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::Action::*;
    use crate::core::action::tests::{Fx, fx};
    use crate::core::key::Key;
    use crate::core::mode::Mode;
    use crate::core::selection::Range;

    fn init(f: &mut Fx, lua: &str) -> std::path::PathBuf {
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.lua"), lua).unwrap();
        f.s.load_config(dir.clone());
        dir
    }

    fn msg(f: &Fx) -> Option<(String, bool)> {
        f.win().message.as_ref().map(|m| (m.text.clone(), m.error))
    }

    fn lua(f: &mut Fx, code: &str) -> Result<(), String> {
        f.s.apply(f.w, EvalLua(code.to_string()))
            .map_err(|e| e.to_string())
    }

    /// An `Fx` mapping `*.nt` to the fixture grammar, with `body` open in
    /// `f.nt`. `None` without `cc`.
    fn nt_fx(body: &str) -> Option<Fx> {
        let rt = crate::test_support::fixture_runtime()?;
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        let mut f = fx(80, 24);
        let cfg = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("config.toml"),
            format!(
                "runtimepath = [{:?}, {:?}]\n[filetype.extension]\nnt = \"neotest\"\n",
                rt.display().to_string(),
                fixture.display().to_string()
            ),
        )
        .unwrap();
        f.s.load_config(cfg);
        let p = f._tmp.path().join("f.nt");
        std::fs::write(&p, body).unwrap();
        f.s.apply(
            f.w,
            OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        Some(f)
    }

    #[test]
    fn matches_without_parser_is_empty() {
        let mut f = fx(80, 24);
        f.open_text("(a b)");
        lua(
            &mut f,
            r#"assert(#neo.treesitter.matches("textobjects", 0, 10) == 0)"#,
        )
        .unwrap();
    }

    #[test]
    fn matches_returns_ranges() {
        let Some(mut f) = nt_fx("(a\n b)") else {
            return;
        };
        lua(
            &mut f,
            r#"local ms = neo.treesitter.matches("textobjects", 0, 10)
            local found
            for _, m in ipairs(ms) do
              assert(m.lang == "neotest")
              if m.captures["list.outer"] then found = m.captures["list.outer"] end
            end
            assert(found and found[1] == 0 and found[2] == 0 and found[3] == 1 and found[4] == 3, "no outer")"#,
        )
        .unwrap();
    }

    #[test]
    fn ancestors_smallest_first() {
        let Some(mut f) = nt_fx("(a (b c))") else {
            return;
        };
        f.s.update_syntax();
        lua(
            &mut f,
            r#"local r = neo.treesitter.ancestors(0, 4)
            local function eq(i, a, b, c, d)
              local x = r[i]
              assert(x[1] == a and x[2] == b and x[3] == c and x[4] == d, i .. ": " .. table.concat(x, ","))
            end
            -- b, (b c), then (a (b c)) and the document once (same span)
            assert(#r == 3, #r)
            eq(1, 0, 4, 0, 5)
            eq(2, 0, 3, 0, 8)
            eq(3, 0, 0, 0, 9)"#,
        )
        .unwrap();
    }

    #[test]
    fn matches_last_row_is_exclusive() {
        let Some(mut f) = nt_fx("(a)\n(b)\n(c)") else {
            return;
        };
        lua(
            &mut f,
            r#"local function outers(first, last)
              local rows = {}
              for _, m in ipairs(neo.treesitter.matches("textobjects", first, last)) do
                local r = m.captures["list.outer"]
                if r then rows[#rows + 1] = r[1] end
              end
              table.sort(rows)
              return table.concat(rows, ",")
            end
            assert(outers(0, 1) == "0", outers(0, 1))
            assert(outers(1, 2) == "1", outers(1, 2))
            assert(outers(0, 3) == "0,1,2", outers(0, 3))
            assert(outers(1, 1) == "", outers(1, 1))"#,
        )
        .unwrap();
    }

    #[test]
    fn matches_timeout_returns_nil() {
        let Some(mut f) = nt_fx("(a b)") else { return };
        f.s.syntax.set_match_budget(std::time::Duration::ZERO);
        lua(
            &mut f,
            r#"local ms, err = neo.treesitter.matches("textobjects", 0, 10)
            assert(ms == nil and err == "timeout")"#,
        )
        .unwrap();
    }

    #[test]
    fn matches_after_edit_in_same_call() {
        let Some(mut f) = nt_fx("(a)") else { return };
        f.set_sel(Range::new(0, 1));
        lua(
            &mut f,
            r#"local function outers()
              local n = 0
              for _, m in ipairs(neo.treesitter.matches("textobjects", 0, 10)) do
                if m.captures["list.outer"] then n = n + 1 end
              end
              return n
            end
            assert(outers() == 1)
            neo.action("delete")
            assert(neo.text() == "a)")
            assert(outers() == 0)"#,
        )
        .unwrap();
    }

    #[test]
    fn matches_rejects_bad_kind() {
        let Some(mut f) = nt_fx("(a)") else { return };
        let buf = f.buffer_of(f.focus());
        let e = f.s.buffer_matches(buf, "Bad/kind", 0..1).unwrap_err();
        assert!(e.contains("invalid query kind"), "{e}");
        let e = lua(&mut f, r#"neo.treesitter.matches("../x", 0, 1)"#).unwrap_err();
        assert!(e.contains("invalid query kind"), "{e}");
    }

    #[test]
    fn lines_and_count() {
        let mut f = fx(80, 24);
        f.open_text("aé\r\nxy\n");
        lua(&mut f, r#"assert(neo.line_count()==3); local l=neo.lines(0,5); assert(#l==3 and l[1]=="aé" and l[2]=="xy" and l[3]==""); assert(#neo.lines(1,1)==0); local m=neo.lines(1,2); assert(#m==1 and m[1]=="xy")"#).unwrap();
    }

    #[test]
    fn selections_roundtrip() {
        let mut f = fx(80, 24);
        f.open_text("aé\r\nxy\n");
        f.set_sel(Range::new(1, 2));
        lua(&mut f, "local s=neo.selections(); assert(s.primary==1 and s[1].anchor[2]==1 and s[1].head[2]==3)").unwrap();
    }

    #[test]
    fn set_selections_multibyte_crlf() {
        let mut f = fx(80, 24);
        f.open_text("aé\r\nxy\n");
        lua(&mut f, "neo.set_selections({{anchor={0,0},head={1,0}}})").unwrap();
        assert_eq!(f.sel().primary(), Range::new(0, 4));
        let e = lua(&mut f, "neo.set_selections({{anchor={0,0},head={0,2}}})").unwrap_err();
        assert!(e.contains("inside a character"), "{e}");
        let e = lua(&mut f, "neo.set_selections({})").unwrap_err();
        assert!(e.contains("empty list"), "{e}");
    }

    #[test]
    fn set_selections_cursor_extend() {
        let mut f = fx(80, 24);
        f.open_text("aé\r\nxy\n");
        f.set_sel(Range::new(0, 1));
        lua(&mut f, "neo.set_selections({{cursor={1,1}}})").unwrap();
        assert_eq!(f.sel().primary(), Range::new(5, 6));
        f.set_sel(Range::new(0, 1));
        f.do_(crate::core::action::Action::ToggleExtend);
        lua(&mut f, "neo.set_selections({{cursor={1,1}}})").unwrap();
        assert_eq!(f.sel().primary(), Range::new(0, 6));
    }

    #[test]
    fn set_selections_empty_range_becomes_cursor() {
        let mut f = fx(80, 24);
        f.open_text("ab\r\ncd");
        lua(&mut f, "neo.set_selections({{anchor={0,1},head={0,1}}})").unwrap();
        assert_eq!(f.sel().primary(), Range::new(1, 2));
        // On a CRLF line end, the cursor covers both chars.
        lua(&mut f, "neo.set_selections({{anchor={0,2},head={0,2}}})").unwrap();
        assert_eq!(f.sel().primary(), Range::new(2, 4));
        // At EOF it stays the empty EOF cell.
        lua(&mut f, "neo.set_selections({{anchor={1,2},head={1,2}}})").unwrap();
        assert_eq!(f.sel().primary(), Range::new(6, 6));
    }

    #[test]
    fn set_selections_multiple_primary() {
        let mut f = fx(80, 24);
        f.open_text("aé\r\nxy\n");
        lua(
            &mut f,
            "neo.set_selections({{anchor={0,0},head={0,1}},{anchor={1,0},head={1,1}}}, 2)",
        )
        .unwrap();
        let sel = f.sel();
        assert_eq!((sel.ranges().len(), sel.primary_index()), (2, 1));
    }

    #[test]
    fn init_sets_options_between_toml_and_set() {
        let mut f = fx(80, 24);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[options]\ntab_width = 2\nscrolloff = 1\n",
        )
        .unwrap();
        init(
            &mut f,
            "assert(neo.o.tab_width == 2)\nneo.o.tab_width = 3\nneo.o.indent_width = '6'",
        );
        let o = f.win().options.clone();
        assert_eq!((o.tab_width, o.indent_width, o.scrolloff), (3, 6, 1));
        f.do_(SetOption {
            name: "tab_width".into(),
            value: "8".into(),
        });
        assert_eq!(f.win().options.tab_width, 8);
        lua(&mut f, "neo.o.tab_width = nil").unwrap();
        assert_eq!(f.win().options.tab_width, 8);
        f.s.window_mut(f.w).unwrap().layers.set = Default::default();
        lua(&mut f, "neo.o.tab_width = 5; neo.o.tab_width = nil").unwrap();
        assert_eq!(f.win().options.tab_width, 2, "nil clears back to toml");
    }

    #[test]
    fn lua_bool_options_round_trip() {
        let mut f = fx(80, 24);
        init(
            &mut f,
            "assert(neo.o.auto_close_terminal == true)\nneo.o.auto_close_terminal = false",
        );
        assert!(!f.win().options.auto_close_terminal);
        lua(&mut f, "assert(neo.o.auto_close_terminal == false)").unwrap();
        lua(&mut f, "neo.o.auto_close_terminal = nil").unwrap();
        assert!(f.win().options.auto_close_terminal);
        lua(&mut f, "assert(neo.o.auto_close_terminal == true)").unwrap();
    }

    #[test]
    fn function_binding_runs_with_count() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        init(
            &mut f,
            r#"neo.keys.normal["ctrl-t"] = function(n)
                 neo.notify(neo.mode() .. " " .. n .. " " .. neo.text():sub(1, 3))
               end"#,
        );
        f.s.handle_key(f.w, Key::char('3'));
        f.s.handle_key(f.w, Key::ctrl('t'));
        assert_eq!(msg(&f), Some(("normal 3 abc".to_string(), false)));
    }

    #[test]
    fn names_commands_and_unbind() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        init(
            &mut f,
            r#"neo.keys.normal["ctrl-s"] = ":w"
               neo.keys.insert["ctrl-c"] = "exit_insert"
               neo.keys.normal["i"] = nil
               neo.keys.normal["a"] = false"#,
        );
        f.s.handle_key(f.w, Key::char('i'));
        f.s.handle_key(f.w, Key::char('a'));
        assert_eq!(f.win().mode, Mode::Normal, "i and a unbound");
        f.do_(EnterInsert(crate::core::action::InsertPos::Before));
        f.do_(InsertChar('X'));
        f.s.handle_key(f.w, Key::ctrl('c'));
        assert_eq!(f.win().mode, Mode::Normal);
        f.s.handle_key(f.w, Key::ctrl('s'));
        let file = f._tmp.path().join("f.txt");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "Xabc\n");
    }

    #[test]
    fn bad_init_keeps_previous_layer() {
        let mut f = fx(80, 24);
        let dir = init(&mut f, "neo.o.tab_width = 3");
        std::fs::write(dir.join("init.lua"), "neo.o.tab_width = 7\nerror('boom')").unwrap();
        f.do_(ReloadConfig);
        assert_eq!(msg(&f), Some(("init.lua: line 2: boom".to_string(), true)));
        assert_eq!(f.win().options.tab_width, 3);
        std::fs::write(dir.join("init.lua"), "neo.o.tab_width = 4").unwrap();
        f.do_(ReloadConfig);
        assert_eq!(msg(&f), Some(("config reloaded".to_string(), false)));
        assert_eq!(f.win().options.tab_width, 4);
    }

    #[test]
    fn init_errors_show_on_attach() {
        let mut f = fx(80, 24);
        init(&mut f, "neo.cmd('w')");
        let root = f._tmp.path().join("proj");
        let w2 =
            f.s.attach(&root, &crate::core::session::SpaceRequest::New, 80, 24);
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert_eq!(m.text, "init.lua: no window while init.lua runs");
    }

    #[test]
    fn custom_actions_run_from_keys_commands_and_lua() {
        let mut f = fx(80, 24);
        f.open_text("a\nb\n");
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        // `config.toml` is parsed before `init.lua` defines the action.
        let toml = "[keys.normal]\n\"m y\" = { action = \"bump\", desc = \"Bump n\" }\n";
        std::fs::write(dir.join("config.toml"), toml).unwrap();
        init(
            &mut f,
            "n = 0\n\
             neo.api.add_action('bump', function(c) n = n + c; neo.notify('n ' .. n) end, { desc = 'Add the count to n' })\n\
             neo.keys.normal['m z'] = 'bump'",
        );
        let n_is = |f: &mut Fx, want: u32| lua(f, &format!("assert(n == {want}, n)")).unwrap();
        press_keys(&mut f, "m y");
        n_is(&mut f, 1);
        press_keys(&mut f, "3 m z");
        n_is(&mut f, 4);
        lua(&mut f, "neo.action('bump'); neo.cmd(':bump')").unwrap();
        n_is(&mut f, 6);
        assert_eq!(msg(&f), Some(("n 6".to_string(), false)));
        press_keys(&mut f, ": b u m p enter");
        n_is(&mut f, 7);
        // Built-in action names run from `:` too.
        press_keys(&mut f, ": m o v e _ l i n e _ d o w n enter");
        assert_eq!(f.sel().primary().cursor(), 2);
        let labels = f.s.keymaps.mode(Mode::Normal);
        let k = crate::core::keyparse::parse_keys("m y").unwrap();
        assert_eq!(labels.label_at(&k), Some("Bump n"));
        lua(
            &mut f,
            "for _, a in ipairs(neo.actions()) do if a.name == 'bump' then \
               assert(a.desc == 'Add the count to n', a.desc); assert(#a.keys == 4, #a.keys); found = true end end \
             assert(found)",
        )
        .unwrap();
        // (`m y` and `m z`, each in normal and extend.) Rebuilt when
        // `init.lua` runs again.
        f.do_(ReloadConfig);
        assert_eq!(msg(&f), Some(("config reloaded".to_string(), false)));
        press_keys(&mut f, "m y");
        n_is(&mut f, 1);
    }

    #[test]
    fn custom_action_errors() {
        let mut f = fx(80, 24);
        let e = |f: &mut Fx, code: &str| lua(f, code).unwrap_err();
        assert_eq!(
            e(&mut f, "neo.api.add_action('undo', function() end)"),
            "lua: add_action: undo is a built-in action or command"
        );
        assert_eq!(
            e(&mut f, "neo.api.add_action('w', function() end)"),
            "lua: add_action: w is a built-in action or command"
        );
        assert!(e(&mut f, "neo.api.add_action('My Act', function() end)").contains("invalid name"));
        // A `config.toml` key naming an action nobody added.
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[keys.normal]\n\"m y\" = \"nope\"\n",
        )
        .unwrap();
        init(&mut f, "");
        f.do_(ReloadConfig);
        let want = "config: keys.normal.\"m y\": unknown action: nope";
        assert_eq!(msg(&f), Some((want.to_string(), true)));
    }

    #[test]
    fn key_rules_apply() {
        let mut f = fx(80, 24);
        let e = |f: &mut Fx, code: &str| lua(f, code).unwrap_err();
        assert_eq!(
            e(&mut f, "neo.keys.insert['j k'] = 'exit_insert'"),
            "lua: keys.insert[\"j k\"]: insert mode bindings must be a single key"
        );
        assert_eq!(
            e(&mut f, "neo.keys.normal['1'] = function() end"),
            "lua: keys.normal[\"1\"]: digits 1-9 are counts in normal mode"
        );
        assert_eq!(
            e(&mut f, "neo.keys.insert['ctrl-f'] = 'find_to_forward'"),
            "lua: keys.insert[\"ctrl-f\"]: find_to_forward can't be bound in insert mode"
        );
        assert_eq!(
            e(&mut f, "neo.keys.normal.x = 1"),
            "lua: keys.normal[\"x\"]: expected an action name, a function or nil"
        );
        assert_eq!(e(&mut f, "neo.o.bogus = 1"), "lua: unknown option: bogus");
        assert_eq!(
            e(&mut f, "neo.o.tab_width = 0"),
            "lua: tab_width must be 1-16"
        );
    }

    #[test]
    fn eval_errors_and_reentry() {
        let mut f = fx(80, 24);
        assert_eq!(lua(&mut f, "error('x')").unwrap_err(), "lua: line 1: x");
        assert!(lua(&mut f, "(").unwrap_err().starts_with("lua: line 1: "));
        assert_eq!(
            lua(&mut f, "neo.cmd('lua print(1)')").unwrap_err(),
            "lua: lua: can't run lua from lua"
        );
        assert_eq!(
            lua(&mut f, "neo.action('find_to_forward')").unwrap_err(),
            "lua: find_to_forward needs a key to act on"
        );
        // A callback kept past its call fails instead of touching the session.
        lua(&mut f, "kept = neo.notify").unwrap();
        assert!(lua(&mut f, "local f = kept; neo = nil; f('x')").is_err());
    }

    #[test]
    fn eval_runs_actions_and_require() {
        let mut f = fx(80, 24);
        f.open_text("a\nb\n");
        let dir = init(&mut f, "");
        std::fs::create_dir_all(dir.join("lua")).unwrap();
        std::fs::write(dir.join("lua/m.lua"), "return { n = 42 }").unwrap();
        lua(&mut f, "neo.action('move_line_down'); neo.cmd(':vsplit')").unwrap();
        assert_eq!(f.sel().primary().from(), 2);
        assert_eq!(f.win().layout.panes().len(), 2);
        lua(&mut f, "neo.notify(tostring(require('m').n), true)").unwrap();
        assert_eq!(msg(&f), Some(("42".to_string(), true)));
        assert!(lua(&mut f, "assert(neo.path():match('f.txt$'))").is_ok());
    }

    #[test]
    fn eval_without_init_creates_state() {
        let mut f = fx(80, 24);
        lua(&mut f, "neo.notify('hi')").unwrap();
        assert_eq!(msg(&f), Some(("hi".to_string(), false)));
        assert_eq!(
            crate::core::typed::parse("lua x = 1").unwrap(),
            vec![EvalLua("x = 1".to_string())]
        );
        assert!(crate::core::typed::parse("lua").is_err());
    }

    #[test]
    fn set_hl_from_init_overrides_config() {
        use crate::render::style::Color;
        let mut f = fx(80, 24);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[highlight.Selection]\nbg = \"red\"\n",
        )
        .unwrap();
        init(&mut f, "neo.api.set_hl(0, 'Selection', {bg='#000001'})");
        assert_eq!(f.s.highlights.ui("Selection").bg, Color::Rgb(0, 0, 1));
        std::fs::write(dir.join("init.lua"), "").unwrap();
        f.do_(ReloadConfig);
        assert_eq!(f.s.highlights.ui("Selection").bg, Color::Indexed(1));
    }

    #[test]
    fn namespaces_are_stable_and_per_pane() {
        let mut f = fx(80, 24);
        f.open_text("a\n");
        lua(&mut f, "neo.cmd(':vsplit')").unwrap();
        init(&mut f, "neo.api.create_namespace('early')");
        lua(
            &mut f,
            "assert(neo.api.create_namespace('dim') == neo.api.create_namespace('dim'))",
        )
        .unwrap();
        lua(
            &mut f,
            "neo.api.pane_set_hl_ns(neo.api.create_namespace('dim'))",
        )
        .unwrap();
        let ns = |f: &Fx| -> Vec<u32> {
            let panes = f.win().layout.panes();
            panes.iter().map(|p| f.s.pane(*p).unwrap().hl_ns).collect()
        };
        let before = ns(&f);
        assert_eq!(before.iter().filter(|n| **n == 2).count(), 1, "{before:?}");
        f.do_(ReloadConfig);
        lua(&mut f, "assert(neo.api.create_namespace('dim') == 2)").unwrap();
        assert_eq!(ns(&f), before);
        assert_eq!(
            lua(&mut f, "neo.api.pane_set_hl_ns(9)").unwrap_err(),
            "lua: unknown namespace 9"
        );
    }

    #[test]
    fn filetype_add_merges_and_validates() {
        let mut f = fx(80, 24);
        init(
            &mut f,
            "neo.api.filetype_add({extension={xsh='a'}, filename={Foo='b'}})\n\
             neo.api.filetype_add({extension={xsh='c'}})",
        );
        assert_eq!(f.s.lua_layer.filetype.extension["xsh"], "c");
        assert_eq!(f.s.lua_layer.filetype.filename["Foo"], "b");
        lua(&mut f, "neo.api.filetype_add({extension={zz='zed'}})").unwrap();
        assert_eq!(f.s.lua_layer.filetype.extension["zz"], "zed");
        assert_eq!(f.s.lua_layer.filetype.extension["xsh"], "c");
        let e = lua(&mut f, "neo.api.filetype_add({extension={bad='a/b'}})").unwrap_err();
        assert!(e.contains("invalid language name \"a/b\""), "{e}");
        assert!(!f.s.lua_layer.filetype.extension.contains_key("bad"));
    }

    #[test]
    fn add_grammar_overrides_toml_and_validates() {
        let mut f = fx(80, 24);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[grammar.xonsh]\nurl = \"toml-url\"\n[grammar.other]\nurl = \"o\"\n",
        )
        .unwrap();
        init(
            &mut f,
            "neo.api.add_grammar('xonsh', {url='lua-url', requires={'python'}, generate=true})",
        );
        let g = f.s.grammar_specs();
        assert_eq!(g["xonsh"].url, "lua-url");
        assert_eq!(g["xonsh"].requires, ["python"]);
        assert!(g["xonsh"].generate);
        assert_eq!(g["other"].url, "o");
        assert!(f.s.auto_install());
        let e = lua(&mut f, "neo.api.add_grammar('x', {url='u', bogus=1})").unwrap_err();
        assert!(e.contains("bogus"), "{e}");
        let e = lua(&mut f, "neo.api.add_grammar('a/b', {url='u'})").unwrap_err();
        assert!(e.contains("invalid language name"), "{e}");
        let e = lua(
            &mut f,
            "neo.api.add_grammar('x', {url='u', requires={'../y'}})",
        )
        .unwrap_err();
        assert!(e.contains("invalid language name"), "{e}");
        let e = lua(&mut f, "neo.api.add_grammar('x', {})").unwrap_err();
        assert!(e.contains("url"), "{e}");
        assert!(!f.s.grammar_specs().contains_key("x"));
    }

    #[test]
    fn set_auto_install_false() {
        let mut f = fx(80, 24);
        assert!(f.s.auto_install());
        lua(&mut f, "neo.api.set_auto_install(false)").unwrap();
        assert!(!f.s.auto_install());
    }

    #[test]
    fn lsp_config_merges_over_toml() {
        let mut f = fx(80, 24);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[lsp.rust-analyzer]\ncommand = [\"ra\"]\nsettings = { a = 1 }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("init.lua"),
            "neo.api.lsp_config('rust-analyzer', { settings = { b = { 'x' } } })\n\
             neo.api.lsp_config('rust-analyzer', { format_on_save = true })",
        )
        .unwrap();
        f.s.load_config(dir);
        let ra = &f.s.lsp_servers()["rust-analyzer"];
        assert_eq!(ra.command, ["ra"]);
        assert!(ra.format_on_save);
        assert_eq!(ra.settings, serde_json::json!({"a": 1, "b": ["x"]}));
        let e = lua(&mut f, "neo.api.lsp_config('x', { bogus = 1 })").unwrap_err();
        assert!(e.contains("lsp_config: x: unknown field `bogus`"), "{e}");
        let e = lua(&mut f, "neo.api.lsp_config('a b', {})").unwrap_err();
        assert!(e.contains("invalid server name"), "{e}");
    }

    #[test]
    fn set_theme_unknown_errors() {
        let mut f = fx(80, 24);
        assert_eq!(
            lua(&mut f, "neo.api.set_theme('Nope')").unwrap_err(),
            "lua: theme \"Nope\" not found"
        );
    }

    #[test]
    fn set_hl_bad_attr_errors() {
        let mut f = fx(80, 24);
        let e = lua(&mut f, "neo.api.set_hl(0, 'X', {fg='pink'})").unwrap_err();
        assert!(e.contains("pink"), "{e}");
        let e = lua(&mut f, "neo.api.set_hl(0, 'X', {wat=1})").unwrap_err();
        assert!(e.contains("unknown key wat"), "{e}");
        let e = lua(&mut f, "neo.api.set_hl(0, 'X', {bold={}})").unwrap_err();
        assert!(e.contains("bold"), "{e}");
        let e = lua(&mut f, "neo.api.set_hl(0, 'X', {link='X'})").unwrap_err();
        assert!(e.contains("cycle"), "{e}");
        // The rejected group is rolled back, so later calls still work.
        lua(&mut f, "neo.api.set_hl(0, 'Y', {bold=true})").unwrap();
    }

    #[test]
    fn init_cycle_rejects_init_keeps_previous_layer() {
        use crate::render::style::Color;
        let mut f = fx(80, 24);
        let dir = init(&mut f, "neo.api.set_hl(0, 'Selection', {bg='#000001'})");
        std::fs::write(
            dir.join("init.lua"),
            "neo.api.set_hl(0, 'A', {link='B'})\nneo.api.set_hl(0, 'B', {link='A'})",
        )
        .unwrap();
        f.do_(ReloadConfig);
        let (text, error) = msg(&f).unwrap();
        assert!(
            error && text.starts_with("init.lua: ") && text.contains("cycle"),
            "{text}"
        );
        assert_eq!(f.s.highlights.ui("Selection").bg, Color::Rgb(0, 0, 1));
        lua(&mut f, "neo.o.tab_width = 3").unwrap();
        assert_eq!(f.win().options.tab_width, 3);
    }

    #[test]
    fn config_cycle_labeled_config_with_lua_highlights_present() {
        let mut f = fx(80, 24);
        let dir = init(&mut f, "neo.api.set_hl(0, 'Selection', {bold=true})");
        std::fs::write(
            dir.join("config.toml"),
            "[highlight.A]\nlink = \"B\"\n[highlight.B]\nlink = \"A\"\n",
        )
        .unwrap();
        f.do_(ReloadConfig);
        let (text, error) = msg(&f).unwrap();
        assert!(
            error && text.starts_with("config: ") && text.contains("cycle"),
            "{text}"
        );
        assert!(!text.contains("init.lua"), "{text}");
        assert!(f.s.highlights.ui("Selection").bold);
    }

    #[test]
    fn failing_rebuild_changes_no_options_or_keys() {
        // The theme in use is deleted, so every rebuild fails; a runtime
        // setter must then change nothing, not half its change.
        let mut f = fx(80, 24);
        let themes = f._tmp.path().join("cfg").join("themes");
        std::fs::create_dir_all(&themes).unwrap();
        std::fs::write(themes.join("t.toml"), "name = \"t\"\n").unwrap();
        init(&mut f, "neo.api.set_theme('t')");
        assert!(msg(&f).is_none_or(|(_, e)| !e), "{:?}", msg(&f));
        std::fs::remove_file(themes.join("t.toml")).unwrap();
        let before = f.win().options.tab_width;
        let e = lua(&mut f, "neo.o.tab_width = 7").unwrap_err();
        assert!(e.contains("not found"), "{e}");
        assert_eq!(f.win().options.tab_width, before);
        assert!(lua(&mut f, "neo.keys.normal['i'] = false").is_err());
        f.s.handle_key(f.w, Key::char('i'));
        assert_eq!(f.win().mode, Mode::Insert, "i still bound");
        // Restoring the theme shows the rejected option never stayed.
        std::fs::write(themes.join("t.toml"), "name = \"t\"\n").unwrap();
        lua(&mut f, "neo.api.set_theme('t')").unwrap();
        assert_eq!(f.win().options.tab_width, before);
    }

    #[test]
    fn set_hl_empty_table_clears_group() {
        use crate::render::style::Color;
        let mut f = fx(80, 24);
        lua(&mut f, "neo.api.set_hl(0, 'Selection', {bg='#000001'})").unwrap();
        assert_eq!(f.s.highlights.ui("Selection").bg, Color::Rgb(0, 0, 1));
        lua(&mut f, "neo.api.set_hl(0, 'Selection', {})").unwrap();
        assert_ne!(f.s.highlights.ui("Selection").bg, Color::Rgb(0, 0, 1));
    }

    #[test]
    fn pane_set_hl_ns_in_init_has_no_window() {
        let mut f = fx(80, 24);
        init(&mut f, "neo.api.pane_set_hl_ns(5)");
        let root = f._tmp.path().join("proj");
        let w2 =
            f.s.attach(&root, &crate::core::session::SpaceRequest::New, 80, 24);
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert_eq!(m.text, "init.lua: no window while init.lua runs");
    }

    #[test]
    fn custom_predicate_from_lua() {
        use crate::syntax::predicates::tests::{caps, neotest, src};
        use crate::syntax::predicates::{compile_with, was_logged};
        let Some(rt) = crate::test_support::fixture_runtime() else {
            return;
        };
        let mut f = fx(80, 24);
        init(
            &mut f,
            r#"neo.api.add_predicate("is-x?", function(ctx, args)
                 return ctx.path ~= nil and ctx.path:match("x$") ~= nil
               end)
               neo.api.add_predicate("calls-neo?", function(ctx, args)
                 neo.notify("hi")
                 return true
               end)
               neo.api.add_predicate("ctx?", function(ctx, args)
                 local r = ctx.range("w")
                 return ctx.text("@w") == args[1] and ctx.kind("w") == "word"
                   and args[2] == "@w" and ctx.text("nope") == nil
                   and r[1] == 0 and r[2] == 2 and r[3] == 0 and r[4] == 4
               end)"#,
        );
        assert_eq!(msg(&f), None);
        let user = f.s.lua.clone().unwrap();
        let names = super::predicate_names(&user);
        assert!(
            names.contains("is-x?") && names.contains("ctx?"),
            "{names:?}"
        );
        let lang = neotest(&rt);
        let query = |text: &str| {
            let (q, w) = compile_with(&lang, &src(text), "t", &|n| names.contains(n)).unwrap();
            assert!(w.is_empty(), "{w:?}");
            q
        };
        let q = query("((word) @w (#is-x?))");
        let x = std::path::Path::new("/a/x");
        let y = std::path::Path::new("/a/y");
        assert_eq!(caps(&lang, &q, "ab", Some(x), Some(&user)).len(), 1);
        assert!(caps(&lang, &q, "ab", Some(y), Some(&user)).is_empty());
        assert!(caps(&lang, &q, "ab", None, Some(&user)).is_empty());
        // Without the user's Lua state the predicate never matches.
        assert!(caps(&lang, &q, "ab", Some(x), None).is_empty());

        let q = query(r#"((word) @w (#ctx? "ab" @w))"#);
        let c = caps(&lang, &q, "x ab", None, Some(&user));
        assert_eq!(c, vec![("w".to_string(), "ab".to_string())]);

        let q = query("((word) @w (#calls-neo?))");
        assert!(caps(&lang, &q, "a b", None, Some(&user)).is_empty());
        assert!(was_logged("calls-neo?"));
        // `:reload-config` clears the queries, and with them the log record,
        // so a redefined predicate that fails is logged again.
        crate::syntax::queries::Queries::default().clear();
        assert!(!was_logged("calls-neo?"));

        // Runtime additions, and validation.
        lua(
            &mut f,
            "neo.api.add_predicate('late?', function() return true end)",
        )
        .unwrap();
        assert!(super::predicate_names(&user).contains("late?"));
        for bad in [
            "neo.api.add_predicate('eq?', function() end)",
            "neo.api.add_predicate('noq', function() end)",
            "neo.api.add_predicate('#x?', function() end)",
            "neo.api.add_predicate('x?', 1)",
        ] {
            assert!(lua(&mut f, bad).is_err(), "{bad}");
        }
        // A failed init.lua keeps the previous state and its predicates.
        init(
            &mut f,
            "neo.api.add_predicate('other?', function() end)\nerror('x')",
        );
        let names = super::predicate_names(f.s.lua.as_ref().unwrap());
        assert!(names.contains("is-x?") && !names.contains("other?"));
    }

    #[test]
    fn add_directive_validation() {
        let mut f = fx(80, 24);
        f.open_text("a\n");
        init(&mut f, "");
        lua(
            &mut f,
            "neo.api.add_directive('my-lang!', function(ctx, args) return {} end)",
        )
        .unwrap();
        for bad in [
            "neo.api.add_directive('set-tera-host-lang!', function() end)",
            "neo.api.add_directive('offset!', function() end)",
            "neo.api.add_directive('nope?', function() end)",
            "neo.api.add_directive('#x!', function() end)",
            "neo.api.add_directive('x!', 1)",
        ] {
            assert!(lua(&mut f, bad).is_err(), "{bad}");
        }
    }

    /// A system runtime under the fixture's temp dir with the given files.
    fn runtime(f: &mut Fx, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = f._tmp.path().join("sys");
        for (name, text) in files {
            let p = dir.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        f.s.set_system_runtime(dir.clone());
        dir
    }

    fn panes(f: &Fx) -> usize {
        f.s.window(f.w).unwrap().layout.panes().len()
    }

    #[test]
    fn plugins_run_before_init_lua() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        runtime(
            &mut f,
            &[("plugin/a.lua", "neo.keys.normal['Z'] = ':vsplit'")],
        );
        init(&mut f, "neo.keys.normal['Z'] = nil");
        f.s.handle_key(f.w, Key::char('Z'));
        assert_eq!(panes(&f), 1);
    }

    #[test]
    fn plugins_run_in_sorted_order() {
        let mut f = fx(80, 24);
        runtime(
            &mut f,
            &[
                ("plugin/b.lua", "neo.o.tab_width = 4"),
                ("plugin/a.lua", "neo.o.tab_width = 2"),
            ],
        );
        init(&mut f, "");
        assert_eq!(f.win().options.tab_width, 4);
    }

    #[test]
    fn runtime_lua_dir_on_package_path() {
        let mut f = fx(80, 24);
        runtime(
            &mut f,
            &[
                ("lua/sysmod.lua", "return {v=1}"),
                ("lua/shadow.lua", "return {v='sys'}"),
            ],
        );
        let cfg = f._tmp.path().join("cfg/lua");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("shadow.lua"), "return {v='user'}").unwrap();
        init(
            &mut f,
            "assert(require('sysmod').v == 1)\nassert(require('shadow').v == 'user')",
        );
        assert!(f.s.window(f.w).unwrap().message.is_none(), "{:?}", msg(&f));
    }

    #[test]
    fn broken_plugin_file_keeps_init() {
        let mut f = fx(80, 24);
        let sys = runtime(
            &mut f,
            &[("plugin/a.lua", "neo.o.tab_width = 3; error('boom')")],
        );
        init(&mut f, "neo.o.indent_width = 6");
        let errors = f.s.runtime_errors.clone();
        assert_eq!(errors.len(), 1);
        let want = format!("runtime: {}/plugin/a.lua: ", sys.display());
        assert!(errors[0].starts_with(&want), "{}", errors[0]);
        assert!(errors[0].contains("boom"), "{}", errors[0]);
        let o = f.win().options.clone();
        assert_eq!(o.indent_width, 6);
        assert_ne!(o.tab_width, 3);
        let w2 = f.s.attach(
            &f._tmp.path().join("proj"),
            &crate::core::session::SpaceRequest::New,
            80,
            24,
        );
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert_eq!(m.text, errors[0]);
    }

    #[test]
    fn missing_runtime_warns_once() {
        let mut f = fx(80, 24);
        f.s.note_missing_runtime();
        init(&mut f, "");
        let want = "runtime: no runtime directory found (set NEO_RUNTIME)";
        let w2 = f.s.attach(
            &f._tmp.path().join("proj"),
            &crate::core::session::SpaceRequest::New,
            80,
            24,
        );
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert_eq!(m.text, want);
        f.do_(ReloadConfig);
        assert_eq!(msg(&f), Some((want.to_string(), true)));
    }

    #[test]
    fn plugins_load_without_init_lua() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        runtime(
            &mut f,
            &[("plugin/a.lua", "neo.keys.normal['Z'] = ':vsplit'")],
        );
        f.s.load_config(f._tmp.path().join("cfg"));
        f.s.handle_key(f.w, Key::char('Z'));
        assert_eq!(panes(&f), 2);
    }

    const GETKEY: &str =
        "neo.keys.normal[\"m x\"] = function(c) neo.getkey(function(k) neo.notify(k .. c) end) end";

    fn press(f: &mut Fx, keys: &[Key]) {
        for k in keys {
            f.s.handle_key(f.w, *k);
        }
    }

    fn mx(f: &mut Fx) {
        press(f, &[Key::char('m'), Key::char('x')]);
    }

    fn text_of(f: &Fx) -> Option<String> {
        msg(f).map(|m| m.0)
    }

    #[test]
    fn getkey_receives_next_key() {
        let mut f = fx(80, 24);
        f.open_text("a\nb\nc\n");
        init(&mut f, GETKEY);
        press(&mut f, &[Key::char('3')]);
        mx(&mut f);
        press(&mut f, &[Key::char('_')]);
        assert_eq!(text_of(&f).as_deref(), Some("_3"));
        press(&mut f, &[Key::char('j')]);
        assert_eq!(f.sel().primary(), Range::new(2, 3));
    }

    #[test]
    fn getkey_esc_and_ctrl_keys() {
        let mut f = fx(80, 24);
        f.open_text("a\nb\n");
        init(&mut f, GETKEY);
        press(&mut f, &[Key::char('m'), Key::char('x')]);
        press(
            &mut f,
            &[crate::core::keyparse::parse_keys("esc").unwrap()[0]],
        );
        assert_eq!(text_of(&f).as_deref(), Some("esc1"));
        mx(&mut f);
        press(&mut f, &[Key::ctrl('x')]);
        assert_eq!(text_of(&f).as_deref(), Some("ctrl-x1"));
    }

    #[test]
    fn getkey_chain() {
        let mut f = fx(80, 24);
        f.open_text("a\n");
        init(
            &mut f,
            "neo.keys.normal[\"m x\"] = function() neo.getkey(function(a) neo.getkey(function(b) neo.notify(a .. b) end) end) end",
        );
        mx(&mut f);
        press(&mut f, &[Key::char('a'), Key::char('b')]);
        assert_eq!(text_of(&f).as_deref(), Some("ab"));
    }

    #[test]
    fn getkey_survives_reload() {
        let mut f = fx(80, 24);
        f.open_text("a\nb\nc\n");
        init(&mut f, GETKEY);
        mx(&mut f);
        f.s.reload_config(f.w);
        press(&mut f, &[Key::char('_')]);
        assert_eq!(text_of(&f), None);
        press(&mut f, &[Key::char('j')]);
        assert_eq!(f.sel().primary(), Range::new(2, 3));
    }

    #[test]
    fn pending_ids_not_reused_after_reload() {
        let mut f = fx(80, 24);
        f.open_text("a\n");
        init(
            &mut f,
            "neo.keys.normal[\"m x\"] = function() neo.prompt(\"old: \", function() end) end",
        );
        // `f.w`'s prompt belongs to the old state.
        mx(&mut f);
        f.s.reload_config(f.w);
        let w2 = f.s.attach(
            &f._tmp.path().join("proj"),
            &crate::core::session::SpaceRequest::New,
            80,
            24,
        );
        f.s.apply(
            w2,
            EvalLua("neo.prompt('new: ', function() neo.notify('new state') end)".to_string()),
        )
        .unwrap();
        press(
            &mut f,
            &[crate::core::keyparse::parse_keys("enter").unwrap()[0]],
        );
        assert_eq!(text_of(&f), None);
    }

    #[test]
    fn prompt_submits_text() {
        let mut f = fx(80, 24);
        f.open_text("a\n");
        init(
            &mut f,
            "neo.keys.normal[\"m x\"] = function() neo.prompt(\"Left: \", function(t) neo.notify(t) end) end",
        );
        mx(&mut f);
        press(&mut f, &[Key::char('(')]);
        press(
            &mut f,
            &[crate::core::keyparse::parse_keys("enter").unwrap()[0]],
        );
        assert_eq!(text_of(&f).as_deref(), Some("("));
        mx(&mut f);
        press(&mut f, &[Key::char('(')]);
        press(
            &mut f,
            &[crate::core::keyparse::parse_keys("esc").unwrap()[0]],
        );
        assert_eq!(text_of(&f), None);
    }

    #[test]
    fn options_lists_all_with_types_ranges_and_window_values() {
        let mut f = fx(80, 24);
        f.open_text("a\n");
        init(&mut f, "");
        f.do_(SetOption {
            name: "tab_width".into(),
            value: "2".into(),
        });
        f.do_(SetOption {
            name: "cursorline".into(),
            value: "true".into(),
        });
        lua(
            &mut f,
            r#"
            local opts = neo.options()
            assert(#opts == 50)
            local by = {}
            for _, o in ipairs(opts) do
                by[o.name] = o
                assert(type(o.description) == "string" and #o.description > 0)
            end
            assert(by.image_preview and by.image_preview.type == "bool" and by.image_preview.value == true)
            assert(by.tab_width.type == "int")
            assert(by.tab_width.value == 2 and by.tab_width.default == 4)
            assert(by.tab_width.min == 1 and by.tab_width.max == 16)
            assert(by.cursorline.type == "bool")
            assert(by.cursorline.value == true and by.cursorline.default == false)
            assert(by.clipboard.type == "string" and by.clipboard.value == "none")
            "#,
        )
        .unwrap();
    }

    fn scroll_fx(f: &mut Fx, setup: &str) {
        let runtime = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("runtime");
        f.s.set_system_runtime(runtime);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.lua"), setup).unwrap();
        f.s.load_config(dir);
        f.open_lines(100);
    }

    fn press_keys(f: &mut Fx, keys: &str) {
        press(f, &crate::core::keyparse::parse_keys(keys).unwrap());
    }

    fn cursor_line(f: &Fx) -> usize {
        let text = &f.s.buffer(f.buffer_of(f.focus())).unwrap().text;
        text.char_to_line(f.sel().primary().cursor())
    }

    fn fire_due_timers(f: &mut Fx) {
        for t in f.s.timers.iter_mut() {
            t.at = std::time::Instant::now() - std::time::Duration::from_millis(1);
        }
        crate::lua::fire_timers(&mut f.s);
    }

    /// Fires timers until none is left; the scrolls seen on the way.
    /// Frames are timed, so this waits a few ms between them.
    fn run_animation(f: &mut Fx) -> Vec<usize> {
        let mut seen = vec![f.scroll()];
        for _ in 0..500 {
            if f.s.timers.is_empty() {
                return seen;
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
            fire_due_timers(f);
            seen.push(f.scroll());
        }
        panic!("animation never ended");
    }

    #[test]
    fn smooth_scroll_replays_the_scroll_over_time() {
        let mut f = fx(80, 24);
        scroll_fx(&mut f, "require('neo.scroll').setup()");
        let t0 = std::time::Instant::now();
        press_keys(&mut f, "g e");
        // Rewound to the scroll before; the cursor is already at the end.
        assert_eq!(f.scroll(), 0);
        assert_eq!(cursor_line(&f), 99);
        let seen = run_animation(&mut f);
        let took = t0.elapsed();
        let target = *seen.last().unwrap();
        assert!(target > 50, "{seen:?}");
        assert!(seen.windows(2).all(|w| w[0] <= w[1]), "monotonic: {seen:?}");
        assert!(seen.len() > 3, "several frames: {seen:?}");
        // Timed: done in about `total` (200 ms), however many frames ran.
        assert!(took < std::time::Duration::from_millis(600), "{took:?}");
        // The cursor never moved.
        assert_eq!(cursor_line(&f), 99);
        // Back to the top: same thing upward (a quick repeat is shorter).
        press_keys(&mut f, "g g");
        assert_eq!(f.scroll(), target);
        run_animation(&mut f);
        assert_eq!((f.scroll(), cursor_line(&f)), (0, 0));
        // One-line scrolls (`j` at the bottom edge) stay instant.
        while f.scroll() == 0 {
            press_keys(&mut f, "j");
        }
        assert_eq!(f.scroll(), 1);
        assert!(f.s.timers.is_empty());
    }

    #[test]
    fn smooth_scroll_yields_to_a_key_mid_animation() {
        let mut f = fx(80, 24);
        scroll_fx(&mut f, "require('neo.scroll').setup()");
        press_keys(&mut f, "g e");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fire_due_timers(&mut f);
        let mid = f.scroll();
        assert!(mid < 50, "mid-way: {mid}");
        // `k` acts on the cursor at the end; its scrolloff snap animates
        // from the scroll shown.
        press_keys(&mut f, "k");
        assert_eq!(f.scroll(), mid, "rewound to what was shown");
        let seen = run_animation(&mut f);
        assert_eq!(cursor_line(&f), 98, "{seen:?}");
        assert!(f.scroll() > 50 && f.scroll() <= 98, "{seen:?}");
    }

    #[test]
    fn buffer_options_precedence_and_filetype_override() {
        let mut f = fx(80, 24);
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "[options]\ntab_width = 8\n\
             [filetype.extension]\nkdl = \"kdl\"\n\
             [filetype.options.kdl]\ntab_width = 2\ncommentstring = \"// %s\"\nindent_guides = false\n",
        )
        .unwrap();
        f.s.load_config(dir);

        let kdl_path = f._tmp.path().join("test.kdl");
        std::fs::write(&kdl_path, "node {\n}\n").unwrap();
        f.s.apply(
            f.w,
            OpenFile {
                path: kdl_path,
                force: false,
            },
        )
        .unwrap();
        let buf_id = f.s.focused_buffer(f.w);

        // Precedence: [options] (8) < [filetype.options.kdl] (2)
        assert_eq!(f.win().options.tab_width, 8);
        assert_eq!(f.s.buffer_options(f.w, buf_id).tab_width, 2);
        assert_eq!(f.s.buffer_options(f.w, buf_id).commentstring, "// %s");
        assert!(!f.s.buffer_options(f.w, buf_id).indent_guides);

        // neo.bo overrides [filetype.options.kdl], and nil clears back.
        lua(
            &mut f,
            "assert(neo.bo.tab_width == 2)\n\
             assert(neo.bo.commentstring == '// %s')\n\
             assert(neo.bo.filetype == 'kdl')\n\
             neo.bo.tab_width = 6\n\
             assert(neo.buf.option(0, 'tab_width') == 6)",
        )
        .unwrap();
        assert_eq!(f.s.buffer_options(f.w, buf_id).tab_width, 6);

        // Window `:set` overrides buffer-local `neo.bo`.
        f.do_(crate::core::action::Action::SetOption {
            name: "tab_width".into(),
            value: "3".into(),
        });
        assert_eq!(f.s.buffer_options(f.w, buf_id).tab_width, 3);

        // Clearing `:set` layer returns to `neo.bo` (6); clearing `neo.bo` returns to filetype (2).
        f.s.window_mut(f.w)
            .unwrap()
            .layers
            .set
            .clear("tab_width")
            .unwrap();
        f.s.recompute_options(f.w);
        assert_eq!(f.s.buffer_options(f.w, buf_id).tab_width, 6);
        lua(&mut f, "neo.bo.tab_width = nil").unwrap();
        assert_eq!(f.s.buffer_options(f.w, buf_id).tab_width, 2);

        lua(
            &mut f,
            "assert(not neo.bo.ephemeral); neo.bo.ephemeral = true",
        )
        .unwrap();
        assert!(f.s.buffer(buf_id).unwrap().ephemeral);

        // `neo.bo.filetype` overrides detection and triggers re-detection on `update_syntax`.
        lua(
            &mut f,
            "neo.api.filetype_options('python', { commentstring = '# %s' })\n\
             neo.bo.filetype = 'python'\n\
             assert(neo.bo.commentstring == '# %s')",
        )
        .unwrap();
        f.s.update_syntax();
        assert_eq!(f.s.buffer_language(buf_id).as_deref(), Some("python"));
        assert_eq!(
            f.s.buffer(buf_id)
                .unwrap()
                .syntax
                .as_ref()
                .map(|s| s.lang.as_str()),
            Some("python")
        );
        // Clearing filetype override falls back to extension detection (`kdl`).
        lua(&mut f, "neo.bo.filetype = nil").unwrap();
        f.s.update_syntax();
        assert_eq!(f.s.buffer_language(buf_id).as_deref(), Some("kdl"));
    }

    #[test]
    fn autocmds_fire_in_order_unregister_and_isolate_errors() {
        let mut f = fx(80, 24);
        init(
            &mut f,
            r#"
            _G.events = {}
            local bad_id = neo.on("BufOpen", function() error("boom") end)
            neo.on("BufOpen", { pattern = "*.py", callback = function(ev)
                _G.events[#_G.events + 1] = "open:" .. (ev.path or "")
            end })
            local off_id = neo.on("BufOpen", function()
                _G.events[#_G.events + 1] = "should_not_run"
            end)
            assert(neo.off(off_id) == true)
            assert(neo.off(off_id) == false)
            neo.on("FileType", { pattern = "python", callback = function(ev)
                _G.events[#_G.events + 1] = "ft:" .. ev.filetype
            end })
            neo.on("BufWritePre", function(ev)
                _G.events[#_G.events + 1] = "pre"
                neo.buf.edit(ev.buf, {{ start_row = 0, start_col = 0, end_row = 0, end_col = 1, text = "Y" }})
            end)
            neo.on("BufWritePost", function()
                _G.events[#_G.events + 1] = "post"
            end)
            neo.on("ModeChanged", function(ev)
                _G.events[#_G.events + 1] = "mode:" .. ev.detail
            end)
            neo.on("TextChanged", { pattern = "*.py", callback = function(ev)
                _G.text_changed = (_G.text_changed or 0) + 1
                _G.text_changed_buf = ev.buf
            end })
            neo.on("TextChanged", { pattern = "*.rs", callback = function()
                _G.rs_text_changed = (_G.rs_text_changed or 0) + 1
            end })
            _G.bad_id = bad_id
            "#,
        );

        let p = f._tmp.path().join("hello.py");
        std::fs::write(&p, "x = 1\n").unwrap();
        f.s.apply(
            f.w,
            OpenFile {
                path: p.clone(),
                force: false,
            },
        )
        .unwrap();
        // Error in first handler reported cleanly without stopping later callbacks.
        let m = msg(&f).unwrap().0;
        assert!(
            m.starts_with("lua: autocmd BufOpen:") && m.contains("boom"),
            "{m}"
        );
        f.s.update_syntax();
        // Re-running update_syntax does not re-emit FileType.
        f.s.update_syntax();
        // Unmodified open does not emit TextChanged.
        f.s.fire_text_changed();
        lua(&mut f, "assert(_G.text_changed == nil)").unwrap();

        // BufWritePre edit lands on disk and triggers one TextChanged on reconcile.
        f.s.apply(f.w, Write { path: None }).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "Y = 1\n");
        f.s.fire_text_changed();
        f.s.fire_text_changed();
        // Non-file scratch buffers do not fire TextChanged.
        lua(
            &mut f,
            "local b = neo.buf.create{ lines = { 'hi' } }; neo.buf.set_lines(b, { 'bye' })",
        )
        .unwrap();
        f.s.fire_text_changed();
        lua(
            &mut f,
            "assert(_G.text_changed == 1 and _G.rs_text_changed == nil)",
        )
        .unwrap();

        // ModeChanged fires on mode transition.
        f.s.apply(f.w, EnterInsert(crate::core::action::InsertPos::Before))
            .unwrap();
        f.s.apply(f.w, ExitInsert).unwrap();

        lua(
            &mut f,
            &format!(
                "assert(neo.off(_G.bad_id) == true)\n\
                 assert(#_G.events == 6, 'got ' .. #_G.events)\n\
                 assert(_G.events[1] == 'open:{}')\n\
                 assert(_G.events[2] == 'ft:python')\n\
                 assert(_G.events[3] == 'pre')\n\
                 assert(_G.events[4] == 'post')\n\
                 assert(_G.events[5] == 'mode:normal:insert')\n\
                 assert(_G.events[6] == 'mode:insert:normal')",
                p.display()
            ),
        )
        .unwrap();
    }

    #[test]
    fn replace_selections_and_buf_edit_are_single_undo_steps() {
        let mut f = fx(80, 24);
        f.open_text("alpha beta\n");
        // Select "alpha" and "beta"
        let focus = f.win().focus;
        f.s.pane_mut(focus).unwrap().selection =
            crate::core::selection::Selection::new(vec![Range::new(0, 5), Range::new(6, 10)], 0);
        lua(&mut f, "neo.replace_selections({'ONE', 'TWO'})").unwrap();
        assert_eq!(f.text(), "ONE TWO\n");
        assert_eq!(f.sel().ranges(), &[Range::new(0, 3), Range::new(4, 7)]);

        f.do_(Undo);
        assert_eq!(f.text(), "alpha beta\n");

        lua(
            &mut f,
            "neo.buf.edit(0, {\n\
               { start_row = 0, start_col = 0, end_row = 0, end_col = 5, text = 'A' },\n\
               { start_row = 0, start_col = 6, end_row = 0, end_col = 10, text = 'B' },\n\
             })",
        )
        .unwrap();
        assert_eq!(f.text(), "A B\n");
        f.do_(Undo);
        assert_eq!(f.text(), "alpha beta\n");

        // Read-only buffer rejects both APIs.
        let ro_id = f.s.create_scratch(Some("ro".into()), true);
        f.s.buffer_mut(ro_id).unwrap().set_text_untracked("hi\n");
        assert!(
            lua(
                &mut f,
                &format!(
                    "neo.buf.edit({}, {{{{ start_row=0, start_col=0, end_row=0, end_col=1, text='x' }}}})",
                    ro_id.0
                ),
            )
            .unwrap_err()
            .contains("read-only")
        );
    }

    #[test]
    fn meta_stubs_parse_as_valid_lua() {
        let src = include_str!("../../runtime/lua/meta/neo.lua");
        let lua = mlua::Lua::new();
        lua.load(src)
            .set_name("meta/neo.lua")
            .into_function()
            .unwrap();
    }

    #[test]
    fn save_lua_helper_prompts_unnamed_and_saves_named() {
        let mut f = fx(80, 24);
        f.s.set_system_runtime(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/runtime"
        )));
        f.s.load_config(f._tmp.path().join("cfg"));
        lua(&mut f, "require('neo.save').save_or_prompt()").unwrap();
        assert!(f.win().prompt.is_some());
        for c in "from_lua.txt".chars() {
            press(&mut f, &[Key::char(c)]);
        }
        press(
            &mut f,
            &[crate::core::keyparse::parse_keys("enter").unwrap()[0]],
        );
        assert!(f._tmp.path().join("proj/from_lua.txt").exists());
    }

    #[test]
    fn async_coroutines_resume_across_job_timer_getkey_prompt_and_wrap() {
        let mut f = fx(80, 24);
        f.s.set_system_runtime(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/runtime"
        )));
        f.s.load_config(f._tmp.path().join("cfg"));
        f.open_text("hello\n");

        // Awaitable outside async.run errors cleanly.
        assert!(
            lua(&mut f, "require('neo.async').sleep(1)")
                .unwrap_err()
                .contains("async.run")
        );

        // Drive one coroutine across yield_now (defer_fn(0)), sleep, system (job), getkey, prompt,
        // and sync + async wrap (with double-resume ignored).
        lua(
            &mut f,
            r#"
            local async = require("neo.async")
            _G.trace = {}
            local sync_fn = async.wrap(function(a, b, cb)
                cb(a + b, "ok")
                cb(999, "ignored")
            end)
            local async_multi = async.wrap(function(x, cb)
                neo.defer_fn(1, function()
                    cb(x, nil, "end")
                    cb("dup", nil, "ignored")
                end)
            end)
            async.run(function(start)
                table.insert(_G.trace, "start:" .. start)
                local s1, s2 = sync_fn(2, 3)
                table.insert(_G.trace, "sync:" .. s1 .. ":" .. s2)
                local m1, m2, m3 = async_multi(7)
                table.insert(_G.trace, "multi:" .. m1 .. ":" .. tostring(m2) .. ":" .. m3)
                async.yield_now()
                table.insert(_G.trace, "yielded:" .. neo.line_count())
                local r = async.system({ "echo", "ok" })
                table.insert(_G.trace, "job:" .. r.status .. ":" .. r.stdout)
                local k = async.getkey()
                table.insert(_G.trace, "key:" .. k)
                local p = async.prompt("Ask: ")
                table.insert(_G.trace, "prompt:" .. tostring(p))
            end, "go")
            "#,
        )
        .unwrap();

        // Next due timer is the async_multi defer_fn(1).
        for t in f.s.timers.iter_mut() {
            t.at = std::time::Instant::now() - std::time::Duration::from_millis(1);
        }
        crate::lua::fire_timers(&mut f.s);

        // Now coroutine is suspended in `async.yield_now()` -> `defer_fn(0)` must make next_wake() Some!
        assert!(!f.s.timers.is_empty());
        assert!(f.s.next_wake().is_some());
        crate::lua::fire_timers(&mut f.s);

        // Now suspended in `async.system` -> finish job.
        let spawns = f.s.take_job_spawns();
        assert_eq!(spawns.len(), 1);
        f.s.job_done(
            spawns[0].id,
            crate::core::session::JobResult {
                status: 0,
                stdout: b"out".to_vec(),
                stderr: Vec::new(),
                timed_out: false,
                error: None,
            },
        );

        // Now suspended in `async.getkey()` -> press 'x'.
        press(&mut f, &[Key::char('x')]);

        // Now suspended in `async.prompt("Ask: ")` -> submit "yes".
        assert!(f.win().prompt.is_some());
        for c in "yes".chars() {
            press(&mut f, &[Key::char(c)]);
        }
        press(
            &mut f,
            &[crate::core::keyparse::parse_keys("enter").unwrap()[0]],
        );

        lua(
            &mut f,
            r#"
            assert(#_G.trace == 7, "got " .. #_G.trace)
            assert(_G.trace[1] == "start:go")
            assert(_G.trace[2] == "sync:5:ok")
            assert(_G.trace[3] == "multi:7:nil:end")
            assert(_G.trace[4] == "yielded:2")
            assert(_G.trace[5] == "job:0:out")
            assert(_G.trace[6] == "key:x")
            assert(_G.trace[7] == "prompt:yes")
            "#,
        )
        .unwrap();

        // Caching a `neo.*` function in a local across a yield reports a clean error via `neo.notify`.
        lua(
            &mut f,
            r#"
            local async = require("neo.async")
            async.run(function()
                local cached = neo.line_count
                async.yield_now()
                cached()
            end)
            "#,
        )
        .unwrap();
        for t in f.s.timers.iter_mut() {
            t.at = std::time::Instant::now() - std::time::Duration::from_millis(1);
        }
        crate::lua::fire_timers(&mut f.s);
        let msg = f.win().message.as_ref().expect("error toast/message");
        assert!(msg.error, "{msg:?}");
        assert!(!msg.text.contains("global 'debug'"), "{}", msg.text);
        assert!(
            msg.text.contains("destroyed")
                || msg.text.contains("destructed")
                || msg.text.contains("Callback"),
            "unexpected error msg: {}",
            msg.text
        );
    }
}
