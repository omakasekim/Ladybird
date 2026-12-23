//! The settings panel (chrome/settings.rs) as accessibility nodes: a dialog with the search
//! field, the sections as tabs, one node per option by its kind (switch, spin button, radio
//! group, check boxes, text field, combo box, list) and the server list. Every node carries the
//! option's explanation as its description, and does what a click or typing does.

use super::tree::{Target, ax_rect, id_of};
use crate::chrome::settings::rows::Section;
use crate::chrome::settings::{Act, Ask, RowSnap, Snap, SnapValue, Stop};
use crate::i18n::{self, K};
use accesskit::{Action, ActionData, ActionRequest, Node, NodeId, Role, Toggled};
use std::collections::HashMap;

/// What a settings node does.
#[derive(Clone, Debug, PartialEq)]
pub enum Does {
    /// A press.
    Press(Act),
    /// A number: step, set, focus.
    Number(&'static str),
    /// An option's text: set, focus.
    Text(&'static str),
    /// A search, add or server field: set, focus.
    Fill(Stop),
}

/// The panel's requests for an action on one of its nodes.
pub fn ask(does: &Does, req: &ActionRequest) -> Option<Ask> {
    let text = || match &req.data {
        Some(ActionData::Value(v)) => Some(v.to_string()),
        Some(ActionData::NumericValue(n)) => Some(n.to_string()),
        _ => None,
    };
    Some(match (does, req.action) {
        (Does::Press(a), Action::Click) => Ask::Act(a.clone()),
        (Does::Number(k), Action::Increment) => Ask::Act(Act::Step(k, 1.0)),
        (Does::Number(k), Action::Decrement) => Ask::Act(Act::Step(k, -1.0)),
        (Does::Number(k) | Does::Text(k), Action::SetValue) => Ask::Text(k, text()?),
        (Does::Number(k) | Does::Text(k), Action::Focus | Action::Click) => {
            Ask::Act(Act::Focus(Stop::Opt(k)))
        }
        (Does::Fill(s), Action::SetValue) => Ask::Fill(*s, text()?),
        (Does::Fill(s), Action::Focus | Action::Click) => Ask::Act(Act::Focus(*s)),
        _ => return None,
    })
}

struct Out<'a> {
    nodes: &'a mut Vec<(NodeId, Node)>,
    targets: &'a mut HashMap<NodeId, Target>,
    /// Which node has which keyboard stop.
    focus: Option<NodeId>,
    want: Option<Stop>,
    /// Where each control is, for its node's bounds.
    ids: Vec<(Stop, NodeId)>,
}

impl Out<'_> {
    fn push(&mut self, parent: &mut Node, id: NodeId, node: Node, does: Option<Does>) {
        parent.push_child(id);
        self.nodes.push((id, node));
        if let Some(d) = does {
            self.targets.insert(id, Target::Settings(d));
        }
    }

    fn stop(&mut self, stop: Stop, id: NodeId) {
        if self.want == Some(stop) {
            self.focus = Some(id);
        }
        self.ids.push((stop, id));
    }

    fn button(&mut self, parent: &mut Node, id: NodeId, label: &str, act: Act, stop: Stop) {
        let mut b = Node::new(Role::Button);
        b.set_label(label);
        b.add_action(Action::Click);
        self.stop(stop, id);
        self.push(parent, id, b, Some(Does::Press(act)));
    }

    fn field(
        &mut self,
        parent: &mut Node,
        id: NodeId,
        role: Role,
        label: &str,
        text: &str,
        stop: Stop,
    ) {
        let mut f = Node::new(role);
        f.set_label(label);
        f.set_value(text);
        f.add_action(Action::SetValue);
        f.add_action(Action::Focus);
        self.stop(stop, id);
        self.push(parent, id, f, Some(Does::Fill(stop)));
    }
}

fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

