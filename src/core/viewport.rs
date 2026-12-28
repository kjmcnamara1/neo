//! Viewport: single source of truth for Pane Chrome, Display Row projection,
//! pinned Sticky Headers, Scroll Regions, dynamic preview-image placements,
//! vertical scroll/align/goto/`gj`/`gk`, horizontal glyph clipping, and
//! screen-to-buffer mouse hit-testing.
//!
//! `Pane.scroll` stays a buffer line and `Pane.hscroll` stays display columns.
//! All walks are bounded by `O(visible height)` (or `O(|delta|)`) and closed
//! fold lookups use `O(log F)` binary search over normalized disjoint ranges.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Reverse;
use std::ops::{Deref, Range};
use std::sync::Arc;

use ropey::Rope;

use crate::core::action::Align;
use crate::core::explorer::GUTTER as EXPLORER_GUTTER;
use crate::core::explorer_buffers::BOX_ROWS;
use crate::core::extmark::Extmarks;
use crate::core::fold::{self, Folds};
use crate::core::ids::{PaneId, PanelId, WindowId};
use crate::core::layout::{Layout, Rect};
use crate::core::mode::Mode;
use crate::core::options::SignColumn;
use crate::core::session::Session;
use crate::core::text::{crlf_safe, first_non_ws, last_line, line_end, line_start};
use crate::core::visual::{char_col, layout_line};
use crate::graphics::ImagePlacement;

/// Unoccluded screen rectangle within a tiled Pane eligible for native
/// terminal vertical scrolling. Re-exported by `render::grid` and `render`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollRegion {
    /// Scrollable Pane body (below winbar, filter box, and pinned Sticky Headers; above statusline).
    pub rect: Rect,
    /// Text-only band inside `rect` (excludes left gutter and active right scrollbar column).
    pub text_rect: Rect,
}

/// One wrapped piece of a Buffer line: char offsets relative to the line
/// (line ending excluded) and the display column where the piece starts in the
/// whole line. Paint column is `indent + col - seg.col`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Seg {
    pub char_start: usize,
    pub char_end: usize,
    pub col: usize,
}

impl Seg {
    /// Sentinel segment for unwrapped 1:1 rows (avoids measuring line lengths
    /// or allocating strings during projection).
    pub const WHOLE_LINE: Self = Self {
        char_start: 0,
        char_end: usize::MAX,
        col: 0,
    };
}

/// One Display Row inside a Pane's scrollable content area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    /// `seg` of Buffer line `line` (chars relative to the line's start).
    Text { line: usize, seg: Seg },
    /// A closed fold spanning `start..=end`: one row showing `start`.
    Fold { start: usize, end: usize },
    /// The `k`-th virtual row below Buffer line `line`.
    Virt { line: usize, k: usize },
}

impl Row {
    pub fn line(&self) -> usize {
        match *self {
            Row::Text { line, .. } => line,
            Row::Fold { start, .. } => start,
            Row::Virt { line, .. } => line,
        }
    }
}

/// Per-line leading display-column shift (implemented for `Terminal` so
/// `viewport` has no dependency on `crate::term`).
pub trait RowIndent {
    fn row_indent(&self, line: usize) -> usize;
}

impl<F: Fn(usize) -> usize> RowIndent for F {
    fn row_indent(&self, line: usize) -> usize {
        self(line)
    }
}

/// Buffer category as `Viewport` projects it. Variants other than `Normal`
/// skip folds, Sticky Headers, virtual lines, and scrollbar; primary-screen
/// `Terminal` panes still respect `wrap`/`linebreak`/`breakindent`.
#[derive(Clone, Copy)]
pub enum PaneKind<'a> {
    Normal {
        /// Some line has a sign for the column left of the numbers
        /// (diagnostic, mark or extmark `sign_text`).
        has_signs: bool,
        /// Some line has a `sign_pos = "right"` sign (the git column).
        has_right_signs: bool,
        /// `foldenable` is on, and the buffer has folds (the fold column's
        /// `signcolumn=auto` rule).
        foldenable: bool,
        has_folds: bool,
        bigfile: bool,
    },
    Explorer {
        filter_box: bool,
    },
    Multi {
        gutter: u16,
    },
    Item,
    Terminal {
        alt_screen: bool,
        live_or_alt: bool,
        alt_insert: bool,
        insert_mode: bool,
        indent: Option<&'a dyn RowIndent>,
    },
}

/// Pure `O(1)` inputs for deriving Pane Chrome.
#[derive(Clone, Copy)]
pub struct ChromeInputs<'a> {
    pub kind: PaneKind<'a>,
    pub line_count: usize,
    pub has_statusline: bool,
    pub has_winbar: bool,
    pub signcolumn: SignColumn,
    pub number: bool,
    pub relativenumber: bool,
    pub scrollbar: bool,
}

/// Derived non-text Chrome bands and text rectangle for one Pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chrome {
    pub outer: Rect,
    /// `outer` minus `statusline` and `winbar`.
    pub body: Rect,
    /// Text area inside `body` (excludes left gutter and top `filter_box`).
    pub text: Rect,
    pub statusline: Option<Rect>,
    pub winbar: Option<Rect>,
    pub filter_box: Option<Rect>,
    /// Single-row input area inside `filter_box` for the Filter prompt cursor.
    pub filter_input: Option<Rect>,
    /// The left gutter, left to right: signs, line numbers (digits plus a
    /// space), git signs, fold markers.
    pub sign_width: u16,
    pub number_width: u16,
    pub git_width: u16,
    pub fold_width: u16,
    pub gutter_width: u16,
    pub has_scrollbar: bool,
}

impl Chrome {
    /// Carves `outer` deterministically into statusline, winbar, body,
    /// filter box, gutter, text, and scrollbar availability. Never panics on
    /// zero-sized or tiny rectangles.
    pub fn compute(outer: Rect, inputs: &ChromeInputs<'_>) -> Chrome {
        let statusline = (inputs.has_statusline && outer.height > 1).then(|| Rect {
            x: outer.x,
            y: outer.y + outer.height - 1,
            width: outer.width,
            height: 1,
        });
        let rem = Rect {
            height: outer.height - u16::from(statusline.is_some()),
            ..outer
        };
        let winbar = (inputs.has_winbar && rem.height > 1).then_some(Rect { height: 1, ..rem });
        let body = Rect {
            y: rem.y + u16::from(winbar.is_some()),
            height: rem.height - u16::from(winbar.is_some()),
            ..rem
        };
        let (filter_box, filter_input, top) = match inputs.kind {
            PaneKind::Explorer { filter_box: true } => {
                let top = BOX_ROWS.min(body.height);
                let fbox = (top > 0).then_some(Rect {
                    height: top,
                    ..body
                });
                let fin = (body.width > 2 && body.height > 1).then(|| Rect {
                    x: body.x + 1,
                    y: body.y + 1,
                    width: body.width - 2,
                    height: 1,
                });
                (fbox, fin, top)
            }
            _ => (None, None, 0),
        };
        let (sign_width, number_width, git_width, fold_width) = match inputs.kind {
            PaneKind::Explorer { .. } => (0, EXPLORER_GUTTER.min(body.width), 0, 0),
            PaneKind::Multi { gutter } => (0, gutter.min(body.width), 0, 0),
            PaneKind::Item | PaneKind::Terminal { .. } => (0, 0, 0, 0),
            PaneKind::Normal {
                has_signs,
                has_right_signs,
                foldenable,
                has_folds,
                ..
            } => {
                let shown = |auto: bool| match inputs.signcolumn {
                    SignColumn::No => false,
                    SignColumn::Yes => true,
                    SignColumn::Auto => auto,
                };
                let num = if inputs.number || inputs.relativenumber {
                    (inputs.line_count.to_string().len() + 1) as u16
                } else {
                    0
                };
                // Columns claim the width left to right until it runs out.
                let mut room = body.width;
                let mut take = |w: u16| {
                    let w = w.min(room);
                    room -= w;
                    w
                };
                (
                    take(if shown(has_signs) { 2 } else { 0 }),
                    take(num),
                    take(u16::from(shown(has_right_signs))),
                    // The icon and a space. Git signs bring it along: blank,
                    // it keeps them off the text.
                    take(if shown(has_right_signs || (foldenable && has_folds)) {
                        2
                    } else {
                        0
                    }),
                )
            }
        };
        let gutter_width = sign_width + number_width + git_width + fold_width;
        let text = Rect {
            x: body.x + gutter_width,
            y: body.y + top,
            width: body.width - gutter_width,
            height: body.height - top,
        };
        let has_scrollbar = inputs.scrollbar
            && matches!(inputs.kind, PaneKind::Normal { bigfile: false, .. })
            && text.width >= 2
            && text.height > 0;
        Chrome {
            outer,
            body,
            text,
            statusline,
            winbar,
            filter_box,
            filter_input,
            fold_width,
            sign_width,
            number_width,
            git_width,
            gutter_width,
            has_scrollbar,
        }
    }
}

/// Source of virtual row counts below Buffer lines (`O(log M)` seek on extmarks).
#[derive(Clone, Copy, Default)]
pub enum VirtLines<'a> {
    #[default]
    None,
    /// Sorted `(buffer_line, count)` pairs.
    Slice(&'a [(usize, usize)]),
    Extmarks(&'a Extmarks),
}

impl VirtLines<'_> {
    fn is_empty(&self) -> bool {
        match *self {
            VirtLines::None => true,
            VirtLines::Slice(s) => s.is_empty(),
            VirtLines::Extmarks(e) => !e.has_virt_lines(),
        }
    }

    fn count_for(&self, text: &Rope, line: usize) -> usize {
        match *self {
            VirtLines::None => 0,
            VirtLines::Slice(s) => s
                .binary_search_by_key(&line, |&(l, _)| l)
                .map_or(0, |i| s[i].1),
            VirtLines::Extmarks(ext) => {
                if !ext.has_virt_lines() || line >= text.len_lines() {
                    return 0;
                }
                let ls = text.line_to_char(line);
                let le = if line + 1 < text.len_lines() {
                    text.line_to_char(line + 1)
                } else {
                    usize::MAX
                };
                ext.starting_in(ls..le)
                    .iter()
                    .map(|m| m.virt_lines.len())
                    .sum()
            }
        }
    }
}

/// Borrowed or `Arc`-shared sorted fold ranges.
#[derive(Clone, Debug)]
pub enum FoldSlice<'a> {
    Borrowed(&'a [(usize, usize)]),
    Shared(Arc<Folds>),
}

impl Default for FoldSlice<'_> {
    fn default() -> Self {
        Self::Borrowed(&[])
    }
}

impl Deref for FoldSlice<'_> {
    type Target = [(usize, usize)];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(s) => s,
            Self::Shared(f) => &f.ranges,
        }
    }
}

/// Display and scroll options needed for projection and transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewOptions {
    pub tab_width: usize,
    pub wrap: bool,
    pub linebreak: bool,
    pub breakindent: bool,
    pub scrolloff: usize,
    pub sidescrolloff: usize,
    pub sticky_context: usize,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            tab_width: 4,
            wrap: false,
            linebreak: false,
            breakindent: false,
            scrolloff: 0,
            sidescrolloff: 0,
            sticky_context: 0,
        }
    }
}

