use super::*;
use crate::chrome::testing::{Op, Recorder, fixture, layouts, overlay_frame};

fn state() -> AppState {
    let mut st = fixture();
    st.now = 7_201;
    st.layouts = layouts();
    st.overlays.layouts = true;
    st
}

/// The picker over frames: opened on the first one.
struct Bench {
    v: LayoutsPicker,
    st: AppState,
    drawn: bool,
}

impl Bench {
    fn new(st: AppState) -> Bench {
        let mut b = Bench {
            v: LayoutsPicker::default(),
            st,
            drawn: false,
        };
        b.idle();
        b
    }

    fn frame(&mut self, input: Input) -> (Recorder, Vec<Intent>) {
        let (v, opened) = (&mut self.v, !self.drawn);
        self.drawn = true;
        overlay_frame(&self.st, &input, |cx| v.draw(cx, opened))
    }

    fn idle(&mut self) -> Recorder {
        self.frame(Input::default()).0
    }

    fn key(&mut self, k: Key) -> Vec<Intent> {
        self.frame(Input {
            keys: vec![k],
            ..Default::default()
        })
        .1
    }

    fn text(&mut self, s: &str) -> Vec<Intent> {
        self.frame(Input {
            text: s.into(),
            ..Default::default()
        })
        .1
    }

    /// Click the text `s` (its first occurrence).
    fn click(&mut self, s: &str) -> Vec<Intent> {
        let rec = self.idle();
        let (x, y) = rec
            .text_pos(s)
            .unwrap_or_else(|| panic!("no {s:?} in {:?}", rec.texts()));
        self.frame(Input {
            mouse: (x + 2.0, y + 2.0),
            clicked: true,
            ..Default::default()
        })
        .1
    }
}

fn load(name: &str, run: Option<bool>) -> Intent {
    Intent::Layout(LayoutOp::Load {
        name: name.into(),
        run,
    })
}

#[test]
fn says_what_opening_runs() {
    let mut b = Bench::new(state());
    let r = b.idle();
    assert!(r.has_text("api") && r.has_text("docs") && r.has_text("work"));
    assert!(r.has_text("2 tabs · 4 panes · saved 2h ago"));
    assert!(r.has_text("runs 2 commands"), "{:?}", r.texts());
    // Names and details start under the sign of the search field.
    let sign = r.ops.iter().find_map(|o| match o {
        Op::Icon(r, Icon::Search, _) => Some(r.x),
        _ => None,
    });
    let left = |s: &str| r.text_pos(s).map(|at| at.0);
    assert_eq!(left("api"), sign);
    assert_eq!(left("2 tabs · 4 panes · saved 2h ago"), sign);
    // The drawing names what runs where.
    assert!(r.has_text("nvim ."), "{:?}", r.texts());
    assert_eq!(b.key(Key::Enter), [load("api", None)]);
    assert_eq!(b.click("Open without running"), [load("api", Some(false))]);

    b.key(Key::Down);
    let r = b.idle();
    assert!(
        r.has_text("Commands are shown, not run."),
        "{:?}",
        r.texts()
    );
    assert_eq!(b.click("Open and run"), [load("docs", Some(true))]);
    assert_eq!(b.key(Key::Enter), [load("docs", None)]);

    // Its session is open: opening goes there and says that nothing runs.
    b.key(Key::Down);
    let r = b.idle();
    assert!(r.has_text("already open"), "{:?}", r.texts());
    assert!(r.has_text("Go to session") && !r.has_text("Delete"));
    assert_eq!(b.key(Key::Enter), [load("work", None)]);
}

#[test]
fn filters_by_typing_and_escape_goes_back_one_step() {
    let mut b = Bench::new(state());
    b.text("do");
    let r = b.idle();
    assert!(r.has_text("docs") && !r.has_text("work"));
    assert!(b.key(Key::Escape).is_empty(), "clears the filter first");
    assert!(b.idle().has_text("work"));
    let out = b.key(Key::Escape);
    assert!(
        matches!(
            out[..],
            [Intent::SetOverlay {
                which: Overlay::Layouts,
                open: false
            }]
        ),
        "{out:?}"
    );
}

#[test]
fn delete_asks_and_starts_on_cancel() {
    let mut b = Bench::new(state());
    assert!(b.click("Delete").is_empty());
    assert!(b.idle().has_text("Delete api?"));
    assert!(b.key(Key::Enter).is_empty(), "Enter alone cancels");
    assert!(!b.idle().has_text("Delete api?"));
    b.click("Delete");
    b.key(Key::Tab);
    assert_eq!(
        b.key(Key::Enter),
        [Intent::Layout(LayoutOp::Delete { name: "api".into() })]
    );
}

