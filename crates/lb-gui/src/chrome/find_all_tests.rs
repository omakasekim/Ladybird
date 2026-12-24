use super::*;
use crate::chrome::Chrome;
use crate::chrome::testing::{Recorder, fixture};
use crate::ui::{Input, Mods};

struct T {
    c: Chrome,
    st: AppState,
    time: f64,
}

impl T {
    fn new() -> T {
        let mut st = fixture();
        st.overlays.find_all = true;
        T {
            c: Chrome::default(),
            st,
            time: 0.0,
        }
    }

    /// Lines numbered from `line` down, the newest first.
    fn give(&mut self, pane: &str, line: i64, texts: &[&str]) {
        let hits = texts.iter().enumerate().map(|(i, t)| {
            let a = t.find("hit").unwrap();
            FindHit {
                line: line - i as i64,
                text: (*t).into(),
                span: (a, a + 3),
            }
        });
        self.st.find_all.groups.push(FindGroup {
            server: "local".into(),
            pane: pane.into(),
            total: texts.len(),
            hits: hits.collect(),
        });
        self.st.find_all.generation += 1;
    }

    fn frame(&mut self, mut input: Input) -> (Recorder, Vec<Intent>) {
        self.time += 1.0;
        input.time = self.time;
        let mut rec = Recorder::default();
        let l = self.c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &self.st);
        let out = self.c.draw(&mut rec, &input, &self.st, &l);
        assert_eq!(rec.clip_depth, 0);
        (rec, out)
    }

    fn key(&mut self, k: Key) -> Vec<Intent> {
        let input = Input {
            keys: vec![k],
            ..Default::default()
        };
        self.frame(input).1
    }

    fn chosen(&mut self) -> (String, i64) {
        let out = self.key(Key::Enter);
        let go = out.into_iter().find_map(|i| match i {
            Intent::FindAllGo(t) => Some((t.pane, t.line)),
            _ => None,
        });
        go.expect("Enter goes there")
    }
}

#[test]
fn typing_and_the_toggles_search() {
    let mut t = T::new();
    let (rec, _) = t.frame(Input::default());
    assert!(rec.has_text(i18n::t(K::FindAllHint)));
    let (_, out) = t.frame(Input {
        text: "한글".into(),
        ..Default::default()
    });
    let asks = |out: &[Intent], q: &str, r: bool, c: bool| {
        out.iter().any(|i| {
            matches!(i, Intent::FindAll { query, regex, case }
                if query == q && *regex == r && *case == c)
        })
    };
    assert!(asks(&out, "한글", false, false), "{out:?}");
    assert!(!out.iter().any(|i| matches!(i, Intent::FindAllGo(_))));
    for (label, regex, case) in [(".*", true, false), ("Aa", true, true)] {
        let (rec, _) = t.frame(Input::default());
        let (x, y) = rec.text_pos(label).unwrap();
        let (_, out) = t.frame(Input {
            mouse: (x + 2.0, y + 2.0),
            clicked: true,
            ..Default::default()
        });
        assert!(asks(&out, "한글", regex, case), "{label}: {out:?}");
    }
    // Enter without a line does nothing, Escape closes.
    let out = t.key(Key::Enter);
    assert!(!out.iter().any(|i| matches!(i, Intent::FindAllGo(_))));
    let out = t.key(Key::Escape);
    let closes = |i: &Intent| {
        matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::FindAll,
                open: false
            }
        )
    };
    assert!(out.iter().any(closes));
}

#[test]
fn keys_go_over_the_heads_and_the_choice_stays() {
    let mut t = T::new();
    t.give("p1", 90, &["a hit", "b hit"]);
    t.give("p2", 40, &["c hit"]);
    t.frame(Input::default());
    assert_eq!(t.chosen(), ("p1".into(), 90));
    t.key(Key::Down);
    t.key(Key::Down);
    assert_eq!(t.chosen(), ("p2".into(), 40));
    // Newer output: the same line is still the chosen one, further down.
    t.st.find_all.groups.clear();
    t.give("p1", 91, &["new hit", "a hit", "b hit"]);
    t.give("p2", 40, &["c hit"]);
    assert_eq!(t.chosen(), ("p2".into(), 40));
    // It is gone: the first.
    t.st.find_all.groups.pop();
    t.st.find_all.generation += 1;
    assert_eq!(t.chosen(), ("p1".into(), 91));
    let up = Input {
        keys: vec![Key::Tab],
        mods: Mods {
            shift: true,
            ..Default::default()
        },
        ..Default::default()
    };
    t.frame(up);
    assert_eq!(t.chosen(), ("p1".into(), 89), "around the end");
}

