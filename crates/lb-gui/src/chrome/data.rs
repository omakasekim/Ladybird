//! Read-only helpers over `AppState` used by several chrome surfaces.

use crate::model::{AppState, Focus, SETTLE, ServerView};
use lb_proto::model::{Need, Node, Pane, Session, StatusSource, StatusState, Tab};

/// Priority used when one state must stand for several panes: what needs the user most wins. A
/// question holds somebody up; a failure is over.
pub fn rank(s: StatusState) -> u8 {
    match s {
        StatusState::Waiting => 4,
        StatusState::Failed => 3,
        StatusState::Working => 2,
        StatusState::Done => 1,
        StatusState::Idle => 0,
    }
}

/// Something ended here (a command, the turn of an agent, output) and nobody has looked since.
fn news(p: &Pane) -> bool {
    p.attention.unread || p.attention.finished.is_some()
}

/// What the sign of a pane says. A question stands until it is answered. What has ended is told until
/// somebody has looked at the pane; after that it is a prompt like any other, whatever its last command
/// returned. A failure that a program told by itself, or that ended the pane's process, stays.
pub fn state(p: &Pane) -> StatusState {
    if p.attention.need.is_some_and(Need::asks) {
        return StatusState::Waiting;
    }
    match p.status.state {
        s @ (StatusState::Waiting | StatusState::Working) => s,
        StatusState::Failed if news(p) || p.status.source != StatusSource::Heuristic => {
            StatusState::Failed
        }
        StatusState::Done | StatusState::Idle if news(p) => StatusState::Done,
        _ => StatusState::Idle,
    }
}

/// What the sign of a pane shows: its [`state`], without work that has only just begun.
pub fn sign(sv: &ServerView, p: &Pane) -> StatusState {
    match state(p) {
        StatusState::Working if sv.began.get(&p.id).is_some_and(|t| t.elapsed() < SETTLE) => {
            if news(p) {
                StatusState::Done
            } else {
                StatusState::Idle
            }
        }
        s => s,
    }
}

/// The same in words, where there is room for them. An agent that has nothing to do says why: it is done,
/// or it failed.
pub fn state_word(p: &Pane) -> &'static str {
    crate::i18n::status(match state(p) {
        StatusState::Idle if p.agent.is_some() => p.status.state,
        s => s,
    })
}

/// The pane wants the user: it waits for an answer, or something failed in it that nobody has seen.
pub fn needs_you(p: &Pane) -> bool {
    match state(p) {
        StatusState::Waiting => true,
        StatusState::Failed => news(p) || p.status.source == StatusSource::Protocol,
        _ => false,
    }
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
            && rank(sign(sv, p)) > most
        {
            most = rank(sign(sv, p));
            best = Some(p);
        }
    });
    best
}

/// What the sign of a tab says: the state of its loudest pane.
pub fn tab_state(tab: &Tab, sv: &ServerView) -> StatusState {
    loudest_pane(tab, sv).map_or(StatusState::Idle, |p| sign(sv, p))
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

/// The home folder of whoever sits at this machine; in tests that of the sample content.
fn home() -> &'static str {
    static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        let home = if cfg!(test) {
            Some("/Users/me".to_owned())
        } else {
            std::env::var("HOME").ok()
        };
        home.unwrap_or_default().trim_end_matches('/').to_owned()
    })
}

/// "~/code/api" for a folder in `home`.
fn tilde(path: &str, home: &str) -> String {
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_owned(),
    }
}

/// A folder of `sv` as people write it. Where the homes of another machine are is not known.
pub fn short_path(sv: &ServerView, path: &str) -> String {
    tilde(path, if is_local(sv) { home() } else { "" })
}

/// The folder a pane is in, by its last part: what tells one "zsh" from the next.
pub fn folder(p: &Pane) -> Option<&str> {
    let cwd = p.cwd.trim_end_matches('/');
    if cwd.is_empty() {
        return None;
    }
    if home() == cwd {
        return Some("~");
    }
    cwd.rsplit('/').next()
}

/// Where a pane is, to tell it from others of the same name: "api · build · main · devbox"
/// (folder, tab, session, and the server when there are several). A session is often called like its
/// folder: what they share is said once.
pub fn place(sv: &ServerView, p: &Pane, s: &Session, t: &Tab, servers: bool) -> String {
    let name = pane_name(p);
    let title = Some(tab_title(t, sv)).filter(|x| *x != name);
    let server = servers.then_some(sv.name.as_str());
    let folder = folder(p).filter(|x| *x != name && Some(*x) != title);
    let session = Some(s.name.as_str()).filter(|x| Some(*x) != title && Some(*x) != folder);
    let parts = [folder, title, session, server];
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

/// A pane and where it is.
#[derive(Clone, Copy)]
pub struct At<'a> {
    pub sv: &'a ServerView,
    pub session: &'a Session,
    pub tab: &'a Tab,
    pub pane: &'a Pane,
}