#[test]
fn saves_the_session_and_asks_before_replacing() {
    let mut b = Bench::new(state());
    b.click("Save session as layout…");
    let r = b.idle();
    assert!(r.has_text("Not output or environment variables"));
    // The session's name is suggested and selected: typing replaces it.
    assert!(r.has_text("main"), "{:?}", r.texts());
    b.text("my layout");
    assert!(b.key(Key::Enter).is_empty());
    assert!(b.idle().has_text("Use letters, digits"));
    b.v.name.set("api");
    assert!(b.key(Key::Enter).is_empty(), "exists: asks first");
    assert!(b.idle().has_text("A layout named api exists") && b.idle().has_text("Replace"));
    let save = |name: &str, force| {
        [Intent::Layout(LayoutOp::Save {
            name: name.into(),
            force,
        })]
    };
    assert_eq!(b.key(Key::Enter), save("api", true));
    b.v.name.set("work");
    assert!(b.key(Key::Enter).is_empty(), "init.lua's own");
    assert!(b.idle().has_text("defined in init.lua"));
    b.v.name.set("fresh");
    assert_eq!(b.key(Key::Enter), save("fresh", false));
    b.v.saved("docs");
    assert!(b.idle().has_text("docs"));
    assert_eq!(b.key(Key::Enter), [load("docs", None)], "selected");
}

#[test]
fn renames_a_saved_layout() {
    let mut b = Bench::new(state());
    b.click("Rename");
    assert!(b.idle().has_text("Rename layout api"));
    b.v.name.set("docs");
    assert!(b.key(Key::Enter).is_empty());
    assert!(b.idle().has_text("A layout named docs exists."));
    b.v.name.set("server");
    assert_eq!(
        b.key(Key::Enter),
        [Intent::Layout(LayoutOp::Rename {
            name: "api".into(),
            to: "server".into()
        })]
    );
}

#[test]
fn every_state_has_words() {
    let mut st = state();
    st.layouts.items.clear();
    st.layouts.loading = true;
    let mut b = Bench::new(st);
    assert!(b.idle().has_text("Loading layouts…"));
    b.st.layouts.loading = false;
    b.st.layouts.generation += 1;
    assert!(b.idle().has_text("No layouts yet."));
    b.st.layouts.error = Some("Server offline".into());
    assert!(b.idle().has_text("Server offline"));
    // A layout whose file is broken can only be deleted.
    let mut st = state();
    st.layouts.items[0].error = Some("api.json: unexpected end".into());
    let mut b = Bench::new(st);
    let r = b.idle();
    assert!(r.has_text("unexpected end") && r.has_text("Delete") && !r.has_text("Open"));
    assert!(b.key(Key::Enter).is_empty());
}

#[test]
fn an_idle_frame_measures_nothing() {
    let st = state();
    let mut ch = crate::chrome::Chrome::default();
    let mut frame = || {
        let mut p = Recorder::default();
        let l = ch.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        ch.draw(&mut p, &Input::default(), &st, &l);
        p
    };
    frame();
    assert_eq!(frame().measures, 0);
}

#[test]
fn specs_that_make_no_sense_still_draw() {
    use serde_json::json;
    let s = LayoutShape::parse(&json!({ "tabs": [
        { "title": 3, "layout": null },
        { "layout": { "split": "row", "ratios": [0, -1], "children": [{}, { "command": [] }] } },
        { "layout": { "command": "curl -H ***", "redacted": true } }
    ] }));
    assert_eq!(s.tabs.len(), 3);
    assert_eq!(s.commands(), (0, 0), "a redacted command never runs");
    let LayoutNode::Split { ratios, .. } = &s.tabs[1].1 else {
        panic!("a split")
    };
    assert_eq!(ratios, &[1.0, 1.0]);
    let mut st = state();
    st.layouts.items[0].shape = Some(s);
    Bench::new(st).idle();
    assert_eq!(name_from("my app / web"), "my-app-web");
    assert_eq!(name_from("작업"), "layout");
    assert_eq!(name_from("..x"), "x");
    assert!(valid_name(&"a".repeat(64)) && !valid_name(&"a".repeat(65)));
    assert!(!valid_name("") && !valid_name(".hidden") && !valid_name("a/b"));
}
