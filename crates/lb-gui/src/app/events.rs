//! Server messages → AppState and pane terminals.

use std::time::Instant;

use base64::Engine as _;
use lb_proto::model::{Pane, Status, StatusState};
use lb_proto::{ConfigResult, StateSnapshot, Theme};
use lb_term::TermEvent;
use serde_json::{Value, json};

use super::{App, PaneKey, Pending};
use crate::i18n::{self, K};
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
                // Presence is per connection: start fresh and announce ourselves.
                self.state
                    .presence
                    .insert(server.clone(), Default::default());
                let id = self
                    .net
                    .call(&server, "presence.set", json!({ "name": presence_name() }));
                self.calls.insert(id, Pending::Presence);
                let id = self.net.call(&server, "state.get", json!({}));
                self.calls.insert(id, Pending::State);
                let id = self.net.call(&server, "config.get", json!({}));
                self.calls.insert(id, Pending::Config);
                let id = self.net.call(&server, "themes.list", json!({}));
                self.calls.insert(id, Pending::Themes);
                self.domain_connected(&server);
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
                                title: i18n::f(K::Disconnected, &[&sv.name]),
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
                        if let Pending::AiContext(generation) = pending {
                            self.ai_context(generation, Err(e));
                        } else if let Pending::History(generation) = pending {
                            if generation == self.state.history.generation {
                                history_failed(&mut self.state.history, &e.message);
                                self.redraw();
                            }
                        } else if matches!(pending, Pending::Presence) {
                            // Older servers lack presence ("unknown method"): stay quiet.
                            if e.message != "offline"
                                && let Some(pr) = self.state.presence.get_mut(&server)
                            {
                                pr.unsupported = true;
                            }
                        } else if !matches!(pending, Pending::Ignore) || e.message != "offline" {
                            // Surface real failures quietly in the activity list.
                            if e.message != "offline" {
                                self.state.activity.insert(
                                    0,
                                    ActivityItem {
                                        at: self.state.now,
                                        server: server.clone(),
                                        pane: None,
                                        title: i18n::t(K::RequestFailed).into(),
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
            } => {
                self.server_event(&server, &event, data);
                self.domain_tick();
            }
            NetEvent::HostKey { server, question } => self.domain_host_key(server, question),
            NetEvent::HostKeyChanged {
                server,
                question,
                path,
                line,
            } => self.domain_host_key_changed(server, question, path, line),
            NetEvent::Passphrase { server, id, key } => self.domain_passphrase(server, id, key),
            NetEvent::SshNote { server, text } => self.domain_ssh_note(server, text),
            NetEvent::ServerMissing { server, os, arch } => self.domain_missing(server, os, arch),
            NetEvent::Output { server, pane, data } => {
                self.trace.out_bytes += data.len() as u64;
                self.trace.out_events += 1;
                self.output_owned(&server, pane, data, false)
            }
            NetEvent::Snapshot { server, pane, data } => {
                self.trace.snapshots += 1;
                self.output_owned(&server, pane, data, true)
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
                self.native_notify(i18n::t(K::UploadFailed), &format!("{name}: {e}"));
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
            // Nobody shows this pane: consumed all the same (flow-control credit).
            if let Some(a) = self.net.acker(server, pane) {
                a.consumed(data.len(), true);
            }
            return;
        };
        if reset {
            v.term.lock().reset();
            v.invalidate();
        }
        let mut evs = std::mem::take(&mut self.term_events);
        evs.clear();
        v.term.lock().feed_into(data, &mut evs);
        super::parse::ensure_ack(&self.net, server, pane, &v.term);
        v.term.ack(data.len(), true);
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
                if let Some((w, h)) = self.cell_px() {
                    view.term.lock().set_cell_pixels(w, h);
                }
                view.term.lock().feed_raw(&snap);
                // The snapshot carries no OSC 133 marks: adopt the server's command blocks.
                super::blocks::import(&mut view, &v);
                view.has_snapshot = true;
                view.palette_dirty = true;
                self.start_parser(&mut view);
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
            Pending::History(generation) => {
                if generation == self.state.history.generation {
                    history_loaded(&mut self.state.history, &v);
                    self.redraw();
                }
            }
            Pending::Presence => {
                if let Some(conn) = v.get("conn").and_then(|c| c.as_u64()) {
                    self.state
                        .presence
                        .entry(server.to_string())
                        .or_default()
                        .own = Some(conn);
                    self.redraw();
                }
            }
            Pending::AiContext(generation) => self.ai_context(generation, Ok(v)),
            Pending::Domain => self.domain_ran(server, &v),
            Pending::AgentLines => self.agent_lines(server, &v),
            Pending::Ignore => {}
        }
    }

    /// Tell the focused pane's server which pane we look at (only on change; older servers skipped).
    pub(crate) fn presence_focus(&mut self) {
        let focus = self.focused_key();
        let mut sends: Vec<(String, Option<String>)> = Vec::new();
        for (server, pr) in self.state.presence.iter_mut() {
            let want = focus
                .as_ref()
                .filter(|k| &k.0 == server)
                .map(|k| k.1.clone());
            if pr.unsupported || pr.sent_focus == want {
                continue;
            }
            pr.sent_focus = want.clone();
            sends.push((server.clone(), want));
        }
        for (server, want) in sends {
            if !self.server_online(&server) {
                continue;
            }
            let id = self
                .net
                .call(&server, "presence.set", json!({ "focus": want }));
            self.calls.insert(id, Pending::Presence);
        }
    }

    pub(crate) fn apply_state(&mut self, server: &str, s: StateSnapshot) {
        if let Some(sv) = self.state.servers.get_mut(server) {
            sv.sessions = s.sessions;
            sv.panes = s.panes;
        }
        self.fix_focus();
        self.update_badge();
        self.after_attention();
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
        // Image memory across this GUI's mirror terminals (graphics2; docs/graphics.md).
        lb_term::graphics::Budget::global().set_cap_setting(c.settings.get("graphics_max_mb"));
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
                || old.settings.get("font_features") != c.settings.get("font_features")
                || old.settings.get("font_weight") != c.settings.get("font_weight")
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
            v.term.lock().set_query_colors(qc);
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
                        let headline = i18n::f(
                            if st.state == StatusState::Waiting {
                                K::NeedsYouSuffix
                            } else {
                                K::FailedSuffix
                            },
                            &[&title],
                        );
                        let body = st.reason.clone().unwrap_or_default();
                        self.state.activity.insert(
                            0,
                            ActivityItem {
                                at: self.state.now,
                                server: server.to_string(),
                                pane: Some(pane.clone()),
                                title: headline.clone(),
                                body: body.clone(),
                                status: Some(st.clone()),
                                read: visible && self.focused_window,
                                progress: None,
                            },
                        );
                        self.state.activity.truncate(200);
                        if !visible || !self.focused_window {
                            self.native_notify(&headline, &body);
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
            "presence" => {
                let clients = crate::chrome::presence::parse_clients(&data);
                let pr = self.state.presence.entry(server.to_string()).or_default();
                if pr.clients != clients {
                    pr.clients = clients;
                    self.redraw();
                }
            }
            "pane.bell" => {}
            "pane.attention" => self.attention_event(server, &data),
            "pane.reveal" => {
                // After `lb search --jump` focused the pane: show the hit's absolute line.
                let pane = data
                    .get("pane")
                    .and_then(|p| p.as_str())
                    .unwrap_or_default();
                if let Some(line) = data.get("line").and_then(|l| l.as_i64())
                    && let Some(v) = self.panes.get_mut(&(server.to_string(), pane.to_string()))
                {
                    v.term.lock().scroll_to_abs_line(line);
                    v.invalidate();
                    self.redraw();
                }
            }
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
                // A server set to clipboard_sync = "off" never reaches the local clipboard.
                // Our own mirrors come back tagged with our source id; those stop here (no loops).
                if self.clipboard_policy(server).receives()
                    && let Some(text) = self.last_clip.incoming(&data).map(str::to_string)
                {
                    self.write_system_clipboard(&text);
                    let params = self.last_clip.params(&text);
                    // Mirror to the other servers that accept copies ("both"), not the origin.
                    for s in self.clipboard_targets(Some(server)) {
                        let id = self.net.call(&s, "clipboard.set", params.clone());
                        self.calls.insert(id, Pending::Ignore);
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
        // Opt-in only (`notifications = true`); the activity list and badges always work.
        if !self.os_notifications_on() {
            return;
        }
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
            // Only to remote servers set to clipboard_sync = "both" (docs/SECURITY.md).
            let params = self.last_clip.params(text);
            for s in self.clipboard_targets(Some(super::LOCAL)) {
                let id = self.net.call(&s, "clipboard.set", params.clone());
                self.calls.insert(id, Pending::Ignore);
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

/// Display name for presence: `LADYBIRD_NAME`, else `$USER`, else "me".
fn presence_name() -> String {
    ["LADYBIRD_NAME", "USER"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "me".into())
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

/// A `history.search` answer: `{ "entries": [...], "dropped": n }`, newest first.
pub(crate) fn history_loaded(h: &mut crate::model::HistoryView, v: &Value) {
    h.loading = false;
    h.error = None;
    h.rows = v
        .get("entries")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| serde_json::from_value(e.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    h.generation += 1;
}

/// A failed `history.search`: an older server lacks the method.
pub(crate) fn history_failed(h: &mut crate::model::HistoryView, message: &str) {
    h.loading = false;
    h.rows.clear();
    h.error = Some(if message.contains("unknown method") {
        i18n::t(K::HistoryOldServer).into()
    } else if message == "offline" {
        "Server offline".into()
    } else {
        format!("History unavailable: {message}")
    });
    h.generation += 1;
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use crate::model::HistoryView;

    #[test]
    fn history_reply_parses_entries_in_order() {
        let mut h = HistoryView {
            loading: true,
            ..Default::default()
        };
        let reply = json!({
            "entries": [
                { "id": 9, "command": "cargo test", "cwd": "/src", "exit": 1, "start": 2000,
                  "duration_ms": 12, "pane": "p1", "session": null, "host": "h", "branch": null,
                  "count": 3 },
                { "id": 4, "command": "ls", "cwd": null, "exit": null, "start": 1000,
                  "duration_ms": null, "pane": "p2", "session": "s1", "host": "h", "branch": "main" },
                { "id": "bad" }
            ],
            "dropped": 0
        });
        let g = h.generation;
        history_loaded(&mut h, &reply);
        assert!(!h.loading);
        assert!(h.generation > g);
        assert_eq!(h.rows.len(), 2, "malformed entry skipped");
        assert_eq!(h.rows[0].command, "cargo test");
        assert_eq!(h.rows[0].exit, Some(1));
        assert_eq!(h.rows[0].count, Some(3));
        assert_eq!(h.rows[1].cwd, None);
        history_loaded(&mut h, &json!({}));
        assert!(h.rows.is_empty());
    }

    #[test]
    fn history_unknown_method_gives_hint() {
        let mut h = HistoryView {
            loading: true,
            ..Default::default()
        };
        history_failed(&mut h, "unknown method history.search");
        assert!(!h.loading);
        assert_eq!(h.error.as_deref(), Some("History needs a newer server"));
    }
}
