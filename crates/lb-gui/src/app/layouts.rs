//! The app side of the layout picker (chrome/layouts.rs): `layout.*` requests to the focused
//! pane's server and their answers.

use serde_json::{Value, json};

use super::{App, LOCAL, Pending};
use crate::i18n::{self, K};
use crate::model::{Focus, LayoutItem, LayoutOp, LayoutShape, LayoutsView, Overlay};

/// Specs fetched for previews when the list opens.
const PREVIEWS: usize = 64;

impl App {
    fn layouts_server(&self) -> String {
        self.state
            .focus
            .as_ref()
            .map_or_else(|| LOCAL.to_owned(), |f| f.server.clone())
    }

    /// Asks for the list. What is shown stays until the answer comes, unless it is another
    /// server's.
    pub(crate) fn load_layouts(&mut self) {
        let server = self.layouts_server();
        let v = &mut self.state.layouts;
        if v.server != server {
            *v = LayoutsView {
                server: server.clone(),
                generation: v.generation + 1,
                ..Default::default()
            };
        }
        v.loading = true;
        v.error = None;
        let id = self.net.call(&server, "layout.list", json!({}));
        self.calls.insert(id, Pending::Layouts);
    }

    /// `layout.list` answered.
    pub(crate) fn layouts_listed(&mut self, server: &str, v: &Value) {
        if self.state.layouts.server != server {
            return;
        }
        let items: Vec<LayoutItem> = v
            .get("layouts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(LayoutItem::parse)
            .collect();
        for it in items.iter().filter(|i| i.error.is_none()).take(PREVIEWS) {
            let id = self
                .net
                .call(server, "layout.get", json!({ "name": it.name }));
            self.calls.insert(id, Pending::LayoutSpec(it.name.clone()));
        }
        let old = std::mem::take(&mut self.state.layouts.items);
        let l = &mut self.state.layouts;
        l.items = items;
        // Keep the drawings already known until the fresh ones arrive.
        for it in &mut l.items {
            it.shape = old
                .iter()
                .find(|o| o.name == it.name)
                .and_then(|o| o.shape.clone());
        }
        l.loading = false;
        l.generation += 1;
        self.redraw();
    }

    /// `layout.get` answered.
    pub(crate) fn layout_spec(&mut self, server: &str, name: &str, v: &Value) {
        let l = &mut self.state.layouts;
        if l.server != server {
            return;
        }
        if let Some(it) = l.items.iter_mut().find(|i| i.name == name) {
            it.shape = v.get("spec").map(LayoutShape::parse);
            l.generation += 1;
            self.redraw();
        }
    }

    /// `Intent::Layout`: what the picker asked for.
    pub(crate) fn layout_op(&mut self, op: LayoutOp) {
        let server = self.layouts_server();
        let session = self.state.focus.as_ref().map(|f| f.session.clone());
        let (method, params) = match &op {
            LayoutOp::Load { name, run } => {
                let mut p = json!({ "name": name });
                if let Some(run) = run {
                    p["run"] = json!(run);
                }
                ("layout.load", p)
            }
            LayoutOp::Save { name, force } => {
                let Some(session) = session else {
                    self.state.layouts.error = Some(i18n::t(K::LyNoSession).into());
                    return;
                };
                let p = json!({ "name": name, "session": session, "force": force });
                ("layout.save", p)
            }
            LayoutOp::Rename { name, to } => ("layout.rename", json!({ "name": name, "to": to })),
            LayoutOp::Delete { name } => ("layout.delete", json!({ "name": name })),
        };
        self.state.layouts.error = None;
        let id = self.net.call(&server, method, params);
        self.calls.insert(id, Pending::LayoutOp(op));
    }

    /// The server did it.
    pub(crate) fn layout_done(&mut self, server: &str, op: &LayoutOp, v: &Value) {
        match op {
            LayoutOp::Load { .. } => {
                self.state.overlays.layouts = false;
                if let Some(s) = v.get("session").and_then(|s| {
                    serde_json::from_value::<lb_proto::model::Session>(s.clone()).ok()
                }) && let Some(t) = s
                    .tabs
                    .iter()
                    .find(|t| Some(&t.id) == s.active_tab.as_ref())
                    .or(s.tabs.first())
                {
                    // The state that lists the new session is on its way; fix_focus follows it.
                    self.state.focus = Some(Focus {
                        server: server.to_owned(),
                        session: s.id.clone(),
                        tab: t.id.clone(),
                        pane: t
                            .active_pane
                            .clone()
                            .or_else(|| App::first_pane(&t.layout).map(str::to_owned))
                            .unwrap_or_default(),
                    });
                    self.layout_tab = None;
                }
                let failed = v
                    .get("failed")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let warning = v
                    .get("warnings")
                    .and_then(Value::as_array)
                    .and_then(|w| w.first())
                    .and_then(Value::as_str);
                if failed > 0 {
                    self.notice(i18n::f(K::LyFailedPanes, &[&failed.to_string()]));
                } else if let Some(w) = warning {
                    self.notice(w.to_owned());
                }
            }
            LayoutOp::Save { name, .. } => {
                let cut = v.get("redacted").and_then(Value::as_u64).unwrap_or(0);
                let k = if cut > 0 {
                    K::LySavedRedacted
                } else {
                    K::LySavedNote
                };
                self.notice(i18n::f(k, &[name]));
                self.chrome.layouts.saved(name);
                self.load_layouts();
            }
            LayoutOp::Rename { to, .. } => {
                self.chrome.layouts.saved(to);
                self.load_layouts();
            }
            LayoutOp::Delete { .. } => self.load_layouts(),
        }
        self.redraw();
    }

    /// The server refused, or is too old. Said in the panel; a layout opened from the palette
    /// has no panel, so there it is a notice.
    pub(crate) fn layout_failed(&mut self, op: Option<&LayoutOp>, message: &str) {
        let old = message.contains("unknown method");
        let msg = match op {
            Some(LayoutOp::Rename { .. }) if old => i18n::t(K::LyOldRename).into(),
            _ if old => i18n::t(K::LyOldServer).into(),
            _ if message == "offline" => i18n::t(K::ServerOffline).into(),
            _ => message.to_owned(),
        };
        self.state.layouts.loading = false;
        self.state.layouts.generation += 1;
        if op.is_some() && !self.state.overlays.layouts {
            self.notice(msg);
        } else {
            self.state.layouts.error = Some(msg);
        }
        self.redraw();
    }

    /// `layouts.open`, `layouts.save`: the picker, or its "save this session" step. With
    /// `args.name` (palette) the picker opens on that layout.
    pub(crate) fn layouts_action(&mut self, name: &str, args: &Value) {
        let open = self.state.overlays.layouts;
        let save = name == "layouts.save";
        if open && !save {
            self.state.overlays.layouts = false;
            return;
        }
        if save {
            self.chrome.layouts.start_save();
        } else if let Some(n) = args.get("name").and_then(Value::as_str) {
            self.chrome.layouts.start_on(n);
        }
        if !open {
            self.toggle_overlay(Overlay::Layouts);
        }
    }
}
