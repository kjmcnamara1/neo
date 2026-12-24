//! `neo.buf`, `neo.win`, `neo.items`, `neo.open`, `neo.buffers` and
//! `neo.diagnostics_all`: the bones pickers are built from.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use mlua::{Lua, Table, Value};

use super::{
    FNS, Host, ICONS_REG, add_pending, focused_buf_id, get_buf_option, rt, set_buf_option,
};
use crate::core::bindings::Scope;
use crate::core::explorer::{Preview, devicon};
use crate::core::extmark::Extmark;
use crate::core::ids::{BufferId, PaneId, PanelId, SpaceId, WindowId};
use crate::core::items::{Item, ItemPos, Live, Span, Target, one_line};
use crate::core::keymap::Binding;
use crate::core::keyparse::parse_keys;
use crate::core::layout::{Axis, Dim, Edge, PanelSpec, Place, Tree};
use crate::core::multi_buffers::Location;
use crate::core::options::{OPTION_INFOS, OptionKind, Options};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text;
use crate::finder::{FinderSpec, WalkOpts};

/// Registry table of the Lua item tables of each item buffer, by buffer id.
pub(crate) const ITEMS: &str = "neo.items";

/// Forgets the Lua item tables of a buffer that left the session.
pub(crate) fn drop_items(lua: &Lua, buf: BufferId) {
    if let Ok(t) = lua.named_registry_value::<Table>(ITEMS) {
        let _ = t.raw_set(buf.0, Value::Nil);
    }
}

