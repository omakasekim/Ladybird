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
    let other = |p: &Recorder| {
        let name = "docs/old.md → docs/new.md";
        p.texts().iter().filter(|t| **t == name).count()
    };
    let (p, _) = frame(&mut c, &st, Input::default());
    assert_eq!((c.review.file, other(&p)), (0, 1), "in the list");
    // The frame that gets the key shows what it did: the name stands above the diff as well.
    let (p, _) = frame(&mut c, &st, typed("j"));
    assert_eq!((c.review.file, other(&p)), (1, 2));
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
    let said = p.texts().join(" ");
    let commit = "3 uncommitted files are committed first.";
    assert!(said.contains(commit), "{said}");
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
    // What is thrown away does not come back: Enter alone goes back.
    frame(&mut c, &st, key(Key::Enter));
    assert_eq!(c.review.mode, Mode::Browse);
    frame(&mut c, &st, typed("d"));
    // The key that opened the question is no answer to it, and neither is a click elsewhere.
    frame(&mut c, &st, Input::default());
    let aside = Input {
        mouse: (20.0, 60.0),
        clicked: true,
        ..Default::default()
    };
    frame(&mut c, &st, aside);
    assert_eq!(c.review.mode, Mode::Browse);
    assert!(finishes(&calls).is_empty());
    // Tab goes to the other button; `y` says yes wherever the keyboard is.
    let discard = ["--json", "agent", "finish", "fix-a", "--discard", "--force"];
    frame(&mut c, &st, typed("d"));
    frame(&mut c, &st, key(Key::Tab));
    frame(&mut c, &st, key(Key::Enter));
    assert_eq!(finishes(&calls), [discard]);
    c.review.poll();
    frame(&mut c, &st, typed("d"));
    frame(&mut c, &st, typed("y"));
    assert_eq!(finishes(&calls), [discard, discard]);
}

/// More worktrees than fit: the chosen one is there, and how many are not.
#[test]
fn the_chosen_worktree_is_always_in_the_row() {
    let (mut v, _) = view(0);
    v.worktrees = (0..14).map(|i| wt(&format!("importer-{i}"), 0)).collect();
    let mut c = chrome_with(v);
    let st = state();
    for at in [0, 5, 13] {
        c.review.wt = at;
        let (p, _) = frame(&mut c, &st, Input::default());
        let strip = |t: &&str| t.starts_with("importer-") && t.ends_with("-label");
        let chosen = format!("importer-{at}-label");
        // Its name stands in the header as well.
        let texts = p.texts();
        assert_eq!(texts.iter().filter(|t| **t == chosen).count(), 2, "{at}");
        let shown = texts.into_iter().filter(strip).count() - 1;
        assert!((2..14).contains(&shown), "{shown}");
        assert!(p.has_text(&format!("+{}", 14 - shown)), "{:?}", p.texts());
    }
    // A name wider than the window is cut.
    c.review.worktrees[0].label = Some("name ".repeat(100));
    c.review.wt = 0;
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(p.has_text("+13"), "{:?}", p.texts());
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
    );
    assert!(e.intents.is_empty());
    let e = crate::a11y::effect(
        &crate::a11y::Target::Review(Act::Approve),
        &req(accesskit::Action::Click),
    );
    assert!(matches!(&e.intents[..], [Intent::Action { name, .. }] if name == "review.ax"));
    let e = crate::a11y::effect(
        &crate::a11y::Target::Review(Act::File(2)),
        &req(accesskit::Action::Focus),
    );
    assert_eq!(e.intents.len(), 1, "selecting a file may follow focus");
    for a in [
        Act::File(3),
        Act::Hunk(1),
        Act::Approve,
        Act::Request,
        Act::Discard,
        Act::Split,
        Act::Context,
        Act::Expand,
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
    // The two changes, and the nine code lines on screen.
    assert_eq!(by_role(accesskit::Role::ListItem), 2 + 9);
    // Approve, request changes, discard; view, more context.
    assert_eq!(by_role(accesskit::Role::Button), 3 + 2);
    let labels: Vec<_> = nodes.iter().filter_map(|(_, n)| n.label()).collect();
    for want in [
        "Line 1: fn main() {",
        "Removed, line 2:     println!(\"hi\");",
        "Added, line 3:     let n = 42;",
        "Split",
        "More context",
    ] {
        assert!(labels.contains(&want), "{want}: {labels:?}");
    }
    let mut ids: Vec<_> = nodes.iter().map(|(id, _)| *id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), nodes.len(), "every node has its own id");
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
        settings: None,
        ui: Default::default(),
    };
    let mut b = crate::a11y::Builder::default();
    let u = b.update(&snap, std::time::Instant::now());
    let tree = accesskit_consumer::Tree::new(u, true);
    let st = tree.state();
    let focus = st.focus().expect("focus");
    assert_eq!(focus.role(), accesskit::Role::ListBoxOption);
    assert_eq!(focus.label().as_deref(), Some("src/main.rs"));
}

