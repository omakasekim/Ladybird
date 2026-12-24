//! Pure layout-tree operations on `lb_proto::model::Node`.
//!
//! "row" = children side by side (left → right); "column" = stacked (top → bottom).
//! Ratios of a split always sum to 1.

use lb_proto::model::{Direction, Node, SplitDir};

/// Smallest share a child may be resized to.
pub const MIN_RATIO: f32 = 0.05;
const EPS: f32 = 1e-4;

/// Four screen directions (focus / resize).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir4 {
    Left,
    Right,
    Up,
    Down,
}

impl Dir4 {
    pub fn parse(s: &str) -> Option<Dir4> {
        match s {
            "left" => Some(Dir4::Left),
            "right" => Some(Dir4::Right),
            "up" | "above" => Some(Dir4::Up),
            "down" | "below" => Some(Dir4::Down),
            _ => None,
        }
    }
    fn axis(self) -> SplitDir {
        match self {
            Dir4::Left | Dir4::Right => SplitDir::Row,
            Dir4::Up | Dir4::Down => SplitDir::Column,
        }
    }
    /// True when the direction points toward higher child indexes.
    fn forward(self) -> bool {
        matches!(self, Dir4::Right | Dir4::Down)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn leaf(id: &str) -> Node {
    Node::Pane {
        pane: id.to_string(),
    }
}

pub fn contains(node: &Node, pane: &str) -> bool {
    match node {
        Node::Pane { pane: p } => p == pane,
        Node::Split { children, .. } => children.iter().any(|c| contains(c, pane)),
    }
}

pub fn leaves(node: &Node, out: &mut Vec<String>) {
    match node {
        Node::Pane { pane } => out.push(pane.clone()),
        Node::Split { children, .. } => children.iter().for_each(|c| leaves(c, out)),
    }
}

fn normalize(ratios: &mut [f32]) {
    let sum: f32 = ratios.iter().sum();
    if sum <= 0.0 || !sum.is_finite() {
        let n = ratios.len().max(1) as f32;
        ratios.iter_mut().for_each(|r| *r = 1.0 / n);
    } else {
        ratios.iter_mut().for_each(|r| *r /= sum);
    }
}

/// Split `target` and put `new` on the `dir` side of it. `ratio` = share of the new pane.
/// Returns false if `target` is not in the tree.
pub fn split(root: &mut Node, target: &str, new: &str, dir: Direction, ratio: f32) -> bool {
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.1, 0.9)
    } else {
        0.5
    };
    let (axis, after) = match dir {
        Direction::Right => (SplitDir::Row, true),
        Direction::Left => (SplitDir::Row, false),
        Direction::Below => (SplitDir::Column, true),
        Direction::Above => (SplitDir::Column, false),
    };
    split_rec(root, target, new, axis, after, ratio)
}

fn split_rec(
    node: &mut Node,
    target: &str,
    new: &str,
    axis: SplitDir,
    after: bool,
    ratio: f32,
) -> bool {
    match node {
        Node::Pane { pane } => {
            if pane != target {
                return false;
            }
            let old = leaf(pane);
            let fresh = leaf(new);
            let (children, ratios) = if after {
                (vec![old, fresh], vec![1.0 - ratio, ratio])
            } else {
                (vec![fresh, old], vec![ratio, 1.0 - ratio])
            };
            *node = Node::Split {
                split: axis,
                ratios,
                children,
            };
            true
        }
        Node::Split {
            split,
            ratios,
            children,
        } => {
            if *split == axis
                && let Some(i) = children
                    .iter()
                    .position(|c| matches!(c, Node::Pane { pane } if pane == target))
            {
                let r = ratios.get(i).copied().unwrap_or(0.0);
                let at = if after { i + 1 } else { i };
                if let Some(slot) = ratios.get_mut(i) {
                    *slot = r * (1.0 - ratio);
                }
                ratios.insert(at, r * ratio);
                children.insert(at, leaf(new));
                normalize(ratios);
                return true;
            }
            children
                .iter_mut()
                .any(|c| split_rec(c, target, new, axis, after, ratio))
        }
    }
}

