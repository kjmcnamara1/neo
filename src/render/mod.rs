pub mod grid;
pub mod statusline;
pub mod style;

pub use grid::{Cell, CellUpdate, Grid, ScrollOp, ScrollRegion, detect_scroll_ops};
pub use style::{Color, Style};

use crate::core::buffer::Buffer;
use crate::core::diagnostic::{Diagnostic, Severity};
use crate::core::explorer::Paint;
use crate::core::ids::PaneId;
use crate::core::ids::WindowId;
use crate::core::layout::{Axis, PanelFrame, Rect};
use crate::core::menu::{MENU_ROWS, Menu, MenuSource};
use crate::core::mode::Mode;
use crate::core::multi::{Multi, Row};
use crate::core::popup::{Popup, wrap};
use crate::core::prompt::{Completion, PromptKind};
use crate::core::session::{Flash, Pane, Session, Window};
use crate::core::text::inside_crlf;
use crate::core::visual::{char_col, layout_line};
use crate::highlight::Highlights;
use crate::syntax::predicates::MatchEnv;
use crate::syntax::{HlSpan, SyntaxLoader};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

pub struct Frame {
    pub grid: Grid,
    pub cursor: Option<(u16, u16)>,
    pub cursor_shape: CursorShape,
    /// The terminal cursor's colour (`Reset`: the terminal's own).
    pub cursor_color: Color,
    pub cursor_blink: bool,
    /// Kitty placements, clipped to the window (empty when the client
    /// terminal has no graphics support).
    pub images: Vec<crate::graphics::ImagePlacement>,
    /// Unoccluded tiled pane body regions eligible for terminal scroll ops.
    pub scroll_regions: Vec<ScrollRegion>,
    /// Secondary cursors of the focused pane drawn by the terminal (Kitty's
    /// multiple cursors protocol) instead of painted `CursorSecondary` cells.
    pub extra_cursors: Vec<(u16, u16)>,
    /// `CursorSecondary` fg/bg sent with `extra_cursors` (`Reset`: main cursor's).
    pub extra_cursor_fg: Color,
    pub extra_cursor_bg: Color,
}

fn empty_frame() -> Frame {
    Frame {
        grid: Grid::new(0, 0),
        cursor: None,
        cursor_shape: CursorShape::default(),
        cursor_color: Color::Reset,
        cursor_blink: false,
        images: Vec::new(),
        scroll_regions: Vec::new(),
        extra_cursors: Vec::new(),
        extra_cursor_fg: Color::Reset,
        extra_cursor_bg: Color::Reset,
    }
}

/// Stateful renderer owning per-pane row caches outside `core`.
#[derive(Default)]
pub struct Renderer {
    caches: HashMap<PaneId, PaneRowCache>,
}

impl Renderer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn render_window(&mut self, session: &Session, w: WindowId) -> Frame {
        render_window_inner(session, w, Some(&mut self.caches))
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.caches.clear();
    }

    #[cfg(test)]
    pub(crate) fn last_rendered_rows(&self, pane: PaneId) -> usize {
        self.caches.get(&pane).map_or(0, |c| c.last_rendered_rows)
    }
}

/// Stateless one-shot render helper (no retained row cache, zero `Session` mutation).
pub fn render_window(session: &Session, w: WindowId) -> Frame {
    render_window_inner(session, w, None)
}

fn render_window_inner(
    session: &Session,
    w: WindowId,
    mut caches: Option<&mut HashMap<PaneId, PaneRowCache>>,
) -> Frame {
    let Some(win) = session.window(w) else {
        return empty_frame();
    };
    let mut grid = Grid::new(win.width, win.height);
    let mut cursor = None;
    // (x, y, the cell under it when placed): kept only if nothing drew over it later.
    let mut extra: Vec<(u16, u16, Cell)> = Vec::new();
    let mut extra_cursor_fg = Color::Reset;
    let mut extra_cursor_bg = Color::Reset;
    let mut drawn_panes: Vec<PaneId> = Vec::new();
    let mut preview_images: Vec<crate::graphics::ImagePlacement> = Vec::new();
    let area = session.window_area(w);
    let mode = win.mode;
    let tab_width = win.options.tab_width;
    let search = search_regex(session, win);
    let ctx = PaneCtx {
        session,
        mode,
        tab_width,
        hl: &session.highlights,
        loader: &session.syntax,
        user_lua: session.lua.as_ref(),
        search: search.as_ref(),
        flash: win.flash.as_ref(),
        subst: win.subst_preview.as_ref(),
        yank_flash: win.yank_flash.as_ref(),
        cursorline: win.options.cursorline,
        number: win.options.number,
        relativenumber: win.options.relativenumber,
        list: None,
        fold_ranges: &[],
        linebreak: win.options.linebreak,
        breakindent: win.options.breakindent,
        indent_width: win.options.indent_width,
        indent_guides: win.options.indent_guides,
        foldenable: win.options.foldenable,
        fold_icons_cursorline: win.options.fold_icons_cursorline,
        dim_scope: win.options.dim_scope,
        rainbow_delimiters: win.options.rainbow_delimiters,
        bigfile: false,
        diagnostics: win.options.diagnostics,
        treesitter: win.options.treesitter,
        multi_cursors: win.multi_cursors,
        nerd_font: win.options.nerd_font,
    };

    let floats: Vec<_> = win
        .layout
        .frames(area)
        .into_iter()
        .filter(|f| win.layout.panel(f.panel).is_some_and(|p| p.is_float()))
        .collect();
    let in_float = |p: PaneId| {
        win.layout
            .panel_of(p)
            .and_then(|id| win.layout.panel(id))
            .is_some_and(|p| p.is_float())
    };
    let mut draw_pane = |grid: &mut Grid, pane_id: PaneId, rect: Rect| -> Option<ScrollRegion> {
        let (Some(pane), true) = (session.pane(pane_id), rect.width > 0 && rect.height > 0) else {
            return None;
        };
        let buffer = session.buffer(pane.buffer)?;
        let vp = session.viewport_in(w, pane_id, rect)?;
        let chrome = vp.chrome();
        drawn_panes.push(pane_id);
        if let Some(bar) = chrome.statusline
            && let Some(info) = session.status_info(w, pane_id)
        {
            statusline::draw(
                grid,
                (bar.x, bar.y, bar.width),
                &info,
                (&[], tab_width),
                pane.hl_ns,
                &session.highlights,
                session.lua.as_ref(),
            );
        }
        if let Some(bar) = chrome.winbar {
            draw_winbar(grid, session, w, pane_id, bar);
        }
        let opts = session.buffer_options(w, buffer.id);
        let all_folds = if opts.sticky_context > 0 || opts.dim_scope || chrome.fold_width > 0 {
            session.all_fold_ranges(buffer.id, &opts)
        } else {
            Default::default()
        };
        let bigfile = buffer.text.len_bytes() > opts.bigfile_threshold;
        let pane_ctx = PaneCtx {
            tab_width: opts.tab_width,
            cursorline: opts.cursorline,
            number: opts.number,
            relativenumber: opts.relativenumber,
            list: opts.list.then(|| {
                crate::core::options::ListChars::parse(&opts.listchars).unwrap_or_default()
            }),
            linebreak: opts.linebreak,
            breakindent: opts.breakindent,
            fold_ranges: &all_folds.ranges,
            indent_width: opts.indent_width,
            indent_guides: opts.indent_guides,
            foldenable: opts.foldenable,
            fold_icons_cursorline: opts.fold_icons_cursorline,
            dim_scope: opts.dim_scope,
            rainbow_delimiters: opts.rainbow_delimiters,
            bigfile,
            diagnostics: opts.diagnostics,
            treesitter: opts.treesitter,
            ..ctx
        };
        let pane_cache = caches.as_deref_mut().map(|m| m.entry(pane_id).or_default());
        let focused = pane_id == win.focus;
        if focused && win.multi_cursors {
            let sec = session.highlights.resolve(pane.hl_ns, "CursorSecondary");
            extra_cursor_fg = sec.fg;
            extra_cursor_bg = sec.bg;
        }
        if let Some(pos) = render_pane(
            grid, &vp, pane, buffer, focused, &pane_ctx, pane_cache, &mut extra,
        ) {
            cursor = Some(pos);
        }
        if chrome.filter_box.is_some() {
            draw_explorer_box(grid, session, win, pane_id, chrome.body);
        }
        if win.graphics
            && let Some(&img_id) = win.image_previews.get(&pane_id)
            && let Some(px) = session.image_px(img_id)
            && let Some(placement) = vp.preview_image_placement(img_id, px, win.width, win.height)
        {
            preview_images.push(placement);
        }
        vp.scroll_region()
    };
    let mut scroll_candidates: Vec<(Rect, ScrollRegion)> = Vec::new();
    for (pane_id, rect) in win.layout.rects(area) {
        if !in_float(pane_id)
            && let Some(reg) = draw_pane(&mut grid, pane_id, rect)
        {
            scroll_candidates.push((rect, reg));
        }
    }
    let sep_style = session.highlights.ui("WinSeparator");
    draw_separators(&mut grid, &win.layout.separators(area), sep_style);
    let mut occluders: Vec<Rect> = Vec::new();
    if floats
        .iter()
        .any(|f| win.layout.panel(f.panel).is_some_and(|p| p.backdrop))
    {
        let dim = session.highlights.ui("Backdrop");
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                let st = grid.get(x, y).style.overlaid(dim);
                grid.set_style(x, y, st);
            }
        }
    }
    for f in &floats {
        occluders.push(f.outer);
        draw_float_frame(&mut grid, session, win, f);
        for (pane_id, rect) in win.layout.panel_rects(f) {
            let _ = draw_pane(&mut grid, pane_id, rect);
        }
        let border = session.highlights.ui("FloatBorder");
        draw_separators(&mut grid, &win.layout.panel_separators(f), border);
    }

    if let Some(p) = &win.subst_preview {
        // Above the prompt's row, which overlays the panes' last row.
        let area = Rect {
            height: win.message_row().saturating_sub(area.y),
            ..area
        };
        occluders.push(area);
        draw_subst_preview(&mut grid, session, area, p, tab_width);
    }

    // Hover wins over signature help while both are open.
    if let (Some(popup), Some((cx, cy))) = (win.popup.as_ref().or(win.signature.as_ref()), cursor) {
        let float = session.highlights.ui("NormalFloat");
        if let Some(r) = render_popup(
            &mut grid,
            (win.width, win.height),
            (cx, cy),
            popup,
            (float, float.overlaid(session.highlights.ui("PmenuSel"))),
            |g| float.overlaid(session.highlights.ui(g)),
        ) {
            occluders.push(r);
        }
    }
    if let (Some(menu), Some((cx, cy))) = (&win.menu, cursor) {
        // A completion menu lines up with the word being completed.
        let back = match &menu.source {
            MenuSource::Completion(st) => session
                .pane(win.focus)
                .zip(session.buffer(st.buf))
                .map_or(0, |(p, b)| {
                    let head = p.selection.primary().head.min(b.text.len_chars());
                    let word = b.text.slice(st.start.min(head)..head).to_string();
                    layout_line(&word, 1).iter().map(|g| g.width).sum::<usize>()
                }),
            MenuSource::CodeActions(_) => 0,
        };
        let placed = render_menu(
            &mut grid,
            (win.width, win.height),
            (cx.saturating_sub(back as u16), cy),
            menu,
            (
                session.highlights.ui("Pmenu"),
                session.highlights.ui("PmenuSel"),
            ),
        );
        if let Some((mx, top, mw, rows)) = placed {
            occluders.push(Rect {
                x: mx as u16,
                y: top as u16,
                width: mw as u16,
                height: rows as u16,
            });
        }
        if let (Some(doc), Some(rect)) = (&menu.doc, placed)
            && let Some(r) = render_menu_doc(
                &mut grid,
                (win.width, win.height),
                rect,
                doc,
                session.highlights.ui("NormalFloat"),
            )
        {
            occluders.push(r);
        }
    }

    if win.global_statusline()
        && win.height >= 1
        && let Some(info) = session.status_info(w, win.focus)
    {
        let ns = session.pane(win.focus).map_or(0, |p| p.hl_ns);
        let tabs = session.bufferline(w);
        statusline::draw(
            &mut grid,
            (0, 0, win.width),
            &info,
            (&tabs, tab_width),
            ns,
            &session.highlights,
            session.lua.as_ref(),
        );
    }

    // The terminal's cursor takes each mode's shape and colour.
    let mut cursor_shape = match mode {
        Mode::Normal => CursorShape::Block,
        Mode::Insert => CursorShape::Bar,
        Mode::Extend => CursorShape::Underline,
    };
    let focus_pane = session.pane(win.focus);
    let focus_frozen = focus_pane.is_some_and(|p| p.frozen().is_some());
    let focus_term = focus_pane
        .and_then(|p| session.buffer(p.buffer))
        .is_some_and(|b| b.term.is_some());
    let (_, mode_group) = statusline::mode_name(mode, focus_frozen, focus_term);
    let mut cursor_color = session.highlights.ui(&format!("Mode{mode_group}")).bg;
    if mode == Mode::Insert
        && let Some(term) = session
            .pane(win.focus)
            .and_then(|p| session.buffer(p.buffer))
            .and_then(|b| b.term.as_ref())
        && !term.draft_dirty
        && !term.local_insert
    {
        cursor_shape = term.screen.cursor_shape();
        cursor_color = Color::Reset;
        if !term.screen.cursor_visible() {
            cursor = None;
        }
    }

    // A filter prompt for a float's input pane is drawn in its input row.
    let input_row = floats.iter().find_map(|f| {
        let panel = win.layout.panel(f.panel)?;
        (panel.input == Some(win.focus)).then_some(f.input?)
    });
    // An explorer's filter box holds its input row.
    let input_row = input_row.or_else(|| {
        session
            .viewport(w, win.focus)
            .and_then(|vp| vp.chrome().filter_input)
    });
    let in_row = match (&win.prompt, input_row) {
        (Some(p), Some(row)) if p.kind == PromptKind::Filter => Some((p, row)),
        _ => None,
    };
    if let Some((prompt, row)) = in_row {
        let text = format!("> {}", prompt.line);
        let col = char_col(&text, 2 + prompt.cursor, tab_width) as u16;
        cursor = (col < row.width).then_some((row.x + col, row.y));
        cursor_shape = CursorShape::Bar;
    }

    let message_shown = win.message.is_some() || (win.prompt.is_some() && in_row.is_none());
    if win.height >= 1 {
        let y = win.message_row();
        if let Some(prompt) = win.prompt.as_ref().filter(|_| in_row.is_none()) {
            let prefix = prompt.prefix_text();
            let shown_line = if prompt.secret {
                "*".repeat(prompt.line.chars().count())
            } else {
                prompt.line.clone()
            };
            let text = format!("{prefix}{shown_line}");
            // Measured on the drawn text: wide label chars and tab stops
            // after the label count as `put_line` lays them out.
            let col = char_col(&text, prefix.chars().count() + prompt.cursor, tab_width);
            // Past the right edge, the line scrolls so the cursor sits on
            // the last cell.
            let skip = (col + 1).saturating_sub(win.width as usize);
            if skip == 0 {
                grid.put_line(0, y, win.width, &text, Style::default(), tab_width);
            } else {
                let glyphs = layout_line(&text, tab_width);
                let shown: String = glyphs
                    .iter()
                    .filter(|g| g.col >= skip)
                    .map(|g| g.symbol.as_str())
                    .collect();
                let x = glyphs
                    .iter()
                    .find(|g| g.col >= skip)
                    .map_or(0, |g| g.col - skip);
                grid.put_line(0, y, win.width, "", Style::default(), 1);
                grid.put_line(
                    x as u16,
                    y,
                    win.width - x as u16,
                    &shown,
                    Style::default(),
                    1,
                );
            }
            let col = (col - skip).min(win.width.saturating_sub(1) as usize) as u16;
            cursor = (win.width > 0).then_some((col, y));
            cursor_shape = CursorShape::Bar;
            if let Some(c) = &prompt.completion
                && y > 0
            {
                let start_col = char_col(&text, prefix.chars().count() + c.start, tab_width);
                let min_top = session.window_area(w).y;
                render_completion(
                    &mut grid,
                    (win.width, y, min_top),
                    start_col.saturating_sub(skip),
                    c,
                    &session.highlights,
                );
            }
        } else if let Some(msg) = &win.message {
            let style = if msg.error {
                session.highlights.ui("ErrorMsg")
            } else {
                Style::default()
            };
            grid.put_line(0, y, win.width, &msg.text, style, tab_width);
        }
    }

    if !win.global_statusline() && session.bufferline_shown(w) {
        render_bufferline(&mut grid, session, w, tab_width);
    }

    // Corner boxes stay above the message row while it shows.
    let corner = Rect {
        height: if message_shown {
            win.message_row().saturating_sub(area.y)
        } else {
            area.height
        },
        ..area
    };
    render_lsp_progress(&mut grid, session, w, corner, &mut occluders);
    render_toasts(&mut grid, win, corner, &session.highlights, &mut occluders);

    if let Some(c) = &win.confirm
        && let Some(r) = render_confirm(&mut grid, win.width, win.height, c, &session.highlights)
    {
        occluders.push(r);
    }

    if let Some(p) = session.which_key_popup(w) {
        occluders.push(render_which_key(&mut grid, win, &p, &session.highlights));
    }

    let mut images = if win.graphics {
        win.images
            .iter()
            .filter(|p| p.x < win.width && p.y < win.height && p.cols > 0 && p.rows > 0)
            .map(|p| crate::graphics::ImagePlacement {
                cols: p.cols.min(win.width - p.x),
                rows: p.rows.min(win.height - p.y),
                ..*p
            })
            .collect()
    } else {
        Vec::new()
    };
    images.extend(preview_images);
    if message_shown {
        // Images draw over text: keep pane images off the shown message row.
        let y = win.message_row();
        images.retain_mut(|img| {
            if img.y < y {
                img.rows = img.rows.min(y - img.y);
            }
            img.y != y
        });
    }
    for img in &images {
        occluders.push(Rect {
            x: img.x,
            y: img.y,
            width: img.cols,
            height: img.rows,
        });
    }

    let scroll_regions = scroll_candidates
        .into_iter()
        .filter(|(pane_rect, _)| !occluders.iter().any(|o| pane_rect.intersects(*o)))
        .map(|(_, mut reg)| {
            // The message row overlays the panes' last row: scroll only above it.
            if message_shown {
                let y = win.message_row();
                for r in [&mut reg.rect, &mut reg.text_rect] {
                    r.height = r.height.min(y.saturating_sub(r.y));
                }
            }
            reg
        })
        .collect();

    if let Some(caches) = caches {
        caches.retain(|id, _| drawn_panes.contains(id));
    }

    let extra_cursors = extra
        .into_iter()
        .filter(|(x, y, cell)| grid.get(*x, *y) == cell)
        .map(|(x, y, _)| (x, y))
        .collect();
    Frame {
        grid,
        cursor,
        cursor_shape,
        cursor_color,
        cursor_blink: win.options.cursorblink,
        images,
        scroll_regions,
        extra_cursors,
        extra_cursor_fg,
        extra_cursor_bg,
    }
}

/// The top row: the tabs `Session::bufferline` lays out.
fn render_bufferline(grid: &mut Grid, session: &Session, w: WindowId, tab_width: usize) {
    let hl = &session.highlights;
    let width = session.window(w).map_or(0, |win| win.width);
    grid.put_line(0, 0, width, "", hl.ui("TabLineFill"), tab_width);
    for t in session.bufferline(w) {
        let style = hl.ui(if t.current { "TabLineSel" } else { "TabLine" });
        grid.put_line(t.x, 0, t.width, &t.text, style, tab_width);
        let mut dim = style;
        // A reversed tab's text is drawn in its background colour.
        let text_color = if dim.reverse {
            &mut dim.bg
        } else {
            &mut dim.fg
        };
        *text_color = hl.ui("PickerDir").fg;
        let (dx, n) = t.dir;
        for x in t.x + dx..(t.x + dx + n).min(t.x + t.width) {
            grid.set_style(x, 0, dim);
        }
    }
}

/// Confirmation overlay: explorer file ops or unsaved buffers prompt.
fn render_confirm(
    grid: &mut Grid,
    width: u16,
    height: u16,
    c: &crate::core::session::Confirm,
    hl: &Highlights,
) -> Option<Rect> {
    let avail = height.saturating_sub(1);
    if width < 6 || avail < 3 {
        return None;
    }
    let (title, mut rows) = match c {
        crate::core::session::Confirm::Explorer(c) => (
            format!(
                " Apply {}? [y/N] ",
                crate::core::explorer_buffers::changes(c.ops.len())
            ),
            c.lines.clone(),
        ),
        crate::core::session::Confirm::Unsaved(u) => (
            " Save changes? [y]es / [n]o / [c]ancel ".to_string(),
            u.names.clone(),
        ),
    };
    let fit_rows = (avail - 2) as usize;
    if rows.len() > fit_rows {
        let keep = fit_rows - 1;
        let more = rows.len() - keep;
        rows.truncate(keep);
        rows.push(format!("… {more} more"));
    }
    let widest = rows
        .iter()
        .chain(std::iter::once(&title))
        .map(|r| r.chars().count())
        .max()
        .unwrap_or(0);
    let w = (widest + 4).min(width as usize) as u16;
    let h = rows.len() as u16 + 2;
    let (x, y) = ((width - w) / 2, (avail - h) / 2);
    let (border, normal) = (hl.ui("FloatBorder"), hl.ui("Normal"));
    let r = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    draw_box(grid, r, border, normal);
    put_centred(grid, x + 1, y, w - 2, &title, hl.ui("FloatTitle"));
    for (i, row) in rows.iter().enumerate() {
        grid.put_line(x + 2, y + 1 + i as u16, w.saturating_sub(4), row, normal, 1);
    }
    Some(r)
}

/// Draws a rounded border around `r` (at least 2×2), its inside cleared to `fill`.
fn draw_box(grid: &mut Grid, r: Rect, border: Style, fill: Style) {
    let (right, bottom) = (r.x + r.width - 1, r.y + r.height - 1);
    for y in r.y..=bottom {
        grid.put_line(r.x, y, r.width, "", fill, 1);
        grid.put(r.x, y, "│", border);
        grid.put(right, y, "│", border);
    }
    for x in r.x + 1..right {
        grid.put(x, r.y, "─", border);
        grid.put(x, bottom, "─", border);
    }
    grid.put(r.x, r.y, "╭", border);
    grid.put(right, r.y, "╮", border);
    grid.put(r.x, bottom, "╰", border);
    grid.put(right, bottom, "╯", border);
}

/// The `:s` preview (`inccommand=split`): the changed lines after
/// replacement in a box over the bottom of the window area, numbered,
/// replacements painted `Substitute`; at most half the area tall.
fn draw_subst_preview(
    grid: &mut Grid,
    session: &Session,
    area: Rect,
    p: &crate::core::substitute::Preview,
    tab_width: usize,
) {
    let inner = (p.lines.len() as u16)
        .min(area.height / 2)
        .min(area.height.saturating_sub(2));
    if inner == 0 || area.width < 8 {
        return;
    }
    let hl = &session.highlights;
    let (normal, border) = (hl.ui("Normal"), hl.ui("FloatBorder"));
    let (nr, repl) = (
        normal.overlaid(hl.ui("LineNr")),
        normal.overlaid(hl.ui("Substitute")),
    );
    let r = Rect {
        x: area.x,
        y: area.y + area.height - inner - 2,
        width: area.width,
        height: inner + 2,
    };
    draw_box(grid, r, normal.overlaid(border), normal);
    let shown = p.lines.len().min(inner as usize);
    let title = if shown < p.lines.len() {
        format!(" :s  {} of {} lines ", shown, p.lines.len())
    } else {
        " :s ".to_string()
    };
    put_centred(grid, r.x + 1, r.y, r.width - 2, &title, hl.ui("FloatTitle"));
    let digits = p
        .lines
        .iter()
        .filter_map(|l| l.row)
        .max()
        .unwrap_or(0)
        .to_string()
        .len()
        + 1;
    let (tx, tw) = (
        r.x + 2 + digits as u16,
        r.width.saturating_sub(4 + digits as u16),
    );
    for (i, l) in p.lines.iter().take(shown).enumerate() {
        let y = r.y + 1 + i as u16;
        let n = l.row.map_or(String::new(), |row| (row + 1).to_string());
        grid.put_line(
            r.x + 2,
            y,
            digits as u16 - 1,
            &format!("{n:>w$}", w = digits - 1),
            nr,
            1,
        );
        grid.put_line(tx, y, tw, &l.text, normal, tab_width);
        for g in layout_line(&l.text, tab_width) {
            if g.col + g.width > tw as usize {
                break;
            }
            if l.replaced.iter().any(|s| s.contains(&g.char_start)) {
                for c in 0..g.width {
                    grid.set_style(tx + (g.col + c) as u16, y, repl);
                }
            }
        }
    }
}

/// A vertical menu of completion candidates above the prompt, anchored near
/// `anchor_x`, scrolling to keep the selection in view and highlighting
/// fuzzy-matched characters with `PickerMatch`.
fn render_completion(
    grid: &mut Grid,
    (width, bottom, min_top): (u16, u16, u16),
    anchor_x: usize,
    c: &Completion,
    hl: &Highlights,
) {
    if c.items.is_empty() || bottom <= min_top || width < 4 {
        return;
    }
    let avail = (bottom - min_top) as usize;
    let shown = c.items.len().min(MENU_ROWS).min(avail);
    let sel = c.selected.map(|i| i.min(c.items.len() - 1));
    let sel_idx = sel.unwrap_or(0);
    let first = if sel_idx >= shown {
        sel_idx + 1 - shown
    } else {
        0
    };
    let cells = |s: &str| layout_line(s, 1).iter().map(|g| g.width).sum::<usize>();
    let label_w = c.items.iter().map(|i| cells(&i.text)).max().unwrap_or(0);
    let detail_w = c.items.iter().map(|i| cells(&i.detail)).max().unwrap_or(0);
    let inner = label_w + if detail_w > 0 { 2 + detail_w } else { 0 };
    let box_w = (inner + 2).min(width as usize);
    let x = anchor_x.min(width as usize - box_w);
    let (menu, sel_style, matched) = (hl.ui("Pmenu"), hl.ui("PmenuSel"), hl.ui("PickerMatch"));
    let top = bottom - shown as u16;
    for (i, item) in c.items.iter().enumerate().skip(first).take(shown) {
        let raw = if detail_w > 0 {
            let pad = label_w.saturating_sub(cells(&item.text));
            let dpad = detail_w.saturating_sub(cells(&item.detail));
            format!(
                " {}{}  {}{} ",
                item.text,
                " ".repeat(pad),
                item.detail,
                " ".repeat(dpad)
            )
        } else {
            format!(" {} ", item.text)
        };
        let row_style = if Some(i) == sel { sel_style } else { menu };
        let row_y = top + (i - first) as u16;
        let truncated = cells(&raw) > box_w;
        grid.put_line(
            x as u16,
            row_y,
            box_w as u16,
            &fit(&raw, box_w),
            row_style,
            1,
        );
        let limit = if truncated {
            box_w.saturating_sub(1)
        } else {
            box_w
        };
        let hit_style = row_style.overlaid(matched);
        for g in layout_line(&item.text, 1) {
            if 1 + g.col + g.width > limit {
                break;
            }
            if item.hits.binary_search(&(g.char_start as u32)).is_ok() {
                for dc in 0..g.width {
                    grid.set_style((x + 1 + g.col + dc) as u16, row_y, hit_style);
                }
            }
        }
    }
}

/// Widest popup text, in cells.
const POPUP_MAX_WIDTH: usize = 80;

/// The popup boxed next to the cursor at `(cx, cy)`: above it when the
/// lines fit there, else below, at most half the window high and never
/// over the message line. Cut text ends in `…`.
fn render_popup(
    grid: &mut Grid,
    (width, height): (u16, u16),
    (cx, cy): (u16, u16),
    popup: &Popup,
    (style, emphasis_style): (Style, Style),
    group_style: impl Fn(&str) -> Style,
) -> Option<Rect> {
    let rows_avail = height.saturating_sub(1) as usize;
    if rows_avail == 0 || width < 3 {
        return None;
    }
    let cell_width = |l: &str| layout_line(l, 1).iter().map(|g| g.width).sum::<usize>();
    let inner = (width as usize - 2).min(POPUP_MAX_WIDTH);
    let content_w = popup
        .lines
        .iter()
        .map(|l| cell_width(l))
        .max()
        .unwrap_or(0)
        .clamp(1, inner);
    // Each row with its line and the char offset where it starts there.
    let mut rows: Vec<String> = Vec::new();
    let mut origin: Vec<(usize, usize)> = Vec::new();
    for (li, l) in popup.lines.iter().enumerate() {
        let mut off = 0;
        for piece in wrap(l, content_w) {
            let n = piece.chars().count();
            rows.push(piece);
            origin.push((li, off));
            off += n;
        }
    }
    let max_h = (height as usize / 2).max(1);
    let (cy, n) = (cy as usize, rows.len());
    let above = cy.min(max_h);
    let below = rows_avail.saturating_sub(cy + 1).min(max_h);
    let (top, h) = if n <= above {
        (cy - n, n)
    } else if n <= below {
        (cy + 1, n)
    } else if above >= below {
        (cy - above, above)
    } else {
        (cy + 1, below)
    };
    if h == 0 {
        return None;
    }
    if rows.len() > h {
        rows.truncate(h);
        rows[h - 1] = "…".to_string();
    }
    let box_w = content_w + 2;
    let x = (cx as usize).min(width as usize - box_w);
    for (i, r) in rows.iter().enumerate() {
        let y = (top + i) as u16;
        grid.put_line(x as u16, y, box_w as u16, &format!(" {r} "), style, 1);
        if popup.groups && origin[i].1 == 0 {
            let name = r.split(' ').next().unwrap_or("");
            let gs = group_style(name);
            for c in 0..name.chars().count().min(content_w) {
                grid.set_style((x + 1 + c) as u16, y, gs);
            }
        }
        let Some((eline, span)) = &popup.emphasis else {
            continue;
        };
        let (line, off) = origin[i];
        if line != *eline || r == "…" {
            continue;
        }
        for g in layout_line(r, 1) {
            if span.contains(&(off + g.char_start)) {
                for c in 0..g.width {
                    grid.set_style((x + 1 + g.col + c) as u16, y, emphasis_style);
                }
            }
        }
    }
    Some(Rect {
        x: x as u16,
        y: top as u16,
        width: box_w as u16,
        height: h as u16,
    })
}

/// A menu next to `(cx, cy)`: below the cursor when its rows fit above
/// the message line, else above. Rows scroll to keep the selection in
/// view; text that doesn't fit ends in `…`.
/// Returns where the menu went: `(x, top, width, rows)`.
fn render_menu(
    grid: &mut Grid,
    (width, height): (u16, u16),
    (cx, cy): (u16, u16),
    menu: &Menu,
    (style, selected_style): (Style, Style),
) -> Option<(usize, usize, usize, usize)> {
    let rows_avail = height.saturating_sub(1) as usize;
    if menu.items.is_empty() || rows_avail == 0 || width < 4 {
        return None;
    }
    let cells = |s: &str| layout_line(s, 1).iter().map(|g| g.width).sum::<usize>();
    let label_w = menu
        .items
        .iter()
        .map(|i| cells(&i.label))
        .max()
        .unwrap_or(0);
    let detail_w = menu
        .items
        .iter()
        .map(|i| cells(&i.detail))
        .max()
        .unwrap_or(0);
    let inner = label_w + if detail_w > 0 { 2 + detail_w } else { 0 };
    let box_w = (inner + 2).min(width as usize);
    let n = menu.items.len().min(MENU_ROWS);
    let cy = cy as usize;
    let below = rows_avail.saturating_sub(cy + 1);
    let (top, shown) = if n <= below {
        (cy + 1, n)
    } else if cy >= below {
        (cy - n.min(cy), n.min(cy))
    } else {
        (cy + 1, below)
    };
    if shown == 0 {
        return None;
    }
    let sel = menu.selected.unwrap_or(0);
    let first = if sel >= shown { sel + 1 - shown } else { 0 };
    let x = (cx as usize).min(width as usize - box_w);
    for (i, item) in menu.items.iter().enumerate().skip(first).take(shown) {
        let pad = label_w - cells(&item.label);
        let text = if detail_w > 0 {
            format!(" {}{}  {} ", item.label, " ".repeat(pad), item.detail)
        } else {
            format!(" {} ", item.label)
        };
        let st = if menu.selected == Some(i) {
            style.overlaid(selected_style)
        } else {
            style
        };
        let y = (top + i - first) as u16;
        grid.put_line(x as u16, y, box_w as u16, &fit(&text, box_w), st, 1);
    }
    Some((x, top, box_w, shown))
}

