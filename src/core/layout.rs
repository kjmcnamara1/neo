use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::core::ids::{PaneId, PanelId};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    pub fn right(&self) -> u32 {
        self.x as u32 + self.width as u32
    }

    pub fn bottom(&self) -> u32 {
        self.y as u32 + self.height as u32
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn intersects(self, other: Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && (self.x as u32) < other.right()
            && (other.x as u32) < self.right()
            && (self.y as u32) < other.bottom()
            && (other.y as u32) < self.bottom()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Axis {
    Row,
    Column,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug)]
enum Node {
    Leaf(PaneId),
    /// `weights[i]` is child `i`'s relative share of the span.
    Split {
        axis: Axis,
        children: Vec<Node>,
        weights: Vec<f32>,
    },
}

fn split2(axis: Axis, a: Node, b: Node) -> Node {
    Node::Split {
        axis,
        children: vec![a, b],
        weights: vec![1.0, 1.0],
    }
}

/// A size along one axis: whole cells, or a fraction (`0 < f <= 1`) of the
/// window area.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dim {
    Cells(u16),
    Frac(f32),
}

impl Dim {
    /// The size within `span` cells, at most `span`.
    pub fn resolve(self, span: u16) -> u16 {
        match self {
            Dim::Cells(n) => n.min(span),
            Dim::Frac(f) => ((span as f32 * f.clamp(0.0, 1.0)).round() as u16).min(span),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// Where a panel sits.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    /// Carved from the window area before the tiled tree, with a separator
    /// toward the rest.
    Dock { edge: Edge, size: Dim },
    /// Drawn above everything else; `row`/`col` `None` centre it.
    Float {
        width: Dim,
        height: Dim,
        row: Option<Dim>,
        col: Option<Dim>,
    },
}

/// A pane tree to build a panel or a layout from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Tree {
    Pane(PaneId),
    Split(Axis, Vec<Tree>),
    /// A child of a split with a relative weight other than 1.
    Sized(f32, Box<Tree>),
}

impl Tree {
    /// The panes in layout order.
    pub fn panes(&self) -> Vec<PaneId> {
        match self {
            Tree::Pane(p) => vec![*p],
            Tree::Split(_, children) => children.iter().flat_map(Tree::panes).collect(),
            Tree::Sized(_, t) => t.panes(),
        }
    }

    pub fn map(self, f: &mut impl FnMut(PaneId) -> PaneId) -> Tree {
        match self {
            Tree::Pane(p) => Tree::Pane(f(p)),
            Tree::Split(axis, children) => {
                Tree::Split(axis, children.into_iter().map(|c| c.map(f)).collect())
            }
            Tree::Sized(w, t) => Tree::Sized(w, Box::new(t.map(f))),
        }
    }

    fn into_node(self) -> Option<Node> {
        self.into_weighted().map(|(n, _)| n)
    }

    fn into_weighted(self) -> Option<(Node, f32)> {
        match self {
            Tree::Pane(p) => Some((Node::Leaf(p), 1.0)),
            Tree::Sized(w, t) => t.into_node().map(|n| (n, w.max(0.01))),
            Tree::Split(axis, children) => {
                let (mut children, weights): (Vec<Node>, Vec<f32>) =
                    children.into_iter().filter_map(Tree::into_weighted).unzip();
                match children.len() {
                    0 => None,
                    1 => children.pop().map(|n| (n, 1.0)),
                    _ => Some((
                        Node::Split {
                            axis,
                            children,
                            weights,
                        },
                        1.0,
                    )),
                }
            }
        }
    }
}

pub struct PanelSpec {
    pub place: Place,
    /// Floats only: a rounded box around the panel.
    pub border: bool,
    pub title: Option<String>,
    /// Floats only: the pane whose item query the input row shows.
    pub input: Option<PaneId>,
    pub tree: Tree,
}

/// A pane tree docked to an edge or floating above the window.
#[derive(Clone, Debug)]
pub struct Panel {
    pub id: PanelId,
    pub place: Place,
    pub border: bool,
    pub title: Option<String>,
    pub input: Option<PaneId>,
    /// Panes that take no space (a toggled preview).
    pub hidden: BTreeSet<PaneId>,
    /// The pane focused when the panel opened, refocused when it closes.
    pub return_focus: Option<PaneId>,
    /// Floats only: dim everything beneath while it is shown (`Backdrop`).
    pub backdrop: bool,
    root: Node,
}

impl Panel {
    pub fn is_float(&self) -> bool {
        matches!(self.place, Place::Float { .. })
    }

    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.panes(&mut out);
        out
    }
}

