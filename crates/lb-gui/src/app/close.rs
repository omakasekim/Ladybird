//! Closing things without losing work: closes that can be undone, the question before closing
//! something that is still working (setting `confirm_close_running`), and quitting.
//!
//! A close asks the server to keep the panes for `undo_close_s` seconds (docs/sessions.md
//! "Undo a close"). The answer carries an id only when the server can do that; the notice with
//! "Undo" appears only then, so an older server never promises what it cannot do.

use std::time::{Duration, Instant};

use lb_proto::model::{StatusState, Tab};
use serde_json::{Value, json};

use super::{App, Pending};
use crate::chrome::data;
use crate::i18n::{self, K};
use crate::model::{AppState, Confirm, Focus, ServerId};

/// What happens when the open question is answered with yes.
pub(crate) enum Then {
    Close(Close),
    Fleet(super::fleet::Request),
    Quit,
}

/// One close: the request, what it is called on screen, and the question before it.
pub(crate) struct Close {
    server: ServerId,
    method: &'static str,
    params: Value,
    name: String,
    ask: K,
}

/// A close that can still be undone.
pub(crate) struct Undoable {
    server: ServerId,
    id: String,
    until: Instant,
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn busy(s: StatusState) -> bool {
    matches!(s, StatusState::Working | StatusState::Waiting)
}

/// The request for a close, and whether something in it is still working.
fn closing(st: &AppState, name: &str, args: &Value) -> Option<(Close, bool)> {
    let focus = st.focus.as_ref();
    let server = text(args, "server").or_else(|| focus.map(|f| f.server.clone()))?;
    let sv = st.servers.get(&server)?;
    let tab_busy = |t: &Tab| {
        let mut any = false;
        data::for_each_pane(&t.layout, &mut |id| {
            any |= sv.panes.get(id).is_some_and(|p| busy(p.status.state));
        });
        any
    };
    let (method, params, name, working, ask) = match name {
        "pane.close" => {
            let id = text(args, "pane").or_else(|| focus.map(|f| f.pane.clone()))?;
            let p = sv.panes.get(&id)?;
            let name = data::pane_name(p).to_owned();
            (
                "pane.close",
                json!({ "target": id }),
                name,
                busy(p.status.state),
                K::ClosePaneAsk,
            )
        }
        "tab.close" => {
            let id = text(args, "tab").or_else(|| focus.map(|f| f.tab.clone()))?;
            let t = sv
                .sessions
                .iter()
                .flat_map(|s| &s.tabs)
                .find(|t| t.id == id)?;
            let name = data::tab_title(t, sv).to_owned();
            (
                "tab.close",
                json!({ "tab": id }),
                name,
                tab_busy(t),
                K::CloseTabAsk,
            )
        }
        _ => {
            let id = text(args, "session").or_else(|| focus.map(|f| f.session.clone()))?;
            let s = sv.sessions.iter().find(|s| s.id == id)?;
            let working = s.tabs.iter().any(tab_busy);
            let name = s.name.clone();
            (
                "session.kill",
                json!({ "session": id }),
                name,
                working,
                K::CloseSessionAsk,
            )
        }
    };
    Some((
        Close {
            server,
            method,
            params,
            name,
            ask,
        },
        working,
    ))
}

impl App {
    /// `pane.close`, `tab.close`, `session.close`: the focused one, or the one in `args`
    /// (`server` and `pane` / `tab` / `session`).
    pub(crate) fn close_action(&mut self, name: &str, args: &Value) {
        let Some((c, working)) = closing(&self.state, name, args) else {
            return;
        };
        if working && self.setting_on("confirm_close_running", false) {
            self.state.confirm = Some(Confirm {
                title: i18n::f(c.ask, &[&c.name]),
                body: i18n::t(K::CloseAskBody).into(),
                yes: i18n::t(K::Close).into(),
                danger: true,
            });
            self.confirm_then = Some(Then::Close(c));
        } else {
            self.close_now(c);
        }
        self.redraw();
    }

    fn close_now(&mut self, mut c: Close) {
        let keep = self
            .setting("undo_close_s")
            .and_then(Value::as_u64)
            .unwrap_or(8);
        if keep > 0 {
            c.params["undo_s"] = json!(keep);
        }
        let id = self.net.call(&c.server, c.method, c.params);
        let (name, undo) = (c.name, false);
        self.calls.insert(id, Pending::Close { name, undo });
    }

    /// The server closed something and said whether it can bring it back. `undo`: that was asked for
    /// meanwhile.
    pub(crate) fn closed(&mut self, server: &str, name: &str, undo: bool, v: &Value) {
        let Some(id) = text(v, "undo") else {
            if undo {
                self.notice(i18n::t(K::UndoGone).into());
            }
            return;
        };
        if undo {
            return self.bring_back(server, &id);
        }
        let secs = v.get("undo_s").and_then(Value::as_f64).unwrap_or(8.0);
        let now = Instant::now();
        self.undo.retain(|u| u.until > now);
        self.undo.push(Undoable {
            server: server.to_owned(),
            id,
            until: now + Duration::from_secs_f64(secs.clamp(0.0, 600.0)),
        });
        let msg = i18n::f(K::Closed, &[name]);
        let mut said = format!("{msg}. {}", i18n::t(K::ActUndoClose));
        if let Some(k) = data::binding_for(&self.state, "close.undo", &Value::Null) {
            said.push_str(": ");
            data::format_keys(k, &mut said);
        }
        self.say(said);
        self.chrome.toast.undo(msg, secs);
        self.redraw();
    }