/// Narrowest documentation box worth showing beside a menu.
const MENU_DOC_MIN: usize = 20;
/// Widest documentation box.
const MENU_DOC_MAX: usize = 60;

/// The selected row's documentation, boxed to the right of the menu
/// (`(x, top, width, rows)`), else to its left, at the menu's top; not
/// shown when neither side has room.
fn render_menu_doc(
    grid: &mut Grid,
    (width, height): (u16, u16),
    (mx, top, mw, _rows): (usize, usize, usize, usize),
    doc: &Popup,
    style: Style,
) -> Option<Rect> {
    let width = width as usize;
    let right = width.saturating_sub(mx + mw);
    let (x, w) = if right >= MENU_DOC_MIN {
        (mx + mw, right.min(MENU_DOC_MAX))
    } else if mx >= MENU_DOC_MIN {
        let w = mx.min(MENU_DOC_MAX);
        (mx - w, w)
    } else {
        return None;
    };
    let mut lines: Vec<String> = doc.lines.iter().flat_map(|l| wrap(l, w - 2)).collect();
    let rows_avail = (height as usize).saturating_sub(1).saturating_sub(top);
    let h = lines.len().min(rows_avail);
    if h == 0 {
        return None;
    }
    if lines.len() > h {
        lines.truncate(h);
        lines[h - 1] = "…".to_string();
    }
    for (i, l) in lines.iter().enumerate() {
        grid.put_line(
            x as u16,
            (top + i) as u16,
            w as u16,
            &format!(" {l} "),
            style,
            1,
        );
    }
    Some(Rect {
        x: x as u16,
        y: top as u16,
        width: w as u16,
        height: h as u16,
    })
}

/// `s` cut to `width` cells, ending in `…` when cut.
fn fit(s: &str, width: usize) -> String {
    let glyphs = layout_line(s, 1);
    if glyphs.iter().map(|g| g.width).sum::<usize>() <= width {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for g in glyphs {
        if g.col + g.width > width.saturating_sub(1) {
            break;
        }
        out.extend(&chars[g.char_start..g.char_end]);
    }
    out.push('…');
    out
}

/// `pane`'s breadcrumbs in `bar`, `WinBar` with `WinBarSeparator`
/// separators; crumbs that don't fit are dropped from the left.
fn draw_winbar(grid: &mut Grid, session: &Session, w: WindowId, pane: PaneId, bar: Rect) {
    use crate::core::breadcrumbs::SEPARATOR;
    let hl = &session.highlights;
    let (text_style, sep_style) = (hl.ui("WinBar"), hl.ui("WinBarSeparator"));
    grid.put_line(bar.x, bar.y, bar.width, "", text_style, 1);
    let crumbs = session.breadcrumbs(w, pane);
    let len = |c: &str| c.chars().count() as u16;
    let sep = len(SEPARATOR);
    let mut skip = 0;
    let total = |from: usize| -> u16 {
        crumbs[from..]
            .iter()
            .map(|c| len(&c.text) + sep)
            .sum::<u16>()
            .saturating_sub(sep)
            + 1
    };
    while skip + 1 < crumbs.len() && total(skip) > bar.width {
        skip += 1;
    }
    let end = bar.x + bar.width;
    let mut x = bar.x + 1;
    for (i, c) in crumbs.iter().enumerate().skip(skip) {
        if i > skip {
            grid.put_line(x, bar.y, end.saturating_sub(x), SEPARATOR, sep_style, 1);
            x = x.saturating_add(sep);
        }
        grid.put_line(x, bar.y, end.saturating_sub(x), &c.text, text_style, 1);
        x = x.saturating_add(len(&c.text));
    }
}

/// LSP `$/progress` lines (fidget style), right-aligned at the bottom of
/// the panes' area, newest work last.
fn render_lsp_progress(
    grid: &mut Grid,
    session: &Session,
    w: WindowId,
    area: Rect,
    occluders: &mut Vec<Rect>,
) {
    let lines = session.lsp_progress(w);
    let style = session.highlights.ui("Comment");
    let bottom = area.y + area.height;
    for (i, l) in lines.iter().rev().take(area.height as usize).enumerate() {
        let width = (l.chars().count() as u16).min(area.width);
        let x = area.x + area.width - width;
        let y = bottom - 1 - i as u16;
        grid.put_line(x, y, width, l, style, 1);
        occluders.push(Rect {
            x,
            y,
            width,
            height: 1,
        });
    }
}

/// Toasts as bordered boxes stacked down the top-right corner of the
/// panes' area, newest first, each at most 60 cells wide.
fn render_toasts(
    grid: &mut Grid,
    win: &Window,
    area: Rect,
    hl: &Highlights,
    occluders: &mut Vec<Rect>,
) {
    let fill = hl.ui("NormalFloat");
    let mut y = area.y;
    for t in &win.toasts {
        let lines: Vec<&str> = t.text.lines().collect();
        let title = t.title.as_deref().unwrap_or("");
        let inner = lines
            .iter()
            .map(|l| l.chars().count())
            .chain([title.chars().count() + 2])
            .max()
            .unwrap_or(0)
            .clamp(1, 60) as u16;
        let width = (inner + 2).min(area.width);
        let height = lines.len().max(1) as u16 + 2;
        if width < 3 || y + height > area.y + area.height {
            break;
        }
        let r = Rect {
            x: area.x + area.width - width,
            y,
            width,
            height,
        };
        occluders.push(r);
        let border = fill.overlaid(hl.ui(t.level.group()));
        draw_box(grid, r, border, fill);
        if !title.is_empty() {
            let title = format!(" {title} ");
            let n = (title.chars().count() as u16).min(width - 2);
            grid.put_line(r.x + 1, y, n, &title, border, 1);
        }
        for (i, l) in lines.iter().enumerate() {
            grid.put_line(r.x + 1, y + 1 + i as u16, width - 2, l, fill, 1);
        }
        y += height;
    }
}

/// The which-key popup at the bottom right, above the window's last row
/// (the statusline or the message row); a scrollable one ends in a footer
/// with its position.
fn render_which_key(
    grid: &mut Grid,
    win: &Window,
    p: &crate::core::which_key::Popup,
    hl: &Highlights,
) -> Rect {
    let style = hl.ui("Pmenu");
    let title = Style {
        bold: true,
        ..style
    };
    let (w, h) = (p.width.min(win.width), p.height);
    let x = win.width - w;
    let top = win.height.saturating_sub(1).saturating_sub(h);
    let body = if p.scrollable() { h - 1 } else { h };
    for i in 0..body {
        let (text, is_title) = p
            .rows
            .get(p.scroll + i as usize)
            .map_or(("", false), |(l, t)| (l.as_str(), *t));
        grid.put_line(x, top + i, w, text, if is_title { title } else { style }, 1);
    }
    if p.scrollable() {
        let last = (p.scroll + body as usize).min(p.total());
        let footer = format!(" {}-{}/{}  ctrl-d/u ", p.scroll + 1, last, p.total());
        let pad = (w as usize).saturating_sub(footer.chars().count());
        grid.put_line(
            x,
            top + body,
            w,
            &format!("{}{footer}", " ".repeat(pad)),
            title,
            1,
        );
    }
    Rect {
        x,
        y: top,
        width: w,
        height: h,
    }
}

fn draw_separators(grid: &mut Grid, seps: &[(Rect, Axis)], style: Style) {
    for (rect, axis) in seps {
        let sym = match axis {
            Axis::Row => "│",
            Axis::Column => "─",
        };
        for dy in 0..rect.height {
            for dx in 0..rect.width {
                grid.put(
                    rect.x.saturating_add(dx),
                    rect.y.saturating_add(dy),
                    sym,
                    style,
                );
            }
        }
    }
}

/// `text` centred in the cells `x..x + width` of row `y`, cut to fit.
fn put_centred(grid: &mut Grid, x: u16, y: u16, width: u16, text: &str, style: Style) {
    let text = fit(text, width as usize);
    let w = layout_line(&text, 1).iter().map(|g| g.width).sum::<usize>() as u16;
    if w == 0 {
        return;
    }
    let x = x + (width.saturating_sub(w)) / 2;
    grid.put_line(x, y, w, &text, style, 1);
}

/// An explorer pane's filter box over its top rows: a rounded border
/// titled `Explorer` with the active toggles (`h`idden, `i`gnored,
/// `r`egex), then `> query` and the match count.
fn draw_explorer_box(grid: &mut Grid, session: &Session, win: &Window, pane: PaneId, r: Rect) {
    let Some(ex) = session
        .pane(pane)
        .and_then(|p| session.buffer(p.buffer))
        .and_then(|b| b.explorer.as_ref())
    else {
        return;
    };
    let rows = crate::core::explorer_buffers::BOX_ROWS;
    if r.width < 4 || r.height < rows {
        return;
    }
    let hl = &session.highlights;
    let normal = hl.ui("Normal");
    let border = normal.overlaid(hl.ui("FloatBorder"));
    let (right, bottom) = (r.x + r.width - 1, r.y + rows - 1);
    for y in r.y..r.y + rows {
        grid.put_line(r.x, y, r.width, "", normal, 1);
    }
    for x in r.x + 1..right {
        grid.put(x, r.y, "─", border);
        grid.put(x, bottom, "─", border);
    }
    grid.put(r.x, r.y, "╭", border);
    grid.put(right, r.y, "╮", border);
    grid.put(r.x, bottom, "╰", border);
    grid.put(right, bottom, "╯", border);
    grid.put(r.x, r.y + 1, "│", border);
    grid.put(right, r.y + 1, "│", border);
    let flags: String = [
        (ex.opts.hidden, 'h'),
        (ex.opts.ignored, 'i'),
        (ex.regex, 'r'),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, c)| *c)
    .collect();
    let title = if flags.is_empty() {
        " Explorer ".to_string()
    } else {
        format!(" Explorer  {flags} ")
    };
    put_centred(
        grid,
        r.x + 1,
        r.y,
        r.width - 2,
        &title,
        normal.overlaid(hl.ui("FloatTitle")),
    );
    let walk = ex.walk.as_ref();
    let query = match &win.prompt {
        Some(p) if p.kind == PromptKind::Filter && win.focus == pane => p.line.as_str(),
        _ => walk.map_or("", |l| l.query()),
    };
    let (x, y, w) = (r.x + 1, r.y + 1, r.width - 2);
    grid.put(x, y, ">", normal.overlaid(hl.ui("ExplorerPrompt")));
    grid.put_line(x + 1, y, w - 1, &format!(" {query}"), normal, 1);
    let count = walk.map_or(String::new(), |l| l.count_label());
    let cw = count.chars().count() as u16;
    if w > cw + query.chars().count() as u16 + 4 {
        grid.put_line(x + w - cw - 1, y, cw, &count, border, 1);
    }
}

/// A float's background, border, title, pane titles and input row frame.
fn draw_float_frame(grid: &mut Grid, session: &Session, win: &Window, f: &PanelFrame) {
    let Some(panel) = win.layout.panel(f.panel) else {
        return;
    };
    let normal = session.highlights.ui("Normal");
    let border = normal.overlaid(session.highlights.ui("FloatBorder"));
    let o = f.outer;
    for y in o.y..o.y + o.height {
        grid.put_line(o.x, y, o.width, "", normal, 1);
    }
    if panel.border && o.width >= 2 && o.height >= 2 {
        let (right, bottom) = (o.x + o.width - 1, o.y + o.height - 1);
        for x in o.x + 1..right {
            grid.put(x, o.y, "─", border);
            grid.put(x, bottom, "─", border);
        }
        for y in o.y + 1..bottom {
            grid.put(o.x, y, "│", border);
            grid.put(right, y, "│", border);
        }
        grid.put(o.x, o.y, "╭", border);
        grid.put(right, o.y, "╮", border);
        grid.put(o.x, bottom, "╰", border);
        grid.put(right, bottom, "╯", border);
    }
    if let (Some(input), Some(pane)) = (f.input, panel.input)
        && let Some(layer) = session
            .pane(pane)
            .and_then(|p| session.buffer(p.buffer))
            .and_then(|b| b.items.as_ref())
    {
        let query = match &win.prompt {
            Some(p) if p.kind == PromptKind::Filter && win.focus == pane => p.line.as_str(),
            _ => layer.query(),
        };
        let count = layer.count_label();
        let cw = count.chars().count() as u16;
        grid.put_line(
            input.x,
            input.y,
            input.width,
            &format!("> {query}"),
            normal,
            1,
        );
        if input.width > cw + 4 {
            let dim = normal.overlaid(session.highlights.ui("FloatBorder"));
            grid.put_line(input.x + input.width - cw, input.y, cw, &count, dim, 1);
        }
    }
    if let Some(input) = f.input
        && f.panes.y > input.y + 1
    {
        let y = input.y + 1;
        for x in f.inner.x..f.inner.x + f.inner.width {
            grid.put(x, y, "─", border);
        }
        if panel.border {
            grid.put(o.x, y, "├", border);
            grid.put(o.x + o.width - 1, y, "┤", border);
        }
    }
    // With an input row the panel title sits on the top border and pane
    // titles on the line under the input; without one, the first pane at
    // the top takes the panel title unless it has its own.
    let title = normal.overlaid(session.highlights.ui("FloatTitle"));
    if f.input.is_some()
        && panel.border
        && o.width > 4
        && let Some(t) = &panel.title
    {
        put_centred(grid, o.x + 2, o.y, o.width - 4, &format!(" {t} "), title);
    }
    let mut first = f.input.is_none();
    for (p, r) in win.layout.panel_rects(f) {
        if r.y != f.panes.y || f.panes.y == o.y {
            continue;
        }
        let own = session.pane(p).and_then(|p| p.title.as_deref());
        let t = if first {
            own.or(panel.title.as_deref())
        } else {
            own
        };
        first = false;
        if let Some(t) = t
            && r.width > 2
        {
            put_centred(
                grid,
                r.x + 1,
                r.y - 1,
                r.width - 2,
                &format!(" {t} "),
                title,
            );
        }
    }
}

/// The style of each char of the item rows `rows` (which start at the
/// visible range): Normal, each span's group, then `PickerMatch` over the
/// chars the query matched.
fn item_styles(
    buffer: &Buffer,
    layer: &crate::core::items::ItemLayer,
    rows: std::ops::Range<usize>,
    ns: u32,
    normal: Style,
    hl: &Highlights,
) -> Vec<Style> {
    let text = &buffer.text;
    let start = text.line_to_char(rows.start);
    let end = text.line_to_char(rows.end.min(text.len_lines()));
    let mut out = vec![normal; end - start];
    let matched = hl.resolve(ns, "PickerMatch");
    let mut groups: HashMap<&str, Style> = HashMap::new();
    for row in rows {
        let Some(item) = layer.item_at_row(row) else {
            continue;
        };
        let base = text.line_to_char(row) - start;
        let char_of = |byte: u32| {
            let byte = (byte as usize).min(item.text.len());
            item.text
                .char_indices()
                .take_while(|(i, _)| *i < byte)
                .count()
        };
        for span in &item.spans {
            let style = *groups
                .entry(span.group.as_str())
                .or_insert_with(|| normal.overlaid(hl.resolve(ns, &span.group)));
            for i in char_of(span.start)..char_of(span.end) {
                if let Some(slot) = out.get_mut(base + i) {
                    *slot = style;
                }
            }
        }
        for i in layer.hits(row) {
            if let Some(slot) = out.get_mut(base + i as usize) {
                *slot = slot.overlaid(matched);
            }
        }
    }
    out
}

fn term_styles(
    buffer: &Buffer,
    term: &crate::term::Terminal,
    rows: std::ops::Range<usize>,
    visible: std::ops::Range<usize>,
    normal: Style,
) -> Vec<Style> {
    let mut out = vec![normal; visible.len()];
    let draft_from = term
        .draft_dirty
        .then(|| term.editable_start(&buffer.text))
        .flatten();
    for row in rows {
        let line_start = buffer.text.line_to_char(row);
        let line_len = buffer.line(row).chars().count();
        let skip = term.continuation_indent(row);
        let row_st = term.screen.row_styles_from(row, skip, line_len, normal);
        let rel = line_start.saturating_sub(visible.start);
        for (i, st) in row_st.into_iter().enumerate() {
            let abs = line_start + i;
            if draft_from.is_some_and(|s| abs >= s) {
                break;
            }
            if let Some(slot) = out.get_mut(rel + i) {
                *slot = st;
            }
        }
    }
    out
}

/// What every pane of a window is drawn with.
#[derive(Clone, Copy)]
struct PaneCtx<'a> {
    session: &'a Session,
    mode: Mode,
    tab_width: usize,
    hl: &'a Highlights,
    loader: &'a SyntaxLoader,
    user_lua: Option<&'a mlua::Lua>,
    /// The search pattern whose matches are highlighted.
    search: Option<&'a regex::Regex>,
    /// Flash matches awaiting a label key, for the pane they were set in.
    flash: Option<&'a Flash>,
    subst: Option<&'a crate::core::substitute::Preview>,
    /// The ranges just yanked, for the pane they were yanked in.
    yank_flash: Option<&'a crate::core::session::YankFlash>,
    /// Highlight the primary cursor's row (explorer panes always do).
    cursorline: bool,
    /// Show absolute line numbers in the gutter.
    number: bool,
    /// Show distances from the cursor line instead of absolute numbers.
    relativenumber: bool,
    /// Invisible character markers (`list` / `listchars`), when enabled.
    list: Option<crate::core::options::ListChars>,
    /// Break wrapped lines at whitespace where it fits.
    linebreak: bool,
    /// Shift wrapped continuations by the line's indent.
    breakindent: bool,
    /// All fold ranges (for `dim_scope`).
    fold_ranges: &'a [(usize, usize)],
    indent_width: usize,
    foldenable: bool,
    fold_icons_cursorline: bool,
    indent_guides: bool,
    dim_scope: bool,
    rainbow_delimiters: bool,
    /// The buffer is over `bigfile_threshold`: no syntax or heavy visuals.
    bigfile: bool,
    /// Show diagnostic underlines/signs/markers.
    diagnostics: bool,
    /// Apply tree-sitter highlighting.
    treesitter: bool,
    /// The client terminal draws secondary cursors itself.
    multi_cursors: bool,
    /// Draw Nerd Font icons (explorer rows).
    nerd_font: bool,
}

#[derive(Clone, Copy)]
enum ListGlyph {
    Tab((char, char, Option<char>)),
    One(char),
}

/// The pattern to highlight: the open search prompt's line, else register
/// `/` while `hlsearch` is on. None when it doesn't compile.
fn search_regex(session: &Session, win: &crate::core::session::Window) -> Option<regex::Regex> {
    let pattern = match &win.prompt {
        Some(p) if matches!(p.kind, PromptKind::Search { .. }) => p.line.clone(),
        _ if win.hlsearch => session.registers().get('/')?.first()?.clone(),
        _ => return None,
    };
    if pattern.is_empty() {
        return None;
    }
    let opts = session
        .pane(win.focus)
        .map(|p| session.buffer_options(win.id, p.buffer))
        .unwrap_or_else(|| win.options.clone());
    crate::core::search::regex(&pattern, opts.ignorecase, opts.smartcase).ok()
}