impl At<'_> {
    pub fn focus(&self) -> Focus {
        Focus {
            server: self.sv.id.clone(),
            session: self.session.id.clone(),
            tab: self.tab.id.clone(),
            pane: self.pane.id.clone(),
        }
    }

    pub fn is(&self, f: &Focus) -> bool {
        self.sv.id == f.server && self.pane.id == f.pane
    }
}

/// Every pane as the sidebar has them: this machine first, then sessions, tabs, and the order in a
/// tab.
pub fn panes(state: &AppState) -> Vec<At<'_>> {
    let mut all = Vec::new();
    for sv in servers(state) {
        for session in &sv.sessions {
            for tab in &session.tabs {
                for_each_pane(&tab.layout, &mut |id| {
                    if let Some(pane) = sv.panes.get(id) {
                        all.push(At {
                            sv,
                            session,
                            tab,
                            pane,
                        });
                    }
                });
            }
        }
    }
    all
}

/// Whatever needs the user: the questions, then the failures nobody has seen, each in the order of
/// [`panes`]. The badge counts them, the sidebar lists them, and `agents.next` goes through them.
pub fn needing(state: &AppState) -> Vec<At<'_>> {
    let mut v: Vec<At> = panes(state)
        .into_iter()
        .filter(|a| needs_you(a.pane))
        .collect();
    v.sort_by_key(|a| self::state(a.pane) != StatusState::Waiting);
    v
}

