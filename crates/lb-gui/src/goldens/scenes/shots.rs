//! The pictures in docs/screenshots, drawn as the goldens are: the real chrome and renderer, no
//! window, invented content. `cargo test -p lb_gui screenshots -- --ignored` writes them again.

use super::*;
use crate::chrome::surfaces;
use crate::ui::Input;
use lb_proto::model::{Attention, Need, StatusState};

const WINDOW: (f32, f32) = (900.0, 580.0);

const TESTS: &str = concat!(
    "\x1b[1;32mdemo\x1b[0m \x1b[1;34m~/code/importer\x1b[0m $ cargo test\r\n",
    "   \x1b[1;32mCompiling\x1b[0m importer v0.3.1\r\n",
    "    \x1b[1;32mFinished\x1b[0m test profile in 3.84s\r\n",
    "     \x1b[1;32mRunning\x1b[0m unittests src/lib.rs\r\n\r\n",
    "running 9 tests\r\n",
    "test rows::reads_an_empty_table ... \x1b[32mok\x1b[0m\r\n",
    "test rows::reads_quoted_cells ... \x1b[32mok\x1b[0m\r\n",
    "test rows::reads_wide_characters ... \x1b[32mok\x1b[0m\r\n",
    "test rows::skips_bad_rows ... \x1b[31mFAILED\x1b[0m\r\n",
    "test report::counts_what_was_skipped ... \x1b[32mok\x1b[0m\r\n",
    "test report::names_the_first_bad_row ... \x1b[32mok\x1b[0m\r\n",
    "test write::keeps_the_order ... \x1b[32mok\x1b[0m\r\n",
    "test write::is_atomic ... \x1b[32mok\x1b[0m\r\n",
    "test cli::prints_the_version ... \x1b[32mok\x1b[0m\r\n\r\n",
    "\x1b[1mfailures:\x1b[0m\r\n",
    "  rows::skips_bad_rows at src/rows.rs:118:9\r\n",
    "    left: 4, right: 3\r\n",
    "  see https://example.com/importer/bad-rows\r\n\r\n",
    "test result: \x1b[31mFAILED\x1b[0m. 8 passed; 1 failed\r\n",
    "\x1b[1;32mdemo\x1b[0m \x1b[1;34m~/code/importer\x1b[0m $ ",
);

const EDIT: &str = concat!(
    "\x1b[1m●\x1b[0m The test expects three rows, the reader\r\n",
    "  returns the broken one as well.\r\n\r\n",
    "\x1b[1mEdit src/rows.rs\x1b[0m\r\n",
    "\x1b[2m116\x1b[0m    for line in table.lines() {\r\n",
    "\x1b[2m117\x1b[0m \x1b[31m-    rows.push(parse(line)?);\x1b[0m\r\n",
    "\x1b[2m117\x1b[0m \x1b[32m+    match parse(line) {\x1b[0m\r\n",
    "\x1b[2m118\x1b[0m \x1b[32m+        Ok(r) => rows.push(r),\x1b[0m\r\n",
    "\x1b[2m119\x1b[0m \x1b[32m+        Err(e) => bad.push(e),\x1b[0m\r\n",
    "\x1b[2m120\x1b[0m \x1b[32m+    }\x1b[0m\r\n\r\n",
    "Apply this edit?\r\n",
    " \x1b[7m 1 Yes \x1b[0m  2 No  3 Always\r\n",
);

const SERVER: &str = concat!(
    "\x1b[2m09:14:01\x1b[0m listening on 127.0.0.1:8080\r\n",
    "\x1b[2m09:14:07\x1b[0m GET /health \x1b[32m200\x1b[0m 0.2 ms\r\n",
    "\x1b[2m09:14:12\x1b[0m POST /import \x1b[32m202\x1b[0m 4.1 ms\r\n",
    "\x1b[2m09:14:12\x1b[0m \x1b[33mWARN\x1b[0m row 118 skipped: 5 of 6 cells\r\n",
    "\x1b[2m09:14:13\x1b[0m imported 2,481 rows in 0.9 s\r\n",
    "\x1b[2m09:14:20\x1b[0m GET /report \x1b[32m200\x1b[0m 1.1 ms\r\n",
);