/// Complete, pure, borrowed snapshot of one Pane's inputs.
pub struct ViewportSpec<'a> {
    pub outer: Rect,
    pub chrome: ChromeInputs<'a>,
    pub scroll: usize,
    pub hscroll: usize,
    /// Primary cursor char offset (`head` in Insert mode, `cursor()` otherwise).
    pub cursor: usize,
    pub options: ViewOptions,
    /// Effective closed folds `(start, end)` inclusive, sorted by start.
    pub closed_folds: Cow<'a, [(usize, usize)]>,
    /// All fold ranges `(start, end)` inclusive, sorted by start (empty when `sticky_context == 0`).
    pub all_folds: FoldSlice<'a>,
    pub virt_lines: VirtLines<'a>,
    /// True for tiled Panes eligible for a terminal `ScrollRegion`.
    pub scrollable_region: bool,
}

impl ViewportSpec<'static> {
    /// Minimal 1:1 `Normal` spec for pure in-process tests.
    pub fn plain(outer: Rect) -> Self {
        Self {
            outer,
            chrome: ChromeInputs {
                kind: PaneKind::Normal {
                    has_signs: false,
                    has_right_signs: false,
                    foldenable: true,
                    has_folds: false,
                    bigfile: false,
                },
                line_count: 1,
                has_statusline: false,
                has_winbar: false,
                signcolumn: SignColumn::No,
                number: false,
                relativenumber: false,
                scrollbar: false,
            },
            scroll: 0,
            hscroll: 0,
            cursor: 0,
            options: ViewOptions::default(),
            closed_folds: Cow::Borrowed(&[]),
            all_folds: FoldSlice::default(),
            virt_lines: VirtLines::None,
            scrollable_region: true,
        }
    }
}

/// Safe horizontal clipping of a glyph at `(paint_col, glyph_width)` against
/// `[hscroll, hscroll + view_width)`. Prevents `col - hscroll` underflow on
/// wide chars and tabs in both Sticky Headers and body rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphClip {
    /// Whole glyph fits at `text.x + offset`.
    Full { offset: u16 },
    /// Left side clipped by `hscroll`; paint `blank_cols` spaces at `text.x`.
    CutLeft { blank_cols: u16 },
}

/// Window-level mouse hit-test result in reverse draw order (floats first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowHit {
    None,
    /// Click landed on a floating panel's border, title, input bar, or internal separator.
    FloatChrome {
        panel: PanelId,
        focus_pane: Option<PaneId>,
    },
    /// Click landed inside `pane`'s outer Layout slot.
    Pane {
        pane: PaneId,
        rect: Rect,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromePart {
    Statusline,
    Winbar,
    FilterBox,
    Gutter,
}

/// Pane-level mouse hit-test result at window cell `(x, y)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneHit {
    Outside,
    Chrome(ChromePart),
    StickyHeader {
        line: usize,
        pos: usize,
    },
    Text {
        line: usize,
        pos: usize,
    },
    Fold {
        start: usize,
        end: usize,
        pos: usize,
    },
    Virt {
        line: usize,
        k: usize,
        pos: usize,
    },
}

