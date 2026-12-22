//! Server messages → AppState and pane terminals.

use std::time::Instant;

use base64::Engine as _;
use lb_proto::model::{Pane, Status, StatusState};
use lb_proto::{ConfigResult, StateSnapshot, Theme};
use lb_term::TermEvent;
use serde_json::{Value, json};

use super::{App, PaneKey, Pending};
use crate::model::{ActivityItem, Conn};
use crate::net::NetEvent;
use crate::term::PaneView;

/// A link target found on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Url(String),
    File {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

impl App {
    pub(crate) fn net_event(&mut self, ev: NetEvent) {
        if self.trace.verbose {
            match &ev {
                NetEvent::Output { .. } | NetEvent::Snapshot { .. } => {}
                NetEvent::Response { server, id, result } => {
                    eprintln!("lb-trace net {server} response {id} ok={}", result.is_ok());
                    if let Err(e) = result {
                        eprintln!("lb-trace   error {:?} {}", e.code, e.message);
                    }
                }
                other => eprintln!("lb-trace net {:?}", other),
            }
        }
        match ev {
            NetEvent::Connected { server } => {
                if let Some(sv) = self.state.servers.get_mut(&server) {
                    sv.conn = Conn::Online;
                }
                // Attachments are per connection: every view of this server must re-attach.
                self.panes.retain(|k, _| k.0 != server);
                self.attaching.retain(|k| k.0 != server);
                for (m, p) in [("conn.binary", json!({})), ("events.subscribe", json!({}))] {
                    let id = self.net.call(&server, m, p);
                    self.calls.insert(id, Pending::Ignore);
                }
                let id = self.net.call(&server, "state.get", json!({}));
                self.calls.insert(id, Pending::State);
                let id = self.net.call(&server, "config.get", json!({}));
                self.calls.insert(id, Pending::Config);
                let id = self.net.call(&server, "themes.list", json!({}));
                self.calls.insert(id, Pending::Themes);
                self.redraw();
            }
            NetEvent::Disconnected {
                server,
                reason,
                retry_in_ms,
            } => {
                if let Some(sv) = self.state.servers.get_mut(&server) {
                    if sv.conn == Conn::Online {
                        self.state.activity.insert(
                            0,
                            ActivityItem {
                                at: self.state.now,
                                server: server.clone(),
                                pane: None,
                                title: format!("{} disconnected", sv.name),
                                body: format!(
                                    "{reason} · retrying in {:.0} s",
                                    (retry_in_ms as f32 / 1000.0).ceil()
                                ),
                                status: None,
                                read: false,
                                progress: None,
                            },
                        );
                        self.state.activity.truncate(200);
                    }
                    sv.conn = Conn::Offline(reason);
                }
                self.attaching.retain(|k| k.0 != server);
                self.redraw();
            }
            NetEvent::Response { server, id, result } => {
                let pending = self.calls.remove(&id).unwrap_or(Pending::Ignore);
                match result {
                    Ok(v) => self.response(&server, pending, v),
                    Err(e) => {
                        if let Pending::Attach(k) = &pending {
                            self.attaching.remove(k);
                        }
                        if !matches!(pending, Pending::Ignore) || e.message != "offline" {
                            // Surface real failures quietly in the activity list.
                            if e.message != "offline" {
                                self.state.activity.insert(
                                    0,
                                    ActivityItem {
                                        at: self.state.now,
                                        server: server.clone(),
                                        pane: None,
                                        title: "Request failed".into(),
                                        body: e.message,
                                        status: None,
                                        read: true,
                                        progress: None,
                                    },
                                );
                                self.state.activity.truncate(200);
                            }
                        }
                    }
                }
            }
            NetEvent::Event {
                server,
                event,
                data,
            } => self.server_event(&server, &event, data),
            NetEvent::Output { server, pane, data } => {
                self.trace.out_bytes += data.len() as u64;
                self.trace.out_events += 1;
                self.output(&server, pane, &data, false)
            }
            NetEvent::Snapshot { server, pane, data } => {
                self.trace.snapshots += 1;
                self.output(&server, pane, &data, true)
            }
            NetEvent::Upload {
                server,
                id,
                name,
                sent,
                total,
                result,
            } => self.upload_event(&server, id, &name, sent, total, result),
        }
    }

    /// Drag-and-drop upload progress: one activity row per upload, updated in place; on success the
    /// server-side path is pasted into the pane the file was dropped on.
    fn upload_event(
        &mut self,
        server: &str,
        id: u64,
        name: &str,
        sent: u64,
        total: u64,
        result: Option<Result<String, String>>,
    ) {
        let title = format!("Upload {name}");
        let host = self
            .state
            .servers
            .get(server)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| server.to_string());
        let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
        let body = match &result {
            None => format!(
                "to {host} · {:.1} of {:.1} MiB ({}%)",
                mib(sent),
                mib(total),
                (sent * 100).checked_div(total).unwrap_or(0)
            ),
            Some(Ok(path)) => format!("to {host} · {:.1} MiB · {path}", mib(total)),
            Some(Err(e)) => format!("to {host} failed: {e}"),
        };
        let progress = match result {
            None if total > 0 => Some((sent as f64 / total as f64).clamp(0.0, 1.0) as f32),
            None => Some(0.0),
            Some(_) => None,
        };
        let pos = self.state.activity.iter().position(|a| {
            a.server == server && a.title == title && a.pane.as_deref() == Some("upload")
        });
        match pos {
            Some(i) => {
                self.state.activity[i].body = body;
                self.state.activity[i].progress = progress;
            }
            None => self.state.activity.insert(
                0,
                ActivityItem {
                    at: self.state.now,
                    server: server.to_string(),
                    pane: Some("upload".into()),
                    title,
                    body,
                    status: None,
                    read: false,
                    progress,
                },
            ),
        }
        self.state.activity.truncate(200);
        match result {
            Some(Ok(path)) => {
                if let Some(Pending::Upload { pane }) = self.calls.remove(&id) {
                    let q = format!("{} ", crate::term::open::shell_quote(&path));
                    self.paste_to(&pane, q.as_bytes(), true);
                }
            }
            Some(Err(e)) => {
                self.calls.remove(&id);
                self.native_notify("Upload failed", &format!("{name}: {e}"));
            }
            None => {}
        }
        self.redraw();
    }

    pub(crate) fn output(&mut self, server: &str, pane: u32, data: &[u8], reset: bool) {
        let key: PaneKey = (server.to_string(), format!("p{pane}"));
        if let Some(k) = self.trace.key_at
            && !self.trace.echoed
        {
            self.trace.echoed = true;
            eprintln!("lb-trace key->output {} us", k.elapsed().as_micros());
        }
        let Some(v) = self.panes.get_mut(&key) else {
            return;
        };
        if reset {
            v.term.reset();
            v.invalidate();
        }
        let mut evs = std::mem::take(&mut self.term_events);
        evs.clear();
        v.term.feed_into(data, &mut evs);
        for e in evs.drain(..) {
            match e {
                TermEvent::ClipboardSet(text) => self.set_clipboard(&text, true),
                TermEvent::Reply(_) => {}
                _ => {
                    if let Some(v) = self.panes.get_mut(&key) {
                        v.palette_dirty = true;
                    }
                }
            }
        }
        self.term_events = evs;
        self.redraw();
    }

    fn response(&mut self, server: &str, pending: Pending, v: Value) {
        match pending {
            Pending::State => {
                let parsed = serde_json::from_value::<StateSnapshot>(v);
                if let Err(e) = &parsed {
                    eprintln!("ladybird: bad state.get from {server}: {e}");
                }
                if let Ok(s) = parsed {
                    // A fresh local server: open a first session so the window is never empty.
                    let empty = s.sessions.is_empty();
                    self.apply_state(server, s);
                    if empty && server == super::LOCAL && !self.auto_session {
                        self.auto_session = true;
                        let id = self
                            .net
                            .call(server, "session.create", json!({ "name": "main" }));
                        self.calls.insert(id, Pending::Ignore);
                    }
                }
            }
            Pending::Config => {
                if let Ok(c) = serde_json::from_value::<ConfigResult>(v) {
                    self.apply_config(server, c);
                }
            }
            Pending::Themes => {
                if let Some(list) = v.get("themes").cloned()
                    && let Ok(themes) = serde_json::from_value::<Vec<Theme>>(list)
                {
                    if !themes.is_empty() {
                        self.state.themes = themes;
                    }
                    self.pick_theme();
                }
            }
            Pending::Attach(key) => {
                self.attaching.remove(&key);
                let pane: Option<Pane> = v
                    .get("pane")
                    .cloned()
                    .and_then(|p| serde_json::from_value(p).ok());
                let snap = v
                    .get("snapshot_b64")
                    .and_then(|s| s.as_str())
                    .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
                    .unwrap_or_default();
                let (cols, rows) = pane.as_ref().map(|p| (p.cols, p.rows)).unwrap_or((80, 24));
                let pal = lb_term::palette::Palette::from_theme(&self.state.theme);
                let mut view = PaneView::new(&key.0, &key.1, cols, rows, pal);
                if let Some(r) = &self.r {
                    let c = r.glyphs.fonts.cell;
                    view.term.set_cell_pixels(c.w as u16, c.h as u16);
                }
                view.term.feed_raw(&snap);
                view.has_snapshot = true;
                view.palette_dirty = true;
                self.panes.insert(key.clone(), view);
                // The next layout pass sizes it to our grid; when that differs from the server's
                // size a debounced pane.resize follows. Force one now so last-writer-wins
                // re-asserts our size even if the grids already match.
                self.layout_tab = None;
                self.force_resize.insert(key);
                self.redraw();
            }
            Pending::Upload { pane } => {
                if let Some(path) = v.get("path").and_then(|p| p.as_str()) {
                    let q = format!("{} ", crate::term::open::shell_quote(path));
                    self.paste_to(&pane, q.as_bytes(), true);
                }
            }
            Pending::Preview(key) => {
                let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("");
                let lines = preview_lines(text);
                self.state
                    .previews
                    .insert(format!("{}/{}", key.0, key.1), lines);
                self.redraw();
            }
            Pending::Ignore => {}
        }
    }

    pub(crate) fn apply_state(&mut self, server: &str, s: StateSnapshot) {
        if let Some(sv) = self.state.servers.get_mut(server) {
            sv.sessions = s.sessions;
            sv.panes = s.panes;
        }
        self.fix_focus();
        self.update_badge();
        self.layout_tab = None;
        self.redraw();
    }

    fn apply_config(&mut self, server: &str, c: ConfigResult) {
        // The local server's config drives the GUI; remote configs only add actions.
        // Never adopt a remote server's config (open_handler, keymap, settings), even when it
        // arrives before the local one or no local server exists (docs/SECURITY.md).
        if server != super::LOCAL {
            return;
        }
        self.config_from_server = true;
        let mut c = c;
        self.keys.load(Some(&c));
        // The chrome shows key hints from the effective (defaults + user) keymap.
        c.keymap = self.keys.effective();
        self.state.status_bar = c
            .settings
            .get("status_bar")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let size_changed = (c.font.size - self.base_font).abs() > 0.01;
        let family_changed = self.state.config.as_ref().is_none_or(|old| {
            old.font.family != c.font.family
                || old.settings.get("font_fallback") != c.settings.get("font_fallback")
        });
        let _ = Instant::now;
        if c.font.size > 0.0 {
            self.base_font = c.font.size;
            if size_changed {
                self.state.font_size = c.font.size;
            }
        }
        self.state.config = Some(c);
        self.pick_theme();
        if size_changed || family_changed {
            self.reload_fonts();
        }
        #[cfg(target_os = "macos")]
        self.install_menu();
        self.redraw();
    }

    pub(crate) fn pick_theme(&mut self) {
        let name = self
            .state
            .config
            .as_ref()
            .map(|c| crate::theme::effective_theme_name(c, self.system_dark))
            .unwrap_or_default();
        let found = self
            .state
            .themes
            .iter()
            .find(|t| t.name == name)
            .cloned()
            .or_else(|| crate::theme::builtin().into_iter().find(|t| t.name == name));
        if let Some(t) = found
            && t != self.state.theme
        {
            self.set_theme(t);
        }
    }

    pub(crate) fn set_theme(&mut self, t: Theme) {
        self.state.theme = t;
        let pal = lb_term::palette::Palette::from_theme(&self.state.theme);
        let mut qc = lb_term::QueryColors {
            fg: pal.fg,
            bg: pal.bg,
            cursor: pal.cursor,
            ansi: [[0; 3]; 16],
        };
        qc.ansi.copy_from_slice(&pal.colors[..16]);
        for v in self.panes.values_mut() {
            v.set_palette(pal.clone());
            v.term.set_query_colors(qc);
        }
        self.redraw();
    }

    fn server_event(&mut self, server: &str, event: &str, data: Value) {
        match event {
            "state.changed" => {
                let parsed = serde_json::from_value::<StateSnapshot>(data);
                if let Err(e) = &parsed {
                    eprintln!("ladybird: bad state.changed from {server}: {e}");
                }
                if let Ok(s) = parsed {
                    self.apply_state(server, s);
                }
            }
            "pane.status" => {
                let pane = data
                    .get("pane")
                    .and_then(|p| p.as_str())
                    .unwrap_or_default()
                    .to_string();
                let status: Option<Status> = data
                    .get("status")
                    .cloned()
                    .and_then(|s| serde_json::from_value(s).ok());
                if let Some(st) = status {
                    let mut title = pane.clone();
                    if let Some(sv) = self.state.servers.get_mut(server)
                        && let Some(p) = sv.panes.get_mut(&pane)
                    {
                        p.status = st.clone();
                        title = p.label.clone().unwrap_or_else(|| p.title.clone());
                    }
                    if matches!(st.state, StatusState::Waiting | StatusState::Failed) {
                        let visible = self
                            .state
                            .focus
                            .as_ref()
                            .is_some_and(|f| f.server == server)
                            && self.layout.panes.iter().any(|r| r.pane == pane);
                        let what = if st.state == StatusState::Waiting {
                            "needs you"
                        } else {
                            "failed"
                        };
                        let body = st.reason.clone().unwrap_or_default();
                        self.state.activity.insert(
                            0,
                            ActivityItem {
                                at: self.state.now,
                                server: server.to_string(),
                                pane: Some(pane.clone()),
                                title: format!("{title} {what}"),
                                body: body.clone(),
                                status: Some(st.clone()),
                                read: visible && self.focused_window,
                                progress: None,
                            },
                        );
                        self.state.activity.truncate(200);
                        if !visible || !self.focused_window {
                            self.native_notify(&format!("{title} {what}"), &body);
                        }
                    }
                    self.update_badge();
                    self.redraw();
                }
            }
            "pane.title" | "pane.cwd" | "pane.exited" => {
                let pane = data
                    .get("pane")
                    .and_then(|p| p.as_str())
                    .unwrap_or_default()
                    .to_string();
                if let Some(sv) = self.state.servers.get_mut(server)
                    && let Some(p) = sv.panes.get_mut(&pane)
                {
                    match event {
                        "pane.title" => {
                            p.title = data
                                .get("title")
                                .and_then(|t| t.as_str())
                                .unwrap_or_default()
                                .to_string()
                        }
                        "pane.cwd" => {
                            p.cwd = data
                                .get("cwd")
                                .and_then(|t| t.as_str())
                                .unwrap_or_default()
                                .to_string()
                        }
                        _ => {
                            p.exit_code = data
                                .get("exit_code")
                                .and_then(|c| c.as_i64())
                                .map(|c| c as i32)
                        }
                    }
                }
                self.redraw();
            }
            "pane.bell" => {}
            "notify" => {
                let title = data
                    .get("title")
                    .and_then(|t| t.as_str())
                    .unwrap_or("Ladybird")
                    .to_string();
                let body = data
                    .get("body")
                    .and_then(|t| t.as_str())
                    .unwrap_or_default()
                    .to_string();
                let pane = data
                    .get("pane")
                    .and_then(|t| t.as_str())
                    .map(str::to_string);
                self.state.activity.insert(
                    0,
                    ActivityItem {
                        at: self.state.now,
                        server: server.to_string(),
                        pane,
                        title: title.clone(),
                        body: body.clone(),
                        status: None,
                        read: false,
                        progress: None,
                    },
                );
                self.state.activity.truncate(200);
                self.native_notify(&title, &body);
                self.redraw();
            }
            "clipboard" => {
                // Our own mirrors come back tagged with our source id; those stop here (no loops).
                if let Some(text) = self.last_clip.incoming(&data).map(str::to_string) {
                    self.write_system_clipboard(&text);
                    let params = self.last_clip.params(&text);
                    // Mirror to the other servers (not the origin).
                    let others: Vec<String> = self
                        .state
                        .servers
                        .keys()
                        .filter(|s| s.as_str() != server)
                        .cloned()
                        .collect();
                    for s in others {
                        if self.server_online(&s) {
                            let id = self.net.call(&s, "clipboard.set", params.clone());
                            self.calls.insert(id, Pending::Ignore);
                        }
                    }
                }
            }
            "config.changed" => {
                let id = self.net.call(server, "config.get", json!({}));
                self.calls.insert(id, Pending::Config);
                let id = self.net.call(server, "themes.list", json!({}));
                self.calls.insert(id, Pending::Themes);
            }
            "ui.request" => {
                let rid = data.get("request_id").map(|r| match r {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
                if let Some(request_id) = rid {
                    self.state.ui_request = Some(crate::model::UiRequest {
                        server: server.to_string(),
                        request_id,
                        title: data
                            .get("title")
                            .and_then(|t| t.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        items: data
                            .get("items")
                            .and_then(|i| serde_json::from_value(i.clone()).ok()),
                        placeholder: data
                            .get("placeholder")
                            .and_then(|t| t.as_str())
                            .map(str::to_string),
                    });
                    self.redraw();
                }
            }
            "pane.resync" => {
                let pane = data
                    .get("pane")
                    .and_then(|p| p.as_str())
                    .unwrap_or_default();
                if let (Some(n), Some(snap)) = (
                    lb_proto::model::pane_number(pane),
                    data.get("snapshot_b64")
                        .and_then(|s| s.as_str())
                        .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()),
                ) {
                    self.output(server, n, &snap, true);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn update_badge(&mut self) {
        let n = self
            .state
            .servers
            .values()
            .flat_map(|s| s.panes.values())
            .filter(|p| p.status.state == StatusState::Waiting)
            .count();
        if n != self.badge {
            self.badge = n;
            #[cfg(target_os = "macos")]
            if let Some(mtm) = objc2::MainThreadMarker::new() {
                super::macos::set_badge(mtm, n);
            }
        }
    }

    pub(crate) fn native_notify(&self, title: &str, body: &str) {
        #[cfg(target_os = "macos")]
        {
            super::macos::notify(title, body);
            if let Some(mtm) = objc2::MainThreadMarker::new()
                && !super::macos::app_active(mtm)
            {
                super::macos::request_attention(mtm);
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        super::linux::notify(title, body);
        #[cfg(windows)]
        let _ = (title, body);
        #[cfg(not(target_os = "macos"))]
        if !self.focused_window
            && let Some(w) = &self.window
        {
            w.request_user_attention(Some(winit::window::UserAttentionType::Informational));
        }
    }

    fn write_system_clipboard(&mut self, text: &str) {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        if let Some(c) = &mut self.clipboard {
            let _ = c.set_text(text.to_string());
        }
    }

    pub(crate) fn set_clipboard(&mut self, text: &str, broadcast: bool) {
        if !self.last_clip.local(text) {
            return;
        }
        self.write_system_clipboard(text);
        if broadcast {
            let params = self.last_clip.params(text);
            let servers: Vec<String> = self
                .state
                .servers
                .keys()
                .filter(|s| s.as_str() != super::LOCAL)
                .cloned()
                .collect();
            for s in servers {
                if self.server_online(&s) {
                    let id = self.net.call(&s, "clipboard.set", params.clone());
                    self.calls.insert(id, Pending::Ignore);
                }
            }
        }
    }

    pub(crate) fn get_clipboard(&mut self) -> Option<String> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut().and_then(|c| c.get_text().ok())
    }
}

/// The last 3 non-empty lines of a pane capture, for the session picker (text only).
pub(crate) fn preview_lines(text: &str) -> Vec<String> {
    let mut v: Vec<String> = text
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(3)
        .map(|l| l.chars().filter(|c| !c.is_control()).take(400).collect())
        .collect();
    v.reverse();
    v
}

#[cfg(test)]
mod preview_tests {
    #[test]
    fn last_three_non_empty_lines() {
        let t = "a\nb\n\nc  \n\x1b d\n\n\n";
        assert_eq!(super::preview_lines(t), ["b", "c", " d"]);
        assert!(super::preview_lines("").is_empty());
        assert_eq!(super::preview_lines("only"), ["only"]);
    }
}
