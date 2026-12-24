//! Accessibility nodes of the small surfaces: the yes/no dialogs, the layout picker, the
//! sidebar tree, the empty window and first-run card, and the "Undo" of a close. Pure data in,
//! nodes out, like tree.rs.

use super::tree::{Target, ax_rect, id_of};
use crate::chrome::{data, fleet, layouts};
use crate::i18n::{self, K};
use crate::model::AppState;
use crate::ui::Rect;
use accesskit::{Action, ActionData, ActionRequest, Node, NodeId, Role};
use std::collections::HashMap;

/// What the chrome alone knows about these surfaces.
#[derive(Clone, Debug, Default)]
pub struct UiSnap {
    /// The keyboard is on the button that goes ahead (open dialog).
    pub dialog_yes: bool,
    pub layouts: Option<layouts::Snap>,
    pub fleet: Option<fleet::Snap>,
    /// "Closed …" with its Undo button is up.
    pub undo: bool,
    /// The empty window or the first-run card: what it says, and its buttons (label, action).
    pub empty: Option<(String, Vec<(&'static str, &'static str)>)>,
    /// Selected row and panel of the open activity or agents list.
    pub list: (usize, Rect),
}

pub(super) struct Out<'a> {
    pub nodes: &'a mut Vec<(NodeId, Node)>,
    pub targets: &'a mut HashMap<NodeId, Target>,
}

impl Out<'_> {
    pub fn button(&mut self, parent: &mut Node, id: NodeId, label: &str, target: Target) {
        let mut b = Node::new(Role::Button);
        b.set_label(label);
        b.add_action(Action::Click);
        self.targets.insert(id, target);
        parent.push_child(id);
        self.nodes.push((id, b));
    }
}

/// A dialog that is answered with one of two buttons. Returns it and the focused button.
pub(super) fn question(
    out: &mut Out,
    (title, body): (&str, &str),
    yes: &str,
    on_yes: bool,
    target: impl Fn(bool) -> Target,
) -> (Node, NodeId) {
    let mut dialog = Node::new(Role::AlertDialog);
    dialog.set_modal();
    dialog.set_label(title);
    dialog.set_description(body);
    let no_id = id_of(&["question", "no"]);
    let yes_id = id_of(&["question", "yes"]);
    out.button(&mut dialog, no_id, i18n::t(K::Cancel), target(false));
    out.button(&mut dialog, yes_id, yes, target(true));
    (dialog, if on_yes { yes_id } else { no_id })
}

/// The layout picker. Returns the dialog and what has the keyboard.
pub(super) fn layouts(out: &mut Out, s: &layouts::Snap, scale: f32) -> (Node, NodeId) {
    let mut dialog = Node::new(Role::Dialog);
    dialog.set_modal();
    dialog.set_label(s.title);
    dialog.set_description(s.status.as_str());
    dialog.set_bounds(ax_rect(s.panel, scale));
    let field = id_of(&["layouts", "field"]);
    let mut f = Node::new(if s.items.is_empty() {
        Role::TextInput
    } else {
        Role::ComboBox
    });
    f.set_label(s.field.0);
    f.set_value(s.field.1.as_str());
    f.add_action(Action::SetValue);
    out.targets.insert(field, Target::LayoutsField);
    let mut focus = field;
    let mut list = Node::new(Role::ListBox);
    list.set_label(i18n::t(K::AxResults));
    for (i, (name, detail)) in s.items.iter().enumerate() {
        let id = id_of(&["layouts", "item", name]);
        let mut o = Node::new(Role::ListBoxOption);
        o.set_label(name.as_str());
        o.set_description(detail.as_str());
        o.set_position_in_set(i + 1);
        o.set_size_of_set(s.items.len());
        o.set_selected(i == s.selected);
        o.add_action(Action::Click);
        o.add_action(Action::Focus);
        out.targets
            .insert(id, Target::Layouts(layouts::Ask::Select(i)));
        if i == s.selected {
            f.set_active_descendant(id);
            focus = id;
        }
        list.push_child(id);
        out.nodes.push((id, o));
    }
    dialog.push_child(field);
    out.nodes.push((field, f));
    if !s.items.is_empty() {
        let id = id_of(&["layouts", "list"]);
        dialog.push_child(id);
        out.nodes.push((id, list));
    }
    for (i, (label, b)) in s.buttons.iter().enumerate() {
        let id = id_of(&["layouts", "button", &format!("{b:?}")]);
        out.button(
            &mut dialog,
            id,
            label,
            Target::Layouts(layouts::Ask::Press(*b)),
        );
        if s.on == Some(i) {
            focus = id;
        }
    }
    (dialog, focus)
}

