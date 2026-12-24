//! A fake `Painter` that records every call, for snapshot-style tests of the chrome.
//! Text metrics are deterministic: 7 px per cell at 13 px (scaled by size), line height 1.3 x size.
//! Wide characters (Hangul, CJK) take two cells, as in a real UI font, so layout tests see the
//! width a Korean label really needs.

use crate::ui::{Icon, Painter, Rect, Rgba, Weight};
use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Rect(Rect, f32, Rgba),
    Border(Rect, f32, f32, Rgba),
    Shadow(Rect, f32, f32, Rgba),
    Text(f32, f32, String, f32, Weight, Rgba),
    Icon(Rect, Icon, Rgba),
    PushClip(Rect),
    PopClip,
}

#[derive(Default)]
pub struct Recorder {
    pub ops: Vec<Op>,
    pub measures: usize,
    pub clip_depth: i32,
}

pub fn char_w(size: f32) -> f32 {
    7.0 * size / 13.0
}

/// Width of `text` in the recorder's metrics: one cell per narrow char, two per wide one.
pub fn text_w(text: &str, size: f32) -> f32 {
    use unicode_width::UnicodeWidthChar;
    let cells: usize = text.chars().map(|c| c.width().unwrap_or(0).max(1)).sum();
    cells as f32 * char_w(size)
}

/// Monospace text goes by clusters, as the real painter lays it out.
fn width(text: &str, size: f32, weight: Weight) -> f32 {
    if weight.is_mono() {
        crate::render::mono::cells(text) as f32 * char_w(size)
    } else {
        text_w(text, size)
    }
}