pub fn needs_you_count(state: &AppState) -> usize {
    state
        .servers
        .values()
        .flat_map(|sv| sv.panes.values())
        .filter(|p| needs_you(p))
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
    use crate::chrome::testing::{fixture, pane};
    use lb_proto::model::{Agent, Status};
    use std::time::Instant;

    /// `ls` is over before anybody could read a sign for it. Work that goes on has one, and it does
    /// not blink where one thing follows another.
    #[test]
    fn work_of_a_moment_has_no_sign() {
        use StatusState::*;
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        let status = |state| Status {
            state,
            reason: None,
            since: 0,
            source: StatusSource::Heuristic,
        };
        let shown = |sv: &ServerView, id: &str| {
            let (_, tab) = locate(sv, id).unwrap();
            (sign(sv, &sv.panes[id]), tab_state(tab, sv))
        };
        // Ahead of the clock: it does not matter how long this test takes.
        let now = Instant::now() + 20 * SETTLE;
        assert_eq!(shown(sv, "p5"), (Idle, Idle));
        assert!(sv.set_status("p5", status(Working), now), "due later");
        assert_eq!(shown(sv, "p5"), (Idle, Idle));
        assert_eq!(state(&sv.panes["p5"]), Working, "what it does is known");
        assert!(!sv.set_status("p5", status(Idle), now));
        assert_eq!((shown(sv, "p5"), sv.began.len()), ((Idle, Idle), 0));
        // It goes on, whatever else is told meanwhile.
        let then = Instant::now().checked_sub(SETTLE).unwrap();
        assert!(sv.set_status("p5", status(Working), then));
        let same = sv.panes.clone();
        assert!(!sv.set_panes(same, now));
        assert_eq!(shown(sv, "p5"), (Working, Working));
        // The same out of a snapshot, and there for one that was not known before.
        let mut next = sv.panes.clone();
        for (id, state) in [("p5", Done), ("p3", Idle)] {
            next.get_mut(id).unwrap().status = status(state);
        }
        assert!(!sv.set_panes(next.clone(), now));
        next.get_mut("p3").unwrap().status = status(Working);
        next.insert("p9".into(), pane("p9", "make", Working, None));
        assert!(sv.set_panes(next, now));
        assert_eq!(shown(sv, "p3"), (Idle, Idle));
        assert_eq!(sign(sv, &sv.panes["p9"]), Working);
        // Answered: it goes on without a break.
        sv.panes.get_mut("p1").unwrap().attention = Default::default();
        assert!(!sv.set_status("p1", status(Working), now));
        assert_eq!(sign(sv, &sv.panes["p1"]), Working);
        // News of the last command stay until it is clear that there is more.
        let p = sv.panes.get_mut("p5").unwrap();
        p.attention.unread = true;
        assert!(sv.set_status("p5", status(Working), now));
        assert_eq!(shown(sv, "p5"), (Done, Done));
        // A pane that is gone leaves nothing behind.
        assert!(!sv.set_panes(Default::default(), now));
        assert!(sv.began.is_empty());
    }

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
    fn a_home_folder_is_a_tilde_only_as_a_whole() {
        assert_eq!(tilde("/Users/me/code", "/Users/me"), "~/code");
        assert_eq!(tilde("/Users/me", "/Users/me"), "~");
        assert_eq!(tilde("/Users/meow", "/Users/me"), "/Users/meow");
        assert_eq!(tilde("/x", ""), "/x");
        let st = fixture();
        assert_eq!(short_path(&st.servers["local"], "/Users/me/a"), "~/a");
        // Somebody else's machine.
        assert_eq!(
            short_path(&st.servers["build"], "/Users/me/a"),
            "/Users/me/a"
        );
    }

    #[test]
    fn a_place_says_a_word_once() {
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        let at = |sv: &ServerView, servers: bool| {
            let (s, t) = locate(sv, "p5").unwrap();
            place(sv, &sv.panes["p5"], s, t, servers)
        };
        let set = |sv: &mut ServerView, cwd: &str, tab: &str| {
            let p = sv.panes.get_mut("p5").unwrap();
            (p.title, p.cwd) = ("make site".into(), cwd.into());
            sv.sessions[1].tabs[0].title = tab.into();
        };
        set(sv, "/Users/me/drafts", "build");
        assert_eq!(at(sv, true), "drafts · build · notes · this Mac");
        // The session is called like the folder, like the tab, or all three alike.
        set(sv, "/Users/me/notes", "build");
        assert_eq!(at(sv, true), "notes · build · this Mac");
        set(sv, "/Users/me/drafts", "notes");
        assert_eq!(at(sv, true), "drafts · notes · this Mac");
        set(sv, "/Users/me/notes", "notes");
        assert_eq!(at(sv, true), "notes · this Mac");
        assert_eq!(at(sv, false), "notes");
        // What the pane's own name says already stands beside it, but the line is never empty.
        set(sv, "/Users/me/notes", "");
        sv.panes.get_mut("p5").unwrap().title = "notes".into();
        assert_eq!(at(sv, false), "notes");
    }

    #[test]
    fn status_priority() {
        assert!(rank(StatusState::Waiting) > rank(StatusState::Failed));
        assert!(rank(StatusState::Failed) > rank(StatusState::Working));
        assert!(rank(StatusState::Working) > rank(StatusState::Done));
    }

    /// A shell whose last command failed is news until somebody looks, and an ordinary prompt afterwards.
    #[test]
    fn what_a_command_left_behind_is_told_once() {
        use StatusState::*;
        let mut p = pane("p1", "zsh", Failed, None);
        p.attention.unread = true;
        p.attention.finished = Some(1);
        assert_eq!((state(&p), needs_you(&p)), (Failed, true));
        p.attention = Default::default();
        assert_eq!((state(&p), needs_you(&p)), (Idle, false));
        // The same with a command that worked, and with output of a shell that does not say when one ends.
        for s in [Done, Idle] {
            p.status.state = s;
            assert_eq!(state(&p), Idle);
            p.attention.unread = true;
            assert_eq!((state(&p), needs_you(&p)), (Done, false));
            p.attention = Default::default();
        }
    }

    /// What a program says of itself, and the end of the pane's process, are more than the news of a
    /// moment.
    #[test]
    fn a_told_failure_and_a_dead_process_stay() {
        use StatusState::*;
        let mut p = pane("p1", "deploy", Failed, None);
        p.attention = Default::default();
        p.status.source = StatusSource::Protocol;
        assert_eq!((state(&p), needs_you(&p)), (Failed, true));
        p.status.source = StatusSource::Exit;
        assert_eq!((state(&p), needs_you(&p)), (Failed, false));
        p.attention.finished = Some(1);
        assert!(needs_you(&p), "until it was seen");
    }

    #[test]
    fn a_prompt_for_input_waits_like_an_agent_does() {
        use StatusState::*;
        // "Password:" of a running command.
        let mut p = pane("p1", "sudo", Working, None);
        p.attention.need = Some(Need::Input);
        assert_eq!((state(&p), needs_you(&p)), (Waiting, true));
        // A long quiet, or an idle prompt, asks for nothing.
        for (s, need) in [(Working, Need::Stalled), (Idle, Need::Prompt)] {
            p.status.state = s;
            p.attention.need = Some(need);
            assert_eq!((state(&p), needs_you(&p)), (s, false));
        }
    }

    /// An agent that is done is quiet once seen, but whoever reads its line learns that it is done.
    #[test]
    fn an_agent_says_in_words_why_it_is_quiet() {
        let mut p = pane("p1", "claude", StatusState::Done, Some(Agent::Claude));
        assert_eq!(state(&p), StatusState::Done);
        p.attention = Default::default();
        assert_eq!(state(&p), StatusState::Idle);
        assert_eq!(state_word(&p), "done");
        p.agent = None;
        assert_eq!(state_word(&p), "idle");
    }

    #[test]
    fn questions_come_before_failures_in_the_order_of_the_sidebar() {
        let mut st = fixture();
        let sv = st.servers.get_mut("local").unwrap();
        // p3 stands before p4 in its session and fails too, p5 waits in the last tab.
        for (id, s) in [
            ("p3", StatusState::Failed),
            ("p4", StatusState::Failed),
            ("p5", StatusState::Waiting),
        ] {
            let p = sv.panes.get_mut(id).unwrap();
            p.status.state = s;
            p.attention.unread = true;
        }
        let order: Vec<_> = needing(&st).iter().map(|a| a.pane.id.clone()).collect();
        assert_eq!(order, ["p1", "p5", "p3", "p4"]);
        assert_eq!(needs_you_count(&st), 4);
    }
}
