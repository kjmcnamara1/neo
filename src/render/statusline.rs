//! Draws a statusline row: the built-in one (optionally with embedded
//! bufferline tabs in the filename area), or segments from the Lua function
//! set with `neo.api.set_statusline`.

use mlua::{Lua, Value};

use super::grid::Grid;
use super::style::Style;
use crate::core::bufferline::Tab;
pub use crate::core::statusline::{STATUSLINE, mode_name};
use crate::core::statusline::{StatusInfo, segs_width};
use crate::core::visual::layout_line;
use crate::highlight::Highlights;

type Segments = Vec<(String, Style)>;

/// Draws `info`'s statusline in `width` cells at (`x`, `y`). When `tabs` is
/// non-empty (and no Lua statusline is active), they fill the filename area.
pub fn draw(
    grid: &mut Grid,
    (x, y, width): (u16, u16, u16),
    info: &StatusInfo,
    (tabs, tab_width): (&[Tab], usize),
    ns: u32,
    hl: &Highlights,
    lua: Option<&Lua>,
) {
    let base = hl.resolve(
        ns,
        if info.focused {
            "StatusLine"
        } else {
            "StatusLineNC"
        },
    );
    let group = |name: &str| {
        if info.focused {
            base.overlaid(hl.resolve(ns, name))
        } else {
            base
        }
    };
    let user = lua.and_then(|lua| {
        let f = lua
            .named_registry_value::<mlua::Function>(STATUSLINE)
            .ok()?;
        Some(
            lua_segments(lua, &f, info, width, &group).unwrap_or_else(|e| {
                let msg = format!(
                    " statusline: {}",
                    e.to_string().lines().next().unwrap_or("")
                );
                (
                    vec![(msg, base.overlaid(hl.resolve(ns, "ErrorMsg")))],
                    Vec::new(),
                )
            }),
        )
    });
    grid.put_line(x, y, width, "", base, 1);
    if let Some((left, right)) = user {
        let used = put(grid, x, y, width, &left);
        put_right(grid, x, y, width, used, &right);
        return;
    }
    let bar = info.builtin_bar();
    let style_segs = |segs: Vec<(String, &'static str)>| -> Segments {
        segs.into_iter().map(|(s, g)| (s, group(g))).collect()
    };
    if !tabs.is_empty() {
        let left = style_segs(bar.left);
        let right = style_segs(bar.right);
        let diff_w = segs_width(&bar.diff);
        let diff = style_segs(bar.diff);
        let left_used = put(grid, x, y, width, &left);
        let right_w = put_right(grid, x, y, width, left_used, &right);
        let mut tabs_end = left_used.saturating_add(2);
        for t in tabs {
            let style = group(if t.current { "TabLineSel" } else { "TabLine" });
            if t.current && t.x > left_used {
                let accent_fg = match hl.resolve(ns, "ModeNormal").bg {
                    super::style::Color::Reset => style.fg,
                    c => c,
                };
                let accent = Style {
                    fg: accent_fg,
                    bg: base.bg,
                    ..Style::default()
                };
                grid.put_line(x + t.x - 1, y, 1, "▕", accent, 1);
            }
            grid.put_line(x + t.x, y, t.width, &t.text, style, tab_width);
            let mut dim = style;
            // A reversed tab's text is drawn in its background colour.
            let text_color = if dim.reverse {
                &mut dim.bg
            } else {
                &mut dim.fg
            };
            *text_color = hl.resolve(ns, "PickerDir").fg;
            let (dx, n) = t.dir;
            for cx in t.x + dx..(t.x + dx + n).min(t.x + t.width) {
                grid.set_style(x + cx, y, dim);
            }
            tabs_end = tabs_end.max(t.x + t.width);
        }
        let max_end = width.saturating_sub(right_w + 1);
        if diff_w > 0 && tabs_end < max_end {
            put(grid, x + tabs_end, y, max_end - tabs_end, &diff);
        }
        return;
    }
    let mut left = style_segs(bar.left);
    left.extend(style_segs(bar.file));
    left.extend(style_segs(bar.diff));
    let right = style_segs(bar.right);
    let used = put(grid, x, y, width, &left);
    put_right(grid, x, y, width, used, &right);
}

