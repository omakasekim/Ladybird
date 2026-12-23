//! Headless checks of the accessibility tree: built from app state (the chrome test fixture
//! plus real `lb_term` terminals), then loaded into `accesskit_consumer`, the same tree model
//! the platform adapters serve to VoiceOver / UIA / AT-SPI. No window, no screen reader.

use super::tree::{self, LIST, LIVE, OVERLAY, QUERY, ROOT, TABS, id_of, pane_text};
use super::*;
use crate::chrome::testing::fixture;
use crate::i18n::{self, Locale};
use crate::model::Focus;
use crate::ui::Rect;
use accesskit::{Action, ActionRequest, NodeId, Role, Toggled, TreeId};
use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler as ChangeHandler};
use lb_proto::model::StatusState;
use std::time::{Duration, Instant};

struct Quiet;
impl ChangeHandler for Quiet {
    fn node_added(&mut self, _: &NodeRef) {}
    fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

fn local_id(n: &NodeRef) -> NodeId {
    n.locate().0
}

/// Depth-first search from the root.
fn find<'a>(tree: &'a Tree, pred: &dyn Fn(&NodeRef) -> bool) -> Option<NodeRef<'a>> {
    fn walk<'a>(n: NodeRef<'a>, pred: &dyn Fn(&NodeRef) -> bool) -> Option<NodeRef<'a>> {
        if pred(&n) {
            return Some(n);
        }
        n.children().find_map(|c| walk(c, pred))
    }
    walk(tree.state().root(), pred)
}

fn by_id(tree: &Tree, id: NodeId) -> NodeRef<'_> {
    find(tree, &|n| local_id(n) == id).unwrap_or_else(|| panic!("no node {id:?}"))
}

fn pane(server: &str, id: &str, lines: &[&str], cursor: Option<(usize, usize)>) -> PaneSnap {
    PaneSnap {
        server: server.into(),
        id: id.into(),
        rect: Rect::new(0.0, 72.0, 1000.0, 600.0),
        lines: Some(lines.iter().map(|s| s.to_string()).collect()),
        cursor,
        cell: (16.0, 32.0),
        pad: (20.0, 16.0),
        blocks: Vec::new(),
    }
}

fn snap(st: &crate::model::AppState, panes: Vec<PaneSnap>) -> Snapshot<'_> {
    Snapshot {
        state: st,
        scale: 2.0,
        window: (2000.0, 1400.0),
        tab_rects: vec![Some(Rect::new(80.0, 4.0, 120.0, 28.0)), None, None],
        panes,
        finder: None,
        review: None,
        runbook: None,
        ssh: None,
        settings: None,
        ui: Default::default(),
    }
}

fn two_panes() -> Vec<PaneSnap> {
    vec![
        pane(
            "local",
            "p1",
            &["$ claude", "Do you want to apply this edit?", "❯ 1. Yes"],
            Some((2, 8)),
        ),
        pane("local", "p2", &["codex working"], None),
    ]
}

#[test]
fn tree_shape_roles_and_names() {
    let st = fixture();
    let mut b = Builder::default();
    b.request_full();
    let up = b.update(&snap(&st, two_panes()), Instant::now());
    assert!(up.tree.is_some(), "the first update carries tree info");
    let tree = Tree::new(up, true);

    let root = tree.state().root();
    assert_eq!(root.role(), Role::Window);
    assert_eq!(root.label().as_deref(), Some("Ladybird"));

    let tabs = by_id(&tree, TABS);
    assert_eq!(tabs.role(), Role::TabList);
    let names: Vec<String> = tabs.children().filter_map(|t| t.label()).collect();
    assert_eq!(names, ["agents", "server", "tests"]);
    let agents = tabs.children().next().unwrap();
    assert_eq!(agents.role(), Role::Tab);
    assert_eq!(agents.is_selected(), Some(true));
    // p1 waits on the user, so the tab reports it.
    assert_eq!(agents.description().as_deref(), Some("waiting for you"));
    assert!(agents.data().supports_action(Action::Click));
    let b0 = agents.data().bounds().unwrap();
    assert_eq!(
        (b0.x0, b0.y0, b0.x1, b0.y1),
        (160.0, 8.0, 400.0, 64.0),
        "logical x scale"
    );
    let tests_tab = tabs.children().nth(2).unwrap();
    assert_eq!(tests_tab.is_selected(), Some(false));
    assert_eq!(tests_tab.description().as_deref(), Some("failed"));

    let term = find(&tree, &|n| n.role() == Role::Terminal).unwrap();
    assert_eq!(term.label().as_deref(), Some("claude, waiting for you"));
    assert!(term.supports_text_ranges());
    assert_eq!(
        term.document_range().text(),
        "$ claude\nDo you want to apply this edit?\n❯ 1. Yes"
    );
    // The focused pane has keyboard focus; the cursor is a degenerate selection.
    assert_eq!(tree.state().focus().map(|n| n.id()), Some(term.id()));
    let caret = term.text_selection_focus().unwrap();
    assert_eq!(caret.to_line_index(), 2);
    let line_start = "$ claude\nDo you want to apply this edit?\n"
        .chars()
        .count();
    assert_eq!(caret.to_global_usv_index(), line_start + 8);

    let live = by_id(&tree, LIVE);
    assert_eq!(live.role(), Role::Status);
    assert_eq!(live.data().live(), Some(accesskit::Live::Polite));
}