/// Draws one pane; returns the terminal cursor position when `focused` and
/// the primary cursor is visible. Each glyph is styled Normal, then its
/// syntax spans (lowest key first), then Search, then Selection, then
/// Cursor.
#[allow(clippy::too_many_arguments)]
fn render_pane(
    grid: &mut Grid,
    vp: &crate::core::viewport::Viewport<'_>,
    pane: &Pane,
    buffer: &Buffer,
    focused: bool,
    ctx: &PaneCtx,
    cache: Option<&mut PaneRowCache>,
    extra: &mut Vec<(u16, u16, Cell)>,
) -> Option<(u16, u16)> {
    let PaneCtx {
        session,
        mode,
        tab_width,
        hl,
        loader,
        user_lua,
        search,
        flash,
        subst,
        yank_flash,
        cursorline,
        number,
        relativenumber,
        list,
        linebreak,
        breakindent,
        fold_ranges,
        indent_width,
        indent_guides,
        foldenable,
        fold_icons_cursorline,
        dim_scope,
        rainbow_delimiters,
        bigfile,
        diagnostics,
        treesitter,
        multi_cursors,
        nerd_font,
    } = *ctx;
    let yanked: &[(usize, usize)] = yank_flash
        .filter(|f| f.pane == pane.id && f.buffer == buffer.id && f.version == buffer.version)
        .map_or(&[], |f| &f.ranges);
    let yank_style = hl.resolve(pane.hl_ns, "IncSearch");
    let chrome = vp.chrome();
    let full = chrome.body;
    let rect = chrome.text;
    let fold_w = chrome.fold_width;
    let sign_w = chrome.sign_width;
    let num_w = chrome.number_width;
    let git_w = chrome.git_width;
    let normal = match focused {
        true => hl.resolve(pane.hl_ns, "Normal"),
        false => hl
            .resolve(pane.hl_ns, "Normal")
            .overlaid(hl.resolve(pane.hl_ns, "NormalNC")),
    };
    let shown_sel = pane.shown_selection();
    let ranges = shown_sel.ranges();
    let primary = shown_sel.primary_index();
    let num_cursor = {
        let r = &ranges[primary];
        let pos = if mode == Mode::Insert {
            r.head
        } else {
            r.cursor()
        };
        buffer.text.char_to_line(pos.min(buffer.text.len_chars()))
    };
    let shown_lines = vp.shown_lines();
    let special = vp.is_special();
    let sticky_lines = vp.sticky_headers();
    let sticky_rows = sticky_lines.len();
    let wrap_active = vp.wrap_active();
    let drows = vp.display_rows();
    let vis_lines = vp.visible_lines();
    let (first, last) = (vis_lines.start, vis_lines.end);
    let styled_lines = vp.styled_lines();
    let visible =
        buffer.text.line_to_char(styled_lines.start)..buffer.text.line_to_char(styled_lines.end);
    let multi_diags;
    let diagnostics: &[Diagnostic] = if !diagnostics {
        &[]
    } else {
        match &buffer.multi {
            Some(_) => {
                multi_diags = session.multi_diagnostics(buffer.id, visible.clone());
                &multi_diags[..]
            }
            None => buffer.diagnostics(),
        }
    };
    let mut mark_signs: HashMap<usize, (String, Style)> = HashMap::new();
    let buf_marks = session.buffer_marks(buffer.id);
    if !buf_marks.is_empty() {
        let mark_style = hl.resolve(pane.hl_ns, "MarkSign");
        for (name, at) in buf_marks {
            let row = buffer.text.char_to_line(at.min(buffer.text.len_chars()));
            if (first..last).contains(&row) {
                mark_signs.insert(row, (name.to_string(), mark_style));
            }
        }
    }
    let special_layers = if special {
        let base_zero = Style::default();
        let syntax = match (&buffer.items, &buffer.multi, &buffer.term) {
            (Some(layer), _, _) => {
                item_styles(buffer, layer, first..last, pane.hl_ns, base_zero, hl)
            }
            (None, Some(_), None) if !treesitter => vec![Style::default(); visible.len()],
            (None, Some(multi), _) => multi_styles(
                session,
                multi,
                visible.clone(),
                pane.hl_ns,
                base_zero,
                hl,
                rainbow_delimiters,
            ),
            (None, None, Some(term)) => {
                term_styles(buffer, term, first..last, visible.clone(), base_zero)
            }
            (None, None, None) if bigfile || !treesitter => vec![Style::default(); visible.len()],
            (None, None, None) => syntax_styles(
                buffer,
                visible.clone(),
                pane.hl_ns,
                base_zero,
                hl,
                loader,
                user_lua,
                rainbow_delimiters,
            ),
        };
        let ext = extmark_layers(buffer, first..last, visible.clone(), pane.hl_ns, hl);
        let diags = diagnostic_marks(&buffer.text, diagnostics, first..last, visible.clone());
        let multi_rows = buffer.multi.as_ref().map(|m| {
            m.rows(&buffer.text, first..last, |b| {
                session.buffer(b).map(|x| &x.text)
            })
        });
        Some((syntax, ext, diags, multi_rows))
    } else {
        None
    };
    let line_nr = normal.overlaid(hl.resolve(pane.hl_ns, "LineNr"));
    let sign_col = normal.overlaid(hl.resolve(pane.hl_ns, "SignColumn"));
    let fold_col = hl.resolve(pane.hl_ns, "FoldColumn");
    let separator = normal.overlaid(hl.resolve(pane.hl_ns, "MultiSeparator"));
    // Search matches, or the `:s` preview's (painted `Search` alike).
    let subst = subst.filter(|p| p.pane == pane.id && p.buffer == buffer.id);
    let mut found: Vec<std::ops::Range<usize>> =
        subst.map(|p| p.matches.clone()).unwrap_or_default();
    if let Some(re) = search {
        let ms = crate::core::search::matches_in(&buffer.text, re, visible.clone());
        found.extend(ms.iter().map(|r| r.from()..r.to()));
    }
    let mut searched = vec![false; if found.is_empty() { 0 } else { visible.len() }];
    for r in found {
        let (a, b) = (r.start.max(visible.start), r.end.min(visible.end));
        if a < b {
            for slot in &mut searched[a - visible.start..b - visible.start] {
                *slot = true;
            }
        }
    }
    let flash = flash.filter(|f| f.panes.contains(&(pane.id, buffer.id)));
    let mut flashed = vec![false; if flash.is_some() { visible.len() } else { 0 }];
    let mut flashed_current = vec![false; if flash.is_some() { visible.len() } else { 0 }];
    let mut flash_labels: HashMap<usize, (char, Option<u8>)> = HashMap::new();
    if let Some(f) = flash {
        for m in f.matches.iter().filter(|m| m.pane == pane.id) {
            let (a, b) = (m.start.max(visible.start), m.end.min(visible.end));
            if a < b {
                for slot in &mut flashed[a - visible.start..b - visible.start] {
                    *slot = true;
                }
                if m.current {
                    for slot in &mut flashed_current[a - visible.start..b - visible.start] {
                        *slot = true;
                    }
                }
            }
            // The label sits just after the match (`label.after`): over
            // the following char, or a virtual cell at the line end.
            if let Some(l) = m.label.filter(|_| m.end <= visible.end) {
                flash_labels.entry(m.end).or_insert((l, m.rainbow));
            }
        }
    }
    let flash_match_style = hl.resolve(pane.hl_ns, "FlashMatch");
    let flash_current_style = hl.resolve(pane.hl_ns, "FlashCurrent");
    let flash_label_style = |rainbow: Option<u8>| match rainbow {
        Some(n) => hl.resolve(pane.hl_ns, &format!("FlashRainbow{}", n % 6 + 1)),
        None => hl.resolve(pane.hl_ns, "FlashLabel"),
    };
    let backdrop_style = hl.resolve(pane.hl_ns, "FlashBackdrop");
    let backdrop = flash.is_some_and(|f| f.backdrop);
    let search_style = hl.resolve(pane.hl_ns, "Search");
    let underline: [Style; 4] =
        SEVERITIES.map(|s| hl.resolve(pane.hl_ns, &format!("DiagnosticUnderline{}", s.group())));
    let virtual_text: [Style; 4] =
        SEVERITIES.map(|s| hl.resolve(pane.hl_ns, &format!("DiagnosticVirtualText{}", s.group())));
    let diag_sign: [Style; 4] =
        SEVERITIES.map(|s| hl.resolve(pane.hl_ns, &format!("DiagnosticSign{}", s.group())));
    let selection = hl.resolve(pane.hl_ns, "Selection");
    let (_, mode_group) =
        statusline::mode_name(mode, pane.frozen().is_some(), buffer.term.is_some());
    let primary_style = hl.resolve(pane.hl_ns, &format!("Cursor{mode_group}"));
    let (secondary_style, inactive_style) = (
        hl.resolve(pane.hl_ns, "CursorSecondary"),
        hl.resolve(pane.hl_ns, "CursorInactive"),
    );
    // A live terminal app draws its own cursor.
    let live_term = buffer
        .term
        .as_ref()
        .is_some_and(|t| mode == Mode::Insert && !t.draft_dirty && !t.local_insert);
    let paint_style = |p: Paint| match p {
        Paint::Group(g) => hl.resolve(pane.hl_ns, g),
        Paint::Rgb(c) => Style {
            fg: Color::Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8),
            ..Style::default()
        },
    };
    let mut terminal_cursor = None;
    // Wrapping replaces horizontal scrolling.
    let hscroll = vp.hscroll();
    let width = rect.width as usize;
    let suppress_cursorline = buffer
        .term
        .as_ref()
        .is_some_and(|t| mode == Mode::Insert || t.in_alt_screen());
    // An explorer's cursorline is its cursor; elsewhere it follows focus
    // and hides in Insert mode.
    let cursor_row = (!suppress_cursorline
        && (buffer.explorer.is_some() || (cursorline && focused && mode != Mode::Insert)))
        .then_some(num_cursor);
    let paren_style = hl.resolve(pane.hl_ns, "MatchParen");
    let parens: Vec<usize> = match ranges[primary].cursor() {
        c if focused
            && mode != Mode::Insert
            && buffer.items.is_none()
            && buffer.explorer.is_none()
            && buffer.term.is_none()
            && matches!(
                buffer.text.get_char(c),
                Some('(' | ')' | '[' | ']' | '{' | '}')
            ) =>
        {
            crate::core::motion::matching_bracket_in(&buffer.text, c, visible.clone())
                .map_or(vec![], |m| vec![c, m])
        }
        _ => vec![],
    };
    let cursorline_style = hl.resolve(pane.hl_ns, "CursorLine");
    let whitespace_style = hl.resolve(pane.hl_ns, "Whitespace");
    let nontext_style = hl.resolve(pane.hl_ns, "NonText");
    let match_style = hl.resolve(pane.hl_ns, "PickerMatch");
    let pane_list = list
        .filter(|_| buffer.explorer.is_none() && buffer.items.is_none() && buffer.term.is_none());
    let decors = buffer
        .explorer
        .as_ref()
        .map(|ex| crate::core::explorer::decor_rows(&buffer.text, ex, first..last, nerd_font));

    // Indent guides and the cursor's indent block (scope): contiguous
    // lines at or deeper than the cursor line, blanks included.
    let indent_w = indent_width.max(1);
    let guides_ok = indent_guides && !special && !bigfile;
    let line_ind = |i: usize| crate::core::viewport::line_indent(&buffer.line(i), tab_width);
    let cursor_indent = line_ind(num_cursor);
    let scope_level = cursor_indent / indent_w;
    let (mut scope_lo, mut scope_hi) = (num_cursor, num_cursor + 1);
    // Only visible rows paint the scope, so the scan stops at the view
    // (unbounded, a top-level cursor walked the whole file every frame).
    if guides_ok && scope_level > 0 {
        while scope_lo > first {
            let l = scope_lo - 1;
            if !buffer.line(l).trim().is_empty() && line_ind(l) < cursor_indent {
                break;
            }
            scope_lo = l;
        }
        while scope_hi < last
            && (buffer.line(scope_hi).trim().is_empty() || line_ind(scope_hi) >= cursor_indent)
        {
            scope_hi += 1;
        }
    }
    let indent_styles: [Style; 8] =
        std::array::from_fn(|i| hl.resolve(pane.hl_ns, &format!("SnacksIndent{}", i + 1)));
    let indent_scope_styles: [Style; 8] =
        std::array::from_fn(|i| hl.resolve(pane.hl_ns, &format!("SnacksIndentScope{}", i + 1)));
    // Dim scope: the innermost fold range holding the cursor.
    let dim_style = hl.resolve(pane.hl_ns, "Dim");
    let dim_range = if dim_scope && !special && !bigfile {
        fold_ranges
            .iter()
            .copied()
            .filter(|&(a, b)| a <= num_cursor && num_cursor <= b)
            .min_by_key(|&(a, b)| b - a)
    } else {
        None
    };

    let scrollbar_ok = chrome.has_scrollbar;
    let thumb_style = hl.resolve(pane.hl_ns, "ScrollbarThumb");

    let folded_style = hl.resolve(pane.hl_ns, "Folded");
    let context_style = hl.resolve(pane.hl_ns, "Context");
    let main_h = rect.height.saturating_sub(sticky_rows as u16);
    if !special {
        let cache_key = CacheKey {
            buf_id: buffer.id,
            buf_version: buffer.version,
            syntax_rev: buffer.syntax.as_ref().map_or(0, |s| s.rev()),
            extmarks_rev: buffer.extmarks.revision(),
            diag_rev: ctx.diagnostics.then(|| buffer.diag_rev()),
            hl_gen: hl.generation(),
            hl_ns: pane.hl_ns,
            focused,
            width: rect.width,
            hscroll,
            tab_width,
            indent_width,
            indent_guides,
            dim_scope,
            rainbow_delimiters,
            rainbow_vis: (rainbow_delimiters && !bigfile && treesitter && buffer.syntax.is_some())
                .then_some((visible.start, visible.end)),
            bigfile,
            treesitter,
            diagnostics_on: ctx.diagnostics,
            nerd_font,
            wrap: wrap_active,
            linebreak,
            breakindent,
            list: pane_list,
        };
        let mut local_cache;
        let cache = match cache {
            Some(c) => c,
            None => {
                local_cache = PaneRowCache::default();
                &mut local_cache
            }
        };
        if cache.key.as_ref() != Some(&cache_key) {
            cache.rows.clear();
            cache.key = Some(cache_key);
        }
        let mut misses = Vec::new();
        let mut has_virt = false;
        for &drow in drows {
            if matches!(drow, crate::core::viewport::Row::Virt { .. }) {
                has_virt = true;
            } else if !cache.rows.contains_key(&drow) && !misses.contains(&drow) {
                misses.push(drow);
            }
        }
        #[cfg(test)]
        let miss_count = misses.len();
        let rainbow_syntax = if rainbow_delimiters
            && !bigfile
            && treesitter
            && buffer.syntax.is_some()
            && (!misses.is_empty() || !sticky_lines.is_empty())
        {
            Some(syntax_styles(
                buffer,
                visible.clone(),
                pane.hl_ns,
                Style::default(),
                hl,
                loader,
                user_lua,
                true,
            ))
        } else {
            None
        };

        for (i, &sline) in sticky_lines.iter().enumerate() {
            let y = rect.y + i as u16;
            let sbase = normal.overlaid(context_style);
            grid.put_line(full.x, y, full.width, "", sbase, tab_width);
            let sline_text = buffer.line(sline);
            let sls = buffer.text.line_to_char(sline);
            let local_syn;
            let (syn_start, syn_slice): (usize, &[Style]) = if let Some(ref rs) = rainbow_syntax {
                (visible.start, rs.as_slice())
            } else if !bigfile && treesitter && buffer.syntax.is_some() {
                let sle = buffer.text.line_to_char(sline + 1);
                local_syn = syntax_styles(
                    buffer,
                    sls..sle,
                    pane.hl_ns,
                    Style::default(),
                    hl,
                    loader,
                    user_lua,
                    false,
                );
                (sls, local_syn.as_slice())
            } else {
                (sls, &[])
            };
            for g in layout_line(&sline_text, tab_width) {
                let Some(clip) = vp.clip_glyph(g.col, g.width) else {
                    if g.col >= hscroll + width {
                        break;
                    }
                    continue;
                };
                let rel = (sls + g.char_start).checked_sub(syn_start);
                let st = sbase.overlaid(
                    rel.and_then(|j| syn_slice.get(j))
                        .copied()
                        .unwrap_or_default(),
                );
                match clip {
                    crate::core::viewport::GlyphClip::CutLeft { blank_cols } => {
                        for c in 0..blank_cols {
                            grid.put(rect.x + c, y, " ", st);
                        }
                    }
                    crate::core::viewport::GlyphClip::Full { offset } => {
                        let blank = g.symbol.chars().all(|c| c == ' ');
                        for c in 0..g.width {
                            let sym = if blank {
                                " "
                            } else if c == 0 {
                                g.symbol.as_str()
                            } else {
                                ""
                            };
                            grid.put(rect.x + offset + c as u16, y, sym, st);
                        }
                    }
                }
            }
        }

        if !misses.is_empty() {
            let miss_line_first = misses.iter().map(|r| r.line()).min().unwrap();
            let miss_line_last = misses.iter().map(|r| r.line()).max().unwrap() + 1;
            let miss_chars =
                buffer.text.line_to_char(miss_line_first)..buffer.text.line_to_char(miss_line_last);
            let owned_syn;
            let (styles_start, syntax_slice): (usize, &[Style]) =
                if let Some(ref rs) = rainbow_syntax {
                    (visible.start, rs.as_slice())
                } else if !bigfile && treesitter && buffer.syntax.is_some() {
                    owned_syn = syntax_styles(
                        buffer,
                        miss_chars.clone(),
                        pane.hl_ns,
                        Style::default(),
                        hl,
                        loader,
                        user_lua,
                        false,
                    );
                    (miss_chars.start, owned_syn.as_slice())
                } else {
                    (miss_chars.start, &[])
                };
            let ext_miss = extmark_layers(
                buffer,
                miss_line_first..miss_line_last,
                miss_chars.clone(),
                pane.hl_ns,
                hl,
            );
            let diags_miss = diagnostic_marks(
                &buffer.text,
                diagnostics,
                miss_line_first..miss_line_last,
                miss_chars.clone(),
            );
            let base_ctx = BaseRowCtx {
                buffer,
                tab_width,
                indent_w,
                width,
                hscroll,
                normal,
                folded_style,
                whitespace_style,
                nontext_style,
                indent_styles: &indent_styles,
                virtual_text: &virtual_text,
                underline: &underline,
                guides_ok,
                dim_ok: dim_scope && !bigfile,
                wrap_active,
                breakindent,
                pane_list,
                styles_start,
                syntax: syntax_slice,
                ext: &ext_miss,
                diags: &diags_miss,
            };
            for drow in misses {
                let built = build_base_row(&base_ctx, drow);
                cache.rows.insert(drow, built);
            }
        }
        #[cfg(test)]
        {
            cache.last_rendered_rows = miss_count;
        }
        let virt_ext = if has_virt {
            extmark_layers(
                buffer,
                first..last,
                buffer.text.line_to_char(first)..buffer.text.line_to_char(last),
                pane.hl_ns,
                hl,
            )
        } else {
            ExtMarks::default()
        };

        let flash_rainbow_styles: [Style; 6] =
            std::array::from_fn(|n| hl.resolve(pane.hl_ns, &format!("FlashRainbow{}", n + 1)));
        let flash_label_plain = hl.resolve(pane.hl_ns, "FlashLabel");
        let over_ctx = OverlayCtx {
            buffer,
            full,
            rect,
            fold_w,
            sign_w,
            num_w,
            git_w,
            tab_width,
            hscroll,
            indent_w,
            number,
            relativenumber,
            num_cursor,
            mode,
            focused,
            live_term,
            sign_col,
            fold_col,
            fold_ranges: if foldenable { fold_ranges } else { &[] },
            fold_icons_cursorline,
            line_nr,
            cursorline_style,
            dim_style,
            search_style,
            flash_match_style,
            flash_current_style,
            backdrop_style,
            paren_style,
            selection,
            yank_style,
            primary_style,
            secondary_style,
            inactive_style,
            multi_cursors,
            indent_scope_styles: &indent_scope_styles,
            diag_sign: &diag_sign,
            flash_rainbow_styles: &flash_rainbow_styles,
            flash_label_plain,
            cursor_row,
            dim_range,
            scope_level,
            scope_lo,
            scope_hi,
            vis_start: visible.start,
            searched: &searched,
            flashed: &flashed,
            flashed_current: &flashed_current,
            backdrop,
            flash_labels: &flash_labels,
            parens: &parens,
            yanked,
            ranges,
            primary,
            mark_signs: &mark_signs,
        };
        for row in 0..main_h {
            let y = rect.y + sticky_rows as u16 + row;
            let Some(drow) = drows.get(row as usize).copied() else {
                grid.put_line(full.x, y, full.width, "", normal, tab_width);
                paint_sign_bands(grid, &over_ctx, y, sign_col);
                continue;
            };
            if let crate::core::viewport::Row::Virt { line: vline, k } = drow {
                grid.put_line(full.x, y, full.width, "", normal, tab_width);
                paint_sign_bands(grid, &over_ctx, y, sign_col);
                if let Some(chunks) = virt_ext.virt_rows.get(&vline).and_then(|rows| rows.get(k)) {
                    let mut col = 0usize;
                    for (text, st) in chunks {
                        col = draw_eol_span(
                            grid,
                            (rect, y),
                            0,
                            col,
                            text,
                            normal.overlaid(*st),
                            tab_width,
                        );
                    }
                }
                continue;
            }
            let base = &cache.rows[&drow];
            if let Some(pos) = paint_base_row_with_overlays(grid, base, drow, y, &over_ctx, extra) {
                terminal_cursor = Some(pos);
            }
        }
        cache.rows.retain(|k, _| drows.contains(k));
    } else {
        let left = chrome.gutter_width;
        let (syntax, ext, diags, multi_rows) = special_layers.expect("special");
        for row in 0..main_h {
            let y = rect.y + sticky_rows as u16 + row;
            let Some(drow) = drows.get(row as usize).copied() else {
                grid.put_line(full.x, y, full.width, "", normal, tab_width);
                if sign_w > 0 {
                    grid.put_line(full.x, y, sign_w, "", sign_col, tab_width);
                }
                continue;
            };
            if let crate::core::viewport::Row::Virt { line: vline, k } = drow {
                grid.put_line(full.x, y, full.width, "", normal, tab_width);
                if sign_w > 0 {
                    grid.put_line(full.x, y, sign_w, "", sign_col, tab_width);
                }
                if let Some(chunks) = ext.virt_rows.get(&vline).and_then(|rows| rows.get(k)) {
                    let mut col = 0usize;
                    for (text, st) in chunks {
                        col = draw_eol_span(
                            grid,
                            (rect, y),
                            0,
                            col,
                            text,
                            normal.overlaid(*st),
                            tab_width,
                        );
                    }
                }
                continue;
            }
            let (idx, seg, is_fold, fold_end) = match drow {
                crate::core::viewport::Row::Text { line, seg } => (line, seg, false, line),
                crate::core::viewport::Row::Fold { start, end } => {
                    (start, crate::core::viewport::Seg::WHOLE_LINE, true, end)
                }
                crate::core::viewport::Row::Virt { .. } => unreachable!(),
            };
            let first_seg = seg.char_start == 0;
            let line = buffer.line(idx);
            let line_start = buffer.text.line_to_char(idx);
            let line_end = line_start + line.chars().count();
            let glyphs = layout_line(&line, tab_width);
            let is_last_seg = seg.char_end >= line_end - line_start;
            // Paint-column shift for this segment: terminal continuation lines
            // align after the prompt, and wrapped lines align at breakindent.
            let term_indent = buffer
                .term
                .as_ref()
                .map_or(0, |t| t.continuation_indent(idx));
            let indent = if term_indent > 0 {
                term_indent
            } else if wrap_active && breakindent && !first_seg {
                crate::core::viewport::line_indent(&line, tab_width)
            } else {
                0
            };
            let shift: isize = indent as isize - seg.col as isize;
            let decor = decors.as_ref().and_then(|d| d.get(idx - first));
            let on_cursor = cursor_row == Some(idx);
            let dimmed = dim_range.is_some_and(|(a, b)| !(a <= idx && idx <= b));
            let leading_chars = line.chars().take_while(|&c| c == ' ' || c == '\t').count();
            let guide_row = guides_ok && !is_fold && first_seg;
            let is_multi_header = matches!(
                multi_rows.as_ref().and_then(|r| r.get(idx - first)),
                Some(Row::Header { .. })
            );
            // listchars paint whole lines; while wrapping they are off (v1).
            let row_list = pane_list.filter(|_| !is_multi_header && !wrap_active);
            let trail_from = if row_list.is_some_and(|lc| lc.trail.is_some()) {
                line.chars().count()
                    - line
                        .chars()
                        .rev()
                        .take_while(|&c| c == ' ' || c == '\t')
                        .count()
            } else {
                usize::MAX
            };
            let row_base = ext
                .line_hl
                .get(&idx)
                .copied()
                .map_or(normal, |lh| normal.overlaid(lh));
            let row_normal = if on_cursor {
                row_base.overlaid(cursorline_style)
            } else {
                row_base
            };
            grid.put_line(full.x, y, full.width, "", row_normal, tab_width);
            // The selected ranges touching this row (ranges are sorted and
            // disjoint), so each glyph checks only those.
            let first_range = ranges.partition_point(|r| r.to() <= line_start);
            let row_ranges: Vec<_> = ranges[first_range..]
                .iter()
                .take_while(|r| r.from() <= line_end)
                .filter(|r| !r.is_empty())
                .collect();

            // Inline/overlay virtual text starting on this row, by
            // absolute char (fold rows show none).
            let chunks_width = |chunks: &[(String, Style)]| -> usize {
                chunks
                    .iter()
                    .map(|(t, _)| {
                        layout_line(t, tab_width)
                            .last()
                            .map_or(0, |g| g.col + g.width)
                    })
                    .sum()
            };
            type Chunks<'a> = &'a Vec<(String, Style)>;
            let mut row_inline: Vec<(usize, usize, Chunks)> = Vec::new();
            let mut row_overlay: Vec<(usize, Chunks)> = Vec::new();
            if !is_fold {
                for (k, chunks) in &ext.inline {
                    if *k >= line_start && *k < line_end {
                        row_inline.push((*k, chunks_width(chunks), chunks));
                    }
                }
                for (k, chunks) in &ext.overlay {
                    if *k >= line_start && *k < line_end {
                        row_overlay.push((*k, chunks));
                    }
                }
                row_inline.sort_by_key(|(k, _, _)| *k);
                row_overlay.sort_by_key(|(k, _)| *k);
            }
            let inline_before = |rel: usize| -> usize {
                row_inline
                    .iter()
                    .filter(|(k, _, _)| *k - line_start <= rel)
                    .map(|(_, w, _)| *w)
                    .sum()
            };
            let mut shift_acc = 0usize;
            let mut overlay_cells: Vec<(String, Style)> = Vec::new();
            let mut overlay_idx = 0usize;
            for g in &glyphs {
                if decor.is_some_and(|d| g.char_start >= d.visible) {
                    break;
                }
                if g.char_start < seg.char_start || g.char_start >= seg.char_end {
                    continue;
                }
                let gcol = (g.col as isize + shift).max(0) as usize;
                let (abs_start, abs_end) = (line_start + g.char_start, line_start + g.char_end);
                // Inline virtual text at this glyph paints before it and
                // pushes it and everything after right.
                for &(k, _, chunks) in &row_inline {
                    if k == abs_start {
                        let mut col = gcol + shift_acc;
                        for (text, st) in chunks {
                            col = draw_eol_span(
                                grid,
                                (rect, y),
                                hscroll,
                                col,
                                text,
                                row_normal.overlaid(*st),
                                tab_width,
                            );
                        }
                        shift_acc = col.saturating_sub(gcol);
                    }
                }
                if let Some(&(_, chunks)) = row_overlay.iter().find(|(k, _)| *k == abs_start) {
                    overlay_cells.clear();
                    overlay_idx = 0;
                    for (text, st) in chunks {
                        let style = row_normal.overlaid(*st);
                        for og in layout_line(text, tab_width) {
                            overlay_cells.push((og.symbol.clone(), style));
                            for _ in 1..og.width {
                                overlay_cells.push((String::new(), style));
                            }
                        }
                    }
                }
                let pcol = gcol + shift_acc;
                if pcol + g.width <= hscroll {
                    continue;
                }
                let selected = row_ranges
                    .iter()
                    .any(|r| r.from() < abs_end && abs_start < r.to());
                let rel = abs_start.checked_sub(visible.start);
                let mut base =
                    row_base.overlaid(rel.and_then(|i| syntax.get(i)).copied().unwrap_or_default());
                if dimmed {
                    base = base.overlaid(dim_style);
                }
                // Indent guide: a space in the leading whitespace at the
                // left edge of an indent step (left-aligned in its block).
                let guide_glyph = guide_row
                    && g.char_start < leading_chars
                    && buffer.text.char(abs_start) == ' '
                    && gcol.is_multiple_of(indent_w);
                if guide_glyph {
                    let st = if scope_level > 0
                        && scope_lo <= idx
                        && idx < scope_hi
                        && gcol == (scope_level - 1) * indent_w
                    {
                        indent_scope_styles[(scope_level - 1) % 8]
                    } else {
                        indent_styles[(gcol / indent_w) % 8]
                    };
                    base = base.overlaid(st);
                }
                if let Some(&st) = rel.and_then(|i| ext.hl.get(i)) {
                    base = base.overlaid(st);
                }
                let list_glyph = row_list.and_then(|lc| {
                    if g.char_end - g.char_start == 1
                        && (g.symbol.starts_with(' ') || g.symbol == "\u{00a0}")
                    {
                        match buffer.text.char(abs_start) {
                            '\t' => lc.tab.map(ListGlyph::Tab),
                            ' ' if g.char_start >= trail_from => lc.trail.map(ListGlyph::One),
                            '\u{00a0}' => lc.nbsp.map(ListGlyph::One),
                            _ => None,
                        }
                    } else {
                        None
                    }
                });
                if list_glyph.is_some() {
                    base = base.overlaid(whitespace_style);
                }
                if let Some(sev) = rel.and_then(|i| diags.under.get(i)).copied().flatten() {
                    base = base.overlaid(underline[sev as usize - 1]);
                }
                if let Some(d) = decor.filter(|d| d.name.contains(&g.char_start)) {
                    for p in &d.name_paint {
                        base = base.overlaid(paint_style(*p));
                    }
                    if d.hits.contains(&g.char_start) {
                        base = base.overlaid(match_style);
                    }
                }
                if on_cursor {
                    base = base.overlaid(cursorline_style);
                }
                if rel.and_then(|i| searched.get(i)).copied().unwrap_or(false) {
                    base = base.overlaid(search_style);
                }
                if rel
                    .and_then(|i| flashed_current.get(i))
                    .copied()
                    .unwrap_or(false)
                {
                    base = base.overlaid(flash_current_style);
                } else if rel.and_then(|i| flashed.get(i)).copied().unwrap_or(false) {
                    base = base.overlaid(flash_match_style);
                } else if backdrop {
                    base = base.overlaid(backdrop_style);
                }
                if parens.contains(&abs_start) {
                    base = base.overlaid(paren_style);
                }
                let label = flash_labels.get(&abs_start).copied();
                let style = if selected {
                    base.overlaid(selection)
                } else {
                    base
                };
                // Over Selection: a yank keeps the selection, so it would hide it.
                let style = if yanked.iter().any(|&(a, b)| a < abs_end && abs_start < b) {
                    style.overlaid(yank_style)
                } else {
                    style
                };
                let style = match label {
                    Some((_, rainbow)) => style.overlaid(flash_label_style(rainbow)),
                    None => style,
                };
                if let Some(ListGlyph::Tab((a, b, c_opt))) = list_glyph {
                    let end_col = (pcol + g.width).min(hscroll + width);
                    for col in pcol.max(hscroll)..end_col {
                        let k = col - pcol;
                        let ch = if k == 0 {
                            label.map_or(a, |(l, _)| l)
                        } else if let Some(c) = c_opt.filter(|_| k + 1 == g.width) {
                            c
                        } else {
                            b
                        };
                        let mut buf = [0u8; 4];
                        grid.put(
                            rect.x + (col - hscroll) as u16,
                            y,
                            ch.encode_utf8(&mut buf),
                            style,
                        );
                    }
                    if pcol + g.width > hscroll + width {
                        break;
                    }
                    continue;
                }
                if pcol < hscroll {
                    // Cut by the left edge: the visible part is blank.
                    for c in hscroll..(pcol + g.width).min(hscroll + width) {
                        grid.put(rect.x + (c - hscroll) as u16, y, " ", style);
                    }
                    continue;
                }
                let off = pcol - hscroll;
                if off + g.width > width {
                    break;
                }
                let list_text;
                let label_text;
                let symbol = match (label, list_glyph) {
                    (Some((l, _)), _) => {
                        label_text = l.to_string();
                        label_text.as_str()
                    }
                    (None, Some(ListGlyph::One(ch))) => {
                        list_text = ch.to_string();
                        list_text.as_str()
                    }
                    (None, _) if guide_glyph => "│",
                    (None, _) => g.symbol.as_str(),
                };
                let blank = label.is_none() && symbol.chars().all(|c| c == ' ');
                for c in 0..g.width {
                    let (sym, cstyle) = if overlay_idx < overlay_cells.len() {
                        let (s, st) = overlay_cells[overlay_idx].clone();
                        overlay_idx += 1;
                        (s, st)
                    } else {
                        (
                            if blank {
                                " ".to_string()
                            } else if c == 0 {
                                symbol.to_string()
                            } else {
                                String::new()
                            },
                            style,
                        )
                    };
                    grid.put(rect.x + (off + c) as u16, y, &sym, cstyle);
                }
            }

            // A label after a match that ends the line goes in the virtual
            // cell just past the last glyph.
            if is_last_seg
                && !is_fold
                && let Some(&(l, rainbow)) = flash_labels.get(&line_end)
            {
                let col = glyphs
                    .last()
                    .map_or(0, |g| (g.col + g.width) as isize + shift)
                    .max(0) as usize
                    + inline_before(line_end - line_start);
                if col >= hscroll && col - hscroll < width {
                    grid.put(
                        rect.x + (col - hscroll) as u16,
                        y,
                        &l.to_string(),
                        flash_label_style(rainbow),
                    );
                }
            }

            if is_fold {
                // The fold row: the start line, then how much it hides.
                let total = glyphs.last().map_or(0, |g| g.col + g.width);
                let start_col = total.min(hscroll + width);
                let suffix = format!(" ⋯ +{}", fold_end - idx);
                for (k, ch) in suffix.chars().enumerate() {
                    let col = start_col + k;
                    if col < hscroll || col - hscroll >= width {
                        break;
                    }
                    let mut buf = [0u8; 4];
                    grid.put(
                        rect.x + (col - hscroll) as u16,
                        y,
                        ch.encode_utf8(&mut buf),
                        row_normal.overlaid(folded_style),
                    );
                }
            }

            if let Some(d) = decor {
                let shift = |col: usize| (col + left as usize).checked_sub(hscroll);
                if let Some((mark, paint)) = d.mark {
                    let col = glyphs
                        .iter()
                        .take_while(|g| g.char_start < d.visible)
                        .last()
                        .map_or(0, |g| g.col + g.width);
                    if let Some(x) = shift(col).filter(|x| *x < full.width as usize) {
                        let (x, style) = (full.x + x as u16, grid.get(full.x + x as u16, y).style);
                        grid.put(x, y, &mark.to_string(), style.overlaid(paint_style(paint)));
                    }
                }
                if let Some((icon, paint)) = d.right.filter(|_| full.width >= 4) {
                    // One cell in from the edge.
                    let x = full.x + full.width - 2;
                    let style = grid.get(x, y).style.overlaid(paint_style(paint));
                    grid.put(x, y, &icon.to_string(), style);
                }
                for (i, (ch, paint)) in d.prefix.iter().enumerate() {
                    let Some(x) = i.checked_sub(hscroll).filter(|x| *x < full.width as usize)
                    else {
                        continue;
                    };
                    let x = full.x + x as u16;
                    // The tree is chrome: a selection of the indentation under
                    // it doesn't show.
                    let mut style = row_normal;
                    if let Some(p) = paint {
                        style = style.overlaid(paint_style(*p));
                    }
                    grid.put(x, y, &ch.to_string(), style);
                }
            }

            if sign_w > 0 && (first_seg || is_fold) {
                let sign_base = if on_cursor {
                    sign_col.overlaid(cursorline_style)
                } else {
                    sign_col
                };
                if let Some((text, st)) = mark_signs.get(&idx).or_else(|| ext.signs.get(&idx)) {
                    grid.put_line(full.x, y, sign_w, text, sign_base.overlaid(*st), tab_width);
                } else if let Some(d) = diags.eol.get(&idx) {
                    grid.put_line(
                        full.x,
                        y,
                        sign_w,
                        DIAG_SIGN,
                        sign_base.overlaid(diag_sign[d.severity as usize - 1]),
                        tab_width,
                    );
                } else {
                    grid.put_line(full.x, y, sign_w, "", sign_base, tab_width);
                }
            }

            match multi_rows.as_ref().and_then(|r| r.get(idx - first)) {
                Some(Row::Line(n)) if left > 0 => {
                    let w = left as usize - 1;
                    let style = line_nr.overlaid(if on_cursor {
                        cursorline_style
                    } else {
                        Style::default()
                    });
                    grid.put_line(full.x, y, left, &format!("{n:>w$} "), style, tab_width);
                }
                Some(Row::Header { separator: true }) => {
                    let rule = "╌".repeat(rect.width as usize);
                    grid.put_line(rect.x, y, rect.width, &rule, separator, tab_width);
                }
                _ if num_w > 0
                    && (first_seg || is_fold)
                    && buffer.multi.is_none()
                    && buffer.explorer.is_none()
                    && buffer.items.is_none() =>
                {
                    let n = if relativenumber && idx != num_cursor {
                        idx.abs_diff(num_cursor)
                    } else if number {
                        idx + 1
                    } else {
                        0
                    };
                    let w = num_w as usize - 1;
                    let mut style = ext
                        .number_hl
                        .get(&idx)
                        .copied()
                        .map_or(line_nr, |nhl| line_nr.overlaid(nhl));
                    if on_cursor {
                        style = style.overlaid(cursorline_style);
                    }
                    grid.put_line(
                        full.x + sign_w,
                        y,
                        num_w,
                        &format!("{n:>w$} "),
                        style,
                        tab_width,
                    );
                }
                _ => {}
            }

            let mut eol_col = glyphs
                .last()
                .map_or(0, |g| ((g.col + g.width) as isize + shift).max(0) as usize)
                + inline_before(line_end - line_start);
            // End-of-line virtual text belongs to the line's last row.
            if !is_fold && is_last_seg {
                if let Some(d) = diags.eol.get(&idx) {
                    // One cell after the line's last cell.
                    let first = d.message.lines().next().unwrap_or("");
                    eol_col = draw_eol_span(
                        grid,
                        (rect, y),
                        hscroll,
                        eol_col + 1,
                        &format!("■ {first}"),
                        row_normal.overlaid(virtual_text[d.severity as usize - 1]),
                        tab_width,
                    );
                }
                if let Some(chunks) = ext.virt_text.get(&idx) {
                    let mut col = eol_col + 1;
                    for (text, st) in chunks {
                        col = draw_eol_span(
                            grid,
                            (rect, y),
                            hscroll,
                            col,
                            text,
                            row_normal.overlaid(*st),
                            tab_width,
                        );
                    }
                }
            }
            if let Some(lc) = row_list
                && width > 0
            {
                let line_cols = glyphs.last().map_or(0, |g| g.col + g.width);
                let nt = row_normal.overlaid(nontext_style);
                let mut buf = [0u8; 4];
                if hscroll > 0
                    && line_cols > 0
                    && let Some(pc) = lc.precedes
                {
                    if rect.width > 1 && grid.get(rect.x + 1, y).symbol.is_empty() {
                        let st = grid.get(rect.x + 1, y).style;
                        grid.put(rect.x + 1, y, " ", st);
                    }
                    grid.put(rect.x, y, pc.encode_utf8(&mut buf), nt);
                }
                if line_cols > hscroll + width
                    && let Some(ec) = lc.extends
                {
                    let ex = rect.x + rect.width - 1;
                    if rect.width > 1 && grid.get(ex, y).symbol.is_empty() {
                        let st = grid.get(ex - 1, y).style;
                        grid.put(ex - 1, y, " ", st);
                    }
                    grid.put(ex, y, ec.encode_utf8(&mut buf), nt);
                }
            }

            let mut row_cursors = Vec::new();
            for (i, r) in ranges.iter().enumerate() {
                let mut pos = if mode == Mode::Insert {
                    r.head
                } else {
                    r.cursor()
                };
                if inside_crlf(&buffer.text, pos) {
                    pos -= 1;
                }
                if pos < line_start || pos > line_end {
                    continue;
                }
                // In an explorer the hidden suffix takes no cells: a cursor in
                // it (or on the line break) sits just after the name.
                let rel = decor.map_or(pos - line_start, |d| (pos - line_start).min(d.visible));
                let found = glyphs
                    .iter()
                    .find(|g| g.char_start <= rel && rel < g.char_end);
                let (col, cw) = match found {
                    Some(g) if g.char_start >= seg.char_start && g.char_start < seg.char_end => (
                        ((g.col as isize + shift).max(0) as usize) + inline_before(g.char_start),
                        g.width,
                    ),
                    Some(_) => continue,
                    None if is_last_seg => (
                        ((char_col(&line, rel, tab_width) as isize + shift).max(0) as usize)
                            + inline_before(rel),
                        1,
                    ),
                    None => continue,
                };
                if col < hscroll || col - hscroll >= width {
                    continue;
                }
                let x = rect.x + (col - hscroll) as u16;
                row_cursors.push((i, x, cw));
            }

            let paint_block = |grid: &mut Grid, x: u16, cw: usize, over: Style| {
                for c in 0..cw {
                    let cx = x + c as u16;
                    if cx >= rect.x + rect.width {
                        break;
                    }
                    let style = grid.get(cx, y).style.overlaid(over);
                    grid.set_style(cx, y, style);
                }
            };
            for &(i, x, cw) in &row_cursors {
                match (focused, i == primary) {
                    (true, true) => {
                        terminal_cursor = Some((x, y));
                        if !live_term {
                            paint_block(grid, x, cw, primary_style);
                        }
                    }
                    (false, _) => paint_block(grid, x, cw, inactive_style),
                    (true, false) if multi_cursors => extra.push((x, y, grid.get(x, y).clone())),
                    // Secondary cursors are blocks in every mode; only the
                    // primary takes the mode's shape and colour.
                    (true, false) => paint_block(grid, x, cw, secondary_style),
                }
            }
        }
    }
    // Scrollbar: a thumb over the visible window on the pane's last text
    // column, hidden while the whole buffer fits.
    if scrollbar_ok && main_h > 0 && (first > 0 || last < shown_lines) {
        let total = shown_lines.max(1);
        let h = main_h as usize;
        let row_of_line = |l: usize| (l * h / total).min(h - 1);
        let (t0, t1) = (
            row_of_line(first),
            row_of_line(last.saturating_sub(1).max(first)),
        );
        let x = rect.x + rect.width - 1;
        for r in t0..=t1 {
            let y = rect.y + sticky_rows as u16 + r as u16;
            let style = grid.get(x, y).style.overlaid(thumb_style);
            grid.put(x, y, "█", style);
        }
    }
    terminal_cursor
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CacheKey {
    buf_id: crate::core::ids::BufferId,
    buf_version: i32,
    syntax_rev: u64,
    extmarks_rev: u64,
    diag_rev: Option<u64>,
    hl_gen: u64,
    hl_ns: u32,
    focused: bool,
    width: u16,
    hscroll: usize,
    tab_width: usize,
    indent_width: usize,
    indent_guides: bool,
    dim_scope: bool,
    rainbow_delimiters: bool,
    rainbow_vis: Option<(usize, usize)>,
    bigfile: bool,
    treesitter: bool,
    diagnostics_on: bool,
    nerd_font: bool,
    wrap: bool,
    linebreak: bool,
    breakindent: bool,
    list: Option<crate::core::options::ListChars>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PaneRowCache {
    key: Option<CacheKey>,
    rows: HashMap<crate::core::viewport::Row, BaseRow>,
    #[cfg(test)]
    pub(crate) last_rendered_rows: usize,
}

#[derive(Clone, Copy, Debug)]
enum CellMeta {
    Empty,
    Decor {
        raw: Style,
    },
    Glyph {
        abs_start: usize,
        abs_end: usize,
        col_in_glyph: u16,
        is_list_tab: bool,
        cut_left: bool,
        guide_gcol: Option<usize>,
    },
}

#[derive(Clone, Copy, Debug)]
struct GuideInfo {
    col: u16,
    pre_guide: Style,
    post_guide: Style,
}

#[derive(Clone, Debug)]
struct BaseRow {
    cells: Vec<Cell>,
    meta: Vec<CellMeta>,
    /// Populated only when `dim_scope` is active: `(pre_dim, post_dim)` per cell.
    dim_layers: Option<Vec<(Style, Style)>>,
    guides: Vec<GuideInfo>,
    row_base: Style,
    line_start: usize,
    line_end: usize,
    shift: isize,
    is_fold: bool,
    is_last_seg: bool,
    first_seg: bool,
    eol_col: usize,
    has_precedes: bool,
    has_extends: bool,
    inline_offsets: Vec<(usize, usize)>,
    ext_sign: Option<(String, Style)>,
    ext_right_sign: Option<(String, Style)>,
    ext_number_hl: Option<Style>,
    diag_sign_sev: Option<Severity>,
}

struct BaseRowCtx<'a> {
    buffer: &'a Buffer,
    tab_width: usize,
    indent_w: usize,
    width: usize,
    hscroll: usize,
    normal: Style,
    folded_style: Style,
    whitespace_style: Style,
    nontext_style: Style,
    indent_styles: &'a [Style; 8],
    virtual_text: &'a [Style; 4],
    underline: &'a [Style; 4],
    guides_ok: bool,
    dim_ok: bool,
    wrap_active: bool,
    breakindent: bool,
    pane_list: Option<crate::core::options::ListChars>,
    styles_start: usize,
    syntax: &'a [Style],
    ext: &'a ExtMarks,
    diags: &'a DiagMarks<'a>,
}