/// Where a panel was laid out: `outer` includes the border, `inner` holds
/// the input row (if any) and the panes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PanelFrame {
    pub panel: PanelId,
    pub outer: Rect,
    pub inner: Rect,
    pub input: Option<Rect>,
    /// The area the panes fill.
    pub panes: Rect,
}

#[derive(Clone, Debug)]
pub struct Layout {
    root: Node,
    panels: Vec<Panel>,
    /// A tiled pane shown alone over the whole tiled area.
    zoom: Option<PaneId>,
}

/// The window area after docking: each dock's panel index and rect, the
/// tiled tree's area, and the separators beside the docks.
struct Carved {
    docks: Vec<(usize, Rect)>,
    rest: Rect,
    seps: Vec<(Rect, Axis)>,
}

/// No hidden panes.
const NONE: &BTreeSet<PaneId> = &BTreeSet::new();

/// Sizes of children weighted `weights` along span `span`, with one
/// separator cell between neighbors: each gets its share rounded down,
/// and the cells left go to the largest remainders (earliest first).
fn sizes(weights: &[f32], span: u16) -> Vec<u16> {
    let n = weights.len();
    let avail = (span as usize).saturating_sub(n.saturating_sub(1));
    let total: f32 = weights.iter().sum::<f32>().max(f32::EPSILON);
    let exact: Vec<f32> = weights.iter().map(|w| w / total * avail as f32).collect();
    let mut out: Vec<usize> = exact.iter().map(|e| e.floor() as usize).collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        let fa = exact[a] - out[a] as f32;
        let fb = exact[b] - out[b] as f32;
        fb.partial_cmp(&fa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let left = avail.saturating_sub(out.iter().sum());
    for &i in order.iter().cycle().take(left) {
        out[i] += 1;
    }
    out.into_iter()
        .map(|s| s.min(u16::MAX as usize) as u16)
        .collect()
}

/// Child areas of a split in order, each paired with the separator rect that follows it (if any).
fn child_areas(axis: Axis, weights: &[f32], area: Rect) -> Vec<Rect> {
    let span = match axis {
        Axis::Row => area.width,
        Axis::Column => area.height,
    };
    let mut pos = match axis {
        Axis::Row => area.x,
        Axis::Column => area.y,
    };
    sizes(weights, span)
        .into_iter()
        .map(|size| {
            let r = match axis {
                Axis::Row => Rect {
                    x: pos,
                    width: size,
                    ..area
                },
                Axis::Column => Rect {
                    y: pos,
                    height: size,
                    ..area
                },
            };
            pos = pos.saturating_add(size).saturating_add(1);
            r
        })
        .collect()
}

impl Node {
    fn panes(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Leaf(p) => out.push(*p),
            Node::Split { children, .. } => children.iter().for_each(|c| c.panes(out)),
        }
    }

    fn visible(&self, hidden: &BTreeSet<PaneId>) -> bool {
        match self {
            Node::Leaf(p) => !hidden.contains(p),
            Node::Split { children, .. } => children.iter().any(|c| c.visible(hidden)),
        }
    }

    /// The visible children of a split, each with its area.
    fn shown<'a>(
        axis: Axis,
        children: &'a [Node],
        weights: &[f32],
        area: Rect,
        hidden: &BTreeSet<PaneId>,
    ) -> Vec<(&'a Node, Rect)> {
        let (shown, ws): (Vec<&Node>, Vec<f32>) = children
            .iter()
            .zip(weights)
            .filter(|(c, _)| c.visible(hidden))
            .unzip();
        let areas = child_areas(axis, &ws, area);
        shown.into_iter().zip(areas).collect()
    }

    fn rects(&self, area: Rect, hidden: &BTreeSet<PaneId>, out: &mut Vec<(PaneId, Rect)>) {
        match self {
            Node::Leaf(p) => {
                if !hidden.contains(p) {
                    out.push((*p, area))
                }
            }
            Node::Split {
                axis,
                children,
                weights,
            } => {
                for (c, a) in Node::shown(*axis, children, weights, area, hidden) {
                    c.rects(a, hidden, out);
                }
            }
        }
    }

    fn separators(&self, area: Rect, hidden: &BTreeSet<PaneId>, out: &mut Vec<(Rect, Axis)>) {
        let Node::Split {
            axis,
            children,
            weights,
        } = self
        else {
            return;
        };
        let areas = Node::shown(*axis, children, weights, area, hidden);
        let n = areas.len();
        for (i, (c, a)) in areas.iter().enumerate() {
            c.separators(*a, hidden, out);
            if i + 1 == n {
                continue;
            }
            let sep = match axis {
                Axis::Row => Rect {
                    x: a.x.saturating_add(a.width),
                    width: 1,
                    ..area
                },
                Axis::Column => Rect {
                    y: a.y.saturating_add(a.height),
                    height: 1,
                    ..area
                },
            };
            let inside = match axis {
                Axis::Row => sep.right() <= area.right(),
                Axis::Column => sep.bottom() <= area.bottom(),
            };
            if inside && !sep.is_empty() {
                out.push((sep, *axis));
            }
        }
    }

    /// Resizes the child holding `pane` of the innermost split along
    /// `axis` by `cells`, taking them from (or giving them to) the next
    /// sibling (the previous for the last). Weights become cell sizes.
    fn resize(&mut self, area: Rect, pane: PaneId, axis: Axis, cells: i32) -> bool {
        let Node::Split {
            axis: own,
            children,
            weights,
        } = self
        else {
            return false;
        };
        let areas = child_areas(*own, weights, area);
        let Some(i) = children.iter().position(|c| c.contains(pane)) else {
            return false;
        };
        if children[i].resize(areas[i], pane, axis, cells) {
            return true;
        }
        if *own != axis {
            return false;
        }
        let span = |r: &Rect| i32::from(if axis == Axis::Row { r.width } else { r.height });
        let j = if i + 1 < children.len() { i + 1 } else { i - 1 };
        let pair = span(&areas[i]) + span(&areas[j]);
        let new_i = (span(&areas[i]) + cells).clamp(1, (pair - 1).max(1));
        for (w, a) in weights.iter_mut().zip(&areas) {
            *w = span(a).max(1) as f32;
        }
        weights[i] = new_i as f32;
        weights[j] = (pair - new_i).max(1) as f32;
        true
    }

    fn equalize(&mut self) {
        if let Node::Split {
            children, weights, ..
        } = self
        {
            weights.iter_mut().for_each(|w| *w = 1.0);
            children.iter_mut().for_each(Node::equalize);
        }
    }

    /// Exchanges leaves `a` and `b`.
    fn swap(&mut self, a: PaneId, b: PaneId) {
        match self {
            Node::Leaf(p) if *p == a => *p = b,
            Node::Leaf(p) if *p == b => *p = a,
            Node::Leaf(_) => {}
            Node::Split { children, .. } => children.iter_mut().for_each(|c| c.swap(a, b)),
        }
    }

    fn contains(&self, pane: PaneId) -> bool {
        match self {
            Node::Leaf(p) => *p == pane,
            Node::Split { children, .. } => children.iter().any(|c| c.contains(pane)),
        }
    }

    /// Splits `target` (which may be this node), placing `new` after it.
    fn split_at(&mut self, target: PaneId, new: PaneId, axis: Axis) -> bool {
        if matches!(self, Node::Leaf(p) if *p == target) {
            *self = split2(axis, Node::Leaf(target), Node::Leaf(new));
            return true;
        }
        self.split(target, new, axis)
    }

    fn split(&mut self, target: PaneId, new: PaneId, axis: Axis) -> bool {
        let Node::Split {
            axis: own,
            children,
            weights,
        } = self
        else {
            return false;
        };
        if let Some(i) = children
            .iter()
            .position(|c| matches!(c, Node::Leaf(p) if *p == target))
        {
            if *own == axis {
                // The new pane takes half of the one it splits.
                weights[i] /= 2.0;
                children.insert(i + 1, Node::Leaf(new));
                weights.insert(i + 1, weights[i]);
            } else {
                children[i] = split2(axis, Node::Leaf(target), Node::Leaf(new));
            }
            return true;
        }
        children.iter_mut().any(|c| c.split(target, new, axis))
    }

    fn remove(&mut self, pane: PaneId) -> bool {
        let Node::Split {
            axis,
            children,
            weights,
        } = self
        else {
            return false;
        };
        if let Some(i) = children
            .iter()
            .position(|c| matches!(c, Node::Leaf(p) if *p == pane))
        {
            // Its share goes to the neighbor before it, else after.
            children.remove(i);
            let w = weights.remove(i);
            let j = i.saturating_sub(1).min(weights.len() - 1);
            weights[j] += w;
        } else if children.iter_mut().any(|c| c.remove(pane)) {
            // A collapsed child may now be a split along our own axis; flatten it.
            let mut flat = Vec::with_capacity(children.len());
            let mut flat_w = Vec::with_capacity(children.len());
            for (c, w) in children.drain(..).zip(weights.drain(..)) {
                match c {
                    Node::Split {
                        axis: a,
                        children: inner,
                        weights: inner_w,
                    } if a == *axis => {
                        let total: f32 = inner_w.iter().sum::<f32>().max(f32::EPSILON);
                        flat_w.extend(inner_w.iter().map(|x| x / total * w));
                        flat.extend(inner);
                    }
                    other => {
                        flat.push(other);
                        flat_w.push(w);
                    }
                }
            }
            *children = flat;
            *weights = flat_w;
        } else {
            return false;
        }
        if children.len() == 1 {
            *self = children.pop().expect("one child");
        }
        true
    }
}