#[test]
fn cursor_maps_cells_to_characters() {
    let st = fixture();
    let mut b = Builder::default();
    b.request_full();
    // "한글" takes 4 cells; the cursor at cell 5 sits after "한글 ".
    let panes = vec![
        pane("local", "p1", &["한글 ab"], Some((0, 5))),
        // Trailing blanks are trimmed by lb_term; the caret after "$ " must survive.
        pane("local", "p2", &["$"], Some((0, 2))),
    ];
    let tree = Tree::new(b.update(&snap(&st, panes), Instant::now()), true);
    let terms: Vec<NodeRef> = by_id(&tree, tree::PANES).children().collect();
    let c1 = terms[0].text_selection_focus().unwrap();
    assert_eq!(c1.to_global_usv_index(), 3, "after '한글 '");
    assert_eq!(terms[1].document_range().text(), "$ ");
    assert_eq!(
        terms[1]
            .text_selection_focus()
            .unwrap()
            .to_global_usv_index(),
        2
    );
    // Character geometry follows the cells: Hangul glyphs are two cells wide.
    let run = terms[0].children().next().unwrap();
    assert_eq!(run.role(), Role::TextRun);
    assert_eq!(
        run.data().character_widths().unwrap()[..3],
        [32.0, 32.0, 16.0]
    );
    assert_eq!(
        run.data().character_positions().unwrap()[..3],
        [0.0, 32.0, 64.0]
    );
}

#[test]
fn updates_are_incremental() {
    let st = fixture();
    let mut b = Builder::default();
    b.request_full();
    let t0 = Instant::now();
    let first = b.update(&snap(&st, two_panes()), t0);
    let all = first.nodes.len();
    let mut tree = Tree::new(first, true);

    // Nothing changed: an empty update.
    let same = b.update(&snap(&st, two_panes()), t0 + Duration::from_millis(200));
    assert!(same.nodes.is_empty(), "{:?}", same.nodes);
    assert!(same.tree.is_none());
    tree.update_and_process_changes(same, &mut Quiet);

    // One row changed (a keystroke echo): only that TextRun is sent.
    let mut panes = two_panes();
    panes[1].lines = Some(vec!["codex working.".into()]);
    let up = b.update(&snap(&st, panes), t0 + Duration::from_millis(400));
    assert_eq!(up.nodes.len(), 1, "{:?}", up.nodes);
    assert_eq!(up.nodes[0].1.role(), Role::TextRun);
    tree.update_and_process_changes(up, &mut Quiet);
    let p2 = by_id(&tree, id_of(&["pane", "local", "p2"]));
    assert_eq!(p2.document_range().text(), "codex working.");

    // A snapshot that skips text (throttled) keeps the last rows instead of blanking them.
    let mut panes = two_panes();
    panes[1].lines = None;
    let up = b.update(&snap(&st, panes), t0 + Duration::from_millis(450));
    assert!(up.nodes.is_empty(), "{:?}", up.nodes);
    assert!(all > 10, "full tree had {all} nodes");
}

#[test]
fn text_is_throttled_while_active() {
    let st = fixture();
    let mut b = Builder::default();
    let t0 = Instant::now();
    assert!(b.want_text(t0));
    let _ = b.update(&snap(&st, two_panes()), t0);
    assert!(!b.want_text(t0 + Duration::from_millis(20)));
    assert!(b.want_text(t0 + tree::TEXT_INTERVAL));
    // An initial-tree request always reads fresh text.
    b.request_full();
    assert!(b.want_text(t0 + Duration::from_millis(20)));
}

#[test]
fn tab_and_pane_actions_focus() {
    let st = fixture();
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, two_panes()), Instant::now()), true);
    let server_tab = by_id(&tree, TABS).children().nth(1).unwrap();
    let id = local_id(&server_tab);
    let req = |action, target_node| ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node,
        data: None,
    };
    let t = b.target(id).expect("tab has a target");
    let e = effect(t, &req(Action::Click, id));
    let want = Focus {
        server: "local".into(),
        session: "s1".into(),
        tab: "t2".into(),
        pane: "p3".into(),
    };
    assert!(
        matches!(e.intents.as_slice(), [Intent::Focus(f)] if *f == want),
        "{:?}",
        e.intents
    );
    // Pane focus via the accessibility Focus action.
    let p2 = id_of(&["pane", "local", "p2"]);
    let e = effect(b.target(p2).unwrap(), &req(Action::Focus, p2));
    assert!(matches!(e.intents.as_slice(), [Intent::Focus(f)] if f.pane == "p2"));
    // Unsupported actions do nothing.
    let e = effect(b.target(id).unwrap(), &req(Action::ScrollDown, id));
    assert!(e.intents.is_empty());
}

