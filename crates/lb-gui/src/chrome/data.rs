//! Read-only helpers over `AppState` used by several chrome surfaces.

use crate::model::{AppState, Focus, ServerView};
use lb_proto::model::{Node, Pane, Session, StatusState, Tab};

/// Priority used when one status must represent several panes: the thing that most needs
/// the user's attention wins.
pub fn rank(s: StatusState) -> u8 {
    match s {
        StatusState::Failed => 4,
        StatusState::Waiting => 3,
        StatusState::Working => 2,
        StatusState::Done => 1,
        StatusState::Idle => 0,
    }
}

pub fn needs_you(s: StatusState) -> bool {
    matches!(s, StatusState::Waiting | StatusState::Failed)
}

/// Visits pane ids in layout order.
pub fn for_each_pane<'a>(n: &'a Node, f: &mut impl FnMut(&'a str)) {
    match n {
        Node::Pane { pane } => f(pane),
        Node::Split { children, .. } => {
            for c in children {
                for_each_pane(c, f);
            }
        }
    }
}

pub fn pane_count(n: &Node) -> usize {
    let mut c = 0;
    for_each_pane(n, &mut |_| c += 1);
    c
}

/// The pane a tab's dot stands for: the one that needs the user most, None when all are idle.
pub fn loudest_pane<'a>(tab: &'a Tab, sv: &'a ServerView) -> Option<&'a Pane> {
    let mut best: Option<&Pane> = None;
    let mut most = rank(StatusState::Idle);
    for_each_pane(&tab.layout, &mut |id| {
        if let Some(p) = sv.panes.get(id)
            && rank(p.status.state) > most
        {
            most = rank(p.status.state);
            best = Some(p);
        }
    });
    best
}

/// Aggregate status of a tab (highest-priority pane status).
pub fn tab_status(tab: &Tab, sv: &ServerView) -> StatusState {
    loudest_pane(tab, sv).map_or(StatusState::Idle, |p| p.status.state)
}

/// Tab title: explicit title, else its active pane's name.
pub fn tab_title<'a>(tab: &'a Tab, sv: &'a ServerView) -> &'a str {
    if !tab.title.is_empty() {
        return &tab.title;
    }
    tab.active_pane
        .as_deref()
        .and_then(|id| sv.panes.get(id))
        .map_or("shell", pane_name)
}

/// Short display name for a pane: label, else title, else the program name.
pub fn pane_name(p: &Pane) -> &str {
    if let Some(l) = p.label.as_deref().filter(|l| !l.is_empty()) {
        return l;
    }
    if !p.title.is_empty() {
        return &p.title;
    }
    p.command
        .first()
        .map(|c| c.rsplit('/').next().unwrap_or(c))
        .unwrap_or("shell")
}

/// The folder a pane is in, by its last part: what tells one "zsh" from the next.
pub fn folder(p: &Pane) -> Option<&str> {
    let cwd = p.cwd.trim_end_matches('/');
    if cwd.is_empty() {
        return None;
    }
    if std::env::var("HOME").is_ok_and(|h| h.trim_end_matches('/') == cwd) {
        return Some("~");
    }
    cwd.rsplit('/').next()
}