impl Layout {
    pub fn new(pane: PaneId) -> Layout {
        Layout {
            root: Node::Leaf(pane),
            panels: Vec::new(),
            zoom: None,
        }
    }

    /// A layout with no panels; `None` for a tree without panes.
    pub fn from_tree(tree: Tree) -> Option<Layout> {
        Some(Layout {
            root: tree.into_node()?,
            panels: Vec::new(),
            zoom: None,
        })
    }

    /// The tiled pane tree (panels left out).
    pub fn tiled_tree(&self) -> Tree {
        fn tree(n: &Node) -> Tree {
            match n {
                Node::Leaf(p) => Tree::Pane(*p),
                Node::Split {
                    axis,
                    children,
                    weights,
                } => Tree::Split(
                    *axis,
                    children
                        .iter()
                        .zip(weights)
                        .map(|(c, w)| match tree(c) {
                            t if *w == 1.0 => t,
                            t => Tree::Sized(*w, Box::new(t)),
                        })
                        .collect(),
                ),
            }
        }
        tree(&self.root)
    }

    /// Grows (or shrinks, `cells < 0`) tiled pane `pane` along `axis`
    /// within window area `area`; false if no split along `axis` holds it.
    pub fn resize(&mut self, area: Rect, pane: PaneId, axis: Axis, cells: i32) -> bool {
        let rest = self.carve(area).rest;
        self.root.resize(rest, pane, axis, cells)
    }