/// A 60-line file with changes at lines 20 and 40 (context 3), and the same file as `lb review
/// --context N` answers it.
fn context_view() -> (ReviewView, Calls) {
    let diff = |ctx: u32| -> String {
        let mut out = String::from("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n");
        let hunk = |out: &mut String, from: u32, to: u32| {
            let n = to - from + 1;
            out.push_str(&format!("@@ -{from},{n} +{from},{n} @@\n"));
            for i in from..=to {
                if i == 20 || i == 40 {
                    out.push_str(&format!("-old {i}\n+new {i}\n"));
                } else {
                    out.push_str(&format!(" line {i}\n"));
                }
            }
        };
        if ctx < 10 {
            hunk(&mut out, 20 - ctx, 20 + ctx);
            hunk(&mut out, 40 - ctx, 40 + ctx);
        } else {
            hunk(
                &mut out,
                20u32.saturating_sub(ctx).max(1),
                (40 + ctx).min(60),
            );
        }
        out
    };
    let calls: Calls = Arc::default();
    let c2 = calls.clone();
    let runner: Runner = Arc::new(move |args: &[String]| {
        c2.lock().unwrap().push(args.to_vec());
        if args[2] == "--all" {
            return Ok(serde_json::json!({ "worktrees": [wt("fix-a", 0)] }).to_string());
        }
        let at = args.iter().position(|a| a == "--context");
        let ctx = at.map_or(3, |i| args[i + 1].parse().unwrap());
        Ok(serde_json::json!({ "diff": diff(ctx) }).to_string())
    });
    let mut v = ReviewView {
        inline: true,
        ..Default::default()
    };
    v.set_runner(runner, Arc::new(|| {}));
    v.open(None);
    v.poll();
    v.poll();
    (v, calls)
}

#[test]
fn more_context_keeps_the_reader_in_place() {
    i18n::set(Locale::En);
    let (v, calls) = context_view();
    let mut c = chrome_with(v);
    let st = state();
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(p.has_text("16 hidden lines"), "{:?}", p.texts());
    // The second change, at the top of the view.
    frame(&mut c, &st, typed("n"));
    assert_eq!(c.review.current_hunk(), Some(1));
    let y = |p: &Recorder| p.text_pos("40").map(|(_, y)| y);
    let (p, _) = frame(&mut c, &st, Input::default());
    let before = y(&p).expect("line 40 is on screen");
    // More context: the hunks join, line 40 stays put.
    frame(&mut c, &st, typed("x"));
    let last = calls.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        last,
        [
            "--json",
            "review",
            "fix-a",
            "--context",
            "20",
            "--file=a.rs"
        ]
    );
    let (p, _) = frame(&mut c, &st, Input::default());
    assert_eq!(c.review.files()[0].hunks.len(), 1);
    assert_eq!(y(&p), Some(before));
    assert!(p.texts().contains(&"55"), "{:?}", p.texts());
    // `X`: the whole file, then back to the least.
    frame(&mut c, &st, typed("X"));
    frame(&mut c, &st, Input::default());
    assert_eq!(c.review.files()[0].line_count(), 62);
    frame(&mut c, &st, typed("X"));
    let (p, _) = frame(&mut c, &st, Input::default());
    assert_eq!(c.review.files()[0].hunks.len(), 2);
    assert_eq!(y(&p), Some(before));
    // The same view in the other layout keeps the place too.
    frame(&mut c, &st, typed("s"));
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(c.review.split && y(&p).is_some());
    // An added file is all there already: nothing to fetch.
    let n = calls.lock().unwrap().len();
    c.review.diff = Some(diff::parse(
        "diff --git a/n b/n\nnew file mode 100644\n--- /dev/null\n+++ b/n\n@@ -0,0 +1 @@\n+x\n",
        Limits::default(),
    ));
    c.review.more_context(false);
    assert_eq!(calls.lock().unwrap().len(), n);
}