/// Where a pane is, to tell it from others of the same name: "api · build · main · devbox"
/// (folder, tab, session, and the server when there are several).
pub fn place(sv: &ServerView, p: &Pane, s: &Session, t: &Tab, servers: bool) -> String {
    let name = pane_name(p);
    let title = Some(tab_title(t, sv)).filter(|x| *x != name);
    let server = servers.then_some(sv.name.as_str());
    let folder = folder(p).filter(|x| *x != name && Some(*x) != title);
    let parts = [folder, title, Some(s.name.as_str()), server];
    parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

pub fn is_local(sv: &ServerView) -> bool {
    sv.url.starts_with("unix:")
}

/// Servers with the local (Unix-socket) ones first, then remotes by id.
pub fn servers(state: &AppState) -> impl Iterator<Item = &ServerView> {
    let v = &state.servers;
    v.values()
        .filter(|s| is_local(s))
        .chain(v.values().filter(|s| !is_local(s)))
}

/// The session the user is looking at.
pub fn focused_session(state: &AppState) -> Option<(&ServerView, &Session)> {
    let f = state.focus.as_ref()?;
    let sv = state.servers.get(&f.server)?;
    let s = sv.sessions.iter().find(|s| s.id == f.session)?;
    Some((sv, s))
}

/// Where a pane lives: (session, tab).
pub fn locate<'a>(sv: &'a ServerView, pane: &str) -> Option<(&'a Session, &'a Tab)> {
    for s in &sv.sessions {
        for t in &s.tabs {
            let mut hit = false;
            for_each_pane(&t.layout, &mut |id| hit |= id == pane);
            if hit {
                return Some((s, t));
            }
        }
    }
    None
}

pub fn focus_pane(sv: &ServerView, pane: &str) -> Option<Focus> {
    let (s, t) = locate(sv, pane)?;
    Some(Focus {
        server: sv.id.clone(),
        session: s.id.clone(),
        tab: t.id.clone(),
        pane: pane.to_string(),
    })
}

pub fn focus_tab(sv: &ServerView, s: &Session, t: &Tab) -> Option<Focus> {
    let pane = t.active_pane.clone().or_else(|| {
        let mut first = None;
        for_each_pane(&t.layout, &mut |id| {
            if first.is_none() {
                first = Some(id.to_string())
            }
        });
        first
    })?;
    Some(Focus {
        server: sv.id.clone(),
        session: s.id.clone(),
        tab: t.id.clone(),
        pane,
    })
}

pub fn focus_session(sv: &ServerView, s: &Session) -> Option<Focus> {
    let t = s
        .active_tab
        .as_deref()
        .and_then(|id| s.tabs.iter().find(|t| t.id == id))
        .or_else(|| s.tabs.first())?;
    focus_tab(sv, s, t)
}

/// Number of panes waiting on the user or failed, across all servers.
pub fn needs_you_count(state: &AppState) -> usize {
    state
        .servers
        .values()
        .flat_map(|sv| sv.panes.values())
        .filter(|p| needs_you(p.status.state))
        .count()
}

/// Formats a binding for this platform: macOS glyphs ("cmd+shift+p" as "⇧⌘P", "ctrl+a r" as
/// "⌃A R"), elsewhere words ("ctrl+shift+p" as "Ctrl+Shift+P", "super+d" as "Super+D").
pub fn format_keys(keys: &str, out: &mut String) {
    format_keys_for(keys, cfg!(target_os = "macos"), out);
}

pub fn format_keys_for(keys: &str, mac: bool, out: &mut String) {
    out.clear();
    for (i, chord) in keys.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut cmd = false;
        let mut key = "";
        for part in chord.split('+') {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "opt" | "option" => alt = true,
                "shift" => shift = true,
                "cmd" | "super" | "command" | "meta" => cmd = true,
                _ => key = part,
            }
        }
        if mac {
            for (on, glyph) in [(ctrl, '⌃'), (alt, '⌥'), (shift, '⇧'), (cmd, '⌘')] {
                if on {
                    out.push(glyph);
                }
            }
        } else {
            for (on, word) in [
                (ctrl, "Ctrl+"),
                (alt, "Alt+"),
                (shift, "Shift+"),
                (cmd, "Super+"),
            ] {
                if on {
                    out.push_str(word);
                }
            }
        }
        let named = match (key.to_ascii_lowercase().as_str(), mac) {
            ("enter" | "return", true) => Some("↩"),
            ("enter" | "return", false) => Some("Enter"),
            ("escape" | "esc", true) => Some("⎋"),
            ("escape" | "esc", false) => Some("Esc"),
            ("tab", true) => Some("⇥"),
            ("tab", false) => Some("Tab"),
            ("backspace", true) => Some("⌫"),
            ("backspace", false) => Some("Backspace"),
            ("delete", true) => Some("⌦"),
            ("delete", false) => Some("Del"),
            ("left", _) => Some("←"),
            ("right", _) => Some("→"),
            ("up", _) => Some("↑"),
            ("down", _) => Some("↓"),
            ("space", _) => Some("Space"),
            ("plus", _) => Some("+"),
            ("minus", _) => Some("-"),
            ("pageup", _) => Some("PgUp"),
            ("pagedown", _) => Some("PgDn"),
            _ => None,
        };
        match named {
            Some(n) => out.push_str(n),
            None => {
                for c in key.chars() {
                    out.extend(c.to_uppercase());
                }
            }
        }
    }
}