/// Adds the panel's nodes and targets; returns the dialog and the focused node.
pub fn nodes(
    s: &Snap,
    scale: f32,
    nodes: &mut Vec<(NodeId, Node)>,
    targets: &mut HashMap<NodeId, Target>,
) -> (Node, Option<NodeId>) {
    let mut out = Out {
        nodes,
        targets,
        focus: None,
        want: s.focus,
        ids: Vec::new(),
    };
    let mut dialog = Node::new(Role::Dialog);
    dialog.set_modal();
    dialog.set_label(i18n::t(K::Settings));
    dialog.set_bounds(ax_rect(s.panel, scale));

    let search = id_of(&["settings", "search"]);
    out.field(
        &mut dialog,
        search,
        Role::SearchInput,
        i18n::t(K::SetSearch),
        &s.query,
        Stop::Search,
    );

    let mut tabs = Node::new(Role::TabList);
    tabs.set_label(i18n::t(K::Settings));
    let n = Section::ALL.len();
    for (i, sec) in Section::ALL.into_iter().enumerate() {
        let id = id_of(&["settings", "section", &i.to_string()]);
        let mut t = Node::new(Role::Tab);
        t.set_label(i18n::t(sec.title()));
        t.set_selected(sec == s.section && s.query.is_empty());
        t.set_position_in_set(i + 1);
        t.set_size_of_set(n);
        t.add_action(Action::Click);
        if sec == s.section {
            out.stop(Stop::Nav, id);
        }
        out.push(&mut tabs, id, t, Some(Does::Press(Act::Go(sec))));
    }
    out.push(&mut dialog, id_of(&["settings", "sections"]), tabs, None);

    if let Some(e) = &s.banner {
        let mut a = Node::new(Role::Alert);
        a.set_label(i18n::t(K::ConfigError));
        a.set_description(format!("{} {e}", i18n::t(K::SetBroken)));
        out.push(&mut dialog, id_of(&["settings", "banner"]), a, None);
        out.button(
            &mut dialog,
            id_of(&["settings", "banner", "open"]),
            i18n::t(K::SetOpenFile),
            Act::OpenBroken,
            Stop::Banner,
        );
    }
    for r in &s.rows {
        row(&mut out, &mut dialog, r, scale);
    }
    if let Some(sv) = &s.servers {
        servers(&mut out, &mut dialog, sv);
    }
    for (id, k, act, stop) in [
        ("edit", K::SetEditFile, Act::EditFile, Stop::EditFile),
        ("reload", K::ActReloadConfig, Act::Reload, Stop::Reload),
        // Esc closes; the button is for pointer and assistive tech.
        ("close", K::AiClose, Act::Close, Stop::Reload),
    ] {
        let nid = id_of(&["settings", id]);
        let mut b = Node::new(Role::Button);
        b.set_label(i18n::t(k));
        b.add_action(Action::Click);
        if id != "close" {
            out.stop(stop, nid);
        }
        out.push(&mut dialog, nid, b, Some(Does::Press(act)));
    }
    let focus = out.focus.or(Some(search));
    let at: HashMap<NodeId, _> = out
        .ids
        .iter()
        .filter_map(|(stop, id)| {
            let (_, r) = s.stops.iter().find(|(x, _)| x == stop)?;
            Some((*id, ax_rect(*r, scale)))
        })
        .collect();
    for (id, n) in out.nodes.iter_mut() {
        if let Some(r) = at.get(id).filter(|_| n.bounds().is_none()) {
            n.set_bounds(*r);
        }
    }
    (dialog, focus)
}

