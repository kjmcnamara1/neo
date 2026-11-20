use serde::{Deserialize, Serialize};

use crate::core::ids::PaneId;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    fn right(&self) -> u32 {
        self.x as u32 + self.width as u32
    }

    fn bottom(&self) -> u32 {
        self.y as u32 + self.height as u32
    }

    fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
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
    Split { axis: Axis, children: Vec<Node> },
}

#[derive(Clone, Debug)]
pub struct Layout {
    root: Node,
}

/// Sizes of `n` children along span `span`, with one separator cell between neighbors.
fn sizes(n: usize, span: u16) -> Vec<u16> {
    let avail = (span as usize).saturating_sub(n.saturating_sub(1));
    let base = avail / n.max(1);
    let extra = avail % n.max(1);
    (0..n)
        .map(|i| (base + usize::from(i < extra)) as u16)
        .collect()
}

/// Child areas of a split in order, each paired with the separator rect that follows it (if any).
fn child_areas(axis: Axis, n: usize, area: Rect) -> Vec<Rect> {
    let span = match axis {
        Axis::Row => area.width,
        Axis::Column => area.height,
    };
    let mut pos = match axis {
        Axis::Row => area.x,
        Axis::Column => area.y,
    };
    sizes(n, span)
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

    fn rects(&self, area: Rect, out: &mut Vec<(PaneId, Rect)>) {
        match self {
            Node::Leaf(p) => out.push((*p, area)),
            Node::Split { axis, children } => {
                for (c, a) in children
                    .iter()
                    .zip(child_areas(*axis, children.len(), area))
                {
                    c.rects(a, out);
                }
            }
        }
    }

    fn separators(&self, area: Rect, out: &mut Vec<(Rect, Axis)>) {
        let Node::Split { axis, children } = self else {
            return;
        };
        let areas = child_areas(*axis, children.len(), area);
        for (i, (c, a)) in children.iter().zip(&areas).enumerate() {
            c.separators(*a, out);
            if i + 1 == children.len() {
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

    fn split(&mut self, target: PaneId, new: PaneId, axis: Axis) -> bool {
        let Node::Split {
            axis: own,
            children,
        } = self
        else {
            return false;
        };
        if let Some(i) = children
            .iter()
            .position(|c| matches!(c, Node::Leaf(p) if *p == target))
        {
            if *own == axis {
                children.insert(i + 1, Node::Leaf(new));
            } else {
                children[i] = Node::Split {
                    axis,
                    children: vec![Node::Leaf(target), Node::Leaf(new)],
                };
            }
            return true;
        }
        children.iter_mut().any(|c| c.split(target, new, axis))
    }

    fn remove(&mut self, pane: PaneId) -> bool {
        let Node::Split { axis, children } = self else {
            return false;
        };
        if let Some(i) = children
            .iter()
            .position(|c| matches!(c, Node::Leaf(p) if *p == pane))
        {
            children.remove(i);
        } else if children.iter_mut().any(|c| c.remove(pane)) {
            // A collapsed child may now be a split along our own axis; flatten it.
            let mut flat = Vec::with_capacity(children.len());
            for c in children.drain(..) {
                match c {
                    Node::Split {
                        axis: a,
                        children: inner,
                    } if a == *axis => flat.extend(inner),
                    other => flat.push(other),
                }
            }
            *children = flat;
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
        }
    }

    /// Splits `target`, placing `new` after it. No-op if `target` is absent.
    pub fn split(&mut self, target: PaneId, new: PaneId, axis: Axis) {
        if matches!(self.root, Node::Leaf(p) if p == target) {
            self.root = Node::Split {
                axis,
                children: vec![Node::Leaf(target), Node::Leaf(new)],
            };
        } else {
            self.root.split(target, new, axis);
        }
    }

    /// Removes `pane`. Returns false (unchanged) if it is the only pane or absent.
    pub fn remove(&mut self, pane: PaneId) -> bool {
        self.root.remove(pane)
    }

    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.panes(&mut out);
        out
    }

    pub fn rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        let mut out = Vec::new();
        self.root.rects(area, &mut out);
        out
    }

    pub fn separators(&self, area: Rect) -> Vec<(Rect, Axis)> {
        let mut out = Vec::new();
        self.root.separators(area, &mut out);
        out
    }

    pub fn neighbor(&self, area: Rect, from: PaneId, dir: Direction) -> Option<PaneId> {
        let rects = self.rects(area);
        let f = rects.iter().find(|(p, _)| *p == from)?.1;
        let horizontal = matches!(dir, Direction::Left | Direction::Right);
        let (f_start, f_end, f_perp_start, f_perp_end) = if horizontal {
            (f.x as u32, f.right(), f.y as u32, f.bottom())
        } else {
            (f.y as u32, f.bottom(), f.x as u32, f.right())
        };
        rects
            .iter()
            .filter(|(p, c)| *p != from && !c.is_empty())
            .filter_map(|(p, c)| {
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
        let widths: Vec<u16> = l.rects(A).iter().map(|(_, r)| r.width).collect();
        assert_eq!(widths, vec![27, 26, 26]);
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
}