impl Recorder {
    pub fn texts(&self) -> Vec<&str> {
        self.ops
            .iter()
            .filter_map(|o| match o {
                Op::Text(_, _, s, ..) => Some(s.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn has_text(&self, needle: &str) -> bool {
        self.texts().iter().any(|t| t.contains(needle))
    }

    /// Position of the first text op whose string equals `s`.
    pub fn text_pos(&self, s: &str) -> Option<(f32, f32)> {
        self.ops.iter().find_map(|o| match o {
            Op::Text(x, y, t, ..) if t == s => Some((*x, *y)),
            _ => None,
        })
    }

    pub fn icons(&self) -> Vec<Icon> {
        self.ops
            .iter()
            .filter_map(|o| match o {
                Op::Icon(_, i, _) => Some(*i),
                _ => None,
            })
            .collect()
    }

    pub fn count_shadows(&self) -> usize {
        self.ops
            .iter()
            .filter(|o| matches!(o, Op::Shadow(..)))
            .count()
    }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.measures = 0;
    }

    /// Compact, human-readable dump (one op per line) for snapshot comparisons.
    pub fn dump(&self) -> String {
        let mut s = String::new();
        for o in &self.ops {
            let _ = match o {
                Op::Rect(r, rad, _) => writeln!(s, "rect {} r{rad}", fr(r)),
                Op::Border(r, rad, w, _) => writeln!(s, "border {} r{rad} w{w}", fr(r)),
                Op::Shadow(r, rad, b, _) => writeln!(s, "shadow {} r{rad} b{b}", fr(r)),
                Op::Text(x, y, t, size, w, _) => writeln!(s, "text {x},{y} {size} {w:?} {t:?}"),
                Op::Icon(r, i, _) => writeln!(s, "icon {} {i:?}", fr(r)),
                Op::PushClip(r) => writeln!(s, "clip {}", fr(r)),
                Op::PopClip => writeln!(s, "unclip"),
            };
        }
        s
    }
}

fn fr(r: &Rect) -> String {
    format!("{},{} {}x{}", r.x, r.y, r.w, r.h)
}

impl Painter for Recorder {
    fn rect(&mut self, r: Rect, radius: f32, fill: Rgba) {
        self.ops.push(Op::Rect(r, radius, fill));
    }
    fn border(&mut self, r: Rect, radius: f32, width: f32, color: Rgba) {
        self.ops.push(Op::Border(r, radius, width, color));
    }
    fn shadow(&mut self, r: Rect, radius: f32, blur: f32, color: Rgba) {
        self.ops.push(Op::Shadow(r, radius, blur, color));
    }
    fn text(&mut self, x: f32, y: f32, text: &str, size: f32, weight: Weight, color: Rgba) -> f32 {
        self.ops
            .push(Op::Text(x, y, text.to_string(), size, weight, color));
        width(text, size, weight)
    }
    fn measure(&mut self, text: &str, size: f32, weight: Weight) -> (f32, f32) {
        self.measures += 1;
        (width(text, size, weight), size * 1.3)
    }
    fn icon(&mut self, r: Rect, icon: Icon, color: Rgba) {
        self.ops.push(Op::Icon(r, icon, color));
    }
    fn push_clip(&mut self, r: Rect) {
        self.clip_depth += 1;
        self.ops.push(Op::PushClip(r));
    }
    fn pop_clip(&mut self) {
        self.clip_depth -= 1;
        assert!(self.clip_depth >= 0, "unbalanced pop_clip");
        self.ops.push(Op::PopClip);
    }
}

/// One frame of a single overlay in a 1000x700 window; returns the ops and the intents.
pub fn overlay_frame(
    st: &AppState,
    input: &crate::ui::Input,
    draw: impl FnOnce(&mut super::Ctx),
) -> (Recorder, Vec<crate::model::Intent>) {
    let mut rec = Recorder::default();
    let t = crate::theme::Resolved::default();
    let mut m = super::text::Measurer::default();
    let mut out = Vec::new();
    let mut cx = super::Ctx {
        p: &mut rec,
        m: &mut m,
        input,
        state: st,
        t: &t,
        out: &mut out,
        keys: true,
        window: Rect::new(0.0, 0.0, 1000.0, 700.0),
        redraw_in: None,
        tip: None,
    };
    draw(&mut cx);
    assert_eq!(rec.clip_depth, 0, "unbalanced clips");
    (rec, out)
}

// ---------------------------------------------------------------------------------------------
// Fixture state: two servers, a few sessions/tabs/panes in every status.

use crate::i18n::{self, K};
use crate::model::{ActivityItem, AppState, Conn, Focus, Overlays, ServerView};
use lb_proto::model::{
    Agent, Attention, GitInfo, Need, Node, Pane, Session, SplitDir, Status, StatusSource,
    StatusState, Tab,
};
use std::collections::BTreeMap;

pub fn pane(id: &str, title: &str, state: StatusState, agent: Option<Agent>) -> Pane {
    Pane {
        id: id.into(),
        label: None,
        title: title.into(),
        cwd: "/Users/me/code/ladybird".into(),
        command: vec!["zsh".into()],
        pid: Some(100),
        cols: 80,
        rows: 24,
        status: Status {
            state,
            reason: None,
            since: 1000,
            source: StatusSource::Heuristic,
        },
        agent,
        exit_code: None,
        resume: None,
        created_at: 1000,
        git: Some(GitInfo {
            repo: "ladybird".into(),
            branch: Some("main".into()),
            dirty: state == StatusState::Working,
            ahead: 0,
            behind: 0,
        }),
        lineage: None,
        attention: marks(state, agent),
    }
}

/// What the server tells of a pane that nobody has looked at yet.
fn marks(state: StatusState, agent: Option<Agent>) -> Attention {
    let ended = matches!(state, StatusState::Done | StatusState::Failed);
    Attention {
        need: (state == StatusState::Waiting).then_some(Need::Approval),
        since: if state == StatusState::Waiting {
            1000
        } else {
            0
        },
        unread: ended,
        bell: false,
        finished: match (state, agent) {
            (StatusState::Failed, _) => Some(101),
            (StatusState::Done, None) => Some(0),
            _ => None,
        },
    }
}

pub fn tab(id: &str, title: &str, panes: &[&str]) -> Tab {
    let layout = if panes.len() == 1 {
        Node::Pane {
            pane: panes[0].into(),
        }
    } else {
        Node::Split {
            split: SplitDir::Row,
            ratios: vec![1.0 / panes.len() as f32; panes.len()],
            children: panes
                .iter()
                .map(|p| Node::Pane { pane: (*p).into() })
                .collect(),
        }
    };
    Tab {
        id: id.into(),
        title: title.into(),
        layout,
        active_pane: Some(panes[0].into()),
        zoomed: None,
    }
}

pub fn fixture() -> AppState {
    use StatusState::*;
    let mut local = ServerView {
        id: "local".into(),
        name: i18n::t(K::LocalMac).into(),
        url: "unix:///tmp/ladybird.sock".into(),
        conn: Conn::Online,
        sessions: vec![
            Session {
                id: "s1".into(),
                name: "main".into(),
                tabs: vec![
                    tab("t1", "agents", &["p1", "p2"]),
                    tab("t2", "server", &["p3"]),
                    tab("t3", "tests", &["p4"]),
                ],
                active_tab: Some("t1".into()),
                created_at: 1000,
            },
            Session {
                id: "s2".into(),
                name: "notes".into(),
                tabs: vec![tab("t4", "", &["p5"])],
                active_tab: Some("t4".into()),
                created_at: 1000,
            },
        ],
        panes: BTreeMap::new(),
        began: BTreeMap::new(),
        link: Default::default(),
    };
    for p in [
        pane("p1", "claude", Waiting, Some(Agent::Claude)),
        pane("p2", "codex", Working, Some(Agent::Codex)),
        pane("p3", "cargo run", Working, None),
        pane("p4", "cargo test", Failed, None),
        pane("p5", "zsh", Idle, None),
    ] {
        local.panes.insert(p.id.clone(), p);
    }
    // As the server tells them.
    for (id, reason) in [
        ("p1", "Do you want to apply this edit?"),
        ("p4", "exit 101"),
    ] {
        if let Some(p) = local.panes.get_mut(id) {
            p.status.reason = Some(reason.into());
        }
    }
    let mut remote = ServerView {
        id: "build".into(),
        name: "build-box".into(),
        url: "ws://build:7711/ws".into(),
        conn: Conn::Offline("connection refused".into()),
        sessions: vec![Session {
            id: "s1".into(),
            name: "ci".into(),
            tabs: vec![tab("t1", "deploy", &["p1"])],
            active_tab: Some("t1".into()),
            created_at: 1000,
        }],
        panes: BTreeMap::new(),
        began: BTreeMap::new(),
        link: Default::default(),
    };
    remote
        .panes
        .insert("p1".into(), pane("p1", "deploy", Done, None));
    let mut servers = BTreeMap::new();
    servers.insert(local.id.clone(), local);
    servers.insert(remote.id.clone(), remote);
    AppState {
        servers,
        focus: Some(Focus {
            server: "local".into(),
            session: "s1".into(),
            tab: "t1".into(),
            pane: "p1".into(),
        }),
        mode: None,
        overlays: Overlays::default(),
        sidebar_open: false,
        config: Some(lb_proto::ConfigResult {
            keymap: vec![
                lb_proto::Binding {
                    keys: "cmd+d".into(),
                    action: "split.right".into(),
                    args: serde_json::Value::Null,
                },
                lb_proto::Binding {
                    keys: "cmd+shift+p".into(),
                    action: "palette.open".into(),
                    args: serde_json::Value::Null,
                },
            ],
            modes: [("resize".to_string(), vec![])].into_iter().collect(),
            actions: vec![lb_proto::ActionInfo {
                name: "deploy".into(),
                description: "Run deploy in a split".into(),
            }],
            theme: "Ladybird Night".into(),
            font: lb_proto::Font::default(),
            settings: serde_json::Value::Null,
        }),
        themes: crate::theme::builtin(),
        theme: crate::theme::presets::night(),
        activity: vec![
            ActivityItem {
                at: 9_940,
                server: "local".into(),
                pane: Some("p1".into()),
                title: "claude is waiting".into(),
                body: "Do you want to apply this edit?".into(),
                status: Some(local_status(Waiting)),
                read: false,
                progress: None,
            },
            ActivityItem {
                at: 9_000,
                server: "local".into(),
                pane: Some("p4".into()),
                title: "cargo test failed".into(),
                body: "exit 101".into(),
                status: Some(local_status(Failed)),
                read: true,
                progress: None,
            },
            ActivityItem {
                at: 8_100,
                server: "build".into(),
                pane: Some("upload".into()),
                title: i18n::f(K::UpTitle, &["rows.csv"]),
                body: i18n::f(K::UpDone, &["build-box", "2.4", "/tmp/rows.csv"]),
                status: None,
                read: false,
                progress: None,
            },
            ActivityItem {
                at: 2_500,
                server: "build".into(),
                pane: None,
                title: i18n::f(K::Disconnected, &["build-box"]),
                body: "connection refused".into(),
                status: None,
                read: true,
                progress: None,
            },
        ],
        ui_request: None,
        font_size: 13.0,
        scale: 2.0,
        status_bar: false,
        now: 10_000,
        search: None,
        paste_confirm: None,
        context: None,
        focused_pane_rect: Some(crate::ui::Rect::new(0.0, 36.0, 1000.0, 664.0)),
        previews: Default::default(),
        presence: Default::default(),
        history: Default::default(),
        find_all: Default::default(),
        block_info: None,
        ai: None,
        agent_lines: Default::default(),
        fleets: Default::default(),
        fonts: std::sync::Arc::new(
            [
                ("Cascadia Code", true),
                ("JetBrains Mono", true),
                ("Menlo", true),
                ("Monaco", true),
                ("Helvetica", false),
                ("Times", false),
            ]
            .map(|(n, mono)| crate::model::FontName {
                name: n.into(),
                mono,
            })
            .to_vec(),
        ),
        confirm: None,
        layouts: Default::default(),
        hosts: Default::default(),
        reduce_motion: false,
        contrast: false,
    }
}

fn local_status(state: StatusState) -> Status {
    Status {
        state,
        reason: None,
        since: 1000,
        source: StatusSource::Heuristic,
    }
}

/// Three layouts of the local server: two saved ones (one runs two commands, one is quiet) and
/// one from init.lua whose session is open.
pub fn layouts() -> crate::model::LayoutsView {
    use crate::model::{LayoutItem, LayoutShape, LayoutsView};
    use serde_json::json;
    let item = |v: serde_json::Value, spec: serde_json::Value| {
        let mut it = LayoutItem::parse(&v).expect("a layout entry");
        it.shape = Some(LayoutShape::parse(&spec));
        it
    };
    LayoutsView {
        server: "local".into(),
        items: vec![
            item(
                json!({ "name": "api", "source": "saved", "tabs": 2, "panes": 4, "saved_at": 1 }),
                json!({ "session": "api", "tabs": [
                    { "title": "code", "layout": { "split": "row", "ratios": [0.6, 0.4], "children": [
                        { "label": "editor", "command": "nvim ." },
                        { "split": "column", "ratios": [0.5, 0.5], "children": [
                            { "command": ["cargo", "watch", "-x", "test"] },
                            {}
                        ] }
                    ] } },
                    { "title": "logs", "layout": { "title": "logs" } }
                ] }),
            ),
            item(
                json!({ "name": "docs", "source": "saved", "tabs": 1, "panes": 2, "saved_at": 1 }),
                json!({ "tabs": [ { "layout": { "split": "column", "ratios": [0.7, 0.3], "children": [
                    { "command": "vim notes.md", "run": false }, {}
                ] } } ] }),
            ),
            item(
                json!({ "name": "work", "source": "config", "tabs": 1, "panes": 1 }),
                json!({ "session": "main", "tabs": [ { "layout": { "command": "make" } } ] }),
            ),
        ],
        generation: 1,
        ..Default::default()
    }
}

/// Two fleets of the local server as `fleet.compare` tells them: `f2`, one attempt of each kind
/// of end and one that still runs in pane p2, and the older `f1`, which is all done.
pub fn fleets() -> super::fleet::Fleets {
    use serde_json::json;
    let tree = |name: &str| json!({ "name": name, "path": format!("/w/{name}"), "branch": name });
    let f2 = json!({
        "id": "f2", "state": "running", "created_at": 900, "into": "main",
        "title": "Make the importer skip rows it cannot read, and say how many it skipped",
        "check": "cargo test -p importer", "max_parallel": 3,
        "attempts": [
            {
                "id": "claude-1", "n": 1, "kind": "claude", "options": "", "state": "done",
                "worktree": tree("claude-1"), "elapsed_s": 412.3,
                "check": { "state": "passed", "exit_code": 0, "tail": ["ok. 31 passed"] },
                "work": { "commits": 2, "files": 3, "insertions": 84, "deletions": 12, "uncommitted": 0,
                    "list": [
                        { "path": "src/import.rs", "insertions": 60, "deletions": 10 },
                        { "path": "src/lib.rs", "insertions": 4, "deletions": 2 },
                        { "path": "tests/import.rs", "insertions": 20, "deletions": 0 },
                    ] },
            },
            {
                "id": "claude-2", "n": 2, "kind": "claude", "options": "--model opus", "state": "done",
                "worktree": tree("claude-2"), "elapsed_s": 655.0,
                "check": { "state": "failed", "exit_code": 101,
                    "tail": ["error: test failed, to rerun pass `-p importer`", ""] },
                "work": { "commits": 1, "files": 5, "insertions": 140, "deletions": 38, "uncommitted": 1,
                    "list": [
                        { "path": "src/import.rs", "insertions": 96, "deletions": 30 },
                        { "path": "src/lib.rs", "insertions": 12, "deletions": 8 },
                        { "path": "src/importer/recover/skipped_rows_report_with_a_long_name.rs",
                          "insertions": 32, "deletions": 0 },
                        { "path": "tests/data/bad rows.csv", "from": "tests/bad.csv",
                          "insertions": 0, "deletions": 0 },
                        { "path": "docs/import.png", "insertions": 0, "deletions": 0, "binary": true },
                    ] },
            },
            {
                "id": "codex-1", "n": 3, "kind": "codex", "state": "running", "pane": "p2",
                "worktree": tree("codex-1"), "elapsed_s": 95.0,
                "work": { "commits": 0, "files": 2, "insertions": 9, "deletions": 1, "uncommitted": 2 },
            },
            { "id": "codex-2", "n": 4, "kind": "codex", "state": "queued" },
        ],
        "shared": [
            { "path": "src/import.rs", "attempts": ["claude-1", "claude-2", "codex-1"] },
            { "path": "src/lib.rs", "attempts": ["claude-1", "claude-2"] },
        ],
        "shared_total": 2,
    });
    let f1 = json!({
        "id": "f1", "state": "finished", "created_at": 100, "into": "main", "title": "Fix the typo",
        "attempts": [{
            "id": "gemini-1", "n": 1, "kind": "gemini", "state": "timed_out", "elapsed_s": 7300.0,
            "worktree": tree("gemini-1"), "reason": "stopped after 120 min",
            "work": { "commits": 0, "files": 0, "insertions": 0, "deletions": 0, "uncommitted": 0 },
        }],
    });
    let mut out = super::fleet::Fleets::default();
    out.listed("local", &json!({ "fleets": [f1, f2] }), 1000);
    out
}