#[test]
fn clicking_a_hunk_header_shows_more_context() {
    i18n::set(Locale::En);
    let (v, calls) = context_view();
    let mut c = chrome_with(v);
    let st = state();
    let (p, _) = frame(&mut c, &st, Input::default());
    let (x, y) = p.text_pos("16 hidden lines").unwrap();
    let click = Input {
        mouse: (x + 2.0, y + 2.0),
        clicked: true,
        ..Default::default()
    };
    frame(&mut c, &st, click);
    let last = calls.lock().unwrap().last().cloned().unwrap();
    assert!(last.contains(&"--context".to_string()), "{last:?}");
}

#[test]
fn context_that_was_cut_short_is_refused() {
    i18n::set(Locale::En);
    let (mut v, _) = context_view();
    let before = v.files()[0].clone();
    let mut d = Diff {
        files: vec![before.clone()],
        ..Default::default()
    };
    d.files[0].hunks.pop();
    d.truncated = Some("cut".into());
    v.context_arrived(0, 1, Ok(d));
    assert_eq!(v.files()[0], before, "no change disappears");
    assert!(v.message.as_ref().is_some_and(|(_, e)| *e));
    v.context_arrived(0, 1, Ok(Diff::default()));
    assert_eq!(v.files()[0], before);
}

#[test]
fn reload_fetches_the_diff_again_and_keeps_the_file() {
    let (v, calls) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    frame(&mut c, &st, typed("jjj"));
    assert_eq!(c.review.files()[3].path(), "한글.txt");
    frame(&mut c, &st, typed("R"));
    frame(&mut c, &st, Input::default());
    let diffs = |c: &Calls| c.lock().unwrap().iter().filter(|a| a[2] == "fix-a").count();
    assert_eq!(diffs(&calls), 2, "the diff itself is fetched again");
    assert_eq!(c.review.file, 3);
}

#[test]
fn layout_follows_the_width_until_chosen() {
    i18n::set(Locale::En);
    let (v, _) = view(0);
    let mut c = chrome_with(v);
    let st = state();
    let at = |c: &mut Chrome, w: f32, input: Input| {
        let l = c.layout(Rect::new(0.0, 0.0, w, 800.0), &st);
        let mut p = Recorder::default();
        c.draw(&mut p, &input, &st, &l);
        (c.review.split, p)
    };
    assert!(!at(&mut c, 1200.0, Input::default()).0);
    assert!(at(&mut c, 1700.0, Input::default()).0, "wide: side by side");
    assert!(!at(&mut c, 1200.0, Input::default()).0);
    // Chosen: the width no longer decides.
    at(&mut c, 1700.0, typed("s"));
    assert!(at(&mut c, 1700.0, typed("s")).0 != c.review.split || c.review.layout.is_some());
    c.review.layout = Some(true);
    assert!(at(&mut c, 900.0, Input::default()).0);
    // A narrow window hides the file list; `f` brings it back.
    c.review.layout = None;
    let (_, p) = at(&mut c, 560.0, Input::default());
    assert!(!p.has_text("logo.png"), "{:?}", p.texts());
    assert!(p.has_text("1/4"));
    at(&mut c, 560.0, typed("f"));
    let (_, p) = at(&mut c, 560.0, Input::default());
    assert!(p.has_text("logo.png"), "{:?}", p.texts());
}