#[test]
fn palette_is_a_list_with_a_focused_option() {
    let mut st = fixture();
    st.overlays.palette = true;
    let mut s = snap(&st, two_panes());
    s.finder = Some(FinderSnap {
        kind: FinderKind::Palette,
        title: None,
        placeholder: "Type a command".into(),
        query: "spl".into(),
        items: vec![
            ("Split right".into(), "split.right".into()),
            ("Split down".into(), "split.below".into()),
        ],
        selected: 1,
        panel: Rect::new(200.0, 80.0, 600.0, 200.0),
    });
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let dialog = by_id(&tree, OVERLAY);
    assert_eq!(dialog.role(), Role::Dialog);
    assert_eq!(dialog.label().as_deref(), Some("Command palette"));
    let q = by_id(&tree, QUERY);
    assert_eq!(q.role(), Role::ComboBox);
    assert_eq!(q.value().as_deref(), Some("spl"));
    let list = by_id(&tree, LIST);
    assert_eq!(list.role(), Role::ListBox);
    let opts: Vec<NodeRef> = list.children().collect();
    assert_eq!(opts.len(), 2);
    assert_eq!(opts[1].label().as_deref(), Some("Split down"));
    assert_eq!(opts[1].description().as_deref(), Some("split.below"));
    assert_eq!(opts[1].is_selected(), Some(true));
    assert_eq!(tree.state().focus().map(|n| n.id()), Some(opts[1].id()));
    assert_eq!(q.active_descendant().map(|n| n.id()), Some(opts[1].id()));
    // Pressing an option selects and chooses it.
    let id = local_id(&opts[0]);
    let req = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    };
    let e = effect(b.target(id).unwrap(), &req);
    assert_eq!(e.finder_select, Some(0));
    assert!(e.finder_choose);
}

#[test]
fn settings_controls_and_their_actions() {
    use crate::chrome::settings::{Act, Ask, SettingsView, Stop};
    let mut st = fixture();
    st.overlays.settings = true;
    if let Some(c) = &mut st.config {
        c.settings = serde_json::json!({
            "status_bar": true, "locale": "ko", "overrides": ["status_bar"],
        });
    }
    // A frame places the rows; the tree describes what was drawn.
    let mut v = SettingsView::default();
    let input = crate::ui::Input::default();
    crate::chrome::testing::overlay_frame(&st, &input, |cx| v.draw(cx, true));
    let mut s = snap(&st, vec![]);
    s.settings = Some(v.a11y_view(&st));
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let dialog = by_id(&tree, OVERLAY);
    assert_eq!(dialog.label().as_deref(), Some("Settings"));
    // The search field has the keyboard.
    let focus = tree.state().focus_id().unwrap();
    assert_eq!(
        tree.state().node_by_id(focus).unwrap().role(),
        Role::SearchInput
    );
    let sw = find(&tree, &|n| {
        n.role() == Role::Switch && n.label().as_deref() == Some("Status bar")
    })
    .unwrap();
    assert_eq!(sw.data().toggled(), Some(Toggled::True));
    assert!(sw.data().description().is_some_and(|d| !d.is_empty()));
    let ko = find(&tree, &|n| n.label().as_deref() == Some("한국어")).unwrap();
    assert_eq!(ko.role(), Role::RadioButton);
    assert_eq!(ko.data().toggled(), Some(Toggled::True));
    assert!(
        find(&tree, &|n| n.label().as_deref()
            == Some("Status bar: Reset"))
        .is_some()
    );
    let tabs = find(&tree, &|n| {
        n.role() == Role::TabList && n.label().as_deref() == Some("Settings")
    })
    .unwrap();
    assert_eq!(tabs.children().count(), 8);

    let req = |action, id, data| ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: id,
        data,
    };
    let sid = local_id(&sw);
    let e = effect(b.target(sid).unwrap(), &req(Action::Click, sid, None));
    let off = Act::Set("status_bar", serde_json::json!(false));
    assert_eq!(e.settings, [Ask::Act(off)]);

    // Numbers: step, set, focus.
    v.show("font.size");
    crate::chrome::testing::overlay_frame(&st, &input, |cx| v.draw(cx, false));
    let mut s = snap(&st, vec![]);
    s.settings = Some(v.a11y_view(&st));
    b.request_full();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let fs = find(&tree, &|n| {
        n.role() == Role::SpinButton && n.label().as_deref() == Some("Font size")
    })
    .unwrap();
    assert_eq!(fs.data().numeric_value(), Some(13.0));
    let fid = local_id(&fs);
    let does = |action, data| effect(b.target(fid).unwrap(), &req(action, fid, data)).settings;
    assert_eq!(
        does(Action::Increment, None),
        [Ask::Act(Act::Step("font.size", 1.0))]
    );
    assert_eq!(
        does(
            Action::SetValue,
            Some(accesskit::ActionData::NumericValue(16.0))
        ),
        [Ask::Text("font.size", "16".into())]
    );
    assert_eq!(
        does(Action::Focus, None),
        [Ask::Act(Act::Focus(Stop::Opt("font.size")))]
    );
}

