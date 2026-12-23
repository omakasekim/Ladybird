//! Review overlay: rendering (recording painter, offscreen PNG), keyboard navigation, the
//! confirmation rule for every action, accessibility nodes, and the diff parser on real `git`
//! output from temp repositories with worktrees.

use super::a11y::Act;
use super::diff::{self, Limits, Status};
use super::*;
use crate::chrome::Chrome;
use crate::chrome::testing::{Recorder, fixture};
use crate::i18n::{self, Locale};
use crate::model::{AppState, Intent};
use crate::ui::{Input, Key, Rect};
use std::sync::Mutex;

const DIFF: &str = "diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,4 +1,5 @@ fn main() {
 fn main() {
-    println!(\"hi\");
+    println!(\"hello\"); // greet
+    let n = 42;
 }

@@ -20,3 +21,3 @@ fn other() {
 a
-b
+c
diff --git a/docs/old.md b/docs/new.md
similarity index 100%
rename from docs/old.md
rename to docs/new.md
diff --git a/logo.png b/logo.png
new file mode 100644
Binary files /dev/null and b/logo.png differ
diff --git \"a/\\355\\225\\234\\352\\270\\200.txt\" \"b/\\355\\225\\234\\352\\270\\200.txt\"
new file mode 100644
--- /dev/null
+++ \"b/\\355\\225\\234\\352\\270\\200.txt\"
@@ -0,0 +1 @@
+안녕하세요
";

fn wt(name: &str, dirty: u64) -> Worktree {
    Worktree {
        name: name.into(),
        label: Some(format!("{name}-label")),
        pane: Some("p1".into()),
        branch: format!("lb/{name}"),
        path: format!("/repo/.ladybird/worktrees/{name}"),
        repo: "/repo".into(),
        base: None,
        into: "main".into(),
        merge_base: None,
        ahead: 2,
        dirty,
        files: 4,
        insertions: 4,
        deletions: 2,
        error: None,
    }
}

type Calls = Arc<Mutex<Vec<Vec<String>>>>;

/// A view with a fake `lb` (records every call, answers list/diff/finish) running inline.
fn view(dirty: u64) -> (ReviewView, Calls) {
    let calls: Calls = Arc::default();
    let c2 = calls.clone();
    let list = serde_json::json!({ "worktrees": [wt("fix-a", dirty), wt("fix-b", 0)] }).to_string();
    let diff_json = serde_json::json!({
        "worktree": wt("fix-a", dirty), "diff": DIFF, "truncated": false, "bytes": DIFF.len()
    })
    .to_string();
    let runner: Runner = Arc::new(move |args: &[String]| {
        c2.lock().unwrap().push(args.to_vec());
        match args.get(1).map(String::as_str) {
            Some("review") if args.get(2).map(String::as_str) == Some("--all") => Ok(list.clone()),
            Some("review") => Ok(diff_json.clone()),
            Some("agent") => Ok("{\"action\":\"merged\"}".into()),
            _ => Err("unexpected".into()),
        }
    });
    let mut v = ReviewView {
        inline: true,
        ..Default::default()
    };
    v.set_runner(runner, Arc::new(|| {}));
    v.open(Some("fix-a".into()));
    v.poll();
    v.poll();
    (v, calls)
}

fn finishes(c: &Calls) -> Vec<Vec<String>> {
    c.lock()
        .unwrap()
        .iter()
        .filter(|a| a.iter().any(|s| s == "finish"))
        .cloned()
        .collect()
}

fn state() -> AppState {
    let mut st = fixture();
    st.overlays.review = true;
    // p1 is the agent of worktree fix-a (lineage, as `lb agent spawn --worktree` sets it).
    let p = st
        .servers
        .get_mut("local")
        .unwrap()
        .panes
        .get_mut("p1")
        .unwrap();
    p.lineage = Some(lb_proto::model::Lineage {
        worktree: Some(lb_proto::model::WorktreeRef {
            name: "fix-a".into(),
            path: "/repo/.ladybird/worktrees/fix-a".into(),
            branch: "lb/fix-a".into(),
            repo: "/repo".into(),
            base: None,
        }),
        ..Default::default()
    });
    st
}

/// Draws one frame through the chrome with `input`; returns the recorder and intents.
fn frame(c: &mut Chrome, st: &AppState, input: Input) -> (Recorder, Vec<Intent>) {
    let l = c.layout(Rect::new(0.0, 0.0, 1200.0, 800.0), st);
    let mut p = Recorder::default();
    let out = c.draw(&mut p, &input, st, &l);
    (p, out)
}

fn typed(s: &str) -> Input {
    Input {
        text: s.into(),
        ..Default::default()
    }
}

fn key(k: Key) -> Input {
    Input {
        keys: vec![k],
        ..Default::default()
    }
}

fn chrome_with(v: ReviewView) -> Chrome {
    let mut c = Chrome::default();
    c.review = v;
    c
}

#[test]
fn loads_list_and_diff_through_lb() {
    let (v, calls) = view(0);
    let c = calls.lock().unwrap().clone();
    assert_eq!(c[0], ["--json", "review", "--all"]);
    assert_eq!(c[1], ["--json", "review", "fix-a"]);
    assert_eq!(v.worktrees.len(), 2);
    assert_eq!(v.current().unwrap().name, "fix-a");
    let files = v.files();
    assert_eq!(files.len(), 4);
    assert_eq!(files[0].path(), "src/main.rs");
    assert_eq!(files[1].status, Status::Renamed);
    assert!(files[2].binary);
    assert_eq!(files[3].path(), "한글.txt");
}

#[test]
fn list_entries_with_errors_parse() {
    let l = parse_list(
        r#"{"worktrees":[{"name":"x","label":null,"pane":null,"branch":"lb/x","path":"/p","repo":"/r","base":null,"into":null,"merge_base":null,"ahead":0,"dirty":0,"files":0,"insertions":0,"deletions":0,"error":"gone"}]}"#,
    )
    .unwrap();
    assert_eq!(l[0].into, "");
    assert_eq!(l[0].error.as_deref(), Some("gone"));
}

#[test]
fn renders_files_hunks_and_actions() {
    i18n::set(Locale::En);
    let (v, _) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    let (p, _) = frame(&mut c, &st, Input::default());
    for s in [
        "Review",
        "src/main.rs",
        "docs/old.md → docs/new.md",
        "logo.png",
        "한글.txt",
        "Approve",
        "Request changes",
        "Discard",
        "fix-a-label",
        "fix-b-label",
    ] {
        assert!(p.has_text(s), "{s} missing: {:?}", p.texts());
    }
    assert!(p.has_text("@@ -1,4 +1,5 @@ fn main() {"));
    // Syntax colouring split the line into tokens: the keyword `let` and the number.
    assert!(p.texts().contains(&"let"), "{:?}", p.texts());
    assert!(p.texts().contains(&"42"));
    assert!(p.texts().contains(&"// greet"));
    assert_eq!(p.clip_depth, 0, "clips balanced");
    // Second frame: no new text measurement.
    let (p2, _) = frame(&mut c, &st, Input::default());
    assert_eq!(p2.measures, 0);
}

#[test]
fn korean_strings_render() {
    i18n::set(Locale::Ko);
    let (v, _) = view(0);
    let mut c = chrome_with(v);
    let (p, _) = frame(&mut c, &state(), Input::default());
    for s in ["검토", "승인", "수정 요청", "버리기"] {
        assert!(p.has_text(s), "{s} missing: {:?}", p.texts());
    }
    i18n::set(Locale::En);
}

#[test]
fn keyboard_navigation() {
    let (v, _) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    frame(&mut c, &st, Input::default());
    assert_eq!(c.review.file, 0);
    frame(&mut c, &st, typed("j"));
    assert_eq!(c.review.file, 1);
    frame(&mut c, &st, typed("jj"));
    assert_eq!(c.review.file, 3);
    frame(&mut c, &st, typed("j"));
    assert_eq!(c.review.file, 3, "stops at the last file");
    frame(&mut c, &st, typed("kkk"));
    assert_eq!(c.review.file, 0);
    frame(&mut c, &st, key(Key::Down));
    assert_eq!(c.review.file, 1);
    frame(&mut c, &st, key(Key::Up));
    // n / p: hunks of main.rs, then on into the next file.
    frame(&mut c, &st, typed("n"));
    assert_eq!(c.review.current_hunk(), Some(1));
    assert_eq!(c.review.file, 0);
    frame(&mut c, &st, typed("p"));
    assert_eq!(c.review.current_hunk(), Some(0));
    frame(&mut c, &st, typed("nn"));
    assert_eq!(
        c.review.file, 1,
        "n past the last hunk moves to the next file"
    );
    frame(&mut c, &st, typed("p"));
    assert_eq!(c.review.file, 0);
    assert_eq!(
        c.review.current_hunk(),
        Some(1),
        "p lands on the previous file's last hunk"
    );
    // Split view pairs the deletion with the addition.
    frame(&mut c, &st, typed("s"));
    assert!(c.review.split);
    let rows = c.review.rows().to_vec();
    assert!(
        rows.contains(&Row::Pair(Some((0, 1)), Some((0, 2)))),
        "{rows:?}"
    );
    assert!(rows.contains(&Row::Pair(None, Some((0, 3)))));
    // ] switches worktree (loads its diff).
    frame(&mut c, &st, typed("]"));
    assert_eq!(c.review.current().unwrap().name, "fix-b");
    // Esc closes.
    let (_, out) = frame(&mut c, &st, key(Key::Escape));
    assert!(out.iter().any(|i| matches!(
        i,
        Intent::SetOverlay {
            which: crate::model::Overlay::Review,
            open: false
        }
    )));
}

#[test]
fn enter_expands_a_long_file() {
    let mut text = String::from(
        "diff --git a/big.rs b/big.rs\n--- a/big.rs\n+++ b/big.rs\n@@ -0,0 +1,1000 @@\n",
    );
    for i in 0..1000 {
        text.push_str(&format!("+let x{i} = {i};\n"));
    }
    let mut v = ReviewView {
        worktrees: vec![wt("a", 0)],
        diff: Some(diff::parse(&text, Limits::default())),
        diff_for: Some("a".into()),
        ..Default::default()
    };
    let rows = v.rows().to_vec();
    assert_eq!(rows.len(), 1 + COLLAPSED_LINES + 1);
    assert_eq!(*rows.last().unwrap(), Row::More(1000 - COLLAPSED_LINES));
    let mut c = chrome_with(v);
    let st = state();
    frame(&mut c, &st, key(Key::Enter));
    let rows = c.review.rows().to_vec();
    assert_eq!(rows.len(), 1001);
    assert!(!rows.iter().any(|r| matches!(r, Row::More(_))));
    // The overlay still draws only the visible rows.
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(p.texts().len() < 600, "{}", p.texts().len());
}

#[test]
fn approve_needs_confirmation() {
    i18n::set(Locale::En);
    let (v, calls) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    frame(&mut c, &st, Input::default());
    // `a` opens the dialog; nothing runs.
    frame(&mut c, &st, typed("a"));
    assert_eq!(c.review.mode, Mode::Confirm(Confirm::Approve));
    assert!(finishes(&calls).is_empty());
    // Keys behind the dialog do nothing (j does not move, a second `a` does not confirm).
    frame(&mut c, &st, typed("ja"));
    assert_eq!(c.review.file, 0);
    assert!(finishes(&calls).is_empty());
    // Esc cancels.
    frame(&mut c, &st, key(Key::Escape));
    assert_eq!(c.review.mode, Mode::Browse);
    assert!(finishes(&calls).is_empty());
    // `n` in the dialog cancels too.
    frame(&mut c, &st, typed("a"));
    frame(&mut c, &st, typed("n"));
    assert_eq!(c.review.mode, Mode::Browse);
    assert!(finishes(&calls).is_empty());
    // Enter in the dialog merges.
    frame(&mut c, &st, typed("a"));
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(p.has_text("Merge lb/fix-a into main?"), "{:?}", p.texts());
    frame(&mut c, &st, key(Key::Enter));
    assert_eq!(
        finishes(&calls),
        [["--json", "agent", "finish", "fix-a", "--merge"]]
    );
    c.review.poll();
    assert!(
        c.review
            .message
            .as_ref()
            .is_some_and(|(m, e)| !e && m.contains("fix-a"))
    );
    // Done: the list is reloaded.
    let all = calls.lock().unwrap().clone();
    assert!(
        all[all.len() - 2..]
            .iter()
            .any(|a| a == &["--json", "review", "--all"])
    );
}

#[test]
fn approve_button_click_only_opens_the_dialog() {
    i18n::set(Locale::En);
    let (v, calls) = view(3);
    let mut c = chrome_with(v);
    let st = state();
    let (p, _) = frame(&mut c, &st, Input::default());
    let (x, y) = p.text_pos("Approve").unwrap();
    let click = |x: f32, y: f32| Input {
        mouse: (x + 4.0, y + 4.0),
        clicked: true,
        down: true,
        ..Default::default()
    };
    frame(&mut c, &st, click(x, y));
    assert_eq!(c.review.mode, Mode::Confirm(Confirm::Approve));
    assert!(finishes(&calls).is_empty());
    // A dirty worktree: the dialog says so and the merge commits first.
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(
        p.has_text("3 uncommitted files are committed first."),
        "{:?}",
        p.texts()
    );
    // Clicking the dialog's own Approve button confirms.
    let (x, y) = p
        .ops
        .iter()
        .rev()
        .find_map(|o| match o {
            crate::chrome::testing::Op::Text(x, y, t, ..) if t == "Approve" => Some((*x, *y)),
            _ => None,
        })
        .unwrap();
    frame(&mut c, &st, click(x, y));
    assert_eq!(
        finishes(&calls),
        [["--json", "agent", "finish", "fix-a", "--merge", "--commit"]]
    );
}

#[test]
fn discard_needs_confirmation_and_forces_only_then() {
    i18n::set(Locale::En);
    let (v, calls) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    frame(&mut c, &st, typed("d"));
    assert_eq!(c.review.mode, Mode::Confirm(Confirm::Discard));
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(p.has_text("Discard fix-a-label?"), "{:?}", p.texts());
    assert!(finishes(&calls).is_empty());
    frame(&mut c, &st, typed("y"));
    assert_eq!(
        finishes(&calls),
        [["--json", "agent", "finish", "fix-a", "--discard", "--force"]]
    );
}

#[test]
fn request_changes_sends_to_the_agent_pane_after_confirmation() {
    let (v, calls) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    frame(&mut c, &st, typed("r"));
    assert_eq!(c.review.mode, Mode::Compose);
    // Typing goes to the field, not to the shortcuts (no `a`pprove, no `d`iscard).
    let (_, out) = frame(&mut c, &st, typed("add a test\x1b[31m"));
    assert!(out.iter().all(|i| !matches!(i, Intent::Call { .. })));
    assert_eq!(c.review.mode, Mode::Compose);
    // Enter: confirm first.
    let (_, out) = frame(&mut c, &st, key(Key::Enter));
    assert!(out.iter().all(|i| !matches!(i, Intent::Call { .. })));
    let Mode::Confirm(Confirm::Send { pane, text, .. }) = c.review.mode.clone() else {
        panic!("{:?}", c.review.mode);
    };
    assert_eq!(pane, "p1");
    assert!(
        !text.contains('\x1b'),
        "control characters are dropped: {text:?}"
    );
    // Enter again sends.
    let (_, out) = frame(&mut c, &st, key(Key::Enter));
    let sent: Vec<_> = out
        .iter()
        .filter_map(|i| match i {
            Intent::Call {
                server,
                method,
                params,
            } => Some((server.clone(), method.clone(), params.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "local");
    assert_eq!(sent[0].1, "pane.input");
    assert_eq!(sent[0].2["target"], "p1");
    assert_eq!(sent[0].2["data"], format!("{text}\r"));
    assert!(finishes(&calls).is_empty(), "never merges");
}

#[test]
fn clean_message_is_one_safe_line() {
    assert_eq!(clean_message(" a\nb\x1b[2J\x07c "), "a b [2J c");
    assert_eq!(clean_message(&"x".repeat(10_000)).len(), 4000);
}

#[test]
fn request_changes_without_an_agent_pane_reports_it() {
    let (v, _) = view(0);
    let mut c = chrome_with(v);
    let mut st = state();
    st.servers.get_mut("local").unwrap().panes.remove("p1");
    frame(&mut c, &st, typed("r"));
    frame(&mut c, &st, typed("fix it"));
    let (_, out) = frame(&mut c, &st, key(Key::Enter));
    assert_eq!(c.review.mode, Mode::Browse);
    assert!(c.review.message.as_ref().is_some_and(|(_, e)| *e));
    assert!(out.iter().all(|i| !matches!(i, Intent::Call { .. })));
}

#[test]
fn accessibility_actions_follow_the_same_rule() {
    let (mut v, calls) = view(0);
    let st = state();
    // Confirm with no dialog open: nothing.
    assert!(v.a11y_act(Act::Confirm, &st).is_empty());
    assert!(finishes(&calls).is_empty());
    v.a11y_act(Act::Approve, &st);
    assert!(finishes(&calls).is_empty());
    assert_eq!(v.mode, Mode::Confirm(Confirm::Approve));
    v.a11y_act(Act::Cancel, &st);
    assert!(finishes(&calls).is_empty());
    v.a11y_act(Act::Discard, &st);
    v.a11y_act(Act::Confirm, &st);
    assert_eq!(finishes(&calls).len(), 1);
    // The platform's Focus action on a button never presses it.
    let req = |action| accesskit::ActionRequest {
        action,
        target_tree: accesskit::TreeId::ROOT,
        target_node: accesskit::NodeId(1),
        data: None,
    };
    let e = crate::a11y::effect(
        &crate::a11y::Target::Review(Act::Approve),
        &req(accesskit::Action::Focus),
        &st,
    );
    assert!(e.intents.is_empty());
    let e = crate::a11y::effect(
        &crate::a11y::Target::Review(Act::Approve),
        &req(accesskit::Action::Click),
        &st,
    );
    assert!(matches!(&e.intents[..], [Intent::Action { name, .. }] if name == "review.ax"));
    let e = crate::a11y::effect(
        &crate::a11y::Target::Review(Act::File(2)),
        &req(accesskit::Action::Focus),
        &st,
    );
    assert_eq!(e.intents.len(), 1, "selecting a file may follow focus");
    for a in [
        Act::File(3),
        Act::Hunk(1),
        Act::Approve,
        Act::Request,
        Act::Discard,
        Act::Confirm,
        Act::Cancel,
    ] {
        assert_eq!(a11y::act_from(&a.args()), Some(a));
    }
}

#[test]
fn accessibility_nodes() {
    i18n::set(Locale::En);
    let (mut v, _) = view(0);
    let _ = v.rows();
    let snap = v.a11y_snap();
    assert_eq!(snap.title, "Review fix-a-label: lb/fix-a into main");
    assert_eq!(snap.files.len(), 4);
    assert_eq!(snap.files[0].1, "modified, 3 added, 2 removed");
    assert_eq!(snap.files[2].1, "added, Binary file");
    assert_eq!(snap.hunks.len(), 2);
    assert_eq!(
        snap.hunks[0],
        "Change 1 of 2 at line 1: 2 added, 1 removed fn main() {"
    );
    let mut nodes = Vec::new();
    let mut targets = std::collections::HashMap::new();
    let (dialog, focus) = a11y::nodes(&snap, 2.0, &mut nodes, &mut targets);
    assert_eq!(dialog.role(), accesskit::Role::Dialog);
    let by_role = |r| nodes.iter().filter(|(_, n)| n.role() == r).count();
    assert_eq!(by_role(accesskit::Role::ListBoxOption), 4);
    assert_eq!(by_role(accesskit::Role::ListItem), 2);
    assert_eq!(by_role(accesskit::Role::Button), 3);
    assert_eq!(
        targets.get(&focus),
        Some(&crate::a11y::Target::Review(Act::File(0)))
    );
    // With the confirmation open, focus is on its confirm button.
    v.ask(Confirm::Approve);
    let snap = v.a11y_snap();
    let mut nodes = Vec::new();
    let (_, focus) = a11y::nodes(&snap, 2.0, &mut nodes, &mut targets);
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.role() == accesskit::Role::AlertDialog
                && n.label() == Some("Merge lb/fix-a into main?"))
    );
    assert_eq!(
        targets.get(&focus),
        Some(&crate::a11y::Target::Review(Act::Confirm))
    );
    // Korean labels.
    i18n::set(Locale::Ko);
    v.cancel();
    let snap = v.a11y_snap();
    assert_eq!(snap.files[0].1, "수정됨, 3줄 추가, 2줄 삭제");
    i18n::set(Locale::En);
}

#[test]
fn whole_tree_with_review_on_top() {
    i18n::set(Locale::En);
    let (mut v, _) = view(0);
    let _ = v.rows();
    let st = state();
    let snap = crate::a11y::Snapshot {
        state: &st,
        scale: 2.0,
        window: (2400.0, 1600.0),
        tab_rects: Vec::new(),
        panes: Vec::new(),
        finder: None,
        review: Some(v.a11y_snap()),
        runbook: None,
        ssh: None,
    };
    let mut b = crate::a11y::Builder::default();
    let u = b.update(&snap, std::time::Instant::now());
    let tree = accesskit_consumer::Tree::new(u, true);
    let st = tree.state();
    let focus = st.focus().expect("focus");
    assert_eq!(focus.role(), accesskit::Role::ListBoxOption);
    assert_eq!(focus.label().as_deref(), Some("src/main.rs"));
}

#[test]
fn errors_from_lb_are_shown() {
    let runner: Runner = Arc::new(|_args: &[String]| {
        Err("{\"error\":\"worktree root goes through a symlink\"}".to_string())
    });
    let mut v = ReviewView {
        inline: true,
        ..Default::default()
    };
    v.set_runner(runner, Arc::new(|| {}));
    v.open(None);
    v.poll();
    assert_eq!(
        v.list_error.as_deref(),
        Some("worktree root goes through a symlink")
    );
    let mut c = chrome_with(v);
    let (p, _) = frame(&mut c, &state(), Input::default());
    assert!(p.has_text("symlink"), "{:?}", p.texts());
}

#[test]
fn stale_diff_answers_are_dropped() {
    let (mut v, _) = view(0);
    let g = v.generation;
    v.tx.send(Done::Diff {
        generation: g - 1,
        name: "old".into(),
        result: Ok(Diff::default()),
    })
    .unwrap();
    v.poll();
    assert_eq!(
        v.files().len(),
        4,
        "the older answer did not replace the diff"
    );
}

#[test]
fn truncated_diff_shows_a_notice() {
    i18n::set(Locale::En);
    let json = serde_json::json!({
        "diff": "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n# lb review: diff truncated at 10 bytes (99 bytes in all)\n",
        "truncated": true, "bytes": 99
    });
    let v = ReviewView {
        worktrees: vec![wt("a", 0)],
        diff: Some(parse_diff(&json.to_string()).unwrap()),
        ..Default::default()
    };
    let mut c = chrome_with(v);
    let (p, _) = frame(&mut c, &state(), Input::default());
    assert!(
        p.has_text("Diff truncated: diff truncated at 10 bytes (99 bytes in all)"),
        "{:?}",
        p.texts()
    );
}

/// Offscreen PNGs with the real fonts (no window): `LB_PNG_DIR=/tmp/x cargo test -p lb_gui
/// review::tests::png` writes review-*.png for a visual check.
#[test]
fn png_render() {
    let Some(dir) = std::env::var_os("LB_PNG_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir);
    for (name, loc, split, confirm) in [
        ("review-unified-en", Locale::En, false, false),
        ("review-split-en", Locale::En, true, false),
        ("review-confirm-ko", Locale::Ko, false, true),
    ] {
        i18n::set(loc);
        let (mut v, _) = view(1);
        v.split = split;
        if confirm {
            v.ask(Confirm::Approve);
        }
        let mut c = chrome_with(v);
        let st = state();
        let p = crate::chrome::png::render_with(&mut c, 1200.0, 760.0, &st, &Input::default());
        p.save(&dir.join(format!("{name}.png"))).unwrap();
    }
    i18n::set(Locale::En);
}

// ------------------------------------------------------------------ real git output

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn parses_real_git_diff_from_a_worktree() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("keep.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(
        repo.join("move me.txt"),
        "same content\nfor rename\n".repeat(5),
    )
    .unwrap();
    std::fs::write(repo.join("crlf.txt"), "a\r\nb\r\n").unwrap();
    std::fs::write(repo.join("gone.txt"), "bye\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let wt = tmp.path().join("wt");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "lb/x", wt.to_str().unwrap()],
    );
    // Changes in the worktree: edit, rename, CRLF edit, delete, binary, Korean name, big file.
    std::fs::write(wt.join("keep.txt"), "one\nTWO\nthree\n").unwrap();
    git(&wt, &["mv", "move me.txt", "moved.txt"]);
    std::fs::write(wt.join("crlf.txt"), "a\r\nB\r\n").unwrap();
    std::fs::remove_file(wt.join("gone.txt")).unwrap();
    std::fs::write(wt.join("blob.bin"), [0u8, 1, 2, 0, 255, 0]).unwrap();
    std::fs::create_dir(wt.join("문서")).unwrap();
    std::fs::write(wt.join("문서/메모.md"), "안녕\n").unwrap();
    let big: String = (0..30_000).map(|i| format!("line {i}\n")).collect();
    std::fs::write(wt.join("big.txt"), big).unwrap();
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    let base = git(&wt, &["merge-base", "main", "lb/x"]);
    let text = git(
        &wt,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            base.trim(),
        ],
    );
    let lim = Limits {
        per_file: 2_000,
        total: 10_000,
        line_chars: 500,
    };
    let d = diff::parse(&text, lim);
    let by = |p: &str| {
        d.files.iter().find(|f| f.path() == p).unwrap_or_else(|| {
            panic!(
                "{p} missing: {:?}",
                d.files.iter().map(|f| f.path()).collect::<Vec<_>>()
            )
        })
    };
    assert_eq!(by("keep.txt").status, Status::Modified);
    assert_eq!((by("keep.txt").adds, by("keep.txt").dels), (1, 1));
    let mv = by("moved.txt");
    assert_eq!(mv.status, Status::Renamed);
    assert_eq!(mv.old_path.as_deref(), Some("move me.txt"));
    let crlf = by("crlf.txt");
    assert!(crlf.crlf);
    let added = crlf.hunks[0]
        .lines
        .iter()
        .find(|l| l.kind == diff::LineKind::Add)
        .unwrap();
    assert_eq!(added.text, "B");
    assert_eq!(by("gone.txt").status, Status::Deleted);
    assert!(by("blob.bin").binary);
    // git quotes the Korean path (core.quotePath default); the parser decodes it.
    assert_eq!(by("문서/메모.md").status, Status::Added);
    let big = by("big.txt");
    assert_eq!(big.adds, 30_000);
    assert_eq!(big.line_count(), 2_000);
    assert!(d.is_truncated());
    assert!(d.files.iter().all(|f| !f.unsafe_path));
}

#[test]
fn agents_row_and_palette_open_review() {
    i18n::set(Locale::En);
    let mut st = fixture();
    st.sidebar_open = true;
    let mut c = Chrome::default();
    let (p, _) = frame(&mut c, &st, Input::default());
    let (x, y) = p.text_pos("Review").expect("review chip on the agents row");
    let (_, out) = frame(
        &mut c,
        &st,
        Input {
            mouse: (x + 2.0, y + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        },
    );
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Action { name, .. } if name == "review.open")),
        "{out:?}"
    );
    assert!(
        crate::chrome::finder::BUILTINS
            .iter()
            .any(|(n, _)| *n == "review.open")
    );
    assert_eq!(i18n::action("review.open"), Some("Review agent worktrees"));
    assert!(lb_config::is_builtin("review.open"));
}