#[test]
fn long_lines_scroll_sideways_to_their_end() {
    let long = format!("let s = \"{}END\";", "0123456789".repeat(40));
    let text =
        format!("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-short\n+{long}\n");
    let v = ReviewView {
        worktrees: vec![wt("a", 0)],
        diff: Some(diff::parse(&text, Limits::default())),
        diff_for: Some("a".into()),
        ..Default::default()
    };
    let mut c = chrome_with(v);
    let st = state();
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(
        p.texts().contains(&"›"),
        "the line goes on: {:?}",
        p.texts()
    );
    assert!(!p.texts().contains(&"‹"));
    assert!(!p.has_text("END"));
    frame(&mut c, &st, key(Key::Right));
    assert_eq!(c.review.hscroll, 8);
    frame(&mut c, &st, typed(&"l".repeat(100)));
    let (p, _) = frame(&mut c, &st, Input::default());
    assert!(p.has_text("END\""), "{:?}", p.texts());
    assert!(p.texts().contains(&"‹") && !p.texts().contains(&"›"));
    let max = c.review.hscroll;
    frame(&mut c, &st, typed("l"));
    assert_eq!(
        c.review.hscroll, max,
        "stops at the end of the longest line"
    );
    // A sideways swipe moves by columns.
    let swipe = Input {
        mouse: (900.0, 400.0),
        scroll_x: 70.0,
        ..Default::default()
    };
    frame(&mut c, &st, swipe);
    assert!(c.review.hscroll < max);
    frame(&mut c, &st, key(Key::Home));
    assert_eq!(c.review.hscroll, 0);
}

/// A character that is only partly in view is one the reader does not see: its row says so, and no
/// row that fits does.
#[test]
fn a_line_is_marked_as_soon_as_its_last_character_is_cut() {
    use crate::chrome::testing::{Op, char_w};
    const SHORTEST: usize = 80;
    let lines: String = (SHORTEST..160)
        .map(|n| format!("+{}!\n", "x".repeat(n - 1)))
        .collect();
    let text =
        format!("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -0,0 +1,80 @@\n{lines}");
    let v = ReviewView {
        worktrees: vec![wt("a", 0)],
        diff: Some(diff::parse(&text, Limits::default())),
        diff_for: Some("a".into()),
        ..Default::default()
    };
    let mut c = chrome_with(v);
    let st = state();
    let cell = char_w(super::code::DIFF_FONT);
    let (mut fits, mut cut, mut by_a_part) = (0, 0, 0);
    // The window grows by less than a column at a time.
    for w in (0..14).map(|i| 1200.0 + i as f32 * 0.5) {
        let l = c.layout(Rect::new(0.0, 0.0, w, 1700.0), &st);
        let mut p = Recorder::default();
        c.draw(&mut p, &Input::default(), &st, &l);
        let mut rows = 0;
        // The code of a row is drawn in a clip of its own, inside that of the whole diff.
        for part in p.ops.split(|o| matches!(o, Op::PopClip)) {
            let clip = |o: &Op| matches!(o, Op::PushClip(_));
            let Some(i) = part.iter().rposition(clip) else {
                continue;
            };
            let row = &part[i..];
            let Op::PushClip(code) = &row[0] else {
                continue;
            };
            let Some(x) = row.iter().find_map(|o| match o {
                Op::Text(x, _, s, ..) if s.starts_with("xx") => Some(*x),
                _ => None,
            }) else {
                continue;
            };
            let over = x + (SHORTEST + rows) as f32 * cell - (code.x + code.w);
            let marked = row
                .iter()
                .any(|o| matches!(o, Op::Text(_, _, s, ..) if s == "›"));
            assert_eq!(marked, over > 0.5, "{over} px too long in a window of {w}");
            match over {
                o if o <= 0.5 => fits += 1,
                o if o < cell => by_a_part += 1,
                _ => cut += 1,
            }
            rows += 1;
        }
        assert!(rows > 60, "{rows} rows in view");
    }
    assert!(
        fits > 50 && cut > 50 && by_a_part > 5,
        "{fits} {cut} {by_a_part}"
    );
}