#[test]
fn the_chosen_line_is_always_in_view() {
    let mut t = T::new();
    let lines: Vec<String> = (0..50).map(|i| format!("hit {i}.")).collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    t.give("p1", 1000, &lines);
    t.give("p2", 1000, &lines[..3]);
    t.frame(Input::default());
    for i in 1..53 {
        t.key(Key::Down);
        let (rec, _) = t.frame(Input::default());
        let want = format!("hit {}.", if i < 50 { i } else { i - 50 });
        assert!(rec.has_text(&want), "{i}: {want}");
    }
    assert!(t.frame(Input::default()).0.count_shadows() > 0);
    // The wheel moves the view, not the choice; a click takes what is under the pointer.
    let (rec, _) = t.frame(Input {
        mouse: (500.0, 400.0),
        scroll: 1000.0,
        ..Default::default()
    });
    assert!(rec.has_text("hit 5.") && !rec.has_text("hit 45."));
    let (rec, _) = t.frame(Input {
        mouse: (500.0, 400.0),
        scroll: -1000.0,
        ..Default::default()
    });
    assert!(rec.has_text("hit 45.") && !rec.has_text("hit 5."));
    let (_, y) = rec.text_pos("hit 45.").unwrap();
    let (_, out) = t.frame(Input {
        mouse: (500.0, y + 2.0),
        clicked: true,
        ..Default::default()
    });
    let line = out.iter().find_map(|i| match i {
        Intent::FindAllGo(t) => Some(t.line),
        _ => None,
    });
    assert_eq!(line, Some(955));
}

#[test]
fn a_far_match_is_brought_into_the_row() {
    let hit = |text: &str, a: usize, b: usize| FindHit {
        line: 0,
        text: text.into(),
        span: (a, b),
    };
    // The indent goes.
    assert_eq!(shown(&hit("    let x", 8, 9), 40), ("let x".into(), 4, 5));
    // A match in the indent itself keeps it.
    assert_eq!(shown(&hit("  x", 0, 1), 40), ("  x".into(), 0, 1));
    let long = format!("{}바늘 end", "가".repeat(100));
    let (text, a, b) = shown(&hit(&long, 300, 306), 40);
    assert_eq!(&text[a..b], "바늘");
    assert!(text.starts_with('…') && text[..a].chars().count() == LEAD + 1);
    // It fits: nothing is cut.
    assert_eq!(shown(&hit(&long, 300, 306), 200).0, long);
}

#[test]
fn panes_of_one_name_are_told_apart() {
    let mut t = T::new();
    for (id, cwd) in [("p1", "/w/api"), ("p2", "/w/web")] {
        let p =
            t.st.servers
                .get_mut("local")
                .unwrap()
                .panes
                .get_mut(id)
                .unwrap();
        (p.title, p.label, p.cwd) = ("zsh".into(), None, cwd.into());
        t.give(id, 5, &["a hit"]);
    }
    let (rec, _) = t.frame(Input::default());
    assert!(
        rec.has_text("api ·") && rec.has_text("web ·"),
        "{}",
        rec.dump()
    );
}

#[test]
fn a_screen_reader_gets_the_lines() {
    let mut t = T::new();
    t.give("p1", 9, &["  a hit", "b hit"]);
    t.frame(Input::default());
    t.c.find_all.a11y_select(&t.st, 1);
    let v = t.c.find_all.a11y_view(&t.st).unwrap();
    assert_eq!(v.title.as_deref(), Some(i18n::t(K::ActFindAll)));
    assert_eq!(v.items.len(), 2);
    assert_eq!((v.items[0].0.as_str(), v.selected), ("a hit", 1));
    assert_eq!(t.chosen().1, 8);
    t.st.overlays.palette = true;
    assert!(t.c.find_all.a11y_view(&t.st).is_none());
}
