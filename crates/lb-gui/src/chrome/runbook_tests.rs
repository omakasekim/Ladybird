//! Offscreen tests of the runbook panel (recording painter, no window).

use super::*;
use crate::chrome::Chrome;
use crate::chrome::testing::{Op, Recorder, fixture};
use crate::i18n::Locale;
use crate::model::AppState;
use crate::theme::Resolved;
use crate::ui::Input;

const SRC: &str = "# Deploy\n\n## Build\n```bash\ncargo build\n```\n\n## Test\n```sh\ncargo test\n```\n\n## Migrate\n```bash\n./migrate\n```\n\n## Ship\n```bash\n./ship\n```\n\n## Notes\n```bash {skip}\necho never\n```\n";

const WIN: Rect = Rect::new(0.0, 0.0, 1200.0, 800.0);

/// A fresh temp dir for one test.
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "lb-gui-runbook-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn book() -> Runbook {
    rb::parse(SRC).unwrap()
}

fn run_in(dir: &Path) -> Run {
    Run {
        server: "local".into(),
        label: "runbook".into(),
        file: dir.join("deploy.md"),
        home: dir.join("home"),
        started: 1_000.0,
    }
}

/// A sidecar of this run: build ok, test failed (exit 2), migrate running, ship pending.
fn sidecar(run: &Run, b: &Runbook) -> Sidecar {
    let mut sc = Sidecar::new(&run.file, "abc", b, "pane", run.started + 1.0);
    sc.steps[0].state = StepState::Ok;
    sc.steps[0].duration_ms = Some(1_200);
    sc.steps[1].state = StepState::Failed;
    sc.steps[1].exit_code = Some(2);
    sc.steps[1].duration_ms = Some(300);
    sc.steps[2].state = StepState::Running;
    sc
}

fn chrome_with(dir: &Path, live: bool) -> Chrome {
    let mut c = Chrome::default();
    let b = book();
    let run = run_in(dir);
    let sc = sidecar(&run, &b);
    c.runbook.open(run, &b);
    if live {
        c.runbook.apply(&sc);
    }
    c
}

fn frame(c: &mut Chrome, st: &AppState, input: &Input) -> (Recorder, Vec<Intent>) {
    let l = c.layout(WIN, st);
    let mut p = Recorder::default();
    let out = c.draw(&mut p, input, st, &l);
    (p, out)
}

fn keys(k: &[Key]) -> Input {
    Input {
        keys: k.to_vec(),
        ..Default::default()
    }
}

#[test]
fn panel_docks_right_and_shrinks_workspace() {
    let dir = tmp("dock");
    let st = fixture();
    let mut c = Chrome::default();
    let full = c.layout(WIN, &st).workspace;
    c.runbook.open(run_in(&dir), &book());
    let l = c.layout(WIN, &st);
    let r = c.runbook.rect().unwrap();
    assert_eq!(l.workspace.w + RUNBOOK_W, full.w);
    assert_eq!(r.x, l.workspace.right());
    assert_eq!(r.right(), WIN.w);
    assert!(c.wants_mouse((r.x + 10.0, r.y + 100.0), &st));
    assert!(c.wants_keyboard(&st), "an opened panel has the keyboard");
    // A narrow window has no room for it.
    let l = c.layout(Rect::new(0.0, 0.0, 500.0, 400.0), &st);
    assert!(c.runbook.rect().is_none());
    assert_eq!(l.workspace.w, 500.0);
}

#[test]
fn rows_show_every_state() {
    let dir = tmp("rows");
    let st = fixture();
    let mut c = chrome_with(&dir, true);
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(p.has_text("Deploy"), "title");
    for name in ["build", "test", "migrate", "ship", "notes"] {
        assert!(p.has_text(name), "{name}: {:?}", p.texts());
    }
    for mark in ["✓", "✗", "▶", "·", "-"] {
        assert!(p.texts().contains(&mark), "mark {mark}");
    }
    assert!(p.has_text("1.2 s"), "ok duration");
    assert!(p.has_text("exit 2 · 0.3 s"), "failed exit code and time");
    assert!(p.has_text("running"));
    assert!(p.has_text("pending"));
    assert!(p.has_text("skipped"));

    // The running row is highlighted; the failed one is in the (readable) error colour.
    let t = Resolved::from_theme(&st.theme);
    let (_, my) = p.text_pos("migrate").unwrap();
    assert!(
        p.ops.iter().any(|o| matches!(o, Op::Rect(r, _, c)
            if *c == t.selected && r.y <= my && r.bottom() > my)),
        "running row highlight"
    );
    let failed = readable(t.failed, t.sidebar, t.text);
    assert!(contrast(failed, t.sidebar) >= crate::theme::contrast::MIN_TEXT);
    let colour_of = |s: &str| {
        p.ops.iter().find_map(|o| match o {
            Op::Text(_, _, x, _, _, c) if x == s => Some(*c),
            _ => None,
        })
    };
    assert_eq!(colour_of("test"), Some(failed));
    assert_eq!(colour_of("exit 2 · 0.3 s"), Some(failed));
    assert_eq!(p.clip_depth, 0);
}