    /// Gives every tiled pane an equal share.
    pub fn equalize(&mut self) {
        self.root.equalize();
    }

    /// Exchanges two panes of the same tree (tiled or one panel's).
    pub fn swap(&mut self, a: PaneId, b: PaneId) {
        if self.root.contains(a) && self.root.contains(b) {
            self.root.swap(a, b);
        } else if let Some(p) = self
            .panels
            .iter_mut()
            .find(|p| p.root.contains(a) && p.root.contains(b))
        {
            p.root.swap(a, b);
        }
    }

    pub fn zoomed(&self) -> Option<PaneId> {
        self.zoom
    }

    /// Shows tiled pane `pane` alone (`None` shows them all again).
    pub fn set_zoom(&mut self, pane: Option<PaneId>) {
        self.zoom = pane.filter(|p| self.root.contains(*p));
    }

    /// Splits `target`, placing `new` after it. No-op if `target` is absent.
    pub fn split(&mut self, target: PaneId, new: PaneId, axis: Axis) {
        self.zoom = None;
        if self.root.split_at(target, new, axis) {
            return;
        }
        for p in &mut self.panels {
            if p.root.split_at(target, new, axis) {
                return;
            }
        }
    }

    /// Removes `pane`. Returns false (unchanged) if it is the only tiled
    /// pane or absent. A panel losing its last pane is removed.
    pub fn remove(&mut self, pane: PaneId) -> bool {
        if self.root.contains(pane) {
            let removed = self.root.remove(pane);
            if removed && self.zoom == Some(pane) {
                self.zoom = None;
            }
            return removed;
        }
        let Some(i) = self.panels.iter().position(|p| p.root.contains(pane)) else {
            return false;
        };
        let panel = &mut self.panels[i];
        if matches!(panel.root, Node::Leaf(_)) {
            self.panels.remove(i);
            return true;
        }
        panel.root.remove(pane);
        panel.hidden.remove(&pane);
        if panel.input == Some(pane) {
            panel.input = None;
        }
        true
    }