fn set_status(st: &mut crate::model::AppState, pane: &str, s: StatusState) {
    st.servers
        .get_mut("local")
        .unwrap()
        .panes
        .get_mut(pane)
        .unwrap()
        .status
        .state = s;
}

fn live_text(b: &mut Builder, st: &crate::model::AppState, at: Instant) -> String {
    b.announcer
        .step(st, at)
        .trim_end_matches('\u{200B}')
        .to_owned()
}

#[test]
fn status_changes_are_announced_and_throttled() {
    let mut st = fixture();
    let mut b = Builder::default();
    let t0 = Instant::now();
    // The first build only learns the current statuses.
    assert_eq!(live_text(&mut b, &st, t0), "");
    set_status(&mut st, "p2", StatusState::Waiting);
    assert_eq!(live_text(&mut b, &st, t0), "codex is waiting for you");
    // Within the gap, new changes wait and are merged.
    set_status(&mut st, "p3", StatusState::Failed);
    set_status(&mut st, "p5", StatusState::Waiting);
    let t1 = t0 + Duration::from_millis(300);
    assert_eq!(live_text(&mut b, &st, t1), "codex is waiting for you");
    assert_eq!(b.next_due(t1), Some(t0 + live::GAP));
    let t2 = t0 + live::GAP;
    assert_eq!(live_text(&mut b, &st, t2), "2 panes need you");
    assert_eq!(b.next_due(t2), None);
    // Working is not announced; an agent finishing is.
    set_status(&mut st, "p2", StatusState::Working);
    let t3 = t2 + live::GAP;
    assert_eq!(live_text(&mut b, &st, t3), "2 panes need you");
    set_status(&mut st, "p2", StatusState::Done);
    assert_eq!(live_text(&mut b, &st, t3), "codex is done");
}

#[test]
fn repeated_message_still_changes_the_live_region() {
    let mut st = fixture();
    let mut b = Builder::default();
    let t0 = Instant::now();
    let _ = b.announcer.step(&st, t0);
    set_status(&mut st, "p2", StatusState::Waiting);
    let a = b.announcer.step(&st, t0);
    set_status(&mut st, "p2", StatusState::Working);
    let _ = b.announcer.step(&st, t0 + live::GAP);
    set_status(&mut st, "p2", StatusState::Waiting);
    let c = b.announcer.step(&st, t0 + live::GAP * 2);
    assert_ne!(a, c, "same words, different value, so it is spoken again");
    assert_eq!(
        a.trim_end_matches('\u{200B}'),
        c.trim_end_matches('\u{200B}')
    );
}

#[test]
fn korean_names_and_announcements() {
    let prev = i18n::current();
    i18n::set(Locale::Ko);
    let mut st = fixture();
    let mut b = Builder::default();
    let t0 = Instant::now();
    let tree = Tree::new(b.update(&snap(&st, two_panes()), t0), true);
    assert_eq!(by_id(&tree, TABS).label().as_deref(), Some("탭"));
    let agents = by_id(&tree, TABS).children().next().unwrap();
    assert_eq!(agents.description().as_deref(), Some("입력 기다리는 중"));
    set_status(&mut st, "p4", StatusState::Waiting);
    assert_eq!(
        live_text(&mut b, &st, t0),
        "cargo test에서 입력을 기다리고 있습니다"
    );
    i18n::set(prev);
}

#[test]
fn real_terminal_text_and_cursor() {
    let mut term = lb_term::Terminal::new(20, 6, 100);
    let _ = term.feed("$ echo 한글\r\n한글\r\n$ ".as_bytes());
    let (lines, cursor) = pane_text(&term);
    assert_eq!(
        lines,
        ["$ echo 한글", "한글", "$"],
        "blank rows below are dropped"
    );
    assert_eq!(cursor, Some((2, 2)));
    let st = fixture();
    let mut p = pane("local", "p1", &[], cursor);
    p.lines = Some(lines);
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, vec![p]), Instant::now()), true);
    let term = find(&tree, &|n| n.role() == Role::Terminal).unwrap();
    assert_eq!(term.document_range().text(), "$ echo 한글\n한글\n$ ");
    let caret = term.text_selection_focus().unwrap();
    assert_eq!(caret.to_line_index(), 2);
    assert!(caret.is_document_end());
}

#[test]
fn root_focus_without_panes() {
    let st = fixture();
    let mut b = Builder::default();
    let up = b.update(&snap(&st, vec![]), Instant::now());
    assert_eq!(up.focus, ROOT);
    let _ = Tree::new(up, true);
}

