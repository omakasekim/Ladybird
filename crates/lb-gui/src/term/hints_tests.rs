//! Quick select on real `lb_term::Terminal` content, label assignment and the overlay.

use super::*;
use crate::chrome::testing::{Op, Recorder};
use serde_json::json;
use std::collections::HashSet;

fn term(cols: u16, rows: u16, bytes: &str) -> Terminal {
    let mut t = Terminal::new(cols, rows, 1000);
    t.set_replies(false);
    t.feed(bytes.as_bytes());
    t
}

fn texts(f: &[Found]) -> Vec<(&str, &str)> {
    f.iter().map(|x| (x.kind.name(), x.text.as_str())).collect()
}

#[test]
fn finds_every_builtin_kind() {
    let screen = "see https://example.com/a?b=1 and src/main.rs:42:7\r\n\
                  commit 3f2a9c1d merged; id 123e4567-e89b-12d3-a456-426614174000\r\n\
                  host 192.168.1.20 v6 fe80::1:2 port 10.0.0.1:8080 took 1500 ms\r\n";
    let t = term(80, 6, screen);
    let found = find(&t, &Patterns::from_settings(None));
    let got = texts(&found);
    for want in [
        ("url", "https://example.com/a?b=1"),
        ("path", "src/main.rs:42:7"),
        ("hash", "3f2a9c1d"),
        ("uuid", "123e4567-e89b-12d3-a456-426614174000"),
        ("ip", "192.168.1.20"),
        ("ip", "fe80::1:2"),
        ("url", "10.0.0.1:8080"),
        ("number", "1500"),
    ] {
        assert!(got.contains(&want), "missing {want:?} in {got:?}");
    }
    // The path keeps its line and column for opening.
    let p = found
        .iter()
        .find(|f| f.kind == Kind::Path)
        .map(|f| f.open.clone());
    assert_eq!(
        p,
        Some(Some(Open::File {
            path: "src/main.rs".into(),
            line: Some(42),
            col: Some(7),
        }))
    );
    // Overlaps resolve to one kind: the UUID's hex groups are not hashes or numbers.
    assert!(
        !got.iter()
            .any(|(k, s)| *k != "uuid" && s.starts_with("123e4567"))
    );
    assert!(!got.contains(&("number", "192.168")));
}

#[test]
fn rejects_lookalikes() {
    let t = term(
        80,
        4,
        "use std::fs; at 12:34:56 v1.2.3.4.5 deadbeef 1234567 ab 42\r\n",
    );
    let found = find(&t, &Patterns::from_settings(None));
    let got = texts(&found);
    assert!(!got.iter().any(|(k, _)| *k == "ip"), "{got:?}");
    // All letters or all digits: not a hash. Short numbers: not labelled.
    assert!(!got.iter().any(|(k, _)| *k == "hash"), "{got:?}");
    assert!(got.contains(&("number", "1234567")), "{got:?}");
    assert!(!got.iter().any(|(_, s)| *s == "42"), "{got:?}");
}

#[test]
fn wrapped_and_wide_cells_map_back_to_the_screen() {
    // 20 columns: Hangul before the URL shifts it by two cells per char; the URL wraps.
    let t = term(20, 4, "한글 https://example.com/long/path\r\n");
    let found = find(&t, &Patterns::from_settings(None));
    let url = found
        .iter()
        .find(|f| f.kind == Kind::Url)
        .expect("url found across the wrap");
    assert_eq!(url.text, "https://example.com/long/path");
    assert_eq!(url.start, (0, 5), "after 한(0,1) 글(2,3) and a space");
    assert_eq!(url.end, (1, 13));
}

#[test]
fn osc8_hyperlinks_win_and_file_urls_open_as_files() {
    let t = term(
        60,
        3,
        "\x1b]8;;https://ladybird.test/x\x1b\\click 1234567\x1b]8;;\x1b\\ \x1b]8;;file://host/tmp/a.txt\x1b\\a.txt\x1b]8;;\x1b\\",
    );
    let found = find(&t, &Patterns::from_settings(None));
    assert_eq!(
        texts(&found),
        vec![
            ("url", "https://ladybird.test/x"),
            ("url", "file://host/tmp/a.txt")
        ],
        "the number inside the hyperlink is not labelled separately"
    );
    assert_eq!(found[0].start, (0, 0));
    assert_eq!(found[0].end, (0, 12));
    assert_eq!(
        found[1].open,
        Some(Open::File {
            path: "/tmp/a.txt".into(),
            line: None,
            col: None
        })
    );
}

#[test]
fn settings_disable_kinds_and_add_user_patterns() {
    let settings = json!({
        "hint_kinds": ["url"],
        "hint_patterns": [
            { "name": "jira", "regex": "\\b([A-Z][A-Z0-9]+-\\d+)\\b", "open": "https://jira.test/browse/{0}" },
            { "name": "ticket", "regex": "#(\\d+)" },
            { "name": "bad", "regex": "(" },
            { "name": "empty", "regex": "x*" },
        ],
    });
    let pats = Patterns::from_settings(Some(&settings));
    assert_eq!(pats.errors.len(), 2, "{:?}", pats.errors);
    let t = term(
        80,
        3,
        "fix LB-1234 see #99 at src/a.rs:1 hash 3f2a9c1d https://x.test\r\n",
    );
    let found = find(&t, &pats);
    let got = texts(&found);
    assert_eq!(
        got,
        vec![
            ("user", "LB-1234"),
            ("user", "99"),
            ("url", "https://x.test"),
        ]
    );
    // Capture group 1 is what is copied; the open template gets it.
    assert_eq!(
        found[0].open,
        Some(Open::Url("https://jira.test/browse/LB-1234".into()))
    );
    assert_eq!(found[1].open, None);
    // `#99`: the label sits on the whole match.
    assert_eq!(found[1].start.1, 16);
}