#[test]
fn failed_colour_is_readable_in_every_theme() {
    for th in crate::theme::presets::all() {
        let t = Resolved::from_theme(&th);
        let c = readable(t.failed, t.sidebar, t.text);
        assert!(
            contrast(c, t.sidebar) >= crate::theme::contrast::MIN_TEXT,
            "{}",
            th.name
        );
    }
}

#[test]
fn enter_forwards_newline_to_the_runner() {
    let dir = tmp("enter");
    let st = fixture();
    let mut c = chrome_with(&dir, true);
    let (_, out) = frame(&mut c, &st, &keys(&[Key::Enter]));
    let sent: Vec<_> = out
        .iter()
        .filter_map(|i| match i {
            Intent::Call {
                server,
                method,
                params,
            } if method == "pane.input" => Some((server.clone(), params.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [(
            "local".to_string(),
            json!({ "target": "runbook", "data": "\n" })
        )]
    );
    // `s` skips, `q` stops.
    for (typed, data) in [("s", "s\n"), ("q", "q\n")] {
        let input = Input {
            text: typed.into(),
            ..Default::default()
        };
        let (_, out) = frame(&mut c, &st, &input);
        assert!(
            out.iter().any(|i| matches!(i, Intent::Call { params, .. }
                if params["data"] == data)),
            "{typed}: {out:?}"
        );
    }
}

#[test]
fn enter_goes_nowhere_without_focus_or_before_the_run_starts() {
    let dir = tmp("nofocus");
    let mut st = fixture();
    let mut c = chrome_with(&dir, true);
    c.runbook.blur();
    assert!(!c.wants_keyboard(&st));
    let (_, out) = frame(&mut c, &st, &keys(&[Key::Enter]));
    assert!(!out.iter().any(|i| matches!(i, Intent::Call { .. })));

    // Not live yet (trust / variable prompt): Enter focuses the runner pane instead.
    if let Some(p) = st
        .servers
        .get_mut("local")
        .and_then(|sv| sv.panes.get_mut("p3"))
    {
        p.label = Some("runbook".into());
    }
    let mut c = chrome_with(&dir, false);
    let (_, out) = frame(&mut c, &st, &keys(&[Key::Enter]));
    assert!(!out.iter().any(|i| matches!(i, Intent::Call { .. })));
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Focus(f) if f.pane == "p3")),
        "{out:?}"
    );
    assert!(!c.runbook.focused(), "the terminal has the keyboard now");
}

#[test]
fn escape_closes_and_gives_the_space_back() {
    let dir = tmp("esc");
    let st = fixture();
    let mut c = chrome_with(&dir, true);
    let full = crate::chrome::layout(WIN, &st).workspace;
    let (_, out) = frame(&mut c, &st, &keys(&[Key::Escape]));
    assert!(!c.runbook.is_open());
    assert!(!out.iter().any(|i| matches!(i, Intent::Call { .. })));
    let l = c.layout(WIN, &st);
    assert_eq!(l.workspace, full);
    assert!(c.runbook.rect().is_none());
    assert!(!c.wants_keyboard(&st));
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(!p.has_text("Deploy"));
}

