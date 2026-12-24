//! Every surface of the chrome in a state worth looking at, for the goldens, the fit test (no
//! label cut) and the translation test (tests only).

use super::Chrome;
use super::fleet::{Ask as FleetAsk, Btn as FleetBtn};
use super::testing::{Recorder, fixture, fleets, layouts};
use crate::i18n::{self, K};
use crate::model::{
    AiView, AppState, Confirm, Conn, ContextPick, FindGroup, FindHit, HistoryRow, PasteConfirm,
    SearchView, UiRequest,
};
use crate::ui::{Input, Key, Rect};
use lb_proto::model::StatusState;
use serde_json::json;

pub struct Surface {
    pub name: &'static str,
    pub state: AppState,
    /// Opens the page of an overlay the state alone does not say.
    pub prepare: fn(&mut Chrome),
    /// The frames up to the one to look at, which is the last.
    pub frames: Vec<Input>,
}

impl Surface {
    /// Its last frame in a window of this size.
    pub fn record(&self, w: f32, h: f32) -> Recorder {
        let mut c = Chrome::default();
        (self.prepare)(&mut c);
        let l = c.layout(Rect::new(0.0, 0.0, w, h), &self.state);
        let mut p = Recorder::default();
        for i in &self.frames {
            p.clear();
            let _ = c.draw(&mut p, i, &self.state, &l);
        }
        p
    }

    fn with(mut self, prepare: fn(&mut Chrome)) -> Surface {
        self.prepare = prepare;
        self
    }

    fn typing(mut self, text: &str) -> Surface {
        self.frames.insert(
            1,
            Input {
                text: text.into(),
                ..still(0.1)
            },
        );
        self
    }

    fn key(mut self, k: Key) -> Surface {
        self.frames.insert(
            1,
            Input {
                keys: vec![k],
                ..still(0.1)
            },
        );
        self
    }
}

/// The pointer rests at this place, so long that its tip is there.
fn resting(name: &'static str, at: (f32, f32), change: impl FnOnce(&mut AppState)) -> Surface {
    let mut s = surface(name, change);
    for f in &mut s.frames {
        f.mouse = at;
    }
    s
}

fn still(time: f64) -> Input {
    Input {
        mouse: (-1e6, -1e6),
        time,
        ..Default::default()
    }
}

fn surface(name: &'static str, change: impl FnOnce(&mut AppState)) -> Surface {
    let mut state = fixture();
    if let Some(c) = &mut state.config {
        c.settings = lb_config::default_settings().into();
        c.keymap = lb_config::default_keymap(lb_config::Platform::Mac);
    }
    change(&mut state);
    Surface {
        name,
        state,
        prepare: |_| {},
        // Lists are built on the first frame; the third is well past every short delay.
        frames: vec![still(0.0), still(0.2), still(2.0)],
    }
}

/// The fleet panel, on the attempt that runs.
fn with_fleets(name: &'static str) -> Surface {
    surface(name, |st| {
        st.fleets = fleets();
        st.now = 1030;
        st.overlays.fleet = true;
    })
    .with(|c| c.fleet.ask(super::fleet::Ask::Select(2)))
}

/// The page with the files of `claude-2`, two of them marked.
fn pick_files(c: &mut Chrome) {
    for a in [
        FleetAsk::Select(1),
        FleetAsk::Press(FleetBtn::Files),
        FleetAsk::Toggle(1),
        FleetAsk::Toggle(3),
    ] {
        c.fleet.ask(a);
    }
}

fn set(st: &mut AppState, key: &str, v: serde_json::Value) {
    if let Some(c) = &mut st.config {
        let at = format!("/{}", key.replace('.', "/"));
        if let Some(x) = c.settings.pointer_mut(&at) {
            *x = v;
        } else {
            c.settings[key] = v;
        }
    }
}

fn no_sessions(st: &mut AppState, conn: Conn) {
    st.focus = None;
    st.servers.retain(|k, _| k == "local");
    for sv in st.servers.values_mut() {
        sv.sessions.clear();
        sv.panes.clear();
        sv.conn = conn.clone();
    }
}

fn settings(name: &'static str, open: fn(&mut Chrome)) -> Surface {
    surface(name, |st| st.overlays.settings = true).with(open)
}

fn with_layouts(name: &'static str) -> Surface {
    surface(name, |st| {
        st.layouts = layouts();
        st.overlays.layouts = true;
    })
}

/// "importer" in three panes, one of them with more lines than are listed.
fn found(name: &'static str, change: fn(&mut AppState)) -> Surface {
    surface(name, |st| {
        let group = |server: &str, pane: &str, total, lines: &[&str]| FindGroup {
            server: server.into(),
            pane: pane.into(),
            total,
            hits: lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let a = l.find("importer").unwrap_or(0);
                    FindHit {
                        line: 900 - 7 * i as i64,
                        text: (*l).into(),
                        span: (a, a + "importer".len()),
                    }
                })
                .collect(),
        };
        st.find_all.groups = vec![
            group("local", "p1", 2, &[
                "● The importer now skips the rows that it cannot read.",
                "> make the importer skip bad rows",
            ]),
            group("local", "p3", 212, &[
                "test importer::skips_bad_rows ... ok",
                "test importer::counts_what_it_skipped ... ok",
                "   Compiling importer v0.3.1 (/Users/me/code/ladybird/importer)",
                "error[E0308]: mismatched types in the function that reads one row of the table: --> crates/importer/src/rows.rs:118:9",
            ]),
            group("local", "p4", 1, &["2026-12-24 09:14 가져오기: importer 행 3개를 건너뜀"]),
        ];
        st.find_all.generation = 1;
        st.overlays.find_all = true;
        change(st);
    })
    .with(|c| c.find_all.start(Some(("importer".into(), false, false))))
    .key(Key::Down)
}