    /// `close.undo`: brings back the last thing closed here. If the server has not answered that close
    /// yet, on a slow connection, it comes back with the answer.
    pub(crate) fn undo_close(&mut self) {
        let closing = self.calls.iter_mut().filter_map(|(id, p)| match p {
            Pending::Close { undo, .. } if !*undo => Some((*id, undo)),
            _ => None,
        });
        if let Some((_, undo)) = closing.max_by_key(|(id, _)| *id) {
            *undo = true;
            return;
        }
        let now = Instant::now();
        self.undo.retain(|u| u.until > now);
        match self.undo.pop() {
            Some(u) => self.bring_back(&u.server, &u.id),
            None => self.notice(i18n::t(K::UndoGone).into()),
        }
    }

    fn bring_back(&mut self, server: &str, id: &str) {
        let id = self.net.call(server, "close.undo", json!({ "undo": id }));
        self.calls.insert(id, Pending::Undo(self.moves));
        self.chrome.toast.hide();
    }

    /// `close.undo` answered: go to what came back.
    pub(crate) fn reopened(&mut self, server: &str, v: &Value) {
        if let (Some(session), Some(tab)) = (text(v, "session"), text(v, "tab")) {
            self.state.focus = Some(Focus {
                server: server.to_owned(),
                session,
                tab,
                pane: text(v, "pane").unwrap_or_default(),
            });
            self.layout_tab = None;
            self.redraw();
        }
    }

    /// A short notice at the bottom of the window, also read out by a screen reader.
    pub(crate) fn notice(&mut self, msg: String) {
        self.say(msg.clone());
        self.chrome.toast.note(msg);
        self.redraw();
    }

    /// Answer to the open question.
    pub(crate) fn confirmed(&mut self, yes: bool) {
        self.state.confirm = None;
        match self.confirm_then.take() {
            Some(Then::Close(c)) if yes => self.close_now(c),
            Some(Then::Fleet(r)) if yes => self.fleet_request(r),
            Some(Then::Quit) if yes => self.quit = true,
            _ => {}
        }
        self.redraw();
    }

    /// Quit, or ask first when a paste or an upload would be cut off. Sessions live in the
    /// server and keep running.
    pub(crate) fn request_quit(&mut self) {
        let unfinished = !self.paste_queue.is_empty()
            || self
                .calls
                .values()
                .any(|p| matches!(p, Pending::Upload { .. }));
        if !unfinished {
            self.quit = true;
            return;
        }
        self.state.confirm = Some(Confirm {
            title: i18n::t(K::QuitAsk).into(),
            body: i18n::t(K::QuitAskBody).into(),
            yes: i18n::t(K::Quit).into(),
            danger: true,
        });
        self.confirm_then = Some(Then::Quit);
        self.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::{fixture, pane};

    /// What is asked before a close, and whether anything in it still works.
    fn close(st: &AppState, name: &str, args: Value) -> (K, bool) {
        let (c, working) = closing(st, name, &args).expect("there is something to close");
        (c.ask, working)
    }

    #[test]
    fn a_failed_pane_does_not_hide_one_that_works() {
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        sv.panes
            .insert("p2".into(), pane("p2", "make", StatusState::Working, None));
        sv.panes
            .insert("p1".into(), pane("p1", "make", StatusState::Failed, None));
        let tab = json!({ "server": "local", "tab": "t1" });
        assert_eq!(close(&st, "tab.close", tab), (K::CloseTabAsk, true));
        let session = json!({ "server": "local", "session": "s1" });
        assert_eq!(
            close(&st, "session.close", session),
            (K::CloseSessionAsk, true)
        );
        let failed = json!({ "server": "local", "pane": "p1" });
        assert_eq!(close(&st, "pane.close", failed), (K::ClosePaneAsk, false));
        let ended = json!({ "server": "local", "tab": "t3" });
        assert_eq!(close(&st, "tab.close", ended), (K::CloseTabAsk, false));
    }

    #[test]
    fn a_question_is_work() {
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        sv.panes
            .insert("p2".into(), pane("p2", "zsh", StatusState::Idle, None));
        let tab = json!({ "server": "local", "tab": "t1" });
        assert_eq!(close(&st, "tab.close", tab), (K::CloseTabAsk, true));
        // A shell at rest closes without a word.
        let rest = json!({ "server": "local", "session": "s2" });
        assert_eq!(
            close(&st, "session.close", rest),
            (K::CloseSessionAsk, false)
        );
    }
}