#[test]
fn polls_the_sidecar_only_while_open() {
    let dir = tmp("poll");
    // Idle panes: nothing else in the chrome animates, so every timed frame is the panel's.
    let mut st = fixture();
    st.activity.clear();
    for sv in st.servers.values_mut() {
        for p in sv.panes.values_mut() {
            p.status.state = lb_proto::model::StatusState::Idle;
        }
    }
    let b = book();
    let run = run_in(&dir);
    std::fs::write(&run.file, SRC).unwrap();
    let mut c = Chrome::default();
    // Closed: drawing never reads anything.
    for i in 0..3 {
        let input = Input {
            time: f64::from(i),
            ..Default::default()
        };
        frame(&mut c, &st, &input);
    }
    assert_eq!(c.runbook.polls, 0);

    // An old sidecar (an earlier run) is ignored.
    let mut old = sidecar(&run, &b);
    old.started_at = run.started - 3600.0;
    let path = rb::sidecar_path(&run.file);
    std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    c.runbook.open(run.clone(), &b);
    let at = |t: f64| Input {
        time: t,
        ..Default::default()
    };
    let (_, out) = frame(&mut c, &st, &at(10.0));
    assert_eq!(c.runbook.polls, 1);
    assert!(c.runbook.rows().iter().all(|r| r.state != StepState::Ok));
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::RedrawIn(s) if (*s - 0.5).abs() < 1e-6)),
        "asks for the next poll: {out:?}"
    );

    // This run's sidecar: picked up on the next poll, not before.
    std::fs::write(&path, serde_json::to_vec(&sidecar(&run, &b)).unwrap()).unwrap();
    frame(&mut c, &st, &at(10.2));
    assert_eq!(c.runbook.polls, 1);
    frame(&mut c, &st, &at(10.6));
    assert_eq!(c.runbook.polls, 2);
    assert_eq!(c.runbook.rows()[0].state, StepState::Ok);
    assert_eq!(c.runbook.rows()[1].exit_code, Some(2));

    // Finished: no more polling and no more timed frames.
    let mut done = sidecar(&run, &b);
    done.state = "failed".into();
    done.finished_at = Some(run.started + 9.0);
    std::fs::write(&path, serde_json::to_vec(&done).unwrap()).unwrap();
    frame(&mut c, &st, &at(11.2));
    let polls = c.runbook.polls;
    let (p, out) = frame(&mut c, &st, &at(20.0));
    assert_eq!(c.runbook.polls, polls);
    assert!(
        !out.iter().any(|i| matches!(i, Intent::RedrawIn(_))),
        "{out:?}"
    );
    assert!(p.has_text("Finished"));

    // Closed again: no polls.
    c.runbook.close();
    frame(&mut c, &st, &at(30.0));
    assert_eq!(c.runbook.polls, polls);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a11y_lists_the_steps() {
    let dir = tmp("ax");
    let st = fixture();
    let mut c = chrome_with(&dir, true);
    assert!(c.runbook.a11y_view().is_none(), "no rect before layout");
    frame(&mut c, &st, &Input::default());
    let snap = c.runbook.a11y_view().unwrap();
    assert_eq!(snap.rows.len(), 5);
    assert_eq!(snap.rows[0], ("1. build".to_string(), "1.2 s".to_string()));
    assert_eq!(snap.rows[1].1, "exit 2 · 0.3 s");
    assert_eq!(snap.running, Some(2));
    let mut nodes = Vec::new();
    let (list, focus) = a11y_nodes(&snap, 2.0, &mut nodes);
    assert_eq!(nodes.len(), 6, "a list and five items");
    let (_, l) = nodes.iter().find(|(id, _)| *id == list).unwrap();
    assert_eq!(l.role(), Role::List);
    assert_eq!(l.label(), Some("Runbook Deploy"));
    assert_eq!(l.children().len(), 5);
    let items: Vec<_> = nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::ListItem)
        .collect();
    assert_eq!(items.len(), 5);
    assert_eq!(items[2].1.label(), Some("3. migrate"));
    assert_eq!(items[2].1.is_selected(), Some(true));
    assert_eq!(focus, Some(items[2].0), "the running step has the focus");

    // Through the tree builder: the panel is a child of the window.
    let ax = crate::a11y::Snapshot {
        state: &st,
        scale: 2.0,
        window: (2400.0, 1600.0),
        tab_rects: Vec::new(),
        panes: Vec::new(),
        finder: None,
        review: None,
        runbook: Some(snap),
        ssh: None,
        settings: None,
        ui: Default::default(),
    };
    let mut b = crate::a11y::Builder::default();
    let up = b.update(&ax, std::time::Instant::now());
    assert!(up.nodes.iter().any(|(id, _)| *id == list));
    assert_eq!(up.focus, items[2].0);
    let (_, root) = up
        .nodes
        .iter()
        .find(|(id, _)| *id == crate::a11y::tree::ROOT)
        .unwrap();
    assert!(root.children().contains(&list));
}

