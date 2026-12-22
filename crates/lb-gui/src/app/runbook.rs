//! The app side of runbooks (the panel is chrome/runbook.rs): `runbook.open` lists the
//! runbooks near the focused pane in the finder's `ui.pick` surface (request id under
//! [`REQ`], answered here), then splits the pane below running `lb runbook --step FILE` and
//! opens the side panel on it. Local servers only: the panel reads the sidecar file.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::App;
use crate::chrome::runbook::{self as panel, REQ, Run};
use crate::i18n::{self, K};
use crate::model::{ActivityItem, UiRequest};

impl App {
    /// `runbook.*` actions. Returns false for names it does not know.
    pub(crate) fn runbook_action(&mut self, name: &str, _args: &Value) -> bool {
        if name != "runbook.open" {
            return false;
        }
        let Some(f) = self.state.focus.clone() else {
            return true;
        };
        let Some(sv) = self.state.servers.get(&f.server) else {
            return true;
        };
        if !crate::chrome::data::is_local(sv) {
            self.runbook_note(&f.server, &f.pane, i18n::t(K::RbRemote).to_owned());
            return true;
        }
        let cwd = sv
            .panes
            .get(&f.pane)
            .map(|p| PathBuf::from(&p.cwd))
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let found = panel::find(&cwd);
        if found.is_empty() {
            let msg = i18n::f(K::RbNone, &[&cwd.display().to_string()]);
            self.runbook_note(&f.server, &f.pane, msg);
            return true;
        }
        self.chrome.runbook.choices = found
            .iter()
            .map(|(p, title)| (panel::pick_label(&cwd, p, title), p.clone()))
            .collect();
        self.state.ui_request = Some(UiRequest {
            server: String::new(),
            request_id: format!("{REQ}pick"),
            title: i18n::t(K::RbPick).to_owned(),
            items: Some(
                self.chrome
                    .runbook
                    .choices
                    .iter()
                    .map(|c| c.0.clone())
                    .collect(),
            ),
            placeholder: None,
        });
        true
    }

    /// The picker's answer (Escape gives `None`).
    pub(crate) fn runbook_respond(&mut self, value: Option<String>) {
        let choices = std::mem::take(&mut self.chrome.runbook.choices);
        let Some(path) = value.and_then(|v| choices.into_iter().find(|c| c.0 == v).map(|c| c.1))
        else {
            return;
        };
        self.start_runbook(&path);
    }

    fn start_runbook(&mut self, path: &Path) {
        let Some(f) = self.state.focus.clone() else {
            return;
        };
        let file = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let book = match std::fs::read_to_string(&file)
            .map_err(|e| e.to_string())
            .and_then(|s| lb_common::runbook::parse(&s).map_err(|e| e.to_string()))
        {
            Ok(b) => b,
            Err(e) => {
                self.runbook_note(&f.server, &f.pane, format!("{}: {e}", file.display()));
                return;
            }
        };
        let Some(sv) = self.state.servers.get(&f.server) else {
            return;
        };
        let label = panel::unique_label(sv.panes.values().filter_map(|p| p.label.as_deref()));
        let dir = file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("/"));
        self.call(
            &f.server,
            "pane.split",
            json!({
                "target": f.pane,
                "direction": "below",
                "command": panel::runner_argv(&file),
                "cwd": dir.to_string_lossy(),
                "label": label,
            }),
        );
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        self.chrome.runbook.open(
            Run {
                server: f.server.clone(),
                label,
                file,
                home: self.home.clone(),
                started,
            },
            &book,
        );
        self.redraw();
    }

    fn runbook_note(&mut self, server: &str, pane: &str, title: String) {
        self.state.activity.insert(
            0,
            ActivityItem {
                at: self.state.now,
                server: server.to_owned(),
                pane: Some(pane.to_owned()),
                title,
                body: String::new(),
                status: None,
                read: false,
                progress: None,
            },
        );
        self.state.activity.truncate(200);
        self.redraw();
    }
}
