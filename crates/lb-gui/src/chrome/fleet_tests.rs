use super::*;
use crate::chrome::testing::{Recorder, fixture, fleets, overlay_frame};

fn state() -> AppState {
    let mut st = fixture();
    st.now = 1000;
    st.fleets = fleets();
    st.overlays.fleet = true;
    st
}

/// The panel over frames: opened on the first one.
struct Bench {
    v: FleetView,
    st: AppState,
}

impl Bench {
    fn new(st: AppState) -> Bench {
        let mut b = Bench {
            v: FleetView::default(),
            st,
        };
        let (_, out) = b.frame(Input::default(), true);
        assert_eq!(out, [refresh()], "looks the work up when it opens");
        b
    }

    fn frame(&mut self, input: Input, opened: bool) -> (Recorder, Vec<Intent>) {
        let v = &mut self.v;
        overlay_frame(&self.st, &input, |cx| v.draw(cx, opened))
    }

    fn idle(&mut self) -> Recorder {
        self.frame(Input::default(), false).0
    }

    fn key(&mut self, k: Key) -> Vec<Intent> {
        let input = Input {
            keys: vec![k],
            ..Default::default()
        };
        self.frame(input, false).1
    }

    /// Click the text `s` (its first occurrence).
    fn click(&mut self, s: &str) -> Vec<Intent> {
        let rec = self.idle();
        let (x, y) = rec
            .text_pos(s)
            .unwrap_or_else(|| panic!("no {s:?} in {:?}", rec.texts()));
        let input = Input {
            mouse: (x + 2.0, y + 2.0),
            clicked: true,
            ..Default::default()
        };
        self.frame(input, false).1
    }
}

fn ask(op: &str, fleet: &str, attempt: &str) -> Intent {
    Intent::Action {
        name: DO.into(),
        args: json!({ "op": op, "server": "local", "fleet": fleet, "attempt": attempt }),
    }
}

fn review(name: &str) -> Intent {
    Intent::Action {
        name: "review.open".into(),
        args: json!({ "target": format!("/w/{name}") }),
    }
}

#[test]
fn shows_what_every_attempt_did() {
    let mut b = Bench::new(state());
    let r = b.idle();
    for s in [
        "f2",
        "2/4 done · into main",
        "1/2",
        "cargo test -p importer",
        "claude-1",
        "check passed",
        "check failed",
        "--model opus",
        "6m 52s",
        "2 commits · 3 files · +84 −12",
        "queued",
        "Changed by several: src/import.rs, src/lib.rs",
    ] {
        assert!(r.has_text(s), "no {s:?} in {:?}", r.texts());
    }
    let has = |s: &str| r.texts().iter().any(|t| t.contains(s));
    assert!(has("1 commit · 5 files · +140 −38 · 1 uncommitted"));
    assert!(has("error: test failed"), "why the check failed");
}

#[test]
fn a_running_attempt_counts_on_and_the_others_do_not() {
    let mut b = Bench::new(state());
    assert!(b.idle().has_text("1m 35s"));
    b.st.now = 1030;
    let r = b.idle();
    assert!(
        r.has_text("2m 05s") && r.has_text("6m 52s"),
        "{:?}",
        r.texts()
    );
}

#[test]
fn enter_looks_at_finished_work_and_goes_to_a_running_pane() {
    let mut b = Bench::new(state());
    assert_eq!(b.key(Key::Enter), [review("claude-1")]);
    b.key(Key::Down);
    b.key(Key::Down);
    let out = b.key(Key::Enter);
    assert!(
        matches!(&out[..], [Intent::Focus(f), Intent::SetOverlay { open: false, .. }] if f.pane == "p2"),
        "{out:?}"
    );
    // A queued one has nothing to look at, and Enter does not clean up instead.
    b.key(Key::Down);
    let r = b.idle();
    assert!(r.has_text("Stop") && !r.has_text("Review") && !r.has_text("Merge…"));
    assert_eq!(b.key(Key::Enter), [ask("stop", "f2", "codex-2")]);
}