impl PaneHit {
    /// Target Buffer char offset for placing the cursor (`None` on Chrome or Outside).
    pub fn cursor_pos(&self) -> Option<usize> {
        match *self {
            PaneHit::StickyHeader { pos, .. }
            | PaneHit::Text { pos, .. }
            | PaneHit::Fold { pos, .. }
            | PaneHit::Virt { pos, .. } => Some(pos),
            PaneHit::Outside | PaneHit::Chrome(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDelta {
    Rows(isize),
    HalfPage(isize),
    Page(isize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollCursor {
    /// Keep selection unchanged (unfocused wheel scroll).
    Keep,
    /// Pull cursor into the scrolloff band if scrolling moved it out.
    IntoBand,
    /// Step cursor by the same Display Row delta and clamp into the band.
    Follow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewIntent {
    /// Keep primary cursor inside scrolloff/sidescrolloff; sets `unfold_line` if hidden in a closed fold.
    EnsureCursor,
    /// Scroll vertically in Display Rows (advancing >= 1 visible Buffer line on tall wrapped lines).
    Scroll {
        delta: ScrollDelta,
        cursor: ScrollCursor,
    },
    /// Scroll horizontally by display columns (a no-op while wrapping);
    /// `IntoBand` pulls the cursor into the sidescrolloff band when its line reaches it.
    ScrollCols { delta: isize, cursor: ScrollCursor },
    /// Align cursor's Display Row to Top (+scrolloff), Center, or Bottom (-scrolloff).
    Align(Align),
    /// Jump cursor to first non-whitespace of the Top (+scrolloff), Center, or Bottom (-scrolloff) visible Display Row.
    GotoWindow(Align),
    /// Step `pos` by `delta` Display Rows (`gj`/`gk`), honoring `goal_col` if provided.
    StepCursor {
        pos: usize,
        delta: isize,
        goal_col: Option<usize>,
    },
}

/// Pure, `Copy` transition result (ends immutable borrow of `Session` immediately).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewUpdate {
    pub scroll: usize,
    pub hscroll: usize,
    pub cursor: Option<usize>,
    /// When `Some(line)`, caller must materialize Pane folds and open folds hiding `line`.
    pub unfold_line: Option<usize>,
}

/// Projected screen-space Viewport of one Pane.
///
/// Implements no custom `Drop` and stores only `'static` cached vectors so
/// Rust NLL releases the `'a` borrow immediately after the last call.
pub struct Viewport<'a> {
    text: &'a Rope,
    chrome: Chrome,
    kind: PaneKind<'a>,
    special: bool,
    wrap_active: bool,
    plain_1to1: bool,
    scroll: usize,
    max_scroll: usize,
    raw_hscroll: usize,
    cursor: usize,
    cursor_line: usize,
    shown_lines: usize,
    options: ViewOptions,
    /// Original closed folds (before unfolding), used to detect `unfold_line`
    /// while preserving sibling nested folds.
    raw_closed: Cow<'a, [(usize, usize)]>,
    /// Strictly disjoint outermost closed folds (`O(log F)` lookup).
    closed: Cow<'a, [(usize, usize)]>,
    all_folds: FoldSlice<'a>,
    virt_lines: VirtLines<'a>,
    scrollable_region: bool,
    sticky_cache: OnceCell<Vec<usize>>,
    rows_cache: OnceCell<Vec<Row>>,
}

impl<'a> Viewport<'a> {
    /// `O(1)` construction: computes `Chrome` only; Sticky Headers and Display Rows
    /// are materialized lazily on demand and skipped entirely on 1:1 paths.
    pub fn new(text: &'a Rope, spec: ViewportSpec<'a>) -> Self {
        let chrome = Chrome::compute(spec.outer, &spec.chrome);
        let special = !matches!(spec.chrome.kind, PaneKind::Normal { .. });
        let is_term = matches!(spec.chrome.kind, PaneKind::Terminal { .. });
        let term_alt = matches!(
            spec.chrome.kind,
            PaneKind::Terminal {
                alt_screen: true,
                ..
            }
        );
        let mut options = spec.options;
        options.tab_width = options.tab_width.max(1);
        if special {
            if !is_term || term_alt {
                options.wrap = false;
                options.linebreak = false;
                options.breakindent = false;
            }
            options.sticky_context = 0;
        }
        let wrap_active = options.wrap && chrome.text.width > 0;
        let virt_lines = if special {
            VirtLines::None
        } else {
            spec.virt_lines
        };
        let (raw_closed, closed) = if special || spec.closed_folds.is_empty() {
            (Cow::Borrowed(&[][..]), Cow::Borrowed(&[][..]))
        } else if is_disjoint(&spec.closed_folds) {
            match spec.closed_folds {
                Cow::Borrowed(s) => (Cow::Borrowed(s), Cow::Borrowed(s)),
                Cow::Owned(v) => {
                    let norm = v.clone();
                    (Cow::Owned(v), Cow::Owned(norm))
                }
            }
        } else {
            let norm = normalize_outermost(&spec.closed_folds);
            (spec.closed_folds, Cow::Owned(norm))
        };
        let all_folds = if special || options.sticky_context == 0 {
            FoldSlice::default()
        } else {
            spec.all_folds
        };
        let plain_1to1 = !wrap_active
            && closed.is_empty()
            && virt_lines.is_empty()
            && options.sticky_context == 0;
        let len = text.len_chars();
        let cursor = spec.cursor.min(len);
        let cursor_line = text.char_to_line(cursor);
        let last = last_line(text);
        let shown_lines = if is_term || cursor_line > last {
            text.len_lines()
        } else {
            last + 1
        };
        let mut vp = Viewport {
            text,
            chrome,
            kind: spec.chrome.kind,
            special,
            wrap_active,
            plain_1to1,
            scroll: spec.scroll,
            max_scroll: last,
            raw_hscroll: spec.hscroll,
            cursor,
            cursor_line,
            shown_lines,
            options,
            raw_closed,
            closed,
            all_folds,
            virt_lines,
            scrollable_region: spec.scrollable_region,
            sticky_cache: OnceCell::new(),
            rows_cache: OnceCell::new(),
        };
        if is_term {
            let h = vp.chrome.text.height as usize;
            vp.max_scroll = if h == 0 {
                last
            } else if wrap_active {
                let last_rows = vp.line_rows_plain(last);
                vp.walk_back_fit(&[], last, last_rows.saturating_sub(1), h.saturating_sub(1))
            } else {
                last.saturating_sub(h.saturating_sub(1))
            };
        }
        vp.scroll = spec.scroll.min(vp.max_scroll);
        vp
    }

    pub fn chrome(&self) -> Chrome {
        self.chrome
    }

    pub fn is_special(&self) -> bool {
        self.special
    }

    pub fn wrap_active(&self) -> bool {
        self.wrap_active
    }

    /// Effective horizontal scroll (`0` when wrapping; preserved when `!wrap`).
    pub fn hscroll(&self) -> usize {
        if self.wrap_active {
            0
        } else {
            self.raw_hscroll
        }
    }

    pub fn shown_lines(&self) -> usize {
        self.shown_lines
    }

    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// Enclosing fold-start lines strictly `< scroll`, outermost first, capped
    /// at `sticky_context.min(chrome.text.height.saturating_sub(1))`.
    pub fn sticky_headers(&self) -> &[usize] {
        self.sticky_cache.get_or_init(|| {
            let max_sticky = self
                .options
                .sticky_context
                .min(self.chrome.text.height.saturating_sub(1) as usize);
            if max_sticky == 0 || self.special || self.all_folds.is_empty() {
                return Vec::new();
            }
            let anc = fold::ancestors(&self.all_folds, self.cursor_line);
            let count = anc.partition_point(|&l| l < self.scroll);
            let start = count.saturating_sub(max_sticky);
            anc[start..count].to_vec()
        })
    }

    /// Visible Display Rows below pinned Sticky Headers (`O(visible height)`).
    pub fn display_rows(&self) -> &[Row] {
        self.rows_cache.get_or_init(|| {
            let sticky_len = self.sticky_headers().len();
            let max_rows = (self.chrome.text.height as usize).saturating_sub(sticky_len);
            if max_rows == 0 {
                return Vec::new();
            }
            self.rows_from(
                &self.closed,
                self.scroll,
                max_rows,
                self.shown_lines,
                self.shown_lines,
            )
        })
    }

    /// Buffer line range `[first, last)` present in `display_rows()`
    /// (`O(1)` on 1:1 buffers).
    pub fn visible_lines(&self) -> Range<usize> {
        let first = self.scroll.min(self.shown_lines);
        if self.plain_1to1 {
            let end = first
                .saturating_add(self.chrome.text.height as usize)
                .min(self.shown_lines);
            return first..end;
        }
        let last = self
            .display_rows()
            .last()
            .map_or(first, |r| r.line() + 1)
            .max(first)
            .min(self.shown_lines);
        first..last
    }

    /// Buffer line range widened to include pinned Sticky Headers (for syntax/overlay queries).
    pub fn styled_lines(&self) -> Range<usize> {
        let vis = self.visible_lines();
        let start = self.sticky_headers().first().copied().unwrap_or(vis.start);
        start.min(vis.start)..vis.end
    }

    /// Scroll Region excluding winbar, statusline, filter box, pinned Sticky Headers,
    /// left gutter, and active right scrollbar column.
    pub fn scroll_region(&self) -> Option<ScrollRegion> {
        if !self.scrollable_region || self.chrome.text.width == 0 {
            return None;
        }
        let sticky_rows = self.sticky_headers().len() as u16;
        let body_y = self.chrome.text.y + sticky_rows;
        let body_h = self.chrome.text.height.saturating_sub(sticky_rows);
        if body_h < 3 {
            return None;
        }
        let text_w = self.chrome.text.width.saturating_sub(u16::from(
            self.chrome.has_scrollbar && self.chrome.text.width > 1,
        ));
        Some(ScrollRegion {
            rect: Rect {
                x: self.chrome.body.x,
                y: body_y,
                width: self.chrome.body.width,
                height: body_h,
            },
            text_rect: Rect {
                x: self.chrome.text.x,
                y: body_y,
                width: text_w,
                height: body_h,
            },
        })
    }

    /// Live window-clipped `ImagePlacement` for a pane-bound preview image.
    pub fn preview_image_placement(
        &self,
        id: u32,
        px: (u32, u32),
        win_width: u16,
        win_height: u16,
    ) -> Option<ImagePlacement> {
        let r = self.chrome.text;
        if r.x >= win_width || r.y >= win_height || r.width == 0 || r.height == 0 {
            return None;
        }
        let cols = r.width.min(win_width - r.x);
        let rows = r.height.min(win_height - r.y);
        if cols == 0 || rows == 0 {
            return None;
        }
        Some(ImagePlacement {
            id,
            x: r.x,
            y: r.y,
            cols,
            rows,
            z: 0,
            px,
        })
    }

    /// Safe horizontal clipping of a glyph at `(paint_col, glyph_width)` against
    /// `[self.hscroll(), self.hscroll() + chrome.text.width)`.
    pub fn clip_glyph(&self, paint_col: usize, glyph_width: usize) -> Option<GlyphClip> {
        let hs = self.hscroll();
        let w = self.chrome.text.width as usize;
        if w == 0 || paint_col + glyph_width <= hs {
            return None;
        }
        if paint_col < hs {
            let blank = (paint_col + glyph_width - hs).min(w) as u16;
            Some(GlyphClip::CutLeft { blank_cols: blank })
        } else {
            let off = paint_col - hs;
            (off + glyph_width <= w).then_some(GlyphClip::Full { offset: off as u16 })
        }
    }

    /// Hit-tests window cell `(x, y)` through Chrome, Sticky Headers, and Display Rows.
    /// `clamp = false` for clicks; `clamp = true` for drags.
    pub fn hit(&self, x: u16, y: u16, clamp: bool) -> PaneHit {
        let outer = self.chrome.outer;
        let text_rect = self.chrome.text;
        let (x, y) = if !clamp {
            if !rect_contains(outer, x, y) {
                return PaneHit::Outside;
            }
            if let Some(r) = self.chrome.statusline
                && rect_contains(r, x, y)
            {
                return PaneHit::Chrome(ChromePart::Statusline);
            }
            if let Some(r) = self.chrome.winbar
                && rect_contains(r, x, y)
            {
                return PaneHit::Chrome(ChromePart::Winbar);
            }
            if let Some(r) = self.chrome.filter_box
                && rect_contains(r, x, y)
            {
                return PaneHit::Chrome(ChromePart::FilterBox);
            }
            if !rect_contains(text_rect, x, y) {
                return PaneHit::Chrome(ChromePart::Gutter);
            }
            (x, y)
        } else {
            if text_rect.width == 0 || text_rect.height == 0 {
                return PaneHit::Chrome(ChromePart::Gutter);
            }
            (
                x.clamp(text_rect.x, text_rect.x + text_rect.width - 1),
                y.clamp(text_rect.y, text_rect.y + text_rect.height - 1),
            )
        };
        let rel_y = (y - text_rect.y) as usize;
        let rel_x = (x - text_rect.x) as usize;
        let sticky = self.sticky_headers();
        if rel_y < sticky.len() {
            let line = sticky[rel_y];
            let pos = self.col_to_char_in_line(line, rel_x + self.hscroll());
            return PaneHit::StickyHeader { line, pos };
        }
        let rows = self.display_rows();
        let row_idx = rel_y - sticky.len();
        match rows.get(row_idx).copied() {
            Some(Row::Text { line, seg }) => {
                let pos = self.col_to_char_in_seg(line, seg, rel_x);
                PaneHit::Text { line, pos }
            }
            Some(Row::Fold { start, end }) => {
                let pos = self.col_to_char_in_line(start, rel_x + self.hscroll());
                PaneHit::Fold { start, end, pos }
            }
            Some(Row::Virt { line, k }) => {
                let pos = self.col_to_char_in_line(line, rel_x + self.hscroll());
                PaneHit::Virt { line, k, pos }
            }
            None => {
                let last = last_line(self.text);
                let line = rows
                    .last()
                    .map_or(self.scroll.min(last), |r| r.line().min(last));
                let pos = self.col_to_char_in_line(line, rel_x + self.hscroll());
                PaneHit::Text { line, pos }
            }
        }
    }

    /// Computes a pure `Copy` Viewport transition in Display Row coordinates.
    pub fn drive(&self, intent: ViewIntent) -> ViewUpdate {
        match intent {
            ViewIntent::EnsureCursor => self.drive_ensure_cursor(),
            ViewIntent::Scroll { delta, cursor } => self.drive_scroll(delta, cursor),
            ViewIntent::ScrollCols { delta, cursor } => self.drive_scroll_cols(delta, cursor),
            ViewIntent::Align(align) => ViewUpdate {
                scroll: self.drive_align(align),
                hscroll: self.hscroll(),
                cursor: None,
                unfold_line: None,
            },
            ViewIntent::GotoWindow(align) => ViewUpdate {
                scroll: self.scroll,
                hscroll: self.hscroll(),
                cursor: self.drive_goto_window(align),
                unfold_line: None,
            },
            ViewIntent::StepCursor {
                pos,
                delta,
                goal_col,
            } => ViewUpdate {
                scroll: self.scroll,
                hscroll: self.hscroll(),
                cursor: Some(self.step_pos_by(&self.closed, pos, delta, goal_col)),
                unfold_line: None,
            },
        }
    }

    fn term_flags(&self) -> (bool, bool, bool) {
        match self.kind {
            PaneKind::Terminal {
                live_or_alt,
                alt_insert,
                insert_mode,
                ..
            } => (live_or_alt, alt_insert, insert_mode),
            _ => (false, false, false),
        }
    }

    fn row_indent_for(&self, line: usize) -> usize {
        match self.kind {
            PaneKind::Terminal {
                indent: Some(ri), ..
            } => ri.row_indent(line),
            _ => 0,
        }
    }

    fn seg_indent(&self, line: usize, line_text: &str, seg_char_start: usize) -> usize {
        let ti = self.row_indent_for(line);
        if ti > 0 {
            ti
        } else if self.wrap_active && self.options.breakindent && seg_char_start > 0 {
            line_indent(line_text, self.options.tab_width)
        } else {
            0
        }
    }

    fn effective_scrolloff(&self, h_eff: usize) -> usize {
        let (live_or_alt, _, _) = self.term_flags();
        if live_or_alt || h_eff == 0 {
            0
        } else {
            self.options.scrolloff.min((h_eff - 1) / 2)
        }
    }

    fn line_text_owned(&self, line: usize) -> String {
        let ls = line_start(self.text, line);
        let le = line_end(self.text, line);
        self.text.slice(ls..le).to_string()
    }

    fn drive_ensure_cursor(&self) -> ViewUpdate {
        let (live_or_alt, alt_insert, insert_mode) = self.term_flags();
        if alt_insert {
            return ViewUpdate {
                scroll: 0,
                hscroll: 0,
                cursor: None,
                unfold_line: None,
            };
        }
        let h = self.chrome.text.height as usize;
        if h == 0 {
            return ViewUpdate {
                scroll: self.scroll,
                hscroll: self.hscroll(),
                cursor: None,
                unfold_line: None,
            };
        }
        let line = self.cursor_line;
        let unfold_line =
            (!self.special && containing_disjoint(&self.closed, line).is_some()).then_some(line);
        let unfolded_buf: Vec<(usize, usize)>;
        let closed: &[(usize, usize)] = if let Some(ul) = unfold_line {
            let kept: Vec<(usize, usize)> = self
                .raw_closed
                .iter()
                .copied()
                .filter(|&(s, e)| !(s < ul && ul <= e))
                .collect();
            unfolded_buf = normalize_outermost(&kept);
            &unfolded_buf
        } else {
            &self.closed
        };

        let scroll = if self.plain_1to1 && unfold_line.is_none() {
            let so = self.effective_scrolloff(h);
            let mut s = self.scroll;
            if line < s + so {
                s = line.saturating_sub(so);
            } else if line > s + h - 1 - so {
                s = line + 1 + so - h;
            }
            s.min(self.max_scroll)
        } else {
            self.ensure_scroll_display(closed, line, h)
        };

        let hscroll = if self.wrap_active || (live_or_alt && insert_mode) {
            0
        } else {
            self.compute_hscroll(line, self.cursor)
        };
        ViewUpdate {
            scroll,
            hscroll,
            cursor: None,
            unfold_line,
        }
    }

    fn drive_scroll_cols(&self, delta: isize, cursor_mode: ScrollCursor) -> ViewUpdate {
        let width = self.chrome.text.width as usize;
        let (live_or_alt, _, insert_mode) = self.term_flags();
        let unchanged = ViewUpdate {
            scroll: self.scroll,
            hscroll: self.hscroll(),
            cursor: None,
            unfold_line: None,
        };
        if width == 0 || self.wrap_active || (live_or_alt && insert_mode) {
            return unchanged;
        }
        let h = self.chrome.text.height as usize;
        let last = last_line(self.text);
        // shortcut: buffer lines scroll..scroll+h, not display rows (folds/virtual lines
        // shift that a little); only bounds how far right the wheel goes.
        let widest = (self.scroll.min(last)..=(self.scroll + h).min(last))
            .map(|l| {
                self.row_indent_for(l)
                    + char_col(&self.line_text_owned(l), usize::MAX, self.options.tab_width)
            })
            .max()
            .unwrap_or(0);
        let max = widest.saturating_sub(width / 2).max(self.raw_hscroll);
        let hscroll = self.raw_hscroll.saturating_add_signed(delta).min(max);
        let cursor = (cursor_mode == ScrollCursor::IntoBand)
            .then(|| {
                let line = self
                    .text
                    .char_to_line(self.cursor.min(self.text.len_chars()));
                let ls = line_start(self.text, line);
                let col = self.row_indent_for(line)
                    + char_col(
                        &self.line_text_owned(line),
                        self.cursor.saturating_sub(ls),
                        self.options.tab_width,
                    );
                let sso = self.options.sidescrolloff.min((width - 1) / 2);
                let target = col.clamp(hscroll + sso, hscroll + width - 1 - sso);
                (target != col).then(|| self.col_to_char_in_line(line, target))
            })
            .flatten();
        ViewUpdate {
            hscroll,
            cursor,
            ..unchanged
        }
    }

    fn compute_hscroll(&self, line: usize, cursor: usize) -> usize {
        let width = self.chrome.text.width as usize;
        let mut hscroll = self.raw_hscroll;
        if width > 0 {
            let ls = line_start(self.text, line);
            let line_text = self.line_text_owned(line);
            let col = self.row_indent_for(line)
                + char_col(
                    &line_text,
                    cursor.saturating_sub(ls),
                    self.options.tab_width,
                );
            let sso = self.options.sidescrolloff.min((width - 1) / 2);
            if col < hscroll + sso {
                hscroll = col.saturating_sub(sso);
            } else if col >= hscroll + width - sso {
                hscroll = col + 1 + sso - width;
            }
        }
        hscroll
    }

    fn ensure_scroll_display(&self, closed: &[(usize, usize)], line: usize, h: usize) -> usize {
        let sidx = self.cursor_seg_index(line, self.cursor);
        let max_sticky = self.options.sticky_context.min(h.saturating_sub(1));
        let anc = if max_sticky > 0 && !self.special && !self.all_folds.is_empty() {
            fold::ancestors(&self.all_folds, line)
        } else {
            Vec::new()
        };
        let scroll_now = skip_fold_forward(closed, self.scroll).min(self.max_scroll);
        if line < scroll_now {
            return self.solve_sticky_fixed_point(
                closed,
                line,
                sidx,
                h,
                &anc,
                max_sticky,
                |_, so| so,
            );
        }
        let cur_st = anc.partition_point(|&a| a < scroll_now).min(max_sticky);
        let h_eff = h.saturating_sub(cur_st).max(1);
        let so = self.effective_scrolloff(h_eff);
        let dist = self.rows_between_capped(closed, scroll_now, line, h_eff) + sidx;
        if dist < so && scroll_now > 0 {
            self.solve_sticky_fixed_point(closed, line, sidx, h, &anc, max_sticky, |_, so| so)
        } else if dist > h_eff - 1 - so {
            self.solve_sticky_fixed_point(closed, line, sidx, h, &anc, max_sticky, |he, so| {
                he - 1 - so
            })
        } else {
            scroll_now
        }
    }

    fn drive_align(&self, align: Align) -> usize {
        let h = self.chrome.text.height as usize;
        if h == 0 {
            return self.scroll;
        }
        let line = self.cursor_line;
        if self.plain_1to1 {
            let so = self.effective_scrolloff(h);
            let s = match align {
                Align::Top => line.saturating_sub(so),
                Align::Center => line.saturating_sub(h / 2),
                Align::Bottom => (line + 1 + so).saturating_sub(h),
            };
            return s.min(self.max_scroll);
        }
        let sidx = self.cursor_seg_index(line, self.cursor);
        let max_sticky = self.options.sticky_context.min(h.saturating_sub(1));
        let anc = if max_sticky > 0 && !self.special && !self.all_folds.is_empty() {
            fold::ancestors(&self.all_folds, line)
        } else {
            Vec::new()
        };
        self.solve_sticky_fixed_point(
            &self.closed,
            line,
            sidx,
            h,
            &anc,
            max_sticky,
            |h_eff, so| match align {
                Align::Top => so,
                Align::Center => h_eff / 2,
                Align::Bottom => h_eff - 1 - so,
            },
        )
    }

    /// Monotonic fixed-point solver for scrolled-off Sticky Headers.
    /// Starting from `st = 0`, decreasing `h_eff` monotonically increases `cand`
    /// and therefore `sticky_at(cand)`, converging in at most `max_sticky + 1` steps.
    #[allow(clippy::too_many_arguments)]
    fn solve_sticky_fixed_point(
        &self,
        closed: &[(usize, usize)],
        line: usize,
        sidx: usize,
        h: usize,
        anc: &[usize],
        max_sticky: usize,
        want_above: impl Fn(usize, usize) -> usize,
    ) -> usize {
        let mut st = 0usize;
        let mut cand = self.scroll;
        for _ in 0..=max_sticky {
            let h_eff = h.saturating_sub(st).max(1);
            let so = self.effective_scrolloff(h_eff);
            let target = want_above(h_eff, so);
            cand = self.walk_back_fit(closed, line, sidx, target);
            cand = skip_fold_forward(closed, cand)
                .min(self.max_scroll)
                .min(line);
            let next_st = anc.partition_point(|&a| a < cand).min(max_sticky);
            if next_st <= st {
                return cand;
            }
            st = next_st;
        }
        cand
    }

    /// Walks backward from `target_line` accumulating Display Rows while
    /// keeping `acc + rows <= want_above`, so a tall wrapped line above the
    /// cursor never pushes the cursor past the bottom edge.
    fn walk_back_fit(
        &self,
        closed: &[(usize, usize)],
        target_line: usize,
        sidx: usize,
        want_above: usize,
    ) -> usize {
        let mut cand = target_line;
        let mut acc = sidx;
        while cand > 0 && acc < want_above {
            let prev = prev_visible(closed, cand);
            if prev >= cand {
                break;
            }
            let rows = self.line_rows_with(closed, prev);
            if acc + rows > want_above {
                break;
            }
            acc += rows;
            cand = prev;
        }
        cand
    }

    fn drive_scroll(&self, delta: ScrollDelta, cursor_mode: ScrollCursor) -> ViewUpdate {
        let h = self.chrome.text.height as usize;
        if h == 0 {
            return ViewUpdate {
                scroll: self.scroll,
                hscroll: self.hscroll(),
                cursor: None,
                unfold_line: None,
            };
        }
        let main_h = h.saturating_sub(self.sticky_headers().len()).max(1);
        let rows_delta = match delta {
            ScrollDelta::Rows(n) => n,
            ScrollDelta::HalfPage(k) => k.saturating_mul((main_h / 2).max(1) as isize),
            ScrollDelta::Page(k) => k.saturating_mul(main_h as isize),
        };
        let next_scroll = if self.plain_1to1 {
            self.scroll
                .saturating_add_signed(rows_delta)
                .min(self.max_scroll)
        } else {
            self.scroll_display_by(&self.closed, self.scroll, rows_delta)
        };
        let cursor = match cursor_mode {
            ScrollCursor::Keep => None,
            ScrollCursor::IntoBand => self.cursor_into_band(next_scroll, self.cursor),
            ScrollCursor::Follow => {
                let stepped = self.step_pos_by(&self.closed, self.cursor, rows_delta, None);
                Some(
                    self.cursor_into_band(next_scroll, stepped)
                        .unwrap_or(stepped),
                )
            }
        };
        ViewUpdate {
            scroll: next_scroll,
            hscroll: self.hscroll(),
            cursor,
            unfold_line: None,
        }
    }

    /// Scrolls `from` by `delta` Display Rows, guaranteeing >= 1 visible Buffer line
    /// advance when `delta != 0` and not at Buffer ends (including tall wrapped lines).
    fn scroll_display_by(&self, closed: &[(usize, usize)], from: usize, delta: isize) -> usize {
        let mut s = skip_fold_forward(closed, from).min(self.max_scroll);
        if delta == 0 {
            return s;
        }
        if delta > 0 {
            let target = delta as usize;
            let mut acc = 0usize;
            while s < self.max_scroll {
                let rows = self.line_rows_with(closed, s);
                if acc > 0 && acc + rows > target {
                    break;
                }
                acc += rows;
                let next = next_visible(closed, s);
                if next > self.max_scroll {
                    s = self.max_scroll;
                    break;
                }
                s = next;
                if acc >= target {
                    break;
                }
            }
        } else {
            let target = delta.unsigned_abs();
            let mut acc = 0usize;
            while s > 0 {
                let prev = prev_visible(closed, s);
                if prev >= s {
                    break;
                }
                let rows = self.line_rows_with(closed, prev);
                if acc > 0 && acc + rows > target {
                    break;
                }
                acc += rows;
                s = prev;
                if acc >= target {
                    break;
                }
            }
        }
        skip_fold_forward(closed, s).min(self.max_scroll)
    }

    /// Pulls `pos` into the Display Row scrolloff band of `scroll` if it fell outside.
    fn cursor_into_band(&self, scroll: usize, pos: usize) -> Option<usize> {
        let h = self.chrome.text.height as usize;
        if h == 0 {
            return None;
        }
        let max_sticky = self.options.sticky_context.min(h.saturating_sub(1));
        let line = self.text.char_to_line(pos.min(self.text.len_chars()));
        let last = last_line(self.text);
        if self.plain_1to1 {
            let so = self.effective_scrolloff(h);
            let lo = if scroll == 0 {
                0
            } else {
                (scroll + so).min(last)
            };
            let hi = (scroll + h - 1 - so).min(last);
            let target = line.clamp(lo, hi.max(lo));
            if target == line {
                return None;
            }
            let cur_col = char_col(
                &self.line_text_owned(line),
                pos.saturating_sub(line_start(self.text, line)),
                self.options.tab_width,
            );
            return Some(self.col_to_char_in_line(target, cur_col));
        }
        let sticky_n = if max_sticky > 0 && !self.special && !self.all_folds.is_empty() {
            fold::ancestors(&self.all_folds, line)
                .partition_point(|&a| a < scroll)
                .min(max_sticky)
        } else {
            0
        };
        let h_eff = h.saturating_sub(sticky_n).max(1);
        let so = self.effective_scrolloff(h_eff);
        let lo_row = if scroll == 0 { 0 } else { so };
        let hi_row = (h_eff - 1 - so).max(lo_row);
        let sidx = self.cursor_seg_index(line, pos);
        let rel_row = if line < scroll {
            None
        } else {
            let d = self.rows_between_capped(&self.closed, scroll, line, hi_row + 1) + sidx;
            Some(d)
        };
        let want_row = match rel_row {
            None => lo_row,
            Some(r) if r < lo_row => lo_row,
            Some(r) if r > hi_row => hi_row,
            Some(_) => return None,
        };
        let rows = self.rows_from(
            &self.closed,
            scroll,
            want_row + 1,
            self.shown_lines,
            self.shown_lines,
        );
        let row = rows.get(want_row).or_else(|| rows.last()).copied()?;
        let goal_col = self.paint_col_of(line, pos);
        Some(self.pos_on_row(row, goal_col))
    }

    fn drive_goto_window(&self, align: Align) -> Option<usize> {
        let rows = self.display_rows();
        if rows.is_empty() {
            return None;
        }
        let last = last_line(self.text);
        let h_eff = (self.chrome.text.height as usize)
            .saturating_sub(self.sticky_headers().len())
            .max(1);
        let so = self.effective_scrolloff(h_eff);
        let max_idx = rows.len() - 1;
        let idx = match align {
            Align::Top => so.min(max_idx),
            Align::Center => max_idx / 2,
            Align::Bottom => max_idx.saturating_sub(so),
        };
        let target_line = rows[idx].line().min(last);
        Some(first_non_ws(self.text, target_line))
    }

    fn step_pos_by(
        &self,
        closed: &[(usize, usize)],
        pos: usize,
        delta: isize,
        goal_col: Option<usize>,
    ) -> usize {
        if delta == 0 {
            return pos;
        }
        let down = delta > 0;
        let steps = delta.unsigned_abs();
        let len = self.text.len_chars();
        let last = last_line(self.text);
        let mut cur = pos.min(len);
        let cur_line = self.text.char_to_line(cur).min(last);
        let col = goal_col.unwrap_or_else(|| self.paint_col_of(cur_line, cur));
        if !self.wrap_active {
            let mut line = cur_line;
            for _ in 0..steps {
                let next = if down {
                    let n = next_visible(closed, line);
                    if n > last { break } else { n }
                } else {
                    if line == 0 {
                        break;
                    }
                    prev_visible(closed, line)
                };
                if next == line {
                    break;
                }
                line = next;
            }
            return self.col_to_char_in_line(line, col);
        }
        for _ in 0..steps {
            let next = self.step_display_one(closed, cur, down, col);
            if next == cur {
                break;
            }
            cur = next;
        }
        cur
    }

    /// One Display Row step when wrapping is active. Uses `saturating_sub`
    /// when converting `paint_col` back into a segment column so `breakindent`
    /// can never underflow.
    fn step_display_one(
        &self,
        closed: &[(usize, usize)],
        pos: usize,
        down: bool,
        paint_col: usize,
    ) -> usize {
        let len = self.text.len_chars();
        let pos = pos.min(len);
        let last = last_line(self.text);
        let line = self.text.char_to_line(pos).min(last);
        let ls = line_start(self.text, line);
        let rel = pos - ls;
        if let Some((s, e)) = containing_disjoint(closed, line) {
            return if down {
                line_start(self.text, (e + 1).min(last))
            } else {
                self.col_to_char_in_line(s, paint_col)
            };
        }
        let line_text = self.line_text_owned(line);
        let on_fold = starting_at_disjoint(closed, line);
        let (segs, si) = if on_fold.is_some() {
            (vec![Seg::WHOLE_LINE], 0)
        } else {
            let segs = line_segments(
                &line_text,
                self.chrome.text.width as usize,
                self.options.tab_width,
                true,
                self.options.linebreak,
            );
            let si = segs
                .iter()
                .position(|s| rel < s.char_end)
                .unwrap_or(segs.len() - 1);
            (segs, si)
        };
        let (tline, tsegs, tsi) = if down {
            if si + 1 < segs.len() {
                (line, segs, si + 1)
            } else {
                let next = match on_fold {
                    Some((_, e)) => e + 1,
                    None => line + 1,
                };
                if next > last {
                    return pos;
                }
                let next = skip_fold_forward(closed, next);
                if next > last {
                    return pos;
                }
                if starting_at_disjoint(closed, next).is_some() {
                    (next, vec![Seg::WHOLE_LINE], 0)
                } else {
                    let t = self.line_text_owned(next);
                    (
                        next,
                        line_segments(
                            &t,
                            self.chrome.text.width as usize,
                            self.options.tab_width,
                            true,
                            self.options.linebreak,
                        ),
                        0,
                    )
                }
            }
        } else if si > 0 {
            (line, segs, si - 1)
        } else if line > 0 {
            let prev = prev_visible(closed, line);
            if starting_at_disjoint(closed, prev).is_some() {
                (prev, vec![Seg::WHOLE_LINE], 0)
            } else {
                let t = self.line_text_owned(prev);
                let ts = line_segments(
                    &t,
                    self.chrome.text.width as usize,
                    self.options.tab_width,
                    true,
                    self.options.linebreak,
                );
                let top = ts.len() - 1;
                (prev, ts, top)
            }
        } else {
            return pos;
        };
        let tseg = tsegs[tsi];
        let tls = line_start(self.text, tline);
        let ttext = self.line_text_owned(tline);
        let indent = if (on_fold.is_some() && tline == line)
            || starting_at_disjoint(closed, tline).is_some()
        {
            0
        } else {
            self.seg_indent(tline, &ttext, tseg.char_start)
        };
        let want = tseg.col + paint_col.saturating_sub(indent);
        let glyphs = layout_line(&ttext, self.options.tab_width);
        let tlen = ttext.chars().count();
        let target_rel = glyphs
            .iter()
            .filter(|g| g.char_start >= tseg.char_start && g.char_start < tseg.char_end)
            .find(|g| g.col + g.width > want)
            .map_or(tseg.char_end.min(tlen), |g| g.char_start);
        crlf_offset(self.text, tls + target_rel)
    }

    fn rows_from(
        &self,
        closed: &[(usize, usize)],
        from: usize,
        max: usize,
        stop: usize,
        shown: usize,
    ) -> Vec<Row> {
        let mut out = Vec::new();
        let mut line = from;
        let stop = stop.min(shown);
        let mut fi = closed.partition_point(|&(_, e)| e < line);
        while line < stop {
            if max > 0 && out.len() >= max {
                break;
            }
            while fi < closed.len() && closed[fi].1 < line {
                fi += 1;
            }
            if let Some(&(start, end)) = closed.get(fi) {
                if start == line {
                    fi += 1;
                    out.push(Row::Fold { start, end });
                    self.push_virt(&mut out, start, max);
                    line = end + 1;
                    continue;
                }
                if start < line && line <= end {
                    line = end + 1;
                    continue;
                }
            }
            if !self.wrap_active {
                out.push(Row::Text {
                    line,
                    seg: Seg::WHOLE_LINE,
                });
                self.push_virt(&mut out, line, max);
            } else {
                let text_line = self.line_text_owned(line);
                let segs = line_segments(
                    &text_line,
                    self.chrome.text.width as usize,
                    self.options.tab_width,
                    true,
                    self.options.linebreak,
                );
                let last_seg = segs.len() - 1;
                for (i, seg) in segs.into_iter().enumerate() {
                    if max > 0 && out.len() >= max {
                        break;
                    }
                    out.push(Row::Text { line, seg });
                    if i == last_seg {
                        self.push_virt(&mut out, line, max);
                    }
                }
            }
            line += 1;
        }
        out
    }

    fn push_virt(&self, out: &mut Vec<Row>, line: usize, max: usize) {
        let count = self.virt_lines.count_for(self.text, line);
        for k in 0..count {
            if max > 0 && out.len() >= max {
                break;
            }
            out.push(Row::Virt { line, k });
        }
    }

    /// Bounded Display Row distance between `from` and `to`: stops as soon as
    /// `acc >= cap` so long jumps on 200k-line wrapped files stay `O(visible height)`.
    fn rows_between_capped(
        &self,
        closed: &[(usize, usize)],
        from: usize,
        to: usize,
        cap: usize,
    ) -> usize {
        if to <= from {
            return 0;
        }
        let mut line = from;
        let mut acc = 0usize;
        let stop = to.min(self.shown_lines);
        let mut fi = closed.partition_point(|&(_, e)| e < line);
        while line < stop && acc < cap {
            while fi < closed.len() && closed[fi].1 < line {
                fi += 1;
            }
            if let Some(&(start, end)) = closed.get(fi) {
                if start == line {
                    fi += 1;
                    acc += 1 + self.virt_lines.count_for(self.text, start);
                    line = end + 1;
                    continue;
                }
                if start < line && line <= end {
                    line = end + 1;
                    continue;
                }
            }
            acc += self.line_rows_plain(line);
            line += 1;
        }
        acc
    }

    fn line_rows_with(&self, closed: &[(usize, usize)], line: usize) -> usize {
        if line >= self.shown_lines {
            return 0;
        }
        if containing_disjoint(closed, line).is_some() {
            return 0;
        }
        if starting_at_disjoint(closed, line).is_some() {
            return 1 + self.virt_lines.count_for(self.text, line);
        }
        self.line_rows_plain(line)
    }

    fn line_rows_plain(&self, line: usize) -> usize {
        let virt = self.virt_lines.count_for(self.text, line);
        if !self.wrap_active {
            1 + virt
        } else {
            let text_line = self.line_text_owned(line);
            line_segments(
                &text_line,
                self.chrome.text.width as usize,
                self.options.tab_width,
                true,
                self.options.linebreak,
            )
            .len()
                + virt
        }
    }

    fn cursor_seg_index(&self, line: usize, pos: usize) -> usize {
        if !self.wrap_active {
            return 0;
        }
        let ls = line_start(self.text, line.min(self.text.len_lines().saturating_sub(1)));
        let rel = pos.saturating_sub(ls);
        let segs = line_segments(
            &self.line_text_owned(line),
            self.chrome.text.width as usize,
            self.options.tab_width,
            true,
            self.options.linebreak,
        );
        segs.iter()
            .position(|s| rel < s.char_end)
            .unwrap_or(segs.len() - 1)
    }

    fn paint_col_of(&self, line: usize, pos: usize) -> usize {
        let ls = line_start(self.text, line);
        let rel = pos.saturating_sub(ls);
        let text_line = self.line_text_owned(line);
        let cur_col = char_col(&text_line, rel, self.options.tab_width);
        if !self.wrap_active {
            return self.row_indent_for(line) + cur_col;
        }
        let segs = line_segments(
            &text_line,
            self.chrome.text.width as usize,
            self.options.tab_width,
            true,
            self.options.linebreak,
        );
        let si = segs
            .iter()
            .position(|s| rel < s.char_end)
            .unwrap_or(segs.len() - 1);
        let seg = segs[si];
        let indent = self.seg_indent(line, &text_line, seg.char_start);
        indent + cur_col.saturating_sub(seg.col)
    }

    fn pos_on_row(&self, row: Row, goal_col: usize) -> usize {
        match row {
            Row::Text { line, seg } => {
                let ls = line_start(self.text, line);
                let text_line = self.line_text_owned(line);
                let indent = self.seg_indent(line, &text_line, seg.char_start);
                let want = seg.col + goal_col.saturating_sub(indent);
                let glyphs = layout_line(&text_line, self.options.tab_width);
                let tlen = text_line.chars().count();
                let rel = glyphs
                    .iter()
                    .filter(|g| g.char_start >= seg.char_start && g.char_start < seg.char_end)
                    .find(|g| g.col + g.width > want)
                    .map_or(seg.char_end.min(tlen), |g| g.char_start);
                crlf_offset(self.text, ls + rel)
            }
            Row::Fold { start, .. } => self.col_to_char_in_line(start, goal_col),
            Row::Virt { line, .. } => self.col_to_char_in_line(line, goal_col),
        }
    }

    fn col_to_char_in_seg(&self, line: usize, seg: Seg, rel_x: usize) -> usize {
        let ls = line_start(self.text, line);
        let text_line = self.line_text_owned(line);
        let indent = self.seg_indent(line, &text_line, seg.char_start);
        let col = (self.hscroll() + rel_x).saturating_sub(indent);
        let want = seg.col + col;
        let tlen = text_line.chars().count();
        let seg_end = seg.char_end.min(tlen);
        let glyphs = layout_line(&text_line, self.options.tab_width);
        let rel = glyphs
            .into_iter()
            .filter(|g| g.char_start >= seg.char_start && g.char_start < seg_end)
            .find(|g| g.col + g.width > want)
            .map_or(seg_end, |g| g.char_start);
        crlf_offset(self.text, ls + rel)
    }

    fn col_to_char_in_line(&self, line: usize, col: usize) -> usize {
        let line = line.min(last_line(self.text));
        let ls = line_start(self.text, line);
        let end = line_end(self.text, line);
        let text_line: String = self.text.slice(ls..end).chars().collect();
        let col = col.saturating_sub(self.row_indent_for(line));
        let pos = layout_line(&text_line, self.options.tab_width)
            .into_iter()
            .find(|g| g.col + g.width > col)
            .map_or(end, |g| ls + g.char_start);
        crlf_offset(self.text, pos)
    }
}

/// Window-level mouse hit-test in reverse draw order: floating panels capture
/// every cell inside `f.outer` so clicks on float borders, titles, input bars,
/// or internal separators never leak through to tiled Panes underneath.
pub fn hit_test_layout(layout: &Layout, area: Rect, focus: PaneId, x: u16, y: u16) -> WindowHit {
    let frames = layout.frames(area);
    for f in frames.iter().rev() {
        if !layout.panel(f.panel).is_some_and(|p| p.is_float()) {
            continue;
        }
        if !rect_contains(f.outer, x, y) {
            continue;
        }
        let prects = layout.panel_rects(f);
        for &(p, r) in prects.iter().rev() {
            if rect_contains(r, x, y) {
                return WindowHit::Pane { pane: p, rect: r };
            }
        }
        let focus_pane = prects
            .iter()
            .find(|(p, _)| *p == focus)
            .map(|(p, _)| *p)
            .or_else(|| {
                layout
                    .panel(f.panel)
                    .and_then(|panel| panel.input)
                    .filter(|inp| prects.iter().any(|(p, _)| p == inp))
            })
            .or_else(|| prects.first().map(|(p, _)| *p));
        return WindowHit::FloatChrome {
            panel: f.panel,
            focus_pane,
        };
    }
    let rects = layout.rects(area);
    for &(p, r) in rects.iter().rev() {
        if layout
            .panel_of(p)
            .and_then(|id| layout.panel(id))
            .is_some_and(|panel| panel.is_float())
        {
            continue;
        }
        if rect_contains(r, x, y) {
            return WindowHit::Pane { pane: p, rect: r };
        }
    }
    WindowHit::None
}

/// The leading-whitespace width of `line` (columns), for `breakindent` and indent guides.
pub fn line_indent(line: &str, tab_width: usize) -> usize {
    let tab_width = tab_width.max(1);
    let mut col = 0usize;
    for c in line.chars() {
        match c {
            ' ' => col += 1,
            '\t' => col += tab_width - col % tab_width,
            _ => break,
        }
    }
    col
}

/// Splits `line` (no line ending) into wrapped segments for a text area `width`
/// columns wide. With `linebreak`, a segment ends after the last whitespace
/// that fits; a glyph wider than `width` sits alone on its row.
fn line_segments(
    line: &str,
    width: usize,
    tab_width: usize,
    wrap: bool,
    linebreak: bool,
) -> Vec<Seg> {
    if !wrap || width == 0 {
        return vec![Seg {
            char_start: 0,
            char_end: line.chars().count(),
            col: 0,
        }];
    }
    let glyphs = layout_line(line, tab_width);
    let total = glyphs.last().map_or(0, |g| g.col + g.width);
    if total <= width {
        return vec![Seg {
            char_start: 0,
            char_end: line.chars().count(),
            col: 0,
        }];
    }
    let mut segs = Vec::new();
    let mut start = 0usize;
    let mut seg_col = 0usize;
    while start < glyphs.len() {
        let mut end = start;
        while end < glyphs.len() && glyphs[end].col + glyphs[end].width - seg_col <= width {
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        let mut cut = end;
        if linebreak && end < glyphs.len() {
            let mut ws = None;
            for (i, g) in glyphs[start..end].iter().enumerate() {
                if g.symbol.starts_with(' ') && g.char_end - g.char_start == 1 {
                    ws = Some(start + i + 1);
                }
            }
            if let Some(w) = ws.filter(|&w| w > start) {
                cut = w;
            }
        }
        segs.push(Seg {
            char_start: glyphs[start].char_start,
            char_end: if cut < glyphs.len() {
                glyphs[cut].char_start
            } else {
                line.chars().count()
            },
            col: seg_col,
        });
        seg_col = glyphs[cut.saturating_sub(1)].col + glyphs[cut.saturating_sub(1)].width;
        if cut >= glyphs.len() {
            break;
        }
        start = cut;
    }
    if segs.is_empty() {
        segs.push(Seg {
            char_start: 0,
            char_end: line.chars().count(),
            col: 0,
        });
    }
    segs
}

fn rect_contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height
}

fn crlf_offset(text: &Rope, pos: usize) -> usize {
    let len = text.len_chars();
    let sel = crlf_safe(
        text,
        crate::core::selection::Selection::single(crate::core::selection::Range::point(
            pos.min(len),
            len,
        )),
    );
    sel.primary().cursor()
}

fn is_disjoint(closed: &[(usize, usize)]) -> bool {
    let Some(&(s0, e0)) = closed.first() else {
        return true;
    };
    if s0 >= e0 {
        return false;
    }
    closed
        .windows(2)
        .all(|w| w[1].0 < w[1].1 && w[0].1 < w[1].0)
}

fn normalize_outermost(raw: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut sorted: Vec<(usize, usize)> = raw.iter().copied().filter(|&(s, e)| s < e).collect();
    sorted.sort_by_key(|&(s, e)| (s, Reverse(e)));
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (s, e) in sorted {
        if let Some(last) = out.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            out.push((s, e));
        }
    }
    out
}

fn containing_disjoint(closed: &[(usize, usize)], line: usize) -> Option<(usize, usize)> {
    let idx = closed.partition_point(|&(s, _)| s < line);
    (idx > 0 && line <= closed[idx - 1].1).then(|| closed[idx - 1])
}

fn starting_at_disjoint(closed: &[(usize, usize)], line: usize) -> Option<(usize, usize)> {
    let idx = closed.partition_point(|&(s, _)| s < line);
    closed.get(idx).copied().filter(|&(s, _)| s == line)
}

fn skip_fold_forward(closed: &[(usize, usize)], line: usize) -> usize {
    match containing_disjoint(closed, line) {
        Some((_, e)) => e + 1,
        None => line,
    }
}

fn next_visible(closed: &[(usize, usize)], line: usize) -> usize {
    let next = match starting_at_disjoint(closed, line) {
        Some((_, e)) => e + 1,
        None => line + 1,
    };
    skip_fold_forward(closed, next)
}

fn prev_visible(closed: &[(usize, usize)], line: usize) -> usize {
    let prev = line.saturating_sub(1);
    match containing_disjoint(closed, prev) {
        Some((s, _)) => s,
        None => prev,
    }
}

impl Session {
    fn pane_chrome_inputs<'a>(
        &'a self,
        w: WindowId,
        pane: PaneId,
        opts: &crate::core::options::Options,
    ) -> Option<ChromeInputs<'a>> {
        let p = self.pane(pane)?;
        let buffer = self.buffer(p.buffer)?;
        let mode = self.window(w).map_or(Mode::Normal, |win| win.mode);
        let kind = if buffer.explorer.is_some() {
            PaneKind::Explorer {
                filter_box: self.explorer_box(w, pane),
            }
        } else if buffer.multi.is_some() {
            PaneKind::Multi {
                gutter: self.multi_gutter(buffer.id),
            }
        } else if buffer.items.is_some() {
            PaneKind::Item
        } else if let Some(t) = buffer.term.as_ref() {
            let alt_screen = t.in_alt_screen();
            let insert_mode = mode == Mode::Insert;
            let live_or_alt = alt_screen || (insert_mode && !t.local_insert && !t.draft_dirty);
            PaneKind::Terminal {
                alt_screen,
                live_or_alt,
                alt_insert: alt_screen && insert_mode,
                insert_mode,
                indent: Some(t),
            }
        } else {
            let has_signs = !buffer.diagnostics().is_empty()
                || buffer.extmarks.has_sign()
                || !self.buffer_marks(buffer.id).is_empty();
            // Only `auto` asks, so `yes`/`no` never derive folds here.
            let has_folds = opts.foldenable
                && opts.signcolumn == SignColumn::Auto
                && !self.all_fold_ranges(buffer.id, opts).ranges.is_empty();
            let bigfile = buffer.text.len_bytes() > opts.bigfile_threshold;
            PaneKind::Normal {
                has_signs,
                has_right_signs: buffer.extmarks.has_right_sign(),
                foldenable: opts.foldenable,
                has_folds,
                bigfile,
            }
        };
        let has_statusline = self.pane_has_statusline(w, pane);
        let has_winbar = self.pane_has_winbar(w, pane);
        Some(ChromeInputs {
            kind,
            line_count: buffer.text.len_lines(),
            has_statusline,
            has_winbar,
            signcolumn: opts.signcolumn,
            number: opts.number,
            relativenumber: opts.relativenumber,
            scrollbar: opts.scrollbar,
        })
    }

    pub(crate) fn pane_chrome_in(
        &self,
        w: WindowId,
        pane: PaneId,
        pane_rect: Rect,
    ) -> Option<Chrome> {
        let p = self.pane(pane)?;
        let opts = self.buffer_options(w, p.buffer);
        let inputs = self.pane_chrome_inputs(w, pane, &opts)?;
        Some(Chrome::compute(pane_rect, &inputs))
    }

    pub(crate) fn pane_chrome_of(&self, w: WindowId, pane: PaneId) -> Option<Chrome> {
        let win = self.window(w)?;
        let (_, r) = win
            .layout
            .rects(self.window_area(w))
            .into_iter()
            .find(|(p, _)| *p == pane)?;
        self.pane_chrome_in(w, pane, r)
    }

    pub(crate) fn viewport_in(
        &self,
        w: WindowId,
        pane: PaneId,
        pane_rect: Rect,
    ) -> Option<Viewport<'_>> {
        let win = self.window(w)?;
        let p = self.pane(pane)?;
        let buffer = self.buffer(p.buffer)?;
        let opts = self.buffer_options(w, p.buffer);
        let chrome_inputs = self.pane_chrome_inputs(w, pane, &opts)?;
        let special = !matches!(chrome_inputs.kind, PaneKind::Normal { .. });
        let cursor = match win.mode {
            Mode::Insert => p.selection.primary().head,
            _ => p.selection.primary().cursor(),
        };
        let closed_folds: Cow<'_, [(usize, usize)]> = if special || !opts.foldenable {
            Cow::Borrowed(&[])
        } else if p.fold_init_for == Some(p.buffer) {
            Cow::Borrowed(&p.folded)
        } else {
            Cow::Owned(self.effective_closed_folds(pane, &opts))
        };
        let all_folds = if !special && opts.sticky_context > 0 {
            FoldSlice::Shared(self.all_fold_ranges(buffer.id, &opts))
        } else {
            FoldSlice::default()
        };
        let virt_lines = if !special && buffer.extmarks.has_virt_lines() {
            VirtLines::Extmarks(&buffer.extmarks)
        } else {
            VirtLines::None
        };
        let scrollable_region = win.layout.panel_of(pane).is_none();
        Some(Viewport::new(
            &buffer.text,
            ViewportSpec {
                outer: pane_rect,
                chrome: chrome_inputs,
                scroll: p.scroll,
                hscroll: p.hscroll,
                cursor,
                options: ViewOptions {
                    tab_width: opts.tab_width,
                    wrap: opts.wrap,
                    linebreak: opts.linebreak,
                    breakindent: opts.breakindent,
                    scrolloff: opts.scrolloff,
                    sidescrolloff: opts.sidescrolloff,
                    sticky_context: opts.sticky_context,
                },
                closed_folds,
                all_folds,
                virt_lines,
                scrollable_region,
            },
        ))
    }