/// Remove `target`; collapses single-child splits and flattens same-axis nesting.
/// Returns the new root, or `None` when the tree is empty.
pub fn remove(root: Node, target: &str) -> Option<Node> {
    match root {
        Node::Pane { ref pane } => {
            if pane == target {
                None
            } else {
                Some(root)
            }
        }
        Node::Split {
            split,
            ratios,
            children,
        } => {
            let mut kept_children = Vec::with_capacity(children.len());
            let mut kept_ratios = Vec::with_capacity(children.len());
            for (i, c) in children.into_iter().enumerate() {
                if let Some(c) = remove(c, target) {
                    kept_children.push(c);
                    kept_ratios.push(ratios.get(i).copied().unwrap_or(0.0));
                }
            }
            match kept_children.len() {
                0 => None,
                1 => kept_children.pop(),
                _ => {
                    // Flatten children that became same-axis splits.
                    let mut fc = Vec::with_capacity(kept_children.len());
                    let mut fr = Vec::with_capacity(kept_children.len());
                    for (c, r) in kept_children.into_iter().zip(kept_ratios) {
                        match c {
                            Node::Split {
                                split: s,
                                ratios: cr,
                                children: cc,
                            } if s == split => {
                                let sum: f32 = cr.iter().sum::<f32>().max(EPS);
                                for (gc, gr) in cc.into_iter().zip(cr) {
                                    fc.push(gc);
                                    fr.push(r * gr / sum);
                                }
                            }
                            other => {
                                fc.push(other);
                                fr.push(r);
                            }
                        }
                    }
                    normalize(&mut fr);
                    Some(Node::Split {
                        split,
                        ratios: fr,
                        children: fc,
                    })
                }
            }
        }
    }
}

/// Two panes change places; the splits and their ratios stay.
pub fn swap(root: &mut Node, a: &str, b: &str) {
    match root {
        Node::Pane { pane } if pane == a => *pane = b.to_owned(),
        Node::Pane { pane } if pane == b => *pane = a.to_owned(),
        Node::Pane { .. } => {}
        Node::Split { children, .. } => children.iter_mut().for_each(|c| swap(c, a, b)),
    }
}

/// Rectangles of every leaf in the unit square.
pub fn rects(root: &Node) -> Vec<(String, Rect)> {
    let mut out = Vec::new();
    rects_rec(
        root,
        Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        },
        &mut out,
    );
    out
}

fn rects_rec(node: &Node, r: Rect, out: &mut Vec<(String, Rect)>) {
    match node {
        Node::Pane { pane } => out.push((pane.clone(), r)),
        Node::Split {
            split,
            ratios,
            children,
        } => {
            let mut off = 0.0;
            for (i, c) in children.iter().enumerate() {
                let share = ratios.get(i).copied().unwrap_or(0.0);
                let cr = match split {
                    SplitDir::Row => Rect {
                        x: r.x + off * r.w,
                        y: r.y,
                        w: share * r.w,
                        h: r.h,
                    },
                    SplitDir::Column => Rect {
                        x: r.x,
                        y: r.y + off * r.h,
                        w: r.w,
                        h: share * r.h,
                    },
                };
                off += share;
                rects_rec(c, cr, out);
            }
        }
    }
}

/// The pane whose rect contains point (x, y).
pub fn pane_at(root: &Node, x: f32, y: f32) -> Option<String> {
    rects(root)
        .into_iter()
        .find(|(_, r)| {
            x >= r.x - EPS && x <= r.x + r.w + EPS && y >= r.y - EPS && y <= r.y + r.h + EPS
        })
        .map(|(p, _)| p)
}