#[test]
fn slow_wheel_events_add_up() {
    let mut text = String::from("diff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -0,0 +1,300 @@\n");
    for i in 0..300 {
        text.push_str(&format!("+row {i}\n"));
    }
    let v = ReviewView {
        worktrees: vec![wt("a", 0)],
        diff: Some(diff::parse(&text, Limits::default())),
        diff_for: Some("a".into()),
        ..Default::default()
    };
    let mut c = chrome_with(v);
    let st = state();
    let wheel = |px: f32| Input {
        mouse: (900.0, 400.0),
        scroll: px,
        ..Default::default()
    };
    frame(&mut c, &st, Input::default());
    for _ in 0..20 {
        frame(&mut c, &st, wheel(-5.0));
    }
    // 100 px down: five rows of 18 px and a bit.
    assert_eq!(c.review.scroll, 5);
    assert!(
        (c.review.scroll_px - 10.0).abs() < 0.01,
        "{}",
        c.review.scroll_px
    );
    frame(&mut c, &st, wheel(500.0));
    assert_eq!((c.review.scroll, c.review.scroll_px), (0, 0.0));
    frame(&mut c, &st, wheel(-1e6));
    let len = c.review.rows().len();
    assert_eq!(c.review.scroll, len - c.review.page);
    assert_eq!(c.review.scroll_px, 0.0);
}

