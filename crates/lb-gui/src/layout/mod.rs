//! Pane layout math for a tab's split tree.

use crate::ui::Rect;
use lb_proto::model::{Direction, Node, SplitDir, Tab};

#[derive(Clone, Debug, PartialEq)]
pub struct PaneRect {
    pub pane: String,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    /// The visible hairline (thickness `div` px across the split axis).
    pub rect: Rect,
    /// Grab area: the hairline expanded by `grab` px on both sides across the split axis.
    pub hit: Rect,
    /// Path from the root to the split node (child indexes), as used by `pane.set_ratios { path }`.
    pub path: Vec<usize>,
    /// Divider sits between child `index` and `index + 1`.
    pub index: usize,
    pub dir: SplitDir,
    /// The split node's own rect (needed to convert a drag position into ratios).
    pub parent: Rect,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub panes: Vec<PaneRect>,
    pub dividers: Vec<Divider>,
}

/// Lay out `tab` inside `area`. All values are in physical pixels; every pane rect and divider has
/// integer (pixel-snapped) x/y/w/h. `div` = divider thickness in px (e.g. 1 or 2), `grab` = extra hit margin.
/// Child sizes come from `ratios` (normalise: if the length mismatches the children, any ratio is <=0/NaN,
/// or the sum is 0, use equal ratios; otherwise divide by the sum). Space for the dividers is taken out
/// first; rounding errors go to the last child so the children + dividers exactly fill the parent.
/// If `tab.zoomed` names a pane that exists in the tree, only that pane is returned filling `area`, no dividers.
/// Panes are listed in tree order (depth-first, left to right). Empty splits are skipped.
pub fn compute(tab: &Tab, area: Rect, div: f32, grab: f32) -> Layout {
    let area = snap_rect(area);
    let div = sanitize_px(div).round();
    let grab = sanitize_px(grab).round();

    if let Some(zoomed) = tab.zoomed.as_deref()
        && contains_pane(&tab.layout, zoomed)
    {
        return Layout {
            panes: vec![PaneRect {
                pane: zoomed.to_owned(),
                rect: area,
            }],
            dividers: Vec::new(),
        };
    }

    let mut layout = Layout::default();
    let mut path = Vec::new();
    layout_node(&tab.layout, area, div, grab, &mut path, &mut layout);
    layout
}

/// New ratios for the divider's parent split when the divider is dragged to `pos` (x for Row, y for Column,
/// absolute px). Only children `index` and `index+1` change; the others keep their size. Each child stays at
/// least `min_px` (if impossible, return the current ratios unchanged). Result sums to 1.0 (±1e-4).
pub fn drag(tab: &Tab, d: &Divider, pos: f32, div: f32, min_px: f32) -> Vec<f32> {
    let Some(Node::Split {
        ratios, children, ..
    }) = node_at(&tab.layout, &d.path)
    else {
        return Vec::new();
    };

    let n = children.len();
    let mut cur = normalize_ratios(ratios, n);
    if d.index + 1 >= n || !pos.is_finite() {
        return cur;
    }

    let (origin, total) = match d.dir {
        SplitDir::Row => (d.parent.x, d.parent.w),
        SplitDir::Column => (d.parent.y, d.parent.h),
    };
    let div = sanitize_px(div).round() as f64;
    let min_px = sanitize_px(min_px) as f64;
    let avail = total as f64 - div * (n - 1) as f64;
    if !avail.is_finite() || avail <= 0.0 {
        return cur;
    }

    let before_ratio: f64 = cur[..d.index].iter().map(|&r| r as f64).sum();
    let pair_ratio = cur[d.index] as f64 + cur[d.index + 1] as f64;
    let pair_px = avail * pair_ratio;
    if pair_px < 2.0 * min_px {
        return cur;
    }

    let child_start = origin as f64 + avail * before_ratio + div * d.index as f64;
    let new_size_i = (pos as f64 - child_start).clamp(min_px, pair_px - min_px);
    let new_r_i = (new_size_i / avail).clamp(0.0, pair_ratio);
    let new_r_next = pair_ratio - new_r_i;

    cur[d.index] = new_r_i as f32;
    cur[d.index + 1] = new_r_next as f32;
    cur
}