/// Neighbouring pane of `from` in `dir`, chosen by geometry (closest edge, then largest overlap).
pub fn neighbor(root: &Node, from: &str, dir: Dir4) -> Option<String> {
    let all = rects(root);
    let r = all.iter().find(|(p, _)| p == from)?.1;
    let mut best: Option<(f32, f32, String)> = None;
    for (p, c) in &all {
        if p == from {
            continue;
        }
        let (gap, overlap) = match dir {
            Dir4::Right => (c.x - (r.x + r.w), overlap(r.y, r.h, c.y, c.h)),
            Dir4::Left => (r.x - (c.x + c.w), overlap(r.y, r.h, c.y, c.h)),
            Dir4::Down => (c.y - (r.y + r.h), overlap(r.x, r.w, c.x, c.w)),
            Dir4::Up => (r.y - (c.y + c.h), overlap(r.x, r.w, c.x, c.w)),
        };
        if gap < -EPS || overlap <= EPS {
            continue;
        }
        let better = match &best {
            None => true,
            Some((bg, bo, _)) => gap < bg - EPS || ((gap - bg).abs() <= EPS && overlap > *bo + EPS),
        };
        if better {
            best = Some((gap, overlap, p.clone()));
        }
    }
    best.map(|b| b.2)
}

fn overlap(a: f32, al: f32, b: f32, bl: f32) -> f32 {
    ((a + al).min(b + bl) - a.max(b)).max(0.0)
}

#[derive(PartialEq)]
enum Res {
    NotHere,
    Pending,
    Done,
}

/// Move the divider nearest to `target` in `dir` by `amount` (fraction of that split).
/// Prefers the divider on the `dir` side (target grows); falls back to the opposite one.
pub fn resize(root: &mut Node, target: &str, dir: Dir4, amount: f32) -> bool {
    if !amount.is_finite() || amount <= 0.0 {
        return false;
    }
    resize_rec(root, target, dir, amount, true) == Res::Done
        || resize_rec(root, target, dir, amount, false) == Res::Done
}

fn resize_rec(node: &mut Node, target: &str, dir: Dir4, a: f32, grow: bool) -> Res {
    match node {
        Node::Pane { pane } => {
            if pane == target {
                Res::Pending
            } else {
                Res::NotHere
            }
        }
        Node::Split {
            split,
            ratios,
            children,
        } => {
            for i in 0..children.len() {
                match resize_rec(&mut children[i], target, dir, a, grow) {
                    Res::NotHere => continue,
                    Res::Done => return Res::Done,
                    Res::Pending => {
                        if *split != dir.axis() || ratios.len() != children.len() {
                            return Res::Pending;
                        }
                        // Divider between (lo, lo+1); `+` means it moves forward (right/down).
                        let pick = match (dir.forward(), grow) {
                            (true, true) => (i + 1 < children.len()).then_some((i, true)),
                            (false, true) => (i > 0).then(|| (i - 1, false)),
                            (true, false) => (i > 0).then(|| (i - 1, true)),
                            (false, false) => (i + 1 < children.len()).then_some((i, false)),
                        };
                        let Some((lo, fwd)) = pick else {
                            return Res::Pending;
                        };
                        let (grow_i, shrink_i) = if fwd { (lo, lo + 1) } else { (lo + 1, lo) };
                        let eff = a.min(ratios[shrink_i] - MIN_RATIO);
                        if eff <= 0.0 {
                            return Res::Done;
                        }
                        ratios[grow_i] += eff;
                        ratios[shrink_i] -= eff;
                        return Res::Done;
                    }
                }
            }
            Res::NotHere
        }
    }
}

/// Set the ratios of the split at `path` (child indexes from the root).
pub fn set_ratios(root: &mut Node, path: &[usize], new: &[f32]) -> Result<(), &'static str> {
    let mut node = root;
    for &i in path {
        match node {
            Node::Split { children, .. } => {
                node = children.get_mut(i).ok_or("path out of range")?
            }
            Node::Pane { .. } => return Err("path goes through a pane"),
        }
    }
    match node {
        Node::Split {
            ratios, children, ..
        } => {
            if new.len() != children.len() {
                return Err("ratios length does not match children");
            }
            if new.iter().any(|r| !r.is_finite() || *r <= 0.0) {
                return Err("ratios must be positive");
            }
            let mut v = new.to_vec();
            normalize(&mut v);
            *ratios = v;
            Ok(())
        }
        Node::Pane { .. } => Err("path points at a pane"),
    }
}

