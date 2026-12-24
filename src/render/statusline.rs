//! Draws a statusline row: the built-in one, or segments from the Lua
//! function set with `neo.api.set_statusline`.

use mlua::{Lua, Value};

use super::grid::Grid;
use super::style::Style;
use crate::core::icons;
use crate::core::mode::Mode;
use crate::core::statusline::StatusInfo;
use crate::core::visual::layout_line;
use crate::highlight::Highlights;

/// The registry key of the Lua statusline function.
pub const STATUSLINE: &str = "neo.statusline";

type Segments = Vec<(String, Style)>;

/// The mode's label and highlight group, shared by the mode indicator and
/// the primary cursor (`Cursor<Mode>` links to `Mode<Mode>` by default).
/// The label and group suffix (`Mode<suffix>`) of `mode`; Normal mode in
/// a frozen pane is `FRZ`/`Freeze`.
pub fn mode_name(mode: Mode, frozen: bool, term: bool) -> (&'static str, &'static str) {
    match mode {
        Mode::Normal if frozen => ("FRZ", "Freeze"),
        Mode::Insert if term => ("TRM", "Terminal"),
        Mode::Normal => ("NOR", "Normal"),
        Mode::Insert => ("INS", "Insert"),
        Mode::Extend => ("EXT", "Extend"),
    }
}

/// Draws `info`'s statusline in `width` cells at (`x`, `y`).
pub fn draw(
    grid: &mut Grid,
    (x, y, width): (u16, u16, u16),
    info: &StatusInfo,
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
    let (left, right) = user.unwrap_or_else(|| builtin(info, &group));
    grid.put_line(x, y, width, "", base, 1);
    let used = put(grid, x, y, width, &left);
    // Right segments that don't fit after the left ones drop from the left.
    let room = width.saturating_sub(used + 1);
    let mut from = 0;
    while from < right.len() && text_width(&right[from..]) > room {
        from += 1;
    }
    let w = text_width(&right[from..]);
    put(grid, x + width - w, y, w, &right[from..]);
}

/// The built-in segments: mode, session, space (cwd), branch, git status, file, diff |
/// filetype, selections, progress, position.
fn builtin(info: &StatusInfo, group: &dyn Fn(&str) -> Style) -> (Segments, Segments) {
    let plain = group("StatusLine");
    let mut left = Vec::new();
    if info.focused {
        let (label, mode) = mode_name(info.mode, info.frozen, info.term);
        left.push((format!(" {label} "), group(&format!("Mode{mode}"))));
    }
    if let Some(r) = info.remote {
        let label = if info.session != "default" {
            format!(" {r}/{}:", info.session)
        } else {
            format!(" {r}:")
        };
        left.push((label, group("StatusLineSession")));
    } else if info.session != "default" {
        left.push((format!(" {}:", info.session), group("StatusLineSession")));
    }
    left.push((format!(" {}", info.space), group("StatusLineSpace")));
    if info.cwd != info.space {
        left.push((format!(" ({})", info.cwd), plain));
    }
    if let Some(g) = info.git {
        let mut branch = format!(" {}{}", icons::BRANCH.get(info.nerd_font), g.branch);
        if g.ahead > 0 {
            branch.push_str(&format!(" ⇡{}", g.ahead));
        }
        if g.behind > 0 {
            branch.push_str(&format!(" ⇣{}", g.behind));
        }
        left.push((branch, group("StatusLineBranch")));
        let counts = [
            (g.conflicts, '=', "StatusLineRemoved"),
            (g.staged, '+', "StatusLineAdded"),
            (g.modified, '!', "StatusLineChanged"),
            (g.untracked, '?', "StatusLineChanged"),
        ];
        for (n, mark, grp) in counts.into_iter().filter(|(n, ..)| *n > 0) {
            left.push((format!(" {mark}{n}"), group(grp)));
        }
    }
    left.push((format!("  {}", info.name), plain));
    if info.modified {
        left.push((" [+]".into(), plain));
    }
    if info.readonly {
        left.push((format!(" {}", icons::READONLY.get(info.nerd_font)), plain));
    } else if info.sudo {
        left.push((format!(" {}", icons::SUDO.get(info.nerd_font)), plain));
    }
    if let Some((added, removed)) = info.diff {
        if added > 0 {
            left.push((format!(" +{added}"), group("StatusLineAdded")));
        }
        if removed > 0 {
            left.push((format!(" -{removed}"), group("StatusLineRemoved")));
        }
    }

    let sels = if info.selections == 1 {
        "1 sel".to_string()
    } else {
        format!("{}/{} sels", info.primary, info.selections)
    };
    let right = vec![(
        format!(
            " {}  {sels}  {}  {}:{} ",
            info.filetype,
            info.progress(),
            info.line,
            info.col
        ),
        plain,
    )];
    (left, right)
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