struct OverlayCtx<'a> {
    buffer: &'a Buffer,
    full: Rect,
    rect: Rect,
    fold_w: u16,
    sign_w: u16,
    num_w: u16,
    git_w: u16,
    tab_width: usize,
    hscroll: usize,
    indent_w: usize,
    number: bool,
    relativenumber: bool,
    num_cursor: usize,
    mode: Mode,
    focused: bool,
    live_term: bool,
    sign_col: Style,
    fold_col: Style,
    /// The folds to draw icons for (none without `foldenable`).
    fold_ranges: &'a [(usize, usize)],
    fold_icons_cursorline: bool,
    line_nr: Style,
    cursorline_style: Style,
    dim_style: Style,
    search_style: Style,
    flash_match_style: Style,
    flash_current_style: Style,
    backdrop_style: Style,
    paren_style: Style,
    selection: Style,
    yank_style: Style,
    primary_style: Style,
    secondary_style: Style,
    inactive_style: Style,
    multi_cursors: bool,
    indent_scope_styles: &'a [Style; 8],
    diag_sign: &'a [Style; 4],
    flash_rainbow_styles: &'a [Style; 6],
    flash_label_plain: Style,
    cursor_row: Option<usize>,
    dim_range: Option<(usize, usize)>,
    scope_level: usize,
    scope_lo: usize,
    scope_hi: usize,
    vis_start: usize,
    searched: &'a [bool],
    flashed: &'a [bool],
    flashed_current: &'a [bool],
    backdrop: bool,
    flash_labels: &'a HashMap<usize, (char, Option<u8>)>,
    parens: &'a [usize],
    yanked: &'a [(usize, usize)],
    ranges: &'a [crate::core::selection::Range],
    primary: usize,
    mark_signs: &'a HashMap<usize, (String, Style)>,
}

fn put_decor_cell(
    cells: &mut [Cell],
    meta: &mut [CellMeta],
    off: usize,
    sym: &str,
    base: Style,
    raw: Style,
) {
    if let (Some(c), Some(m)) = (cells.get_mut(off), meta.get_mut(off)) {
        c.symbol.clear();
        c.symbol.push_str(sym);
        c.style = base.overlaid(raw);
        *m = CellMeta::Decor { raw };
    }
}

#[allow(clippy::too_many_arguments)]
fn put_decor_span(
    cells: &mut [Cell],
    meta: &mut [CellMeta],
    hscroll: usize,
    col: usize,
    text: &str,
    row_base: Style,
    raw: Style,
    tab_width: usize,
) -> usize {
    let width = cells.len();
    let glyphs = layout_line(text, tab_width);
    let end = col + glyphs.last().map_or(0, |g| g.col + g.width);
    for g in glyphs {
        let g_col = col + g.col;
        if g_col + g.width <= hscroll || g_col < hscroll {
            continue;
        }
        let off = g_col - hscroll;
        if off + g.width > width {
            break;
        }
        if g.symbol.chars().all(|c| c == ' ') {
            for c in 0..g.width {
                put_decor_cell(cells, meta, off + c, " ", row_base, raw);
            }
        } else {
            put_decor_cell(cells, meta, off, &g.symbol, row_base, raw);
            for c in 1..g.width {
                put_decor_cell(cells, meta, off + c, "", row_base, raw);
            }
        }
    }
    end
}

fn build_base_row(ctx: &BaseRowCtx<'_>, drow: crate::core::viewport::Row) -> BaseRow {
    let (idx, seg, is_fold, fold_end) = match drow {
        crate::core::viewport::Row::Text { line, seg } => (line, seg, false, line),
        crate::core::viewport::Row::Fold { start, end } => {
            (start, crate::core::viewport::Seg::WHOLE_LINE, true, end)
        }
        crate::core::viewport::Row::Virt { .. } => unreachable!(),
    };
    let first_seg = seg.char_start == 0;
    let line = ctx.buffer.line(idx);
    let line_start = ctx.buffer.text.line_to_char(idx);
    let line_end = line_start + line.chars().count();
    let glyphs = layout_line(&line, ctx.tab_width);
    let is_last_seg = seg.char_end >= line_end - line_start;
    let indent = if ctx.wrap_active && ctx.breakindent && !first_seg {
        crate::core::viewport::line_indent(&line, ctx.tab_width)
    } else {
        0
    };
    let shift: isize = indent as isize - seg.col as isize;
    let leading_chars = line.chars().take_while(|&c| c == ' ' || c == '\t').count();
    let guide_row = ctx.guides_ok && !is_fold && first_seg;
    let row_list = ctx.pane_list.filter(|_| !ctx.wrap_active);
    let trail_from = if row_list.is_some_and(|lc| lc.trail.is_some()) {
        line.chars().count()
            - line
                .chars()
                .rev()
                .take_while(|&c| c == ' ' || c == '\t')
                .count()
    } else {
        usize::MAX
    };
    let row_base = ctx
        .ext
        .line_hl
        .get(&idx)
        .copied()
        .map_or(ctx.normal, |lh| ctx.normal.overlaid(lh));

    let width = ctx.width;
    let mut cells = vec![
        Cell {
            symbol: " ".into(),
            style: row_base,
        };
        width
    ];
    let mut meta = vec![CellMeta::Empty; width];
    let mut dim_layers = ctx
        .dim_ok
        .then(|| vec![(row_base, Style::default()); width]);
    let mut guides = Vec::new();

    let chunks_width = |chunks: &[(String, Style)]| -> usize {
        chunks
            .iter()
            .map(|(t, _)| {
                layout_line(t, ctx.tab_width)
                    .last()
                    .map_or(0, |g| g.col + g.width)
            })
            .sum()
    };
    type Chunks<'a> = &'a Vec<(String, Style)>;
    let mut row_inline: Vec<(usize, usize, Chunks)> = Vec::new();
    let mut row_overlay: Vec<(usize, Chunks)> = Vec::new();
    if !is_fold {
        for (k, chunks) in &ctx.ext.inline {
            if *k >= line_start && *k < line_end {
                row_inline.push((*k, chunks_width(chunks), chunks));
            }
        }
        for (k, chunks) in &ctx.ext.overlay {
            if *k >= line_start && *k < line_end {
                row_overlay.push((*k, chunks));
            }
        }
        row_inline.sort_by_key(|(k, _, _)| *k);
        row_overlay.sort_by_key(|(k, _)| *k);
    }
    let inline_offsets: Vec<(usize, usize)> = row_inline
        .iter()
        .map(|(k, w, _)| (*k - line_start, *w))
        .collect();
    let inline_before = |rel: usize| -> usize {
        inline_offsets
            .iter()
            .filter(|(k, _)| *k <= rel)
            .map(|(_, w)| *w)
            .sum()
    };

    let mut shift_acc = 0usize;
    let mut overlay_cells: Vec<(String, Style)> = Vec::new();
    let mut overlay_idx = 0usize;
    for g in &glyphs {
        if g.char_start < seg.char_start || g.char_start >= seg.char_end {
            continue;
        }
        let gcol = (g.col as isize + shift).max(0) as usize;
        let (abs_start, abs_end) = (line_start + g.char_start, line_start + g.char_end);
        for &(k, _, chunks) in &row_inline {
            if k == abs_start {
                let mut col = gcol + shift_acc;
                for (text, st) in chunks {
                    col = put_decor_span(
                        &mut cells,
                        &mut meta,
                        ctx.hscroll,
                        col,
                        text,
                        row_base,
                        *st,
                        ctx.tab_width,
                    );
                }
                shift_acc = col.saturating_sub(gcol);
            }
        }
        if let Some(&(_, chunks)) = row_overlay.iter().find(|(k, _)| *k == abs_start) {
            overlay_cells.clear();
            overlay_idx = 0;
            for (text, st) in chunks {
                for og in layout_line(text, ctx.tab_width) {
                    overlay_cells.push((og.symbol.clone(), *st));
                    for _ in 1..og.width {
                        overlay_cells.push((String::new(), *st));
                    }
                }
            }
        }
        let pcol = gcol + shift_acc;
        if pcol + g.width <= ctx.hscroll {
            continue;
        }
        let rel = abs_start.checked_sub(ctx.styles_start);
        let pre_dim = row_base.overlaid(
            rel.and_then(|i| ctx.syntax.get(i))
                .copied()
                .unwrap_or_default(),
        );
        let guide_glyph = guide_row
            && gcol > 0
            && g.char_start < leading_chars
            && ctx.buffer.text.char(abs_start) == ' '
            && gcol.is_multiple_of(ctx.indent_w);
        let guide_style = if guide_glyph {
            ctx.indent_styles[(gcol / ctx.indent_w) % 8]
        } else {
            Style::default()
        };
        let mut post_guide = Style::default();
        if let Some(&st) = rel.and_then(|i| ctx.ext.hl.get(i)) {
            post_guide = post_guide.overlaid(st);
        }
        let list_glyph = row_list.and_then(|lc| {
            if g.char_end - g.char_start == 1
                && (g.symbol.starts_with(' ') || g.symbol == "\u{00a0}")
            {
                match ctx.buffer.text.char(abs_start) {
                    '\t' => lc.tab.map(ListGlyph::Tab),
                    ' ' if g.char_start >= trail_from => lc.trail.map(ListGlyph::One),
                    '\u{00a0}' => lc.nbsp.map(ListGlyph::One),
                    _ => None,
                }
            } else {
                None
            }
        });
        if list_glyph.is_some() {
            post_guide = post_guide.overlaid(ctx.whitespace_style);
        }
        if let Some(sev) = rel.and_then(|i| ctx.diags.under.get(i)).copied().flatten() {
            post_guide = post_guide.overlaid(ctx.underline[sev as usize - 1]);
        }
        let post_dim = guide_style.overlaid(post_guide);
        let base_st = pre_dim.overlaid(post_dim);

        if let Some(ListGlyph::Tab((a, b, c_opt))) = list_glyph {
            let end_col = (pcol + g.width).min(ctx.hscroll + width);
            for col in pcol.max(ctx.hscroll)..end_col {
                let k = col - pcol;
                let ch = if k == 0 {
                    a
                } else if let Some(c) = c_opt.filter(|_| k + 1 == g.width) {
                    c
                } else {
                    b
                };
                let mut buf = [0u8; 4];
                let off = col - ctx.hscroll;
                cells[off] = Cell {
                    symbol: ch.encode_utf8(&mut buf).into(),
                    style: base_st,
                };
                meta[off] = CellMeta::Glyph {
                    abs_start,
                    abs_end,
                    col_in_glyph: k as u16,
                    is_list_tab: true,
                    cut_left: false,
                    guide_gcol: None,
                };
                if let Some(dl) = dim_layers.as_mut() {
                    dl[off] = (pre_dim, post_dim);
                }
            }
            if pcol + g.width > ctx.hscroll + width {
                break;
            }
            continue;
        }
        if pcol < ctx.hscroll {
            for col in ctx.hscroll..(pcol + g.width).min(ctx.hscroll + width) {
                let off = col - ctx.hscroll;
                cells[off] = Cell {
                    symbol: " ".into(),
                    style: base_st,
                };
                meta[off] = CellMeta::Glyph {
                    abs_start,
                    abs_end,
                    col_in_glyph: (col - pcol) as u16,
                    is_list_tab: false,
                    cut_left: true,
                    guide_gcol: None,
                };
                if let Some(dl) = dim_layers.as_mut() {
                    dl[off] = (pre_dim, post_dim);
                }
            }
            continue;
        }
        let off = pcol - ctx.hscroll;
        if off + g.width > width {
            break;
        }
        let mut list_buf = [0u8; 4];
        let symbol: &str = match list_glyph {
            Some(ListGlyph::One(ch)) => ch.encode_utf8(&mut list_buf),
            _ if guide_glyph => "│",
            _ => g.symbol.as_str(),
        };
        let blank = symbol.chars().all(|c| c == ' ');
        for c in 0..g.width {
            let x = off + c;
            if overlay_idx < overlay_cells.len() {
                let (s, raw_st) = overlay_cells[overlay_idx].clone();
                overlay_idx += 1;
                cells[x] = Cell {
                    symbol: s,
                    style: row_base.overlaid(raw_st),
                };
                meta[x] = CellMeta::Decor { raw: raw_st };
            } else {
                let sym = if blank {
                    " ".into()
                } else if c == 0 {
                    symbol.into()
                } else {
                    String::new()
                };
                cells[x] = Cell {
                    symbol: sym,
                    style: base_st,
                };
                let guide_gcol = guide_glyph.then_some(gcol);
                meta[x] = CellMeta::Glyph {
                    abs_start,
                    abs_end,
                    col_in_glyph: c as u16,
                    is_list_tab: false,
                    cut_left: false,
                    guide_gcol,
                };
                if let Some(dl) = dim_layers.as_mut() {
                    dl[x] = (pre_dim, post_dim);
                }
                if guide_glyph {
                    guides.push(GuideInfo {
                        col: x as u16,
                        pre_guide: pre_dim,
                        post_guide,
                    });
                }
            }
        }
    }

    if is_fold {
        let total = glyphs.last().map_or(0, |g| g.col + g.width);
        let start_col = total.min(ctx.hscroll + width);
        let suffix = format!(" ⋯ +{}", fold_end - idx);
        for (k, ch) in suffix.chars().enumerate() {
            let col = start_col + k;
            if col < ctx.hscroll || col - ctx.hscroll >= width {
                break;
            }
            let mut buf = [0u8; 4];
            put_decor_cell(
                &mut cells,
                &mut meta,
                col - ctx.hscroll,
                ch.encode_utf8(&mut buf),
                row_base,
                ctx.folded_style,
            );
        }
    }

    let mut eol_col = glyphs
        .last()
        .map_or(0, |g| ((g.col + g.width) as isize + shift).max(0) as usize)
        + inline_before(line_end - line_start);
    let eol_base = eol_col;
    if !is_fold && is_last_seg {
        if let Some(d) = ctx.diags.eol.get(&idx) {
            let first = d.message.lines().next().unwrap_or("");
            let raw = ctx.virtual_text[d.severity as usize - 1];
            eol_col = put_decor_span(
                &mut cells,
                &mut meta,
                ctx.hscroll,
                eol_col + 1,
                &format!("■ {first}"),
                row_base,
                raw,
                ctx.tab_width,
            );
        }
        if let Some(chunks) = ctx.ext.virt_text.get(&idx) {
            let mut col = eol_col + 1;
            for (text, st) in chunks {
                col = put_decor_span(
                    &mut cells,
                    &mut meta,
                    ctx.hscroll,
                    col,
                    text,
                    row_base,
                    *st,
                    ctx.tab_width,
                );
            }
        }
    }

    let mut has_precedes = false;
    let mut has_extends = false;
    if let Some(lc) = row_list
        && width > 0
    {
        let line_cols = glyphs.last().map_or(0, |g| g.col + g.width);
        let mut buf = [0u8; 4];
        if ctx.hscroll > 0
            && line_cols > 0
            && let Some(pc) = lc.precedes
        {
            if width > 1 && cells[1].symbol.is_empty() {
                cells[1].symbol = " ".into();
            }
            put_decor_cell(
                &mut cells,
                &mut meta,
                0,
                pc.encode_utf8(&mut buf),
                row_base,
                ctx.nontext_style,
            );
            has_precedes = true;
        }
        if line_cols > ctx.hscroll + width
            && let Some(ec) = lc.extends
        {
            let ex = width - 1;
            if width > 1 && cells[ex].symbol.is_empty() {
                cells[ex - 1].symbol = " ".into();
            }
            put_decor_cell(
                &mut cells,
                &mut meta,
                ex,
                ec.encode_utf8(&mut buf),
                row_base,
                ctx.nontext_style,
            );
            has_extends = true;
        }
    }

    BaseRow {
        cells,
        meta,
        dim_layers,
        guides,
        row_base,
        line_start,
        line_end,
        shift,
        is_fold,
        is_last_seg,
        first_seg,
        eol_col: eol_base,
        has_precedes,
        has_extends,
        inline_offsets,
        ext_sign: ctx.ext.signs.get(&idx).cloned(),
        ext_right_sign: ctx.ext.right_signs.get(&idx).cloned(),
        ext_number_hl: ctx.ext.number_hl.get(&idx).copied(),
        diag_sign_sev: ctx.diags.eol.get(&idx).map(|d| d.severity),
    }
}

/// Gutter markers, kept together so a plainer set can replace them: a
/// closed fold's start line, an open fold's start line, and a line's most severe diagnostic.
const FOLD_CLOSED: &str = "›";
const FOLD_OPEN: &str = "⌄";
const DIAG_SIGN: &str = "●";

/// Paints the sign, git and fold columns of row `y` blank in `style`.
fn paint_sign_bands(grid: &mut Grid, ctx: &OverlayCtx<'_>, y: u16, style: Style) {
    let x = ctx.full.x;
    if ctx.sign_w > 0 {
        grid.put_line(x, y, ctx.sign_w, "", style, ctx.tab_width);
    }
    if ctx.git_w + ctx.fold_w > 0 {
        let git_x = x + ctx.sign_w + ctx.num_w;
        grid.put_line(git_x, y, ctx.git_w + ctx.fold_w, "", style, ctx.tab_width);
    }
}

fn paint_base_row_with_overlays(
    grid: &mut Grid,
    base: &BaseRow,
    drow: crate::core::viewport::Row,
    y: u16,
    ctx: &OverlayCtx<'_>,
    extra: &mut Vec<(u16, u16, Cell)>,
) -> Option<(u16, u16)> {
    let idx = drow.line();
    let on_cursor = ctx.cursor_row == Some(idx);
    let dimmed = ctx.dim_range.is_some_and(|(a, b)| !(a <= idx && idx <= b));
    let row_normal = if on_cursor {
        base.row_base.overlaid(ctx.cursorline_style)
    } else {
        base.row_base
    };
    grid.put_line(ctx.full.x, y, ctx.full.width, "", row_normal, ctx.tab_width);

    let first_range = ctx.ranges.partition_point(|r| r.to() <= base.line_start);
    let row_ranges: Vec<_> = ctx.ranges[first_range..]
        .iter()
        .take_while(|r| r.from() <= base.line_end)
        .filter(|r| !r.is_empty())
        .collect();
    let in_scope_row = ctx.scope_level > 0 && ctx.scope_lo <= idx && idx < ctx.scope_hi;
    let scope_gcol = (ctx.scope_level > 0).then(|| (ctx.scope_level - 1) * ctx.indent_w);
    let flash_label_style = |rainbow: Option<u8>| match rainbow {
        Some(n) => ctx.flash_rainbow_styles[n as usize % 6],
        None => ctx.flash_label_plain,
    };

    let row_yanked = ctx
        .yanked
        .iter()
        .any(|&(a, b)| a < base.line_end && base.line_start < b);
    let clean_row = !on_cursor
        && !dimmed
        && !in_scope_row
        && row_ranges.is_empty()
        && ctx.searched.is_empty()
        && ctx.flashed.is_empty()
        && ctx.flashed_current.is_empty()
        && !ctx.backdrop
        && ctx.flash_labels.is_empty()
        && ctx.parens.is_empty()
        && !row_yanked;

    let width = base.cells.len();
    if clean_row {
        for (x, cell) in base.cells.iter().enumerate() {
            grid.put(ctx.rect.x + x as u16, y, &cell.symbol, cell.style);
        }
    } else {
        for x in 0..width {
            let cell = &base.cells[x];
            match base.meta[x] {
                CellMeta::Empty => {
                    grid.put(ctx.rect.x + x as u16, y, " ", row_normal);
                }
                CellMeta::Decor { raw } => {
                    let st = if on_cursor {
                        row_normal.overlaid(raw)
                    } else {
                        cell.style
                    };
                    grid.put(ctx.rect.x + x as u16, y, &cell.symbol, st);
                }
                CellMeta::Glyph {
                    abs_start,
                    abs_end,
                    col_in_glyph,
                    is_list_tab,
                    cut_left,
                    guide_gcol,
                } => {
                    let mut st = if in_scope_row && guide_gcol == scope_gcol {
                        let g = base
                            .guides
                            .iter()
                            .find(|gi| gi.col as usize == x)
                            .expect("guide info matches meta");
                        let mut s = g.pre_guide;
                        if dimmed {
                            s = s.overlaid(ctx.dim_style);
                        }
                        s.overlaid(ctx.indent_scope_styles[(ctx.scope_level - 1) % 8])
                            .overlaid(g.post_guide)
                    } else if dimmed {
                        let (pre, post) =
                            base.dim_layers.as_ref().expect("dim_layers when dim_scope")[x];
                        pre.overlaid(ctx.dim_style).overlaid(post)
                    } else {
                        cell.style
                    };

                    if on_cursor {
                        st = st.overlaid(ctx.cursorline_style);
                    }
                    let rel = abs_start.checked_sub(ctx.vis_start);
                    if rel
                        .and_then(|i| ctx.searched.get(i))
                        .copied()
                        .unwrap_or(false)
                    {
                        st = st.overlaid(ctx.search_style);
                    }
                    if rel
                        .and_then(|i| ctx.flashed_current.get(i))
                        .copied()
                        .unwrap_or(false)
                    {
                        st = st.overlaid(ctx.flash_current_style);
                    } else if rel
                        .and_then(|i| ctx.flashed.get(i))
                        .copied()
                        .unwrap_or(false)
                    {
                        st = st.overlaid(ctx.flash_match_style);
                    } else if ctx.backdrop {
                        st = st.overlaid(ctx.backdrop_style);
                    }
                    if ctx.parens.contains(&abs_start) {
                        st = st.overlaid(ctx.paren_style);
                    }
                    if row_ranges
                        .iter()
                        .any(|r| r.from() < abs_end && abs_start < r.to())
                    {
                        st = st.overlaid(ctx.selection);
                    }
                    if row_yanked
                        && ctx
                            .yanked
                            .iter()
                            .any(|&(a, b)| a < abs_end && abs_start < b)
                    {
                        st = st.overlaid(ctx.yank_style);
                    }
                    let label = ctx.flash_labels.get(&abs_start).copied();
                    if let Some((_, rainbow)) = label {
                        st = st.overlaid(flash_label_style(rainbow));
                    }

                    let label_buf;
                    let sym = match label {
                        Some(_) if cut_left => cell.symbol.as_str(),
                        Some((l, _)) if col_in_glyph == 0 => {
                            label_buf = l.to_string();
                            label_buf.as_str()
                        }
                        Some(_) if is_list_tab => cell.symbol.as_str(),
                        Some(_) => "",
                        None => cell.symbol.as_str(),
                    };
                    grid.put(ctx.rect.x + x as u16, y, sym, st);
                }
            }
        }
    }

    if base.is_last_seg
        && !base.is_fold
        && let Some(&(l, rainbow)) = ctx.flash_labels.get(&base.line_end)
        && base.eol_col >= ctx.hscroll
        && base.eol_col - ctx.hscroll < width
    {
        let off = base.eol_col - ctx.hscroll;
        let occluded_by_listchar =
            (off == 0 && base.has_precedes) || (off + 1 == width && base.has_extends);
        if !occluded_by_listchar {
            grid.put(
                ctx.rect.x + off as u16,
                y,
                &l.to_string(),
                flash_label_style(rainbow),
            );
        }
    }

    if base.first_seg || base.is_fold {
        let sign_base = if on_cursor {
            ctx.sign_col.overlaid(ctx.cursorline_style)
        } else {
            ctx.sign_col
        };
        paint_sign_bands(grid, ctx, y, sign_base);
        let marker = if ctx.fold_icons_cursorline && idx != ctx.num_cursor {
            ""
        } else if base.is_fold {
            FOLD_CLOSED
        } else if ctx.fold_ranges.binary_search_by_key(&idx, |r| r.0).is_ok() {
            FOLD_OPEN
        } else {
            ""
        };
        let sign_x = ctx.full.x;
        if ctx.sign_w == 0 {
        } else if let Some((text, st)) = ctx.mark_signs.get(&idx).or(base.ext_sign.as_ref()) {
            let st = sign_base.overlaid(*st);
            grid.put_line(sign_x, y, ctx.sign_w, text, st, ctx.tab_width);
        } else if let Some(sev) = base.diag_sign_sev {
            let st = sign_base.overlaid(ctx.diag_sign[sev as usize - 1]);
            grid.put_line(sign_x, y, ctx.sign_w, DIAG_SIGN, st, ctx.tab_width);
        }
        let git_x = sign_x + ctx.sign_w + ctx.num_w;
        if let Some((text, st)) = base.ext_right_sign.as_ref().filter(|_| ctx.git_w > 0) {
            let st = sign_base.overlaid(*st);
            grid.put_line(git_x, y, ctx.git_w, text, st, ctx.tab_width);
        }
        if ctx.fold_w > 0 && !marker.is_empty() {
            let st = sign_base.overlaid(ctx.fold_col);
            grid.put_line(git_x + ctx.git_w, y, ctx.fold_w, marker, st, ctx.tab_width);
        }
    }

    if ctx.num_w > 0 && (base.first_seg || base.is_fold) {
        let n = if ctx.relativenumber && idx != ctx.num_cursor {
            idx.abs_diff(ctx.num_cursor)
        } else if ctx.number {
            idx + 1
        } else {
            0
        };
        let w = ctx.num_w as usize - 1;
        let mut style = base
            .ext_number_hl
            .map_or(ctx.line_nr, |nhl| ctx.line_nr.overlaid(nhl));
        if on_cursor {
            style = style.overlaid(ctx.cursorline_style);
        }
        grid.put_line(
            ctx.full.x + ctx.sign_w,
            y,
            ctx.num_w,
            &format!("{n:>w$} "),
            style,
            ctx.tab_width,
        );
    }

    let mut hits: Vec<(usize, usize)> = Vec::new();
    for (i, r) in ctx.ranges.iter().enumerate() {
        let mut pos = if ctx.mode == Mode::Insert {
            r.head
        } else {
            r.cursor()
        };
        if inside_crlf(&ctx.buffer.text, pos) {
            pos -= 1;
        }
        if pos >= base.line_start && pos <= base.line_end {
            hits.push((i, pos));
        }
    }
    if hits.is_empty() {
        return None;
    }

    let seg = match drow {
        crate::core::viewport::Row::Text { seg, .. } => seg,
        crate::core::viewport::Row::Fold { .. } => crate::core::viewport::Seg::WHOLE_LINE,
        crate::core::viewport::Row::Virt { .. } => unreachable!(),
    };
    let line = ctx.buffer.line(idx);
    let glyphs = layout_line(&line, ctx.tab_width);
    let inline_before = |rel: usize| -> usize {
        base.inline_offsets
            .iter()
            .filter(|(k, _)| *k <= rel)
            .map(|(_, w)| *w)
            .sum()
    };
    let mut row_cursors = Vec::with_capacity(hits.len());
    for (i, pos) in hits {
        let rel = pos - base.line_start;
        let found = glyphs
            .iter()
            .find(|g| g.char_start <= rel && rel < g.char_end);
        let (col, cw) = match found {
            Some(g) if g.char_start >= seg.char_start && g.char_start < seg.char_end => (
                ((g.col as isize + base.shift).max(0) as usize) + inline_before(g.char_start),
                g.width,
            ),
            Some(_) => continue,
            None if base.is_last_seg => (
                ((char_col(&line, rel, ctx.tab_width) as isize + base.shift).max(0) as usize)
                    + inline_before(rel),
                1,
            ),
            None => continue,
        };
        if col < ctx.hscroll || col - ctx.hscroll >= width {
            continue;
        }
        let x = ctx.rect.x + (col - ctx.hscroll) as u16;
        row_cursors.push((i, x, cw));
    }

    let paint_block = |grid: &mut Grid, x: u16, cw: usize, over: Style| {
        for c in 0..cw {
            let cx = x + c as u16;
            if cx >= ctx.rect.x + ctx.rect.width {
                break;
            }
            let style = grid.get(cx, y).style.overlaid(over);
            grid.set_style(cx, y, style);
        }
    };
    let mut terminal_cursor = None;
    for &(i, x, cw) in &row_cursors {
        match (ctx.focused, i == ctx.primary) {
            (true, true) => {
                terminal_cursor = Some((x, y));
                if !ctx.live_term {
                    paint_block(grid, x, cw, ctx.primary_style);
                }
            }
            (false, _) => paint_block(grid, x, cw, ctx.inactive_style),
            (true, false) if ctx.multi_cursors => extra.push((x, y, grid.get(x, y).clone())),
            (true, false) => paint_block(grid, x, cw, ctx.secondary_style),
        }
    }
    terminal_cursor
}

#[derive(Default)]
struct ExtMarks {
    hl: Vec<Style>,
    line_hl: HashMap<usize, Style>,
    virt_text: HashMap<usize, Vec<(String, Style)>>,
    /// Inline virtual text by absolute char (the mark's start).
    inline: HashMap<usize, Vec<(String, Style)>>,
    /// Overlay virtual text by absolute char (the mark's start).
    overlay: HashMap<usize, Vec<(String, Style)>>,
    /// Virtual lines per buffer line, marks in (priority, id) order.
    virt_rows: HashMap<usize, Vec<Vec<(String, Style)>>>,
    signs: HashMap<usize, (String, Style)>,
    right_signs: HashMap<usize, (String, Style)>,
    number_hl: HashMap<usize, Style>,
}

