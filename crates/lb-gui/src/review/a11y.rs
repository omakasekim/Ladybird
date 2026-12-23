//! Accessibility of the review overlay: a dialog with the worktree, a list of changed files
//! (status, path, counts), a list of the selected file's changes (hunks) and the code lines in
//! view, plus the action buttons and, while one is open, the confirmation dialog. Built from a plain snapshot so it
//! is unit-tested without a window (a11y/tests.rs style).

use super::diff::LineKind;
use super::view::status_word;
use super::{Confirm, Mode, ReviewView, Row};
use crate::i18n::{self, K};
use crate::ui::Rect;

/// What the tree builder needs (filled only while assistive tech is active).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReviewSnap {
    pub title: String,
    /// (label, description) per changed file.
    pub files: Vec<(String, String)>,
    pub file: usize,
    /// Labels of the selected file's hunks.
    pub hunks: Vec<String>,
    pub hunk: Option<usize>,
    /// The lines in view: (row, what it says).
    pub lines: Vec<(usize, String)>,
    /// Buttons that change how the selected file is shown.
    pub view: Vec<(Act, String)>,
    /// Status line (loading, errors, last outcome).
    pub status: String,
    /// The confirmation dialog: (title, body).
    pub confirm: Option<(String, String)>,
    /// The request-changes field is open: its text.
    pub compose: Option<String>,
    /// Logical px.
    pub panel: Rect,
}

/// What an accessibility action in the overlay does (routed as `review.select` / buttons).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    File(usize),
    Hunk(usize),
    Approve,
    Request,
    Discard,
    /// Unified or side by side.
    Split,
    /// More unchanged lines around the changes.
    Context,
    /// All lines of a long file.
    Expand,
    Confirm,
    Cancel,
}

impl Act {
    /// The `review.ax` action arguments for this.
    pub fn args(self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Act::File(i) => json!({ "file": i }),
            Act::Hunk(i) => json!({ "hunk": i }),
            Act::Approve => json!({ "do": "approve" }),
            Act::Request => json!({ "do": "request" }),
            Act::Discard => json!({ "do": "discard" }),
            Act::Split => json!({ "do": "split" }),
            Act::Context => json!({ "do": "context" }),
            Act::Expand => json!({ "do": "expand" }),
            Act::Confirm => json!({ "do": "confirm" }),
            Act::Cancel => json!({ "do": "cancel" }),
        }
    }
}