    pub(crate) fn viewport(&self, w: WindowId, pane: PaneId) -> Option<Viewport<'_>> {
        let win = self.window(w)?;
        let (_, r) = win
            .layout
            .rects(self.window_area(w))
            .into_iter()
            .find(|(p, _)| *p == pane)?;
        self.viewport_in(w, pane, r)
    }

    pub(crate) fn focused_viewport(&self, w: WindowId) -> Option<Viewport<'_>> {
        let focus = self.window(w)?.focus;
        self.viewport(w, focus)
    }

    pub(crate) fn hit_test_window(&self, w: WindowId, x: u16, y: u16) -> WindowHit {
        let Some(win) = self.window(w) else {
            return WindowHit::None;
        };
        hit_test_layout(&win.layout, self.window_area(w), win.focus, x, y)
    }

    /// Width of the sign column on the left of `pane` (2 cells when shown,
    /// 0 for explorer, multibuffer, item and terminal panes).
    #[cfg(test)]
    pub(crate) fn pane_sign_width(&self, w: WindowId, pane: PaneId) -> u16 {
        let Some(p) = self.pane(pane) else {
            return 0;
        };
        let opts = self.buffer_options(w, p.buffer);
        let Some(inputs) = self.pane_chrome_inputs(w, pane, &opts) else {
            return 0;
        };
        let outer = self
            .window(w)
            .and_then(|win| {
                win.layout
                    .rects(self.window_area(w))
                    .into_iter()
                    .find(|(id, _)| *id == pane)
                    .map(|(_, r)| r)
            })
            .unwrap_or(Rect {
                x: 0,
                y: 0,
                width: u16::MAX / 2,
                height: 24,
            });
        Chrome::compute(outer, &inputs).sign_width
    }

    /// The cells `pane` draws around its text: (left, top).
    pub fn pane_chrome(&self, w: WindowId, pane: PaneId) -> (u16, u16) {
        let Some(p) = self.pane(pane) else {
            return (0, 0);
        };
        let opts = self.buffer_options(w, p.buffer);
        let Some(inputs) = self.pane_chrome_inputs(w, pane, &opts) else {
            return (0, 0);
        };
        let outer = self
            .window(w)
            .and_then(|win| {
                win.layout
                    .rects(self.window_area(w))
                    .into_iter()
                    .find(|(id, _)| *id == pane)
                    .map(|(_, r)| r)
            })
            .unwrap_or(Rect {
                x: 0,
                y: 0,
                width: u16::MAX / 2,
                height: 24,
            });
        let c = Chrome::compute(outer, &inputs);
        (c.gutter_width, c.filter_box.map_or(0, |r| r.height))
    }

    /// Whether `pane` draws its own statusline on its last row: a tiled
    /// Pane with `pane_statusline`.
    pub fn pane_has_statusline(&self, w: WindowId, pane: PaneId) -> bool {
        self.window(w).is_some_and(|win| {
            win.options.statusline
                && win.options.pane_statusline
                && win.layout.panel_of(pane).is_none()
        })
    }

    /// `pane`'s `rect` without its own statusline and breadcrumbs rows.
    pub fn pane_body(&self, w: WindowId, pane: PaneId, rect: Rect) -> Rect {
        self.pane_chrome_in(w, pane, rect).map_or(rect, |c| c.body)
    }

    /// Where `pane`'s text is drawn in window `w`: its rect without Chrome.
    pub fn text_rect(&self, w: WindowId, pane: PaneId) -> Option<Rect> {
        self.pane_chrome_of(w, pane).map(|c| c.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::layout::{Dim, PanelSpec, Place, Tree};

    fn plain_vp(
        text: &Rope,
        w: u16,
        h: u16,
        scroll: usize,
        hscroll: usize,
        cursor: usize,
    ) -> Viewport<'_> {
        Viewport::new(
            text,
            ViewportSpec {
                scroll,
                hscroll,
                cursor,
                ..ViewportSpec::plain(Rect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                })
            },
        )
    }

    #[test]
    fn nowrap_is_one_segment_and_wraps_at_width() {
        let r = Rope::from_str("abcdefgh\n");
        let vp_off = plain_vp(&r, 3, 5, 0, 0, 0);
        assert_eq!(vp_off.display_rows().len(), 1);
        assert_eq!(
            vp_off.display_rows()[0],
            Row::Text {
                line: 0,
                seg: Seg::WHOLE_LINE
            }
        );
        let vp_on = Viewport::new(
            &r,
            ViewportSpec {
                options: ViewOptions {
                    wrap: true,
                    ..Default::default()
                },
                ..ViewportSpec::plain(Rect {
                    x: 0,
                    y: 0,
                    width: 3,
                    height: 5,
                })
            },
        );
        assert_eq!(vp_on.display_rows().len(), 3);
        let got = line_segments("aa bb cc", 4, 4, true, true);
        assert_eq!(
            got.iter()
                .map(|s| (s.char_start, s.char_end))
                .collect::<Vec<_>>(),
            vec![(0, 3), (3, 6), (6, 8)]
        );
        // Tab occupies cols 1..4; fills its segment alone.
        let tab = line_segments("a\tb", 3, 4, true, false);
        assert_eq!(
            tab.iter()
                .map(|s| (s.char_start, s.char_end, s.col))
                .collect::<Vec<_>>(),
            vec![(0, 1, 0), (1, 2, 1), (2, 3, 4)]
        );
    }

    /// `signs | number | git | fold` widths under `signcolumn`: `auto`
    /// opens each column on its own content (the fold column with the git
    /// one too), `yes` reserves all three, `no` none; a narrow pane gives
    /// out from the left.
    #[test]
    fn chrome_gutter_columns_follow_signcolumn() {
        let widths = |signcolumn, number, (signs, right, foldenable, folds), width| {
            let c = Chrome::compute(
                Rect {
                    x: 0,
                    y: 0,
                    width,
                    height: 5,
                },
                &ChromeInputs {
                    kind: PaneKind::Normal {
                        has_signs: signs,
                        has_right_signs: right,
                        foldenable,
                        has_folds: folds,
                        bigfile: false,
                    },
                    line_count: 100,
                    has_statusline: false,
                    has_winbar: false,
                    signcolumn,
                    number,
                    relativenumber: false,
                    scrollbar: false,
                },
            );
            assert_eq!(c.text.x, c.gutter_width);
            (c.sign_width, c.number_width, c.git_width, c.fold_width)
        };
        use SignColumn::{Auto, No, Yes};
        let none = (false, false, true, false);
        assert_eq!(widths(Auto, true, none, 40), (0, 4, 0, 0));
        assert_eq!(widths(Auto, false, none, 40), (0, 0, 0, 0));
        // (signs, right signs, foldenable, has folds)
        for (content, want) in [
            ((false, true, true, false), (0, 4, 1, 2)),
            ((false, true, false, false), (0, 4, 1, 2)),
            ((true, false, true, false), (2, 4, 0, 0)),
            ((false, false, true, true), (0, 4, 0, 2)),
            ((false, false, false, true), (0, 4, 0, 0)),
        ] {
            assert_eq!(widths(Auto, true, content, 40), want, "{content:?}");
        }
        assert_eq!(widths(Yes, true, none, 40), (2, 4, 1, 2));
        assert_eq!(widths(Yes, false, none, 40), (2, 0, 1, 2));
        assert_eq!(widths(No, true, (true, true, true, true), 40), (0, 4, 0, 0));
        assert_eq!(widths(Yes, true, none, 5), (2, 3, 0, 0));
    }

    #[test]
    fn chrome_carves_statusline_winbar_filter_gutter_and_scrollbar() {
        let outer = Rect {
            x: 2,
            y: 1,
            width: 40,
            height: 12,
        };
        let c = Chrome::compute(
            outer,
            &ChromeInputs {
                kind: PaneKind::Normal {
                    has_signs: true,
                    has_right_signs: false,
                    foldenable: true,
                    has_folds: false,
                    bigfile: false,
                },
                line_count: 100,
                has_statusline: true,
                has_winbar: true,
                signcolumn: SignColumn::Auto,
                number: true,
                relativenumber: false,
                scrollbar: true,
            },
        );
        assert_eq!(c.statusline.unwrap().y, 12);
        assert_eq!(c.winbar.unwrap().y, 1);
        assert_eq!(c.body.y, 2);
        assert_eq!(c.body.height, 10);
        assert_eq!(c.sign_width, 2);
        assert_eq!(c.number_width, 4); // "100" + space
        assert_eq!(c.text.x, 8);
        assert_eq!(c.text.width, 34);
        assert!(c.has_scrollbar);

        let ex = Chrome::compute(
            outer,
            &ChromeInputs {
                kind: PaneKind::Explorer { filter_box: true },
                line_count: 20,
                has_statusline: false,
                has_winbar: false,
                signcolumn: SignColumn::Yes,
                number: true,
                relativenumber: false,
                scrollbar: true,
            },
        );
        assert_eq!(ex.sign_width, 0);
        assert_eq!(ex.gutter_width, EXPLORER_GUTTER);
        assert_eq!(ex.filter_box.unwrap().height, BOX_ROWS);
        assert_eq!(
            ex.filter_input.unwrap(),
            Rect {
                x: 3,
                y: 2,
                width: 38,
                height: 1
            }
        );
        assert!(!ex.has_scrollbar);

        // Height 2 gives statusline precedence over winbar.
        let tiny = Chrome::compute(
            Rect {
                x: 0,
                y: 0,
                width: 10,
                height: 2,
            },
            &ChromeInputs {
                kind: PaneKind::Normal {
                    has_signs: false,
                    has_right_signs: false,
                    foldenable: true,
                    has_folds: false,
                    bigfile: false,
                },
                line_count: 1,
                has_statusline: true,
                has_winbar: true,
                signcolumn: SignColumn::No,
                number: false,
                relativenumber: false,
                scrollbar: false,
            },
        );
        assert!(tiny.statusline.is_some());
        assert!(tiny.winbar.is_none());
    }

    #[test]
    fn sticky_folds_virt_hit_scroll_and_clip_invariants() {
        let text = Rope::from_str(
            "fn outer() {\n    let long_wrapped_line_0123456789;\n    // fold start\n    a\n    b\n    c\n    after\n}\n",
        );
        let folds = [(0, 7), (2, 5)];
        let closed = [(2, 5)];
        let virt = [(6, 2)];
        let make = |scroll, hscroll, wrap| {
            Viewport::new(
                &text,
                ViewportSpec {
                    outer: Rect {
                        x: 0,
                        y: 0,
                        width: 16,
                        height: 8,
                    },
                    chrome: ChromeInputs {
                        kind: PaneKind::Normal {
                            has_signs: false,
                            has_right_signs: false,
                            foldenable: true,
                            has_folds: false,
                            bigfile: false,
                        },
                        line_count: text.len_lines(),
                        has_statusline: false,
                        has_winbar: false,
                        signcolumn: SignColumn::No,
                        number: true,
                        relativenumber: false,
                        scrollbar: true,
                    },
                    scroll,
                    hscroll,
                    cursor: text.line_to_char(6),
                    options: ViewOptions {
                        tab_width: 4,
                        wrap,
                        linebreak: false,
                        breakindent: true,
                        scrolloff: 1,
                        sidescrolloff: 0,
                        sticky_context: 2,
                    },
                    closed_folds: Cow::Borrowed(&closed),
                    all_folds: FoldSlice::Borrowed(&folds),
                    virt_lines: VirtLines::Slice(&virt),
                    scrollable_region: true,
                },
            )
        };

        // Only scrolled-off ancestors (< scroll) pin; ScrollRegion starts below Sticky Headers.
        let vp = make(1, 0, true);
        assert_eq!(vp.sticky_headers(), &[0]);
        let sr = vp.scroll_region().unwrap();
        assert_eq!(sr.rect.y, vp.chrome().text.y + 1);
        assert_eq!(sr.text_rect.width, vp.chrome().text.width - 1);

        // Hit-testing: sticky jumps to 0; fold lands on start 2; virt snaps to anchor 6; gutter -> Chrome.
        let tx = vp.chrome().text.x;
        assert_eq!(
            vp.hit(tx, 0, false),
            PaneHit::StickyHeader { line: 0, pos: 0 }
        );
        let fold_y = vp
            .display_rows()
            .iter()
            .position(|r| matches!(r, Row::Fold { start: 2, .. }))
            .unwrap();
        assert_eq!(
            vp.hit(tx, vp.chrome().text.y + 1 + fold_y as u16, false),
            PaneHit::Fold {
                start: 2,
                end: 5,
                pos: text.line_to_char(2),
            }
        );
        let virt_y = vp
            .display_rows()
            .iter()
            .position(|r| matches!(r, Row::Virt { line: 6, .. }))
            .unwrap();
        assert_eq!(
            vp.hit(tx, vp.chrome().text.y + 1 + virt_y as u16, false),
            PaneHit::Virt {
                line: 6,
                k: 0,
                pos: text.line_to_char(6),
            }
        );
        assert_eq!(vp.hit(0, 0, false), PaneHit::Chrome(ChromePart::Gutter));

        // Tall wrapped line advances >= 1 visible Buffer line on Scroll(Rows(1)).
        let scrolled = vp.drive(ViewIntent::Scroll {
            delta: ScrollDelta::Rows(1),
            cursor: ScrollCursor::Keep,
        });
        assert!(scrolled.scroll >= 2);

        // `wrap == false` preserves `hscroll` alongside folds, Sticky Headers, and virtual lines.
        let nowrap = make(1, 5, false);
        assert_eq!(nowrap.hscroll(), 5);
        let nowrap_at_col6 = Viewport::new(
            &text,
            ViewportSpec {
                outer: Rect {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 8,
                },
                chrome: ChromeInputs {
                    kind: PaneKind::Normal {
                        has_signs: false,
                        has_right_signs: false,
                        foldenable: true,
                        has_folds: false,
                        bigfile: false,
                    },
                    line_count: text.len_lines(),
                    has_statusline: false,
                    has_winbar: false,
                    signcolumn: SignColumn::No,
                    number: true,
                    relativenumber: false,
                    scrollbar: true,
                },
                scroll: 1,
                hscroll: 5,
                cursor: text.line_to_char(6) + 6,
                options: ViewOptions {
                    tab_width: 4,
                    wrap: false,
                    linebreak: false,
                    breakindent: true,
                    scrolloff: 1,
                    sidescrolloff: 0,
                    sticky_context: 2,
                },
                closed_folds: Cow::Borrowed(&closed),
                all_folds: FoldSlice::Borrowed(&folds),
                virt_lines: VirtLines::Slice(&virt),
                scrollable_region: true,
            },
        );
        assert_eq!(nowrap_at_col6.drive(ViewIntent::EnsureCursor).hscroll, 5);

        // `clip_glyph` handles wide glyphs straddling `hscroll` without underflow.
        assert_eq!(
            nowrap.clip_glyph(4, 2),
            Some(GlyphClip::CutLeft { blank_cols: 1 })
        );
        assert_eq!(nowrap.clip_glyph(3, 2), None);
        assert_eq!(nowrap.clip_glyph(6, 2), Some(GlyphClip::Full { offset: 1 }));
    }

    #[test]
    fn step_display_breakindent_does_not_underflow() {
        let text = Rope::from_str("        short word next word\n");
        let vp = Viewport::new(
            &text,
            ViewportSpec {
                options: ViewOptions {
                    tab_width: 4,
                    wrap: true,
                    linebreak: false,
                    breakindent: true,
                    ..Default::default()
                },
                ..ViewportSpec::plain(Rect {
                    x: 0,
                    y: 0,
                    width: 12,
                    height: 6,
                })
            },
        );
        let u = vp.drive(ViewIntent::StepCursor {
            pos: 0,
            delta: 1,
            goal_col: Some(0),
        });
        assert!(u.cursor.unwrap() > 0);
        // Stepping back up from continuation segment with paint_col < indent must not panic.
        let back = vp.drive(ViewIntent::StepCursor {
            pos: u.cursor.unwrap(),
            delta: -1,
            goal_col: Some(0),
        });
        assert_eq!(back.cursor, Some(0));
    }

    #[test]
    fn ensure_cursor_reports_unfold_line_while_keeping_sibling_folds() {
        let text = Rope::from_str("a\nb\nc\nd\ne\nf\ng\nh\n");
        let closed = [(0, 3), (5, 7)];
        let vp = Viewport::new(
            &text,
            ViewportSpec {
                cursor: text.line_to_char(2),
                closed_folds: Cow::Borrowed(&closed),
                ..ViewportSpec::plain(Rect {
                    x: 0,
                    y: 0,
                    width: 20,
                    height: 6,
                })
            },
        );
        let u = vp.drive(ViewIntent::EnsureCursor);
        assert_eq!(u.unfold_line, Some(2));
        // Sibling fold (5, 7) stays untouched when caller removes only folds hiding line 2.
        assert_eq!(u.scroll, 0);
    }

    #[test]
    fn hit_test_layout_blocks_float_chrome_from_leaking() {
        let mut layout = Layout::new(PaneId(1));
        let panel = PanelId(10);
        layout.add_panel(
            panel,
            PanelSpec {
                place: Place::Float {
                    width: Dim::Cells(20),
                    height: Dim::Cells(10),
                    row: None,
                    col: None,
                },
                border: true,
                title: None,
                input: None,
                tree: Tree::Pane(PaneId(2)),
            },
            Some(PaneId(1)),
        );
        let area = Rect {
            x: 0,
            y: 0,
            width: 80,
            height: 24,
        };
        let frame = layout
            .frames(area)
            .into_iter()
            .find(|f| f.panel == panel)
            .unwrap();
        // Border cell inside `frame.outer` hits FloatChrome, NOT tiled PaneId(1).
        assert!(matches!(
            hit_test_layout(&layout, area, PaneId(1), frame.outer.x, frame.outer.y),
            WindowHit::FloatChrome { panel: p, focus_pane: Some(PaneId(2)) } if p == panel
        ));
        // Cell outside float hits tiled PaneId(1).
        assert!(matches!(
            hit_test_layout(&layout, area, PaneId(1), 0, 0),
            WindowHit::Pane {
                pane: PaneId(1),
                ..
            }
        ));
    }

    #[test]
    fn bounded_distance_stays_fast_on_large_wrapped_buffer() {
        let line = "word ".repeat(60) + "\n";
        let text = Rope::from_str(&line.repeat(20_000));
        let vp = Viewport::new(
            &text,
            ViewportSpec {
                scroll: 0,
                cursor: text.line_to_char(19_000),
                options: ViewOptions {
                    wrap: true,
                    scrolloff: 3,
                    ..Default::default()
                },
                ..ViewportSpec::plain(Rect {
                    x: 0,
                    y: 0,
                    width: 40,
                    height: 20,
                })
            },
        );
        let t0 = std::time::Instant::now();
        let u = vp.drive(ViewIntent::EnsureCursor);
        assert!(t0.elapsed() < std::time::Duration::from_millis(50));
        assert!(u.scroll <= 19_000 && u.scroll >= 18_990);
    }

    #[test]
    fn preview_image_placement_clips_to_window() {
        let text = Rope::from_str("x\n");
        let vp = plain_vp(&text, 50, 20, 0, 0, 0);
        let p = vp.preview_image_placement(7, (100, 100), 30, 10).unwrap();
        assert_eq!((p.x, p.y, p.cols, p.rows), (0, 0, 30, 10));
        let off = Viewport::new(
            &text,
            ViewportSpec::plain(Rect {
                x: 40,
                y: 20,
                width: 10,
                height: 5,
            }),
        );
        assert!(off.preview_image_placement(7, (100, 100), 30, 10).is_none());
    }
}