/// Installs the functions on `neo` for one `with_host` call.
pub(super) fn install<'s>(
    lua: &Lua,
    scope: &'s mlua::Scope<'s, '_>,
    neo: &Table,
    host: &'s RefCell<Host<'_>>,
) -> mlua::Result<()> {
    let borrow = move || {
        host.try_borrow_mut()
            .map_err(|_| rt("neo API called while another neo call runs"))
    };
    // Each function runs `f` with the session and window.
    macro_rules! run_fn {
        (|$lua:ident, $s:ident, $w:ident, $args:tt : $ty:ty| $body:expr) => {
            scope.create_function(move |$lua, $args: $ty| {
                let mut h = borrow()?;
                let ($s, $w) = h.run()?;
                $body
            })?
        };
    }

    let buf = lua.create_table()?;
    buf.set(
        "create",
        run_fn!(|_lua, s, _w, opts: Option<Table>| {
            let opts = opts.unwrap_or(_lua.create_table()?);
            let name: Option<String> = opts.get("name")?;
            let readonly: Option<bool> = opts.get("readonly")?;
            let lines: Option<Vec<String>> = opts.get("lines")?;
            let keep: Option<bool> = opts.get("keep")?;
            let id = s.create_scratch(name, readonly.unwrap_or(false));
            s.buffer_mut(id).expect("just made").keep = keep.unwrap_or(false);
            if let Some(lines) = lines {
                s.buffer_mut(id)
                    .expect("just made")
                    .set_text_untracked(&lines.join("\n"));
            }
            Ok(id.0)
        }),
    )?;
    buf.set(
        "set_lines",
        run_fn!(|_lua, s, _w, (id, lines): (u64, Vec<String>)| {
            let b = s
                .buffer_mut(BufferId(id))
                .ok_or_else(|| rt(format!("no buffer {id}")))?;
            if b.items.is_some() {
                return Err(rt("set_lines: an item buffer's lines come from its items"));
            }
            if b.multi.is_some() {
                return Err(rt("set_lines: a multibuffer's lines come from its files"));
            }
            if b.term.is_some() {
                return Err(rt(
                    "set_lines: a terminal buffer's lines come from its process",
                ));
            }
            b.set_text_untracked(&lines.join("\n"));
            let len = b.text.len_chars();
            for p in s.panes_on(BufferId(id)) {
                let pane = s.pane_mut(p).expect("pane exists");
                pane.selection = pane.selection.clone().clamp(len);
                pane.scroll = 0;
            }
            s.multi_source_reset(BufferId(id));
            Ok(())
        }),
    )?;
    buf.set(
        "edit",
        run_fn!(|_lua, s, w, (id, edits): (u64, Table)| {
            let buf_id = if id == 0 {
                focused_buf_id(s, w)?
            } else {
                BufferId(id)
            };
            let b = s
                .buffer(buf_id)
                .ok_or_else(|| rt(format!("no buffer {id}")))?;
            if b.readonly {
                return Err(rt("buf.edit: buffer is read-only"));
            }
            if b.items.is_some() || b.multi.is_some() || b.term.is_some() {
                return Err(rt("buf.edit: special buffers cannot be edited here"));
            }
            let len = b.text.len_chars();
            let le = b.line_ending;
            let mut raw = Vec::with_capacity(edits.raw_len());
            for item in edits.sequence_values::<Table>() {
                let e = item?;
                let sr: usize = e.get("start_row")?;
                let sc: usize = e.get("start_col")?;
                let er: usize = e.get("end_row")?;
                let ec: usize = e.get("end_col")?;
                let txt: String = e.get("text")?;
                let from = text::pos_to_char(&b.text, sr, sc).map_err(rt)?;
                let to = text::pos_to_char(&b.text, er, ec).map_err(rt)?;
                if from > to {
                    return Err(rt("buf.edit: start position after end"));
                }
                let val = txt.replace("\r\n", "\n").replace('\n', le.as_str());
                raw.push((from, to, val));
            }
            let (cs, _) = crate::core::edit::build(len, &raw);
            s.edit_buffer(buf_id, cs);
            Ok(())
        }),
    )?;
    buf.set(
        "version",
        run_fn!(|_lua, s, w, id: u64| {
            let b = resolve_buf(s, w, id)?;
            Ok(s.buffer(b).expect("resolved").version)
        }),
    )?;
    buf.set(
        "park_write",
        run_fn!(|_lua, s, w, id: u64| {
            let b = resolve_buf(s, w, id)?;
            Ok(s.lua_park_write(b))
        }),
    )?;
    buf.set(
        "finish_write",
        run_fn!(|_lua, s, w, id: u64| {
            let b = resolve_buf(s, w, id)?;
            Ok(s.lua_finish_write(b))
        }),
    )?;
    buf.set(
        "set_extmark",
        run_fn!(
            |_lua, s, w, (id, ns, row, col, opts): (u64, u32, usize, usize, Option<Table>)| {
                let b = resolve_buf(s, w, id)?;
                let t = &s.buffer(b).expect("resolved").text;
                let opts = match opts {
                    Some(o) => o,
                    None => _lua.create_table()?,
                };
                let start = text::pos_to_char(t, row, col).map_err(rt)?;
                let end = match opts.get::<Option<usize>>("end_row")? {
                    Some(er) => {
                        let ec = opts.get::<Option<usize>>("end_col")?.unwrap_or(0);
                        text::pos_to_char(t, er, ec).map_err(rt)?
                    }
                    None => match opts.get::<Option<usize>>("end_col")? {
                        Some(ec) => text::pos_to_char(t, row, ec).map_err(rt)?,
                        None => start,
                    },
                };
                if end < start {
                    return Err(rt("set_extmark: end before start"));
                }
                let mut virt_text = Vec::new();
                if let Some(chunks) = opts.get::<Option<Table>>("virt_text")? {
                    for c in chunks.sequence_values::<Table>() {
                        let c = c?;
                        virt_text.push((c.get::<String>(1)?, c.get::<Option<String>>(2)?));
                    }
                }
                let virt_text_pos = match opts.get::<Option<String>>("virt_text_pos")? {
                    Some(s) => crate::core::extmark::VirtTextPos::parse(&s).map_err(rt)?,
                    None => Default::default(),
                };
                let mut virt_lines = Vec::new();
                if let Some(rows) = opts.get::<Option<Table>>("virt_lines")? {
                    for r in rows.sequence_values::<Table>() {
                        let r = r?;
                        let mut vline = Vec::new();
                        for c in r.sequence_values::<Table>() {
                            let c = c?;
                            vline.push((c.get::<String>(1)?, c.get::<Option<String>>(2)?));
                        }
                        virt_lines.push(vline);
                    }
                }
                let sign: Option<String> = opts.get("sign_text")?;
                let sign_right = match opts.get::<Option<String>>("sign_pos")?.as_deref() {
                    None | Some("left") => false,
                    Some("right") => true,
                    Some(other) => {
                        return Err(rt(format!(
                            "set_extmark: sign_pos must be left or right, got {other:?}"
                        )));
                    }
                };
                if let Some(ref st) = sign {
                    let w: usize = crate::core::visual::layout_line(st, 1)
                        .iter()
                        .map(|g| g.width)
                        .sum();
                    if sign_right && w != 1 {
                        return Err(rt("set_extmark: a right sign_text must be 1 cell"));
                    }
                    if w == 0 || w > 2 {
                        return Err(rt("set_extmark: sign_text must be 1-2 cells"));
                    }
                }
                let mark = Extmark {
                    id: opts.get::<Option<u32>>("id")?.unwrap_or(0),
                    ns,
                    start,
                    end,
                    priority: opts
                        .get::<Option<u32>>("priority")?
                        .unwrap_or(crate::core::extmark::DEFAULT_PRIORITY),
                    hl: opts.get("hl_group")?,
                    sign,
                    sign_hl: opts.get("sign_hl_group")?,
                    sign_right,
                    number_hl: opts.get("number_hl_group")?,
                    line_hl: opts.get("line_hl_group")?,
                    virt_text,
                    virt_text_pos,
                    virt_lines,
                };
                Ok(s.buffer_mut(b).expect("resolved").extmarks.set(mark))
            }
        ),
    )?;
    buf.set(
        "del_extmark",
        run_fn!(|_lua, s, w, (id, ns, mark): (u64, u32, u32)| {
            let b = resolve_buf(s, w, id)?;
            Ok(s.buffer_mut(b).expect("resolved").extmarks.del(ns, mark))
        }),
    )?;
    buf.set(
        "clear_namespace",
        run_fn!(
            |_lua, s, w, (id, ns, first, last): (u64, u32, Option<usize>, Option<usize>)| {
                let b = resolve_buf(s, w, id)?;
                let buffer = s.buffer_mut(b).expect("resolved");
                let chars = row_chars(&buffer.text, first, last);
                buffer.extmarks.clear(ns, chars);
                Ok(())
            }
        ),
    )?;
    buf.set(
        "get_extmarks",
        run_fn!(
            |lua, s, w, (id, ns, first, last): (u64, u32, Option<usize>, Option<usize>)| {
                let b = resolve_buf(s, w, id)?;
                let buffer = s.buffer(b).expect("resolved");
                let chars = row_chars(&buffer.text, first, last);
                let out = lua.create_table()?;
                for m in buffer.extmarks.all() {
                    if (ns != 0 && m.ns != ns) || !chars.contains(&m.start) {
                        continue;
                    }
                    let (row, col) = text::char_to_pos(&buffer.text, m.start);
                    let (end_row, end_col) = text::char_to_pos(&buffer.text, m.end);
                    let e = lua.create_table()?;
                    e.set("id", m.id)?;
                    e.set("ns", m.ns)?;
                    e.set("row", row)?;
                    e.set("col", col)?;
                    e.set("end_row", end_row)?;
                    e.set("end_col", end_col)?;
                    out.push(e)?;
                }
                Ok(out)
            }
        ),
    )?;
    buf.set(
        "lines",
        run_fn!(
            |lua, s, w, (id, first, last): (u64, Option<usize>, Option<usize>)| {
                buf_lines(lua, s, w, id, first, last)
            }
        ),
    )?;
    buf.set(
        "delete",
        run_fn!(|_lua, s, _w, (id, opts): (u64, Option<Table>)| {
            let b = BufferId(id);
            if s.buffer(b).is_none() {
                return Ok(());
            }
            let force = opts
                .and_then(|o| o.get::<Option<bool>>("force").ok().flatten())
                .unwrap_or(false);
            s.delete_buffer(b, force).map_err(rt)
        }),
    )?;
    buf.set(
        "valid",
        run_fn!(|_lua, s, _w, id: u64| Ok(s.buffer(BufferId(id)).is_some())),
    )?;
    buf.set(
        "option",
        run_fn!(|lua, s, w, (id, name): (u64, String)| {
            let b = if id == 0 {
                focused_buf_id(s, w)?
            } else {
                BufferId(id)
            };
            get_buf_option(lua, s, w, b, &name)
        }),
    )?;
    buf.set(
        "set_option",
        run_fn!(|lua, s, w, (id, name, v): (u64, String, Value)| {
            let b = if id == 0 {
                focused_buf_id(s, w)?
            } else {
                BufferId(id)
            };
            set_buf_option(lua, s, b, &name, v)
        }),
    )?;
    buf.set(
        "keys",
        run_fn!(
            |lua, s, _w, (id, mode, keys, v): (u64, String, String, Value)| {
                let scope = match mode.as_str() {
                    "normal" => Scope::Normal,
                    "extend" => Scope::Extend,
                    "insert" => Scope::Insert,
                    _ => return Err(rt(format!("unknown mode \"{mode}\""))),
                };
                let seq = parse_keys(&keys).map_err(rt)?;
                let binding = match v {
                    Value::Nil | Value::Boolean(false) => None,
                    Value::String(name) => {
                        Some(s.lua_layer.binding_by_name(&name.to_str()?).map_err(rt)?)
                    }
                    Value::Function(f) => {
                        let fns: Table = lua.named_registry_value(FNS)?;
                        let i = fns.raw_len() + 1;
                        fns.raw_set(i, f)?;
                        Some(Binding::Action(crate::core::action::Action::CallLua(i)))
                    }
                    _ => return Err(rt("expected an action name, a function or false")),
                };
                let b = s
                    .buffer_mut(BufferId(id))
                    .ok_or_else(|| rt(format!("no buffer {id}")))?;
                b.keymaps.bind(scope, &seq, binding);
                Ok(())
            }
        ),
    )?;
    neo.set("buf", buf)?;

    let win = lua.create_table()?;
    win.set(
        "open",
        run_fn!(|lua, s, w, spec: Table| open_panel(lua, s, w, &spec)),
    )?;
    win.set(
        "close",
        run_fn!(|_lua, s, _w, id: u64| {
            if let Some(w) = window_of_panel(s, PanelId(id)) {
                s.close_panel(w, PanelId(id));
            }
            Ok(())
        }),
    )?;
    win.set(
        "valid",
        run_fn!(|_lua, s, _w, id: u64| Ok(window_of_panel(s, PanelId(id)).is_some())),
    )?;
    win.set(
        "focus",
        run_fn!(|_lua, s, w, pane: u64| {
            let win = s.window(w).ok_or_else(|| rt("window closed"))?;
            if !win.layout.panes().contains(&PaneId(pane)) {
                return Err(rt(format!("no pane {pane} in this window")));
            }
            s.focus_pane(w, PaneId(pane));
            Ok(())
        }),
    )?;
    win.set(
        "current",
        run_fn!(|_lua, s, w, _args: ()| {
            Ok(s.window(w).ok_or_else(|| rt("window closed"))?.focus.0)
        }),
    )?;
    win.set(
        "buf",
        run_fn!(|_lua, s, _w, pane: u64| Ok(s.pane(PaneId(pane)).map(|p| p.buffer.0))),
    )?;
    win.set(
        "hide",
        run_fn!(|_lua, s, w, (pane, hidden): (u64, bool)| {
            let p = PaneId(pane);
            let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
            let id = win
                .layout
                .panel_of(p)
                .ok_or_else(|| rt(format!("pane {pane} is not in a panel")))?;
            let panel = win.layout.panel_mut(id).expect("panel exists");
            if hidden {
                panel.hidden.insert(p);
            } else {
                panel.hidden.remove(&p);
            }
            Ok(())
        }),
    )?;
    win.set(
        "set_title",
        run_fn!(|_lua, s, _w, (pane, title): (u64, Option<String>)| {
            let p = s
                .pane_mut(PaneId(pane))
                .ok_or_else(|| rt(format!("no pane {pane}")))?;
            p.title = title;
            Ok(())
        }),
    )?;
    win.set(
        "visible_rows",
        run_fn!(|lua, s, w, pane: Option<u64>| {
            let p = pane_or_focus(s, w, pane)?;
            let r = s.viewport(w, p).map_or(0..0, |vp| vp.visible_lines());
            lua.create_sequence_from([r.start, r.end])
        }),
    )?;
    win.set(
        "scroll",
        run_fn!(|_lua, s, w, pane: Option<u64>| {
            let p = pane_or_focus(s, w, pane)?;
            Ok(s.pane(p).map(|x| x.scroll))
        }),
    )?;
    // Smooth scrolling's primitive: unlike a motion it leaves the cursor
    // alone (no ensure_cursor_visible snapping the scroll back to it).
    win.set(
        "set_scroll",
        run_fn!(|_lua, s, w, (pane, line): (Option<u64>, usize)| {
            let p = pane_or_focus(s, w, pane)?;
            let last = s
                .pane(p)
                .and_then(|x| s.buffer(x.buffer))
                .map_or(0, |b| crate::core::text::last_line(&b.text));
            if let Some(pane) = s.pane_mut(p) {
                pane.scroll = line.min(last);
            }
            Ok(())
        }),
    )?;
    win.set(
        "sync_scroll",
        run_fn!(|_lua, s, w, panes: Vec<u64>| {
            let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
            let mut group: Vec<PaneId> = Vec::new();
            for p in panes {
                let p = PaneId(p);
                if !group.contains(&p) {
                    group.push(p);
                }
            }
            win.scroll_sync
                .retain(|g| g.iter().all(|p| !group.contains(p)));
            if group.len() > 1 {
                win.scroll_sync.push(group);
            }
            Ok(())
        }),
    )?;
    win.set(
        "unsync_scroll",
        run_fn!(|_lua, s, w, panes: Vec<u64>| {
            let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
            let dead: Vec<PaneId> = panes.iter().map(|p| PaneId(*p)).collect();
            win.scroll_sync
                .retain(|g| !g.iter().any(|p| dead.contains(p)));
            Ok(())
        }),
    )?;
    win.set(
        "list",
        run_fn!(|lua, s, w, _args: ()| {
            // Shown tiled and docked panes, focused first: what flash searches.
            let win = s.window(w).ok_or_else(|| rt("window closed"))?;
            let area = s.window_area(w);
            let mut out: Vec<u64> = vec![win.focus.0];
            for (p, _) in win.layout.rects(area) {
                let float = win
                    .layout
                    .panel_of(p)
                    .and_then(|id| win.layout.panel(id))
                    .is_some_and(|panel| panel.is_float());
                if !float && !out.contains(&p.0) {
                    out.push(p.0);
                }
            }
            lua.create_sequence_from(out)
        }),
    )?;
    neo.set("win", win)?;

    let items = lua.create_table()?;
    items.set(
        "set",
        run_fn!(|lua, s, w, (id, list): (u64, Table)| {
            let buf = BufferId(id);
            if s.buffer(buf).is_none() {
                return Err(rt(format!("no buffer {id}")));
            }
            let root = space_root(s, w)?;
            let mut out = Vec::with_capacity(list.raw_len());
            for (i, t) in list.sequence_values::<Table>().enumerate() {
                let mut item = item_from_lua(&t?, &root)?;
                item.lua = Some(i as u32 + 1);
                out.push(item);
            }
            let store: Table = lua.named_registry_value(ITEMS)?;
            store.raw_set(id, list)?;
            s.set_items(buf, out);
            Ok(())
        }),
    )?;
    items.set(
        "files",
        run_fn!(|_lua, s, w, (id, opts): (u64, Option<Table>)| {
            let walk = walk_opts(s, w, opts.as_ref())?;
            let buf = item_buffer(s, id)?;
            s.start_finder(buf, FinderSpec::Files(walk));
            Ok(())
        }),
    )?;
    items.set(
        "grep",
        run_fn!(|_lua, s, w, (id, opts): (u64, Option<Table>)| {
            let walk = walk_opts(s, w, opts.as_ref())?;
            let (pattern, live) = match &opts {
                Some(o) => (
                    o.get::<Option<String>>("pattern")?,
                    o.get::<Option<bool>>("live")?.unwrap_or(false),
                ),
                None => (None, false),
            };
            let buf = item_buffer(s, id)?;
            if live {
                let layer = s.buffer_mut(buf).and_then(|b| b.items.as_mut());
                layer.expect("item buffer").live = Some(Live::Grep(walk));
                s.set_item_query(w, buf, pattern.as_deref().unwrap_or(""))
                    .map_err(rt)?;
            } else {
                let pattern = pattern.ok_or_else(|| rt("grep: pattern or live required"))?;
                s.start_finder(buf, FinderSpec::Grep { walk, pattern });
            }
            Ok(())
        }),
    )?;
    items.set(
        "lsp",
        run_fn!(|_lua, s, w, (id, kind): (u64, String)| {
            let kind = crate::lsp::pick::ItemsKind::from_name(&kind)
                .ok_or_else(|| rt(format!("unknown list \"{kind}\"")))?;
            let buf = item_buffer(s, id)?;
            s.lsp_items(w, buf, kind).map_err(rt)
        }),
    )?;
    items.set(
        "query",
        run_fn!(|_lua, s, w, (id, q): (u64, Option<String>)| {
            let buf = BufferId(id);
            let layer = s
                .buffer(buf)
                .and_then(|b| b.items.as_ref())
                .ok_or_else(|| rt(format!("{id} is not an item buffer")))?;
            match q {
                None => Ok(Some(layer.query().to_string())),
                Some(q) => {
                    s.set_item_query(w, buf, &q).map_err(rt)?;
                    Ok(None)
                }
            }
        }),
    )?;
    items.set(
        "count",
        run_fn!(|_lua, s, _w, id: u64| {
            let layer = s
                .buffer(BufferId(id))
                .and_then(|b| b.items.as_ref())
                .ok_or_else(|| rt(format!("{id} is not an item buffer")))?;
            Ok((layer.shown_len(), layer.total(), layer.running))
        }),
    )?;
    items.set(
        "current",
        run_fn!(|lua, s, w, pane: Option<u64>| {
            let pane = pane_or_focus(s, w, pane)?;
            match s.item_under_cursor(pane) {
                Some(item) => {
                    let buf = s.pane(pane).expect("pane exists").buffer;
                    Ok(Some(item_to_lua(lua, buf, item)?))
                }
                None => Ok(None),
            }
        }),
    )?;
    items.set(
        "selected",
        run_fn!(|lua, s, w, pane: Option<u64>| {
            let pane = pane_or_focus(s, w, pane)?;
            let buf = s.pane(pane).expect("pane exists").buffer;
            let out = lua.create_table()?;
            let layer = s.buffer(buf).and_then(|b| b.items.as_ref());
            for row in s.item_rows(pane) {
                if let Some(item) = layer.and_then(|l| l.item_at_row(row)) {
                    out.push(item_to_lua(lua, buf, item)?)?;
                }
            }
            Ok(out)
        }),
    )?;
    items.set(
        "preview",
        run_fn!(|_lua, s, _w, (id, pane): (u64, Option<u64>)| {
            let layer = s
                .buffer_mut(BufferId(id))
                .and_then(|b| b.items.as_mut())
                .ok_or_else(|| rt(format!("{id} is not an item buffer")))?;
            layer.preview = pane.map(PaneId);
            layer.previewed = None;
            Ok(())
        }),
    )?;
    items.set(
        "shown",
        run_fn!(|lua, s, _w, id: u64| {
            let buf = BufferId(id);
            let layer = s
                .buffer(buf)
                .and_then(|b| b.items.as_ref())
                .ok_or_else(|| rt(format!("{id} is not an item buffer")))?;
            let out = lua.create_table()?;
            for row in 0..layer.shown_len() {
                if let Some(item) = layer.item_at_row(row) {
                    out.push(item_to_lua(lua, buf, item)?)?;
                }
            }
            Ok(out)
        }),
    )?;
    neo.set("items", items)?;

    let multibuffer = lua.create_table()?;
    multibuffer.set(
        "open",
        run_fn!(|_lua, s, w, spec: Table| {
            let root = space_root(s, w)?;
            let mut locs = Vec::new();
            let list: Table = spec
                .get::<Option<Table>>("locations")?
                .ok_or_else(|| rt("multibuffer.open: locations missing"))?;
            for t in list.sequence_values::<Table>() {
                let t = t?;
                let target = match (
                    t.get::<Option<String>>("file")?,
                    t.get::<Option<u64>>("buf")?,
                ) {
                    (_, Some(b)) => Target::Buffer(BufferId(b)),
                    (Some(f), None) => Target::Path(crate::paths::normalize_path(
                        &root,
                        std::path::Path::new(&f),
                    )),
                    (None, None) => return Err(rt("a location needs a file or a buf")),
                };
                let first = pos_from(t.get("pos")?)?.map(|p| p.row);
                let last = pos_from(t.get("end_pos")?)?.map(|p| p.row);
                let rows = first.map(|a| (a, last.unwrap_or(a).max(a)));
                locs.push(Location { target, rows });
            }
            let context: Option<usize> = spec.get("context")?;
            let id = s
                .open_multi(
                    w,
                    spec.get("title")?,
                    &locs,
                    context.unwrap_or(crate::core::multi_buffers::CONTEXT),
                )
                .map_err(rt)?;
            s.ensure_cursor_visible(w);
            Ok(id.0)
        }),
    )?;
    neo.set("multibuffer", multibuffer)?;

    neo.set(
        "open",
        run_fn!(|_lua, s, w, (target, pos): (Value, Option<Table>)| {
            let pos = match pos {
                Some(p) => Some(ItemPos {
                    row: p.get(1)?,
                    col: p.get(2)?,
                }),
                None => None,
            };
            let in_panel = s
                .window(w)
                .is_some_and(|win| win.layout.panel_of(win.focus).is_some());
            if !in_panel {
                let cur = s.focused_buffer(w);
                s.maybe_autowrite(w, cur).map_err(|e| rt(e.to_string()))?;
            }
            let buf = match target {
                Value::Integer(id) => {
                    let id = BufferId(id as u64);
                    s.buffer(id)
                        .ok_or_else(|| rt(format!("no buffer {}", id.0)))?;
                    s.push_jump(w);
                    s.show_buffer(w, id);
                    id
                }
                Value::String(p) => {
                    let path = space_root(s, w)?.join(&*p.to_str()?);
                    s.push_jump(w);
                    s.open_file(w, &path)
                        .map_err(|e| rt(format!("open {}: {e}", path.display())))?
                }
                _ => return Err(rt("open: expected a path or a buffer id")),
            };
            if let Some(pos) = pos {
                let t = &s.buffer(buf).expect("shown buffer exists").text;
                let at = text::pos_to_char_round_up(t, pos.row, pos.col);
                let sel = Selection::single(Range::point(at, t.len_chars()));
                s.go_to(w, buf, sel);
            }
            s.ensure_cursor_visible(w);
            Ok(())
        }),
    )?;
    neo.set("window", run_fn!(|_lua, _s, w, _args: ()| Ok(w.0)))?;
    neo.set(
        "cwd",
        run_fn!(|_lua, s, w, _args: ()| Ok(space_root(s, w)?.display().to_string())),
    )?;
    neo.set(
        "buffers",
        run_fn!(|lua, s, w, _args: ()| {
            let win = s.window(w).ok_or_else(|| rt("window closed"))?;
            let current = s.pane(win.focus).map(|p| p.buffer);
            let space = s.space(win.space).ok_or_else(|| rt("no space"))?;
            let out = lua.create_table()?;
            for id in &space.buffers {
                let Some(b) = s.buffer(*id) else { continue };
                let e = lua.create_table()?;
                e.set("id", id.0)?;
                e.set("name", b.display_name())?;
                e.set("path", b.path.as_ref().map(|p| p.display().to_string()))?;
                e.set("modified", b.modified())?;
                e.set("term", b.term.is_some())?;
                e.set("listed", b.listed)?;
                e.set("current", current == Some(*id))?;
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "diagnostics_all",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for b in s.buffers_iter() {
                let Some(path) = &b.path else { continue };
                let t = &b.text;
                for d in b.diagnostics() {
                    let (sr, sc) = text::char_to_pos(t, d.range.start);
                    let (er, ec) = text::char_to_pos(t, d.range.end);
                    let e = lua.create_table()?;
                    e.set("file", path.display().to_string())?;
                    e.set("range", lua.create_sequence_from([sr, sc, er, ec])?)?;
                    e.set("severity", d.severity.name())?;
                    e.set("message", d.message.as_str())?;
                    e.set("source", d.source.as_deref())?;
                    out.push(e)?;
                }
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "set_diagnostics",
        run_fn!(
            |_lua, s, w, (id, source, list): (u64, String, Vec<Table>)| {
                use crate::core::diagnostic::{Diagnostic, Severity};
                let b = if id == 0 {
                    focused_buf_id(s, w)?
                } else {
                    BufferId(id)
                };
                let buf = s.buffer(b).ok_or_else(|| rt(format!("no buffer {id}")))?;
                let t = &buf.text;
                let mut new = Vec::with_capacity(list.len());
                for d in list {
                    let r: Vec<usize> = d.get("range")?;
                    let [sr, sc, er, ec] = r[..] else {
                        return Err(rt(
                            "set_diagnostics: range is { start_row, start_col, end_row, end_col }",
                        ));
                    };
                    let start = text::pos_to_char(t, sr, sc).map_err(rt)?;
                    let end = text::pos_to_char(t, er, ec).map_err(rt)?.max(start);
                    let severity = match d.get::<Option<String>>("severity")?.as_deref() {
                        None | Some("error") => Severity::Error,
                        Some("warn" | "warning") => Severity::Warn,
                        Some("info") => Severity::Info,
                        Some("hint") => Severity::Hint,
                        Some(o) => return Err(rt(format!("unknown severity \"{o}\""))),
                    };
                    new.push(Diagnostic {
                        range: start..end,
                        severity,
                        message: d.get("message")?,
                        source: Some(source.clone()),
                        code: None,
                        client: crate::lsp::LOCAL,
                    });
                }
                // Replaces this source's earlier set; servers' stay.
                let buf = s.buffer_mut(b).expect("checked");
                let diags = buf.diagnostics_mut();
                diags.retain(|d| {
                    d.client != crate::lsp::LOCAL || d.source.as_deref() != Some(&source)
                });
                diags.extend(new);
                diags.sort_by_key(|d| (d.range.start, d.severity));
                Ok(())
            }
        ),
    )?;
    neo.set(
        "lsp_servers",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for (name, c) in s.lsp_servers() {
                let e = lua.create_table()?;
                e.set("name", name)?;
                e.set("languages", c.languages)?;
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "diff_hunks",
        scope.create_function(|lua, (old, new): (Vec<String>, Vec<String>)| {
            let hunks = crate::git::diff_hunks(&old, &new);
            let out = lua.create_table()?;
            for h in &hunks {
                let e = lua.create_table()?;
                e.set("old_start", h.old_start)?;
                e.set("old_count", h.old_count)?;
                e.set("new_start", h.new_start)?;
                e.set("new_count", h.new_count)?;
                e.set("removed", h.removed.clone())?;
                e.set("added", h.added.clone())?;
                out.push(e)?;
            }
            Ok(out)
        })?,
    )?;
    neo.set(
        "git_patch",
        scope.create_function(|_, (path, h): (String, Table)| {
            let get = |k: &str| h.get::<usize>(k).unwrap_or(0);
            let hunk = crate::git::Hunk {
                old_start: get("old_start"),
                old_count: get("old_count"),
                new_start: get("new_start"),
                new_count: get("new_count"),
                removed: h.get::<Vec<String>>("removed").unwrap_or_default(),
                added: h.get::<Vec<String>>("added").unwrap_or_default(),
            };
            Ok(crate::git::format_patch(&path, &hunk))
        })?,
    )?;
    neo.set(
        "show_popup",
        run_fn!(|_lua, s, w, lines: Vec<String>| {
            let win = s.window_mut(w).ok_or_else(|| rt("window closed"))?;
            win.popup = (!lines.is_empty()).then(|| crate::core::popup::Popup::new(lines));
            Ok(())
        }),
    )?;
    neo.set(
        "options",
        run_fn!(|lua, s, w, _args: ()| {
            let win = s.window(w).ok_or_else(|| rt("window closed"))?;
            let defaults = Options::default();
            let out = lua.create_table()?;
            for info in OPTION_INFOS {
                let e = lua.create_table()?;
                let cur = win.options.get(info.name).unwrap_or(0);
                let def = defaults.get(info.name).unwrap_or(0);
                e.set("name", info.name)?;
                e.set("description", info.description)?;
                match info.kind {
                    OptionKind::Bool => {
                        e.set("type", "bool")?;
                        e.set("value", cur != 0)?;
                        e.set("default", def != 0)?;
                    }
                    OptionKind::Int { min, max } => {
                        e.set("type", "int")?;
                        e.set("value", cur)?;
                        e.set("default", def)?;
                        e.set("min", min)?;
                        e.set("max", max)?;
                    }
                    OptionKind::Str => {
                        e.set("type", "string")?;
                        e.set("value", win.options.display_value(info.name))?;
                        e.set("default", defaults.display_value(info.name))?;
                    }
                }
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;

    neo.set(
        "recent_files",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for p in s.recent_files.iter().rev() {
                out.push(p.display().to_string())?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "prompt_history",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for e in s.prompt_history.get(&':').into_iter().flatten() {
                out.push(e.clone())?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "jumps",
        run_fn!(|lua, s, w, _args: ()| {
            let out = lua.create_table()?;
            let pane = s.focused_pane_id(w);
            let entries: Vec<_> = s
                .pane(pane)
                .map(|p| p.jumps.entries().to_vec())
                .unwrap_or_default();
            for (buf, sel) in entries {
                let e = lua.create_table()?;
                e.set("buf", buf.0)?;
                let (path, row, col) = match s.buffer(buf) {
                    Some(b) => {
                        let at = sel.primary().cursor().min(b.text.len_chars());
                        let (r, c) = text::char_to_pos(&b.text, at);
                        (b.path.as_ref().map(|p| p.display().to_string()), r, c)
                    }
                    None => (None, 0, 0),
                };
                e.set("path", path)?;
                e.set("pos", lua.create_sequence_from([row, col])?)?;
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "marks",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for m in &s.marks {
                let e = lua.create_table()?;
                e.set("name", m.name.to_string())?;
                e.set("path", m.path.display().to_string())?;
                let (row, col) = match s.buffer_for_file(&m.path).and_then(|b| s.buffer(b)) {
                    Some(b) => {
                        let at = m.ranges[m.primary].1.min(b.text.len_chars());
                        text::char_to_pos(&b.text, at)
                    }
                    None => (0, 0),
                };
                e.set("pos", lua.create_sequence_from([row, col])?)?;
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "undo_history",
        run_fn!(|lua, s, w, _args: ()| {
            let out = lua.create_table()?;
            let buf = s.focused_buffer(w);
            let Some(b) = s.buffer(buf) else {
                return Ok(out);
            };
            let (hist, _saved) = b.history_for_save();
            let current = hist.current();
            let text = &b.text;
            let len = text.len_chars();
            for idx in hist.chain() {
                let e = lua.create_table()?;
                e.set("idx", idx)?;
                e.set("current", idx == current)?;
                e.set("parent", hist.parent(idx).unwrap_or(0))?;
                let changes = lua.create_table()?;
                if let Some(cs) = hist.changes_of(idx) {
                    for (from, to, ins) in cs.changes() {
                        let c = lua.create_table()?;
                        let (r1, c1) = text::char_to_pos(text, from.min(len));
                        let (r2, c2) = text::char_to_pos(text, to.min(len));
                        c.set("pos", lua.create_sequence_from([r1, c1])?)?;
                        c.set("end_pos", lua.create_sequence_from([r2, c2])?)?;
                        let shown: String = ins.chars().take(200).collect();
                        c.set("text", shown)?;
                        changes.push(c)?;
                    }
                }
                e.set("changes", changes)?;
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "filetypes",
        run_fn!(|lua, s, _w, _args: ()| {
            let merged = crate::syntax::filetype::Filetypes::merged(
                &s.config.filetype,
                &s.lua_layer.filetype,
            );
            let out = lua.create_table()?;
            for l in merged.languages() {
                out.push(l)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "highlights",
        run_fn!(|lua, s, _w, _args: ()| {
            let fmt = |c: &crate::render::style::Color| match c {
                crate::render::style::Color::Reset => "reset".to_string(),
                crate::render::style::Color::Indexed(n) => n.to_string(),
                crate::render::style::Color::Rgb(r, g, bl) => format!("#{r:02x}{g:02x}{bl:02x}"),
            };
            let out = lua.create_table()?;
            for name in s.highlights.group_names() {
                let e = lua.create_table()?;
                e.set("name", name.clone())?;
                if let Some(a) = s.highlights.group_attrs(&name) {
                    if let Some(c) = &a.fg {
                        e.set("fg", fmt(c))?;
                    }
                    if let Some(c) = &a.bg {
                        e.set("bg", fmt(c))?;
                    }
                    if let Some(c) = &a.sp {
                        e.set("sp", fmt(c))?;
                    }
                    if let Some(l) = &a.link {
                        e.set("link", l.clone())?;
                    }
                    let mut attrs = Vec::new();
                    for (on, label) in [
                        (a.bold, "bold"),
                        (a.italic, "italic"),
                        (a.underline, "underline"),
                        (a.undercurl, "undercurl"),
                        (a.strikethrough, "strikethrough"),
                        (a.reverse, "reverse"),
                    ] {
                        match on {
                            Some(true) => attrs.push(label),
                            Some(false) => attrs.push(label),
                            None => {}
                        }
                    }
                    if !attrs.is_empty() {
                        e.set("attrs", attrs.join(","))?;
                    }
                }
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;
    neo.set(
        "themes",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for n in crate::highlight::theme::list_themes(&s.runtime_dirs()) {
                out.push(n)?;
            }
            let current = s.lua_layer.theme.clone().or_else(|| s.config.theme.clone());
            Ok((out, current))
        }),
    )?;
    neo.set(
        "spaces",
        run_fn!(|lua, s, w, _args: ()| {
            let win = s.window(w).ok_or_else(|| rt("window closed"))?;
            let out = lua.create_table()?;
            for sp in s.spaces() {
                let e = lua.create_table()?;
                e.set("id", sp.id.0)?;
                e.set("name", sp.name.as_str())?;
                e.set("root", sp.root.display().to_string())?;
                e.set("current", win.space == sp.id)?;
                e.set(
                    "modified",
                    sp.buffers
                        .iter()
                        .any(|id| s.buffer(*id).is_some_and(|b| b.modified())),
                )?;
                e.set("windows", sp.windows.len())?;
                e.set(
                    "attached",
                    sp.windows
                        .iter()
                        .filter(|wid| s.window(**wid).is_some_and(|x| x.is_attached()))
                        .count(),
                )?;
                e.set(
                    "buffers",
                    sp.buffers
                        .iter()
                        .filter(|id| s.buffer(**id).is_some_and(|b| b.items.is_none()))
                        .count(),
                )?;
                e.set("branch", sp.git.as_ref().map(|g| g.branch.as_str()))?;
                e.set("last_used", s.space_last_used(sp))?;
                e.set("peer", false)?;
                e.set("host", win.peer_label.as_deref())?;
                out.push(e)?;
            }
            for peer in s.visible_peer_spaces(w) {
                let e = lua.create_table()?;
                e.set("id", peer.space.id)?;
                e.set("name", peer.space.name.as_str())?;
                e.set("root", peer.space.root.as_str())?;
                e.set("current", false)?;
                e.set("modified", peer.space.modified)?;
                e.set("windows", peer.space.windows)?;
                e.set("attached", peer.space.attached)?;
                e.set("buffers", peer.space.buffers)?;
                e.set("branch", peer.space.branch.as_deref())?;
                e.set("last_used", peer.space.last_used)?;
                e.set("peer", true)?;
                e.set("remote", peer.host.label())?;
                e.set("host", peer.host.label())?;
                e.set("session", peer.session.as_str())?;
                out.push(e)?;
            }
            Ok(out)
        }),
    )?;

    let space_tbl = lua.create_table()?;
    space_tbl.set(
        "switch",
        run_fn!(|_lua, s, w, target: Value| {
            match target {
                Value::Table(t) => {
                    let remote: String = t.get("remote")?;
                    let space: Option<String> = t.get("space")?;
                    let host = if remote == "local" {
                        crate::core::remote::PeerHost::Local
                    } else {
                        crate::core::remote::PeerHost::Remote(remote)
                    };
                    s.request_peer_switch(w, crate::core::remote::PeerTarget { host, space })
                        .map_err(rt)?;
                    Ok(w.0)
                }
                Value::String(ref st) => {
                    let text = st.to_str()?;
                    if text.contains(':') {
                        let new_w = s.switch_space_target(w, &text).map_err(rt)?;
                        Ok(new_w.0)
                    } else {
                        let id = resolve_space_target(s, target)?;
                        let new_w = s.switch_space(w, id).map_err(rt)?;
                        Ok(new_w.0)
                    }
                }
                other => {
                    let id = resolve_space_target(s, other)?;
                    let new_w = s.switch_space(w, id).map_err(rt)?;
                    Ok(new_w.0)
                }
            }
        }),
    )?;
    space_tbl.set(
        "open",
        run_fn!(|_lua, s, w, (path, opts): (String, Option<Table>)| {
            let name = match opts {
                Some(o) => o.get::<Option<String>>("name")?,
                None => None,
            };
            let new_w = s
                .open_space(w, Path::new(&path), name.as_deref())
                .map_err(rt)?;
            Ok(new_w.0)
        }),
    )?;
    space_tbl.set(
        "close",
        run_fn!(|_lua, s, w, (target, opts): (Value, Option<Table>)| {
            let id = match target {
                Value::Integer(n) => {
                    let Ok(id) = u64::try_from(n) else {
                        return Ok(());
                    };
                    let id = SpaceId(id);
                    if s.space(id).is_none() {
                        return Ok(());
                    }
                    id
                }
                Value::String(name) => {
                    let name = name.to_str()?;
                    s.spaces()
                        .find(|sp| sp.name == *name)
                        .map(|sp| sp.id)
                        .ok_or_else(|| rt(format!("no space \"{name}\"")))?
                }
                _ => return Err(rt("expected a space id or name")),
            };
            let force = match opts {
                Some(o) => o.get::<Option<bool>>("force")?.unwrap_or(false),
                None => false,
            };
            s.delete_space(w, id, force).map_err(rt)?;
            Ok(())
        }),
    )?;
    neo.set("space", space_tbl)?;

    neo.set(
        "remotes",
        run_fn!(|lua, s, _w, _args: ()| {
            let out = lua.create_table()?;
            for entry in s.remotes() {
                let t = lua.create_table()?;
                t.set("name", entry.name.as_str())?;
                t.set("host", entry.spec.host.as_str())?;
                t.set("session", entry.spec.session.as_str())?;
                t.set("command", entry.spec.command.as_deref())?;
                t.set("state", entry.state.as_str())?;
                t.set("error", entry.state.error())?;
                t.set("remote_session", entry.remote_session.as_deref())?;
                let spaces = lua.create_table()?;
                for sp in &entry.spaces {
                    let st = lua.create_table()?;
                    st.set("id", sp.id)?;
                    st.set("name", sp.name.as_str())?;
                    st.set("root", sp.root.as_str())?;
                    st.set("modified", sp.modified)?;
                    st.set("windows", sp.windows)?;
                    st.set("attached", sp.attached)?;
                    st.set("buffers", sp.buffers)?;
                    st.set("branch", sp.branch.as_deref())?;
                    st.set("last_used", sp.last_used)?;
                    spaces.push(st)?;
                }
                t.set("spaces", spaces)?;
                out.push(t)?;
            }
            Ok(out)
        }),
    )?;

    let remote_tbl = lua.create_table()?;
    remote_tbl.set(
        "connect",
        run_fn!(|_lua, s, w, (target, opts): (String, Option<Table>)| {
            let (session, command, switch) = match opts {
                Some(o) => (
                    o.get::<Option<String>>("session")?,
                    o.get::<Option<String>>("command")?,
                    o.get::<Option<bool>>("switch")?.unwrap_or(true),
                ),
                None => (None, None, true),
            };
            let name = s
                .connect_remote(&target, session.as_deref(), command)
                .map_err(rt)?;
            if switch {
                s.request_peer_switch(
                    w,
                    crate::core::remote::PeerTarget {
                        host: crate::core::remote::PeerHost::Remote(name.clone()),
                        space: None,
                    },
                )
                .map_err(rt)?;
            }
            Ok(name)
        }),
    )?;
    remote_tbl.set(
        "disconnect",
        run_fn!(|_lua, s, _w, name: String| {
            s.disconnect_remote(&name).map_err(rt)?;
            Ok(())
        }),
    )?;
    remote_tbl.set(
        "refresh",
        run_fn!(|_lua, s, _w, name: Option<String>| {
            s.refresh_remotes(name.as_deref());
            Ok(())
        }),
    )?;
    remote_tbl.set(
        "switch",
        run_fn!(|_lua, s, w, (remote, space): (String, Option<String>)| {
            let host = if remote == "local" {
                crate::core::remote::PeerHost::Local
            } else {
                crate::core::remote::PeerHost::Remote(remote)
            };
            s.request_peer_switch(w, crate::core::remote::PeerTarget { host, space })
                .map_err(rt)?;
            Ok(())
        }),
    )?;
    neo.set("remote", remote_tbl)?;

    let explorer = lua.create_table()?;
    explorer.set(
        "open",
        run_fn!(|_lua, s, w, (dir, opts): (Option<String>, Option<Table>)| {
            let root = crate::paths::normalize_path(&space_root(s, w)?, std::path::Path::new("."));
            let mut path = match &dir {
                Some(d) => crate::paths::normalize_path(&root, std::path::Path::new(d)),
                None => root.clone(),
            };
            let (private, file) = match opts {
                Some(o) => (
                    o.get::<Option<bool>>("private")?.unwrap_or(false),
                    o.get::<Option<String>>("file")?,
                ),
                None => (false, None),
            };
            if dir.is_none()
                && let Some(f) = file
            {
                let f = crate::paths::normalize_path(&root, std::path::Path::new(&f));
                if !f.starts_with(&root)
                    && let Some(parent) = f.parent().filter(|p| p.is_dir())
                {
                    path = crate::paths::normalize_path(&root, parent);
                }
            }
            let owner = private.then_some(w);
            let b = s
                .open_explorer_for(&path, owner)
                .map_err(|e| rt(e.to_string()))?;
            Ok(b.0)
        }),
    )?;
    explorer.set(
        "reveal",
        run_fn!(|_lua, s, w, (pane, path): (u64, String)| {
            let pane = pane_or_focus(s, w, Some(pane))?;
            let root = s
                .pane(pane)
                .and_then(|p| s.buffer(p.buffer))
                .and_then(|b| b.explorer.as_ref())
                .map(|e| e.root.clone())
                .unwrap_or(space_root(s, w)?);
            let path = crate::paths::normalize_path(&root, std::path::Path::new(&path));
            s.explorer_reveal(pane, &path);
            if s.window(w).is_some_and(|x| x.focus == pane) {
                s.ensure_cursor_visible(w);
            }
            Ok(())
        }),
    )?;
    explorer.set(
        "options",
        run_fn!(|lua, s, _w, opts: Option<Table>| {
            if let Some(t) = opts {
                let mut o = s.explorer_opts.clone();
                if let Some(c) = t.get::<Option<bool>>("classify")? {
                    o.classify = c;
                }
                if let Some(c) = t.get::<Option<bool>>("collapse")? {
                    o.collapse = c;
                }
                match t.get::<Value>("preview")? {
                    Value::Nil => {}
                    Value::Boolean(false) => o.preview = Preview::Off,
                    Value::String(m) if m.to_str()? == "main" => o.preview = Preview::Main,
                    Value::String(m) if m.to_str()? == "float" => o.preview = Preview::Float,
                    _ => return Err(rt("preview must be \"main\", \"float\" or false")),
                }
                if let Some(h) = t.get::<Option<bool>>("hidden")? {
                    o.hidden = h;
                }
                if let Some(i) = t.get::<Option<bool>>("ignored")? {
                    o.ignored = i;
                }
                if let Some(list) = t.get::<Option<Table>>("exclude")? {
                    o.exclude = list
                        .sequence_values::<String>()
                        .collect::<mlua::Result<Vec<String>>>()?;
                }
                s.explorer_set_opts(o);
            }
            let out = lua.create_table()?;
            out.set("hidden", s.explorer_opts.hidden)?;
            out.set("ignored", s.explorer_opts.ignored)?;
            out.set("classify", s.explorer_opts.classify)?;
            out.set("collapse", s.explorer_opts.collapse)?;
            out.set("exclude", s.explorer_opts.exclude.clone())?;
            match s.explorer_opts.preview {
                Preview::Main => out.set("preview", "main")?,
                Preview::Float => out.set("preview", "float")?,
                Preview::Off => out.set("preview", false)?,
            }
            Ok(out)
        }),
    )?;
    neo.set("explorer", explorer)?;

    let terminal = lua.create_table()?;
    terminal.set(
        "open",
        run_fn!(|_lua, s, w, opts: Option<Table>| {
            let root = space_root(s, w)?;
            let (cmd, cwd, name, cols, rows) = match opts {
                Some(o) => (
                    o.get::<Option<String>>("cmd")?,
                    o.get::<Option<String>>("cwd")?,
                    o.get::<Option<String>>("name")?,
                    o.get::<Option<u16>>("cols")?,
                    o.get::<Option<u16>>("rows")?,
                ),
                None => (None, None, None, None, None),
            };
            let cwd = match cwd {
                Some(c) => crate::paths::normalize_path(&root, std::path::Path::new(&c)),
                None => root,
            };
            let space = s.window(w).ok_or_else(|| rt("window closed"))?.space;
            let id = s.create_terminal(cwd, cmd, name, cols.unwrap_or(80), rows.unwrap_or(24));
            if let Some(sp) = s.space_mut(space)
                && !sp.buffers.contains(&id)
            {
                sp.buffers.push(id);
            }
            Ok(id.0)
        }),
    )?;
    terminal.set(
        "zones",
        run_fn!(
            |lua, s, w, (first, last, buf): (Option<usize>, Option<usize>, Option<u64>)| {
                let buf_id = match buf {
                    Some(id) => BufferId(id),
                    None => s.focused_buffer(w),
                };
                let out = lua.create_table()?;
                let Some(b) = s.buffer(buf_id) else {
                    return Ok(out);
                };
                let Some(term) = &b.term else {
                    return Ok(out);
                };
                let first = first.unwrap_or(0);
                let last = last.unwrap_or(usize::MAX);
                let t = &b.text;
                let zones = term.screen.zone_ranges(t);
                // The last zone holds the command line while the shell waits.
                let editable = term
                    .editable_start(t)
                    .map(|_| zones.len().saturating_sub(1));
                let to_range = |r: std::ops::Range<usize>| -> mlua::Result<Table> {
                    let (sr, sc) = text::char_to_pos(t, r.start);
                    let (er, ec) = text::char_to_pos(t, r.end);
                    lua.create_sequence_from([sr, sc, er, ec])
                };
                // Include zones overlapping `[first, last)` plus the nearest one
                // before `first` and nearest one at/after `last` so long outputs
                // (> n_lines) still allow jumping/selecting to neighboring zones.
                let mut included = vec![false; zones.len()];
                let mut prev_before: Option<usize> = None;
                let mut next_after: Option<usize> = None;
                for (idx, z) in zones.iter().enumerate() {
                    let end_char = z.output_outer.as_ref().map_or(z.prompt.end, |o| o.end);
                    let (sr, _) = text::char_to_pos(t, z.prompt.start);
                    let (er, _) = text::char_to_pos(t, end_char);
                    if er < first {
                        prev_before = Some(idx);
                    } else if sr >= last {
                        if next_after.is_none() {
                            next_after = Some(idx);
                        }
                    } else {
                        included[idx] = true;
                    }
                }
                if let Some(i) = prev_before {
                    included[i] = true;
                }
                if let Some(i) = next_after {
                    included[i] = true;
                }
                for (idx, z) in zones.into_iter().enumerate() {
                    if !included[idx] {
                        continue;
                    }
                    let entry = lua.create_table()?;
                    entry.set("prompt", to_range(z.prompt)?)?;
                    if let Some(c) = z.command {
                        entry.set("command", to_range(c)?)?;
                    }
                    if let Some(o) = z.output_inner {
                        entry.set("output", to_range(o)?)?;
                    }
                    if let Some(o) = z.output_outer {
                        entry.set("output_outer", to_range(o)?)?;
                    }
                    if let Some(code) = z.exit_code {
                        entry.set("exit_code", code)?;
                    }
                    if editable == Some(idx) {
                        entry.set("editable", true)?;
                    }
                    out.push(entry)?;
                }
                Ok(out)
            }
        ),
    )?;
    terminal.set(
        "send",
        run_fn!(|_lua, s, _w, (buf, text): (u64, String)| {
            s.term_send(BufferId(buf), text.into_bytes());
            Ok(())
        }),
    )?;
    terminal.set(
        "is",
        run_fn!(|_lua, s, _w, buf: u64| Ok(s
            .buffer(BufferId(buf))
            .is_some_and(|b| b.term.is_some()))),
    )?;
    terminal.set(
        "running",
        run_fn!(|_lua, s, _w, buf: u64| {
            Ok(s.buffer(BufferId(buf))
                .and_then(|b| b.term.as_ref())
                .is_some_and(|t| !t.exited))
        }),
    )?;
    terminal.set(
        "enter_insert",
        run_fn!(|_lua, s, w, _args: ()| {
            s.term_enter_insert(w, crate::core::action::InsertPos::After);
            Ok(())
        }),
    )?;
    terminal.set(
        "editable_start",
        run_fn!(|lua, s, w, buf: Option<u64>| {
            let buf_id = match buf {
                Some(id) => BufferId(id),
                None => s.focused_buffer(w),
            };
            let Some(b) = s.buffer(buf_id) else {
                return Ok(Value::Nil);
            };
            let Some(cs) = b.term.as_ref().and_then(|t| t.editable_start(&b.text)) else {
                return Ok(Value::Nil);
            };
            let (row, col) = text::char_to_pos(&b.text, cs);
            Ok(Value::Table(lua.create_sequence_from([row, col])?))
        }),
    )?;
    neo.set("terminal", terminal)?;

    let image = lua.create_table()?;
    image.set(
        "capable",
        run_fn!(|_lua, s, w, _args: ()| Ok(s.window(w).is_some_and(|x| x.graphics))),
    )?;
    image.set(
        "load",
        run_fn!(|_lua, s, _w, path: String| s.image_load(Path::new(&path)).map_err(rt)),
    )?;
    image.set(
        "upload",
        run_fn!(|_lua, s, _w, data: mlua::LuaString| {
            s.image_upload(data.as_bytes().to_vec()).map_err(rt)
        }),
    )?;
    image.set(
        "show",
        run_fn!(|_lua, s, w, (id, opts): (u32, Option<Table>)| {
            let mut rect: Option<(u16, u16, u16, u16)> = None;
            let (mut pane, mut x, mut y, mut cols, mut rows, mut z) =
                (None, None, None, None, None, None);
            if let Some(o) = &opts {
                pane = o.get::<Option<u64>>("pane")?;
                x = o.get::<Option<u16>>("x")?;
                y = o.get::<Option<u16>>("y")?;
                cols = o.get::<Option<u16>>("cols")?;
                rows = o.get::<Option<u16>>("rows")?;
                z = o.get::<Option<i32>>("z")?;
            }
            let win = s.window(w).ok_or_else(|| rt("window closed"))?;
            let focus = win.focus.0;
            let p = pane.or(
                (x.is_none() || y.is_none() || cols.is_none() || rows.is_none()).then_some(focus),
            );
            if let Some(p) = p {
                rect = s
                    .text_rect(w, PaneId(p))
                    .map(|r| (r.x, r.y, r.width, r.height));
            }
            let (dx, dy, dw, dh) = rect.unwrap_or((0, 0, 40, 20));
            s.image_place(
                w,
                id,
                x.unwrap_or(dx),
                y.unwrap_or(dy),
                cols.unwrap_or(dw),
                rows.unwrap_or(dh),
                z.unwrap_or(0),
            )
            .map_err(rt)?;
            Ok(())
        }),
    )?;
    image.set(
        "preview",
        run_fn!(|_lua, s, w, (path, pane): (String, Option<u64>)| {
            let p = pane_or_focus(s, w, pane)?;
            // nil while it converts; it is placed once ready.
            s.show_image_in_pane(w, p, Path::new(&path)).map_err(rt)
        }),
    )?;
    image.set(
        "clear",
        run_fn!(|_lua, s, w, id: Option<u32>| {
            s.image_clear(w, id);
            Ok(())
        }),
    )?;
    neo.set("image", image)?;
    neo.set(
        "job",
        scope.create_function(
            move |lua, (cmd, opts_or_cb, cb): (Table, Value, Option<mlua::Function>)| {
                let mut h = borrow()?;
                let (s, w) = h.run()?;
                let mut argv = Vec::with_capacity(cmd.raw_len());
                for item in cmd.sequence_values::<Value>() {
                    match item? {
                        Value::String(st) => argv.push(st.to_str()?.to_string()),
                        _ => return Err(rt("neo.job: cmd entries must be strings")),
                    }
                }
                if argv.is_empty() {
                    return Err(rt("neo.job: cmd must not be empty"));
                }
                let (opts, arg_cb) = match opts_or_cb {
                    Value::Function(f) if cb.is_none() => (None, Some(f)),
                    Value::Table(t) => (Some(t), cb),
                    Value::Nil => (None, cb),
                    _ => return Err(rt("neo.job: expected opts table or callback")),
                };
                let parsed = parse_job_opts(Some(s), Some(w), opts.as_ref())?;
                let on_exit = arg_cb.or(parsed.on_exit);
                if on_exit.is_none() && parsed.on_stdout.is_none() && parsed.on_stderr.is_none() {
                    return Err(rt(
                        "neo.job: expected on_exit, on_stdout or on_stderr callback",
                    ));
                }
                let exit_id = on_exit.map(|f| add_pending(lua, f)).transpose()?;
                let out_id = parsed.on_stdout.map(|f| add_pending(lua, f)).transpose()?;
                let err_id = parsed.on_stderr.map(|f| add_pending(lua, f)).transpose()?;
                Ok(s.start_job(
                    w,
                    exit_id,
                    out_id,
                    err_id,
                    argv,
                    parsed.cwd,
                    parsed.stdin,
                    parsed.stdin_open,
                    parsed.env,
                    parsed.timeout,
                ))
            },
        )?,
    )?;
    neo.set(
        "system",
        scope.create_function(move |lua, (cmd, opts): (Vec<String>, Option<Table>)| {
            if cmd.is_empty() {
                return Err(rt("neo.system: cmd must not be empty"));
            }
            let req = {
                let mut h = borrow()?;
                // Unlike `neo.job`, `neo.system` also runs while `init.lua`
                // loads (no window): a relative `cwd` then has nothing to
                // resolve against and is an error.
                let parsed = if matches!(&*h, Host::Init { .. }) {
                    parse_job_opts(None, None, opts.as_ref())?
                } else {
                    let (s, w) = h.run()?;
                    parse_job_opts(Some(s), Some(w), opts.as_ref())?
                };
                if parsed.stdin_open {
                    return Err(rt("neo.system: stdin = true is only supported by neo.job"));
                }
                crate::core::session::JobRequest {
                    id: 0,
                    cmd,
                    cwd: parsed.cwd,
                    stdin: parsed.stdin,
                    stdin_open: false,
                    stream_stdout: false,
                    stream_stderr: false,
                    env: parsed.env,
                    // Blocks the server: always bounded.
                    timeout: Some(parsed.timeout.unwrap_or(SYSTEM_TIMEOUT)),
                    cancel: Default::default(),
                }
            };
            let r = crate::server::run_job(req);
            let t = lua.create_table()?;
            t.set("status", r.status)?;
            t.set("code", r.status)?;
            t.set("stdout", lua.create_string(&r.stdout)?)?;
            t.set("stderr", lua.create_string(&r.stderr)?)?;
            t.set("timed_out", r.timed_out)?;
            t.set("error", r.error)?;
            Ok(t)
        })?,
    )?;
    neo.set(
        "job_write",
        run_fn!(|_lua, s, _w, (id, data): (u64, mlua::LuaString)| {
            Ok(s.job_write(id, data.as_bytes().to_vec()))
        }),
    )?;
    neo.set(
        "job_close_stdin",
        run_fn!(|_lua, s, _w, id: u64| Ok(s.job_close_stdin(id))),
    )?;
    neo.set(
        "job_cancel",
        run_fn!(|_lua, s, _w, id: u64| Ok(s.cancel_job(id))),
    )?;
    Ok(())
}

/// `neo.system`'s timeout when the caller gives none.
const SYSTEM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Stateless helpers registered directly in `new_state` (available in `init.lua`).
pub(super) fn install_stateless(lua: &Lua) -> mlua::Result<()> {
    let neo: Table = lua.globals().get("neo")?;
    let icons = lua.create_table()?;
    icons.set(
        "get",
        lua.create_function(|lua, (name, kind): (String, Option<String>)| {
            let tbl: Table = lua.named_registry_value(ICONS_REG)?;
            let (glyph, color) = lookup_icon(&tbl, &name, kind.as_deref())?;
            let out = lua.create_table()?;
            out.set("glyph", glyph)?;
            out.set("color", color)?;
            Ok(out)
        })?,
    )?;
    icons.set(
        "add",
        lua.create_function(|lua, overrides: Table| {
            let tbl: Table = lua.named_registry_value(ICONS_REG)?;
            for pair in overrides.pairs::<String, Table>() {
                let (key, spec) = pair?;
                let glyph: Option<String> = spec.get("glyph")?;
                let color = match spec.get::<Value>("color")? {
                    Value::Nil => None,
                    Value::String(s) => Some(s.to_str()?.to_string()),
                    Value::Integer(c) => Some(format!("#{:06x}", c as u32 & 0xff_ffff)),
                    _ => {
                        return Err(rt(
                            "neo.icons.add: color must be a #rrggbb string or integer",
                        ));
                    }
                };
                let entry = lua.create_table()?;
                if let Some(g) = glyph {
                    entry.set("glyph", g)?;
                }
                if let Some(c) = color {
                    entry.set("color", c)?;
                }
                tbl.set(key.to_lowercase(), entry)?;
            }
            Ok(())
        })?,
    )?;
    icons.set(
        "list",
        lua.create_function(|lua, ()| {
            let out = lua.create_table()?;
            for (name, glyph, rgb) in crate::core::devicons::ICONS {
                let e = lua.create_table()?;
                e.set("name", *name)?;
                e.set("glyph", *glyph)?;
                e.set("color", format!("#{:06x}", rgb & 0xff_ffff))?;
                out.push(e)?;
            }
            Ok(out)
        })?,
    )?;
    neo.set("icons", icons)?;
    Ok(())
}

fn read_icon_override(tbl: &Table, key: &str) -> Option<(Option<String>, Option<String>)> {
    let entry: Table = tbl.get::<Option<Table>>(key).ok()??;
    let g = entry.get::<Option<String>>("glyph").ok().flatten();
    let c = entry.get::<Option<String>>("color").ok().flatten();
    Some((g, c))
}

fn filetype_sample(ft: &str) -> &str {
    match ft {
        "rust" => "a.rs",
        "python" => "a.py",
        "lua" => "a.lua",
        "markdown" => "a.md",
        "javascript" => "a.js",
        "typescript" => "a.ts",
        "bash" | "sh" => "a.sh",
        "yaml" => "a.yml",
        "ruby" => "a.rb",
        "toml" => "a.toml",
        "json" => "a.json",
        "html" => "a.html",
        "css" => "a.css",
        "nix" => "a.nix",
        "c" => "a.c",
        "cpp" => "a.cpp",
        "go" => "a.go",
        "fish" => "a.fish",
        "xonsh" => "a.xsh",
        "mojo" => "a.mojo",
        "kdl" => "a.kdl",
        _ => ft,
    }
}

fn lookup_icon(tbl: &Table, name: &str, kind: Option<&str>) -> mlua::Result<(String, String)> {
    let lower = name.to_lowercase();
    let apply_ov = |key: &str, (dg, dc): (&str, u32)| -> (String, String) {
        let def_c = format!("#{dc:06x}");
        match read_icon_override(tbl, key) {
            Some((og, oc)) => (og.unwrap_or_else(|| dg.to_string()), oc.unwrap_or(def_c)),
            None => (dg.to_string(), def_c),
        }
    };
    match kind {
        Some("directory" | "dir") => {
            if let Some((og, oc)) =
                read_icon_override(tbl, &lower).or_else(|| read_icon_override(tbl, "directory"))
            {
                return Ok((
                    og.unwrap_or_else(|| crate::core::icons::folder(false, true).to_string()),
                    oc.unwrap_or_else(|| "#7aa2f7".to_string()),
                ));
            }
            Ok((
                crate::core::icons::folder(false, true).to_string(),
                "#7aa2f7".to_string(),
            ))
        }
        Some("extension") => Ok(apply_ov(&lower, devicon(&format!("_.{lower}")))),
        Some("filetype") => {
            let sample = filetype_sample(&lower);
            Ok(apply_ov(&lower, devicon(sample)))
        }
        None | Some("file") => {
            if let Some((og, oc)) = read_icon_override(tbl, &lower) {
                let (dg, dc) = devicon(&lower);
                return Ok((
                    og.unwrap_or_else(|| dg.to_string()),
                    oc.unwrap_or_else(|| format!("#{dc:06x}")),
                ));
            }
            let mut rest = lower.as_str();
            while let Some((_, ext)) = rest.split_once('.') {
                if let Some((og, oc)) = read_icon_override(tbl, ext) {
                    let (dg, dc) = devicon(&lower);
                    return Ok((
                        og.unwrap_or_else(|| dg.to_string()),
                        oc.unwrap_or_else(|| format!("#{dc:06x}")),
                    ));
                }
                rest = ext;
            }
            let (dg, dc) = devicon(&lower);
            Ok((dg.to_string(), format!("#{dc:06x}")))
        }
        Some(other) => Err(rt(format!(
            "neo.icons.get: unknown kind \"{other}\" (expected file, directory, extension, or filetype)"
        ))),
    }
}

struct JobOpts {
    cwd: Option<PathBuf>,
    stdin: Option<Vec<u8>>,
    stdin_open: bool,
    env: Vec<(String, String)>,
    timeout: Option<std::time::Duration>,
    on_stdout: Option<mlua::Function>,
    on_stderr: Option<mlua::Function>,
    on_exit: Option<mlua::Function>,
}

fn parse_job_opts(
    s: Option<&Session>,
    w: Option<WindowId>,
    opts: Option<&Table>,
) -> mlua::Result<JobOpts> {
    let Some(opts) = opts else {
        return Ok(JobOpts {
            cwd: None,
            stdin: None,
            stdin_open: false,
            env: Vec::new(),
            timeout: None,
            on_stdout: None,
            on_stderr: None,
            on_exit: None,
        });
    };
    let cwd = match opts.get::<Option<String>>("cwd")? {
        None => None,
        Some(p) => match (s, w) {
            (Some(s), Some(w)) => Some(s.resolve_path(w, std::path::Path::new(&p))),
            _ => {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    Some(pb)
                } else {
                    return Err(rt("cwd must be absolute while init.lua runs"));
                }
            }
        },
    };
    let (stdin, stdin_open) = match opts.get::<Value>("stdin")? {
        Value::Nil => (None, false),
        Value::Boolean(b) => (None, b),
        Value::String(s) => (Some(s.as_bytes().to_vec()), false),
        _ => return Err(rt("neo.job: stdin must be a string or boolean")),
    };
    let mut env = Vec::new();
    if let Some(tbl) = opts.get::<Option<Table>>("env")? {
        for pair in tbl.pairs::<String, String>() {
            env.push(pair?);
        }
    }
    let timeout = opts
        .get::<Option<u64>>("timeout_ms")?
        .map(std::time::Duration::from_millis);
    let on_stdout = opts.get::<Option<mlua::Function>>("on_stdout")?;
    let on_stderr = opts.get::<Option<mlua::Function>>("on_stderr")?;
    let on_exit = opts.get::<Option<mlua::Function>>("on_exit")?;
    Ok(JobOpts {
        cwd,
        stdin,
        stdin_open,
        env,
        timeout,
        on_stdout,
        on_stderr,
        on_exit,
    })
}

fn space_root(s: &Session, w: WindowId) -> mlua::Result<PathBuf> {
    let win = s.window(w).ok_or_else(|| rt("window closed"))?;
    Ok(s.space(win.space)
        .ok_or_else(|| rt("no space"))?
        .root
        .clone())
}

fn resolve_space_target(s: &Session, target: Value) -> mlua::Result<SpaceId> {
    match target {
        Value::Integer(n) => {
            let id = u64::try_from(n).map_err(|_| rt(format!("no space {n}")))?;
            Ok(SpaceId(id))
        }
        Value::String(name) => {
            let name = name.to_str()?;
            s.spaces()
                .find(|sp| sp.name == *name)
                .map(|sp| sp.id)
                .ok_or_else(|| rt(format!("no space \"{name}\"")))
        }
        _ => Err(rt("expected a space id or name")),
    }
}

fn pane_or_focus(s: &Session, w: WindowId, pane: Option<u64>) -> mlua::Result<PaneId> {
    let p = match pane {
        Some(p) => PaneId(p),
        None => s.window(w).ok_or_else(|| rt("window closed"))?.focus,
    };
    s.pane(p).ok_or_else(|| rt(format!("no pane {}", p.0)))?;
    Ok(p)
}

fn window_of_panel(s: &Session, id: PanelId) -> Option<WindowId> {
    s.windows_iter()
        .find(|w| w.layout.panel(id).is_some())
        .map(|w| w.id)
}

/// `id` as an item buffer, made one (empty) if it isn't yet.
fn item_buffer(s: &mut Session, id: u64) -> mlua::Result<BufferId> {
    let buf = BufferId(id);
    let b = s.buffer(buf).ok_or_else(|| rt(format!("no buffer {id}")))?;
    if b.items.is_none() {
        s.set_items(buf, Vec::new());
    }
    Ok(buf)
}

/// `{ cwd?, hidden?, ignored? }`; `cwd` is relative to the space root.
fn walk_opts(s: &Session, w: WindowId, opts: Option<&Table>) -> mlua::Result<WalkOpts> {
    let root = space_root(s, w)?;
    let get_bool = |k: &str| -> mlua::Result<bool> {
        Ok(match opts {
            Some(o) => o.get::<Option<bool>>(k)?.unwrap_or(false),
            None => false,
        })
    };
    let cwd = match opts {
        Some(o) => o.get::<Option<String>>("cwd")?,
        None => None,
    };
    let exclude: Vec<String> = match opts {
        Some(o) => match o.get::<Option<Table>>("exclude")? {
            Some(t) => t
                .sequence_values::<String>()
                .collect::<mlua::Result<Vec<String>>>()?,
            None => Vec::new(),
        },
        None => Vec::new(),
    };
    Ok(WalkOpts {
        cwd: cwd.map_or(root.clone(), |c| root.join(c)),
        hidden: get_bool("hidden")?,
        ignored: get_bool("ignored")?,
        exclude,
        filename_first: get_bool("filename_first")?,
        icons: s.window(w).is_some_and(|win| win.options.nerd_font),
    })
}

fn pos_from(v: Option<Table>) -> mlua::Result<Option<ItemPos>> {
    v.map(|p| {
        Ok(ItemPos {
            row: p.get(1)?,
            col: p.get(2)?,
        })
    })
    .transpose()
}

/// An item from `{ text | segments, file?, buf?, pos?, end_pos? }`.
fn item_from_lua(t: &Table, root: &std::path::Path) -> mlua::Result<Item> {
    let mut item = match t.get::<Option<Table>>("segments")? {
        Some(segs) => {
            let mut item = Item::plain("");
            for seg in segs.sequence_values::<Table>() {
                let seg = seg?;
                let text = one_line(&seg.get::<String>(1)?);
                let group: Option<String> = seg.get(2)?;
                let start = item.text.len() as u32;
                item.text.push_str(&text);
                if let Some(group) = group {
                    item.spans.push(Span {
                        start,
                        end: item.text.len() as u32,
                        group,
                    });
                }
            }
            item
        }
        None => Item::plain(
            &t.get::<Option<String>>("text")?
                .ok_or_else(|| rt("item needs text or segments"))?,
        ),
    };
    item.target = match (
        t.get::<Option<String>>("file")?,
        t.get::<Option<u64>>("buf")?,
    ) {
        (_, Some(b)) => Some(Target::Buffer(BufferId(b))),
        (Some(f), None) => Some(Target::Path(root.join(f))),
        (None, None) => None,
    };
    item.pos = pos_from(t.get("pos")?)?;
    item.end = pos_from(t.get("end_pos")?)?;
    Ok(item)
}

/// The Lua table of `item` (the one it came from, if any) with `text`,
/// `file`, `buf`, `pos` and `end_pos` filled in.
fn item_to_lua(lua: &Lua, buf: BufferId, item: &Item) -> mlua::Result<Table> {
    let original = match item.lua {
        Some(i) => lua
            .named_registry_value::<Table>(ITEMS)?
            .raw_get::<Option<Table>>(buf.0)?
            .map(|list| list.raw_get::<Option<Table>>(i))
            .transpose()?
            .flatten(),
        None => None,
    };
    let t = match original {
        Some(t) => t,
        None => lua.create_table()?,
    };
    t.set("text", item.text.as_str())?;
    match &item.target {
        Some(Target::Path(p)) => t.set("file", p.display().to_string())?,
        Some(Target::Buffer(b)) => t.set("buf", b.0)?,
        None => {}
    }
    let pos = |p: ItemPos| lua.create_sequence_from([p.row, p.col]);
    if let Some(p) = item.pos {
        t.set("pos", pos(p)?)?;
    }
    if let Some(p) = item.end {
        t.set("end_pos", pos(p)?)?;
    }
    Ok(t)
}

/// A dimension: below 1 a fraction, else cells.
fn dim(v: f64) -> Dim {
    if v < 1.0 {
        Dim::Frac(v as f32)
    } else {
        Dim::Cells(v.min(u16::MAX as f64) as u16)
    }
}

/// One leaf of a `neo.win.open` spec, checked before any pane is made.
struct Leaf {
    buf: BufferId,
    name: Option<String>,
    title: Option<String>,
    input: bool,
    hidden: bool,
}

enum Node {
    Leaf(Leaf),
    Box(Axis, Vec<Node>),
    /// A child with a `weight` (relative share of its box).
    Weighted(f32, Box<Node>),
}

fn parse_box(s: &Session, t: &Table) -> mlua::Result<Node> {
    let axis = match t.get::<Option<String>>("box")?.as_deref() {
        None | Some("row") => Axis::Row,
        Some("column") => Axis::Column,
        Some(other) => return Err(rt(format!("unknown box \"{other}\""))),
    };
    let mut children = Vec::new();
    for c in t.sequence_values::<Table>() {
        let c = c?;
        let nested = c.contains_key("box")? || c.raw_len() > 0;
        let weight: Option<f32> = c.get("weight")?;
        if weight.is_some_and(|w| !(w > 0.0 && w.is_finite())) {
            return Err(rt("weight must be a positive number"));
        }
        let node = if nested {
            parse_box(s, &c)?
        } else {
            let id: u64 = c
                .get::<Option<u64>>("buf")?
                .ok_or_else(|| rt("each pane needs a buf"))?;
            if s.buffer(BufferId(id)).is_none() {
                return Err(rt(format!("no buffer {id}")));
            }
            Node::Leaf(Leaf {
                buf: BufferId(id),
                name: c.get("name")?,
                title: c.get("title")?,
                input: c.get::<Option<bool>>("input")?.unwrap_or(false),
                hidden: c.get::<Option<bool>>("hidden")?.unwrap_or(false),
            })
        };
        children.push(match weight {
            Some(w) => Node::Weighted(w, Box::new(node)),
            None => node,
        });
    }
    if children.is_empty() {
        return Err(rt("a box needs at least one pane"));
    }
    Ok(Node::Box(axis, children))
}

/// Makes the panes of `node`; records names, the input pane and hidden ones.
fn build(s: &mut Session, node: Node, made: &mut Made) -> Tree {
    match node {
        Node::Leaf(l) => {
            let p = s.new_pane(l.buf);
            s.pane_mut(p).expect("new pane").title = l.title;
            if let Some(n) = l.name {
                made.names.push((n, p));
            }
            if l.input {
                made.input.get_or_insert(p);
            }
            if l.hidden {
                made.hidden.push(p);
            }
            made.order.push(p);
            Tree::Pane(p)
        }
        Node::Box(axis, children) => Tree::Split(
            axis,
            children.into_iter().map(|c| build(s, c, made)).collect(),
        ),
        Node::Weighted(w, n) => Tree::Sized(w, Box::new(build(s, *n, made))),
    }
}

#[derive(Default)]
struct Made {
    names: Vec<(String, PaneId)>,
    input: Option<PaneId>,
    hidden: Vec<PaneId>,
    order: Vec<PaneId>,
}

/// `neo.win.open(spec)` → `{ id, panes = { [name] = pane } }`.
fn open_panel(lua: &Lua, s: &mut Session, w: WindowId, spec: &Table) -> mlua::Result<Table> {
    let float: Option<Table> = spec.get("float")?;
    let dock: Option<String> = spec.get("dock")?;
    let place = match (&float, dock.as_deref()) {
        (Some(_), Some(_)) => return Err(rt("float and dock are exclusive")),
        (None, None) => return Err(rt("float or dock required")),
        (Some(f), None) => Place::Float {
            width: dim(f.get::<Option<f64>>("width")?.unwrap_or(0.8)),
            height: dim(f.get::<Option<f64>>("height")?.unwrap_or(0.8)),
            row: f.get::<Option<f64>>("row")?.map(dim),
            col: f.get::<Option<f64>>("col")?.map(dim),
        },
        (None, Some(edge)) => Place::Dock {
            edge: match edge {
                "left" => Edge::Left,
                "right" => Edge::Right,
                "top" => Edge::Top,
                "bottom" => Edge::Bottom,
                other => return Err(rt(format!("unknown dock \"{other}\""))),
            },
            size: dim(spec.get::<Option<f64>>("size")?.unwrap_or(0.3)),
        },
    };
    let node = parse_box(s, spec)?;
    let mut made = Made::default();
    let tree = build(s, node, &mut made);
    let enter: Option<String> = spec.get("enter")?;
    let focus = enter
        .and_then(|n| made.names.iter().find(|(m, _)| *m == n).map(|(_, p)| *p))
        .unwrap_or(made.order[0]);
    let border = spec
        .get::<Option<bool>>("border")?
        .unwrap_or(float.is_some());
    let panel = PanelSpec {
        place,
        border,
        title: spec.get("title")?,
        input: made.input,
        tree,
    };
    let backdrop = spec
        .get::<Option<bool>>("backdrop")?
        .unwrap_or(float.is_some());
    let id = s.open_panel(w, panel, focus);
    if let Some(p) = s.window_mut(w).and_then(|x| x.layout.panel_mut(id)) {
        p.hidden.extend(made.hidden.iter().copied());
        p.backdrop = backdrop && p.is_float();
    }
    let out = lua.create_table()?;
    out.set("id", id.0)?;
    let panes = lua.create_table()?;
    for (n, p) in &made.names {
        panes.set(n.as_str(), p.0)?;
    }
    out.set("panes", panes)?;
    Ok(out)
}

/// Buffer `id`, the focused one for 0; an error if it doesn't exist.
fn resolve_buf(s: &Session, w: WindowId, id: u64) -> mlua::Result<BufferId> {
    let b = match id {
        0 => focused_buf_id(s, w)?,
        id => BufferId(id),
    };
    s.buffer(b)
        .map(|_| b)
        .ok_or_else(|| rt(format!("no buffer {id}")))
}

/// `neo.buf.lines`: rows `[first, last)` of buffer `id` (0: focused),
/// clamped; all of them by default. `neo.lines` is `id` 0.
pub(super) fn buf_lines(
    lua: &Lua,
    s: &Session,
    w: WindowId,
    id: u64,
    first: Option<usize>,
    last: Option<usize>,
) -> mlua::Result<Table> {
    let t = &s.buffer(resolve_buf(s, w, id)?).expect("resolved").text;
    let out = lua.create_table()?;
    let last = last.unwrap_or(usize::MAX).min(t.len_lines());
    for row in first.unwrap_or(0).min(last)..last {
        out.push(
            t.slice(text::line_start(t, row)..text::line_end(t, row))
                .to_string(),
        )?;
    }
    Ok(out)
}

/// The chars of rows `[first, last)` (all rows by default; clamped).
fn row_chars(t: &ropey::Rope, first: Option<usize>, last: Option<usize>) -> std::ops::Range<usize> {
    let row = |r: usize| match r >= t.len_lines() {
        true => t.len_chars() + 1,
        false => t.line_to_char(r),
    };
    row(first.unwrap_or(0))..last.map_or(usize::MAX, row)
}

#[cfg(test)]
mod tests {
    use crate::core::action::Action::EvalLua;
    use crate::core::action::tests::{Fx, fx};
    use crate::core::ids::PaneId;
    use crate::core::key::Key;
    use crate::core::selection::Range;

    fn lua(f: &mut Fx, code: &str) -> Result<(), String> {
        f.s.apply(f.w, EvalLua(code.to_string()))
            .map_err(|e| e.to_string())
    }

    /// Runs `code` and returns the global `out` as text.
    fn out(f: &mut Fx, code: &str) -> String {
        lua(f, &format!("{code}; neo.notify(tostring(out))")).unwrap();
        f.message().unwrap().text
    }

    #[test]
    fn win_open_float_and_close() {
        let mut f = fx(80, 24);
        let origin = f.focus();
        lua(
            &mut f,
            "local a = neo.buf.create{ lines = {'a'} }
             local b = neo.buf.create{ lines = {'b'}, name = 'B' }
             W = neo.win.open{ float = { width = 0.5, height = 10 }, title = 'T',
                 { buf = a, name = 'a' }, { buf = b, name = 'b', title = 'bee' },
                 enter = 'b' }",
        )
        .unwrap();
        let b_pane = out(&mut f, "out = W.panes.b").parse::<u64>().unwrap();
        assert_eq!(f.focus(), PaneId(b_pane));
        assert_eq!(f.text(), "b");
        assert_eq!(f.win().layout.panels().len(), 1);
        assert_eq!(out(&mut f, "out = neo.win.valid(W.id)"), "true");
        assert_eq!(out(&mut f, "out = neo.win.current() == W.panes.b"), "true");
        lua(&mut f, "neo.win.focus(W.panes.a)").unwrap();
        assert_eq!(f.text(), "a");
        lua(&mut f, "neo.win.close(W.id)").unwrap();
        assert_eq!(f.focus(), origin);
        assert_eq!(out(&mut f, "out = neo.win.valid(W.id)"), "false");
        assert!(f.s.pane(PaneId(b_pane)).is_none());
    }

    #[test]
    fn win_open_dock_with_size_and_hidden() {
        let mut f = fx(80, 24);
        lua(
            &mut f,
            "local a = neo.buf.create{}
             W = neo.win.open{ dock = 'left', size = 30, box = 'column',
                 { buf = a, name = 'a' }, { buf = a, name = 'p', hidden = true } }",
        )
        .unwrap();
        let win = f.win();
        let rects = win.layout.rects(f.s.window_area(f.w));
        let a = rects.iter().find(|(p, _)| *p == f.focus()).unwrap().1;
        assert_eq!((a.x, a.width, a.height), (0, 30, 24));
        assert_eq!(rects.len(), 2, "the hidden pane takes no space");
        lua(&mut f, "neo.win.hide(W.panes.p, false)").unwrap();
        let win = f.win();
        assert_eq!(win.layout.rects(f.s.window_area(f.w)).len(), 3);
    }

    #[test]
    fn buf_keys_bind_in_that_buffer_only() {
        let mut f = fx(80, 24);
        f.open_text("x");
        lua(
            &mut f,
            "B = neo.buf.create{ lines = {'one', 'two'} }
             neo.buf.keys(B, 'normal', 'q', function() neo.notify('hit') end)
             neo.buf.keys(B, 'normal', 'Z', 'move_file_end')
             neo.open(B)",
        )
        .unwrap();
        f.s.handle_key(f.w, Key::char('q'));
        assert_eq!(f.message().unwrap().text, "hit");
        f.s.handle_key(f.w, Key::char('Z'));
        assert_eq!(f.sel().primary().cursor(), 6);
        assert_eq!(
            lua(&mut f, "neo.buf.keys(B, 'visual', 'q', false)").unwrap_err(),
            "lua: unknown mode \"visual\""
        );
    }

    #[test]
    fn items_set_current_selected_query_count() {
        let mut f = fx(80, 24);
        lua(
            &mut f,
            "B = neo.buf.create{ readonly = true }
             neo.items.set(B, {
               { text = 'alpha', extra = 1, file = 'a.txt', pos = {2, 3} },
               { segments = { {'be', 'PickerDir'}, {'ta'} }, extra = 2 },
               { text = 'gamma' } })
             neo.open(B)",
        )
        .unwrap();
        assert_eq!(f.text(), "alpha\nbeta\ngamma");
        let root = f._tmp.path().join("proj");
        assert_eq!(
            out(
                &mut f,
                "local c = neo.items.current(); out = c.extra .. c.file .. c.pos[1] .. c.pos[2]"
            ),
            format!("1{}23", root.join("a.txt").display())
        );
        f.s.handle_key(f.w, Key::char('x'));
        f.s.handle_key(f.w, Key::char('C'));
        assert_eq!(
            out(
                &mut f,
                "local s = neo.items.selected(); out = #s .. s[2].extra .. s[2].text"
            ),
            "22beta"
        );
        lua(&mut f, "neo.items.query(B, 'gm')").unwrap();
        assert_eq!(f.text(), "gamma");
        assert_eq!(
            out(
                &mut f,
                "local s, t, r = neo.items.count(B); out = s .. t .. tostring(r)"
            ),
            "13false"
        );
        assert_eq!(out(&mut f, "out = neo.items.query(B)"), "gm");
        assert!(lua(&mut f, "neo.items.set(B, { { extra = 1 } })").is_err());
    }

    #[test]
    fn items_finders_start_from_lua() {
        let mut f = fx(80, 24);
        lua(
            &mut f,
            "B = neo.buf.create{}
             neo.items.files(B, { hidden = true })",
        )
        .unwrap();
        let job = f.s.take_finder_spawns().pop().unwrap();
        let crate::finder::FinderSpec::Files(walk) = job.spec else {
            panic!("files")
        };
        assert!(walk.hidden && !walk.ignored);
        assert_eq!(walk.cwd, f._tmp.path().join("proj"));
        lua(&mut f, "neo.items.grep(B, { live = true, pattern = 'x' })").unwrap();
        let job = f.s.take_finder_spawns().pop().unwrap();
        assert!(
            matches!(job.spec, crate::finder::FinderSpec::Grep { pattern, .. } if pattern == "x")
        );
        assert!(lua(&mut f, "neo.items.grep(B, {})").is_err());
    }

    #[test]
    fn open_puts_cursor_and_pushes_a_jump() {
        let mut f = fx(80, 24);
        f.open_text("start");
        let first = f.buffer_of(f.focus());
        let p = f._tmp.path().join("proj/o.txt");
        std::fs::write(&p, "ab\ncdef\n").unwrap();
        lua(&mut f, "neo.open('o.txt', { 1, 2 })").unwrap();
        assert_eq!(f.text(), "ab\ncdef\n");
        assert_eq!(f.sel().primary(), Range::new(5, 6));
        f.do_(crate::core::action::Action::JumpBackward);
        assert_eq!(f.buffer_of(f.focus()), first);
    }

    #[test]
    fn buffers_and_bad_specs() {
        let mut f = fx(80, 24);
        f.open_text("x");
        assert_eq!(
            out(
                &mut f,
                "local b = neo.buffers()[#neo.buffers()]; out = b.name .. tostring(b.current)"
            ),
            "f.txttrue"
        );
        let err = |f: &mut Fx, code: &str| lua(f, code).unwrap_err();
        assert_eq!(
            err(&mut f, "neo.win.open{ float = {} }"),
            "lua: a box needs at least one pane"
        );
        assert_eq!(
            err(
                &mut f,
                "neo.win.open{ float = {}, dock = 'left', { buf = 1 } }"
            ),
            "lua: float and dock are exclusive"
        );
        assert_eq!(
            err(&mut f, "neo.win.open{ { buf = 1 } }"),
            "lua: float or dock required"
        );
        assert_eq!(
            err(&mut f, "neo.win.open{ float = {}, { buf = 999 } }"),
            "lua: no buffer 999"
        );
        assert_eq!(
            err(&mut f, "neo.win.focus(999)"),
            "lua: no pane 999 in this window"
        );
    }

    #[test]
    fn explorer_open_reveal_and_options() {
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/x.rs"), "").unwrap();
        std::fs::write(root.join(".dot"), "").unwrap();
        let a = out(&mut f, "out = neo.explorer.open()");
        assert_eq!(a, out(&mut f, "out = neo.explorer.open('.')"));
        let e = lua(&mut f, "neo.explorer.open('nope')").unwrap_err();
        assert!(e.contains("not a directory"), "{e}");
        lua(
            &mut f,
            &format!("neo.open({a}); neo.explorer.reveal(neo.win.current(), 'src/x.rs')"),
        )
        .unwrap();
        let line = |f: &Fx| {
            let t = f.text();
            let row = t[..f.sel().primary().cursor()].matches('\n').count();
            t.lines().nth(row).unwrap().to_string()
        };
        assert!(line(&f).starts_with("    x.rs /"), "{}", f.text());
        assert_eq!(out(&mut f, "out = neo.explorer.options().hidden"), "false");
        lua(&mut f, "neo.explorer.options{ hidden = true }").unwrap();
        assert_eq!(out(&mut f, "out = neo.explorer.options().hidden"), "true");
        assert!(f.text().contains("  .dot /"), "{}", f.text());
        assert_eq!(out(&mut f, "out = neo.explorer.options().preview"), "main");
        lua(
            &mut f,
            "neo.explorer.options{ classify = false, collapse = false, preview = 'float' }",
        )
        .unwrap();
        let o = "local o = neo.explorer.options(); out = tostring(o.classify) .. tostring(o.collapse) .. o.preview";
        assert_eq!(out(&mut f, o), "falsefalsefloat");
        lua(&mut f, "neo.explorer.options{ preview = false }").unwrap();
        assert_eq!(
            out(&mut f, "out = tostring(neo.explorer.options().preview)"),
            "false"
        );
        let e = lua(&mut f, "neo.explorer.options{ preview = 'side' }").unwrap_err();
        assert!(e.contains("preview must be"), "{e}");
        // A private explorer is this window's own.
        let mine = out(&mut f, "out = neo.explorer.open('.', { private = true })");
        assert_ne!(mine, a);
        assert_eq!(
            mine,
            out(&mut f, "out = neo.explorer.open('.', { private = true })")
        );
        assert_eq!(a, out(&mut f, "out = neo.explorer.open('.')"));
        assert_eq!(out(&mut f, "out = neo.window()"), f.w.0.to_string());
    }

    #[test]
    fn lua_buf_delete_and_buffers_picker_work_on_any_buffer() {
        let mut f = fx(80, 24);
        f.s.set_system_runtime(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/runtime"
        )));
        let cfg = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        f.s.load_config(cfg);
        assert!(f.s.runtime_errors.is_empty(), "{:?}", f.s.runtime_errors);

        let root = f._tmp.path().join("proj");
        std::fs::write(root.join("a.txt"), "alpha\n").unwrap();
        std::fs::write(root.join("b.txt"), "beta\n").unwrap();

        lua(&mut f, "neo.open('a.txt')").unwrap();
        let buf_a = f.buffer_of(f.focus());
        lua(&mut f, "neo.open('b.txt')").unwrap();
        let buf_b = f.buffer_of(f.focus());
        f.s.handle_key(f.w, Key::char('i'));
        f.s.handle_key(f.w, Key::char('!'));
        f.s.handle_key(
            f.w,
            Key {
                code: crate::core::key::KeyCode::Esc,
                mods: Default::default(),
            },
        );
        assert!(f.s.buffer(buf_b).unwrap().modified());

        // `neo.buf.delete` refuses modified buffer without `{ force = true }` and
        // succeeds on clean/shown buffers, replacing missing ids gracefully.
        let err = lua(&mut f, &format!("neo.buf.delete({})", buf_b.0)).unwrap_err();
        assert!(err.contains("unsaved changes: b.txt"), "{err}");
        assert!(f.s.buffer(buf_b).is_some());

        // Open `space b` buffers picker (cursor starts on `a.txt`).
        for k in crate::core::keyparse::parse_keys("space b").unwrap() {
            f.s.handle_key(f.w, k);
        }
        assert_eq!(f.win().layout.panels().len(), 1);
        f.s.update_items();
        f.s.handle_key(
            f.w,
            Key {
                code: crate::core::key::KeyCode::Esc,
                mods: Default::default(),
            },
        );

        // Row 1 is `a.txt` (currently previewed); delete it with `d` -> preview clears cleanly,
        // picker stays open and refreshes list.
        f.s.handle_key(f.w, Key::char('d'));
        assert!(f.s.buffer(buf_a).is_none());
        assert_eq!(f.win().layout.panels().len(), 1);
        assert!(!f.text().contains("a.txt"));

        // Remaining row is `b.txt` (modified): `d` notifies unsaved error, `D` force deletes it!
        f.s.handle_key(f.w, Key::char('d'));
        assert!(
            f.message()
                .is_some_and(|m| m.error && m.text.contains("unsaved changes"))
        );
        assert!(f.s.buffer(buf_b).is_some());

        f.s.handle_key(f.w, Key::char('D'));
        assert!(f.s.buffer(buf_b).is_none());
        assert_eq!(f.win().layout.panels().len(), 1);

        // Close picker -> tiled pane cleanly shows `[scratch]` fallback.
        f.s.handle_key(f.w, Key::char('q'));
        assert!(f.win().layout.panels().is_empty());
        assert_eq!(
            f.s.buffer(f.buffer_of(f.focus())).unwrap().display_name(),
            "[scratch]"
        );

        // `neo.buf.delete` on missing id is a no-op; works on shown clean file too.
        lua(&mut f, &format!("neo.buf.delete({})", buf_b.0)).unwrap();
        lua(&mut f, "neo.open('a.txt')").unwrap();
        let buf_a2 = f.buffer_of(f.focus());
        lua(
            &mut f,
            &format!("neo.buf.delete({}, {{ force = false }})", buf_a2.0),
        )
        .unwrap();
        assert!(f.s.buffer(buf_a2).is_none());
    }

    #[test]
    fn spaces_list_switch_open_and_close() {
        let mut f = fx(80, 24);
        let root_a = f._tmp.path().join("proj");
        let root_b = f._tmp.path().join("other");
        let root_c = f._tmp.path().join("third");
        std::fs::create_dir_all(root_b.join(".git")).unwrap();
        std::fs::create_dir_all(root_c.join(".git")).unwrap();
        std::fs::write(root_b.join("b.txt"), "beta\n").unwrap();
        let wb =
            f.s.attach(&root_b, &crate::core::session::SpaceRequest::Auto, 80, 24);
        f.s.open_file(wb, &root_b.join("b.txt")).unwrap();
        f.s.detach(wb);

        // `neo.spaces()` inspects all spaces and fields.
        assert_eq!(
            out(
                &mut f,
                "local ss = neo.spaces(); out = #ss .. ':' .. ss[1].name .. ':' .. tostring(ss[1].current) .. ':' .. ss[2].name .. ':' .. tostring(ss[2].current)"
            ),
            "2:proj:true:other:false"
        );

        // Switching within a Lua chunk updates subsequent `neo.window()`, `neo.cwd()`, and `neo.notify(...)`.
        let sb = f.s.spaces().find(|sp| sp.name == "other").unwrap().id.0;
        lua(
            &mut f,
            &format!(
                "local nw = neo.space.switch({sb}); neo.notify(nw .. ':' .. neo.window() .. ':' .. neo.cwd())"
            ),
        )
        .unwrap();
        let win_b_msg =
            f.s.window(wb)
                .unwrap()
                .message
                .as_ref()
                .unwrap()
                .text
                .clone();
        assert_eq!(
            win_b_msg,
            format!(
                "{}:{}:{}",
                wb.0,
                wb.0,
                root_b.canonicalize().unwrap().display()
            )
        );

        // Sync test harness `f.w` and verify `neo.space.switch` by name back to `proj`.
        for (_, to) in f.s.take_window_switches() {
            f.w = to;
        }
        assert_eq!(f.w, wb);
        let back = {
            lua(
                &mut f,
                "out = neo.space.switch('proj'); neo.notify(tostring(out))",
            )
            .unwrap();
            for (_, to) in f.s.take_window_switches() {
                f.w = to;
            }
            f.message().unwrap().text
        };
        assert_eq!(back, f.w.0.to_string());
        assert_eq!(
            f.s.space(f.win().space).unwrap().root,
            root_a.canonicalize().unwrap()
        );

        // `neo.space.open` opens a new workspace with optional name.
        lua(
            &mut f,
            &format!(
                "neo.space.open({:?}, {{ name = 'custom' }})",
                root_c.display().to_string()
            ),
        )
        .unwrap();
        for (_, to) in f.s.take_window_switches() {
            f.w = to;
        }
        assert_eq!(f.s.space(f.win().space).unwrap().name, "custom");

        // `neo.space.close` no-ops on missing/negative ids, errors on missing name, closes valid space.
        lua(&mut f, "neo.space.close(-1); neo.space.close(9999)").unwrap();
        assert!(lua(&mut f, "neo.space.close('nope')").is_err());
        assert!(lua(&mut f, "neo.space.switch(-1)").is_err());
        assert!(lua(&mut f, "neo.space.switch('nope')").is_err());
        lua(&mut f, "neo.space.close('other')").unwrap();
        assert!(f.s.spaces().all(|sp| sp.name != "other"));

        // Closing current workspace switches to remaining workspace (`proj`).
        lua(&mut f, "neo.space.close('custom')").unwrap();
        for (_, to) in f.s.take_window_switches() {
            f.w = to;
        }
        assert_eq!(f.s.space(f.win().space).unwrap().name, "proj");
        assert!(lua(&mut f, "neo.space.close('proj')").is_err());
    }

    #[test]
    fn lua_job_queue_and_icons_work() {
        let mut f = fx(80, 24);
        lua(
            &mut f,
            r#"
            _G.job_res = nil
            local jid = neo.job({"echo", "hi"}, { stdin = "in\n", timeout_ms = 500 }, function(res)
                _G.job_res = res
            end)
            assert(type(jid) == "number" and jid > 0)
            "#,
        )
        .unwrap();
        let spawns = f.s.take_job_spawns();
        assert_eq!(spawns.len(), 1);
        assert_eq!(spawns[0].cmd, ["echo", "hi"]);
        assert_eq!(spawns[0].stdin.as_deref(), Some(b"in\n".as_slice()));
        f.s.job_done(
            spawns[0].id,
            crate::core::session::JobResult {
                status: 0,
                stdout: b"hi\n".to_vec(),
                stderr: b"".to_vec(),
                timed_out: false,
                error: None,
            },
        );
        lua(
            &mut f,
            r##"
            assert(_G.job_res and _G.job_res.status == 0 and _G.job_res.stdout == "hi\n")
            local lua_ic = neo.icons.get("init.lua")
            assert(type(lua_ic.glyph) == "string" and lua_ic.color:match("^#%x%x%x%x%x%x$"))
            local dir_ic = neo.icons.get("src", "directory")
            assert(#dir_ic.glyph > 0)
            neo.icons.add({ ["mycustom.ext"] = { glyph = "Z", color = "#123456" } })
            local ov = neo.icons.get("mycustom.ext")
            assert(ov.glyph == "Z" and ov.color == "#123456")
            "##,
        )
        .unwrap();
    }

    #[test]
    fn space_e_reveals_current_file_and_picker_uses_capital_f_for_filter() {
        let mut f = fx(80, 24);
        f.s.set_system_runtime(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/runtime"
        )));
        let cfg = f._tmp.path().join("cfg");
        let root = f._tmp.path().join("proj");
        let outside = f._tmp.path().join("outside");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join(".config")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("src/deep/mod.rs"), "").unwrap();
        std::fs::write(root.join(".config/secret.toml"), "").unwrap();
        std::fs::write(outside.join("ext.txt"), "hi").unwrap();
        f.s.load_config(cfg);

        let cur_line = |f: &Fx| {
            let b = f.buffer_of(f.focus());
            let t = &f.s.buffer(b).unwrap().text;
            let row = t.char_to_line(f.sel().primary().cursor().min(t.len_chars()));
            t.line(row).to_string()
        };

        // 1. Nested file is revealed on `space e`.
        lua(&mut f, "neo.open('src/deep/mod.rs')").unwrap();
        for k in crate::core::keyparse::parse_keys("space e").unwrap() {
            f.s.handle_key(f.w, k);
        }
        assert!(cur_line(&f).contains("mod.rs /"), "{}", cur_line(&f));

        // Setting a filter and toggling closed/open still clears the filter and reveals the file.
        f.s.handle_key(f.w, Key::char('F'));
        assert!(f.win().prompt.is_some());
        f.s.handle_key(f.w, Key::char('x'));
        f.s.handle_key(
            f.w,
            Key {
                code: crate::core::key::KeyCode::Enter,
                mods: Default::default(),
            },
        );
        for k in crate::core::keyparse::parse_keys("space e space e").unwrap() {
            f.s.handle_key(f.w, k);
        }
        assert!(cur_line(&f).contains("mod.rs /"), "{}", cur_line(&f));
        for k in crate::core::keyparse::parse_keys("space e").unwrap() {
            f.s.handle_key(f.w, k);
        }

        // 2. Hidden dotfile is automatically revealed on `space e`.
        lua(&mut f, "neo.open('.config/secret.toml')").unwrap();
        for k in crate::core::keyparse::parse_keys("space e").unwrap() {
            f.s.handle_key(f.w, k);
        }
        assert!(cur_line(&f).contains("secret.toml /"), "{}", cur_line(&f));
        for k in crate::core::keyparse::parse_keys("space e").unwrap() {
            f.s.handle_key(f.w, k);
        }

        // 3. File outside `space.root` opens explorer at its parent and reveals it.
        f.s.open_file(f.w, &outside.join("ext.txt")).unwrap();
        for k in crate::core::keyparse::parse_keys("space e").unwrap() {
            f.s.handle_key(f.w, k);
        }
        assert!(cur_line(&f).contains("ext.txt /"), "{}", cur_line(&f));
        for k in crate::core::keyparse::parse_keys("space e").unwrap() {
            f.s.handle_key(f.w, k);
        }

        // 4. Picker list: `f` triggers flash (`⚡`), `F` focuses the filter prompt.
        for k in crate::core::keyparse::parse_keys("space b").unwrap() {
            f.s.handle_key(f.w, k);
        }
        f.s.handle_key(
            f.w,
            Key {
                code: crate::core::key::KeyCode::Esc,
                mods: Default::default(),
            },
        );
        f.s.handle_key(f.w, Key::char('f'));
        assert!(f.win().prompt.is_none());
        assert!(f.message().is_some_and(|m| m.text.contains("⚡")));
        f.s.handle_key(
            f.w,
            Key {
                code: crate::core::key::KeyCode::Esc,
                mods: Default::default(),
            },
        );
        f.s.handle_key(f.w, Key::char('F'));
        assert!(f.win().prompt.is_some());
    }

    #[test]
    fn extmark_lua_api_sets_reads_clears_and_maps_across_edits() {
        let mut f = fx(80, 24);
        f.open_text("alpha\nbeta\ngamma\n");
        lua(
            &mut f,
            r#"
            local ns1 = neo.api.create_namespace("ext1")
            local ns2 = neo.api.create_namespace("ext2")
            local m1 = neo.buf.set_extmark(0, ns1, 0, 1, {
                end_col = 4,
                hl_group = "Search",
                priority = 100,
                sign_text = "!",
                sign_hl_group = "DiagnosticError",
                number_hl_group = "DiagnosticWarn",
                line_hl_group = "CursorLine",
                virt_text = { { "note", "Comment" }, { "!" } },
            })
            local m2 = neo.buf.set_extmark(0, ns2, 2, 0, { end_row = 2, end_col = 5 })
            assert(m1 == 1 and m2 == 2)
            -- Replacing by id moves and keeps id.
            local r1 = neo.buf.set_extmark(0, ns1, 1, 1, { id = m1, end_col = 3, hl_group = "Search" })
            assert(r1 == m1)
            local got = neo.buf.get_extmarks(0, ns1)
            assert(#got == 1 and got[1].id == m1 and got[1].row == 1 and got[1].col == 1 and got[1].end_col == 3)
            -- ns=0 returns all namespaces; [first, last) filters by start row.
            local all = neo.buf.get_extmarks(0, 0)
            assert(#all == 2)
            local slice = neo.buf.get_extmarks(0, 0, 2, 3)
            assert(#slice == 1 and slice[1].id == m2)
            -- Edit before mark moves it through ChangeSet.
            neo.buf.edit(0, { { start_row = 1, start_col = 0, end_row = 1, end_col = 0, text = "XX" } })
            local moved = neo.buf.get_extmarks(0, ns1)
            assert(moved[1].col == 3 and moved[1].end_col == 5)
            -- clear_namespace and del_extmark.
            neo.buf.clear_namespace(0, ns1, 0, 1)
            assert(#neo.buf.get_extmarks(0, ns1) == 1)
            assert(neo.buf.del_extmark(0, ns1, m1) == true)
            assert(neo.buf.del_extmark(0, ns1, m1) == false)
            assert(#neo.buf.get_extmarks(0, ns1) == 0)
            assert(#neo.buf.get_extmarks(0, ns2) == 1)
            neo.buf.clear_namespace(0, 0)
            assert(#neo.buf.get_extmarks(0, 0) == 0)
            -- buf.lines(0) reads focused buffer.
            local lines = neo.buf.lines(0, 0, 2)
            assert(#lines == 2 and lines[1] == "alpha" and lines[2] == "XXbeta")
            "#,
        )
        .unwrap();

        assert!(
            lua(
                &mut f,
                "local ns = neo.api.create_namespace('e'); neo.buf.set_extmark(0, ns, 0, 2, { end_col = 1 })"
            )
            .is_err()
        );
        assert!(
            lua(
                &mut f,
                "local ns = neo.api.create_namespace('e'); neo.buf.set_extmark(0, ns, 0, 0, { sign_text = '' })"
            )
            .is_err()
        );
        assert!(
            lua(
                &mut f,
                "local ns = neo.api.create_namespace('e'); neo.buf.set_extmark(0, ns, 0, 0, { sign_text = 'abc' })"
            )
            .is_err()
        );
        // Wide char (2 cells) is accepted; 2 wide chars (4 cells) rejected.
        assert!(
            lua(
                &mut f,
                "local ns = neo.api.create_namespace('e'); neo.buf.set_extmark(0, ns, 0, 0, { sign_text = '界' })"
            )
            .is_ok()
        );
        assert!(
            lua(
                &mut f,
                "local ns = neo.api.create_namespace('e'); neo.buf.set_extmark(0, ns, 0, 0, { sign_text = '界x' })"
            )
            .is_err()
        );
        // Right signs (the git column) are 1 cell; sign_pos is left or right.
        for (pos, text, ok) in [
            ("right", "|", true),
            ("right", "界", false),
            ("right", "ab", false),
            ("left", "ab", true),
            ("middle", "|", false),
        ] {
            let code = format!(
                "local ns = neo.api.create_namespace('e'); neo.buf.set_extmark(0, ns, 0, 0, {{ sign_text = '{text}', sign_pos = '{pos}' }})"
            );
            assert_eq!(lua(&mut f, &code).is_ok(), ok, "{pos} {text}");
        }
        let marks = f.s.buffer(f.buffer_of(f.focus())).unwrap().extmarks.all();
        assert!(
            marks
                .iter()
                .any(|m| m.sign_right && m.sign.as_deref() == Some("|"))
        );
        assert!(
            marks
                .iter()
                .any(|m| !m.sign_right && m.sign.as_deref() == Some("ab"))
        );
    }

    #[test]
    fn lua_streaming_job_callbacks_and_stdin() {
        let mut f = fx(80, 24);
        assert!(lua(&mut f, "neo.system({'true'}, { stdin = true })").is_err());
        assert!(lua(&mut f, "neo.job({'true'}, {})").is_err());

        lua(
            &mut f,
            r#"
            _G.chunks = { out = {}, err = {} }
            _G.done = nil
            _G.sjid = neo.job({'cat'}, {
                stdin = true,
                on_stdout = function(chunk) table.insert(_G.chunks.out, chunk) end,
                on_stderr = function(chunk) table.insert(_G.chunks.err, chunk) end,
                on_exit = function(res) _G.done = res end,
            })
            assert(neo.job_write(_G.sjid, "alpha\n"))
            assert(neo.job_write(_G.sjid, "beta\n"))
            assert(neo.job_close_stdin(_G.sjid))
            "#,
        )
        .unwrap();

        let spawns = f.s.take_job_spawns();
        assert_eq!(spawns.len(), 1);
        assert!(spawns[0].stdin_open);
        assert!(spawns[0].stream_stdout);
        assert!(spawns[0].stream_stderr);
        let jid = spawns[0].id;
        assert_eq!(
            f.s.take_job_outbox(),
            vec![
                crate::core::session::JobOut::Write {
                    id: jid,
                    bytes: b"alpha\n".to_vec(),
                },
                crate::core::session::JobOut::Write {
                    id: jid,
                    bytes: b"beta\n".to_vec(),
                },
                crate::core::session::JobOut::CloseStdin(jid),
            ]
        );

        f.s.job_output(
            jid,
            crate::core::session::JobStream::Stdout,
            b"alpha\n".to_vec(),
        );
        f.s.job_output(
            jid,
            crate::core::session::JobStream::Stderr,
            b"warn\n".to_vec(),
        );
        f.s.job_output(
            jid,
            crate::core::session::JobStream::Stdout,
            b"beta\n".to_vec(),
        );
        lua(
            &mut f,
            r#"
            assert(table.concat(_G.chunks.out) == "alpha\nbeta\n")
            assert(table.concat(_G.chunks.err) == "warn\n")
            assert(_G.done == nil)
            "#,
        )
        .unwrap();

        f.s.job_done(
            jid,
            crate::core::session::JobResult {
                status: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
                timed_out: false,
                error: None,
            },
        );
        lua(
            &mut f,
            r#"
            assert(_G.done and _G.done.status == 0)
            assert(not neo.job_write(_G.sjid, "late\n"))
            assert(not neo.job_close_stdin(_G.sjid))
            "#,
        )
        .unwrap();
    }
}