/// The pane to focus when moving from `from` in direction `dir` (Right/Left/Below=down/Above=up): among panes
/// whose rect lies strictly on that side and overlaps `from` on the perpendicular axis, pick the nearest edge
/// distance, ties broken by largest perpendicular overlap, then by tree order. None if there is none.
pub fn neighbor(layout: &Layout, from: &str, dir: Direction) -> Option<String> {
    let src = layout.panes.iter().find(|p| p.pane == from)?.rect;

    let mut best: Option<(&PaneRect, f32, f32)> = None;
    for cand in &layout.panes {
        if cand.pane == from {
            continue;
        }
        let c = cand.rect;
        let (edge_dist, perp_overlap) = match dir {
            Direction::Right => (c.x - (src.x + src.w), overlap(src.y, src.h, c.y, c.h)),
            Direction::Left => (src.x - (c.x + c.w), overlap(src.y, src.h, c.y, c.h)),
            Direction::Below => (c.y - (src.y + src.h), overlap(src.x, src.w, c.x, c.w)),
            Direction::Above => (src.y - (c.y + c.h), overlap(src.x, src.w, c.x, c.w)),
        };

        if edge_dist < 0.0 || perp_overlap <= 0.0 {
            continue;
        }

        let is_better = match best {
            None => true,
            Some((_, best_dist, best_overlap)) => {
                edge_dist < best_dist || (edge_dist == best_dist && perp_overlap > best_overlap)
            }
        };
        if is_better {
            best = Some((cand, edge_dist, perp_overlap));
        }
    }

    best.map(|(p, _, _)| p.pane.clone())
}

/// Terminal grid size for a pane rect: cols = floor((w - 2*pad_x)/cell_w), rows = floor((h - 2*pad_y)/cell_h),
/// each at least 1 (and at most u16::MAX).
pub fn grid(rect: Rect, cell_w: f32, cell_h: f32, pad_x: f32, pad_y: f32) -> (u16, u16) {
    (
        grid_axis(rect.w, pad_x, cell_w),
        grid_axis(rect.h, pad_y, cell_h),
    )
}

/// Which divider (index into layout.dividers) is under `p`, if any (uses `hit`).
pub fn divider_at(layout: &Layout, p: (f32, f32)) -> Option<usize> {
    layout.dividers.iter().position(|d| d.hit.contains(p))
}

/// Which pane is under `p`.
pub fn pane_at(layout: &Layout, p: (f32, f32)) -> Option<&str> {
    layout
        .panes
        .iter()
        .find(|pr| pr.rect.contains(p))
        .map(|pr| pr.pane.as_str())
}

fn layout_node(
    node: &Node,
    parent: Rect,
    div: f32,
    grab: f32,
    path: &mut Vec<usize>,
    out: &mut Layout,
) {
    match node {
        Node::Pane { pane } => {
            out.panes.push(PaneRect {
                pane: pane.clone(),
                rect: parent,
            });
        }
        Node::Split {
            split,
            ratios,
            children,
        } => {
            let n = children.len();
            if n == 0 {
                return;
            }
            let norm = normalize_ratios(ratios, n);
            let (origin, total) = match split {
                SplitDir::Row => (parent.x, parent.w),
                SplitDir::Column => (parent.y, parent.h),
            };
            let end = origin + total;
            let total_div = div * (n - 1) as f32;
            let avail = (total - total_div).max(0.0);

            let mut cursor = origin;
            let mut used = 0.0_f32;

            for (i, child) in children.iter().enumerate() {
                let is_last = i + 1 == n;
                let size = if is_last {
                    (avail - used).max(0.0)
                } else {
                    (avail * norm[i])
                        .round()
                        .clamp(0.0, (avail - used).max(0.0))
                };
                used += size;

                let child_rect = match split {
                    SplitDir::Row => Rect::new(cursor, parent.y, size, parent.h),
                    SplitDir::Column => Rect::new(parent.x, cursor, parent.w, size),
                };
                cursor += size;

                path.push(i);
                layout_node(child, child_rect, div, grab, path, out);
                path.pop();

                if !is_last {
                    let div_pos = cursor.min(end);
                    let div_size = div.min((end - div_pos).max(0.0));
                    let (rect, hit) = match split {
                        SplitDir::Row => (
                            Rect::new(div_pos, parent.y, div_size, parent.h),
                            Rect::new(div_pos - grab, parent.y, div_size + 2.0 * grab, parent.h),
                        ),
                        SplitDir::Column => (
                            Rect::new(parent.x, div_pos, parent.w, div_size),
                            Rect::new(parent.x, div_pos - grab, parent.w, div_size + 2.0 * grab),
                        ),
                    };
                    out.dividers.push(Divider {
                        rect,
                        hit,
                        path: path.clone(),
                        index: i,
                        dir: *split,
                        parent,
                    });
                    cursor = (div_pos + div_size).min(end);
                }
            }
        }
    }
}

