use super::*;
use crate::chrome::testing::{Op, Recorder, fixture, fleets, overlay_frame};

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

/// Every row has two lines: an attempt that has not begun says what it waits for.
#[test]
fn an_attempt_that_waits_says_for_what() {
    let mut b = Bench::new(state());
    assert!(b.idle().has_text("Starts when another attempt is done"));
    let i = b.st.fleets.list.iter().position(|f| f.id == "f2").unwrap();
    for (state, line) in [
        ("queued", "Starts when another attempt is done"),
        ("starting", "Preparing its worktree"),
    ] {
        let f = &mut b.st.fleets.list[i];
        f.attempts[3].state = state.into();
        assert_eq!(f.attempts[3].detail(), line);
        assert!(f.label(&f.attempts[3], 0).ends_with(line), "read out too");
        f.attempts[3].cleaned = true;
        assert_eq!(f.attempts[3].detail(), "");
        f.attempts[3].cleaned = false;
    }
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
    // Tab: clean up, pick files, merge, review, back to the list.
    b.key(Key::Tab);
    assert_eq!(b.key(Key::Enter), [ask("clean", "f2", "claude-1")]);
    b.key(Key::Tab);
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
    assert_eq!(b.key(Key::Right), [switched()]);
    let r = b.idle();
    assert!(r.has_text("f1") && r.has_text("2/2") && r.has_text("2h 01m"));
    assert!(
        r.has_text("stopped after 120 min · no changes"),
        "{:?}",
        r.texts()
    );
    assert!(!r.has_text("Merge…"), "there is nothing to merge");
    assert_eq!(b.click("‹"), [switched()]);
    assert!(b.idle().has_text("f2"));
    // A fleet that is gone gives way to the newest.
    b.key(Key::Right);
    b.st.fleets.list.retain(|f| f.id != "f1");
    assert!(b.idle().has_text("f2"));
    b.st.fleets.list.clear();
    let r = b.idle();
    assert!(r.has_text("No fleets. Start one in a terminal: "));
    // The command looks like one, and is read as part of the sentence.
    let mono = r
        .ops
        .iter()
        .any(|o| matches!(o, Op::Text(_, _, s, _, Weight::Mono, _) if s == "lb fleet run"));
    assert!(mono, "{:?}", r.texts());
    assert_eq!(
        b.v.a11y_view(&b.st).status,
        "No fleets. Start one in a terminal: lb fleet run"
    );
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
fn a_remote_fleet_is_reviewed_on_its_server() {
    let mut st = state();
    for f in &mut st.fleets.list {
        f.server = "devbox".into();
    }
    let mut b = Bench::new(st);
    let want = Intent::Action {
        name: "review.open".into(),
        args: json!({ "server": "devbox", "fleet": "f2", "target": "claude-1" }),
    };
    assert_eq!(b.click("Review"), [want]);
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
    assert_eq!(
        names,
        [
            "Clean up…",
            "Pick files…",
            "Merge…",
            "Review",
            "Older fleet"
        ]
    );
    b.v.ask(Ask::Select(1));
    b.v.ask(Ask::Press(Btn::Review));
    assert_eq!(b.frame(Input::default(), false).1, [review("claude-2")]);
}

fn toggles(b: &mut Bench) -> Vec<bool> {
    b.v.a11y_view(&b.st).checked.expect("the page with files")
}

fn space() -> Input {
    Input {
        text: " ".into(),
        ..Default::default()
    }
}

#[test]
fn single_files_are_picked_with_the_keyboard() {
    let mut b = Bench::new(state());
    b.key(Key::Down);
    assert!(
        b.click("Pick files…")
            .iter()
            .all(|i| matches!(i, Intent::RedrawIn(_)))
    );
    let r = b.idle();
    for s in [
        "Files of claude-2",
        "The picked files go into main as one commit, without the rest",
        "0 of 5 picked",
        "src/import.rs",
        "+96 −30",
        "also 2 others",
        "also claude-1",
        "tests/bad.csv → tests/data/bad rows.csv",
        "Binary file",
        "Pick all",
        "Back",
    ] {
        assert!(r.has_text(s), "no {s:?} in {:?}", r.texts());
    }
    assert!(!r.has_text("Merge picked…"), "nothing is picked yet");
    assert!(b.key(Key::Enter).is_empty(), "and Enter picks nothing");
    b.key(Key::Down);
    b.frame(space(), false);
    b.key(Key::Down);
    b.key(Key::Down);
    b.frame(space(), false);
    assert_eq!(toggles(&mut b), [false, true, false, true, false]);
    assert!(b.idle().has_text("2 of 5 picked"));
    let take = |files: &[&str], count: u64| Intent::Action {
        name: DO.into(),
        args: json!({
            "op": "files", "server": "local", "fleet": "f2", "attempt": "claude-2",
            "files": files, "count": count,
        }),
    };
    // Both names of the rename go along: it is one file.
    let want = take(
        &["src/lib.rs", "tests/bad.csv", "tests/data/bad rows.csv"],
        2,
    );
    assert_eq!(b.key(Key::Enter), [want]);
    // Unpicked again; then all, and none.
    b.frame(space(), false);
    assert_eq!(b.key(Key::Enter), [take(&["src/lib.rs"], 1)]);
    b.key(Key::Tab);
    b.frame(space(), false);
    assert_eq!(toggles(&mut b), [true; 5]);
    assert!(b.idle().has_text("Pick none"));
    b.key(Key::Enter);
    assert_eq!(toggles(&mut b), [false; 5]);
    // Escape leaves the buttons, then the page, then the panel.
    assert!(b.key(Key::Escape).is_empty());
    assert!(b.idle().has_text("Files of claude-2"));
    b.key(Key::Escape);
    assert!(b.idle().has_text("claude-1") && b.v.files.is_none());
    assert!(matches!(
        b.key(Key::Escape)[..],
        [Intent::SetOverlay { open: false, .. }]
    ));
}

#[test]
fn files_are_picked_with_the_mouse_and_the_page_follows_the_work() {
    let mut b = Bench::new(state());
    b.click("Pick files…");
    b.click("src/lib.rs");
    assert_eq!(toggles(&mut b), [false, true, false]);
    // The attempt changed: what is not there any more is not merged.
    let list = |v: &mut Fleets, paths: &[&str]| {
        let l: Vec<Value> = paths.iter().map(|p| json!({ "path": p })).collect();
        let w = v.list[0].attempts[0].work.as_mut().unwrap();
        w.list = serde_json::from_value(json!(l)).unwrap();
    };
    list(&mut b.st.fleets, &["a", "b"]);
    assert!(b.idle().has_text("0 of 2 picked"));
    assert!(b.key(Key::Enter).is_empty());
    b.click("Back");
    assert!(b.idle().has_text("Pick files…"));
    // It works again: there is nothing to pick from until it is done.
    b.click("Pick files…");
    b.st.fleets.list[0].attempts[0].state = "running".into();
    assert!(b.idle().has_text("1/4 done · into main"));
    assert!(!b.idle().has_text("Pick files…"));
    b.st.fleets.list[0].attempts[0].state = "done".into();
    list(&mut b.st.fleets, &[]);
    assert!(!b.idle().has_text("Pick files…"), "no list, no page");
}

#[test]
fn files_that_are_merged_or_not_listed_say_so() {
    let mut st = state();
    let a = &mut st.fleets.list[0].attempts[0];
    a.merged = Some(Merged {
        into: "main".into(),
        files: vec!["src/".into()],
    });
    a.work.as_mut().unwrap().files = 700;
    let mut b = Bench::new(st);
    b.click("Pick files…");
    let r = b.idle();
    assert_eq!(r.texts().iter().filter(|t| **t == "merged").count(), 2);
    let said = r.texts().join(" ");
    assert!(
        said.contains("697 more are not listed here.")
            && said.contains("lb fleet pick f2 claude-1 --file PATH"),
        "{said}"
    );
}

/// Names come from agents and from servers that may be somebody else's.
#[test]
fn hostile_names_are_shown_as_what_they_are() {
    let mut st = state();
    let v = json!({ "fleet": {
        "id": "f2", "into": "main\u{202e}", "attempts": [{
            "id": "claude-1", "state": "done", "worktree": { "path": "/w" },
            "work": { "files": 3, "commits": 1, "list": [
                { "path": "a\u{1b}[2J\u{202e}sr.lib" },
                { "path": "../../.ssh/authorized_keys", "insertions": u64::MAX },
                { "path": 7 },
            ] },
        }],
    } });
    let before = st.fleets.clone();
    st.fleets.compared("local", &v, 1000);
    assert_eq!(st.fleets, before, "nonsense is no answer");
    let mut v = v;
    v["fleet"]["attempts"][0]["work"]["list"]
        .as_array_mut()
        .unwrap()
        .pop();
    st.fleets.compared("local", &v, 1000);
    let mut b = Bench::new(st);
    b.click("Pick files…");
    let bad = |t: &str| t.chars().any(|c| c.is_control() || c == '\u{202e}');
    let r = b.idle();
    assert!(!r.texts().iter().any(|t| bad(t)), "{:?}", r.texts());
    assert!(r.has_text("a\u{fffd}[2J\u{fffd}sr.lib"), "{:?}", r.texts());
    let s = b.v.a11y_view(&b.st);
    assert!(!bad(&s.status) && !s.items.iter().any(|i| bad(&i.1)));
}

#[test]
fn assistive_tech_marks_files() {
    let mut b = Bench::new(state());
    b.v.ask(Ask::Press(Btn::Files));
    b.idle();
    let s = b.v.a11y_view(&b.st);
    assert_eq!(
        (s.title.as_str(), s.list),
        ("Files of claude-1", "Changed files")
    );
    assert_eq!(s.items[0].1, "src/import.rs, +60 −10, also 2 others");
    b.v.ask(Ask::Select(2));
    b.v.ask(Ask::Toggle(0));
    b.idle();
    assert_eq!(toggles(&mut b), [true, false, false]);
    b.v.ask(Ask::Press(Btn::Take));
    let (_, out) = b.frame(Input::default(), false);
    assert!(
        matches!(&out[..], [Intent::Action { args, .. }] if args["files"] == json!(["src/import.rs"]))
    );
    b.v.ask(Ask::Press(Btn::Back));
    b.idle();
    assert!(b.v.a11y_view(&b.st).checked.is_none());
}