#[test]
fn palette_offers_run_runbook_in_english_and_korean() {
    assert_eq!(crate::i18n::action("runbook.open"), Some("Run runbook…"));
    assert!(lb_config::is_builtin("runbook.open"));
    for (l, want) in [(Locale::En, "Run runbook…"), (Locale::Ko, "런북 실행…")] {
        let prev = crate::i18n::current();
        crate::i18n::set(l);
        let mut st = fixture();
        st.overlays.palette = true;
        let mut c = Chrome::default();
        frame(&mut c, &st, &Input::default());
        let shown: Vec<String> = c.finder.shown().map(str::to_owned).collect();
        crate::i18n::set(prev);
        assert!(shown.iter().any(|s| s == want), "{l:?}: {shown:?}");
    }
}

#[test]
fn korean_panel_strings_fit() {
    let dir = tmp("ko");
    let prev = crate::i18n::current();
    crate::i18n::set(Locale::Ko);
    let st = fixture();
    let mut c = chrome_with(&dir, true);
    let (p, _) = frame(&mut c, &st, &Input::default());
    crate::i18n::set(prev);
    for s in [
        "Enter 다음 · S 건너뛰기 · Q 중지 · Esc 닫기",
        "대기",
        "건너뜀",
        "실행 중",
    ] {
        assert!(
            p.texts().contains(&s),
            "{s} cut or missing: {:?}",
            p.texts()
        );
    }
    assert!(
        !p.texts().iter().any(|t| t.contains('…')),
        "{:?}",
        p.texts()
    );
}

#[test]
fn finds_runnable_runbooks_near_the_pane() {
    let dir = tmp("find");
    std::fs::create_dir_all(dir.join("runbooks")).unwrap();
    std::fs::create_dir_all(dir.join("docs/runbooks")).unwrap();
    std::fs::write(dir.join("deploy.md"), SRC).unwrap();
    std::fs::write(dir.join("README.md"), "# Readme\n\nNo code here.\n").unwrap();
    std::fs::write(
        dir.join("runbooks/only-skip.md"),
        "```bash {skip}\necho x\n```\n",
    )
    .unwrap();
    std::fs::write(dir.join("runbooks/notes.txt"), "```bash\nls\n```\n").unwrap();
    std::fs::write(
        dir.join("docs/runbooks/release.md"),
        "```sh\nmake release\n```\n",
    )
    .unwrap();
    let found = find(&dir);
    let names: Vec<_> = found
        .iter()
        .map(|(p, t)| {
            (
                p.strip_prefix(&dir).unwrap().display().to_string(),
                t.clone(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("deploy.md".to_string(), "Deploy".to_string()),
            (
                "docs/runbooks/release.md".to_string(),
                "release.md".to_string()
            ),
        ]
    );
    assert_eq!(
        pick_label(&dir, &found[1].0, &found[1].1),
        "release.md · docs/runbooks/release.md"
    );
    assert!(find(&dir.join("missing")).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn labels_and_argv() {
    assert_eq!(unique_label([]), "runbook-runner");
    assert_eq!(unique_label(["runbook-runner", "x"]), "runbook-runner-2");
    assert_eq!(
        unique_label(["runbook-runner", "runbook-runner-2"]),
        "runbook-runner-3"
    );
    let argv = runner_argv(Path::new("/tmp/a b/deploy.md"));
    assert!(argv[0] == "lb" || argv[0].ends_with("/lb"), "{argv:?}");
    assert_eq!(&argv[1..], ["runbook", "--step", "/tmp/a b/deploy.md"]);
}

#[test]
fn close_button_closes() {
    let dir = tmp("closebtn");
    let st = fixture();
    let mut c = chrome_with(&dir, true);
    frame(&mut c, &st, &Input::default());
    let r = c.runbook.rect().unwrap();
    // The close icon sits at the top right of the header.
    let input = Input {
        mouse: (r.right() - PAD - CLOSE / 2.0 + 4.0, r.y + 8.0 + CLOSE / 2.0),
        clicked: true,
        down: true,
        ..Default::default()
    };
    frame(&mut c, &st, &input);
    assert!(!c.runbook.is_open());
}