/// The fleet panel. Returns the dialog and what has the keyboard.
pub(super) fn fleet(out: &mut Out, s: &fleet::Snap, scale: f32) -> (Node, NodeId) {
    let mut dialog = Node::new(Role::Dialog);
    dialog.set_modal();
    dialog.set_label(s.title.as_str());
    dialog.set_description(s.status.as_str());
    dialog.set_bounds(ax_rect(s.panel, scale));
    let mut focus = super::tree::OVERLAY;
    let mut list = Node::new(Role::ListBox);
    list.set_label(s.list);
    if s.checked.is_some() {
        list.set_multiselectable();
    }
    for (i, (id, label)) in s.items.iter().enumerate() {
        let node = id_of(&["fleet", "item", id]);
        let mut o = Node::new(Role::ListBoxOption);
        o.set_label(label.as_str());
        o.set_position_in_set(i + 1);
        o.set_size_of_set(s.items.len());
        o.set_selected(i == s.selected);
        o.add_action(Action::Click);
        o.add_action(Action::Focus);
        let mut ask = fleet::Ask::Select(i);
        if let Some(on) = s.checked.as_ref().and_then(|c| c.get(i)) {
            o.set_toggled((*on).into());
            ask = fleet::Ask::Toggle(i);
        }
        out.targets.insert(node, Target::Fleet(ask));
        if i == s.selected {
            focus = node;
        }
        list.push_child(node);
        out.nodes.push((node, o));
    }
    if !s.items.is_empty() {
        let id = id_of(&["fleet", "list"]);
        dialog.push_child(id);
        out.nodes.push((id, list));
    }
    for (label, b) in &s.buttons {
        let id = id_of(&["fleet", "button", &format!("{b:?}")]);
        let target = Target::Fleet(fleet::Ask::Press(*b));
        out.button(&mut dialog, id, label, target);
        if s.on == Some(*b) {
            focus = id;
        }
    }
    (dialog, focus)
}

/// Text sent to the layout picker's field.
pub(super) fn field_text(req: &ActionRequest) -> Option<String> {
    match (&req.action, &req.data) {
        (Action::SetValue, Some(ActionData::Value(v))) => Some(v.to_string()),
        _ => None,
    }
}

/// The sidebar as a tree: servers, sessions, tabs, and the panes of split tabs. A press goes
/// there.
pub(super) fn sidebar(out: &mut Out, st: &AppState) -> Node {
    let mut tree = Node::new(Role::Tree);
    tree.set_label(i18n::t(K::AxSidebar));
    let focus = st.focus.as_ref();
    let mut item = |level: usize, id: NodeId, label: &str, on: bool, f: Option<_>| {
        let mut n = Node::new(Role::TreeItem);
        n.set_label(label);
        n.set_level(level);
        if let Some(f) = f {
            n.set_selected(on);
            n.add_action(Action::Click);
            n.add_action(Action::Focus);
            out.targets.insert(id, Target::Focus(f));
        }
        tree.push_child(id);
        n
    };
    let mut nodes = Vec::new();
    for sv in data::servers(st) {
        let id = id_of(&["side", &sv.id]);
        let mut n = item(1, id, &sv.name, false, None);
        let link = sv.link_text();
        if !link.is_empty() {
            n.set_description(link.as_ref());
        }
        nodes.push((id, n));
        for s in &sv.sessions {
            let here = focus.is_some_and(|f| f.server == sv.id && f.session == s.id);
            let id = id_of(&["side", &sv.id, &s.id]);
            let n = item(2, id, &s.name, here, data::focus_session(sv, s));
            nodes.push((id, n));
            for t in &s.tabs {
                let here = focus.is_some_and(|f| f.server == sv.id && f.tab == t.id);
                let id = id_of(&["side", &sv.id, &s.id, &t.id]);
                let title = data::tab_title(t, sv);
                let mut n = item(3, id, title, here, data::focus_tab(sv, s, t));
                n.set_description(i18n::status(data::tab_status(t, sv)));
                nodes.push((id, n));
                if data::pane_count(&t.layout) < 2 {
                    continue;
                }
                data::for_each_pane(&t.layout, &mut |pane| {
                    let Some(p) = sv.panes.get(pane) else { return };
                    let here = focus.is_some_and(|f| f.server == sv.id && f.pane == p.id);
                    let id = id_of(&["side", &sv.id, "pane", &p.id]);
                    let mut n = item(4, id, data::pane_name(p), here, data::focus_pane(sv, pane));
                    n.set_description(i18n::status(p.status.state));
                    nodes.push((id, n));
                });
            }
        }
    }
    out.nodes.extend(nodes);
    tree
}

/// The empty window or the first-run card: what it says and its buttons.
pub(super) fn group(out: &mut Out, text: &str, actions: &[(&str, &'static str)]) -> Node {
    let mut g = Node::new(Role::Group);
    g.set_label(text);
    for (label, action) in actions {
        let id = id_of(&["empty", action]);
        out.button(&mut g, id, label, Target::Action(action));
    }
    g
}