/// Repair a tree loaded from disk: fix ratio lengths and sums, collapse degenerate splits.
pub fn sanitize(node: Node) -> Option<Node> {
    match node {
        Node::Pane { .. } => Some(node),
        Node::Split {
            split,
            ratios,
            children,
        } => {
            let n = children.len();
            let mut c: Vec<Node> = Vec::with_capacity(n);
            let mut r: Vec<f32> = Vec::with_capacity(n);
            for (i, ch) in children.into_iter().enumerate() {
                if let Some(ch) = sanitize(ch) {
                    c.push(ch);
                    let v = ratios.get(i).copied().unwrap_or(0.0);
                    r.push(if v.is_finite() && v > 0.0 {
                        v
                    } else {
                        1.0 / n as f32
                    });
                }
            }
            match c.len() {
                0 => None,
                1 => c.pop(),
                _ => {
                    normalize(&mut r);
                    Some(Node::Split {
                        split,
                        ratios: r,
                        children: c,
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: &Node) -> Vec<String> {
        let mut v = Vec::new();
        leaves(n, &mut v);
        v
    }

    fn sum_ok(n: &Node) -> bool {
        match n {
            Node::Pane { .. } => true,
            Node::Split {
                ratios, children, ..
            } => {
                (ratios.iter().sum::<f32>() - 1.0).abs() < 1e-3
                    && ratios.len() == children.len()
                    && children.iter().all(sum_ok)
            }
        }
    }

    #[test]
    fn swap_keeps_the_shape() {
        let mut t = leaf("p1");
        assert!(split(&mut t, "p1", "p2", Direction::Right, 0.3));
        assert!(split(&mut t, "p2", "p3", Direction::Below, 0.5));
        let before = rects(&t);
        swap(&mut t, "p1", "p3");
        assert_eq!(ids(&t), ["p3", "p2", "p1"]);
        let shape = |v: Vec<(String, Rect)>| v.into_iter().map(|x| x.1).collect::<Vec<_>>();
        assert_eq!(shape(rects(&t)), shape(before));
    }

    #[test]
    fn split_four_directions() {
        let mut t = leaf("p1");
        assert!(split(&mut t, "p1", "p2", Direction::Right, 0.5));
        assert!(split(&mut t, "p2", "p3", Direction::Right, 0.5)); // same axis: flat insert
        assert_eq!(ids(&t), ["p1", "p2", "p3"]);
        match &t {
            Node::Split { split, ratios, .. } => {
                assert_eq!(*split, SplitDir::Row);
                assert!((ratios[0] - 0.5).abs() < 1e-5 && (ratios[1] - 0.25).abs() < 1e-5);
            }
            _ => panic!(),
        }
        assert!(split(&mut t, "p1", "p0", Direction::Left, 0.5));
        assert_eq!(ids(&t), ["p0", "p1", "p2", "p3"]);
        assert!(split(&mut t, "p2", "p4", Direction::Below, 0.5));
        assert!(split(&mut t, "p2", "p5", Direction::Above, 0.5));
        assert_eq!(ids(&t), ["p0", "p1", "p5", "p2", "p4", "p3"]);
        assert!(sum_ok(&t));
        assert!(!split(&mut t, "nope", "p9", Direction::Right, 0.5));
    }

    #[test]
    fn remove_collapses_and_flattens() {
        let mut t = leaf("p1");
        split(&mut t, "p1", "p2", Direction::Right, 0.5);
        split(&mut t, "p2", "p3", Direction::Below, 0.5);
        // row[p1, column[p2, p3]] -> remove p2 -> row[p1, p3]
        let t = remove(t, "p2").unwrap();
        assert_eq!(ids(&t), ["p1", "p3"]);
        match &t {
            Node::Split {
                split, children, ..
            } => {
                assert_eq!(*split, SplitDir::Row);
                assert!(children.iter().all(|c| matches!(c, Node::Pane { .. })));
            }
            _ => panic!(),
        }
        // row[p1, column[p3, row[p4, p5]]] remove p3 -> row[p1, p4, p5] flattened.
        let mut t = t;
        split(&mut t, "p3", "p4", Direction::Below, 0.5);
        split(&mut t, "p4", "p5", Direction::Right, 0.5);
        let t = remove(t, "p3").unwrap();
        assert_eq!(ids(&t), ["p1", "p4", "p5"]);
        assert!(matches!(&t, Node::Split { children, .. } if children.len() == 3));
        assert!(sum_ok(&t));
        let t = remove(remove(t, "p1").unwrap(), "p4").unwrap();
        assert_eq!(t, leaf("p5"));
        assert!(remove(t, "p5").is_none());
    }

    #[test]
    fn neighbors_by_geometry() {
        // p1 | (p2 / p3)
        let mut t = leaf("p1");
        split(&mut t, "p1", "p2", Direction::Right, 0.5);
        split(&mut t, "p2", "p3", Direction::Below, 0.5);
        assert_eq!(neighbor(&t, "p1", Dir4::Right).as_deref(), Some("p2"));
        assert_eq!(neighbor(&t, "p3", Dir4::Left).as_deref(), Some("p1"));
        assert_eq!(neighbor(&t, "p2", Dir4::Down).as_deref(), Some("p3"));
        assert_eq!(neighbor(&t, "p3", Dir4::Up).as_deref(), Some("p2"));
        assert_eq!(neighbor(&t, "p1", Dir4::Left), None);
        assert_eq!(neighbor(&t, "p2", Dir4::Right), None);
        assert_eq!(pane_at(&t, 0.75, 0.9).as_deref(), Some("p3"));
    }

    #[test]
    fn resize_moves_nearest_divider() {
        let mut t = leaf("p1");
        split(&mut t, "p1", "p2", Direction::Right, 0.5);
        assert!(resize(&mut t, "p1", Dir4::Right, 0.1));
        let r = |t: &Node| match t {
            Node::Split { ratios, .. } => ratios.clone(),
            _ => vec![],
        };
        assert!((r(&t)[0] - 0.6).abs() < 1e-5);
        // p2 has no right neighbour: falls back to moving its left divider right (p2 shrinks).
        assert!(resize(&mut t, "p2", Dir4::Right, 0.1));
        assert!((r(&t)[0] - 0.7).abs() < 1e-5);
        assert!(resize(&mut t, "p2", Dir4::Left, 0.2));
        assert!((r(&t)[0] - 0.5).abs() < 1e-5);
        // Clamped at MIN_RATIO.
        assert!(resize(&mut t, "p1", Dir4::Right, 5.0));
        assert!((r(&t)[1] - MIN_RATIO).abs() < 1e-5);
        // No vertical split: nothing to do.
        assert!(!resize(&mut t, "p1", Dir4::Up, 0.1));
        assert!(sum_ok(&t));
    }

    #[test]
    fn ratios_by_path() {
        let mut t = leaf("p1");
        split(&mut t, "p1", "p2", Direction::Right, 0.5);
        split(&mut t, "p2", "p3", Direction::Below, 0.5);
        assert!(set_ratios(&mut t, &[1], &[1.0, 3.0]).is_ok());
        match &t {
            Node::Split { children, .. } => match &children[1] {
                Node::Split { ratios, .. } => assert!((ratios[1] - 0.75).abs() < 1e-5),
                _ => panic!(),
            },
            _ => panic!(),
        }
        assert!(set_ratios(&mut t, &[0], &[0.5, 0.5]).is_err());
        assert!(set_ratios(&mut t, &[], &[1.0]).is_err());
        assert!(set_ratios(&mut t, &[], &[-1.0, 2.0]).is_err());
        assert!(set_ratios(&mut t, &[7], &[1.0, 1.0]).is_err());
    }

    #[test]
    fn sanitize_fixes_bad_trees() {
        let bad = Node::Split {
            split: SplitDir::Row,
            ratios: vec![f32::NAN],
            children: vec![leaf("p1"), leaf("p2")],
        };
        let t = sanitize(bad).unwrap();
        assert!(sum_ok(&t));
        let empty = Node::Split {
            split: SplitDir::Row,
            ratios: vec![],
            children: vec![],
        };
        assert!(sanitize(empty).is_none());
    }
}
