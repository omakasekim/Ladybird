//! Agent awareness in the GUI core (v0.6, docs/attention.md): `pane.attention` events, acking
//! the pane the user is looking at, the agents overview's last lines (`attention.list`, only
//! while the overview is open) and the opt-in gate for desktop notifications.

use super::{App, Pending};
use lb_proto::model::Attention;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Same pane acked again within this window is skipped (stale state.changed in flight).
const ACK_DEDUPE: Duration = Duration::from_millis(500);
/// The overview refreshes its last lines at most this often.
const LINES_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct AttnState {
    last_ack: Option<(String, String, Instant)>,
    lines_at: Option<Instant>,
    overview_was_open: bool,
}

/// Whether a pane has marks that looking at it clears.
pub(crate) fn ackable(a: &Attention) -> bool {
    a.unread || a.bell || a.finished.is_some()
}

impl App {
    /// `pane.attention {pane, attention}`.
    pub(crate) fn attention_event(&mut self, server: &str, data: &Value) {
        let Some(pane) = data.get("pane").and_then(Value::as_str) else {
            return;
        };
        let Some(a) = data
            .get("attention")
            .cloned()
            .and_then(|v| serde_json::from_value::<Attention>(v).ok())
        else {
            return;
        };
        if let Some(sv) = self.state.servers.get_mut(server)
            && let Some(p) = sv.panes.get_mut(pane)
        {
            p.attention = a;
        }
        self.after_attention();
        self.redraw();
    }

    /// After any model change: ack the focused pane, keep the overview's lines and the Dock's number
    /// fresh.
    pub(crate) fn after_attention(&mut self) {
        self.ack_focused();
        self.update_badge();
        self.refresh_agent_lines(false);
    }

    /// The user is looking at the focused pane (window focused): clear its unread / bell /
    /// finished marks on the server, and locally right away.
    pub(crate) fn ack_focused(&mut self) {
        if !self.focused_window {
            return;
        }
        let Some(f) = self.state.focus.clone() else {
            return;
        };
        let Some(p) = self
            .state
            .servers
            .get_mut(&f.server)
            .and_then(|sv| sv.panes.get_mut(&f.pane))
        else {
            return;
        };
        if !ackable(&p.attention) {
            return;
        }
        p.attention.unread = false;
        p.attention.bell = false;
        p.attention.finished = None;
        self.update_badge();
        let now = Instant::now();
        if let Some((s, id, at)) = &self.attn.last_ack
            && *s == f.server
            && *id == f.pane
            && now.saturating_duration_since(*at) < ACK_DEDUPE
        {
            return;
        }
        self.attn.last_ack = Some((f.server.clone(), f.pane.clone(), now));
        let id = self
            .net
            .call(&f.server, "attention.ack", json!({ "target": f.pane }));
        self.calls.insert(id, Pending::Quiet);
    }

    /// Ask every online server for its agents' last lines while the overview is open
    /// (`force`: it just opened). Nothing is requested while it is closed.
    pub(crate) fn refresh_agent_lines(&mut self, force: bool) {
        let open = self.state.overlays.agents;
        let opened = open && !self.attn.overview_was_open;
        self.attn.overview_was_open = open;
        if !open {
            return;
        }
        let now = Instant::now();
        if !(force || opened)
            && self
                .attn
                .lines_at
                .is_some_and(|t| now.saturating_duration_since(t) < LINES_EVERY)
        {
            return;
        }
        self.attn.lines_at = Some(now);
        let servers: Vec<String> = self
            .state
            .servers
            .values()
            .filter(|s| s.conn == crate::model::Conn::Online)
            .filter(|s| s.panes.values().any(|p| p.agent.is_some()))
            .map(|s| s.id.clone())
            .collect();
        for s in servers {
            let id = self
                .net
                .call(&s, "attention.list", json!({ "agents": true }));
            self.calls.insert(id, Pending::AgentLines);
        }
    }

    /// `attention.list` result: store each agent pane's last line.
    pub(crate) fn agent_lines(&mut self, server: &str, v: &Value) {
        self.state.agent_lines.retain(|(s, _), _| s != server);
        for row in v
            .get("panes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(p), Some(l)) = (
                row.get("pane").and_then(Value::as_str),
                row.get("last_line").and_then(Value::as_str),
            ) {
                self.state
                    .agent_lines
                    .insert((server.to_string(), p.to_string()), l.to_string());
            }
        }
        self.redraw();
    }

    /// Desktop notifications only when the user opted in (`notifications = true`, off by
    /// default; docs/attention.md). In-app activity and badges do not depend on it.
    pub(crate) fn os_notifications_on(&self) -> bool {
        self.state
            .config
            .as_ref()
            .and_then(|c| c.settings.get("notifications"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ackable_marks() {
        let mut a = Attention::default();
        assert!(!ackable(&a));
        a.need = Some(lb_proto::model::Need::Approval);
        assert!(!ackable(&a), "a question stays until answered");
        a.unread = true;
        assert!(ackable(&a));
        a.unread = false;
        a.finished = Some(0);
        assert!(ackable(&a));
    }
}