    /// Every pane: the tiled ones, then each panel's.
    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = self.tiled_panes();
        for p in &self.panels {
            p.root.panes(&mut out);
        }
        out
    }

    /// The panes of the tiled tree only.
    pub fn tiled_panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.panes(&mut out);
        out
    }

    pub fn add_panel(&mut self, id: PanelId, spec: PanelSpec, return_focus: Option<PaneId>) {
        let Some(root) = spec.tree.into_node() else {
            return;
        };
        let float = matches!(spec.place, Place::Float { .. });
        self.panels.push(Panel {
            id,
            place: spec.place,
            border: spec.border && float,
            title: spec.title,
            input: spec.input.filter(|_| float),
            hidden: BTreeSet::new(),
            return_focus,
            backdrop: false,
            root,
        });
    }

    pub fn remove_panel(&mut self, id: PanelId) -> Option<Panel> {
        let i = self.panels.iter().position(|p| p.id == id)?;
        Some(self.panels.remove(i))
    }

    pub fn panel(&self, id: PanelId) -> Option<&Panel> {
        self.panels.iter().find(|p| p.id == id)
    }

    pub fn panel_mut(&mut self, id: PanelId) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|p| p.id == id)
    }

    pub fn panels(&self) -> &[Panel] {
        &self.panels
    }

    pub fn panel_of(&self, pane: PaneId) -> Option<PanelId> {
        self.panels
            .iter()
            .find(|p| p.root.contains(pane))
            .map(|p| p.id)
    }

    /// Docks carved from `area` in order, then the tiled tree's area, and
    /// the separators between them.
    fn carve(&self, area: Rect) -> Carved {
        let mut rest = area;
        let mut docks = Vec::new();
        let mut seps = Vec::new();
        for (i, p) in self.panels.iter().enumerate() {
            let Place::Dock { edge, size } = p.place else {
                continue;
            };
            if !p.root.visible(&p.hidden) {
                continue;
            }
            let horizontal = matches!(edge, Edge::Left | Edge::Right);
            let span = if horizontal { rest.width } else { rest.height };
            let n = size.resolve(span);
            let sep = u16::from(n < span);
            let left = span - n - sep;
            let (dock, line, next) = match edge {
                Edge::Left => (
                    Rect { width: n, ..rest },
                    Rect {
                        x: rest.x + n,
                        width: sep,
                        ..rest
                    },
                    Rect {
                        x: rest.x + n + sep,
                        width: left,
                        ..rest
                    },
                ),
                Edge::Right => (
                    Rect {
                        x: rest.x + left + sep,
                        width: n,
                        ..rest
                    },
                    Rect {
                        x: rest.x + left,
                        width: sep,
                        ..rest
                    },
                    Rect {
                        width: left,
                        ..rest
                    },
                ),
                Edge::Top => (
                    Rect { height: n, ..rest },
                    Rect {
                        y: rest.y + n,
                        height: sep,
                        ..rest
                    },
                    Rect {
                        y: rest.y + n + sep,
                        height: left,
                        ..rest
                    },
                ),
                Edge::Bottom => (
                    Rect {
                        y: rest.y + left + sep,
                        height: n,
                        ..rest
                    },
                    Rect {
                        y: rest.y + left,
                        height: sep,
                        ..rest
                    },
                    Rect {
                        height: left,
                        ..rest
                    },
                ),
            };
            docks.push((i, dock));
            if !line.is_empty() {
                seps.push((line, if horizontal { Axis::Row } else { Axis::Column }));
            }
            rest = next;
        }
        Carved { docks, rest, seps }
    }

    /// Where each panel lies: docks first, then floats.
    pub fn frames(&self, area: Rect) -> Vec<PanelFrame> {
        let mut out: Vec<PanelFrame> = self
            .carve(area)
            .docks
            .into_iter()
            .map(|(i, r)| PanelFrame {
                panel: self.panels[i].id,
                outer: r,
                inner: r,
                input: None,
                panes: r,
            })
            .collect();
        for p in &self.panels {
            let Place::Float {
                width,
                height,
                row,
                col,
            } = p.place
            else {
                continue;
            };
            let w = width.resolve(area.width);
            let h = height.resolve(area.height);
            let x = col.map_or((area.width - w) / 2, |c| c.resolve(area.width));
            let y = row.map_or((area.height - h) / 2, |r| r.resolve(area.height));
            let outer = Rect {
                x: area.x + x.min(area.width - w),
                y: area.y + y.min(area.height - h),
                width: w,
                height: h,
            };
            let inner = if p.border {
                if w < 2 || h < 2 {
                    Rect {
                        width: 0,
                        height: 0,
                        ..outer
                    }
                } else {
                    Rect {
                        x: outer.x + 1,
                        y: outer.y + 1,
                        width: w - 2,
                        height: h - 2,
                    }
                }
            } else {
                outer
            };
            let (input, panes) = match p.input {
                Some(_) if !inner.is_empty() => {
                    let skip = inner.height.min(2);
                    (
                        Some(Rect { height: 1, ..inner }),
                        Rect {
                            y: inner.y + skip,
                            height: inner.height - skip,
                            ..inner
                        },
                    )
                }
                _ => (None, inner),
            };
            out.push(PanelFrame {
                panel: p.id,
                outer,
                inner,
                input,
                panes,
            });
        }
        out
    }

    /// Every shown pane's rect in draw order: tiled, docks, floats.
    pub fn rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        self.layered_rects(area)
            .into_iter()
            .map(|(p, r, _)| (p, r))
            .collect()
    }

    /// `rects` with each pane's float panel (None for tiled and docked).
    fn layered_rects(&self, area: Rect) -> Vec<(PaneId, Rect, Option<PanelId>)> {
        let mut out = Vec::new();
        let rest = self.carve(area).rest;
        match self.zoom {
            Some(z) => out.push((z, rest)),
            None => self.root.rects(rest, NONE, &mut out),
        }
        let mut out: Vec<_> = out.into_iter().map(|(p, r)| (p, r, None)).collect();
        for f in self.frames(area) {
            let panel = self.panel(f.panel).expect("framed panel exists");
            let layer = panel.is_float().then_some(panel.id);
            out.extend(self.panel_rects(&f).into_iter().map(|(p, r)| (p, r, layer)));
        }
        out
    }

    /// Separators of the tiled tree, between docks and the rest, and
    /// inside each dock (floats draw theirs with `panel_separators`).
    pub fn separators(&self, area: Rect) -> Vec<(Rect, Axis)> {
        let Carved { rest, seps, .. } = self.carve(area);
        let mut out = seps;
        if self.zoom.is_none() {
            self.root.separators(rest, NONE, &mut out);
        }
        for f in self.frames(area) {
            let panel = self.panel(f.panel).expect("framed panel exists");
            if !panel.is_float() {
                panel.root.separators(f.panes, &panel.hidden, &mut out);
            }
        }
        out
    }

    /// The shown panes of the panel framed by `f`.
    pub fn panel_rects(&self, f: &PanelFrame) -> Vec<(PaneId, Rect)> {
        let mut out = Vec::new();
        if let Some(panel) = self.panel(f.panel) {
            panel.root.rects(f.panes, &panel.hidden, &mut out);
        }
        out.retain(|(_, r)| !r.is_empty());
        out
    }

    /// The separators inside the panel framed by `f`.
    pub fn panel_separators(&self, f: &PanelFrame) -> Vec<(Rect, Axis)> {
        let mut out = Vec::new();
        if let Some(panel) = self.panel(f.panel) {
            panel.root.separators(f.panes, &panel.hidden, &mut out);
        }
        out
    }

    /// The pane next to `from` in `dir`, among the panes of its layer: a
    /// float's own panes, or the tiled and docked ones.
    pub fn neighbor(&self, area: Rect, from: PaneId, dir: Direction) -> Option<PaneId> {
        let rects = self.layered_rects(area);
        let &(_, f, layer) = rects.iter().find(|(p, ..)| *p == from)?;
        let horizontal = matches!(dir, Direction::Left | Direction::Right);
        let (f_start, f_end, f_perp_start, f_perp_end) = if horizontal {
            (f.x as u32, f.right(), f.y as u32, f.bottom())
        } else {
            (f.y as u32, f.bottom(), f.x as u32, f.right())
        };
        rects
            .iter()
            .filter(|(p, c, l)| *p != from && !c.is_empty() && *l == layer)
            .filter_map(|(p, c, _)| {
                let (c_start, c_end, c_perp_start, c_perp_end) = if horizontal {
                    (c.x as u32, c.right(), c.y as u32, c.bottom())
                } else {
                    (c.y as u32, c.bottom(), c.x as u32, c.right())
                };
                let gap = match dir {
                    Direction::Right | Direction::Down => c_start.checked_sub(f_end)?,
                    Direction::Left | Direction::Up => f_start.checked_sub(c_end)?,
                };
                if c_perp_start >= f_perp_end || f_perp_start >= c_perp_end {
                    return None;
                }
                Some(((gap, c_perp_start.abs_diff(f_perp_start)), *p))
            })
            .min_by_key(|(k, _)| *k)
            .map(|(_, p)| p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Rect = Rect {
        x: 0,
        y: 0,
        width: 81,
        height: 24,
    };
    const P1: PaneId = PaneId(1);
    const P2: PaneId = PaneId(2);
    const P3: PaneId = PaneId(3);

    fn rect_of(l: &Layout, p: PaneId) -> Rect {
        l.rects(A).into_iter().find(|(id, _)| *id == p).unwrap().1
    }

    fn nested() -> Layout {
        let mut l = Layout::new(P1);
        l.split(P1, P2, Axis::Row);
        l.split(P2, P3, Axis::Column);
        l
    }

    #[test]
    fn split_row_divides_width_with_separator() {
        let mut l = Layout::new(P1);
        l.split(P1, P2, Axis::Row);
        assert_eq!(
            l.rects(A),
            vec![
                (
                    P1,
                    Rect {
                        x: 0,
                        y: 0,
                        width: 40,
                        height: 24
                    }
                ),
                (
                    P2,
                    Rect {
                        x: 41,
                        y: 0,
                        width: 40,
                        height: 24
                    }
                )
            ]
        );
        assert_eq!(
            l.separators(A),
            vec![(
                Rect {
                    x: 40,
                    y: 0,
                    width: 1,
                    height: 24
                },
                Axis::Row
            )]
        );
    }

    #[test]
    fn split_same_axis_flattens() {
        let mut l = Layout::new(P1);
        l.split(P1, P2, Axis::Row);
        l.split(P1, P3, Axis::Row);
        assert_eq!(l.panes(), vec![P1, P3, P2]);
        // Splitting halves the split pane; equalizing evens them out.
        let widths = |l: &Layout| {
            l.rects(A)
                .iter()
                .map(|(_, r)| r.width)
                .collect::<Vec<u16>>()
        };
        assert_eq!(widths(&l), vec![20, 20, 39]);
        l.equalize();
        assert_eq!(widths(&l), vec![27, 26, 26]);
    }

    #[test]
    fn resize_swap_zoom_and_weights() {
        let mut l = Layout::new(P1);
        l.split(P1, P2, Axis::Row);
        l.split(P2, P3, Axis::Column);
        let width = |l: &Layout, p| rect_of(l, p).width;
        assert_eq!((width(&l, P1), width(&l, P2)), (40, 40));
        // P3 sits in a column split inside the row split: the row split resizes.
        assert!(l.resize(A, P3, Axis::Row, -10));
        assert_eq!((width(&l, P1), width(&l, P3)), (50, 30));
        assert!(l.resize(A, P1, Axis::Row, 100));
        assert_eq!(width(&l, P2), 1);
        assert!(!l.resize(A, P1, Axis::Column, 1));
        // Weights survive a round trip through a tree.
        let again = Layout::from_tree(l.tiled_tree()).unwrap();
        assert_eq!(width(&again, P2), 1);
        l.equalize();
        l.swap(P1, P3);
        assert_eq!(l.panes(), vec![P3, P2, P1]);
        l.set_zoom(Some(P2));
        assert_eq!(l.rects(A), vec![(P2, A)]);
        assert!(l.separators(A).is_empty());
        l.remove(P2);
        assert_eq!(l.zoomed(), None);
        assert_eq!(l.rects(A).len(), 2);
    }

    #[test]
    fn split_cross_axis_nests() {
        let l = nested();
        assert_eq!(l.panes(), vec![P1, P2, P3]);
        assert_eq!(
            rect_of(&l, P3),
            Rect {
                x: 41,
                y: 13,
                width: 40,
                height: 11
            }
        );
    }

    #[test]
    fn remove_collapses_single_child_split() {
        let mut l = nested();
        assert!(l.remove(P3));
        assert_eq!(l.rects(A).len(), 2);
        assert_eq!(rect_of(&l, P2).height, 24);
    }

    #[test]
    fn remove_last_pane_refused() {
        assert!(!Layout::new(P1).remove(P1));
    }

    #[test]
    fn remove_absent_refused() {
        let mut l = nested();
        assert!(!l.remove(PaneId(99)));
        assert_eq!(l.panes().len(), 3);
    }

    #[test]
    fn neighbor_directions() {
        let l = nested();
        assert_eq!(l.neighbor(A, P1, Direction::Right), Some(P2));
        assert_eq!(l.neighbor(A, P3, Direction::Left), Some(P1));
        assert_eq!(l.neighbor(A, P2, Direction::Down), Some(P3));
        assert_eq!(l.neighbor(A, P3, Direction::Up), Some(P2));
        assert_eq!(l.neighbor(A, P1, Direction::Left), None);
    }

    #[test]
    fn rects_zero_area_no_panic() {
        let mut l = Layout::new(P1);
        l.split(P1, P2, Axis::Row);
        l.split(P2, PaneId(3), Axis::Row);
        l.split(PaneId(3), PaneId(4), Axis::Row);
        l.split(P2, PaneId(5), Axis::Column);
        for w in [0, 1, 2] {
            for h in [0, 1] {
                let a = Rect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                };
                assert_eq!(l.rects(a).len(), 5);
                let _ = l.separators(a);
                let _ = l.neighbor(a, P1, Direction::Right);
            }
        }
    }

    const P4: PaneId = PaneId(4);
    const X: PanelId = PanelId(10);
    const Y: PanelId = PanelId(11);

    fn r(x: u16, y: u16, width: u16, height: u16) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn dock(edge: Edge, size: Dim, tree: Tree) -> PanelSpec {
        PanelSpec {
            place: Place::Dock { edge, size },
            border: false,
            title: None,
            input: None,
            tree,
        }
    }

    fn float(w: f32, h: f32, input: Option<PaneId>, tree: Tree) -> PanelSpec {
        PanelSpec {
            place: Place::Float {
                width: Dim::Frac(w),
                height: Dim::Frac(h),
                row: None,
                col: None,
            },
            border: true,
            title: None,
            input,
            tree,
        }
    }

    #[test]
    fn left_dock_carves_with_separator() {
        let mut l = Layout::new(P1);
        l.add_panel(X, dock(Edge::Left, Dim::Cells(20), Tree::Pane(P2)), None);
        assert_eq!(
            l.rects(A),
            vec![(P1, r(21, 0, 60, 24)), (P2, r(0, 0, 20, 24))]
        );
        assert_eq!(l.separators(A), vec![(r(20, 0, 1, 24), Axis::Row)]);
        assert_eq!(l.tiled_panes(), vec![P1]);
        assert_eq!(l.panes(), vec![P1, P2]);
    }

    #[test]
    fn docks_carve_in_order() {
        let mut l = Layout::new(P1);
        l.add_panel(X, dock(Edge::Left, Dim::Cells(20), Tree::Pane(P2)), None);
        l.add_panel(Y, dock(Edge::Bottom, Dim::Cells(4), Tree::Pane(P3)), None);
        assert_eq!(rect_of(&l, P2), r(0, 0, 20, 24));
        assert_eq!(rect_of(&l, P3), r(21, 20, 60, 4));
        assert_eq!(rect_of(&l, P1), r(21, 0, 60, 19));
    }

    #[test]
    fn centred_float_with_border_and_input() {
        let area = r(0, 0, 80, 24);
        let mut l = Layout::new(P1);
        l.add_panel(X, float(0.5, 0.5, None, Tree::Pane(P2)), None);
        let f = l.frames(area)[0];
        assert_eq!(f.outer, r(20, 6, 40, 12));
        assert_eq!(f.inner, r(21, 7, 38, 10));
        assert_eq!(f.input, None);
        l.panel_mut(X).unwrap().input = Some(P2);
        let f = l.frames(area)[0];
        assert_eq!(f.input, Some(r(21, 7, 38, 1)));
        assert_eq!(f.panes, r(21, 9, 38, 8));
        let rects = l.rects(area);
        assert_eq!(rects.last(), Some(&(P2, r(21, 9, 38, 8))));
    }

    #[test]
    fn float_clamped_and_tiny_area_safe() {
        let mut l = Layout::new(P1);
        l.add_panel(
            X,
            PanelSpec {
                place: Place::Float {
                    width: Dim::Cells(200),
                    height: Dim::Cells(5),
                    row: Some(Dim::Cells(22)),
                    col: None,
                },
                border: true,
                title: None,
                input: None,
                tree: Tree::Pane(P2),
            },
            None,
        );
        assert_eq!(l.frames(A)[0].outer, r(0, 19, 81, 5));
        let tiny = r(0, 0, 2, 2);
        assert!(l.rects(tiny).iter().all(|(p, _)| *p != P2));
        let tiny = r(0, 0, 0, 0);
        let _ = (l.rects(tiny), l.separators(tiny), l.frames(tiny));
    }

    #[test]
    fn hidden_pane_gives_its_space_away() {
        let mut l = Layout::new(P1);
        l.add_panel(
            X,
            dock(
                Edge::Bottom,
                Dim::Cells(10),
                Tree::Split(Axis::Row, vec![Tree::Pane(P2), Tree::Pane(P3)]),
            ),
            None,
        );
        assert_eq!(rect_of(&l, P2), r(0, 14, 40, 10));
        l.panel_mut(X).unwrap().hidden.insert(P3);
        assert_eq!(rect_of(&l, P2), r(0, 14, 81, 10));
        assert!(l.rects(A).iter().all(|(p, _)| *p != P3));
        assert_eq!(l.separators(A), vec![(r(0, 13, 81, 1), Axis::Column)]);
    }

    #[test]
    fn neighbor_stays_in_its_layer() {
        let mut l = Layout::new(P1);
        l.split(P1, P4, Axis::Row);
        l.add_panel(
            X,
            float(
                0.8,
                0.8,
                None,
                Tree::Split(Axis::Row, vec![Tree::Pane(P2), Tree::Pane(P3)]),
            ),
            None,
        );
        assert_eq!(l.neighbor(A, P2, Direction::Right), Some(P3));
        assert_eq!(l.neighbor(A, P2, Direction::Left), None);
        assert_eq!(l.neighbor(A, P1, Direction::Right), Some(P4));
    }

    #[test]
    fn removing_a_panels_last_pane_removes_it() {
        let mut l = Layout::new(P1);
        l.add_panel(
            X,
            float(
                0.8,
                0.8,
                Some(P2),
                Tree::Split(Axis::Row, vec![Tree::Pane(P2), Tree::Pane(P3)]),
            ),
            Some(P1),
        );
        assert_eq!(l.panel_of(P3), Some(X));
        assert!(l.remove(P2));
        assert_eq!(l.panel(X).unwrap().input, None);
        assert!(l.remove(P3));
        assert!(l.panel(X).is_none());
        assert!(!l.remove(P1));
    }
}