#[test]
fn active_update_cost() {
    // Four 120x50 panes full of text: a full build, then a one-row change (keystroke echo).
    let st = fixture();
    let row: String = "cargo test --workspace 한글 "
        .repeat(5)
        .chars()
        .take(120)
        .collect();
    let mk = |n: usize| {
        let lines: Vec<String> = (0..50).map(|i| format!("{i:3} {row}")).collect();
        let mut p = pane("local", &format!("p{n}"), &[], Some((49, 4)));
        p.lines = Some(lines);
        p
    };
    let panes = || (1..=4).map(mk).collect::<Vec<_>>();
    let mut b = Builder::default();
    let t0 = Instant::now();
    let full = b.update(&snap(&st, panes()), t0);
    let full_t = t0.elapsed();
    let n_full = full.nodes.len();
    let mut ps = panes();
    if let Some(l) = ps[0].lines.as_mut() {
        l[49].push('x');
    }
    let t1 = Instant::now();
    let inc = b.update(&snap(&st, ps), t1);
    let inc_t = t1.elapsed();
    eprintln!(
        "a11y full {n_full} nodes in {full_t:?}; one-row change {} nodes in {inc_t:?}",
        inc.nodes.len()
    );
    assert_eq!(inc.nodes.len(), 1, "only the changed row");
    // Debug build; generous bound, release is ~10x faster.
    assert!(inc_t < Duration::from_millis(50), "{inc_t:?}");
}

#[test]
fn history_finder_is_a_list_with_a_focused_item() {
    let mut st = fixture();
    st.overlays.history = true;
    let mut s = snap(&st, two_panes());
    s.finder = Some(FinderSnap {
        kind: FinderKind::History,
        title: None,
        placeholder: i18n::t(i18n::K::HistoryPlaceholder).into(),
        query: "cargo".into(),
        items: vec![
            ("cargo test".into(), "~/code · exit 0".into()),
            ("cargo build".into(), "~/code".into()),
        ],
        selected: 0,
        panel: Rect::new(200.0, 80.0, 600.0, 200.0),
    });
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    assert_eq!(
        by_id(&tree, OVERLAY).label().as_deref(),
        Some("Command history")
    );
    let opts: Vec<NodeRef> = by_id(&tree, LIST).children().collect();
    assert_eq!(opts.len(), 2);
    assert_eq!(opts[0].label().as_deref(), Some("cargo test"));
    assert_eq!(tree.state().focus().map(|n| n.id()), Some(opts[0].id()));
    assert_eq!(
        by_id(&tree, QUERY).active_descendant().map(|n| n.id()),
        Some(opts[0].id())
    );
}

#[test]
fn history_view_comes_from_the_real_finder() {
    // Draw the real history finder, then read it back the way the app's tree does.
    let mut st = fixture();
    st.overlays.history = true;
    let mut c = crate::chrome::Chrome::default();
    let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
    let mut p = crate::chrome::testing::Recorder::default();
    let _ = c.draw(&mut p, &crate::ui::Input::default(), &st, &l);
    let v = c.finder.a11y_view(&st).expect("history finder exposed");
    assert_eq!(v.kind, FinderKind::History);
    assert_eq!(v.placeholder, i18n::t(i18n::K::HistoryPlaceholder));
    st.overlays.history = false;
    assert!(c.finder.a11y_view(&st).is_none(), "closed: not exposed");
}

#[test]
fn paste_and_activity_overlays() {
    let mut st = fixture();
    st.paste_confirm = Some(crate::model::PasteConfirm {
        bytes: 6 << 20,
        preview: "x".into(),
    });
    let mut b = Builder::default();
    let mut s = snap(&st, vec![]);
    s.ui.dialog_yes = true;
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let d = by_id(&tree, OVERLAY);
    assert_eq!(d.role(), Role::AlertDialog);
    assert_eq!(d.label().as_deref(), Some("Paste 6.0 MB?"));
    let focus = tree.state().focus().unwrap();
    assert_eq!(focus.label().as_deref(), Some("Paste"));
    let id = focus.locate().0;
    let req = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    };
    let e = effect(b.target(id).unwrap(), &req);
    assert!(matches!(e.intents.as_slice(), [Intent::PasteConfirm(true)]));

    st.paste_confirm = None;
    st.overlays.activity = true;
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, vec![]), Instant::now()), true);
    let rows: Vec<NodeRef> = by_id(&tree, OVERLAY).children().collect();
    assert_eq!(rows[0].label().as_deref(), Some("claude is waiting"));
    let id = rows[0].locate().0;
    let req = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    };
    let e = effect(b.target(id).unwrap(), &req);
    assert!(matches!(e.intents.as_slice(),
        [Intent::Focus(f), Intent::SetOverlay { open: false, .. }] if f.pane == "p1"));
}