/// First binding for `action` (with no args, or matching args) in the keymap.
pub fn binding_for<'a>(
    state: &'a AppState,
    action: &str,
    args: &serde_json::Value,
) -> Option<&'a str> {
    let cfg = state.config.as_ref()?;
    cfg.keymap
        .iter()
        .find(|b| b.action == action && (b.args.is_null() || &b.args == args))
        .map(|b| b.keys.as_str())
}

/// "2m", "3h", "now".
pub fn ago(now: u64, at: u64, out: &mut String) {
    use crate::i18n::{self, K};
    use std::fmt::Write;
    out.clear();
    let d = now.saturating_sub(at);
    let (k, n) = if d < 45 {
        out.push_str(i18n::t(K::AgoNow));
        return;
    } else if d < 3600 {
        (K::AgoMinutes, (d + 30) / 60)
    } else if d < 86400 {
        (K::AgoHours, d / 3600)
    } else {
        (K::AgoDays, d / 86400)
    };
    let mut num = String::with_capacity(4);
    let _ = write!(num, "{n}");
    i18n::fmt_into(out, k, &[&num]);
}

/// "now", "2m ago".
pub fn ago_phrase(now: u64, at: u64) -> String {
    use crate::i18n::{self, K};
    let mut s = String::new();
    ago(now, at, &mut s);
    if now.saturating_sub(at) < 45 {
        s
    } else {
        i18n::f(K::AgoSuffix, &[&s])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_formatting() {
        let mut s = String::new();
        let mac = |k: &str, s: &mut String| format_keys_for(k, true, s);
        mac("cmd+shift+p", &mut s);
        assert_eq!(s, "⇧⌘P");
        mac("ctrl+a r", &mut s);
        assert_eq!(s, "⌃A R");
        mac("cmd+enter", &mut s);
        assert_eq!(s, "⌘↩");
        mac("alt+left", &mut s);
        assert_eq!(s, "⌥←");
    }

    #[test]
    fn key_formatting_linux_uses_words() {
        let mut s = String::new();
        let other = |k: &str, s: &mut String| format_keys_for(k, false, s);
        other("ctrl+shift+d", &mut s);
        assert_eq!(s, "Ctrl+Shift+D");
        other("ctrl+alt+shift+enter", &mut s);
        assert_eq!(s, "Ctrl+Alt+Shift+Enter");
        other("ctrl+a r", &mut s);
        assert_eq!(s, "Ctrl+A R");
        other("super+escape", &mut s);
        assert_eq!(s, "Super+Esc");
        other("ctrl+alt+left", &mut s);
        assert_eq!(s, "Ctrl+Alt+←");
    }

    #[test]
    fn ago_units() {
        let mut s = String::new();
        ago(1000, 990, &mut s);
        assert_eq!(s, "now");
        ago(1000, 1000 - 125, &mut s);
        assert_eq!(s, "2m");
        ago(100_000, 100_000 - 7300, &mut s);
        assert_eq!(s, "2h");
        ago(0, 50, &mut s);
        assert_eq!(s, "now");
    }

    #[test]
    fn status_priority() {
        assert!(rank(StatusState::Failed) > rank(StatusState::Waiting));
        assert!(rank(StatusState::Waiting) > rank(StatusState::Working));
        assert!(rank(StatusState::Working) > rank(StatusState::Done));
    }
}
