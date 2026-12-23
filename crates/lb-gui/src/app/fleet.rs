//! The app side of the fleet panel (chrome/fleet.rs): `fleet.*` requests and their answers.
//! Lists are kept for every server that knows fleets; what the attempts did is only looked up
//! (`fleet.compare` runs git) while the panel is open.

use super::{App, Pending};
use crate::app::close::Then;
use crate::i18n::{self, K};
use crate::model::{ActivityItem, Confirm, Overlay, ServerId};
use lb_term::clean_text;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct FleetState {
    /// Servers with a `fleet.list` under way, and those to ask again after it.
    listing: HashSet<ServerId>,
    again: HashSet<ServerId>,
    /// The same for `fleet.compare`, one at a time.
    comparing: bool,
    compare_again: bool,
}

/// One request that changes a fleet.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Request {
    server: ServerId,
    fleet: String,
    op: Op,
}

#[derive(Clone, Debug, PartialEq)]
enum Op {
    Merge { attempt: String, commit: bool },
    Stop { attempt: String },
    Clean { force: bool },
}

impl App {
    /// A server connected: nothing it was asked before will be answered.
    pub(crate) fn fleets_connected(&mut self, server: &str) {
        self.fleet.listing.remove(server);
        self.fleet.again.remove(server);
        self.fleet.comparing = false;
        self.load_fleets(server);
    }

    /// Ask a server for its fleets (`fleet.changed`, connecting).
    pub(crate) fn load_fleets(&mut self, server: &str) {
        if !self.fleet.listing.insert(server.to_owned()) {
            self.fleet.again.insert(server.to_owned());
            return;
        }
        let id = self.net.call(server, "fleet.list", json!({}));
        self.calls.insert(id, Pending::Fleets);
    }

    /// `fleet.list` answered; `None`: refused, as by a server before 0.7.
    pub(crate) fn fleets_listed(&mut self, server: &str, v: Option<&Value>) {
        self.fleet.listing.remove(server);
        if let Some(v) = v
            && self.state.servers.contains_key(server)
        {
            self.state.fleets.listed(server, v, self.state.now);
        }
        if self.fleet.again.remove(server) {
            self.load_fleets(server);
        }
        if self.state.overlays.fleet {
            self.compare_fleet();
        }
        self.redraw();
    }

    fn compare_fleet(&mut self) {
        if self.fleet.comparing {
            self.fleet.compare_again = true;
            return;
        }
        let Some(f) = self.chrome.fleet.shown(&self.state) else {
            return;
        };
        let (server, p) = (f.server.clone(), json!({ "fleet": f.id }));
        let id = self.net.call(&server, "fleet.compare", p);
        self.calls.insert(id, Pending::FleetCompare);
        self.fleet.comparing = true;
    }

    pub(crate) fn fleet_compared(&mut self, server: &str, v: &Value) {
        self.state.fleets.compared(server, v, self.state.now);
        self.compare_ended();
    }

    pub(crate) fn fleet_not_compared(&mut self, msg: String) {
        self.state.fleets.problem = Some(clean_text(&msg));
        self.compare_ended();
    }

    fn compare_ended(&mut self) {
        self.fleet.comparing = false;
        if std::mem::take(&mut self.fleet.compare_again) && self.state.overlays.fleet {
            self.compare_fleet();
        }
        self.redraw();
    }

    /// `fleet.open`: the panel, on `args.fleet` when it is given.
    pub(crate) fn fleet_action(&mut self, args: &Value) {
        if let Some(id) = args.get("fleet").and_then(Value::as_str)
            && let Some(f) = self.state.fleets.list.iter().find(|f| f.id == id)
        {
            let (server, id) = (f.server.clone(), f.id.clone());
            self.chrome.fleet.show(&server, &id);
        }
        self.state.fleets.problem = None;
        self.toggle_overlay(Overlay::Fleet);
    }