/// The biggest diff the parser keeps: opening it, jumping to its end and going side by side
/// each stay well inside a noticeable pause, even unoptimized and on a busy machine.
#[test]
fn a_huge_diff_stays_responsive() {
    let mut text = String::new();
    for f in 0..20 {
        text.push_str(&format!(
            "diff --git a/f{f}.rs b/f{f}.rs\n--- a/f{f}.rs\n+++ b/f{f}.rs\n@@ -1,9000 +1,9000 @@\n"
        ));
        for i in 0..1000 {
            for k in 0..8 {
                text.push_str(&format!(
                    " fn context_{i}_{k}(x: u32) -> u32 {{ x + {k} }}\n"
                ));
            }
            text.push_str(&format!("-    let value_{i} = compute({i}, \"old\");\n"));
            text.push_str(&format!(
                "+    let value_{i} = compute({i}, \"new\"); // why\n"
            ));
        }
    }
    let v = ReviewView {
        worktrees: vec![wt("a", 0)],
        diff: Some(diff::parse(&text, Limits::default())),
        diff_for: Some("a".into()),
        ..Default::default()
    };
    assert_eq!(v.files().len(), 20);
    assert_eq!(v.files()[0].line_count(), 10_000);
    let mut c = chrome_with(v);
    let st = state();
    let timed = |c: &mut Chrome, what: &str, input: Input| {
        let t = std::time::Instant::now();
        let (p, _) = frame(c, &st, input);
        let ms = t.elapsed().as_millis();
        eprintln!("review {what}: {ms} ms");
        assert!(ms < 3_000, "{what} took {ms} ms");
        p
    };
    timed(&mut c, "open", Input::default());
    timed(&mut c, "expand", key(Key::Enter));
    timed(&mut c, "end", typed("G"));
    timed(&mut c, "end, drawn", Input::default());
    timed(&mut c, "split", typed("s"));
    let p = timed(&mut c, "split, drawn", Input::default());
    assert!(p.texts().len() < 2_000, "{}", p.texts().len());
    frame(&mut c, &st, typed("j"));
    timed(&mut c, "next file", Input::default());
    // Only what came into view was coloured in the new file.
    assert!(c.review.cache.lexed_lines() < 200);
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
    v.tx.send((
        v.epoch,
        Done::Diff {
            generation: g - 1,
            name: "old".into(),
            result: Ok(Diff::default()),
        },
    ))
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
        diff: Some(source::parse_diff(json).unwrap()),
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
        v.layout = Some(split);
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

// ------------------------------------------------------------------ a fleet on another server

fn devbox() -> source::Remote {
    source::Remote {
        server: "devbox".into(),
        name: "devbox".into(),
        fleet: "f2".into(),
    }
}

fn compared() -> serde_json::Value {
    let a = |id: &str, state: &str, pane: Option<&str>| {
        serde_json::json!({
            "id": id, "state": state, "pane": pane, "cleaned": false,
            "worktree": { "name": id, "branch": format!("lb/f2-{id}"), "path": format!("/w/{id}") },
            "work": { "commits": 2, "files": 4, "insertions": 4, "deletions": 2, "uncommitted": 1 },
        })
    };
    let mut gone = a("claude-3", "done", None);
    gone["cleaned"] = true.into();
    let mut none = a("codex-2", "stopped", None);
    none["worktree"] = serde_json::Value::Null;
    serde_json::json!({ "fleet": {
        "id": "f2", "repo": "/repo", "into": "main", "compared_with": "main",
        "attempts": [
            a("claude-1", "done", Some("p9")), a("claude-2", "failed", None), gone,
            a("codex-1", "queued", None), none,
        ],
    } })
}

fn sent(v: &mut ReviewView) -> source::Request {
    let mut l = v.take_requests();
    assert_eq!(l.len(), 1, "{l:?}");
    let r = l.remove(0);
    assert_eq!(r.server, "devbox");
    r
}

fn answered(v: &mut ReviewView, r: &source::Request, a: serde_json::Value) {
    v.answer(r.id, Ok(a));
    v.poll();
}

/// The review of `claude-2` of a fleet on devbox, with nothing under way.
fn remote_view() -> ReviewView {
    let mut v = ReviewView {
        inline: true,
        ..Default::default()
    };
    let forbidden: Runner = Arc::new(|a: &[String]| panic!("lb {a:?} runs on this machine"));
    v.set_runner(forbidden, Arc::new(|| {}));
    v.open_from(Some(devbox()), Some("claude-2".into()));
    let r = sent(&mut v);
    assert_eq!(
        (r.method, &r.params),
        ("fleet.compare", &serde_json::json!({ "fleet": "f2" }))
    );
    answered(&mut v, &r, compared());
    let r = sent(&mut v);
    assert_eq!(r.method, "fleet.diff");
    assert_eq!(r.params["attempt"], "claude-2");
    answered(
        &mut v,
        &r,
        serde_json::json!({ "diff": DIFF, "bytes": DIFF.len() }),
    );
    v
}

#[test]
fn a_remote_fleet_is_read_through_its_server() {
    i18n::set(Locale::En);
    let mut v = remote_view();
    let names: Vec<_> = v.worktrees.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(
        names,
        ["claude-1", "claude-2"],
        "only what can be looked at"
    );
    assert_eq!(v.current().unwrap().name, "claude-2");
    assert_eq!(v.files()[1].display(), "docs/old.md → docs/new.md");
    // More context is one file, asked for by both of its names when it has two.
    v.more_context(true);
    let r = sent(&mut v);
    assert_eq!(r.method, "fleet.diff");
    assert_eq!(r.params["files"], serde_json::json!(["src/main.rs"]));
    assert_eq!(r.params["context"], CONTEXT[3]);
    assert!(r.params["max_bytes"].as_u64().unwrap() <= source::REMOTE_BYTES);
    answered(&mut v, &r, serde_json::json!({ "diff": DIFF, "bytes": 1 }));
    assert!(v.message.is_none(), "{:?}", v.message);

    let mut c = chrome_with(v);
    let (p, _) = frame(&mut c, &state(), Input::default());
    let all = p.texts();
    let at = |s: &str| all.iter().position(|t| t.starts_with(s));
    assert!(
        at("on devbox").is_some_and(|i| Some(i) < at("lb/f2-claude-2")),
        "{all:?}"
    );
}

#[test]
fn a_remote_merge_is_asked_and_done_there() {
    i18n::set(Locale::En);
    let mut v = remote_view();
    v.ask(Confirm::Approve);
    assert!(v.take_requests().is_empty(), "nothing before the answer");
    let (title, body) = v.confirm_text(&Confirm::Approve);
    assert_eq!(title, "Merge lb/f2-claude-2 into main?");
    assert!(body.ends_with("This happens on devbox."), "{body}");
    v.confirm(&mut Vec::new());
    assert_eq!(v.mode, Mode::Busy);
    let r = sent(&mut v);
    assert_eq!(r.method, "fleet.pick");
    let want =
        serde_json::json!({ "fleet": "f2", "attempt": "claude-2", "merge": true, "commit": "" });
    assert_eq!(r.params, want);
    // A conflict is an answer like any other, and nothing was merged.
    let c = serde_json::json!({
        "merged": false, "into": "main", "conflicts": [{ "path": "a\u{1b}[2J", "kind": "contents" }],
    });
    answered(&mut v, &r, c);
    let (m, bad) = v.message.clone().unwrap();
    assert!(
        bad && m.contains("main is unchanged") && !m.contains('\u{1b}'),
        "{m}"
    );
    assert_eq!(v.mode, Mode::Browse);

    v.ask(Confirm::Approve);
    v.confirm(&mut Vec::new());
    let r = sent(&mut v);
    answered(
        &mut v,
        &r,
        serde_json::json!({ "merged": true, "into": "main" }),
    );
    assert_eq!(v.message, Some(("Merged claude-2".into(), false)));
    assert_eq!(sent(&mut v).method, "fleet.compare", "looked up again");
}

#[test]
fn a_remote_discard_and_a_lost_connection() {
    i18n::set(Locale::En);
    let mut v = remote_view();
    v.ask(Confirm::Discard);
    v.confirm(&mut Vec::new());
    let r = sent(&mut v);
    assert_eq!(r.method, "fleet.clean");
    let want = serde_json::json!({ "fleet": "f2", "attempts": ["claude-2"], "force": true });
    assert_eq!(r.params, want);
    v.answer(r.id, Err("Not connected\u{1b}[2J".into()));
    v.poll();
    let (m, bad) = v.message.clone().unwrap();
    assert!(bad && !m.contains('\u{1b}'), "{m:?}");
    assert_eq!(v.mode, Mode::Browse, "not stuck");
    // The same answer twice, or one to nothing, does nothing.
    v.answer(r.id, Ok(serde_json::json!({})));
    v.answer(999, Ok(serde_json::json!({})));
    assert!(!v.poll());
}

/// Two machines can have the same paths and pane numbers.
#[test]
fn a_message_only_goes_to_the_server_the_work_is_on() {
    let v = remote_view();
    let mut st = state();
    // p1 on this machine has a worktree with exactly this path.
    let mut here = st.servers["local"].panes["p1"].clone();
    let w = here.lineage.as_mut().unwrap().worktree.as_mut().unwrap();
    w.path = "/w/claude-2".into();
    let sv = st.servers.get_mut("local").unwrap();
    sv.panes.insert("p1".into(), here.clone());
    assert_eq!(v.agent_pane(&st), None);

    // And the reverse: another server says that its pane has a worktree of this machine.
    let (mut v, _) = view(0);
    v.worktrees[0].pane = None;
    let w = here.lineage.as_mut().unwrap().worktree.as_mut().unwrap();
    w.path = v.worktrees[0].path.clone();
    let other = st.servers.values_mut().find(|s| s.id != "local").unwrap();
    other.panes.insert("p1".into(), here);
    assert_eq!(v.agent_pane(&st), None);
}

#[test]
fn answers_of_the_source_before_are_dropped() {
    let (mut v, _) = view(0);
    // An answer of `lb` that comes in after the switch.
    v.tx.send((v.epoch, Done::List(Ok(vec![wt("late", 0)]))))
        .unwrap();
    v.open_from(Some(devbox()), Some("claude-1".into()));
    assert!(
        v.worktrees.is_empty() && v.diff.is_none(),
        "nothing of the old source stays"
    );
    let late = sent(&mut v);
    v.poll();
    assert!(v.worktrees.is_empty() && v.listing);
    // Back to this machine: the server's answer comes too late.
    v.open(Some("fix-b".into()));
    v.answer(late.id, Ok(compared()));
    v.poll();
    v.poll();
    assert_eq!(v.current().unwrap().name, "fix-b");
    assert!(v.take_requests().is_empty());
}

/// Everything a server says is data: names are cleaned, ids that are none are left out, and
/// nothing makes the view panic.
#[test]
fn a_hostile_server_changes_nothing_here() {
    i18n::set(Locale::En);
    let w = serde_json::json!({ "branch": "lb/x\u{1b}[2J\u{202e}", "path": "/w\n" });
    let bad = serde_json::json!({ "fleet": {
        "repo": 7, "compared_with": "ma\u{7}in", "attempts": [
            { "id": "a; rm -rf ~", "worktree": w }, { "id": "", "worktree": w },
            { "id": "x".repeat(65), "worktree": w }, { "id": "--force\n", "worktree": w }, null, 3,
            { "id": "claude-1", "state": 5, "worktree": w, "work": {
                "commits": u64::MAX, "files": -1, "insertions": "many", "error": "no\u{1b}c" } },
        ],
    } });
    let l = source::attempts(&bad);
    assert_eq!(l.len(), 1);
    assert_eq!(
        (l[0].name.as_str(), l[0].into.as_str()),
        ("claude-1", "ma\u{fffd}in")
    );
    assert_eq!(l[0].branch, "lb/x\u{fffd}[2J\u{fffd}");
    assert_eq!(l[0].error.as_deref(), Some("no\u{fffd}c"));
    let many: Vec<_> = (0..500)
        .map(|i| serde_json::json!({ "id": format!("a-{i}"), "worktree": {} }))
        .collect();
    let l = source::attempts(&serde_json::json!({ "fleet": { "attempts": many } }));
    assert!(l.len() <= 64);

    let mut v = ReviewView {
        inline: true,
        ..Default::default()
    };
    v.open_from(Some(devbox()), None);
    let r = sent(&mut v);
    answered(&mut v, &r, bad);
    let r = sent(&mut v);
    let diff = "diff --git a/../../etc/passwd b/../../etc/passwd\n--- a/../../etc/passwd\n\
                +++ b/../../etc/passwd\n@@ -4294967295,4294967295 +4294967295,4294967295 @@\n\
                \x20a\n-b\n-b\n+c\x1b]52;c;eA==\x07\n+c\n d\n\
                @@ -1,2 +4294967290,9 @@ f\n x\n-y\n@@ nonsense\n";
    answered(
        &mut v,
        &r,
        serde_json::json!({ "diff": diff, "truncated": true, "bytes": u64::MAX }),
    );
    assert!(v.files()[0].unsafe_path);
    v.more_context(true);
    assert!(
        v.take_requests().is_empty(),
        "never asks for a path that leaves the worktree"
    );
    let mut c = chrome_with(v);
    for split in [false, true] {
        c.review.layout = Some(split);
        let (p, _) = frame(&mut c, &state(), Input::default());
        let hidden = |t: &&str| t.chars().any(|c| c.is_control() || c == '\u{202e}');
        assert!(!p.texts().iter().any(hidden), "{:?}", p.texts());
    }
    // Answers that are no diff at all are errors.
    for a in [
        serde_json::json!(null),
        serde_json::json!({ "diff": 5 }),
        serde_json::json!([]),
    ] {
        c.review.reload();
        let r = sent(&mut c.review);
        answered(&mut c.review, &r, compared());
        let r = sent(&mut c.review);
        answered(&mut c.review, &r, a);
        assert!(c.review.diff_error.is_some());
    }
}

/// Answers of a real `ladybirdd` over a real repository (written by `lb-cli/tests/fleets.rs` with
/// `LB_WRITE_FIXTURES=file`).
#[test]
fn what_a_real_server_answers_is_understood() {
    i18n::set(Locale::En);
    let real: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/fleet.json")).unwrap();
    let mut v = ReviewView {
        inline: true,
        ..Default::default()
    };
    v.open_from(Some(devbox()), Some("claude-1".into()));
    let r = sent(&mut v);
    answered(&mut v, &r, real["compare"].clone());
    let r = sent(&mut v);
    assert_eq!(r.params["attempt"], "claude-1");
    answered(&mut v, &r, real["diff"].clone());
    let names: Vec<String> = v.files().iter().map(|f| f.display()).collect();
    assert_eq!(names, ["a.txt", "old.txt → new.txt", "새 파일"]);
    let w = v.current().unwrap();
    assert_eq!((w.into.as_str(), w.dirty), ("main", 2));

    // The panel reads the same answer.
    let mut fl = crate::chrome::fleet::Fleets::default();
    fl.listed(
        "devbox",
        &serde_json::json!({ "fleets": [real["compare"]["fleet"]] }),
        1,
    );
    fl.compared("devbox", &real["compare"], 1);
    let (_, a) = fl.of_pane("devbox", "p2").unwrap();
    let files: Vec<_> = a
        .files()
        .iter()
        .map(|f| (f.path.as_str(), f.from.as_deref()))
        .collect();
    assert_eq!(
        files,
        [
            ("a.txt", None),
            ("new.txt", Some("old.txt")),
            ("새 파일", None)
        ]
    );
    assert!(fl.of_pane("local", "p2").is_none());
}