#[test]
fn keyboard_mode_changes_are_announced_at_once() {
    // [keyboard] copy mode / quick select call `Announcer::say` (app/keyboard.rs).
    let mut st = fixture();
    let mut b = Builder::default();
    let t0 = Instant::now();
    let mut tree = Tree::new(b.update(&snap(&st, two_panes()), t0), true);
    set_status(&mut st, "p2", StatusState::Waiting);
    tree.update_and_process_changes(b.update(&snap(&st, two_panes()), t0), &mut Quiet);
    let live = by_id(&tree, LIVE).label().unwrap_or_default();
    assert_eq!(
        live.trim_end_matches('\u{200B}'),
        "codex is waiting for you"
    );
    // Said right away, inside the status gap, and it reaches the live region node.
    b.announcer
        .say(i18n::t(i18n::K::AxAnnCopyMode).to_owned(), t0);
    assert_eq!(b.next_due(t0), Some(t0));
    let t1 = t0 + Duration::from_millis(100);
    tree.update_and_process_changes(b.update(&snap(&st, two_panes()), t1), &mut Quiet);
    let live = by_id(&tree, LIVE).label().unwrap_or_default();
    assert!(live.starts_with("Copy mode."), "{live}");
    // The status that piled up meanwhile follows after the gap.
    set_status(&mut st, "p3", StatusState::Failed);
    let t2 = t1 + live::GAP;
    tree.update_and_process_changes(b.update(&snap(&st, two_panes()), t2), &mut Quiet);
    let live = by_id(&tree, LIVE).label().unwrap_or_default();
    assert!(live.contains("failed"), "{live}");
    // Leaving is announced too; Korean.
    let prev = i18n::current();
    i18n::set(Locale::Ko);
    b.announcer
        .say(i18n::t(i18n::K::AxAnnCopyModeOff).to_owned(), t2);
    tree.update_and_process_changes(b.update(&snap(&st, two_panes()), t2), &mut Quiet);
    let live = by_id(&tree, LIVE).label().unwrap_or_default();
    assert_eq!(live.trim_end_matches('\u{200B}'), "복사 모드 끔");
    i18n::set(prev);
    // A message nobody asked for within the TTL is dropped.
    b.announcer.say("stale".into(), t2);
    let late = t2 + live::SAY_TTL + Duration::from_secs(1);
    assert_ne!(live_text(&mut b, &st, late), "stale");
}

/// Command blocks (OSC 133) are groups under "Commands in <pane>": named by the command,
/// described by exit status and run time, and pressing one jumps to it (blocks agent).
#[test]
fn command_blocks_are_groups_with_status_and_a_jump_action() {
    i18n::set(Locale::En);
    let st = fixture();
    let mut t = lb_term::Terminal::new(40, 10, 100);
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a\r\n\x1b]133;D;0\x07");
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07");
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07sleep 9\r\n\x1b]133;C\x07");
    let mut panes = two_panes();
    panes[0].blocks = crate::app::blocks::a11y_blocks(&t, 0);
    // Fixed times so descriptions are stable.
    for (b, d) in panes[0]
        .blocks
        .iter_mut()
        .zip([Some(2_400), Some(100), Some(12_000)])
    {
        b.duration_ms = d;
    }
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, panes), Instant::now()), true);
    let group = find(&tree, &|n| {
        n.role() == Role::Group && n.label().as_deref() == Some("Commands in claude")
    })
    .expect("blocks group");
    let rows: Vec<(String, String)> = group
        .children()
        .map(|c| {
            (
                c.label().unwrap_or_default(),
                c.description().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("ls".to_string(), "exit 0 · 2.4 s".to_string()),
            ("false".to_string(), "exit 1 · 0.1 s".to_string()),
            ("sleep 9".to_string(), "running · 12 s".to_string()),
        ]
    );
    let second = group.children().nth(1).unwrap();
    assert!(second.data().supports_action(Action::Click));
    let id = local_id(&second);
    let req = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    };
    let e = effect(b.target(id).expect("block target"), &req);
    assert!(
        matches!(e.intents.as_slice(),
            [Intent::Focus(f), Intent::Action { name, args }]
                if f.pane == "p1" && name == "block.goto" && args["id"] == 1),
        "{:?}",
        e.intents
    );
    // No blocks, no group (p2 has no shell integration).
    assert!(
        find(&tree, &|n| n.label().as_deref()
            == Some("Commands in codex"))
        .is_none()
    );
    // Korean.
    i18n::set(Locale::Ko);
    let mut b = Builder::default();
    let mut panes = two_panes();
    panes[0].blocks = crate::app::blocks::a11y_blocks(&t, 0);
    panes[0].blocks[1].duration_ms = Some(100);
    let tree = Tree::new(b.update(&snap(&st, panes), Instant::now()), true);
    let group = find(&tree, &|n| n.label().as_deref() == Some("claude의 명령")).expect("ko");
    let d = group.children().nth(1).and_then(|c| c.description());
    assert_eq!(d.as_deref(), Some("종료 코드 1 · 0.1초"));
    i18n::set(Locale::En);
}