fn row(out: &mut Out, dialog: &mut Node, r: &RowSnap, scale: f32) {
    let id = id_of(&["settings", r.key]);
    let stop = Stop::Opt(r.key);
    let named = |role: Role| {
        let mut n = Node::new(role);
        n.set_label(r.label);
        match &r.error {
            Some(e) => {
                n.set_description(format!("{e}. {}", r.hint));
                n.set_invalid(accesskit::Invalid::True);
            }
            None => n.set_description(r.hint),
        }
        n.set_bounds(ax_rect(r.rect, scale));
        n
    };
    match &r.value {
        SnapValue::Switch(on) => {
            let mut n = named(Role::Switch);
            n.set_toggled(toggled(*on));
            n.add_action(Action::Click);
            out.stop(stop, id);
            let act = Act::Set(r.key, serde_json::json!(!on));
            out.push(dialog, id, n, Some(Does::Press(act)));
        }
        SnapValue::Number { v, min, max, step } => {
            let mut n = named(Role::SpinButton);
            if let Some(v) = v {
                n.set_numeric_value(*v);
            }
            n.set_min_numeric_value(*min);
            n.set_max_numeric_value(*max);
            n.set_numeric_value_step(*step);
            for a in [
                Action::Increment,
                Action::Decrement,
                Action::SetValue,
                Action::Focus,
            ] {
                n.add_action(a);
            }
            out.stop(stop, id);
            out.push(dialog, id, n, Some(Does::Number(r.key)));
        }
        SnapValue::Choice(all) => {
            let mut g = named(Role::RadioGroup);
            for (value, label, on) in all {
                let rid = id_of(&["settings", r.key, value]);
                let mut n = Node::new(Role::RadioButton);
                n.set_label(*label);
                n.set_toggled(toggled(*on));
                n.add_action(Action::Click);
                if *on {
                    out.stop(stop, rid);
                }
                let act = Act::Set(r.key, serde_json::json!(value));
                out.push(&mut g, rid, n, Some(Does::Press(act)));
            }
            out.push(dialog, id, g, None);
        }
        SnapValue::Flags(all) => {
            let mut g = named(Role::Group);
            for (i, (label, on)) in all.iter().enumerate() {
                let cid = id_of(&["settings", r.key, &i.to_string()]);
                let mut n = Node::new(Role::CheckBox);
                n.set_label(*label);
                n.set_toggled(toggled(*on));
                n.add_action(Action::Click);
                out.stop(Stop::Entry(r.key, i as u16), cid);
                out.push(&mut g, cid, n, Some(Does::Press(Act::Flag(r.key, i))));
            }
            out.push(dialog, id, g, None);
        }
        SnapValue::Text(v) => {
            let mut n = named(Role::TextInput);
            n.set_value(v.as_str());
            n.add_action(Action::SetValue);
            n.add_action(Action::Focus);
            out.stop(stop, id);
            out.push(dialog, id, n, Some(Does::Text(r.key)));
        }
        SnapValue::Pick {
            value,
            options,
            cursor,
        } => {
            let mut n = named(Role::ComboBox);
            n.set_value(value.as_str());
            n.set_expanded(!options.is_empty());
            n.add_action(Action::Click);
            out.stop(stop, id);
            let mut list = Node::new(Role::ListBox);
            list.set_label(r.label);
            let lid = id_of(&["settings", r.key, "list"]);
            for (i, name) in options.iter().enumerate() {
                let oid = id_of(&["settings", r.key, "option", &i.to_string()]);
                let mut o = Node::new(Role::ListBoxOption);
                o.set_label(name.as_str());
                o.set_position_in_set(i + 1);
                o.set_size_of_set(options.len());
                o.set_selected(*cursor == Some(i));
                o.add_action(Action::Click);
                if *cursor == Some(i) {
                    n.set_active_descendant(oid);
                    out.stop(stop, oid);
                }
                out.push(&mut list, oid, o, Some(Does::Press(Act::Choose(r.key, i))));
            }
            out.push(dialog, id, n, Some(Does::Press(Act::Pick(r.key))));
            if !options.is_empty() {
                out.push(dialog, lid, list, None);
            }
        }
        SnapValue::List { entries, fields } => {
            let mut g = named(Role::Group);
            for (i, e) in entries.iter().enumerate() {
                let eid = id_of(&["settings", r.key, &i.to_string()]);
                let label = i18n::f(K::SetRemoveServer, &[e]);
                let act = Act::RemoveEntry(r.key, i);
                out.button(&mut g, eid, &label, act, Stop::Entry(r.key, i as u16));
            }
            for (p, (label, text)) in fields.iter().enumerate() {
                let s = if p == 0 {
                    stop
                } else {
                    Stop::Part(r.key, p as u8)
                };
                let fid = id_of(&["settings", r.key, "field", &p.to_string()]);
                out.field(&mut g, fid, Role::TextInput, label, text, s);
            }
            let aid = id_of(&["settings", r.key, "add"]);
            let mut b = Node::new(Role::Button);
            b.set_label(i18n::t(K::Add));
            b.add_action(Action::Click);
            out.push(&mut g, aid, b, Some(Does::Press(Act::AddEntry(r.key))));
            out.push(dialog, id, g, None);
        }
    }
    if r.reset {
        let label = format!("{}: {}", r.label, i18n::t(K::SetReset));
        out.button(
            dialog,
            id_of(&["settings", r.key, "reset"]),
            &label,
            Act::Reset(r.key),
            Stop::Reset(r.key),
        );
    }
}

fn servers(out: &mut Out, dialog: &mut Node, s: &crate::chrome::settings::ServersSnap) {
    let mut list = Node::new(Role::List);
    list.set_label(i18n::t(K::Servers));
    for (i, (id, name, what, removable)) in s.list.iter().enumerate() {
        let mut item = Node::new(Role::ListItem);
        item.set_label(name.as_str());
        item.set_description(what.as_str());
        let sid = id_of(&["settings", "server", id]);
        if s.removing.as_ref() == Some(id) {
            let q = i18n::f(K::SetRemoveServer, &[name]);
            let no = id_of(&["settings", "server", id, "no"]);
            out.button(
                &mut item,
                no,
                i18n::t(K::Cancel),
                Act::AskRemove(None),
                Stop::RemoveNo,
            );
            let yes = id_of(&["settings", "server", id, "yes"]);
            out.button(&mut item, yes, &q, Act::Remove(id.clone()), Stop::RemoveYes);
        } else if *removable {
            let rid = id_of(&["settings", "server", id, "remove"]);
            out.button(
                &mut item,
                rid,
                &format!("{} {name}", i18n::t(K::Remove)),
                Act::AskRemove(Some(id.clone())),
                Stop::Server(i as u16),
            );
        }
        out.push(&mut list, sid, item, None);
    }
    out.push(dialog, id_of(&["settings", "servers"]), list, None);
    let mut form = Node::new(Role::Group);
    form.set_label(i18n::t(K::SetAddServer));
    if let Some(e) = s.error {
        form.set_description(e);
    }
    for (f, label, text) in &s.fields {
        use crate::chrome::settings::Field;
        let (role, label) = match f {
            Field::Token => (Role::PasswordInput, *label),
            Field::Url => (Role::UrlInput, "URL"),
            _ => (Role::TextInput, *label),
        };
        let fid = id_of(&["settings", "server-form", &format!("{f:?}")]);
        out.field(&mut form, fid, role, label, text, Stop::Field(*f));
    }
    out.button(
        &mut form,
        id_of(&["settings", "server-form", "add"]),
        i18n::t(K::Add),
        Act::AddServer,
        Stop::AddServer,
    );
    out.push(dialog, id_of(&["settings", "server-form"]), form, None);
}
