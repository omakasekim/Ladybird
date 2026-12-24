//! Multiplayer presence: tiny initials badges in a pane's top-right corner for the *other*
//! clients attached to (or focused on) that pane. Quiet by design: muted fill, small text,
//! the accent only as a hairline border for clients that can type (owner / controller).

use super::style::RectExt;
use crate::model::{Presence, PresenceClient};
use crate::theme::Resolved;
use crate::ui::{Painter, Rect, Weight};

/// Badge height and minimum width (logical px).
pub const BADGE_H: f32 = 16.0;
pub const BADGE_FONT: f32 = 9.5;
/// Gap between badges, and inset from the pane's top-right corner.
pub const GAP: f32 = 4.0;
pub const INSET: f32 = 6.0;
/// At most this many badges, then a "+N" chip.
pub const MAX_BADGES: usize = 3;

/// Parse a `presence` event's data into the client list (unknown or malformed entries are skipped).
pub fn parse_clients(data: &serde_json::Value) -> Vec<PresenceClient> {
    data.get("clients")
        .and_then(|c| c.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|c| serde_json::from_value::<PresenceClient>(c.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// 1-2 uppercase letters: "alice" → "A", "bob smith" → "BS", "" → "?".
pub fn initials(name: &str) -> String {
    let s: String = name
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.' | '@'))
        .filter_map(|w| w.chars().find(|c| c.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if s.is_empty() { "?".into() } else { s }
}

fn display_name(c: &PresenceClient) -> &str {
    if !c.name.is_empty() {
        &c.name
    } else {
        c.label.as_deref().unwrap_or("")
    }
}

/// Other clients on `pane` (attached or focused), excluding our own connection, sorted by conn id.
pub fn others_on<'a>(pr: &'a Presence, pane: &str) -> Vec<&'a PresenceClient> {
    let mut v: Vec<&PresenceClient> = pr
        .clients
        .iter()
        .filter(|c| Some(c.conn) != pr.own)
        .filter(|c| c.focus.as_deref() == Some(pane) || c.panes.iter().any(|p| p == pane))
        .collect();
    v.sort_by_key(|c| c.conn);
    v.dedup_by_key(|c| c.conn);
    v
}

/// Draw the badges for `pane_id` inside `pane` (logical px). Returns how many clients were shown
/// (badges plus those folded into "+N").
pub fn draw(p: &mut dyn Painter, t: &Resolved, pane: Rect, pane_id: &str, pr: &Presence) -> usize {
    let others = others_on(pr, pane_id);
    if others.is_empty() || pane.w < 4.0 * BADGE_H || pane.h < 2.0 * BADGE_H {
        return others.len();
    }
    let mut labels: Vec<(String, bool)> = others
        .iter()
        .take(MAX_BADGES)
        .map(|c| (initials(display_name(c)), c.role != "viewer"))
        .collect();
    if others.len() > MAX_BADGES {
        labels.push((format!("+{}", others.len() - MAX_BADGES), false));
    }
    // Lay out right to left so the first client sits in the corner.
    let mut right = pane.right() - INSET;
    let y = pane.y + INSET;
    for (text, can_type) in &labels {
        let (tw, th) = p.measure(text, BADGE_FONT, Weight::Medium);
        let w = (tw + 8.0).max(BADGE_H).round();
        let r = Rect::new(right - w, y, w, BADGE_H);
        p.rect(r, BADGE_H / 2.0, t.surface2);
        let edge = if *can_type { t.text_muted } else { t.hairline };
        p.border(r, BADGE_H / 2.0, 1.0, edge);
        p.text(
            r.x + (w - tw) / 2.0,
            r.y + (BADGE_H - th) / 2.0,
            text,
            BADGE_FONT,
            Weight::Medium,
            t.text_muted,
        );
        right = r.x - GAP;
    }
    others.len()
}

#[cfg(test)]
mod tests {
    use super::super::testing::*;
    use super::*;
    use serde_json::json;

    fn client(
        conn: u64,
        name: &str,
        role: &str,
        panes: &[&str],
        focus: Option<&str>,
    ) -> PresenceClient {
        PresenceClient {
            conn,
            name: name.into(),
            role: role.into(),
            label: None,
            panes: panes.iter().map(|s| s.to_string()).collect(),
            focus: focus.map(Into::into),
            cursor: None,
        }
    }

    fn theme() -> Resolved {
        Resolved::from_theme(&fixture().theme)
    }

    const PANE: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 400.0,
        h: 300.0,
    };

    #[test]
    fn initials_derivation() {
        assert_eq!(initials("alice"), "A");
        assert_eq!(initials("bob smith"), "BS");
        assert_eq!(initials("  carol   ann  lee "), "CA");
        assert_eq!(initials("dave-ops"), "DO");
        assert_eq!(initials("émile"), "É");
        assert_eq!(initials(""), "?");
        assert_eq!(initials("---"), "?");
    }

    #[test]
    fn parses_presence_event_into_model() {
        let data = json!({ "clients": [
            { "conn": 3, "name": "alice", "role": "owner", "label": null,
              "panes": ["p1", "p2"], "focus": "p1", "cursor": [4, 7] },
            { "conn": 4, "name": "bob", "role": "viewer", "label": "bob",
              "panes": [], "focus": null, "cursor": null },
            { "conn": "bad" }
        ]});
        let v = parse_clients(&data);
        assert_eq!(v.len(), 2);
        assert_eq!(
            v[0],
            client(3, "alice", "owner", &["p1", "p2"], Some("p1")).with_cursor(4, 7)
        );
        assert_eq!(v[1].label.as_deref(), Some("bob"));
        assert_eq!(v[1].focus, None);
        assert!(parse_clients(&json!({})).is_empty());
    }

    impl PresenceClient {
        fn with_cursor(mut self, c: u32, r: u32) -> Self {
            self.cursor = Some((c, r));
            self
        }
    }

    #[test]
    fn badge_in_top_right_corner_and_own_excluded() {
        let pr = Presence {
            own: Some(1),
            clients: vec![
                client(1, "me myself", "owner", &["p1"], Some("p1")),
                client(2, "bob smith", "controller", &["p1"], None),
                client(5, "zed", "viewer", &["p9"], None),
            ],
            ..Default::default()
        };
        let mut rec = Recorder::default();
        let n = draw(&mut rec, &theme(), PANE, "p1", &pr);
        assert_eq!(n, 1);
        assert_eq!(rec.texts(), vec!["BS"]);
        assert!(!rec.has_text("MM") && !rec.has_text("Z"));
        let r = rec
            .ops
            .iter()
            .find_map(|o| match o {
                Op::Rect(r, ..) => Some(*r),
                _ => None,
            })
            .expect("badge rect");
        assert_eq!(r.right(), PANE.right() - INSET);
        assert_eq!(r.y, PANE.y + INSET);
        assert_eq!(r.h, BADGE_H);
        // Text sits inside the badge.
        let (tx, ty) = rec.text_pos("BS").expect("text");
        assert!(tx >= r.x && tx < r.right() && ty >= r.y && ty < r.bottom());
        // Who can type gets the stronger border.
        let t = theme();
        assert!(
            rec.ops
                .iter()
                .any(|o| matches!(o, Op::Border(_, _, _, c) if *c == t.text_muted))
        );
    }

    #[test]
    fn focus_alone_counts_and_viewer_border_is_muted() {
        let pr = Presence {
            own: None,
            clients: vec![client(7, "vera", "viewer", &[], Some("p2"))],
            ..Default::default()
        };
        let mut rec = Recorder::default();
        assert_eq!(draw(&mut rec, &theme(), PANE, "p2", &pr), 1);
        assert_eq!(rec.texts(), vec!["V"]);
        let t = theme();
        assert!(
            rec.ops
                .iter()
                .any(|o| matches!(o, Op::Border(_, _, _, c) if *c == t.hairline))
        );
        assert!(
            !rec.ops
                .iter()
                .any(|o| matches!(o, Op::Border(_, _, _, c) if *c == t.text_muted))
        );
    }

    #[test]
    fn overflow_shows_plus_n() {
        let names = ["ann", "ben", "cat", "dan", "eve"];
        let pr = Presence {
            own: Some(99),
            clients: names
                .iter()
                .enumerate()
                .map(|(i, n)| client(i as u64 + 10, n, "viewer", &["p1"], None))
                .collect(),
            ..Default::default()
        };
        let mut rec = Recorder::default();
        assert_eq!(draw(&mut rec, &theme(), PANE, "p1", &pr), 5);
        assert_eq!(rec.texts(), vec!["A", "B", "C", "+2"]);
        // Right to left: first client in the corner, "+N" leftmost, no overlap.
        let rects: Vec<Rect> = rec
            .ops
            .iter()
            .filter_map(|o| match o {
                Op::Rect(r, ..) => Some(*r),
                _ => None,
            })
            .collect();
        assert_eq!(rects.len(), 4);
        assert_eq!(rects[0].right(), PANE.right() - INSET);
        for w in rects.windows(2) {
            assert!(w[1].right() + GAP <= w[0].x + 0.01);
        }
    }

    #[test]
    fn nothing_drawn_without_others_or_in_tiny_panes() {
        let mut rec = Recorder::default();
        assert_eq!(
            draw(&mut rec, &theme(), PANE, "p1", &Presence::default()),
            0
        );
        let pr = Presence {
            own: None,
            clients: vec![client(2, "bob", "owner", &["p1"], None)],
            ..Default::default()
        };
        draw(
            &mut rec,
            &theme(),
            Rect::new(0.0, 0.0, 30.0, 20.0),
            "p1",
            &pr,
        );
        assert!(rec.ops.is_empty());
    }
}