fn extmark_layers<'a>(
    buffer: &'a Buffer,
    lines: std::ops::Range<usize>,
    visible: std::ops::Range<usize>,
    ns: u32,
    hl: &Highlights,
) -> ExtMarks {
    if buffer.extmarks.all().is_empty() || lines.start >= lines.end {
        return ExtMarks::default();
    }
    let len = buffer.text.len_chars();
    let mark_end = if lines.end >= buffer.line_count() {
        len + 1
    } else {
        visible.end
    };
    let mut marks: Vec<_> = buffer
        .extmarks
        .overlapping(visible.start..mark_end)
        .collect();
    if marks.is_empty() {
        return ExtMarks::default();
    }
    marks.sort_by_key(|m| (m.priority, m.id));
    let mut resolved: HashMap<&'a str, Style> = HashMap::new();
    let mut resolve = |name: &'a str| *resolved.entry(name).or_insert_with(|| hl.resolve(ns, name));
    let mut out = ExtMarks::default();
    for m in marks {
        if let Some(name) = m.hl.as_deref() {
            let st = resolve(name);
            if st != Style::default() {
                let from = m.start.max(visible.start) - visible.start;
                let to = m.end.min(visible.end).saturating_sub(visible.start);
                if from < to {
                    if out.hl.is_empty() {
                        out.hl = vec![Style::default(); visible.len()];
                    }
                    for slot in &mut out.hl[from..to] {
                        *slot = slot.overlaid(st);
                    }
                }
            }
        }
        if let Some(name) = m.line_hl.as_deref() {
            let st = resolve(name);
            if st != Style::default() {
                let r0 = buffer.text.char_to_line(m.start.min(len));
                let r1 = if m.end > m.start {
                    buffer.text.char_to_line((m.end - 1).min(len))
                } else {
                    r0
                };
                for r in r0.max(lines.start)..=r1.min(lines.end - 1) {
                    out.line_hl
                        .entry(r)
                        .and_modify(|e| *e = e.overlaid(st))
                        .or_insert(st);
                }
            }
        }
        if !m.virt_text.is_empty() {
            let row = buffer.text.char_to_line(m.start.min(len));
            if lines.contains(&row) {
                let entry = match m.virt_text_pos {
                    crate::core::extmark::VirtTextPos::Eol => out.virt_text.entry(row).or_default(),
                    crate::core::extmark::VirtTextPos::Inline => {
                        out.inline.entry(m.start).or_default()
                    }
                    crate::core::extmark::VirtTextPos::Overlay => {
                        out.overlay.entry(m.start).or_default()
                    }
                };
                for (text, group) in &m.virt_text {
                    let st = group.as_deref().map_or(Style::default(), &mut resolve);
                    entry.push((text.clone(), st));
                }
            }
        }
        if !m.virt_lines.is_empty() {
            let row = buffer.text.char_to_line(m.start.min(len));
            if lines.contains(&row) {
                let entry = out.virt_rows.entry(row).or_default();
                for vline in &m.virt_lines {
                    entry.push(
                        vline
                            .iter()
                            .map(|(text, group)| {
                                let st = group.as_deref().map_or(Style::default(), &mut resolve);
                                (text.clone(), st)
                            })
                            .collect(),
                    );
                }
            }
        }
        if let Some(sign) = &m.sign {
            let row = buffer.text.char_to_line(m.start.min(len));
            if lines.contains(&row) {
                let st = m.sign_hl.as_deref().map_or(Style::default(), &mut resolve);
                let signs = if m.sign_right {
                    &mut out.right_signs
                } else {
                    &mut out.signs
                };
                signs.insert(row, (sign.clone(), st));
            }
        }
        if let Some(name) = m.number_hl.as_deref() {
            let st = resolve(name);
            if st != Style::default() {
                let row = buffer.text.char_to_line(m.start.min(len));
                if lines.contains(&row) {
                    out.number_hl
                        .entry(row)
                        .and_modify(|e| *e = e.overlaid(st))
                        .or_insert(st);
                }
            }
        }
    }
    out
}

/// Draws `text` starting at display column `col` on row `y`, clipped to
/// `rect` without clearing cells past the span. Returns the column after `text`.
fn draw_eol_span(
    grid: &mut Grid,
    (rect, y): (Rect, u16),
    hscroll: usize,
    col: usize,
    text: &str,
    style: Style,
    tab_width: usize,
) -> usize {
    let width = rect.width as usize;
    let glyphs = layout_line(text, tab_width);
    let end = col + glyphs.last().map_or(0, |g| g.col + g.width);
    for g in glyphs {
        let g_col = col + g.col;
        if g_col + g.width <= hscroll || g_col < hscroll {
            continue;
        }
        let off = g_col - hscroll;
        if off + g.width > width {
            break;
        }
        if g.symbol.chars().all(|c| c == ' ') {
            for c in 0..g.width {
                grid.put(rect.x + (off + c) as u16, y, " ", style);
            }
        } else {
            grid.put(rect.x + off as u16, y, &g.symbol, style);
            for c in 1..g.width {
                grid.put(rect.x + (off + c) as u16, y, "", style);
            }
        }
    }
    end
}

const SEVERITIES: [Severity; 4] = [
    Severity::Error,
    Severity::Warn,
    Severity::Info,
    Severity::Hint,
];

/// What the diagnostics of the visible lines draw.
struct DiagMarks<'a> {
    /// The most severe diagnostic under each char of the visible range.
    under: Vec<Option<Severity>>,
    /// Per line, the most severe diagnostic starting on it.
    eol: HashMap<usize, &'a Diagnostic>,
}

/// `lines` and `visible` (chars) cover the same text. An empty
/// diagnostic underlines the char it sits on.
fn diagnostic_marks<'a>(
    text: &ropey::Rope,
    diagnostics: &'a [Diagnostic],
    lines: std::ops::Range<usize>,
    visible: std::ops::Range<usize>,
) -> DiagMarks<'a> {
    let mut under = vec![None; visible.len()];
    let mut eol: HashMap<usize, &Diagnostic> = HashMap::new();
    let len = text.len_chars();
    for d in diagnostics {
        let start = d.range.start.min(len);
        let end = d.range.end.min(len).max(start + 1);
        if start >= visible.end {
            break;
        }
        if end <= visible.start {
            continue;
        }
        let line = text.char_to_line(start);
        if lines.contains(&line) {
            let e = eol.entry(line).or_insert(d);
            if d.severity < e.severity {
                *e = d;
            }
        }
        for slot in &mut under
            [start.max(visible.start) - visible.start..end.min(visible.end) - visible.start]
        {
            if slot.is_none_or(|s: Severity| d.severity < s) {
                *slot = Some(d.severity);
            }
        }
    }
    DiagMarks { under, eol }
}

/// The style of each char in `visible` of a multibuffer: headers in
/// `MultiHeader`, each excerpt's text as its file's syntax draws it.
fn multi_styles(
    session: &Session,
    multi: &Multi,
    visible: std::ops::Range<usize>,
    ns: u32,
    normal: Style,
    hl: &Highlights,
    rainbow: bool,
) -> Vec<Style> {
    let mut styles = vec![normal; visible.len()];
    let header = normal.overlaid(hl.resolve(ns, "MultiHeader"));
    for (e, p) in multi.excerpts.iter().zip(multi.places()) {
        let clip = |a: usize, z: usize| (a.max(visible.start), z.min(visible.end));
        let (a, z) = clip(p.hs, p.ms);
        if a < z {
            styles[a - visible.start..z - visible.start].fill(header);
        }
        let (a, z) = clip(p.ms, p.me);
        let Some(src) = session.buffer(e.buf).filter(|_| a < z) else {
            continue;
        };
        let len = src.text.len_chars();
        let from = (e.start + a - p.ms).min(len);
        let to = (e.start + z - p.ms).min(len);
        let st = syntax_styles(
            src,
            from..to,
            ns,
            normal,
            hl,
            &session.syntax,
            session.lua.as_ref(),
            rainbow,
        );
        styles[a - visible.start..a - visible.start + st.len()].copy_from_slice(&st);
    }
    styles
}