    /// What a button of the panel asks for. Everything that changes something asks first.
    pub(crate) fn fleet_do(&mut self, args: &Value) {
        let text = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let op = text("op");
        if op == "refresh" {
            self.state.fleets.problem = None;
            return self.compare_fleet();
        }
        let (server, fleet, attempt) = (text("server"), text("fleet"), text("attempt"));
        let Some(f) = self.state.fleets.get(&server, &fleet) else {
            return;
        };
        let work = f
            .attempts
            .iter()
            .find(|a| a.id == attempt)
            .and_then(|a| a.work.clone())
            .unwrap_or_default();
        let (op, c) = match op.as_str() {
            "merge" => {
                let commit = work.uncommitted > 0;
                let mut body = i18n::f(
                    K::RvConfirmMergeBody,
                    &[&work.commits.to_string(), &work.files.to_string()],
                );
                if commit {
                    body.push(' ');
                    let n = work.uncommitted.to_string();
                    body.push_str(&i18n::f(K::RvConfirmCommit, &[&n]));
                }
                let into = f.into().unwrap_or("HEAD");
                let c = Confirm {
                    title: i18n::f(K::RvConfirmMerge, &[&attempt, into]),
                    body,
                    yes: i18n::t(K::FlMergeYes).into(),
                    danger: false,
                };
                (Op::Merge { attempt, commit }, c)
            }
            "stop" => {
                let c = Confirm {
                    title: i18n::f(K::FlStopAsk, &[&attempt]),
                    body: i18n::t(K::FlStopBody).into(),
                    yes: i18n::t(K::FlStop).into(),
                    danger: true,
                };
                (Op::Stop { attempt }, c)
            }
            "clean" => {
                let c = Confirm {
                    title: i18n::f(K::FlCleanAsk, &[&fleet]),
                    body: i18n::t(K::FlCleanBody).into(),
                    yes: i18n::t(K::FlCleanYes).into(),
                    danger: false,
                };
                (Op::Clean { force: false }, c)
            }
            _ => return,
        };
        self.state.confirm = Some(c);
        self.confirm_then = Some(Then::Fleet(Request { server, fleet, op }));
        self.redraw();
    }

    /// The question was answered with yes.
    pub(crate) fn fleet_request(&mut self, r: Request) {
        self.state.fleets.problem = None;
        let mut p = json!({ "fleet": r.fleet });
        let method = match &r.op {
            Op::Merge { attempt, commit } => {
                p["attempt"] = json!(attempt);
                p["merge"] = json!(true);
                if *commit {
                    p["commit"] = json!("");
                }
                "fleet.pick"
            }
            Op::Stop { attempt } => {
                p["attempts"] = json!([attempt]);
                "fleet.stop"
            }
            Op::Clean { force } => {
                p["force"] = json!(force);
                "fleet.clean"
            }
        };
        let id = self.net.call(&r.server, method, p);
        self.calls.insert(id, Pending::Fleet(r));
    }

    /// It was done, all of it or as much as was possible.
    pub(crate) fn fleet_done(&mut self, r: Request, v: &Value) {
        match r.op.clone() {
            Op::Merge { attempt, .. } => {
                let into = v["into"].as_str().unwrap_or("HEAD");
                match conflicts(v) {
                    Some(files) => self.fleet_problem(i18n::f(
                        K::FlConflict,
                        &[&attempt, into, &files.join(", ")],
                    )),
                    None if v["nothing"] == true => {
                        self.notice(i18n::f(K::FlNothing, &[into, &attempt]));
                    }
                    None => self.notice(i18n::f(K::FlMergedNote, &[&attempt, into])),
                }
            }
            Op::Stop { .. } => {}
            Op::Clean { force } => {
                self.fleet_lost(&r.server, v);
                let kept = kept(v);
                if kept.is_empty() {
                    self.notice(i18n::f(K::FlCleaned, &[&r.fleet]));
                    self.state.fleets.list.retain(|f| {
                        f.server != r.server || f.id != r.fleet || v["fleet"]["state"] != "cleaned"
                    });
                    if self.state.fleets.list.is_empty() {
                        self.state.overlays.fleet = false;
                    }
                } else if force {
                    self.fleet_problem(kept.join(". "));
                } else {
                    self.state.confirm = Some(Confirm {
                        title: i18n::t(K::FlForceAsk).into(),
                        body: format!("{}. {}", kept.join(". "), i18n::t(K::FlForceBody)),
                        yes: i18n::t(K::FlForceYes).into(),
                        danger: true,
                    });
                    self.confirm_then = Some(Then::Fleet(Request {
                        op: Op::Clean { force: true },
                        ..r
                    }));
                }
            }
        }
        self.redraw();
    }