#[test]
fn defaults_match_lb_config() {
    let names: Vec<&str> = [
        Kind::Url,
        Kind::Path,
        Kind::Uuid,
        Kind::Ip,
        Kind::Hash,
        Kind::Number,
    ]
    .iter()
    .map(|k| k.name())
    .collect();
    assert_eq!(names, lb_config::keyboard::HINT_KINDS);
    // The default settings turn every kind on.
    let cfg = lb_config::Config::defaults(lb_config::Platform::Other).to_result();
    let pats = Patterns::from_settings(Some(&cfg.settings));
    assert!(pats.url && pats.path);
    assert_eq!(pats.builtin.len(), 4);
    assert!(pats.user.is_empty() && pats.errors.is_empty());
}

fn found_with(texts: &[&str]) -> Vec<Found> {
    texts
        .iter()
        .enumerate()
        .map(|(i, s)| Found {
            kind: Kind::Number,
            start: (i, 0),
            end: (i, s.len() - 1),
            text: (*s).to_owned(),
            open: None,
        })
        .collect()
}

fn prefix_free(labels: &[&String]) -> bool {
    labels.iter().enumerate().all(|(i, a)| {
        labels
            .iter()
            .enumerate()
            .all(|(j, b)| i == j || !b.starts_with(a.as_str()))
    })
}

#[test]
fn labels_unique_prefix_free_stable_and_shared() {
    for n in [1usize, 5, 26, 27, 60, 200, 700] {
        let texts: Vec<String> = (0..n).map(|i| format!("{:04}", i + 100)).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let found = found_with(&refs);
        let labels = assign(&found);
        assert_eq!(labels.len(), n);
        let distinct: Vec<&String> = labels.iter().filter(|l| !l.is_empty()).collect();
        let set: HashSet<&String> = distinct.iter().copied().collect();
        assert_eq!(set.len(), distinct.len(), "n={n}: unique");
        assert!(prefix_free(&distinct), "n={n}: prefix-free");
        assert!(
            distinct
                .iter()
                .all(|l| l.chars().all(|c| c.is_ascii_lowercase())),
            "lowercase, so shift can mean open"
        );
        assert_eq!(labels, assign(&found), "n={n}: stable");
        // At most 26*26 labels; beyond that the oldest go without.
        assert_eq!(distinct.len(), n.min(676));
    }
    // The newest (bottom) target gets the first home-row letter.
    let found = found_with(&["1000", "2000", "3000"]);
    assert_eq!(assign(&found), vec!["d", "s", "a"]);
    // Identical text shares a label; a new target above leaves the bottom labels alone.
    let found = found_with(&["4242", "1000", "4242"]);
    let l = assign(&found);
    assert_eq!(l[0], l[2]);
    assert_ne!(l[0], l[1]);
    let more = found_with(&["9999", "4242", "1000", "4242"]);
    assert_eq!(&assign(&more)[1..], &l[..]);
}

#[test]
fn overlay_washes_targets_and_draws_matching_labels() {
    let th = Resolved::default();
    let f1 = Found {
        kind: Kind::Url,
        start: (0, 18),
        end: (1, 3),
        text: "https://example.com".into(),
        open: None,
    };
    let f2 = Found {
        kind: Kind::Number,
        start: (2, 0),
        end: (2, 3),
        text: "1500".into(),
        open: None,
    };
    let items = [(&f1, "a"), (&f2, "sd")];
    let mut p = Recorder::default();
    draw(&mut p, (10.0, 20.0), (8.0, 16.0), 20, &items, "", &th);
    let washes: Vec<Rect> = p
        .ops
        .iter()
        .filter_map(|o| match o {
            Op::Rect(r, rad, c) if *rad == 2.0 => {
                assert_eq!(c.0[..3], th.fg.0[..3], "no alarm");
                Some(*r)
            }
            _ => None,
        })
        .collect();
    // The wrapped URL: two segments (cols 18..19, then 0..3).
    assert_eq!(
        washes,
        vec![
            Rect::new(154.0, 20.0, 16.0, 16.0),
            Rect::new(10.0, 36.0, 32.0, 16.0),
            Rect::new(10.0, 52.0, 32.0, 16.0),
        ]
    );
    assert_eq!(p.texts(), vec!["a", "sd"]);
    // Typing "s" hides labels that no longer match and dims the typed part.
    let mut p = Recorder::default();
    draw(&mut p, (10.0, 20.0), (8.0, 16.0), 20, &items, "s", &th);
    assert_eq!(p.texts(), vec!["s", "d"]);
    // The pill.
    let mut p = Recorder::default();
    let r = draw_pill(
        &mut p,
        Rect::new(0.0, 0.0, 300.0, 100.0),
        "Type a label",
        &th,
    );
    assert!(r.x + r.w <= 300.0 && r.y + r.h <= 100.0 && r.y > 50.0);
    assert_eq!(p.texts(), vec!["Type a label"]);
}