fn ask_layouts(c: &mut Chrome, b: super::layouts::Btn) {
    c.layouts.start_on("api");
    c.layouts.ask(super::layouts::Ask::Press(b));
}

pub fn all() -> Vec<Surface> {
    use super::layouts::Btn;
    use super::settings::rows::Section;
    use super::settings::{Act, Ask};
    let history = |st: &mut AppState| {
        let row = |id, cmd: &str, exit, start_s: i64| HistoryRow {
            id,
            command: cmd.into(),
            cwd: Some("/Users/me/code/ladybird".into()),
            exit,
            start: start_s * 1000,
            ..Default::default()
        };
        let now = st.now as i64;
        st.history.rows = vec![
            row(4, "git status", Some(0), now - 10),
            row(3, "cargo test --workspace", Some(101), now - 180),
            row(2, "ls -la", None, now - 4_000),
            row(1, "cargo build --release", Some(0), now - 90_000),
        ];
        st.history.generation = 1;
        st.overlays.history = true;
    };
    vec![
        surface("tabbar", |_| {}),
        resting("tab-tip", (340.0, 18.0), |st| {
            if let Some(sv) = st.servers.get_mut("local") {
                sv.sessions[0].tabs[1].title = "move the importer to the new table format".into();
            }
        }),
        resting("badge-tip", (690.0, 18.0), |_| {}),
        surface("sidebar", |st| {
            st.sidebar_open = true;
            st.status_bar = true;
        }),
        surface("mode", |st| st.mode = Some("resize".into())),
        surface("mode-status", |st| {
            st.mode = Some("resize".into());
            st.status_bar = true;
        }),
        surface("sidebar-one", |st| {
            st.sidebar_open = true;
            st.status_bar = true;
            st.servers.retain(|id, _| id == "local");
        }),
        surface("palette", |st| st.overlays.palette = true),
        surface("palette-search", |st| {
            st.layouts = layouts();
            st.overlays.palette = true;
        })
        .typing("la"),
        surface("palette-keys", |st| st.overlays.palette = true)
            .key(Key::Enter)
            .typing("shortcuts"),
        surface("palette-none", |st| st.overlays.palette = true).typing("qqqq"),
        surface("picker", |st| st.overlays.picker = true),
        surface("history", history),
        surface("history-empty", |st| {
            st.history.generation = 1;
            st.overlays.history = true;
        }),
        surface("history-loading", |st| {
            st.history.loading = true;
            st.history.generation = 1;
            st.overlays.history = true;
        }),
        surface("settings", |st| {
            st.overlays.settings = true;
            set(st, "follow_system_appearance", json!(true));
        }),
        settings("settings-text", |c| c.settings.show("font.family")),
        settings("settings-terminal", |c| c.settings.show("scrollback_lines")),
        settings("settings-copy", |c| {
            c.settings.ask(Ask::Act(Act::Go(Section::Clipboard)));
        }),
        settings("settings-agents", |c| {
            c.settings.ask(Ask::Act(Act::Go(Section::Agents)));
        }),
        settings("settings-history", |c| {
            c.settings.ask(Ask::Act(Act::Go(Section::History)));
        }),
        settings("settings-ai", |c| {
            c.settings.ask(Ask::Act(Act::Go(Section::Ai)));
        }),
        settings("settings-servers", |c| {
            c.settings.ask(Ask::Act(Act::Go(Section::Servers)));
        }),
        settings("settings-search", |_| {}).typing("cursor"),
        settings("settings-none", |_| {}).typing("qqqq"),
        surface("settings-broken", |st| {
            st.overlays.settings = true;
            set(
                st,
                "config_error",
                json!("init.lua:12: unexpected symbol near '}'"),
            );
        }),
        surface("activity", |st| st.overlays.activity = true),
        surface("activity-empty", |st| {
            // Nobody waits either: what needs the user is listed too.
            for p in st.servers.values_mut().flat_map(|sv| sv.panes.values_mut()) {
                p.status.state = StatusState::Idle;
                p.attention = Default::default();
            }
            st.activity.clear();
            st.overlays.activity = true;
        }),
        surface("agents", |st| st.overlays.agents = true),
        surface("agents-empty", |st| {
            for sv in st.servers.values_mut() {
                for p in sv.panes.values_mut() {
                    p.agent = None;
                }
            }
            st.overlays.agents = true;
        }),
        surface("agents-fleets", |st| {
            st.fleets = fleets();
            st.overlays.agents = true;
        }),
        with_fleets("fleet"),
        with_fleets("fleet-review").key(Key::Up).key(Key::Up),
        with_fleets("fleet-older").key(Key::Right),
        surface("fleet-conflict", |st| {
            st.fleets = fleets();
            st.fleets.problem = Some(i18n::f(
                K::FlConflict,
                &["claude-2", "main", "src/import.rs, src/lib.rs"],
            ));
            st.overlays.fleet = true;
        }),
        with_fleets("fleet-files").with(pick_files).key(Key::Down),
        with_fleets("fleet-files-many").with(|c| {
            pick_files(c);
            c.fleet.ask(FleetAsk::Press(FleetBtn::All));
        }),
        surface("fleet-files-unlisted", |st| {
            st.fleets = fleets();
            st.fleets.unlisted(240);
            st.overlays.fleet = true;
        })
        .with(pick_files),
        surface("fleet-leave", |st| {
            st.fleets = fleets();
            st.overlays.fleet = true;
            st.confirm = Some(crate::app::fleet::question_for_test());
        }),
        surface("fleet-left", |st| {
            st.fleets = fleets();
            let undo = "git -C /work/importer merge --abort";
            st.fleets.problem = Some(i18n::f(
                K::FlLeft,
                &[
                    "claude-2",
                    "/work/importer",
                    "src/import.rs, src/lib.rs",
                    undo,
                ],
            ));
            st.overlays.fleet = true;
        }),
        surface("fleet-none", |st| st.overlays.fleet = true),
        with_layouts("layouts"),
        with_layouts("layouts-quiet").with(|c| c.layouts.start_on("docs")),
        with_layouts("layouts-open").with(|c| c.layouts.start_on("work")),
        with_layouts("layouts-save").with(|c| c.layouts.start_save()),
        with_layouts("layouts-rename").with(|c| ask_layouts(c, Btn::Rename)),
        with_layouts("layouts-delete").with(|c| ask_layouts(c, Btn::Delete)),
        surface("layouts-empty", |st| {
            st.layouts.generation = 1;
            st.layouts.server = "local".into();
            st.overlays.layouts = true;
        }),
        surface("paste", |st| {
            st.paste_confirm = Some(PasteConfirm {
                bytes: 6 << 20,
                preview: "cargo build --release".into(),
            });
        }),
        surface("confirm", |st| {
            st.confirm = Some(Confirm {
                title: i18n::f(K::ClosePaneAsk, &["cargo run"]),
                body: i18n::t(K::CloseAskBody).into(),
                yes: i18n::t(K::Close).into(),
                danger: true,
            });
        }),
        surface("rename", |st| {
            st.ui_request = Some(UiRequest {
                server: String::new(),
                request_id: super::finder::RENAME_SESSION.into(),
                title: i18n::t(K::ActRenameSession).trim_end_matches('…').into(),
                items: None,
                placeholder: Some("main".into()),
            });
        }),
        surface("search", |st| {
            st.search = Some(SearchView {
                error: Some("bad".into()),
                ..Default::default()
            });
        }),
        found("find-all", |_| {}),
        found("find-all-older", |st| {
            // A server that has the method but no share for each pane, and one without it.
            for h in st.find_all.groups.iter_mut().flat_map(|g| &mut g.hits) {
                h.span = (0, 0);
            }
            let why = "unknown method search.scrollback";
            st.find_all.notes = vec![crate::app::find_all::find_all_note("devbox", why)];
        }),
        surface("find-all-new", |st| st.overlays.find_all = true),
        surface("find-all-none", |st| st.overlays.find_all = true).typing("nowhere"),
        surface("find-all-error", |st| {
            st.overlays.find_all = true;
            st.find_all.error = Some("bad regex".into());
        })
        .with(|c| c.find_all.start(Some(("(".into(), true, false)))),
        surface("context", |st| st.context = Some(ContextPick::Copy)),
        surface("context-send", |st| st.context = Some(ContextPick::Send)).key(Key::Enter),
        surface("ai-error", |st| {
            st.ai = Some(AiView {
                generation: 1,
                pane: Some(("local".into(), "p1".into())),
                command: Some("cargo test".into()),
                error: Some(i18n::f(K::AiConnect, &["connection refused"])),
                ..Default::default()
            });
        }),
        surface("undo", |_| {}).with(|c| {
            c.toast.undo(i18n::f(K::Closed, &["server"]), 8.0);
        }),
        surface("config-error", |st| {
            set(
                st,
                "config_error",
                json!("init.lua:12: unexpected symbol near '}'"),
            );
        }),
        surface("lost", |st| {
            for sv in st.servers.values_mut() {
                sv.conn = Conn::Offline("connection refused".into());
            }
        }),
        surface("empty", |st| no_sessions(st, Conn::Online)),
        surface("starting", |st| no_sessions(st, Conn::Connecting)),
        surface("no-server", |st| {
            no_sessions(
                st,
                Conn::Offline("cannot start ladybirdd: No such file or directory".into()),
            );
        }),
        surface("welcome", |_| {}).with(|c| c.empty.welcome = true),
    ]
}