#[test]
fn buttons_work_with_the_mouse_and_with_tab() {
    let mut b = Bench::new(state());
    assert_eq!(b.click("Merge…"), [ask("merge", "f2", "claude-1")]);
    assert_eq!(b.click("Clean up…"), [ask("clean", "f2", "claude-1")]);
    // Tab: clean up, merge, review, back to the list.
    b.key(Key::Tab);
    assert_eq!(b.key(Key::Enter), [ask("clean", "f2", "claude-1")]);
    b.key(Key::Tab);
    assert_eq!(b.key(Key::Enter), [ask("merge", "f2", "claude-1")]);
    b.key(Key::Right);
    assert_eq!(b.key(Key::Enter), [review("claude-1")]);
    b.key(Key::Tab);
    assert_eq!(b.v.on, None);
    // Escape leaves the buttons, then the panel.
    b.key(Key::Tab);
    assert!(b.key(Key::Escape).is_empty());
    assert!(matches!(
        b.key(Key::Escape)[..],
        [Intent::SetOverlay { open: false, .. }]
    ));
}

#[test]
fn left_and_right_switch_fleets() {
    let mut b = Bench::new(state());
    assert!(b.key(Key::Left).is_empty(), "the newest is first");
    assert_eq!(b.key(Key::Right), [refresh()]);
    let r = b.idle();
    assert!(r.has_text("f1") && r.has_text("2/2") && r.has_text("2h 01m"));
    assert!(
        r.has_text("no result after 2h · no changes"),
        "{:?}",
        r.texts()
    );
    assert!(!r.has_text("Merge…"), "there is nothing to merge");
    assert_eq!(b.click("‹"), [refresh()]);
    assert!(b.idle().has_text("f2"));
    // A fleet that is gone gives way to the newest.
    b.key(Key::Right);
    b.st.fleets.list.retain(|f| f.id != "f1");
    assert!(b.idle().has_text("f2"));
    b.st.fleets.list.clear();
    let r = b.idle();
    assert!(r.has_text("No fleets. Start one in a terminal: lb fleet run"));
    b.key(Key::Enter);
}

#[test]
fn a_cleaned_attempt_has_nothing_to_press() {
    let mut st = state();
    st.fleets.list[0].attempts[0].cleaned = true;
    let mut b = Bench::new(st);
    let r = b.idle();
    assert!(r.has_text("removed") && r.has_text("Clean up…"));
    assert!(!r.has_text("Review") && !r.has_text("Merge…"));
    assert!(
        b.key(Key::Enter).is_empty(),
        "cleaning up is asked for by name"
    );
}

#[test]
fn a_remote_fleet_has_no_review() {
    let mut st = state();
    for f in &mut st.fleets.list {
        f.server = "devbox".into();
    }
    let mut b = Bench::new(st);
    let r = b.idle();
    assert!(r.has_text("Merge…") && !r.has_text("Review"));
}

#[test]
fn the_list_keeps_what_was_compared_and_forgets_what_is_gone() {
    let mut f = fleets();
    let work = f.list[0].attempts[0].work.clone();
    assert!(work.is_some());
    let v = json!({ "fleets": [{
        "id": "f2", "created_at": 900, "title": "x\u{1b}[31my",
        "attempts": [{ "id": "claude-1", "state": "done" }],
    }] });
    f.listed("local", &v, 1100);
    assert_eq!(f.list.len(), 1);
    assert_eq!(f.list[0].attempts[0].work, work);
    assert!(f.shared_kept());
    assert!(
        !f.list[0].title.contains('\u{1b}'),
        "no escape codes on screen"
    );
    // Another server's list is its own.
    f.listed(
        "devbox",
        &json!({ "fleets": [{ "id": "f1", "created_at": 1 }] }),
        1100,
    );
    f.listed("local", &json!({ "fleets": [] }), 1100);
    assert_eq!(f.list.len(), 1);
    assert_eq!(f.list[0].server, "devbox");
    // Nonsense is left out.
    f.listed(
        "devbox",
        &json!({ "fleets": [{ "id": 7 }, null, {}] }),
        1100,
    );
    assert!(f.list.is_empty());
}

impl Fleets {
    fn shared_kept(&self) -> bool {
        self.list[0].shared.len() == 2 && self.list[0].shared_total == 2
    }
}

#[test]
fn assistive_tech_sees_rows_and_buttons() {
    let mut b = Bench::new(state());
    let s = b.v.a11y_view(&b.st);
    assert_eq!(s.title, "Fleets: f2");
    assert!(s.status.contains("2/4 done") && s.status.contains("src/import.rs"));
    assert_eq!(
        s.items[0].1,
        "claude-1, done, check passed, 6m 52s, 2 commits · 3 files · +84 −12"
    );
    let names: Vec<_> = s.buttons.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["Clean up…", "Merge…", "Review", "Older fleet"]);
    b.v.ask(Ask::Select(1));
    b.v.ask(Ask::Press(Btn::Review));
    assert_eq!(b.frame(Input::default(), false).1, [review("claude-2")]);
}