impl ReviewView {
    pub fn a11y_snap(&self) -> ReviewSnap {
        let title = match self.current() {
            Some(w) => i18n::f(K::RvAxTitle, &[w.title(), &w.branch, &w.into]),
            None => i18n::t(K::RvTitle).to_string(),
        };
        let files = self
            .files()
            .iter()
            .map(|f| {
                let desc = if f.binary {
                    format!("{}, {}", status_word(f.status), i18n::t(K::RvBinary))
                } else {
                    i18n::f(
                        K::RvAxFile,
                        &[
                            status_word(f.status),
                            &f.adds.to_string(),
                            &f.dels.to_string(),
                        ],
                    )
                };
                (f.display(), desc)
            })
            .collect();
        let hunks = self
            .diff
            .as_ref()
            .and_then(|d| d.files.get(self.file))
            .map(|f| {
                let n = f.hunks.len();
                f.hunks
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let adds = h
                            .lines
                            .iter()
                            .filter(|l| l.kind == super::diff::LineKind::Add)
                            .count();
                        let dels = h
                            .lines
                            .iter()
                            .filter(|l| l.kind == super::diff::LineKind::Del)
                            .count();
                        i18n::f(
                            K::RvAxHunk,
                            &[
                                &(i + 1).to_string(),
                                &n.to_string(),
                                &h.new_start.to_string(),
                                &adds.to_string(),
                                &dels.to_string(),
                                &h.section,
                            ],
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let hunk = self.cached_hunk();
        let mut view = Vec::new();
        if let Some(f) = self.files().get(self.file) {
            let k = if self.split { K::RvUnified } else { K::RvSplit };
            view.push((Act::Split, i18n::t(k).to_string()));
            if f.has_context() {
                view.push((Act::Context, i18n::t(K::RvContext).to_string()));
            }
            if self.cache.rows.iter().any(|r| matches!(r, Row::More(_))) {
                view.push((Act::Expand, i18n::t(K::RvExpand).to_string()));
            }
        }
        let status = if self.listing || self.diff_loading {
            i18n::t(K::RvLoading).to_string()
        } else if let Some(e) = self.list_error.as_ref().or(self.diff_error.as_ref()) {
            i18n::f(K::RvFailed, &[e])
        } else if let Some((m, _)) = &self.message {
            m.clone()
        } else if self.worktrees.is_empty() {
            i18n::t(K::RvNone).to_string()
        } else {
            String::new()
        };
        let confirm = match &self.mode {
            Mode::Confirm(c) => Some(self.confirm_text(c)),
            _ => None,
        };
        let compose = (self.mode == Mode::Compose).then(|| self.compose.text.clone());
        ReviewSnap {
            title,
            files,
            file: self.file,
            hunks,
            hunk,
            lines: self.lines_in_view(),
            view,
            status,
            confirm,
            compose,
            panel: self.panel,
        }
    }

    /// The code lines on screen, from the rows built last frame.
    fn lines_in_view(&self) -> Vec<(usize, String)> {
        let Some(f) = self.files().get(self.file) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let rows = self.cache.rows.iter().enumerate();
        for (i, row) in rows.skip(self.scroll).take(self.page) {
            let sides = match *row {
                Row::Line(h, l) => [Some((h, l)), None],
                Row::Pair(a, b) if a == b => [a, None],
                Row::Pair(a, b) => [a, b],
                _ => continue,
            };
            for (h, l) in sides.into_iter().flatten() {
                let Some(l) = f.hunks.get(h).and_then(|h| h.lines.get(l)) else {
                    continue;
                };
                let (k, no) = match l.kind {
                    LineKind::Add => (K::RvAxAdd, l.new),
                    LineKind::Del => (K::RvAxDel, l.old),
                    LineKind::Context => (K::RvAxCtx, l.new),
                    LineKind::NoNewline => {
                        out.push((i, l.text.clone()));
                        continue;
                    }
                };
                let no = no.unwrap_or(0).to_string();
                out.push((i, i18n::f(k, &[&no, &l.text])));
            }
        }
        out
    }

    /// Runs an accessibility action (the same paths as keys and clicks: a button only opens
    /// the confirmation; `Confirm` acts only while one is open).
    pub fn a11y_act(&mut self, act: Act, st: &crate::model::AppState) -> Vec<crate::model::Intent> {
        let mut out = Vec::new();
        match act {
            Act::File(i) => self.select_file(i),
            Act::Hunk(i) => {
                if let Some(&r) = self.hunk_rows().get(i) {
                    self.scroll = r;
                }
            }
            Act::Approve => self.ask(Confirm::Approve),
            Act::Discard => self.ask(Confirm::Discard),
            Act::Request => self.compose(),
            Act::Split => self.toggle_split(),
            Act::Context => self.more_context(false),
            Act::Expand => self.toggle_expand(),
            Act::Confirm => match self.mode {
                Mode::Confirm(_) => self.confirm(&mut out),
                Mode::Compose => self.submit_compose(st),
                _ => {}
            },
            Act::Cancel => self.cancel(),
        }
        out
    }
}

/// Parses `review.ax` arguments back into an [`Act`].
pub fn act_from(args: &serde_json::Value) -> Option<Act> {
    if let Some(i) = args.get("file").and_then(serde_json::Value::as_u64) {
        return Some(Act::File(i as usize));
    }
    if let Some(i) = args.get("hunk").and_then(serde_json::Value::as_u64) {
        return Some(Act::Hunk(i as usize));
    }
    Some(match args.get("do")?.as_str()? {
        "approve" => Act::Approve,
        "request" => Act::Request,
        "discard" => Act::Discard,
        "split" => Act::Split,
        "context" => Act::Context,
        "expand" => Act::Expand,
        "confirm" => Act::Confirm,
        "cancel" => Act::Cancel,
        _ => return None,
    })
}

/// Adds the overlay's nodes; returns the dialog node and the node that should have focus.
pub fn nodes(
    r: &ReviewSnap,
    scale: f32,
    nodes: &mut Vec<(accesskit::NodeId, accesskit::Node)>,
    targets: &mut std::collections::HashMap<accesskit::NodeId, crate::a11y::Target>,
) -> (accesskit::Node, accesskit::NodeId) {
    use crate::a11y::Target;
    use crate::a11y::tree::id_of;
    use accesskit::{Action, Node, Role};
    let bounds = accesskit::Rect {
        x0: f64::from(r.panel.x * scale),
        y0: f64::from(r.panel.y * scale),
        x1: f64::from((r.panel.x + r.panel.w) * scale),
        y1: f64::from((r.panel.y + r.panel.h) * scale),
    };
    let mut dialog = Node::new(Role::Dialog);
    dialog.set_modal();
    dialog.set_label(r.title.as_str());
    dialog.set_bounds(bounds);

    // Changed files.
    let list_id = id_of(&["review", "files"]);
    let mut list = Node::new(Role::ListBox);
    list.set_label(i18n::t(K::RvFiles));
    let n = r.files.len();
    let mut focus = list_id;
    for (i, (label, desc)) in r.files.iter().enumerate() {
        let id = id_of(&["review", "file", &i.to_string()]);
        let mut o = Node::new(Role::ListBoxOption);
        o.set_label(label.as_str());
        o.set_description(desc.as_str());
        o.set_position_in_set(i + 1);
        o.set_size_of_set(n);
        o.set_selected(i == r.file);
        o.add_action(Action::Click);
        o.add_action(Action::Focus);
        targets.insert(id, Target::Review(Act::File(i)));
        if i == r.file {
            focus = id;
            list.set_active_descendant(id);
        }
        list.push_child(id);
        nodes.push((id, o));
    }
    dialog.push_child(list_id);
    nodes.push((list_id, list));

    // Hunks of the selected file.
    let hunks_id = id_of(&["review", "hunks"]);
    let mut hl = Node::new(Role::List);
    hl.set_label(i18n::t(K::RvHunks));
    let hn = r.hunks.len();
    for (i, label) in r.hunks.iter().enumerate() {
        let id = id_of(&["review", "hunk", &i.to_string()]);
        let mut o = Node::new(Role::ListItem);
        o.set_label(label.as_str());
        o.set_position_in_set(i + 1);
        o.set_size_of_set(hn);
        o.set_selected(r.hunk == Some(i));
        o.add_action(Action::Click);
        o.add_action(Action::Focus);
        targets.insert(id, Target::Review(Act::Hunk(i)));
        hl.push_child(id);
        nodes.push((id, o));
    }
    dialog.push_child(hunks_id);
    nodes.push((hunks_id, hl));

    // The code in view, one item per line; the ids follow the rows, so scrolling keeps them.
    if !r.lines.is_empty() {
        let lines_id = id_of(&["review", "lines"]);
        let mut ll = Node::new(Role::List);
        ll.set_label(i18n::t(K::RvAxLines));
        let mut last = None;
        for (row, text) in &r.lines {
            let side = if last == Some(row) { "new" } else { "" };
            last = Some(row);
            let id = id_of(&["review", "line", &row.to_string(), side]);
            let mut o = Node::new(Role::ListItem);
            o.set_label(text.as_str());
            ll.push_child(id);
            nodes.push((id, o));
        }
        dialog.push_child(lines_id);
        nodes.push((lines_id, ll));
    }
    for (act, label) in &r.view {
        let id = id_of(&["review", "view", &format!("{act:?}")]);
        let mut b = Node::new(Role::Button);
        b.set_label(label.as_str());
        b.add_action(Action::Click);
        targets.insert(id, Target::Review(*act));
        dialog.push_child(id);
        nodes.push((id, b));
    }

    // Buttons.
    for (key, act) in [
        (K::RvApprove, Act::Approve),
        (K::RvRequest, Act::Request),
        (K::RvDiscard, Act::Discard),
    ] {
        let id = id_of(&["review", "btn", i18n::text(i18n::Locale::En, key)]);
        let mut b = Node::new(Role::Button);
        b.set_label(i18n::t(key));
        b.add_action(Action::Click);
        targets.insert(id, Target::Review(act));
        dialog.push_child(id);
        nodes.push((id, b));
    }
    if !r.status.is_empty() {
        let id = id_of(&["review", "status"]);
        let mut s = Node::new(Role::Status);
        s.set_label(r.status.as_str());
        dialog.push_child(id);
        nodes.push((id, s));
    }

    // Confirmation or compose on top: focus goes there.
    if let Some((title, body)) = &r.confirm {
        let id = id_of(&["review", "confirm"]);
        let mut d = Node::new(Role::AlertDialog);
        d.set_modal();
        d.set_label(title.as_str());
        d.set_description(body.as_str());
        for (key, act) in [(K::Cancel, Act::Cancel), (K::RvConfirm, Act::Confirm)] {
            let bid = id_of(&["review", "confirm", i18n::text(i18n::Locale::En, key)]);
            let mut b = Node::new(Role::Button);
            b.set_label(i18n::t(key));
            b.add_action(Action::Click);
            targets.insert(bid, Target::Review(act));
            d.push_child(bid);
            nodes.push((bid, b));
            if act == Act::Confirm {
                focus = bid;
            }
        }
        dialog.push_child(id);
        nodes.push((id, d));
    } else if let Some(text) = &r.compose {
        let id = id_of(&["review", "compose"]);
        let mut f = Node::new(Role::TextInput);
        f.set_label(i18n::t(K::RvComposePlaceholder));
        f.set_value(text.as_str());
        dialog.push_child(id);
        nodes.push((id, f));
        focus = id;
    }
    (dialog, focus)
}