#[test]
fn agents_overview_rows_are_labelled_and_focus_on_click() {
    // [attention] every agent pane: name, state, badge, last line, time.
    let mut st = fixture();
    st.now = 1000;
    let sv = st.servers.get_mut("local").unwrap();
    let p1 = sv.panes.get_mut("p1").unwrap();
    p1.attention.need = Some(lb_proto::model::Need::Approval);
    p1.status.since = 1000 - 300;
    st.agent_lines.insert(
        ("local".into(), "p1".into()),
        "Do you want to proceed?".into(),
    );
    st.overlays.agents = true;
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, vec![]), Instant::now()), true);
    let list = by_id(&tree, OVERLAY);
    assert_eq!(list.role(), Role::ListBox);
    assert_eq!(list.label().as_deref(), Some("Agents overview"));
    let rows: Vec<NodeRef> = list.children().collect();
    assert!(rows.len() >= 2, "every agent pane");
    let label = rows[0].label().unwrap_or_default();
    assert!(label.starts_with("claude, "), "{label}");
    assert!(label.contains("needs approval"), "{label}");
    assert!(label.contains("Do you want to proceed?"), "{label}");
    assert!(label.ends_with("5m"), "{label}");
    let id = rows[0].locate().0;
    let req = ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    };
    let e = effect(b.target(id).unwrap(), &req);
    assert!(matches!(e.intents.as_slice(),
        [Intent::Focus(f), Intent::SetOverlay { which: crate::model::Overlay::Agents, open: false }] if f.pane == "p1"));
}

#[test]
fn ssh_prompt_is_a_modal_dialog_with_safe_focus() {
    use crate::chrome::ssh_prompt::{Prompt, PromptKind};
    i18n::set(Locale::En);
    let st = fixture();
    let ask = |kind: PromptKind| Prompt {
        id: 9,
        kind,
        title: "Unknown host key for devbox".into(),
        lines: vec!["SHA256:abc".into()],
    };
    // Unknown key: Cancel has focus, Trust is a second button; both answer without text.
    let mut s = snap(&st, vec![]);
    s.ssh = Some(ask(PromptKind::UnknownKey));
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let dialog = by_id(&tree, OVERLAY);
    assert_eq!(dialog.role(), Role::Dialog);
    assert!(dialog.is_modal());
    assert_eq!(
        dialog.label().as_deref(),
        Some("Unknown host key for devbox")
    );
    assert!(
        dialog
            .description()
            .unwrap_or_default()
            .contains("SHA256:abc")
    );
    let focus = tree.state().focus().expect("focus");
    assert_eq!(focus.label().as_deref(), Some(i18n::t(i18n::K::Cancel)));
    let buttons: Vec<NodeRef> = dialog.children().collect();
    assert_eq!(buttons.len(), 2);
    let click = |id: NodeId| ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    };
    for (n, want) in [(&buttons[0], false), (&buttons[1], true)] {
        let id = n.locate().0;
        let e = effect(b.target(id).unwrap(), &click(id));
        assert!(
            matches!(e.intents.as_slice(), [Intent::SshPrompt { id: 9, accept, text }] if *accept == want && text.as_str().is_empty()),
            "{:?}",
            e.intents
        );
    }
    // Passphrase: a password field (no value) has focus; only "Skip" is a button.
    s.ssh = Some(ask(PromptKind::Passphrase));
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let focus = tree.state().focus().expect("focus");
    assert_eq!(focus.role(), Role::PasswordInput);
    assert!(focus.value().is_none());
    // Changed key: an alert dialog whose only button refuses; the description says what to type.
    s.ssh = Some(ask(PromptKind::ChangedKey {
        confirm: "[devbox]:2222".into(),
    }));
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let dialog = by_id(&tree, OVERLAY);
    assert_eq!(dialog.role(), Role::AlertDialog);
    assert!(
        dialog
            .description()
            .unwrap_or_default()
            .contains("[devbox]:2222")
    );
    let only: Vec<NodeRef> = dialog.children().collect();
    assert_eq!(only.len(), 1);
    let id = only[0].locate().0;
    assert_eq!(b.target(id), Some(&tree::Target::Ssh(9, false)));
}

#[test]
fn the_fleet_panel_is_a_dialog_with_a_list_and_buttons() {
    use crate::chrome::fleet::{Ask, Btn, FleetView};
    let mut st = fixture();
    st.fleets = crate::chrome::testing::fleets();
    st.overlays.fleet = true;
    let mut s = snap(&st, vec![]);
    s.ui.fleet = Some(FleetView::default().a11y_view(&st));
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let dialog = by_id(&tree, OVERLAY);
    assert_eq!(dialog.role(), Role::Dialog);
    assert_eq!(dialog.label().as_deref(), Some("Fleets: f2"));
    let list = find(&tree, &|n| n.role() == Role::ListBox).unwrap();
    assert_eq!(list.label().as_deref(), Some("Attempts"));
    let rows: Vec<NodeRef> = list.children().collect();
    assert_eq!(rows.len(), 4);
    assert!(rows[0].is_focused(), "the selected row has the keyboard");
    let label = rows[1].label().unwrap_or_default();
    assert!(
        label.starts_with("claude-2, done, check failed, "),
        "{label}"
    );
    let act = |id: NodeId, action: Action| {
        let req = ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        };
        effect(b.target(id).unwrap(), &req).fleet
    };
    let row = rows[1].locate().0;
    assert_eq!(act(row, Action::Click), Some(Ask::Select(1)));
    assert_eq!(act(row, Action::Focus), Some(Ask::Select(1)));
    let merge = find(&tree, &|n| n.label().as_deref() == Some("Merge…")).unwrap();
    assert_eq!(merge.role(), Role::Button);
    let merge = merge.locate().0;
    assert_eq!(act(merge, Action::Click), Some(Ask::Press(Btn::Merge)));
    assert_eq!(act(merge, Action::Focus), None, "focus alone does nothing");
}