/// A project with an agent that asks, a server and a test run, in three panes.
fn work(name: &str, th: Th) -> Scene {
    let found = surfaces::all().into_iter().find(|s| s.name == "tabbar");
    let look = base(th, 2.0);
    let mut sc = scene(name, th, 2.0, found.expect("a surface").state);
    sc.state.theme = look.theme;
    sc.state.scale = look.scale;
    sc.state.font_size = look.font_size;
    sc.name = name.into();
    sc.size = WINDOW;
    let st = &mut sc.state;
    let row = split(
        SplitDir::Row,
        &[0.54, 0.46],
        vec![
            leaf("p4"),
            split(
                SplitDir::Column,
                &[0.62, 0.38],
                vec![leaf("p1"), leaf("p3")],
            ),
        ],
    );
    set_layout(st, row, "p4");
    let sv = st.servers.get_mut("local").expect("fixture has local");
    let tabs = &mut sv.sessions[0].tabs;
    tabs[0].title = "importer".into();
    tabs[1].title = "docs".into();
    tabs[1].layout = leaf("p2");
    tabs[1].active_pane = Some("p2".into());
    tabs.truncate(2);
    for (p, title, cwd) in [
        ("p1", "claude", "/Users/me/code/importer"),
        ("p2", "codex", "/Users/me/code/manual"),
        ("p3", "cargo run", "/Users/me/code/importer"),
        ("p4", "cargo test", "/Users/me/code/importer"),
        ("p5", "make site", "/Users/me/notes"),
    ] {
        let p = sv.panes.get_mut(p).expect("a pane of the fixture");
        p.title = title.into();
        p.cwd = cwd.into();
        if let Some(g) = &mut p.git {
            g.repo = cwd.rsplit('/').next().unwrap_or_default().into();
        }
    }
    if let Some(p) = sv.panes.get_mut("p2") {
        p.status.since = 9_340;
    }
    if let Some(p) = sv.panes.get_mut("p1") {
        p.status.since = 9_900;
        p.status.reason = Some("Apply this edit?".into());
        p.attention = Attention {
            need: Some(Need::Approval),
            since: 9_900,
            ..Default::default()
        };
    }
    // The failed tests are in view, so they are no news. What failed in another session is.
    if let Some(p) = sv.panes.get_mut("p4") {
        p.attention = Attention::default();
    }
    if let Some(p) = sv.panes.get_mut("p5") {
        p.status.state = StatusState::Failed;
        p.status.reason = Some("exit 2".into());
        p.status.since = 9_400;
        p.attention = Attention {
            unread: true,
            finished: Some(2),
            since: 9_400,
            ..Default::default()
        };
    }
    for (pane, line) in [("p1", "Apply this edit?"), ("p2", "Reading docs/rows.md")] {
        let at = ("local".to_owned(), pane.to_owned());
        st.agent_lines.insert(at, line.into());
    }
    for (p, feed) in [("p1", EDIT), ("p3", SERVER), ("p4", TESTS)] {
        sc.feeds.insert(p.into(), feed.into());
    }
    let at = |time| Input {
        time,
        ..super::super::still().remove(0)
    };
    sc.frames = vec![at(0.0), at(0.2), at(2.0)];
    sc
}

fn shots() -> Vec<Scene> {
    let typing = |sc: &mut Scene, text: &str| {
        sc.frames[1].text = text.into();
    };
    let open = |name: &str, th: Th, change: fn(&mut AppState)| {
        let mut sc = work(name, th);
        change(&mut sc.state);
        sc
    };
    let sidebar = |name: &str, th: Th| {
        let mut sc = work(name, th);
        sc.state.sidebar_open = true;
        sc.state.status_bar = true;
        // Room for the panes beside it, and for every row in it.
        sc.size = (1120.0, 680.0);
        sc
    };
    let mut search = open("night-search", Th::Dark, |st| {
        st.search = Some(crate::model::SearchView {
            total: 5,
            current: 5,
            ..Default::default()
        });
    });
    search.mode = Mode::Find("rows::");
    typing(&mut search, "rows::");
    let mut palette = open("day-palette", Th::Light, |st| st.overlays.palette = true);
    typing(&mut palette, "claude");
    let mut keys = open("night-keys", Th::Dark, |st| st.overlays.palette = true);
    typing(&mut keys, "keys");
    keys.frames[2].keys = vec![crate::ui::Key::Enter];
    let last = keys.frames[2].time + 1.0;
    keys.frames.push(Input {
        time: last,
        ..super::super::still().remove(0)
    });
    let mut settings = open("night-settings", Th::Dark, |st| st.overlays.settings = true);
    settings.chrome.settings.show("font.family");
    let mut hints = work("preview-night-11-hints", Th::Dark);
    hints.mode = Mode::Hints;
    let mut review = review_of("night-review", Th::Dark, 2.0, REVIEW_CODE);
    review.name = "night-review".into();
    review.size = WINDOW;
    let mut hover = work("preview-night-10-tab-hover", Th::Dark);
    for f in &mut hover.frames {
        f.mouse = (330.0, 18.0);
    }
    vec![
        work("night-default", Th::Dark),
        sidebar("night-sidebar", Th::Dark),
        sidebar("day-sidebar", Th::Light),
        search,
        palette,
        keys,
        settings,
        review,
        open("night-agents", Th::Dark, |st| st.overlays.agents = true),
        open("preview-night-05-activity", Th::Dark, |st| {
            st.overlays.activity = true;
        }),
        open("preview-day-08-paste", Th::Light, |st| {
            st.paste_confirm = Some(crate::model::PasteConfirm {
                bytes: 6 << 20,
                preview: "cargo build --release".into(),
            });
        }),
        open("preview-day-09-context", Th::Light, |st| {
            st.context = Some(crate::model::ContextPick::Send);
        }),
        hover,
        hints,
    ]
}

/// `LB_SHOTS=dir` writes them somewhere else than docs/screenshots.
#[test]
#[ignore = "writes docs/screenshots"]
fn screenshots() {
    let dir = std::env::var_os("LB_SHOTS").map_or_else(
        || super::super::workspace_dir().join("docs/screenshots"),
        std::path::PathBuf::from,
    );
    for mut sc in shots() {
        let img = super::super::render(&mut sc).expect("a GPU adapter");
        img.save(&dir.join(format!("{}.png", sc.name))).unwrap();
    }
}