/// The style of each char in `visible`: Normal, then every covering span's
/// style overlaid in ascending `(priority, depth, order)`, so a higher span
/// overrides only what its group sets and an unstyled group (`@spell`, an
/// undefined `@variable`) lets lower spans show through. Groups resolve
/// once per call, through the pane's namespace `ns`.
///
/// Rendering holds `&Session`, so this only uses queries the loader has
/// already compiled; `Session::update_syntax` (run before every render)
/// warms them. A layer whose query isn't compiled draws unhighlighted.
#[allow(clippy::too_many_arguments)]
fn syntax_styles(
    buffer: &Buffer,
    visible: std::ops::Range<usize>,
    ns: u32,
    normal: Style,
    hl: &Highlights,
    loader: &SyntaxLoader,
    user_lua: Option<&mlua::Lua>,
    rainbow: bool,
) -> Vec<Style> {
    let mut styles = vec![normal; visible.len()];
    let Some(syntax) = &buffer.syntax else {
        return styles;
    };
    let env = MatchEnv {
        text: &buffer.text,
        path: buffer.path.as_deref(),
        patterns_lua: &loader.patterns_lua,
        user_lua,
    };
    let mut spans = syntax.spans(&buffer.text, visible.clone(), loader, &env);
    // Overlaid lowest first, so the highest key has the last word.
    spans.sort_by_key(|s| (s.priority, s.depth, s.order));
    let mut resolved: HashMap<Arc<str>, Style> = HashMap::new();
    for s in &spans {
        let group = *resolved
            .entry(s.group.clone())
            .or_insert_with(|| hl.resolve(ns, &s.group));
        if group == Style::default() {
            continue;
        }
        let from = s.start.max(visible.start) - visible.start;
        let to = s.end.min(visible.end).saturating_sub(visible.start);
        if from < to {
            for st in &mut styles[from..to] {
                *st = st.overlaid(group);
            }
        }
    }
    if rainbow {
        // Rainbow delimiters: recolour `@punctuation.bracket` spans by
        // nesting depth. Depth counts from the visible range's start.
        const COLORS: [&str; 7] = ["Red", "Yellow", "Blue", "Orange", "Green", "Violet", "Cyan"];
        let mut brackets: Vec<&HlSpan> = spans
            .iter()
            .filter(|s| s.group.starts_with("@punctuation.bracket"))
            .collect();
        brackets.sort_by_key(|s| (s.start, std::cmp::Reverse(s.end)));
        let mut stack: Vec<char> = Vec::new();
        let mut seen_start: Option<usize> = None;
        for s in brackets {
            if seen_start == Some(s.start) {
                continue;
            }
            seen_start = Some(s.start);
            let Some(ch) = buffer.text.get_char(s.start) else {
                continue;
            };
            let depth = match ch {
                '(' | '[' | '{' => {
                    stack.push(ch);
                    stack.len()
                }
                ')' | ']' | '}' => {
                    let open = match ch {
                        ')' => '(',
                        ']' => '[',
                        _ => '{',
                    };
                    if stack.last() == Some(&open) {
                        stack.pop();
                    }
                    stack.len() + 1
                }
                _ => continue,
            };
            let style = hl.resolve(
                ns,
                &format!("RainbowDelimiter{}", COLORS[(depth - 1) % COLORS.len()]),
            );
            let from = s.start.max(visible.start) - visible.start;
            let to = s.end.min(visible.end).saturating_sub(visible.start);
            if from < to {
                for st in &mut styles[from..to] {
                    *st = st.overlaid(style);
                }
            }
        }
    }
    styles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Action;
    use crate::core::layout::Axis;
    use crate::core::session::SpaceRequest;

    struct Fx {
        _tmp: tempfile::TempDir,
        s: Session,
        w: WindowId,
        r: std::cell::RefCell<Renderer>,
    }

    fn fx(width: u16, height: u16, content: &str) -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let mut s = Session::new("t");
        // Screen-exact tests use every row; statusline tests turn it on.
        s.config.options.statusline = Some(false);
        s.which_key_delay = std::time::Duration::ZERO;
        let w = s.attach(&root, &SpaceRequest::Auto, width, height);
        // These tests pin exact screen rows and columns without a number
        // gutter or bufferline; each has its own test.
        let win = s.window_mut(w).unwrap();
        win.options.number = false;
        win.options.relativenumber = false;
        win.options.bufferline = false;
        win.options.signcolumn = crate::core::options::SignColumn::No;
        let p = tmp.path().join("f.txt");
        std::fs::write(&p, content).unwrap();
        s.apply(
            w,
            Action::OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        Fx {
            _tmp: tmp,
            s,
            w,
            r: std::cell::RefCell::new(Renderer::new()),
        }
    }

    use crate::core::action::InsertPos;
    use crate::core::prompt::{CompletionItem, Prompt, PromptKind};
    use crate::core::selection::{Range, Selection};
    use crate::render::style::Color;

    fn set_sel(f: &mut Fx, ranges: Vec<Range>, primary: usize) {
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().selection = Selection::new(ranges, primary);
    }

    fn frame(f: &Fx) -> Frame {
        let warm = f.r.borrow_mut().render_window(&f.s, f.w);
        f.r.borrow_mut().clear();
        let cold = render_window(&f.s, f.w);
        let warm2 = f.r.borrow_mut().render_window(&f.s, f.w);
        assert_eq!(
            warm.grid, cold.grid,
            "stale cache differed from cold render"
        );
        assert_eq!(warm.cursor, cold.cursor);
        assert_eq!(warm.scroll_regions, cold.scroll_regions);
        assert_eq!(
            warm2.grid, cold.grid,
            "warm cache differed from cold render"
        );
        assert_eq!(warm2.cursor, cold.cursor);
        assert_eq!(warm2.scroll_regions, cold.scroll_regions);
        assert_eq!(warm2.extra_cursors, cold.extra_cursors);
        assert_eq!(warm2.extra_cursor_fg, cold.extra_cursor_fg);
        assert_eq!(warm2.extra_cursor_bg, cold.extra_cursor_bg);
        cold
    }

    fn diag(start: usize, end: usize, severity: Severity, message: &str) -> Diagnostic {
        Diagnostic {
            range: start..end,
            severity,
            message: message.into(),
            source: None,
            code: None,
            client: crate::lsp::ClientId(1),
        }
    }

    fn row_of(fr: &Frame, y: u16) -> String {
        (0..fr.grid.width)
            .map(|x| fr.grid.get(x, y).symbol.clone())
            .collect()
    }

    fn set_opt(f: &mut Fx, name: &str, value: &str) {
        f.s.apply(
            f.w,
            Action::SetOption {
                name: name.into(),
                value: value.into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn global_statusline_is_the_top_row_with_tabs() {
        let mut f = fx(60, 5, "one\ntwo\nthree\nfour\n");
        set_opt(&mut f, "statusline", "true");
        set_opt(&mut f, "bufferline", "true");
        f.s.apply(f.w, Action::Move(crate::core::motion::Motion::LineDown))
            .unwrap();
        let fr = frame(&f);
        // Row 0 is the combined bar, rows 1-4 are text: no message, no message row.
        assert_eq!(f.s.window_area(f.w).y, 1);
        assert_eq!(f.s.window_area(f.w).height, 4);
        assert_eq!(row_of(&fr, 4).trim_end(), "2 four");
        let bar = row_of(&fr, 0);
        assert!(bar.starts_with(" NOR  t: proj ▕ f.txt "), "{bar:?}");
        assert!(bar.trim_end().ends_with("text  1 sel  40%  2:1"), "{bar:?}");
        let ui = |g| f.s.highlights.ui(g);
        assert_eq!(
            fr.grid.get(1, 0).style,
            ui("StatusLine").overlaid(ui("ModeNormal"))
        );
        let plain = ui("StatusLine");
        assert_eq!(
            fr.grid.get(6, 0).style,
            plain.overlaid(ui("StatusLineSession"))
        );
        assert_eq!(
            fr.grid.get(9, 0).style,
            plain.overlaid(ui("StatusLineSpace"))
        );
        assert_eq!(fr.grid.get(9, 0).style.fg, Color::Indexed(1), "red space");
        let tab_style = plain.overlaid(ui("TabLine"));
        let tab_sel_style = plain.overlaid(ui("TabLineSel"));
        assert_ne!(tab_style.bg, plain.bg, "inactive tab contrasts with bar");
        assert_ne!(tab_sel_style.bg, plain.bg, "active tab contrasts with bar");
        assert_ne!(
            tab_sel_style.bg, tab_style.bg,
            "active and inactive tabs differ"
        );
        assert_eq!(fr.grid.get(14, 0).symbol, "▕");
        assert_eq!(fr.grid.get(14, 0).style.fg, ui("ModeNormal").bg);
        assert_eq!(fr.grid.get(14, 0).style.bg, plain.bg);
        assert_eq!(
            fr.grid.get(16, 0).style,
            tab_sel_style,
            "active tab uses TabLineSel"
        );
        // A second file appears as a tab right in the filename area, clickable on row 0.
        let file1 = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let path2 = f._tmp.path().join("g.rs");
        std::fs::write(&path2, "fn main() {}\n").unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: path2,
                force: false,
            },
        )
        .unwrap();
        let file2 = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let fr = frame(&f);
        let bar = row_of(&fr, 0);
        assert!(bar.starts_with(" NOR  t: proj   f.txt ▕ g.rs "), "{bar:?}");
        assert_eq!(fr.grid.get(16, 0).style, tab_style);
        assert_eq!(fr.grid.get(22, 0).symbol, "▕");
        assert_eq!(fr.grid.get(22, 0).style.bg, plain.bg);
        assert_eq!(fr.grid.get(24, 0).style, tab_sel_style);
        // Clicking non-tab statusline chrome or the gap does nothing; clicking f.txt switches back.
        for x in [2, 22] {
            f.s.handle_mouse(
                f.w,
                crate::core::mouse::Mouse {
                    kind: crate::core::mouse::MouseKind::Down,
                    x,
                    y: 0,
                },
            );
            assert_eq!(
                f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer,
                file2
            );
        }
        f.s.handle_mouse(
            f.w,
            crate::core::mouse::Mouse {
                kind: crate::core::mouse::MouseKind::Down,
                x: 17,
                y: 0,
            },
        );
        assert_eq!(
            f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer,
            file1
        );
        // A space named apart from its folder shows the folder too.
        f.s.spaces.values_mut().next().unwrap().name = "web".into();
        let bar = row_of(&frame(&f), 0);
        assert!(
            bar.starts_with(" NOR  t: web (proj) ▕ f.txt   g.rs "),
            "{bar:?}"
        );
        f.s.spaces.values_mut().next().unwrap().name = "proj".into();
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        assert!(row_of(&frame(&f), 0).starts_with(" INS "));
        // A message shows over the panes' last row, which comes back once it is gone.
        f.s.push_error(f.w, "boom");
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 4).trim_end(), "boom");
        assert!(row_of(&fr, 0).starts_with(" INS "));
        assert_eq!(f.s.window_area(f.w).height, 4, "the layout stays put");
        let bottoms = |fr: &Frame| -> Vec<u16> {
            let r = fr.scroll_regions.iter();
            r.flat_map(|r| [r.rect.y + r.rect.height, r.text_rect.y + r.text_rect.height])
                .collect()
        };
        assert_eq!(bottoms(&fr), [4, 4], "scroll ops stay off the message");
        f.s.window_mut(f.w).unwrap().message = None;
        assert_eq!(bottoms(&frame(&f)), [5, 5]);
        assert_eq!(row_of(&frame(&f), 4).trim_end(), "2 four");
        // So does the prompt, with the cursor in it.
        f.s.apply(f.w, Action::ExitInsert).unwrap();
        f.s.apply(f.w, Action::OpenPrompt(PromptKind::Command))
            .unwrap();
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 4).trim_end(), ":");
        assert_eq!(fr.cursor, Some((1, 4)));
        assert!(row_of(&fr, 0).starts_with(" NOR "));
        f.s.window_mut(f.w).unwrap().prompt = None;
        // Without a statusline or bufferline, text starts on row 0 and message takes row 4.
        set_opt(&mut f, "statusline", "false");
        set_opt(&mut f, "bufferline", "false");
        assert_eq!(row_of(&frame(&f), 3).trim_end(), "2 four");
        f.s.push_error(f.w, "boom");
        assert_eq!(row_of(&frame(&f), 4).trim_end(), "boom");
    }

    #[test]
    fn pane_statuslines_dim_unfocused_panes() {
        let mut f = fx(60, 5, "a\nb\nc\nd\n");
        set_opt(&mut f, "statusline", "true");
        set_opt(&mut f, "pane_statusline", "true");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let fr = frame(&f);
        // Rows 0-3 text, 4 each pane's bar: no message, no message row.
        assert_eq!(
            row_of(&fr, 3).trim_end(),
            format!("3 d{}│3 d", " ".repeat(27))
        );
        let (left, right) = (fr.grid.get(0, 4), fr.grid.get(59, 4));
        let ui = |g| f.s.highlights.ui(g);
        assert_eq!(left.style.bg, ui("StatusLineNC").bg);
        assert_eq!(right.style.bg, ui("StatusLine").bg);
        let bar = row_of(&fr, 4);
        let (l, r) = bar.split_at(30);
        assert!(
            l.starts_with(" t: proj  f.txt") && !l.contains("NOR"),
            "{bar:?}"
        );
        assert!(r.contains(" NOR  t: proj  f.txt"), "{bar:?}");
        // A message takes the very bottom row while it shows.
        f.s.push_error(f.w, "boom");
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 4).trim_end(), "boom");
        assert_eq!(
            row_of(&fr, 3).trim_end(),
            format!("3 d{}│3 d", " ".repeat(27))
        );
    }

    #[test]
    fn lua_replaces_the_statusline() {
        let mut f = fx(30, 3, "abc");
        set_opt(&mut f, "statusline", "true");
        f.s.apply(
            f.w,
            Action::EvalLua(
                r#"neo.api.set_statusline(function(s)
                    return { { s.mode_label, hl = "ModeInsert" }, " " .. s.name }, s.line .. ":" .. s.col
                end)"#
                    .into(),
            ),
        )
        .unwrap();
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "NOR f.txt                  1:1");
        let ui = |g| f.s.highlights.ui(g);
        assert_eq!(
            fr.grid.get(0, 0).style,
            ui("StatusLine").overlaid(ui("ModeInsert"))
        );
        // An error shows in the bar; nil restores the default.
        f.s.apply(
            f.w,
            Action::EvalLua("neo.api.set_statusline(function() error('x') end)".into()),
        )
        .unwrap();
        assert!(row_of(&frame(&f), 0).starts_with(" statusline:"));
        f.s.apply(f.w, Action::EvalLua("neo.api.set_statusline(nil)".into()))
            .unwrap();
        assert!(row_of(&frame(&f), 0).starts_with(" NOR "));
    }

    #[test]
    fn relative_numbers_show_the_cursor_line_absolute() {
        let mut f = fx(20, 8, "a\nb\nc\nd\ne\n");
        set_sel(&mut f, vec![Range::new(4, 5)], 0);
        let win = f.s.window_mut(f.w).unwrap();
        win.options.number = true;
        win.options.relativenumber = true;
        let rows: Vec<String> = (0..5).map(|y| row_of(&frame(&f), y)).collect();
        assert!(rows[0].starts_with("2 a"), "{rows:?}");
        assert!(rows[1].starts_with("1 b"), "{rows:?}");
        assert!(rows[2].starts_with("3 c"), "{rows:?}");
        assert!(rows[3].starts_with("1 d"), "{rows:?}");
        assert!(rows[4].starts_with("2 e"), "{rows:?}");
        // The empty line after the final line ending is not drawn.
        assert_eq!(row_of(&frame(&f), 5).trim(), "");

        f.s.window_mut(f.w).unwrap().options.relativenumber = false;
        let fr = frame(&f);
        assert!(row_of(&fr, 0).starts_with("1 a"), "{}", row_of(&fr, 0));
        assert!(row_of(&fr, 2).starts_with("3 c"), "{}", row_of(&fr, 2));

        f.s.window_mut(f.w).unwrap().options.number = false;
        let fr = frame(&f);
        assert!(row_of(&fr, 0).starts_with("a"), "{}", row_of(&fr, 0));
    }

    #[test]
    fn float_draws_border_title_and_pane_titles_over_text() {
        use crate::core::layout::{Dim, PanelSpec, Place, Tree};
        let mut f = fx(20, 8, "xxxxxxxxxxxxxxxxxxxx\n".repeat(8).as_str());
        let buf = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let p = f.s.new_pane(buf);
        f.s.pane_mut(p).unwrap().title = Some("pv".into());
        let spec = PanelSpec {
            place: Place::Float {
                width: Dim::Cells(12),
                height: Dim::Cells(4),
                row: Some(Dim::Cells(2)),
                col: Some(Dim::Cells(4)),
            },
            border: true,
            title: Some("Files".into()),
            input: None,
            tree: Tree::Pane(p),
        };
        f.s.open_panel(f.w, spec, p);
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: f._tmp.path().join("g.txt"),
                force: true,
            },
        )
        .unwrap();
        let fr = frame(&f);
        let border = Style::default().overlaid(f.s.highlights.ui("FloatBorder"));
        let row = |y: u16| {
            (0..20)
                .map(|x| fr.grid.get(x, y).symbol.clone())
                .collect::<String>()
        };
        assert_eq!(fr.grid.get(4, 2).symbol, "╭");
        assert_eq!(fr.grid.get(15, 2).symbol, "╮");
        assert_eq!(fr.grid.get(4, 5).symbol, "╰");
        assert_eq!(fr.grid.get(15, 5).symbol, "╯");
        assert_eq!(fr.grid.get(4, 3).style, border);
        assert!(row(2).contains(" pv "), "{}", row(2));
        f.s.pane_mut(p).unwrap().title = None;
        assert!(row_of(&frame(&f), 2).contains(" Files "));
        // The float's pane shows the (empty) new file over the tiled text.
        assert_eq!(
            row(3).chars().skip(5).take(10).collect::<String>(),
            " ".repeat(10)
        );
        assert_eq!(fr.grid.get(0, 3).symbol, "x");
    }

    #[test]
    fn float_backdrop_dims_what_is_beneath() {
        use crate::core::layout::{Dim, PanelSpec, Place, Tree};
        let mut f = fx(20, 8, "xxxxxxxxxxxxxxxxxxxx\n".repeat(8).as_str());
        let buf = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let p = f.s.new_pane(buf);
        let spec = PanelSpec {
            place: Place::Float {
                width: Dim::Cells(8),
                height: Dim::Cells(3),
                row: Some(Dim::Cells(2)),
                col: Some(Dim::Cells(4)),
            },
            border: true,
            title: None,
            input: None,
            tree: Tree::Pane(p),
        };
        let id = f.s.open_panel(f.w, spec, p);
        let dim = f.s.highlights.ui("Backdrop").fg;
        assert_ne!(
            frame(&f).grid.get(0, 6).style.fg,
            dim,
            "no backdrop by default"
        );
        let win = f.s.window_mut(f.w).unwrap();
        win.layout.panel_mut(id).unwrap().backdrop = true;
        let fr = frame(&f);
        assert_eq!(fr.grid.get(0, 6).style.fg, dim);
        assert_eq!(fr.grid.get(0, 6).symbol, "x", "the text stays");
        assert_ne!(
            fr.grid.get(5, 3).style.fg,
            dim,
            "the float itself is not dimmed"
        );
    }

    #[test]
    fn explorer_rows_draw_guides_icons_and_hide_ids() {
        let mut f = fx(30, 6, "");
        let r = f._tmp.path().join("proj");
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(r.join("src/main.rs"), "").unwrap();
        std::fs::write(r.join("odd"), "").unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: r.join("src"),
                force: false,
            },
        )
        .unwrap();
        // Root `/…/proj/src/`, then `main.rs` at depth 1; move the root up
        // to get `src/` open with `main.rs` at depth 2.
        f.s.apply(f.w, Action::ExplorerParent).unwrap();
        let b =
            f.s.window(f.w)
                .map(|w| f.s.pane(w.focus).unwrap().buffer)
                .unwrap();
        let text = f.s.buffer(b).unwrap().text.to_string();
        assert_eq!(text.lines().count(), 4, "{text}");
        // Rows: root, `src/` (open, depth 1), `main.rs` (depth 2), `odd`.
        set_sel(&mut f, vec![Range::point(0, 0)], 0);
        // Without `nerd_font`: arrows for directories, no file icons.
        let fr = frame(&f);
        assert!(row_of(&fr, 0).starts_with("▾ /"), "{}", row_of(&fr, 0));
        assert_eq!(row_of(&fr, 1).trim_end(), "├╴▾ src/");
        assert_eq!(row_of(&fr, 2).trim_end(), "│ ╰╴  main.rs");
        f.s.window_mut(f.w).unwrap().options.nerd_font = true;
        let fr = frame(&f);
        let dir = f.s.highlights.ui("Directory");
        let tree = f.s.highlights.ui("ExplorerTree");
        let cl = f.s.highlights.ui("CursorLine");
        let rs = crate::core::explorer::devicon("main.rs").0;
        assert!(
            row_of(&fr, 0).starts_with("\u{f07c} /"),
            "{}",
            row_of(&fr, 0)
        );
        assert_eq!(fr.grid.get(2, 0).style, dir.overlaid(cl), "root line");
        assert_eq!(row_of(&fr, 1).trim_end(), "\u{251c}\u{2574}\u{f07c} src/");
        assert_eq!(fr.grid.get(0, 1).style, tree);
        assert_eq!(fr.grid.get(2, 1).style, dir);
        assert_eq!(fr.grid.get(4, 1).style, dir);
        assert_eq!(
            row_of(&fr, 2).trim_end(),
            format!("\u{2502} \u{2570}\u{2574}{rs} main.rs")
        );
        assert_eq!(fr.grid.get(0, 2).style, tree);
        assert!(
            matches!(fr.grid.get(4, 2).style.fg, Color::Rgb(..)),
            "devicon colour"
        );
        assert_eq!(fr.grid.get(6, 2).style, Style::default());
        assert_eq!(
            row_of(&fr, 3).trim_end(),
            format!(
                "\u{2570}\u{2574}{} odd",
                crate::core::explorer::devicon("odd").0
            )
        );
        // A cursor on the name draws past the gutter.
        let t = f.s.buffer(b).unwrap().text.clone();
        let at = t.line_to_char(2) + 4;
        set_sel(
            &mut f,
            vec![Range::point(at, t.len_chars()), Range::point(0, 0)],
            1,
        );
        let fr = frame(&f);
        let (sel, cursor) = (
            f.s.highlights.ui("Selection"),
            f.s.highlights.ui("CursorSecondary"),
        );
        assert_eq!(
            fr.grid.get(6, 2).style,
            Style::default().overlaid(sel).overlaid(cursor)
        );
        set_sel(&mut f, vec![Range::point(at, t.len_chars())], 0);
        assert_eq!(frame(&f).cursor, Some((6, 2)));
        // A whole line selected (`x`) shows like any line's: the name
        // selected, not the tree, and the cursor on the break just after
        // the name (not after the hidden id).
        let (from, to) = (t.line_to_char(2), t.line_to_char(3));
        set_sel(&mut f, vec![Range::new(from, to)], 0);
        let fr = frame(&f);
        let selected = |x: u16| fr.grid.get(x, 2).style.bg == sel.bg;
        assert!((0..6).all(|x| !selected(x)), "{}", row_of(&fr, 2));
        assert!((6..13).all(selected));
        assert_eq!(fr.cursor, Some((13, 2)));
        // Git status: the name's colour and an icon one cell from the edge.
        let ex = f.s.buffer_mut(b).unwrap().explorer.as_mut().unwrap();
        let main = ex.root.join("src/main.rs");
        ex.git.insert(main, crate::git::GitStatus::Modified);
        let fr = frame(&f);
        let modified = f.s.highlights.ui("ExplorerGitModified");
        assert_eq!(fr.grid.get(28, 2).symbol, "○");
        assert_eq!(fr.grid.get(28, 2).style.fg, modified.fg);
        assert_eq!(fr.grid.get(7, 2).style.fg, modified.fg);
        assert_eq!(fr.grid.get(28, 1).symbol, "○", "src/ holds it");
        // An odd indent draws plain, still without its id.
        f.s.buffer_mut(b)
            .unwrap()
            .set_text_untracked("/r/ /1+\n   odd /9\n  x");
        set_sel(&mut f, vec![Range::point(0, 0)], 0);
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 1).trim_end(), "     odd");
    }

    #[test]
    fn filter_box_shows_title_flags_query_and_count() {
        let mut f = fx(30, 10, "");
        let r = f._tmp.path().join("proj");
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(r.join("src/main.rs"), "").unwrap();
        std::fs::write(r.join("odd"), "").unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: r.clone(),
                force: false,
            },
        )
        .unwrap();
        let tree_top = row_of(&frame(&f), 1);
        f.s.apply(f.w, Action::FilterItems).unwrap();
        let fr = frame(&f);
        assert_eq!(
            row_of(&fr, 0).trim_end(),
            format!("╭{:─^28}╮", " Explorer ")
        );
        assert!(row_of(&fr, 1).starts_with("│>"), "{}", row_of(&fr, 1));
        assert_eq!(fr.cursor, Some((3, 1)));
        assert_eq!(row_of(&fr, 4), tree_top, "the tree moves below the box");
        for c in "mai".chars() {
            f.s.handle_key(f.w, crate::core::key::Key::char(c));
        }
        for k in crate::core::keyparse::parse_keys("alt-h").unwrap() {
            f.s.handle_key(f.w, k);
        }
        for job in f.s.take_finder_spawns() {
            let mut batches = Vec::new();
            let res = crate::finder::run(&job.spec, &job.cancel, &mut |b| batches.push(b));
            for b in batches {
                f.s.finder_input(job.id, crate::finder::FinderMsg::Items(b));
            }
            f.s.finder_input(job.id, crate::finder::FinderMsg::Done(res));
        }
        let fr = frame(&f);
        assert!(
            row_of(&fr, 0).contains(" Explorer  h "),
            "{}",
            row_of(&fr, 0)
        );
        let input = row_of(&fr, 1);
        assert!(
            input.starts_with("│> mai") && input.trim_end().ends_with("1/2 │"),
            "{input}"
        );
        assert_eq!(fr.cursor, Some((6, 1)));
        // The match is marked in the name.
        let m = f.s.highlights.ui("PickerMatch");
        let row = (3..10)
            .find(|y| row_of(&fr, *y).contains("main.rs"))
            .unwrap();
        let col = row_of(&fr, row).chars().position(|c| c == 'm').unwrap() as u16;
        assert_eq!(fr.grid.get(col, row).style.fg, m.fg);
        // Leaving the prompt (as `enter` does) keeps the box while
        // filtered; `esc` in it clears the filter and hides it.
        f.s.window_mut(f.w).unwrap().prompt = None;
        assert!(row_of(&frame(&f), 1).starts_with("│> mai"));
        for k in crate::core::keyparse::parse_keys("F esc").unwrap() {
            f.s.handle_key(f.w, k);
        }
        assert!(!row_of(&frame(&f), 1).contains("> mai"));
    }

    #[test]
    fn confirm_box_lists_ops_and_cuts() {
        use crate::core::explorer_buffers::Confirm;
        let mut f = fx(40, 8, "text");
        let set = |f: &mut Fx, n: usize| {
            let lines: Vec<String> = (0..n).map(|i| format!("DELETE  f{i}")).collect();
            let ops = (0..n)
                .map(|i| crate::fsops::Op::Delete(format!("/f{i}").into()))
                .collect();
            let buf =
                f.s.window(f.w)
                    .map(|w| f.s.pane(w.focus).unwrap().buffer)
                    .unwrap();
            f.s.window_mut(f.w).unwrap().confirm =
                Some(crate::core::session::Confirm::Explorer(Confirm {
                    buf,
                    ops,
                    lines,
                    close: None,
                }));
        };
        set(&mut f, 2);
        let fr = frame(&f);
        let rows: Vec<String> = (0..8).map(|y| row_of(&fr, y)).collect();
        let top = rows
            .iter()
            .position(|r| r.contains("Apply 2 changes? [y/N]"))
            .unwrap();
        assert!(rows[top].contains('╭') && rows[top].contains('╮'));
        assert!(rows[top + 1].contains("│ DELETE  f0"), "{rows:?}");
        assert!(rows[top + 2].contains("DELETE  f1"));
        assert!(rows[top + 3].contains('╰'));
        let x = rows[top].find('╭').unwrap();
        let border = f.s.highlights.ui("FloatBorder");
        assert_eq!(
            fr.grid
                .get(rows[top][..x].chars().count() as u16, top as u16)
                .style,
            border
        );
        set(&mut f, 20);
        let fr = frame(&f);
        let rows: Vec<String> = (0..8).map(|y| row_of(&fr, y)).collect();
        assert!(rows.iter().any(|r| r.contains("… 16 more")), "{rows:?}");
        assert!(rows.iter().any(|r| r.contains("DELETE  f3")));
        assert!(!rows.iter().any(|r| r.contains("DELETE  f4")));
    }

    #[test]
    fn item_rows_draw_spans_and_matches() {
        use crate::core::items::{Item, Span};
        let mut f = fx(20, 3, "");
        let b = f.s.create_scratch(None, true);
        f.s.show_buffer(f.w, b);
        let mut item = Item::plain("src/main.rs");
        item.spans.push(Span {
            start: 0,
            end: 4,
            group: "PickerDir".into(),
        });
        f.s.set_items(b, vec![item, Item::plain("zzz")]);
        f.s.set_item_query(f.w, b, "mai").unwrap();
        set_sel(&mut f, vec![Range::point(20, 20)], 0);
        let fr = frame(&f);
        let dir = f.s.highlights.ui("PickerDir");
        let hit = f.s.highlights.ui("PickerMatch");
        assert_eq!(fr.grid.get(1, 0).style, dir);
        assert_eq!(fr.grid.get(4, 0).style, hit);
        assert_eq!(fr.grid.get(6, 0).style, hit);
        assert_eq!(fr.grid.get(7, 0).style, Style::default());
        assert_eq!(row_of(&fr, 1).trim(), "");
    }

    #[test]
    fn float_input_row_shows_query_count_and_prompt_cursor() {
        use crate::core::items::Item;
        use crate::core::layout::{Dim, PanelSpec, Place, Tree};
        let mut f = fx(30, 10, "");
        let b = f.s.create_scratch(None, true);
        f.s.set_items(b, ["foo", "bar", "baz"].map(Item::plain).to_vec());
        let p = f.s.new_pane(b);
        let spec = PanelSpec {
            place: Place::Float {
                width: Dim::Cells(20),
                height: Dim::Cells(8),
                row: Some(Dim::Cells(0)),
                col: Some(Dim::Cells(0)),
            },
            border: true,
            title: Some("Files".into()),
            input: Some(p),
            tree: Tree::Pane(p),
        };
        f.s.open_panel(f.w, spec, p);
        f.s.set_item_query(f.w, b, "ba").unwrap();
        let fr = frame(&f);
        let input = row_of(&fr, 1);
        assert!(input.starts_with("│> ba"), "{input}");
        assert!(input.trim_end().ends_with("2/3│"), "{input}");
        assert!(row_of(&fr, 2).starts_with("├──"));
        assert_eq!(
            row_of(&fr, 3).chars().skip(1).take(3).collect::<String>(),
            "bar"
        );
        f.s.apply(f.w, Action::FilterItems).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.cursor, Some((5, 1)));
        assert_eq!(fr.cursor_shape, CursorShape::Bar);
        // The bottom row doesn't show the prompt.
        assert!(!row_of(&fr, 9).contains("filter"));
    }

    #[test]
    fn search_matches_highlight_until_cleared() {
        let mut f = fx(10, 3, "x ab ab\n");
        let search = f.s.highlights.ui("Search");
        f.s.apply(
            f.w,
            Action::Search {
                pattern: "ab".into(),
                forward: true,
            },
        )
        .unwrap();
        set_sel(&mut f, vec![Range::point(0, 8)], 0);
        let fr = frame(&f);
        for x in [2, 3, 5, 6] {
            assert_eq!(fr.grid.get(x, 0).style, search, "col {x}");
        }
        assert_ne!(fr.grid.get(4, 0).style, search);
        f.s.apply(f.w, Action::ClearSearchHighlight).unwrap();
        assert_ne!(frame(&f).grid.get(2, 0).style, search);
    }

    #[test]
    fn toasts_stack_top_right() {
        let mut f = fx(40, 12, "x\n");
        use crate::core::notify::{Level, TOAST_TIMEOUT};
        f.s.toast(f.w, "hello", Level::Warn, Some("T".into()), TOAST_TIMEOUT);
        let fr = frame(&f);
        let top = f.s.window_area(f.w).y;
        assert!(
            row_of(&fr, top).ends_with("╭ T ──╮"),
            "{}",
            row_of(&fr, top)
        );
        assert!(row_of(&fr, top + 1).ends_with("│hello│"));
        assert!(row_of(&fr, top + 2).ends_with("╰─────╯"));
    }

    #[test]
    fn yank_highlights_until_it_expires() {
        let mut f = fx(10, 3, "ab cd\n");
        let inc = f.s.highlights.ui("IncSearch");
        set_sel(&mut f, vec![Range::new(0, 2)], 0);
        f.s.apply(f.w, Action::Yank).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.grid.get(0, 0).style.fg, inc.fg);
        assert_ne!(fr.grid.get(3, 0).style.fg, inc.fg);
        let win = f.s.window_mut(f.w).unwrap();
        win.yank_flash.as_mut().unwrap().until = std::time::Instant::now();
        f.s.expire_yank_flashes();
        assert!(f.s.window(f.w).unwrap().yank_flash.is_none());
        assert_ne!(frame(&f).grid.get(0, 0).style.fg, inc.fg);
    }

    #[test]
    fn cursorline_paints_the_primary_row() {
        let mut f = fx(10, 3, "ab\ncd\n");
        let bg = f.s.highlights.ui("CursorLine").bg;
        assert_ne!(bg, Color::Reset);
        set_sel(&mut f, vec![Range::point(3, 6)], 0);
        assert_ne!(frame(&f).grid.get(5, 1).style.bg, bg, "off by default");
        f.s.apply(
            f.w,
            Action::SetOption {
                name: "cursorline".into(),
                value: "true".into(),
            },
        )
        .unwrap();
        let fr = frame(&f);
        for x in [1, 5, 9] {
            assert_eq!(fr.grid.get(x, 1).style.bg, bg, "col {x}");
        }
        assert_ne!(fr.grid.get(0, 0).style.bg, bg);
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        assert_ne!(frame(&f).grid.get(9, 1).style.bg, bg, "hidden in Insert");
        f.s.apply(f.w, Action::ExitInsert).unwrap();
        // Only the focused pane shows it.
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.grid.get(9, 1).style.bg, bg, "focused (right)");
        assert_ne!(fr.grid.get(1, 1).style.bg, bg, "unfocused (left)");
    }

    #[test]
    fn wrap_splits_long_lines_onto_continuation_rows() {
        let mut f = fx(8, 4, "abcdefghij\nxy\n");
        f.s.window_mut(f.w).unwrap().options.wrap = true;
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "abcdefgh");
        assert_eq!(row_of(&fr, 1).trim_end(), "ij");
        assert_eq!(row_of(&fr, 2).trim_end(), "xy");
    }

    #[test]
    fn nowrap_keeps_horizontal_scrolling() {
        let f = fx(8, 4, "abcdefghij\nxy\n");
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "abcdefgh");
        assert_eq!(row_of(&fr, 1).trim_end(), "xy");
    }

    #[test]
    fn breakindent_shifts_continuations() {
        let mut f = fx(8, 4, "  abcdefghij\n");
        let win = f.s.window_mut(f.w).unwrap();
        win.options.wrap = true;
        win.options.breakindent = true;
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "  abcdef");
        assert_eq!(row_of(&fr, 1).trim_end(), "  ghij");
    }

    #[test]
    fn gj_gk_move_by_display_row_when_wrapping() {
        use crate::core::motion::Motion;
        let mut f = fx(8, 4, "abcdefghij\nxy\n");
        f.s.window_mut(f.w).unwrap().options.wrap = true;
        let cursor = |f: &Fx| {
            let win = f.s.window(f.w).unwrap();
            f.s.pane(win.focus).unwrap().selection.primary().cursor()
        };
        assert_eq!(cursor(&f), 0);
        f.s.apply(f.w, Action::Move(Motion::DisplayLineDown))
            .unwrap();
        assert_eq!(cursor(&f), 8, "gj stays on the wrapped line");
        f.s.apply(f.w, Action::Move(Motion::DisplayLineDown))
            .unwrap();
        assert_eq!(cursor(&f), 11, "gj crosses to the next line");
        f.s.apply(f.w, Action::Move(Motion::DisplayLineUp)).unwrap();
        assert_eq!(cursor(&f), 8, "gk returns to the continuation");
    }

    #[test]
    fn wrapped_cursor_scrolls_by_display_rows() {
        let content = "aaaaaaaaaa\nbbbbbbbbbb\ncccccccccc\ndddddddddd\n";
        let mut f = fx(8, 3, content);
        f.s.window_mut(f.w).unwrap().options.wrap = true;
        // Each line wraps to 2 rows in a 3-row pane; going to the end
        // must scroll so the last line's rows are on screen.
        f.s.apply(f.w, Action::Move(crate::core::motion::Motion::FileEnd))
            .unwrap();
        let fr = frame(&f);
        let shown: Vec<String> = (0..3).map(|y| row_of(&fr, y)).collect();
        assert!(
            shown.iter().any(|r| r.trim_end() == "dd"),
            "last wrapped row visible: {shown:?}"
        );
    }

    const FOLD_SRC: &str = "fn a() {\n    x();\n    if y {\n        z();\n    }\n}\nlet b = 1;\n";

    #[test]
    fn zc_closes_fold_and_za_reopens() {
        use crate::core::action::FoldOp;
        let mut f = fx(24, 8, FOLD_SRC);
        set_sel(&mut f, vec![Range::point(0, 1)], 0);
        f.s.apply(f.w, Action::Fold(FoldOp::Close)).unwrap();
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "fn a() { ⋯ +5");
        assert_eq!(row_of(&fr, 1).trim_end(), "let b = 1;");
        f.s.apply(f.w, Action::Fold(FoldOp::Toggle)).unwrap();
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 1).trim_end(), "    x();");
    }

    /// The gutter reads `signs | number | git | fold`: every fold's first
    /// line has an icon, or just the cursor's with `fold_icons_cursorline`.
    #[test]
    fn gutter_orders_sign_number_git_and_fold_columns() {
        use crate::core::action::FoldOp;
        use crate::core::extmark::Extmark;
        let mut f = fx(24, 8, FOLD_SRC);
        let focus = f.s.window(f.w).unwrap().focus;
        let buf = f.s.pane(focus).unwrap().buffer;
        let (open, closed) = (FOLD_OPEN, FOLD_CLOSED);
        let line = |f: &Fx, n| row_of(&frame(f), n).trim_end().to_string();
        set_sel(&mut f, vec![Range::point(0, 1)], 0);
        set_opt(&mut f, "number", "false");
        set_opt(&mut f, "relativenumber", "false");
        set_opt(&mut f, "signcolumn", "auto");

        // `auto` with folds and no signs: the fold column alone, 2 cells.
        assert_eq!(line(&f, 0), format!("{open} fn a() {{"));
        assert_eq!(line(&f, 1), "      x();");
        assert_eq!(line(&f, 2), format!("{open}     if y {{"));

        // A right sign opens the git column before it, numbers before that.
        let l1 = f.s.buffer(buf).unwrap().text.line_to_char(1);
        f.s.buffer_mut(buf).unwrap().extmarks.set(Extmark {
            ns: 1,
            start: l1,
            end: l1,
            sign: Some("|".into()),
            sign_right: true,
            ..Default::default()
        });
        set_opt(&mut f, "number", "true");
        assert_eq!(line(&f, 0), format!("1  {open} fn a() {{"));
        assert_eq!(line(&f, 1), "2 |      x();");

        // Without `foldenable` the column stays for the git sign, blank.
        set_opt(&mut f, "foldenable", "false");
        assert_eq!(line(&f, 0), "1    fn a() {");
        set_opt(&mut f, "foldenable", "true");

        // A closed fold has its own icon.
        let l2 = f.s.buffer(buf).unwrap().text.line_to_char(2);
        set_sel(&mut f, vec![Range::point(l2, l2 + 1)], 0);
        f.s.apply(f.w, Action::Fold(FoldOp::Close)).unwrap();
        assert_eq!(line(&f, 0), format!("1  {open} fn a() {{"));
        assert!(line(&f, 2).starts_with(&format!("3  {closed}  ")));

        // Icons on the cursor's line only, open or closed; same width.
        set_opt(&mut f, "fold_icons_cursorline", "true");
        assert_eq!(line(&f, 0), "1    fn a() {");
        assert!(line(&f, 2).starts_with(&format!("3  {closed}  ")));
        set_sel(&mut f, vec![Range::point(0, 1)], 0);
        assert_eq!(line(&f, 0), format!("1  {open} fn a() {{"));
        assert!(line(&f, 2).starts_with("3      "));

        // `yes` adds the 2-cell sign column at the left; `no`
        // drops every sign column but keeps the numbers.
        set_opt(&mut f, "signcolumn", "yes");
        assert_eq!(line(&f, 1), "  2 |      x();");
        let c = f.s.pane_chrome_of(f.w, focus).unwrap();
        assert_eq!(
            (c.sign_width, c.number_width, c.git_width, c.fold_width),
            (2, 2, 1, 2)
        );
        set_opt(&mut f, "signcolumn", "no");
        assert_eq!(line(&f, 1), "2     x();");
    }

    #[test]
    fn foldlevel_starts_deep_folds_closed() {
        let mut f = fx(24, 8, FOLD_SRC);
        f.s.window_mut(f.w).unwrap().options.foldlevel = 1;
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "fn a() {");
        assert_eq!(row_of(&fr, 2).trim_end(), "    if y { ⋯ +2");
        assert_eq!(row_of(&fr, 3).trim_end(), "}");
        assert_eq!(row_of(&fr, 4).trim_end(), "let b = 1;");
    }

    #[test]
    fn zm_and_zr_step_the_fold_level() {
        use crate::core::action::FoldOp;
        let mut f = fx(24, 8, FOLD_SRC);
        set_sel(&mut f, vec![Range::point(0, 1)], 0);
        f.s.apply(f.w, Action::Fold(FoldOp::More)).unwrap();
        assert_eq!(row_of(&frame(&f), 2).trim_end(), "    if y { ⋯ +2");
        f.s.apply(f.w, Action::Fold(FoldOp::More)).unwrap();
        assert_eq!(row_of(&frame(&f), 0).trim_end(), "fn a() { ⋯ +5");
        f.s.apply(f.w, Action::Fold(FoldOp::Less)).unwrap();
        assert_eq!(row_of(&frame(&f), 2).trim_end(), "    if y { ⋯ +2");
        f.s.apply(f.w, Action::Fold(FoldOp::Less)).unwrap();
        assert_eq!(row_of(&frame(&f), 3).trim_end(), "    │   z();");
    }

    #[test]
    fn vertical_moves_skip_closed_folds() {
        use crate::core::action::FoldOp;
        let mut f = fx(24, 8, FOLD_SRC);
        set_sel(&mut f, vec![Range::point(0, 1)], 0);
        f.s.apply(f.w, Action::Fold(FoldOp::CloseAll)).unwrap();
        f.s.apply(f.w, Action::Move(crate::core::motion::Motion::LineDown))
            .unwrap();
        let win = f.s.window(f.w).unwrap();
        let cur = f.s.pane(win.focus).unwrap().selection.primary().cursor();
        let line =
            f.s.buffer(f.s.pane(win.focus).unwrap().buffer)
                .unwrap()
                .text
                .char_to_line(cur);
        assert_eq!(line, 6, "j lands past the closed fold");
    }

    #[test]
    fn sticky_context_pins_fold_ancestors_above_the_view() {
        let mut f = fx(24, 4, FOLD_SRC);
        f.s.window_mut(f.w).unwrap().options.sticky_context = 2;
        f.s.window_mut(f.w).unwrap().options.scrollbar = false;
        // Cursor on line 3 (`z();`), view scrolled to line 3: both
        // fold ancestors (lines 0 and 2) pin above it.
        set_sel(&mut f, vec![Range::point(38, 39)], 0);
        let win = f.s.window(f.w).unwrap();
        f.s.pane_mut(win.focus).unwrap().scroll = 3;
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "fn a() {");
        assert_eq!(row_of(&fr, 1).trim_end(), "    if y {");
        assert_eq!(row_of(&fr, 2).trim_end(), "    │   z();");
    }

    #[test]
    fn indent_guides_paint_step_boundaries() {
        let mut f = fx(24, 8, FOLD_SRC);
        let fr = frame(&f);
        // None in the first column.
        assert_eq!(fr.grid.get(0, 1).symbol, " ");
        assert_eq!(fr.grid.get(0, 3).symbol, " ");
        assert_eq!(fr.grid.get(4, 3).symbol, "│");
        assert_eq!(fr.grid.get(4, 3).style.fg, Color::Indexed(239));
        // Off entirely with the option.
        f.s.window_mut(f.w).unwrap().options.indent_guides = false;
        let fr = frame(&f);
        assert_eq!(fr.grid.get(4, 3).symbol, " ");
    }

    #[test]
    fn indent_scope_guide_uses_scope_group_on_cursor_block() {
        let mut f = fx(24, 8, FOLD_SRC);
        // Cursor on line 3 (`        z();`, indent 8): its own indent
        // boundary guide is the scope colour.
        set_sel(&mut f, vec![Range::point(37, 38)], 0);
        let fr = frame(&f);
        assert_eq!(fr.grid.get(4, 3).symbol, "│");
        assert_eq!(fr.grid.get(4, 3).style.fg, Color::Indexed(245));
    }

    #[test]
    fn dim_scope_dims_lines_outside_cursor_fold() {
        let mut f = fx(24, 8, FOLD_SRC);
        f.s.window_mut(f.w).unwrap().options.dim_scope = true;
        // Cursor on line 3; innermost fold is lines 2..=4.
        set_sel(&mut f, vec![Range::point(38, 39)], 0);
        let fr = frame(&f);
        assert_eq!(
            fr.grid.get(0, 6).style.fg,
            Color::Indexed(243),
            "line 6 dimmed"
        );
        assert_eq!(
            fr.grid.get(0, 0).style.fg,
            Color::Indexed(243),
            "line 0 dimmed"
        );
        assert_ne!(
            fr.grid.get(8, 3).style.fg,
            Color::Indexed(243),
            "line 3 kept"
        );
    }

    #[test]
    fn bigfile_threshold_disables_guides() {
        let mut f = fx(24, 8, FOLD_SRC);
        set_opt(&mut f, "bigfile_threshold", "10");
        let fr = frame(&f);
        assert_eq!(fr.grid.get(3, 1).symbol, " ", "no guides in a big buffer");
    }

    #[test]
    fn rainbow_delimiters_colour_by_depth() {
        let Some(rt) = crate::test_support::fixture_runtime() else {
            return;
        };
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        let mut f = fx(24, 4, "");
        let dir = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "runtimepath = [{:?}, {:?}]\n[filetype.extension]\nnt = \"neotest\"\n",
                rt.display().to_string(),
                fixture.display().to_string()
            ),
        )
        .unwrap();
        f.s.load_config(dir);
        // load_config recomputed the window options; re-apply the
        // screen-exact ones fx() set.
        let win = f.s.window_mut(f.w).unwrap();
        win.options.number = false;
        win.options.relativenumber = false;
        win.options.bufferline = false;
        win.options.statusline = false;
        win.options.signcolumn = crate::core::options::SignColumn::No;
        let p = f._tmp.path().join("f.nt");
        std::fs::write(&p, "((a) b)\n").unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        f.s.window_mut(f.w).unwrap().options.rainbow_delimiters = true;
        set_sel(&mut f, vec![Range::point(2, 3)], 0);
        f.s.update_syntax();
        let fr = frame(&f);
        // `((a) b)`: depths 1, 2, 2, 1 -> Red, Yellow, Yellow, Red.
        assert_eq!(fr.grid.get(0, 0).style.fg, Color::Indexed(1));
        assert_eq!(fr.grid.get(1, 0).style.fg, Color::Indexed(3));
        assert_eq!(fr.grid.get(3, 0).style.fg, Color::Indexed(3));
        assert_eq!(fr.grid.get(6, 0).style.fg, Color::Indexed(1));
        f.s.window_mut(f.w).unwrap().options.rainbow_delimiters = false;
        let fr = frame(&f);
        assert_ne!(
            fr.grid.get(1, 0).style.fg,
            Color::Indexed(3),
            "off keeps @punctuation"
        );
    }

    #[test]
    fn scrollbar_thumb_on_last_column() {
        let mut f = fx(20, 4, "l0\nl1 \nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\n");
        f.s.window_mut(f.w).unwrap().options.scrollbar = true;
        let fr = frame(&f);
        assert_eq!(fr.grid.get(19, 0).symbol, "█", "thumb");
        assert_eq!(fr.grid.get(19, 0).style.fg, Color::Indexed(245));
        assert_eq!(fr.grid.get(19, 1).symbol, "█", "thumb");
        assert_eq!(fr.grid.get(19, 3).symbol, " ", "below the thumb");
        f.s.window_mut(f.w).unwrap().options.scrollbar = false;
        let fr = frame(&f);
        assert_eq!(fr.grid.get(19, 0).symbol, " ");
        let mut f = fx(20, 4, "short\n");
        f.s.window_mut(f.w).unwrap().options.scrollbar = true;
        assert_eq!(frame(&f).grid.get(19, 0).symbol, " ", "fits: no thumb");
    }

    fn add_mark(f: &mut Fx, mark: crate::core::extmark::Extmark) {
        let win = f.s.window(f.w).unwrap();
        let buf = f.s.pane(win.focus).unwrap().buffer;
        f.s.buffer_mut(buf).unwrap().extmarks.set(mark);
    }

    #[test]
    fn inline_virt_text_pushes_glyphs_right() {
        use crate::core::extmark::{Extmark, VirtTextPos};
        let mut f = fx(10, 3, "abcd\n");
        add_mark(
            &mut f,
            Extmark {
                ns: 1,
                start: 1,
                end: 1,
                virt_text: vec![("XY".into(), Some("Comment".into()))],
                virt_text_pos: VirtTextPos::Inline,
                ..Default::default()
            },
        );
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "aXYbcd");
    }

    #[test]
    fn overlay_virt_text_replaces_glyphs() {
        use crate::core::extmark::{Extmark, VirtTextPos};
        let mut f = fx(10, 3, "abcd\n");
        add_mark(
            &mut f,
            Extmark {
                ns: 1,
                start: 1,
                end: 1,
                virt_text: vec![("ZZ".into(), Some("Comment".into()))],
                virt_text_pos: VirtTextPos::Overlay,
                ..Default::default()
            },
        );
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "aZZd");
    }

    #[test]
    fn virt_lines_insert_rows_below_their_line() {
        use crate::core::extmark::Extmark;
        let mut f = fx(10, 4, "abcd\nxy\n");
        add_mark(
            &mut f,
            Extmark {
                ns: 1,
                start: 0,
                end: 0,
                virt_lines: vec![vec![("virt".into(), Some("Comment".into()))]],
                ..Default::default()
            },
        );
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "abcd");
        assert_eq!(row_of(&fr, 1).trim_end(), "virt");
        assert_eq!(row_of(&fr, 2).trim_end(), "xy");
    }

    #[test]
    fn normal_nc_paints_unfocused_panes() {
        let mut f = fx(20, 3, "ab\n");
        f.s.config.highlight.insert(
            "NormalNC".into(),
            crate::highlight::HlAttrs {
                bg: Some(Color::Indexed(4)),
                ..Default::default()
            },
        );
        f.s.rebuild_config_raw().unwrap();
        assert_ne!(frame(&f).grid.get(1, 0).style.bg, Color::Indexed(4));
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.grid.get(1, 0).style.bg, Color::Indexed(4));
        assert_eq!(fr.grid.get(5, 2).style.bg, Color::Indexed(4));
        assert_ne!(fr.grid.get(15, 0).style.bg, Color::Indexed(4));
    }

    #[test]
    fn match_paren_marks_the_pair_under_the_cursor() {
        let mut f = fx(20, 3, "f(a[1]) x\n");
        let paren = f.s.highlights.ui("MatchParen").fg;
        assert_ne!(paren, Color::Reset);
        let bg = |f: &Fx, x| frame(f).grid.get(x, 0).style.fg;
        set_sel(&mut f, vec![Range::point(1, 10)], 0);
        assert_eq!(bg(&f, 6), paren, "the match");
        set_sel(&mut f, vec![Range::point(5, 10)], 0);
        assert_eq!(bg(&f, 3), paren, "backwards");
        assert_ne!(bg(&f, 6), paren);
        set_sel(&mut f, vec![Range::point(8, 10)], 0);
        assert!((0..8).all(|x| bg(&f, x) != paren), "not on a bracket");
        set_sel(&mut f, vec![Range::point(1, 10)], 0);
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        assert_ne!(bg(&f, 6), paren, "not in Insert");
    }

    #[test]
    fn diagnostics_underline_and_show_at_line_end() {
        let mut f = fx(14, 3, "let x\nok\n");
        let b = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        *f.s.buffer_mut(b).unwrap().diagnostics_mut() = vec![
            diag(4, 5, Severity::Warn, "unused"),
            diag(4, 5, Severity::Error, "bad thing\nmore"),
        ];
        let fr = frame(&f);
        assert!(fr.grid.get(4, 0).style.undercurl);
        assert_eq!(
            fr.grid.get(4, 0).style.sp,
            crate::render::style::Color::Indexed(1)
        );
        assert!(!fr.grid.get(3, 0).style.undercurl);
        // "let x" is 5 cells; one blank, then the most severe one, clipped.
        assert_eq!(fr.grid.lines()[0], "let x ■ bad th");
        assert_eq!(fr.grid.get(6, 0).style.fg, Color::Indexed(1));
        assert_eq!(fr.grid.lines()[1].trim_end(), "ok");
    }

    #[test]
    fn diagnostics_option_hides_underlines_and_signs() {
        let mut f = fx(14, 3, "let x\nok\n");
        let b = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        *f.s.buffer_mut(b).unwrap().diagnostics_mut() = vec![diag(4, 5, Severity::Warn, "unused")];
        assert!(frame(&f).grid.get(4, 0).style.undercurl);
        f.s.window_mut(f.w).unwrap().options.diagnostics = false;
        let fr = frame(&f);
        assert!(!fr.grid.get(4, 0).style.undercurl);
        assert_eq!(fr.grid.lines()[0].trim_end(), "let x");
    }

    #[test]
    fn multibuffer_draws_headers_line_numbers_and_file_diagnostics() {
        use crate::core::items::Target;
        use crate::core::multi_buffers::Location;
        let mut f = fx(12, 6, "");
        let path = f._tmp.path().join("proj/g.txt");
        std::fs::write(&path, "x0\nx1\nx2\nx3\n").unwrap();
        let loc = |row| Location {
            target: Target::Path(path.clone()),
            rows: Some((row, row)),
        };
        f.s.open_multi(f.w, None, &[loc(1), loc(3)], 0).unwrap();
        let g = f.s.buffer_for_file(&path).unwrap();
        *f.s.buffer_mut(g).unwrap().diagnostics_mut() = vec![diag(9, 11, Severity::Error, "e")];
        set_sel(&mut f, vec![Range::point(2, 20)], 0);
        let fr = frame(&f);
        let rows: Vec<String> = (0..4)
            .map(|y| row_of(&fr, y).trim_end().to_string())
            .collect();
        assert_eq!(rows, ["  g.txt", "2 x1", "  ╌╌╌╌╌╌╌╌╌╌", "4 x3 ■ e"]);
        let header = f.s.highlights.ui("MultiHeader");
        assert_eq!(fr.grid.get(2, 0).style, header);
        assert_eq!(fr.grid.get(0, 1).style, f.s.highlights.ui("LineNr"));
        assert!(fr.grid.get(2, 3).style.undercurl);
        assert!(!fr.grid.get(2, 1).style.undercurl);
    }

    #[test]
    fn empty_diagnostic_underlines_its_char() {
        let mut f = fx(10, 3, "abc");
        let b = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        *f.s.buffer_mut(b).unwrap().diagnostics_mut() = vec![diag(1, 1, Severity::Hint, "h")];
        let fr = frame(&f);
        assert!(fr.grid.get(1, 0).style.undercurl);
        assert!(!fr.grid.get(2, 0).style.undercurl);
    }

    #[test]
    fn extmarks_paint_hl_line_hl_and_eol_virt_text() {
        use crate::core::extmark::Extmark;
        let mut f = fx(24, 3, "abcd\nef\n");
        f.s.config.options.number = Some(false);
        f.s.config.options.relativenumber = Some(false);
        f.s.config.options.bufferline = Some(false);
        f.s.config.options.signcolumn = Some(crate::core::options::SignColumn::No);
        f.s.config.highlight.insert(
            "Normal".into(),
            crate::highlight::HlAttrs {
                bg: Some(Color::Indexed(234)),
                ..Default::default()
            },
        );
        f.s.config.highlight.insert(
            "ExtLow".into(),
            crate::highlight::HlAttrs {
                fg: Some(Color::Indexed(2)),
                bold: Some(true),
                ..Default::default()
            },
        );
        f.s.config.highlight.insert(
            "ExtHigh".into(),
            crate::highlight::HlAttrs {
                fg: Some(Color::Indexed(3)),
                ..Default::default()
            },
        );
        f.s.config.highlight.insert(
            "ExtLine".into(),
            crate::highlight::HlAttrs {
                bg: Some(Color::Indexed(238)),
                ..Default::default()
            },
        );
        f.s.rebuild_config_raw().unwrap();
        let b = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let buf = f.s.buffer_mut(b).unwrap();
        *buf.diagnostics_mut() = vec![diag(2, 3, Severity::Warn, "w")];
        buf.extmarks.set(Extmark {
            ns: 1,
            start: 1,
            end: 3,
            priority: 10,
            hl: Some("ExtLow".into()),
            ..Default::default()
        });
        buf.extmarks.set(Extmark {
            ns: 1,
            start: 2,
            end: 4,
            priority: 20,
            hl: Some("ExtHigh".into()),
            virt_text: vec![("VT".into(), Some("ExtLow".into())), ("!".into(), None)],
            ..Default::default()
        });
        buf.extmarks.set(Extmark {
            ns: 1,
            start: 5,
            end: 7,
            priority: 5,
            line_hl: Some("ExtLine".into()),
            hl: Some("ExtHigh".into()),
            virt_text: vec![("end".into(), Some("ExtHigh".into()))],
            ..Default::default()
        });
        set_sel(&mut f, vec![Range::point(0, 10)], 0);
        let fr = frame(&f);
        // Priority order on row 0: char 1 is ExtLow (fg=2, bold); char 2 has ExtHigh fg=3 + keeps bold + diagnostic undercurl.
        assert_eq!(fr.grid.get(1, 0).style.fg, Color::Indexed(2));
        assert!(fr.grid.get(1, 0).style.bold);
        assert_eq!(fr.grid.get(2, 0).style.fg, Color::Indexed(3));
        assert!(fr.grid.get(2, 0).style.bold);
        assert!(fr.grid.get(2, 0).style.undercurl);
        // Line highlight paints row 1 under hl_group and over Normal bg 234 (including blank tail).
        assert_eq!(fr.grid.get(0, 1).style.fg, Color::Indexed(3));
        assert_eq!(fr.grid.get(0, 1).style.bg, Color::Indexed(238));
        assert_eq!(fr.grid.get(15, 1).style.bg, Color::Indexed(238));
        // Row 0 EOL: "abcd ■ w VT!" (1 cell after line, 1 cell after diagnostic).
        assert_eq!(row_of(&fr, 0).trim_end(), "abcd ■ w VT!");
        assert_eq!(fr.grid.get(9, 0).style.fg, Color::Indexed(2));
        assert_eq!(fr.grid.get(11, 0).style.fg, Color::Reset);
        // Row 1 EOL: "ef end" with ExtLine bg underneath.
        assert_eq!(row_of(&fr, 1).trim_end(), "ef end");
        assert_eq!(fr.grid.get(3, 1).style.fg, Color::Indexed(3));
        assert_eq!(fr.grid.get(3, 1).style.bg, Color::Indexed(238));
    }

    #[test]
    fn signcolumn_renders_signs_diagnostics_and_number_hl() {
        use crate::core::extmark::Extmark;
        use crate::core::options::SignColumn;
        let mut f = fx(20, 4, "aa\nbb\ncc\n");
        f.s.config.options.bufferline = Some(false);
        f.s.config.highlight.insert(
            "SignCol".into(),
            crate::highlight::HlAttrs {
                fg: Some(Color::Indexed(6)),
                ..Default::default()
            },
        );
        f.s.config.highlight.insert(
            "NumHl".into(),
            crate::highlight::HlAttrs {
                fg: Some(Color::Indexed(3)),
                bold: Some(true),
                ..Default::default()
            },
        );
        f.s.rebuild_config_raw().unwrap();
        let focus = f.s.window(f.w).unwrap().focus;
        let b = f.s.pane(focus).unwrap().buffer;

        // Auto without signs or diagnostics takes 0 sign width; numbers alone take 2 ("1 ").
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);
        assert_eq!(f.s.pane_chrome(f.w, focus), (2, 0));
        assert_eq!(row_of(&frame(&f), 0).trim_end(), "1 aa");

        // `yes` without numbers reserves 2 cells for signs, plus the git
        // and fold columns.
        set_opt(&mut f, "number", "false");
        set_opt(&mut f, "relativenumber", "false");
        set_opt(&mut f, "signcolumn", "yes");
        assert_eq!(f.s.pane_sign_width(f.w, focus), 2);
        assert_eq!(f.s.pane_chrome(f.w, focus), (5, 0));
        assert_eq!(row_of(&frame(&f), 0).trim_end(), "     aa");

        // `auto` opens on diagnostic, and higher-priority sign mark wins + number_hl paints line number.
        set_opt(&mut f, "number", "true");
        set_opt(&mut f, "signcolumn", "auto");
        let buf = f.s.buffer_mut(b).unwrap();
        *buf.diagnostics_mut() = vec![
            diag(0, 1, Severity::Error, "e"),
            diag(3, 4, Severity::Warn, "w"),
        ];
        let low = buf.extmarks.set(Extmark {
            ns: 1,
            start: 0,
            end: 0,
            priority: 10,
            sign: Some("L".into()),
            ..Default::default()
        });
        let high = buf.extmarks.set(Extmark {
            ns: 1,
            start: 0,
            end: 0,
            priority: 20,
            sign: Some(">>".into()),
            sign_hl: Some("SignCol".into()),
            number_hl: Some("NumHl".into()),
            ..Default::default()
        });
        set_sel(&mut f, vec![Range::point(6, 10)], 0);
        let fr = frame(&f);
        assert_eq!(f.s.pane_chrome(f.w, focus), (4, 0));
        assert_eq!(row_of(&fr, 0).trim_end(), ">>1 aa ■ e");
        assert_eq!(fr.grid.get(0, 0).style.fg, Color::Indexed(6));
        assert_eq!(fr.grid.get(2, 0).style.fg, Color::Indexed(3));
        assert!(fr.grid.get(2, 0).style.bold);
        // Row 1 falls back to diagnostic bullet in DiagnosticSignWarn (yellow = 3).
        assert_eq!(row_of(&fr, 1).trim_end(), "● 2 bb ■ w");
        assert_eq!(fr.grid.get(0, 1).style.fg, Color::Indexed(3));

        // `no` suppresses the sign column even with signs/diagnostics, keeping number_hl.
        set_opt(&mut f, "signcolumn", "no");
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0).trim_end(), "1 aa ■ e");
        assert_eq!(fr.grid.get(0, 0).style.fg, Color::Indexed(3));

        // Clearing signs and diagnostics collapses `auto` back to 0.
        set_opt(&mut f, "signcolumn", "auto");
        let buf = f.s.buffer_mut(b).unwrap();
        buf.diagnostics_mut().clear();
        buf.extmarks.del(1, low);
        buf.extmarks.del(1, high);
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);
        assert_eq!(row_of(&frame(&f), 0).trim_end(), "1 aa");

        // Special buffers never show the sign column even when `signcolumn=yes`.
        set_opt(&mut f, "signcolumn", "yes");
        let scratch = f.s.create_scratch(Some("items".into()), false);
        f.s.buffer_mut(scratch).unwrap().items = Some(crate::core::items::ItemLayer::new());
        let p_items = f.s.pane_mut(focus).unwrap().buffer;
        f.s.pane_mut(focus).unwrap().buffer = scratch;
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);
        f.s.pane_mut(focus).unwrap().buffer = p_items;

        let term_buf =
            f.s.create_terminal(f._tmp.path().join("proj"), Some("cat".into()), None, 20, 4);
        f.s.pane_mut(focus).unwrap().buffer = term_buf;
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);
        f.s.pane_mut(focus).unwrap().buffer = p_items;

        f.s.open_file(f.w, &f._tmp.path().join("proj")).unwrap();
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);

        let multi_path = f._tmp.path().join("proj/m.txt");
        std::fs::write(&multi_path, "m0\nm1\n").unwrap();
        f.s.open_multi(
            f.w,
            None,
            &[crate::core::multi_buffers::Location {
                target: crate::core::items::Target::Path(multi_path),
                rows: Some((0, 1)),
            }],
            0,
        )
        .unwrap();
        assert_eq!(f.s.pane_sign_width(f.w, focus), 0);
        assert_eq!(f.s.window(f.w).unwrap().options.signcolumn, SignColumn::Yes);
    }

    #[test]
    fn list_and_listchars_paint_tabs_trail_nbsp_and_overflow() {
        let bare = |w, h, text| {
            let mut f = fx(w, h, text);
            set_opt(&mut f, "number", "false");
            set_opt(&mut f, "relativenumber", "false");
            set_opt(&mut f, "bufferline", "false");
            set_opt(&mut f, "signcolumn", "no");
            f
        };
        let mut f = bare(14, 4, "\ta b  \t \nx\u{00a0}y  \n");
        let ws = f.s.highlights.ui("Whitespace").fg;
        let nt = f.s.highlights.ui("NonText").fg;
        assert_eq!(ws, Color::Indexed(8));
        assert_eq!(nt, Color::Indexed(8));

        // Off by default: tabs expand to spaces and nbsp shows raw without Whitespace fg.
        assert_eq!(row_of(&frame(&f), 0), "    a b       ");
        assert_eq!(row_of(&frame(&f), 1).trim_end(), "x\u{00a0}y");
        assert_ne!(frame(&f).grid.get(0, 0).style.fg, ws);

        // Default listchars (`tab:> ,trail:-,nbsp:+`).
        set_opt(&mut f, "list", "true");
        let fr = frame(&f);
        assert_eq!(row_of(&fr, 0), ">   a b-->  - ");
        assert_eq!(fr.grid.get(0, 0).style.fg, ws);
        assert_eq!(fr.grid.get(5, 0).style.fg, Color::Reset);
        assert_eq!(fr.grid.get(7, 0).style.fg, ws);
        assert_eq!(fr.grid.get(9, 0).style.fg, ws);
        assert_eq!(row_of(&fr, 1).trim_end(), "x+y--");
        assert_eq!(fr.grid.get(1, 1).style.fg, ws);
        assert_eq!(fr.grid.get(3, 1).style.fg, ws);

        // 3-char tab across widths 4, 2, 1 + trail + extends.
        let mut f2 = bare(10, 4, "\ta b  \t \nab\tc\nabc\td\n");
        set_opt(&mut f2, "list", "true");
        set_opt(
            &mut f2,
            "listchars",
            "tab:<->,trail:·,nbsp:+,extends:»,precedes:«",
        );
        let fr2 = frame(&f2);
        assert_eq!(row_of(&fr2, 0), "<-->a b··»");
        assert_eq!(fr2.grid.get(0, 0).style.fg, ws);
        assert_eq!(fr2.grid.get(3, 0).style.fg, ws);
        assert_eq!(fr2.grid.get(5, 0).style.fg, Color::Reset);
        assert_eq!(fr2.grid.get(7, 0).style.fg, ws);
        assert_eq!(fr2.grid.get(9, 0).style.fg, nt);
        assert_eq!(row_of(&fr2, 1).trim_end(), "ab<>c");
        assert_eq!(row_of(&fr2, 2).trim_end(), "abc<d");

        // Horizontal scroll clips leading tab and draws precedes + extends.
        let focus2 = f2.s.window(f2.w).unwrap().focus;
        f2.s.pane_mut(focus2).unwrap().hscroll = 2;
        let fr2s = frame(&f2);
        assert_eq!(row_of(&fr2s, 0), "«>a b··<-»");
        assert_eq!(fr2s.grid.get(0, 0).style.fg, nt);
        assert_eq!(row_of(&fr2s, 1).trim_end(), "«>c");
        // Without precedes, a left-clipped 3-char tab keeps its visible "->" cells.
        set_opt(&mut f2, "listchars", "tab:<->");
        f2.s.pane_mut(focus2).unwrap().hscroll = 2;
        assert_eq!(row_of(&frame(&f2), 0), "->a b  <->");

        // Wide-char left/right clipping with precedes/extends blanks the orphaned cell.
        let mut f3 = bare(6, 2, "ab界cd界x\n");
        set_opt(&mut f3, "list", "true");
        set_opt(&mut f3, "listchars", "precedes:«,extends:»");
        let focus3 = f3.s.window(f3.w).unwrap().focus;
        f3.s.pane_mut(focus3).unwrap().hscroll = 2;
        let fr3 = frame(&f3);
        assert_eq!(row_of(&fr3, 0), "« cd »");
        assert_eq!(fr3.grid.get(0, 0).style.fg, nt);
        assert_eq!(fr3.grid.get(5, 0).style.fg, nt);
    }

    fn popup(f: &mut Fx, lines: &[&str]) {
        f.s.window_mut(f.w).unwrap().popup = Some(crate::core::popup::Popup::new(
            lines.iter().map(|l| l.to_string()).collect(),
        ));
    }

    #[test]
    fn popup_sits_above_the_cursor_when_it_fits() {
        let mut f = fx(20, 8, "a\nb\nc\nd\ne\n");
        set_sel(&mut f, vec![Range::new(6, 7)], 0); // line 3
        popup(&mut f, &["hello", "world!"]);
        let fr = frame(&f);
        assert_eq!(fr.grid.lines()[1].trim_end(), " hello");
        assert!(fr.grid.lines()[2].starts_with(" world! "));
        assert!(fr.grid.get(0, 1).style.reverse);
        assert_eq!(fr.cursor, Some((0, 3)));
    }

    #[test]
    fn popup_goes_below_and_is_cut_when_tall() {
        let mut f = fx(20, 8, "a\nb\n");
        popup(&mut f, &["1", "2", "3", "4", "5", "6"]);
        let fr = frame(&f);
        // Cursor on row 0: below, at most half the window (4 rows).
        let rows: Vec<String> = fr.grid.lines()[1..5]
            .iter()
            .map(|l| l.chars().take(3).collect())
            .collect();
        assert_eq!(rows, [" 1 ", " 2 ", " 3 ", " … "]);
        assert!(!fr.grid.lines()[5].starts_with(" 5"));
    }

    #[test]
    fn popup_wraps_long_lines_to_the_window() {
        let mut f = fx(8, 8, "x\n");
        popup(&mut f, &["abcdefghij"]);
        let fr = frame(&f);
        assert_eq!(fr.grid.lines()[1], " abcdef ");
        assert_eq!(fr.grid.lines()[2], " ghij   ");
    }

    fn menu(f: &mut Fx, rows: &[(&str, &str)], selected: Option<usize>) {
        use crate::core::menu::{Menu, MenuItem, MenuSource};
        f.s.window_mut(f.w).unwrap().menu = Some(Menu {
            items: rows
                .iter()
                .map(|(l, d)| MenuItem {
                    label: l.to_string(),
                    detail: d.to_string(),
                })
                .collect(),
            selected,
            source: MenuSource::CodeActions(Vec::new()),
            doc: None,
        });
    }

    #[test]
    fn menu_below_with_aligned_details() {
        let mut f = fx(20, 8, "x\n");
        menu(&mut f, &[("ab", "fn"), ("longer", "var")], Some(1));
        let fr = frame(&f);
        assert_eq!(fr.grid.lines()[1], " ab      fn         ");
        assert_eq!(fr.grid.lines()[2], " longer  var        ");
        assert!(fr.grid.get(0, 1).style.reverse);
        assert!(!fr.grid.get(0, 1).style.bold);
        assert!(fr.grid.get(0, 2).style.bold);
    }

    #[test]
    fn menu_doc_sits_beside_the_menu() {
        let mut f = fx(40, 8, "x\n");
        menu(&mut f, &[("ab", "fn")], Some(0));
        f.s.window_mut(f.w).unwrap().menu.as_mut().unwrap().doc =
            Some(crate::core::popup::Popup::new(vec![
                "fn ab()".into(),
                "Docs.".into(),
            ]));
        let fr = frame(&f);
        // The menu is " ab  fn " (8 wide) at column 0; the docs follow.
        assert!(
            fr.grid.lines()[1].starts_with(" ab  fn  fn ab() "),
            "{:?}",
            fr.grid.lines()[1]
        );
        assert!(fr.grid.lines()[2].starts_with("         Docs."));
    }

    #[test]
    fn menu_above_scrolls_and_cuts() {
        let mut f = fx(8, 6, "a\nb\nc\nd\ne\n");
        set_sel(&mut f, vec![Range::new(8, 9)], 0); // line 4, the last row above the message line
        let rows: Vec<(String, &str)> = (0..6).map(|i| (format!("item{i}xyz"), "")).collect();
        let refs: Vec<(&str, &str)> = rows.iter().map(|(l, d)| (l.as_str(), *d)).collect();
        menu(&mut f, &refs, Some(5));
        let fr = frame(&f);
        // Four rows fit above the cursor; the selected last row shows.
        assert_eq!(fr.grid.lines()[0], " item2x…");
        assert_eq!(fr.grid.lines()[3], " item5x…");
        assert!(fr.grid.get(1, 3).style.bold);
    }

    #[test]
    fn inspect_popup_paints_each_group_name_in_its_group() {
        let mut f = fx(30, 8, "a\nb\nc\n");
        set_sel(&mut f, vec![Range::new(4, 5)], 0);
        use crate::highlight::{Groups, HlAttrs};
        let mut g = Groups::new();
        g.insert(
            "@keyword".into(),
            HlAttrs {
                fg: Some(Color::Indexed(5)),
                ..HlAttrs::default()
            },
        );
        f.s.lua_layer.highlights.insert(0, g);
        f.s.rebuild_config_raw().unwrap();
        f.s.window_mut(f.w).unwrap().popup = Some(crate::core::popup::Popup {
            groups: true,
            ..crate::core::popup::Popup::new(vec!["@keyword.rs 0:0-0:2".into()])
        });
        let fr = frame(&f);
        assert!(fr.grid.lines()[1].starts_with("1  @keyword.rs 0:0-0:2 "));
        assert_eq!(fr.grid.get(3, 1).style.fg, Color::Indexed(5));
        assert_ne!(fr.grid.get(15, 1).style.fg, Color::Indexed(5), "position");
    }

    #[test]
    fn signature_popup_emphasizes_the_parameter() {
        let mut f = fx(20, 8, "a\nb\nc\n");
        set_sel(&mut f, vec![Range::new(4, 5)], 0);
        f.s.window_mut(f.w).unwrap().signature = Some(crate::core::popup::Popup {
            lines: vec!["f(a, b)".into()],
            emphasis: Some((0, 5..6)),
            groups: false,
        });
        let fr = frame(&f);
        assert!(fr.grid.lines()[1].starts_with(" f(a, b) "));
        assert!(fr.grid.get(6, 1).style.bold);
        assert!(!fr.grid.get(3, 1).style.bold);
    }

    #[test]
    fn selection_aligns_with_wide_and_tab() {
        let mut f = fx(20, 3, "\tä界x");
        // `界x`, the cursor on `x`.
        set_sel(&mut f, vec![Range::new(2, 4)], 0);
        let fr = frame(&f);
        for x in 5..7 {
            assert_eq!(fr.grid.get(x, 0).style.bg, Color::Indexed(8));
        }
        assert_eq!(fr.grid.get(4, 0).style.bg, Color::Reset);
        assert_eq!(fr.grid.get(7, 0).style.bg, Color::Indexed(8));
        assert_eq!(fr.grid.get(8, 0).style.bg, Color::Reset);
    }

    #[test]
    fn pane_namespace_styles_selection() {
        use crate::highlight::{Groups, HlAttrs};
        let mut f = fx(21, 3, "abc");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let focus = f.s.window(f.w).unwrap().focus;
        // Select "ab" in both panes.
        let ids: Vec<_> =
            f.s.window(f.w)
                .unwrap()
                .layout
                .rects(f.s.window_area(f.w))
                .into_iter()
                .map(|(id, _)| id)
                .collect();
        for id in &ids {
            f.s.pane_mut(*id).unwrap().selection = Selection::single(Range::new(0, 2));
        }
        f.s.pane_mut(focus).unwrap().hl_ns = 7;
        let mut g = Groups::new();
        g.insert(
            "Selection".into(),
            HlAttrs {
                bg: Some(Color::Indexed(2)),
                ..HlAttrs::default()
            },
        );
        f.s.lua_layer.highlights.insert(7, g);
        f.s.rebuild_config_raw().unwrap();
        let fr = frame(&f);
        let rects = f.s.window(f.w).unwrap().layout.rects(f.s.window_area(f.w));
        for (id, rect) in rects {
            let want = if id == focus { 2 } else { 8 };
            // +2 skips the number gutter (`rebuild_config_raw` restored
            // the default options).
            assert_eq!(fr.grid.get(rect.x + 2, 0).style.bg, Color::Indexed(want));
        }
    }

    #[test]
    fn selection_fg_and_attrs_overlay() {
        let mut f = fx(20, 3, "abc");
        set_sel(&mut f, vec![Range::new(0, 2)], 0);
        f.s.config.highlight.insert(
            "Selection".into(),
            crate::highlight::HlAttrs {
                fg: Some(Color::Indexed(1)),
                bold: Some(true),
                ..Default::default()
            },
        );
        f.s.rebuild_config_raw().unwrap();
        // +2 skips the number gutter.
        let st = frame(&f).grid.get(2, 0).style;
        assert_eq!(st.fg, Color::Indexed(1));
        assert!(st.bold);
    }

    #[test]
    fn cursor_shape_and_colour_per_mode() {
        let mut f = fx(20, 3, "abc");
        let ui = |f: &Fx, g| f.s.highlights.ui(g).bg;
        let look = |f: &Fx| {
            let fr = frame(f);
            let (x, y) = fr.cursor.unwrap();
            (fr.cursor_shape, fr.cursor_color, fr.grid.get(x, y).style.bg)
        };
        // Normal's one-char selection stays Selection under the block.
        let normal = (
            CursorShape::Block,
            ui(&f, "ModeNormal"),
            ui(&f, "Selection"),
        );
        assert_eq!(look(&f), normal);
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        // Insert leaves the cell alone; only the bar is coloured.
        let insert = (CursorShape::Bar, ui(&f, "ModeInsert"), Color::Reset);
        assert_eq!(look(&f), insert);
        f.s.apply(f.w, Action::ExitInsert).unwrap();
        f.s.apply(f.w, Action::ToggleExtend).unwrap();
        // Extend's cell is the selection's, under a mode-coloured underline.
        let extend = (
            CursorShape::Underline,
            ui(&f, "ModeExtend"),
            ui(&f, "Selection"),
        );
        assert_eq!(look(&f), extend);
        assert!(!frame(&f).cursor_blink);
        set_opt(&mut f, "cursorblink", "true");
        assert!(frame(&f).cursor_blink);
        // A theme can still paint the primary cell.
        f.s.apply(
            f.w,
            Action::EvalLua("neo.api.set_hl(0, 'CursorExtend', { bg = '#000003' })".into()),
        )
        .unwrap();
        assert_eq!(look(&f).2, Color::Rgb(0, 0, 3));
    }

    #[test]
    fn secondary_cursor_is_dimmer_than_the_primary() {
        let mut f = fx(20, 3, "ab\ncd");
        f.s.apply(f.w, Action::CopySelectionBelow).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.cursor, Some((0, 1)));
        let ui = |g| f.s.highlights.ui(g).bg;
        assert_eq!(fr.grid.get(0, 0).style.bg, ui("CursorSecondary"));
        assert_eq!(fr.grid.get(0, 1).style.bg, ui("Selection"));
    }

    #[test]
    fn multi_cursor_terminal_draws_unoccluded_secondaries() {
        let mut f = fx(20, 8, "aaa\nbbb\nccc\nddd\n");
        f.s.window_mut(f.w).unwrap().multi_cursors = true;
        // Primary on line 3; secondaries at (0, 0) and under the popup at (1, 1).
        set_sel(
            &mut f,
            vec![Range::new(0, 1), Range::new(5, 6), Range::new(12, 13)],
            2,
        );
        popup(&mut f, &["hello", "world!"]);
        let fr = frame(&f);
        assert_eq!(fr.cursor, Some((0, 3)));
        assert_eq!(fr.extra_cursors, vec![(0, 0)]);
        let sec = f.s.highlights.ui("CursorSecondary");
        assert_eq!((fr.extra_cursor_fg, fr.extra_cursor_bg), (sec.fg, sec.bg));
        assert_ne!(fr.grid.get(0, 0).style.bg, sec.bg);
    }

    #[test]
    fn unfocused_pane_cursor_is_inactive() {
        let mut f = fx(11, 3, "ab");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let fr = frame(&f);
        let ui = |g| f.s.highlights.ui(g).bg;
        assert_eq!(fr.grid.get(0, 0).style.bg, ui("CursorInactive"));
        assert_eq!(fr.grid.get(6, 0).style.bg, ui("Selection"));
        assert_eq!(fr.cursor, Some((6, 0)));
        assert_eq!(fr.cursor_color, ui("ModeNormal"));
        // Three distinct cursor looks, none the selection's.
        let looks = [
            "ModeNormal",
            "CursorSecondary",
            "CursorInactive",
            "Selection",
        ]
        .map(ui);
        for (i, a) in looks.iter().enumerate() {
            assert!(!looks[i + 1..].contains(a), "{looks:?}");
        }
    }

    #[test]
    fn crlf_line_end_cursor_is_drawn() {
        let mut f = fx(20, 3, "abc\r\ndef\r\n");
        set_sel(&mut f, vec![Range::new(3, 5)], 0);
        assert_eq!(frame(&f).cursor, Some((3, 0)));
    }

    #[test]
    fn eof_virtual_cursor() {
        let mut f = fx(20, 3, "ab");
        set_sel(&mut f, vec![Range::new(2, 2)], 0);
        assert_eq!(frame(&f).cursor, Some((2, 0)));
    }

    #[test]
    fn hscroll_renders_offset() {
        let content = format!("{}Z", "a".repeat(40));
        let mut f = fx(10, 3, &content);
        set_sel(&mut f, vec![Range::new(40, 41)], 0);
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().hscroll = 31;
        let fr = frame(&f);
        assert_eq!(fr.grid.lines()[0].trim_end().chars().last(), Some('Z'));
        assert_eq!(fr.cursor, Some((9, 0)));
    }

    #[test]
    fn wide_glyph_cut_by_left_edge_is_blank() {
        let mut f = fx(10, 3, "界x");
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().hscroll = 1;
        assert_eq!(frame(&f).grid.lines()[0], " x        ");
    }

    #[test]
    fn lua_prompt_shows_label() {
        let mut f = fx(20, 4, "abc");
        let mut p = Prompt::lua(1, "Left: ".into());
        p.line = "(".into();
        p.cursor = 1;
        f.s.window_mut(f.w).unwrap().prompt = Some(p);
        let fr = frame(&f);
        assert!(fr.grid.lines()[3].starts_with("Left: ("));
        assert_eq!(fr.cursor, Some((7, 3)));
    }

    #[test]
    fn lua_prompt_wide_label_places_cursor() {
        let mut f = fx(20, 4, "abc");
        let mut p = Prompt::lua(1, "界: ".into());
        p.line = "\tx".into();
        p.cursor = 1;
        f.s.window_mut(f.w).unwrap().prompt = Some(p);
        let fr = frame(&f);
        // "界: " is 4 columns; the tab after it runs to column 8.
        assert_eq!(fr.cursor, Some((8, 3)));
        assert_eq!(fr.grid.get(8, 3).symbol, "x");
    }

    #[test]
    fn long_prompt_scrolls_to_the_cursor() {
        let mut f = fx(20, 4, "abc");
        let line = "e some/long/path/name.txt".to_string(); // 25 chars
        f.s.window_mut(f.w).unwrap().prompt = Some(Prompt {
            kind: PromptKind::Command,
            label: String::new(),
            cursor: line.chars().count(),
            line,
            completion: None,
            secret: false,
            history: None,
        });
        let fr = frame(&f);
        // ":" + 25 chars + the cursor cell = 27 columns; 7 scroll away.
        assert_eq!(fr.grid.lines()[3], "/long/path/name.txt ");
        assert_eq!(fr.cursor, Some((19, 3)));
    }

    #[test]
    fn many_selections_render_like_one_by_one() {
        let text: String = "abcdefghij\n".repeat(1000);
        let mut f = fx(12, 30, &text);
        // Every other char of the first 2,000: 1,000 one-char ranges.
        let ranges: Vec<Range> = (0..1000).map(|i| Range::new(2 * i, 2 * i + 1)).collect();
        set_sel(&mut f, ranges, 0);
        let fr = frame(&f);
        for row in 0..29u16 {
            for col in 0..10u16 {
                let ch = row as usize * 11 + col as usize;
                // Each one-char range is all cursor.
                let want = match ch {
                    0 => f.s.highlights.ui("Selection").bg,
                    _ if ch < 2000 && ch.is_multiple_of(2) => {
                        f.s.highlights.ui("CursorSecondary").bg
                    }
                    _ => Color::Reset,
                };
                let bg = fr.grid.get(col, row).style.bg;
                assert_eq!(bg, want, "row {row} col {col}");
            }
        }
    }

    #[test]
    fn prompt_overlay() {
        let mut f = fx(20, 4, "abc");
        f.s.window_mut(f.w).unwrap().prompt = Some(Prompt {
            kind: PromptKind::Command,
            label: String::new(),
            line: "wq".into(),
            cursor: 2,
            completion: None,
            secret: false,
            history: None,
        });
        let fr = frame(&f);
        assert!(fr.grid.lines()[3].starts_with(":wq"));
        assert_eq!(fr.cursor, Some((3, 3)));
        assert_eq!(fr.cursor_shape, CursorShape::Bar);
    }

    #[test]
    fn completion_popup_above_prompt_with_details_and_hits() {
        let mut f = fx(32, 6, "abc");
        f.s.window_mut(f.w).unwrap().prompt = Some(Prompt {
            kind: PromptKind::Command,
            label: String::new(),
            line: "set cl".into(),
            cursor: 6,
            completion: Some(Completion {
                items: vec![
                    CompletionItem {
                        text: "cursorline".into(),
                        detail: "false".into(),
                        hits: vec![0, 6],
                    },
                    CompletionItem {
                        text: "cursorblink".into(),
                        detail: "false".into(),
                        hits: vec![0, 7],
                    },
                ],
                selected: Some(0),
                start: 4,
            }),
            secret: false,
            history: None,
        });
        let fr = frame(&f);
        // `:` + "set " = column 5; box width = 1 + 11 + 2 + 5 + 1 = 20.
        assert_eq!(&fr.grid.lines()[3][5..25], " cursorline   false ");
        assert_eq!(&fr.grid.lines()[4][5..25], " cursorblink  false ");
        let matched = f.s.highlights.ui("PickerMatch");
        // Row 3 is selected (PmenuSel: bold, not reverse), with hits at 'c' (6) and 'l' (12).
        assert!(fr.grid.get(5, 3).style.bold);
        assert!(!fr.grid.get(5, 3).style.reverse);
        assert_eq!(fr.grid.get(6, 3).style.fg, matched.fg);
        assert_eq!(fr.grid.get(12, 3).style.fg, matched.fg);
        assert_ne!(fr.grid.get(7, 3).style.fg, matched.fg);
        // Row 4 is unselected (Pmenu: reverse, not bold), with hits at 'c' (6) and 'l' (13).
        assert!(fr.grid.get(5, 4).style.reverse && !fr.grid.get(5, 4).style.bold);
        assert_eq!(fr.grid.get(6, 4).style.fg, matched.fg);
        assert!(fr.grid.get(6, 4).style.reverse);
        assert_eq!(fr.grid.get(13, 4).style.fg, matched.fg);
    }

    #[test]
    fn completion_popup_scrolls_and_respects_bufferline() {
        let mut f = fx(14, 5, "abc");
        {
            let win = f.s.window_mut(f.w).unwrap();
            win.options.bufferline = true;
            win.options.bufferline_auto_hide = false;
            win.prompt = Some(Prompt {
                kind: PromptKind::Command,
                label: String::new(),
                line: String::new(),
                cursor: 0,
                completion: Some(Completion {
                    items: vec![
                        CompletionItem::plain("aaaa"),
                        CompletionItem::plain("bbbb"),
                        CompletionItem::plain("cccc"),
                        CompletionItem::plain("dddd"),
                    ],
                    selected: Some(3),
                    start: 0,
                }),
                secret: false,
                history: None,
            });
        }
        let fr = frame(&f);
        // Height 5: row 0 = bufferline, row 4 = prompt, rows 1..4 (3 rows) = completion.
        assert_eq!(
            fr.grid.lines()[1..4]
                .iter()
                .map(|r| &r[1..7])
                .collect::<Vec<_>>(),
            [" bbbb ", " cccc ", " dddd "]
        );
        // Row 0 keeps the bufferline, not overwritten by completion.
        assert!(!fr.grid.lines()[0].contains("aaaa"));
        assert!(fr.grid.get(1, 3).style.bold);
    }

    #[test]
    fn secret_prompt_masks_input() {
        let mut f = fx(24, 4, "abc");
        let mut p = Prompt::lua_secret(1, "Password: ".into(), true);
        p.line = "hunter2".into();
        p.cursor = 7;
        f.s.window_mut(f.w).unwrap().prompt = Some(p);
        let fr = frame(&f);
        let line = &fr.grid.lines()[3];
        assert!(line.starts_with("Password: *******"), "{line:?}");
        assert!(!line.contains("hunter2"), "{line:?}");
        assert_eq!(fr.cursor, Some((17, 3)));
    }

    #[test]
    fn which_key_lists_prefix_bindings() {
        let mut f = fx(40, 12, "abc");
        f.s.handle_key(f.w, crate::core::key::Key::char('g'));
        let lines = frame(&f).grid.lines();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("a  goto_last_accessed_file")),
            "{lines:#?}"
        );
        f.s.handle_key(f.w, crate::core::key::Key::char('g'));
        assert!(
            !frame(&f)
                .grid
                .lines()
                .iter()
                .any(|l| l.contains("move_file_start"))
        );
    }

    #[test]
    fn question_mark_popup_is_bounded_and_scrolls() {
        use crate::core::key::Key;
        let mut f = fx(90, 30, "abc");
        f.s.handle_key(f.w, Key::char('?'));
        let p = f.s.which_key_popup(f.w).expect("popup");
        let (max_w, max_h) = crate::core::which_key::max_size(90, 30);
        assert!(p.width <= max_w && p.height == max_h && p.scrollable());
        let lines = frame(&f).grid.lines();
        assert!(lines.iter().any(|l| l.contains(" Normal ")), "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains("ctrl-d/u")), "{lines:#?}");
        // ctrl-d/u scroll and keep the popup; any other key closes it and runs.
        f.s.handle_key(f.w, Key::ctrl('d'));
        let down = f.s.which_key_popup(f.w).unwrap().scroll;
        assert!(down > 0);
        assert!(
            !frame(&f)
                .grid
                .lines()
                .iter()
                .any(|l| l.contains(" Normal "))
        );
        f.s.handle_key(f.w, Key::ctrl('u'));
        assert_eq!(f.s.which_key_popup(f.w).unwrap().scroll, 0);
        for _ in 0..100 {
            f.s.handle_key(f.w, Key::ctrl('d'));
        }
        let p = f.s.which_key_popup(f.w).unwrap();
        assert_eq!(p.scroll + p.height as usize - 1, p.total());
        f.s.handle_key(f.w, Key::char('l'));
        assert!(f.s.which_key_popup(f.w).is_none());
        assert_eq!(f.s.window(f.w).unwrap().which_key_scroll, 0);
        // ctrl-?: every scope, full sequences.
        f.s.handle_key(f.w, Key::ctrl('?'));
        let p = f.s.which_key_popup(f.w).unwrap();
        let all: String = p.rows.iter().map(|(l, _)| l.as_str()).collect();
        for want in [
            " Normal ",
            " Insert ",
            " Terminal ",
            "g g",
            "move_file_start",
        ] {
            assert!(all.contains(want), "{want}");
        }
    }

    #[test]
    fn which_key_columns_limits_the_popup() {
        use crate::core::key::Key;
        let mut f = fx(200, 30, "abc");
        let rows = |f: &Fx| f.s.which_key_popup(f.w).unwrap().total();
        // Default 1: one entry per row, plus the title.
        f.s.handle_key(f.w, Key::char('g'));
        let n =
            f.s.keymaps
                .mode(crate::core::mode::Mode::Normal)
                .lookup(&[Key::char('g')]);
        let Some(crate::core::keymap::Binding::Prefix(g)) = n else {
            panic!()
        };
        let entries = g.entries().count();
        assert_eq!(rows(&f), entries);
        set_opt(&mut f, "which_key_columns", "0");
        assert!(rows(&f) < entries / 2);
        set_opt(&mut f, "which_key_columns", "2");
        assert_eq!(rows(&f), entries.div_ceil(2));
    }

    #[test]
    fn prefix_popup_scrolls_unless_the_prefix_binds_the_key() {
        use crate::core::key::Key;
        let mut f = fx(40, 12, "abc");
        f.s.handle_key(f.w, Key::char('g'));
        assert!(f.s.which_key_popup(f.w).unwrap().scrollable());
        f.s.handle_key(f.w, Key::ctrl('d'));
        assert!(f.s.window(f.w).unwrap().which_key_scroll > 0);
        assert!(!f.s.window(f.w).unwrap().keys.pending.is_empty());
    }

    #[test]
    fn error_message_overlay_styled() {
        let mut f = fx(20, 4, "abc\nd\ne\nf");
        f.s.set_message(f.w, "boom", true);
        let fr = frame(&f);
        assert!(fr.grid.lines()[3].starts_with("boom"));
        assert_eq!(fr.grid.get(0, 3).style.fg, Color::Indexed(1));
    }

    #[test]
    fn renders_buffer_lines_from_scroll() {
        let mut f = fx(10, 3, "a\nb\nc\nd");
        f.s.window_mut(f.w).unwrap().options.scrollbar = false;
        f.s.apply(f.w, Action::ScrollLines(1)).unwrap();
        let frame = render_window(&f.s, f.w);
        assert_eq!(
            frame.grid.lines(),
            vec!["b         ", "c         ", "d         "]
        );
        // scrolloff keeps the cursor one line inside the viewport
        assert_eq!(frame.cursor, Some((0, 1)));
    }

    #[test]
    fn row_split_draws_separator() {
        let mut f = fx(5, 2, "xy");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let frame = render_window(&f.s, f.w);
        assert_eq!(frame.grid.lines(), vec!["xy│xy", "  │  "]);
        assert_eq!(frame.cursor, Some((3, 0)));
    }

    #[test]
    fn column_split_draws_separator() {
        let mut f = fx(3, 3, "xy");
        f.s.apply(f.w, Action::SplitPane(Axis::Column)).unwrap();
        let frame = render_window(&f.s, f.w);
        assert_eq!(frame.grid.lines()[1], "───");
    }

    #[test]
    fn render_zero_size_window() {
        for (w, h) in [(0u16, 0u16), (1, 1), (2, 1)] {
            let mut f = fx(10, 10, "xy\nz");
            f.s.resize(f.w, w, h);
            for _ in 0..3 {
                f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
                f.s.apply(f.w, Action::SplitPane(Axis::Column)).unwrap();
            }
            let frame = render_window(&f.s, f.w);
            assert_eq!(frame.grid.width, w);
            assert_eq!(frame.grid.height, h);
        }
    }

    /// A session whose config maps `*.nt` to the fixture grammar, showing
    /// `content` as `f.nt`, parsed. `user_hl` becomes the user's
    /// `queries/neotest/highlights.scm` when given. `None` without `cc`.
    fn syn_fx(width: u16, height: u16, content: &str, user_hl: Option<&str>) -> Option<Fx> {
        let rt = crate::test_support::fixture_runtime()?;
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("cfg");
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
        if let Some(q) = user_hl {
            let dir = cfg.join("queries/neotest");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("highlights.scm"), q).unwrap();
        }
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let mut s = Session::new("t");
        s.load_config(cfg);
        let w = s.attach(&root, &SpaceRequest::Auto, width, height);
        let win = s.window_mut(w).unwrap();
        win.options.number = false;
        win.options.relativenumber = false;
        win.options.statusline = false;
        win.options.bufferline = false;
        let msg = s.window(w).unwrap().message.as_ref();
        assert!(!msg.is_some_and(|m| m.error), "{msg:?}");
        let p = root.join("f.nt");
        std::fs::write(&p, content).unwrap();
        s.apply(
            w,
            Action::OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        s.update_syntax();
        Some(Fx {
            _tmp: tmp,
            s,
            w,
            r: std::cell::RefCell::new(Renderer::new()),
        })
    }

    #[test]
    fn multibuffer_draws_its_files_syntax() {
        use crate::core::multi_buffers::Location;
        let Some(mut f) = syn_fx(20, 4, "a\nif 12 ; c\n", None) else {
            return;
        };
        let b = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        let loc = Location {
            target: crate::core::items::Target::Buffer(b),
            rows: Some((1, 1)),
        };
        f.s.open_multi(f.w, None, &[loc], 0).unwrap();
        f.s.update_syntax();
        let fr = frame(&f);
        // "f.nt" header, then "2 if 12 ; c" behind the gutter.
        assert_eq!(row_of(&fr, 1).trim_end(), "2 if 12 ; c");
        let at = |x| fr.grid.get(x, 1).style;
        assert_eq!(at(2).fg, Color::Indexed(5));
        assert_eq!(at(5).fg, Color::Indexed(6));
        assert!(at(8).italic);
    }

    #[test]
    fn syntax_colors_drawn() {
        let Some(mut f) = syn_fx(20, 3, "if 12 ; c", None) else {
            return;
        };
        set_sel(&mut f, vec![Range::point(9, 9)], 0);
        let fr = frame(&f);
        let at = |x| fr.grid.get(x, 0).style;
        assert_eq!(at(0).fg, Color::Indexed(5));
        assert_eq!(at(1).fg, Color::Indexed(5));
        assert_eq!(at(3).fg, Color::Indexed(6));
        assert_eq!(at(6).fg, Color::Indexed(8));
        assert!(at(6).italic);
        assert!(at(8).italic, "the comment runs to the line end");
        // The space between is unstyled.
        assert_eq!(at(2).fg, Color::Reset);
    }

    #[test]
    fn priority_wins() {
        let q = "; extends\n((word) @string (#set! priority 110))\n";
        let Some(mut f) = syn_fx(20, 3, "if 12", Some(q)) else {
            return;
        };
        set_sel(&mut f, vec![Range::point(5, 5)], 0);
        let fr = frame(&f);
        // `@string` is green in the default theme.
        assert_eq!(fr.grid.get(0, 0).style.fg, Color::Indexed(2));
        assert_eq!(fr.grid.get(3, 0).style.fg, Color::Indexed(6));
    }

    #[test]
    fn injected_layer_beats_parent() {
        let Some(f) = syn_fx(20, 3, "(neo \"if\")", None) else {
            return;
        };
        let fr = frame(&f);
        assert_eq!(fr.grid.get(6, 0).style.fg, Color::Indexed(5));
        assert_eq!(fr.grid.get(7, 0).style.fg, Color::Indexed(5));
        // The quotes are the parent's string.
        assert_eq!(fr.grid.get(5, 0).style.fg, Color::Indexed(2));
    }

    #[test]
    fn unstyled_injected_capture_keeps_parent_style() {
        // `x` is `@variable` (no style) in the injected layer: the parent
        // string's green shows through.
        let Some(f) = syn_fx(20, 3, "(neo \"x\")", None) else {
            return;
        };
        assert_eq!(frame(&f).grid.get(6, 0).style.fg, Color::Indexed(2));
    }

    #[test]
    fn unstyled_stacked_capture_falls_through() {
        // `@spell` (unstyled) shares the pattern with `@keyword`.
        let q = "; extends\n((word) @keyword @spell)\n";
        let Some(f) = syn_fx(20, 3, "abc", Some(q)) else {
            return;
        };
        assert_eq!(frame(&f).grid.get(1, 0).style.fg, Color::Indexed(5));
    }

    #[test]
    fn selection_keeps_syntax_fg() {
        let Some(mut f) = syn_fx(20, 3, "if 12", None) else {
            return;
        };
        set_sel(&mut f, vec![Range::new(0, 2)], 0);
        let st = frame(&f).grid.get(0, 0).style;
        assert_eq!(st.fg, Color::Indexed(5));
        assert_eq!(st.bg, Color::Indexed(8));
    }

    #[test]
    fn pane_namespace_recolors_syntax() {
        use crate::highlight::{Groups, HlAttrs};
        let Some(mut f) = syn_fx(21, 3, "if", None) else {
            return;
        };
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().hl_ns = 7;
        let mut g = Groups::new();
        g.insert(
            "@keyword".into(),
            HlAttrs {
                fg: Some(Color::Rgb(1, 2, 3)),
                ..HlAttrs::default()
            },
        );
        f.s.lua_layer.highlights.insert(7, g);
        f.s.rebuild_config_raw().unwrap();
        let fr = frame(&f);
        let win = f.s.window(f.w).unwrap();
        let rects = win.layout.rects(f.s.window_area(f.w));
        assert_eq!(rects.len(), 2);
        for (id, rect) in rects {
            let want = if id == focus {
                Color::Rgb(1, 2, 3)
            } else {
                Color::Indexed(5)
            };
            // Text column 1: text column 0 of the focused pane holds
            // its cursor, and the number gutter takes 2 cells.
            assert_eq!(fr.grid.get(rect.x + 3, rect.y).style.fg, want);
        }
    }

    #[test]
    fn fallback_lang_suffix() {
        let Some(f) = syn_fx(20, 3, "if", None) else {
            return;
        };
        let b =
            f.s.buffer(f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer)
                .unwrap();
        let env = crate::syntax::predicates::MatchEnv {
            text: &b.text,
            path: b.path.as_deref(),
            patterns_lua: &f.s.syntax.patterns_lua,
            user_lua: None,
        };
        let spans = b
            .syntax
            .as_ref()
            .unwrap()
            .spans(&b.text, 0..2, &f.s.syntax, &env);
        assert!(
            spans.iter().any(|s| &*s.group == "@keyword.neotest"),
            "{spans:?}"
        );
        assert_eq!(
            f.s.highlights.resolve(0, "@keyword.neotest").fg,
            Color::Indexed(5)
        );
        assert_eq!(frame(&f).grid.get(1, 0).style.fg, Color::Indexed(5));
    }

    #[test]
    fn unknown_window_is_empty() {
        let f = fx(4, 2, "x");
        let mut other = Session::new("o");
        let _ = &f;
        let w2 = other.attach(f._tmp.path(), &SpaceRequest::Auto, 1, 1);
        other.close_window(w2);
        let frame = render_window(&other, w2);
        assert_eq!(frame.grid.width, 0);
        assert_eq!(frame.cursor, None);
    }

    #[test]
    fn bufferline_tabs_files_not_terminals() {
        let mut f = fx(60, 4, "hi");
        f.s.window_mut(f.w).unwrap().options.bufferline = true;
        f.s.window_mut(f.w).unwrap().options.bufferline_auto_hide = false;
        let file = f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer;
        // A terminal (even named by its process) gets no tab.
        let term =
            f.s.create_terminal(f._tmp.path().to_path_buf(), Some("sh".into()), None, 20, 4);
        f.s.term_input(
            term,
            crate::term::TermIn::Process {
                name: "htop".into(),
                cwd: Some(f._tmp.path().join("proj")),
            },
        );
        let lines = frame(&f).grid.lines();
        assert!(lines[0].contains("f.txt"), "{lines:?}");
        assert!(
            !lines[0].contains("\u{e795}") && !lines[0].contains("htop"),
            "{lines:?}"
        );
        assert_eq!(lines[1].trim_end(), "hi");
        assert!(frame(&f).grid.get(1, 0).style.bold);

        // Clicking the file's tab shows it.
        f.s.show_buffer(f.w, term);
        let click = |x| crate::core::mouse::Mouse {
            kind: crate::core::mouse::MouseKind::Down,
            x,
            y: 0,
        };
        f.s.handle_mouse(f.w, click(2));
        assert_eq!(
            f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer,
            file
        );
    }

    #[test]
    fn bufferline_dims_the_directory_of_shared_names() {
        let mut f = fx(60, 4, "hi");
        f.s.window_mut(f.w).unwrap().options.bufferline = true;
        let dir = f._tmp.path().join("sub");
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.rs", "sub/a.rs"] {
            let path = f._tmp.path().join(n);
            std::fs::write(&path, "x").unwrap();
            f.s.apply(f.w, Action::OpenFile { path, force: false })
                .unwrap();
        }
        let grid = frame(&f).grid;
        let gray = f.s.highlights.ui("PickerDir").fg;
        let tabs = f.s.bufferline(f.w);
        let dimmed: Vec<_> = tabs.iter().filter(|t| t.dir.1 > 0).collect();
        assert_eq!(dimmed.len(), 2, "{tabs:?}");
        for t in dimmed {
            // The text colour of a cell as the terminal shows it.
            let color = |x| {
                let s = grid.get(x, 0).style;
                if s.reverse { s.bg } else { s.fg }
            };
            let (start, end) = (t.x + t.dir.0, t.x + t.dir.0 + t.dir.1);
            assert!((start..end).all(|x| color(x) == gray), "{t:?}");
            assert_ne!(color(end), gray, "the file name keeps its colour");
        }
    }

    #[test]
    fn terminal_renders_ansi_colors_selection_and_cursor_controls() {
        let mut f = fx(20, 4, "");
        let buf =
            f.s.create_terminal(f._tmp.path().to_path_buf(), Some("sh".into()), None, 20, 4);
        f.s.show_buffer(f.w, buf);
        f.s.term_input(
            buf,
            crate::term::TermIn::Output(
                b"\x1b[38;2;10;20;30;1mHI\x1b[0m\x1b[4 q\x1b[?25l".to_vec(),
            ),
        );
        // Move cursor to cell 0 and extend selection across "HI" so Selection overlays both cells.
        f.s.apply(f.w, Action::Move(crate::core::motion::Motion::LineStart))
            .unwrap();
        f.s.apply(f.w, Action::ToggleExtend).unwrap();
        f.s.apply(f.w, Action::Move(crate::core::motion::Motion::CharRight))
            .unwrap();
        // Normal/Extend mode: ANSI colors render, and Selection overlays cell 0.
        let fr = frame(&f);
        assert_eq!(fr.grid.get(0, 0).symbol, "H");
        assert_eq!(fr.grid.get(0, 0).style.fg, Color::Rgb(10, 20, 30));
        assert!(fr.grid.get(0, 0).style.bold);
        assert_eq!(
            fr.grid.get(0, 0).style.bg,
            f.s.highlights.ui("Selection").bg
        );
        assert_eq!(fr.grid.get(1, 0).symbol, "I");
        assert_eq!(
            fr.grid.get(1, 0).style.bg,
            f.s.highlights.ui("Selection").bg
        );
        assert!(fr.cursor.is_some());
        assert_eq!(fr.cursor_shape, CursorShape::Underline);
        f.s.apply(f.w, Action::ToggleExtend).unwrap();
        assert_eq!(frame(&f).cursor_shape, CursorShape::Block);

        // Live PTY Insert mode: respects ?25l (hidden cursor) and DECSCUSR shape.
        f.s.apply(
            f.w,
            Action::EnterInsert(crate::core::action::InsertPos::After),
        )
        .unwrap();
        let fr = frame(&f);
        assert_eq!(fr.cursor, None);
        assert_eq!(fr.cursor_shape, CursorShape::Underline);

        // ?25h shows cursor again.
        f.s.term_input(buf, crate::term::TermIn::Output(b"\x1b[?25h".to_vec()));
        let fr = frame(&f);
        assert!(fr.cursor.is_some());
        assert_eq!(fr.cursor_shape, CursorShape::Underline);
    }

    #[test]
    fn secondary_cursors_stay_blocks_in_every_mode() {
        let sec = |f: &Fx| f.s.highlights.ui("CursorSecondary").bg;
        let mut f = fx(20, 4, "abc def\nxy z");
        set_sel(&mut f, vec![Range::point(4, 12), Range::point(8, 12)], 1);
        let fr = frame(&f);
        assert_eq!(fr.cursor_shape, CursorShape::Block);
        assert_eq!(fr.grid.get(4, 0).style.bg, sec(&f));

        f.s.apply(f.w, Action::ToggleExtend).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.cursor_shape, CursorShape::Underline);
        assert_eq!(fr.grid.get(4, 0).style.bg, sec(&f));

        f.s.apply(f.w, Action::ToggleExtend).unwrap();
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        set_sel(&mut f, vec![Range::new(4, 4), Range::new(8, 8)], 1);
        let fr = frame(&f);
        assert_eq!(fr.cursor_shape, CursorShape::Bar);
        assert_eq!(fr.grid.get(4, 0).symbol, "d");
        assert_eq!(fr.grid.get(4, 0).style.bg, sec(&f));
    }

    #[test]
    fn substitute_preview_paints_matches_and_shows_the_box() {
        let mut f = fx(30, 10, "a1\nb\nxa\n");
        for c in ":%s/a/AA/g".chars() {
            f.s.handle_key(f.w, crate::core::key::Key::char(c));
        }
        let fr = frame(&f);
        let search = f.s.highlights.ui("Search").bg;
        assert_eq!(fr.grid.get(1, 2).style.bg, search);
        assert_ne!(fr.grid.get(0, 2).style.bg, search);
        let rows: Vec<String> = (0..fr.grid.height).map(|y| row_of(&fr, y)).collect();
        let at = rows
            .iter()
            .position(|r| r.contains("AA1"))
            .expect("preview row");
        assert!(rows[at].contains("1 AA1"), "{:?}", rows);
        assert!(rows[at + 1].contains("3 xAA"), "{:?}", rows);
        let x = rows[at][..rows[at].find("AA1").unwrap()].chars().count() as u16;
        assert_eq!(
            fr.grid.get(x, at as u16).style,
            f.s.highlights
                .ui("Normal")
                .overlaid(f.s.highlights.ui("Substitute"))
        );
        // The buffer is untouched until Enter; Esc drops the preview.
        assert_eq!(
            f.s.buffer(f.s.pane(f.s.window(f.w).unwrap().focus).unwrap().buffer)
                .unwrap()
                .text
                .to_string(),
            "a1\nb\nxa\n"
        );
        f.s.handle_key(
            f.w,
            crate::core::key::Key {
                code: crate::core::key::KeyCode::Esc,
                mods: Default::default(),
            },
        );
        assert!(f.s.window(f.w).unwrap().subst_preview.is_none());
    }

    #[test]
    fn scroll_regions_exclude_occluded_panes() {
        let mut f = fx(60, 12, "a\nb\nc\nd\ne\nf\n");
        let left_frame = render_window(&f.s, f.w);
        assert_eq!(left_frame.scroll_regions.len(), 1);

        // Vsplit: two unoccluded panes -> 2 scroll regions.
        f.s.apply(
            f.w,
            crate::core::action::Action::SplitPane(crate::core::layout::Axis::Row),
        )
        .unwrap();
        let split_frame = render_window(&f.s, f.w);
        assert_eq!(split_frame.scroll_regions.len(), 2);

        // A popup over the focused right pane disqualifies ONLY that pane.
        f.s.window_mut(f.w).unwrap().popup = Some(Popup::new(vec!["doc".into()]));
        let occluded_frame = render_window(&f.s, f.w);
        assert_eq!(occluded_frame.scroll_regions.len(), 1);
        assert!(occluded_frame.scroll_regions[0].rect.x < 30);
    }

    #[test]
    fn row_cache_scroll_by_one_renders_exactly_one_row() {
        let text: String = (1..=60).map(|i| format!("line_{i:02}\n")).collect();
        let mut f = fx(40, 10, &text);
        let focus = f.s.window(f.w).unwrap().focus;
        let mut r = Renderer::new();

        let _ = r.render_window(&f.s, f.w);
        assert_eq!(r.last_rendered_rows(focus), 10);

        // Warm re-render with no changes renders zero rows.
        let _ = r.render_window(&f.s, f.w);
        assert_eq!(r.last_rendered_rows(focus), 0);

        // Scrolling down by 1 renders only the newly exposed row (and matches cold render).
        f.s.apply(f.w, Action::ScrollLines(1)).unwrap();
        let warm = r.render_window(&f.s, f.w);
        assert_eq!(r.last_rendered_rows(focus), 1);
        let cold = render_window(&f.s, f.w);
        assert_eq!(warm.grid, cold.grid);
        assert_eq!(warm.cursor, cold.cursor);

        // Scrolling again when scrolloff pushes cursor onto line 2 also renders only 1 row.
        f.s.apply(f.w, Action::ScrollLines(1)).unwrap();
        let warm = r.render_window(&f.s, f.w);
        assert_eq!(r.last_rendered_rows(focus), 1);
        let cold = render_window(&f.s, f.w);
        assert_eq!(warm.grid, cold.grid);
        assert_eq!(warm.cursor, cold.cursor);
    }

    #[test]
    fn row_cache_invalidates_on_edit_theme_extmark_diagnostic_and_option() {
        let mut f = fx(40, 6, "alpha\nbeta\ngamma\n");
        let focus = f.s.window(f.w).unwrap().focus;
        let buf = f.s.pane(focus).unwrap().buffer;
        let mut r = Renderer::new();

        // Prime cache.
        let fr0 = r.render_window(&f.s, f.w);
        assert_eq!(row_of(&fr0, 0).trim_end(), "alpha");

        // 1. Text edit invalidates.
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        f.s.apply(f.w, Action::InsertChar('X')).unwrap();
        let fr1 = r.render_window(&f.s, f.w);
        assert_eq!(row_of(&fr1, 0).trim_end(), "Xalpha");

        // 2. Highlight rebuild invalidates (`Normal` bg changes).
        f.s.config.highlight.insert(
            "Normal".into(),
            crate::highlight::HlAttrs {
                bg: Some(Color::Rgb(12, 34, 56)),
                ..Default::default()
            },
        );
        f.s.highlights =
            f.s.build_highlights(&f.s.config, &Default::default())
                .unwrap();
        let fr2 = r.render_window(&f.s, f.w);
        assert_eq!(fr2.grid.get(20, 0).style.bg, Color::Rgb(12, 34, 56));

        // 3. New extmark invalidates.
        f.s.buffer_mut(buf)
            .unwrap()
            .extmarks
            .set(crate::core::extmark::Extmark {
                ns: 1,
                start: 12,
                end: 12,
                virt_text: vec![("HINT".into(), Some("Search".into()))],
                ..Default::default()
            });
        let fr3 = r.render_window(&f.s, f.w);
        assert!(row_of(&fr3, 2).contains("HINT"), "{}", row_of(&fr3, 2));

        // 4. New diagnostic invalidates.
        f.s.buffer_mut(buf)
            .unwrap()
            .diagnostics_mut()
            .push(diag(7, 11, Severity::Error, "boom"));
        let fr4 = r.render_window(&f.s, f.w);
        assert!(row_of(&fr4, 1).contains("boom"), "{}", row_of(&fr4, 1));

        // 4b. A changed message (same range, same count) invalidates.
        f.s.buffer_mut(buf).unwrap().diagnostics_mut()[0].message = "bang".into();
        let fr4b = r.render_window(&f.s, f.w);
        assert!(row_of(&fr4b, 1).contains("bang"), "{}", row_of(&fr4b, 1));

        // 5. Window option change invalidates (`list` renders trailing/tab markers).
        f.s.apply(f.w, Action::InsertChar('\t')).unwrap();
        let _ = r.render_window(&f.s, f.w);
        set_opt(&mut f, "list", "true");
        let fr5 = r.render_window(&f.s, f.w);
        assert!(row_of(&fr5, 0).contains('>'), "{}", row_of(&fr5, 0));
    }

    #[test]
    fn scroll_render_perf_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let mut s = Session::new("t");
        s.which_key_delay = std::time::Duration::ZERO;
        let w = s.attach(&root, &SpaceRequest::Auto, 120, 40);
        let session_rs =
            std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/core/session.rs"));
        s.apply(
            w,
            Action::OpenFile {
                path: session_rs,
                force: false,
            },
        )
        .unwrap();
        s.update_syntax();
        let focus = s.window(w).unwrap().focus;
        let mut r = Renderer::new();

        // Cold render.
        let _ = r.render_window(&s, w);

        let steps = 200usize;
        let t0 = std::time::Instant::now();
        for _ in 0..steps {
            s.apply(w, Action::ScrollLines(1)).unwrap();
            let _ = r.render_window(&s, w);
            assert!(
                r.last_rendered_rows(focus) <= 1,
                "expected at most 1 missed row on 1-line scroll"
            );
        }
        let per_frame = t0.elapsed() / steps as u32;
        eprintln!(
            "scroll_render_perf_probe: avg {:?} / frame over {steps} single-line scrolls",
            per_frame
        );
        #[cfg(not(debug_assertions))]
        assert!(
            per_frame < std::time::Duration::from_micros(500),
            "expected < 500us/frame in release, got {per_frame:?}"
        );
    }

    #[test]
    fn sticky_header_hscroll_clip_and_scroll_region_exclusion() {
        let mut f = fx(
            20,
            8,
            "fn outer() {\n\t\t\tline1\n    line2\n    line3\n    line4\n    line5\n    line6\n}\n",
        );
        set_opt(&mut f, "sticky_context", "1");
        let focus = f.s.window(f.w).unwrap().focus;
        let buf = f.s.pane(focus).unwrap().buffer;
        let len = f.s.buffer(buf).unwrap().text.len_chars();
        let pos = f.s.buffer(buf).unwrap().text.line_to_char(5);
        let p = f.s.pane_mut(focus).unwrap();
        p.scroll = 1;
        p.hscroll = 2;
        p.selection = Selection::single(Range::point(pos, len));
        // Wide char on line 0 straddling hscroll=2 must not underflow/panic.
        f.s.buffer_mut(buf).unwrap().set_text_untracked(
            "a界outer() {\n    line1\n    line2\n    line3\n    line4\n    line5\n    line6\n}\n",
        );
        let fr = frame(&f);
        assert_eq!(fr.scroll_regions.len(), 1);
        assert_eq!(
            fr.scroll_regions[0].rect.y, 1,
            "scroll region must start below sticky header"
        );
    }

    #[test]
    fn placed_image_occludes_scroll_region() {
        let text: String = (0..20).map(|i| format!("line {i}\n")).collect();
        let mut f = fx(40, 10, &text);
        let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\nIDATx\x9cc\x00\x01\x00\x00\x05\x00\x01\r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82";
        f.s.set_window_graphics(f.w, true);
        let id = f.s.image_upload(png.to_vec()).unwrap();
        f.s.image_place(f.w, id, 0, 0, 4, 4, 0).unwrap();
        let fr = frame(&f);
        assert!(
            fr.scroll_regions.is_empty(),
            "placed image must occlude overlapping scroll region"
        );
    }
}