fn click(id: NodeId) -> ActionRequest {
    ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    }
}

#[test]
fn the_sidebar_is_a_tree_that_goes_places() {
    let mut st = fixture();
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, vec![]), Instant::now()), true);
    assert!(find(&tree, &|n| n.role() == Role::Tree).is_none(), "closed");
    st.sidebar_open = true;
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, vec![]), Instant::now()), true);
    let side = find(&tree, &|n| n.role() == Role::Tree).unwrap();
    let items: Vec<(String, usize)> = side
        .children()
        .map(|n| (n.label().unwrap_or_default(), n.data().level().unwrap_or(0)))
        .collect();
    let has = |s: &str, level: usize| items.iter().any(|(l, v)| l == s && *v == level);
    assert!(has("this Mac", 1) && has("main", 2) && has("server", 3));
    assert!(has("codex", 4), "panes of a split tab: {items:?}");
    assert!(!has("cargo run", 4), "a tab with one pane is one row");
    let here = side
        .children()
        .find(|n| n.data().is_selected() == Some(true));
    assert!(here.is_some(), "where you are is selected");
    let codex = side
        .children()
        .find(|n| n.label().as_deref() == Some("codex"))
        .unwrap();
    let id = local_id(&codex);
    let e = effect(b.target(id).unwrap(), &click(id));
    assert!(matches!(e.intents.as_slice(), [Intent::Focus(f)] if f.pane == "p2"));
}

#[test]
fn a_question_focuses_the_button_the_keyboard_is_on() {
    let mut st = fixture();
    st.confirm = Some(crate::model::Confirm {
        title: "Close cargo run?".into(),
        body: "It is still working.".into(),
        yes: "Close".into(),
        danger: true,
    });
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&snap(&st, vec![]), Instant::now()), true);
    let d = by_id(&tree, OVERLAY);
    assert_eq!(d.role(), Role::AlertDialog);
    assert_eq!(d.label().as_deref(), Some("Close cargo run?"));
    assert!(d.data().is_modal());
    let focus = tree.state().focus().unwrap();
    assert_eq!(focus.label().as_deref(), Some("Cancel"));
    let id = local_id(&focus);
    let e = effect(b.target(id).unwrap(), &click(id));
    assert_eq!(e.intents, [Intent::Confirm(false)]);
}

/// The layout picker as drawn: its list, what opening does, and its buttons.
#[test]
fn layouts_say_what_runs() {
    use crate::chrome::layouts::{Ask, Btn};
    let mut st = fixture();
    st.layouts = crate::chrome::testing::layouts();
    st.overlays.layouts = true;
    let mut c = crate::chrome::Chrome::default();
    let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
    let mut p = crate::chrome::testing::Recorder::default();
    let _ = c.draw(&mut p, &crate::ui::Input::default(), &st, &l);
    let mut s = snap(&st, vec![]);
    s.ui = c.a11y_ui(&st);
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let d = by_id(&tree, OVERLAY);
    assert_eq!(d.role(), Role::Dialog);
    let what = d.data().description().unwrap_or_default().to_owned();
    assert_eq!(what, "Opens a new session and runs 2 commands.");
    let focus = tree.state().focus().unwrap();
    assert_eq!(focus.role(), Role::ListBoxOption);
    assert_eq!(focus.label().as_deref(), Some("api"));
    let go = find(&tree, &|n| {
        n.role() == Role::Button && n.label().as_deref() == Some("Open and run")
    })
    .unwrap();
    let id = local_id(&go);
    let e = effect(b.target(id).unwrap(), &click(id));
    assert_eq!(e.layouts, Some(Ask::Press(Btn::Open)));
}

#[test]
fn an_empty_window_and_an_undo_have_buttons() {
    let mut st = fixture();
    let mut c = crate::chrome::Chrome::default();
    c.toast.undo("Closed server".into(), 8.0);
    let mut s = snap(&st, vec![]);
    s.ui = c.a11y_ui(&st);
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let undo = find(&tree, &|n| n.label().as_deref() == Some("Undo close")).unwrap();
    let id = local_id(&undo);
    let e = effect(b.target(id).unwrap(), &click(id));
    assert!(matches!(e.intents.as_slice(), [Intent::Action { name, .. }] if name == "close.undo"));

    st.focus = None;
    for sv in st.servers.values_mut() {
        sv.sessions.clear();
    }
    let c = crate::chrome::Chrome::default();
    let mut s = snap(&st, vec![]);
    s.ui = c.a11y_ui(&st);
    let mut b = Builder::default();
    let tree = Tree::new(b.update(&s, Instant::now()), true);
    let g = find(&tree, &|n| n.label().as_deref() == Some("No open sessions")).unwrap();
    let names: Vec<_> = g.children().filter_map(|n| n.label()).collect();
    assert_eq!(names[0], "New session");
}