fn normalize_ratios(ratios: &[f32], count: usize) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    if ratios.len() == count && ratios.iter().all(|&r| r.is_finite() && r > 0.0) {
        let sum: f64 = ratios.iter().map(|&r| r as f64).sum();
        if sum.is_finite() && sum > 0.0 {
            return ratios.iter().map(|&r| (r as f64 / sum) as f32).collect();
        }
    }
    vec![(1.0 / count as f64) as f32; count]
}

fn contains_pane(node: &Node, id: &str) -> bool {
    match node {
        Node::Pane { pane } => pane == id,
        Node::Split { children, .. } => children.iter().any(|c| contains_pane(c, id)),
    }
}

fn node_at<'a>(mut node: &'a Node, path: &[usize]) -> Option<&'a Node> {
    for &idx in path {
        match node {
            Node::Split { children, .. } => node = children.get(idx)?,
            Node::Pane { .. } => return None,
        }
    }
    Some(node)
}

fn snap_rect(r: Rect) -> Rect {
    let x = r.x.round();
    let y = r.y.round();
    let x2 = (r.x + r.w).round();
    let y2 = (r.y + r.h).round();
    Rect::new(x, y, (x2 - x).max(0.0), (y2 - y).max(0.0))
}

fn sanitize_px(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

fn overlap(a_start: f32, a_len: f32, b_start: f32, b_len: f32) -> f32 {
    (a_start + a_len).min(b_start + b_len) - a_start.max(b_start)
}

fn grid_axis(size: f32, pad: f32, cell: f32) -> u16 {
    if !size.is_finite() || !pad.is_finite() || !cell.is_finite() || cell <= 0.0 {
        return 1;
    }
    let avail = size - 2.0 * pad;
    if avail <= 0.0 {
        return 1;
    }
    let count = (avail / cell).floor();
    if !count.is_finite() || count < 1.0 {
        1
    } else if count >= u16::MAX as f32 {
        u16::MAX
    } else {
        count as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str) -> Node {
        Node::Pane {
            pane: id.to_owned(),
        }
    }

    fn split(dir: SplitDir, ratios: Vec<f32>, children: Vec<Node>) -> Node {
        Node::Split {
            split: dir,
            ratios,
            children,
        }
    }

    fn tab(layout: Node, zoomed: Option<&str>) -> Tab {
        Tab {
            id: "t1".to_owned(),
            title: "tab".to_owned(),
            layout,
            active_pane: None,
            zoomed: zoomed.map(str::to_owned),
        }
    }

    fn rect_area(r: Rect) -> f32 {
        r.w * r.h
    }

    fn rects_overlap(a: Rect, b: Rect) -> bool {
        let ox = overlap(a.x, a.w, b.x, b.w);
        let oy = overlap(a.y, a.h, b.y, b.h);
        ox > 0.0 && oy > 0.0
    }

    fn is_snapped(r: Rect) -> bool {
        r.x == r.x.round() && r.y == r.y.round() && r.w == r.w.round() && r.h == r.h.round()
    }

    #[test]
    fn single_pane_fills_area() {
        let area = Rect::new(10.0, 20.0, 800.0, 600.0);
        let l = compute(&tab(pane("p1"), None), area, 1.0, 3.0);
        assert_eq!(
            l.panes,
            vec![PaneRect {
                pane: "p1".to_owned(),
                rect: area,
            }]
        );
        assert!(l.dividers.is_empty());
    }

    #[test]
    fn row_50_50_in_1001_px_with_div_1() {
        let area = Rect::new(0.0, 0.0, 1001.0, 400.0);
        let t = tab(
            split(SplitDir::Row, vec![0.5, 0.5], vec![pane("a"), pane("b")]),
            None,
        );
        let l = compute(&t, area, 1.0, 3.0);
        assert_eq!(l.panes.len(), 2);
        assert_eq!(l.panes[0].rect, Rect::new(0.0, 0.0, 500.0, 400.0));
        assert_eq!(l.panes[1].rect, Rect::new(501.0, 0.0, 500.0, 400.0));
        assert_eq!(l.dividers.len(), 1);
        assert_eq!(l.dividers[0].rect, Rect::new(500.0, 0.0, 1.0, 400.0));
        assert_eq!(l.dividers[0].hit, Rect::new(497.0, 0.0, 7.0, 400.0));
        assert_eq!(l.dividers[0].path, Vec::<usize>::new());
        assert_eq!(l.dividers[0].index, 0);
        assert_eq!(l.dividers[0].dir, SplitDir::Row);
        assert_eq!(l.dividers[0].parent, area);
    }

    #[test]
    fn nested_three_level_tree_tiles_area_without_overlaps() {
        let tree = split(
            SplitDir::Column,
            vec![0.3, 0.7],
            vec![
                pane("p1"),
                split(
                    SplitDir::Row,
                    vec![0.2, 0.5, 0.3],
                    vec![
                        pane("p2"),
                        split(
                            SplitDir::Column,
                            vec![0.4, 0.6],
                            vec![pane("p3"), pane("p4")],
                        ),
                        pane("p5"),
                    ],
                ),
            ],
        );
        let area = Rect::new(13.0, 27.0, 1003.0, 777.0);
        let l = compute(&tab(tree, None), area, 2.0, 4.0);

        let names: Vec<&str> = l.panes.iter().map(|p| p.pane.as_str()).collect();
        assert_eq!(names, vec!["p1", "p2", "p3", "p4", "p5"]);

        let mut all: Vec<Rect> = l.panes.iter().map(|p| p.rect).collect();
        all.extend(l.dividers.iter().map(|d| d.rect));

        let mut total_area = 0.0_f32;
        for (i, &r) in all.iter().enumerate() {
            assert!(is_snapped(r), "rect not snapped: {r:?}");
            assert!(r.x >= area.x && r.y >= area.y);
            assert!(r.x + r.w <= area.x + area.w && r.y + r.h <= area.y + area.h);
            total_area += rect_area(r);
            for &other in &all[i + 1..] {
                assert!(!rects_overlap(r, other), "overlap: {r:?} vs {other:?}");
            }
        }
        assert_eq!(total_area, rect_area(area));
    }

    #[test]
    fn bad_ratios_fall_back_to_equal() {
        let area = Rect::new(0.0, 0.0, 602.0, 100.0);
        let expected = compute(
            &tab(
                split(
                    SplitDir::Row,
                    vec![1.0, 1.0, 1.0],
                    vec![pane("a"), pane("b"), pane("c")],
                ),
                None,
            ),
            area,
            1.0,
            2.0,
        );

        let bad_cases = vec![
            vec![0.0, 0.0, 0.0],
            vec![1.0, 2.0],
            vec![f32::NAN, 1.0, 1.0],
            vec![-1.0, 2.0, 2.0],
            vec![f32::INFINITY, 1.0, 1.0],
        ];
        for ratios in bad_cases {
            let l = compute(
                &tab(
                    split(
                        SplitDir::Row,
                        ratios.clone(),
                        vec![pane("a"), pane("b"), pane("c")],
                    ),
                    None,
                ),
                area,
                1.0,
                2.0,
            );
            assert_eq!(l, expected, "ratios {ratios:?} should fall back to equal");
        }
    }

    #[test]
    fn non_normalized_positive_ratios_are_normalized() {
        let area = Rect::new(0.0, 0.0, 401.0, 100.0);
        let t = tab(
            split(SplitDir::Row, vec![1.0, 3.0], vec![pane("a"), pane("b")]),
            None,
        );
        let l = compute(&t, area, 1.0, 0.0);
        assert_eq!(l.panes[0].rect.w, 100.0);
        assert_eq!(l.panes[1].rect.w, 300.0);
    }

    #[test]
    fn empty_splits_are_skipped() {
        let area = Rect::new(0.0, 0.0, 500.0, 300.0);
        let l = compute(
            &tab(split(SplitDir::Row, vec![], vec![]), None),
            area,
            1.0,
            3.0,
        );
        assert!(l.panes.is_empty());
        assert!(l.dividers.is_empty());
    }

    #[test]
    fn zoom_fills_area_when_pane_exists_and_ignores_missing() {
        let tree = split(SplitDir::Row, vec![0.5, 0.5], vec![pane("a"), pane("b")]);
        let area = Rect::new(5.0, 10.0, 500.0, 300.0);

        let zoomed = compute(&tab(tree.clone(), Some("b")), area, 1.0, 3.0);
        assert_eq!(
            zoomed.panes,
            vec![PaneRect {
                pane: "b".to_owned(),
                rect: area,
            }]
        );
        assert!(zoomed.dividers.is_empty());

        let missing = compute(&tab(tree.clone(), Some("nope")), area, 1.0, 3.0);
        let normal = compute(&tab(tree, None), area, 1.0, 3.0);
        assert_eq!(missing, normal);
    }

    #[test]
    fn divider_paths_and_indices_in_nested_tree() {
        let tree = split(
            SplitDir::Column,
            vec![0.5, 0.5],
            vec![
                pane("top"),
                split(SplitDir::Row, vec![0.5, 0.5], vec![pane("bl"), pane("br")]),
            ],
        );
        let area = Rect::new(0.0, 0.0, 401.0, 401.0);
        let l = compute(&tab(tree, None), area, 1.0, 2.0);
        assert_eq!(l.dividers.len(), 2);

        assert_eq!(l.dividers[0].path, Vec::<usize>::new());
        assert_eq!(l.dividers[0].index, 0);
        assert_eq!(l.dividers[0].dir, SplitDir::Column);
        assert_eq!(l.dividers[0].parent, area);

        assert_eq!(l.dividers[1].path, vec![1]);
        assert_eq!(l.dividers[1].index, 0);
        assert_eq!(l.dividers[1].dir, SplitDir::Row);
        assert_eq!(l.dividers[1].parent, Rect::new(0.0, 201.0, 401.0, 200.0));
    }

    #[test]
    fn drag_clamps_at_min_px_and_preserves_other_children() {
        let tree = split(
            SplitDir::Row,
            vec![0.25, 0.5, 0.25],
            vec![pane("a"), pane("b"), pane("c")],
        );
        let t = tab(tree, None);
        let area = Rect::new(0.0, 0.0, 1002.0, 500.0); // avail = 1000
        let l = compute(&t, area, 1.0, 3.0);

        // Normal drag on divider 0 (between a and b).
        let r = drag(&t, &l.dividers[0], 100.0, 1.0, 50.0);
        assert_eq!(r.len(), 3);
        assert!((r[0] - 0.1).abs() < 1e-4);
        assert!((r[1] - 0.65).abs() < 1e-4);
        assert!((r[2] - 0.25).abs() < 1e-6);
        assert!((r.iter().sum::<f32>() - 1.0).abs() < 1e-4);

        // Clamp left.
        let r_left = drag(&t, &l.dividers[0], -50.0, 1.0, 100.0);
        assert!((r_left[0] - 0.1).abs() < 1e-4);
        assert!((r_left[1] - 0.65).abs() < 1e-4);
        assert!((r_left[2] - 0.25).abs() < 1e-6);

        // Clamp right (keeps b >= 100, c untouched).
        let r_right = drag(&t, &l.dividers[0], 999.0, 1.0, 100.0);
        assert!((r_right[0] - 0.65).abs() < 1e-4);
        assert!((r_right[1] - 0.1).abs() < 1e-4);
        assert!((r_right[2] - 0.25).abs() < 1e-6);

        // Drag divider 1 leaves child 0 untouched.
        let r_d1 = drag(&t, &l.dividers[1], 851.0, 1.0, 50.0);
        assert!((r_d1[0] - 0.25).abs() < 1e-6);
        assert!((r_d1[1] - 0.6).abs() < 1e-4);
        assert!((r_d1[2] - 0.15).abs() < 1e-4);
        assert!((r_d1.iter().sum::<f32>() - 1.0).abs() < 1e-4);

        // Impossible min_px returns current normalized ratios unchanged.
        let r_imp = drag(&t, &l.dividers[0], 400.0, 1.0, 400.0);
        assert_eq!(r_imp, vec![0.25, 0.5, 0.25]);
    }

    #[test]
    fn neighbor_in_2x2_grid_all_directions_and_edges() {
        let tree = split(
            SplitDir::Column,
            vec![0.5, 0.5],
            vec![
                split(SplitDir::Row, vec![0.5, 0.5], vec![pane("tl"), pane("tr")]),
                split(SplitDir::Row, vec![0.5, 0.5], vec![pane("bl"), pane("br")]),
            ],
        );
        let l = compute(
            &tab(tree, None),
            Rect::new(0.0, 0.0, 201.0, 201.0),
            1.0,
            2.0,
        );

        assert_eq!(neighbor(&l, "tl", Direction::Right).as_deref(), Some("tr"));
        assert_eq!(neighbor(&l, "tl", Direction::Below).as_deref(), Some("bl"));
        assert_eq!(neighbor(&l, "tl", Direction::Left), None);
        assert_eq!(neighbor(&l, "tl", Direction::Above), None);

        assert_eq!(neighbor(&l, "tr", Direction::Left).as_deref(), Some("tl"));
        assert_eq!(neighbor(&l, "tr", Direction::Below).as_deref(), Some("br"));
        assert_eq!(neighbor(&l, "tr", Direction::Right), None);
        assert_eq!(neighbor(&l, "tr", Direction::Above), None);

        assert_eq!(neighbor(&l, "bl", Direction::Right).as_deref(), Some("br"));
        assert_eq!(neighbor(&l, "bl", Direction::Above).as_deref(), Some("tl"));
        assert_eq!(neighbor(&l, "bl", Direction::Left), None);
        assert_eq!(neighbor(&l, "bl", Direction::Below), None);

        assert_eq!(neighbor(&l, "br", Direction::Left).as_deref(), Some("bl"));
        assert_eq!(neighbor(&l, "br", Direction::Above).as_deref(), Some("tr"));
        assert_eq!(neighbor(&l, "br", Direction::Right), None);
        assert_eq!(neighbor(&l, "br", Direction::Below), None);

        assert_eq!(neighbor(&l, "missing", Direction::Right), None);
    }

    #[test]
    fn neighbor_tie_breaks_by_overlap_then_tree_order() {
        let l = Layout {
            panes: vec![
                PaneRect {
                    pane: "left".to_owned(),
                    rect: Rect::new(0.0, 0.0, 100.0, 100.0),
                },
                PaneRect {
                    pane: "small".to_owned(),
                    rect: Rect::new(101.0, 0.0, 100.0, 30.0),
                },
                PaneRect {
                    pane: "big".to_owned(),
                    rect: Rect::new(101.0, 31.0, 100.0, 69.0),
                },
            ],
            dividers: Vec::new(),
        };
        assert_eq!(
            neighbor(&l, "left", Direction::Right).as_deref(),
            Some("big")
        );

        let tied = Layout {
            panes: vec![
                PaneRect {
                    pane: "left".to_owned(),
                    rect: Rect::new(0.0, 0.0, 100.0, 100.0),
                },
                PaneRect {
                    pane: "first".to_owned(),
                    rect: Rect::new(101.0, 0.0, 100.0, 49.0),
                },
                PaneRect {
                    pane: "second".to_owned(),
                    rect: Rect::new(101.0, 51.0, 100.0, 49.0),
                },
            ],
            dividers: Vec::new(),
        };
        assert_eq!(
            neighbor(&tied, "left", Direction::Right).as_deref(),
            Some("first")
        );
    }

    #[test]
    fn grid_rounding_and_minimum_and_max() {
        assert_eq!(
            grid(Rect::new(0.0, 0.0, 100.0, 50.0), 10.0, 20.0, 5.0, 5.0),
            (9, 2)
        );
        assert_eq!(
            grid(Rect::new(0.0, 0.0, 99.9, 49.9), 10.0, 20.0, 5.0, 5.0),
            (8, 1)
        );
        assert_eq!(
            grid(Rect::new(0.0, 0.0, 5.0, 5.0), 10.0, 20.0, 5.0, 5.0),
            (1, 1)
        );
        assert_eq!(
            grid(Rect::new(0.0, 0.0, 0.0, 0.0), 0.0, -5.0, 0.0, 0.0),
            (1, 1)
        );
        assert_eq!(
            grid(
                Rect::new(0.0, 0.0, 1_000_000.0, 1_000_000.0),
                1.0,
                1.0,
                0.0,
                0.0
            ),
            (u16::MAX, u16::MAX)
        );
    }

    #[test]
    fn divider_at_and_pane_at() {
        let tree = split(SplitDir::Row, vec![0.5, 0.5], vec![pane("a"), pane("b")]);
        let l = compute(
            &tab(tree, None),
            Rect::new(0.0, 0.0, 1001.0, 200.0),
            1.0,
            3.0,
        );

        assert_eq!(divider_at(&l, (500.0, 100.0)), Some(0));
        assert_eq!(divider_at(&l, (497.0, 0.0)), Some(0));
        assert_eq!(divider_at(&l, (503.9, 199.9)), Some(0));
        assert_eq!(divider_at(&l, (496.9, 100.0)), None);
        assert_eq!(divider_at(&l, (504.0, 100.0)), None);

        assert_eq!(pane_at(&l, (0.0, 0.0)), Some("a"));
        assert_eq!(pane_at(&l, (499.9, 199.9)), Some("a"));
        assert_eq!(pane_at(&l, (500.0, 100.0)), None);
        assert_eq!(pane_at(&l, (501.0, 0.0)), Some("b"));
        assert_eq!(pane_at(&l, (1001.0, 0.0)), None);
    }
}