/// Draws right-aligned segments after `used` cells, dropping from the left if
/// they don't fit; returns the width drawn.
fn put_right(
    grid: &mut Grid,
    x: u16,
    y: u16,
    width: u16,
    used: u16,
    right: &[(String, Style)],
) -> u16 {
    let room = width.saturating_sub(used + 1);
    let mut from = 0;
    while from < right.len() && text_width(&right[from..]) > room {
        from += 1;
    }
    let w = text_width(&right[from..]);
    put(grid, x + width - w, y, w, &right[from..]);
    w
}

/// Calls the Lua statusline with `info`'s table; it returns the left and
/// right segments, each a string or a list of strings and
/// `{ text, hl = "Group" }` tables.
fn lua_segments(
    lua: &Lua,
    f: &mlua::Function,
    info: &StatusInfo,
    width: u16,
    group: &dyn Fn(&str) -> Style,
) -> mlua::Result<(Segments, Segments)> {
    let t = lua.create_table()?;
    let (label, mode) = mode_name(info.mode, info.frozen, info.term);
    t.set("term", info.term)?;
    t.set("mode", mode.to_lowercase())?;
    t.set("mode_label", label)?;
    t.set("focused", info.focused)?;
    t.set("width", width)?;
    t.set("remote", info.remote)?;
    t.set("session", info.session)?;
    t.set("space", info.space)?;
    t.set("cwd", info.cwd.as_str())?;
    t.set("name", info.name.as_str())?;
    t.set("modified", info.modified)?;
    t.set("readonly", info.readonly)?;
    t.set("sudo", info.sudo)?;
    t.set("filetype", info.filetype.as_str())?;
    t.set("selections", info.selections)?;
    t.set("primary", info.primary)?;
    t.set("line", info.line)?;
    t.set("col", info.col)?;
    t.set("lines", info.lines)?;
    t.set("progress", info.progress())?;
    if let Some(g) = info.git {
        let git = lua.create_table()?;
        git.set("branch", g.branch.as_str())?;
        git.set("ahead", g.ahead)?;
        git.set("behind", g.behind)?;
        git.set("staged", g.staged)?;
        git.set("modified", g.modified)?;
        git.set("untracked", g.untracked)?;
        git.set("conflicts", g.conflicts)?;
        t.set("git", git)?;
    }
    if let Some((added, removed)) = info.diff {
        let diff = lua.create_table()?;
        diff.set("added", added)?;
        diff.set("removed", removed)?;
        t.set("diff", diff)?;
    }
    let (left, right): (Value, Value) = f.call(t)?;
    Ok((segments(left, group)?, segments(right, group)?))
}

fn segments(v: Value, group: &dyn Fn(&str) -> Style) -> mlua::Result<Segments> {
    let plain = group("StatusLine");
    let one = |v: Value| -> mlua::Result<(String, Style)> {
        match v {
            Value::String(s) => Ok((s.to_str()?.to_string(), plain)),
            Value::Table(t) => {
                let text: String = t.get(1)?;
                let hl: Option<String> = t.get("hl")?;
                Ok((text, hl.map_or(plain, |h| group(&h))))
            }
            other => Err(mlua::Error::runtime(format!(
                "expected a string or {{ text, hl = ... }}, got {}",
                other.type_name()
            ))),
        }
    };
    match v {
        Value::Nil => Ok(Vec::new()),
        // A table with `hl` is one segment; any other table is a list.
        Value::Table(t) if !t.contains_key("hl")? => {
            t.sequence_values::<Value>().map(|v| one(v?)).collect()
        }
        other => Ok(vec![one(other)?]),
    }
}

fn text_width(segs: &[(String, Style)]) -> u16 {
    segs.iter()
        .map(|(s, _)| layout_line(s, 1).iter().map(|g| g.width).sum::<usize>())
        .sum::<usize>()
        .min(u16::MAX as usize) as u16
}

/// Puts `segs` from `x`, cut at `width`; returns the cells used.
fn put(grid: &mut Grid, x: u16, y: u16, width: u16, segs: &[(String, Style)]) -> u16 {
    let mut col = 0;
    for (text, style) in segs {
        if col >= width {
            break;
        }
        let w = text_width(&[(text.clone(), *style)]).min(width - col);
        grid.put_line(x + col, y, w, text, *style, 1);
        col += w;
    }
    col
}