    /// Unmerged work was removed: how to get it back goes to the activity list, where it stays.
    fn fleet_lost(&mut self, server: &str, v: &Value) {
        for (attempt, how) in recoverable(v) {
            let item = ActivityItem {
                at: self.state.now,
                server: server.to_owned(),
                pane: None,
                title: i18n::f(K::FlLost, &[&attempt]),
                body: i18n::f(K::FlRecover, &[&how]),
                status: None,
                read: true,
                progress: None,
            };
            self.state.activity.insert(0, item);
        }
        self.state.activity.truncate(200);
    }

    /// The server refused something. Shown in the panel, or as a notice when it is closed.
    pub(crate) fn fleet_problem(&mut self, msg: String) {
        let msg = clean_text(&msg);
        if self.state.overlays.fleet {
            self.say(msg.clone());
            self.state.fleets.problem = Some(msg);
            self.redraw();
        } else {
            self.notice(msg);
        }
    }
}

/// The paths a merge stopped at.
fn conflicts(v: &Value) -> Option<Vec<String>> {
    let list = v["conflicts"].as_array()?;
    let mut out: Vec<String> = list
        .iter()
        .filter_map(|c| c["path"].as_str())
        .take(5)
        .map(clean_text)
        .collect();
    if list.len() > out.len() {
        out.push("…".into());
    }
    Some(out)
}

/// The attempts that `fleet.clean` removed with unmerged work, and the command that brings the
/// work back.
fn recoverable(v: &Value) -> Vec<(String, String)> {
    let repo = v["fleet"]["repo"].as_str().unwrap_or(".");
    let list = v["removed"].as_array().into_iter().flatten();
    list.filter_map(|r| {
        let name = clean_text(r["attempt"].as_str()?);
        let commit = clean_text(r["recover"].as_str()?);
        let repo = clean_text(&lb_common::open::shell_quote(repo));
        let how = format!("git -C {repo} branch {name} {commit}");
        Some((name, how))
    })
    .collect()
}

/// "claude-2: 1 uncommitted file", for what `fleet.clean` did not remove.
fn kept(v: &Value) -> Vec<String> {
    v["kept"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|k| {
            let s = |f: &str| clean_text(k[f].as_str().unwrap_or(""));
            format!("{}: {}", s("attempt"), s("reason"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_text() {
        let v = json!({ "conflicts": [{ "path": "a\u{1b}[2J.rs", "kind": "contents" }] });
        assert_eq!(conflicts(&v).unwrap().len(), 1);
        assert!(!conflicts(&v).unwrap()[0].contains('\u{1b}'));
        let many: Vec<Value> = (0..9).map(|i| json!({ "path": format!("f{i}") })).collect();
        let l = conflicts(&json!({ "conflicts": many })).unwrap();
        assert_eq!((l.len(), l[5].as_str()), (6, "…"));
        assert!(conflicts(&json!({ "merged": true, "conflicts": null })).is_none());
        let v = json!({ "kept": [{ "attempt": "claude-2", "reason": "it is running" }] });
        assert_eq!(kept(&v), ["claude-2: it is running"]);
        assert!(kept(&json!({ "removed": [] })).is_empty());
        let v = json!({
            "fleet": { "repo": "/my repo" },
            "removed": [
                { "attempt": "codex-1", "branch": "lb/f-codex-1" },
                { "attempt": "claude-2", "recover": "0123abc" },
            ],
        });
        let want = "git -C '/my repo' branch claude-2 0123abc";
        assert_eq!(recoverable(&v), [("claude-2".into(), want.into())]);
    }
}
