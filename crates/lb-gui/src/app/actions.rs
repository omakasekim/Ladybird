//! Keyboard input, built-in actions, chrome intents, paste, links, hints, context copy.

use std::path::{Path, PathBuf};
use std::time::Instant;

use lb_proto::model::Direction;
use lb_term::input::{KeyAction, KeyEvent as TKeyEvent};
use serde_json::{Value, json};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use super::events::Target;
use super::lines::What;
use super::{App, PaneKey, Pending};
use crate::i18n::{self, K};
use crate::input::Outcome;
use crate::model::{
    ContextPick, ContextWhat, Focus, Intent, Overlay, PasteConfirm, SearchView, UiRequest,
};
use crate::term::SearchState;
use crate::term::{keys, open};

const PASTE_CHUNK: usize = 256 * 1024;

/// Request id of the "Rename session" prompt (answered here, not by a server).
use crate::chrome::finder::RENAME_SESSION;

use lb_term::search::escape as regex_escape;

impl App {
    pub(crate) fn key_input(&mut self, ev: &KeyEvent) {
        let base = ev.key_without_modifiers();
        let pressed = ev.state == ElementState::Pressed;
        if self.method_stays && pressed && !super::ime::is_modifier(&ev.logical_key) {
            self.passed_on(ev.physical_key);
        }
        self.key_event(keys::raw(ev, &base, self.mods));
    }

    /// The rest of a key event: everything but what only winit can make.
    pub(crate) fn key_event(&mut self, raw: keys::Raw) {
        self.key_pressed(raw);
        self.settle_typing();
    }

    fn key_pressed(&mut self, mut raw: keys::Raw) {
        // A Hangul commit can swallow the press of the key that ended it (app/ime.rs):
        // replay its release as the press.
        let down = raw.action != KeyAction::Release;
        let mut fix = std::mem::take(&mut self.ime_fix);
        // A letter that is let go after the next key went down is not the one that ended the syllable.
        let older = !down && super::ime::watch(|w| w.is_older(raw.physical));
        let replay = if older {
            None
        } else {
            fix.on_key(raw.physical, raw.logical, down, &|| self.korean())
        };
        self.ime_fix = fix;
        let bar = raw.physical == PhysicalKey::Code(KeyCode::Space);
        if bar && (down || replay.is_some()) && super::ime::watch(|w| w.spent(" ")) {
            return;
        }
        let released_with = raw.mods;
        if let Some(held) = replay {
            raw.action = KeyAction::Press;
            raw.mods = held;
        }
        let logical = raw.logical;
        let mut press = keys::press(&raw);
        if let Some(held) = replay {
            // The release tells what the key gives with the modifiers of that moment.
            press.text = if held == released_with {
                super::ime::replay_text(logical)
            } else {
                press.letter.map(String::from)
            };
        }
        // Setting `option_as_alt = false` (macOS): Option types the layout's characters.
        if cfg!(target_os = "macos")
            && press.mods.alt
            && !press.mods.ctrl
            && !press.mods.super_
            && !self.setting_on("option_as_alt", true)
            && let winit::keyboard::Key::Character(s) = logical
            && let Some(c) = s.chars().next()
        {
            press.mods.alt = false;
            press.mods.shift = false;
            press.key = Some(lb_term::input::Key::Char(c));
            press.shifted = None;
            press.base = None;
        }
        let now = Instant::now();
        self.last_input = now;
        self.blink_on = true;
        self.blink_at = now;
        let pressed = press.action != KeyAction::Release;
        // Hint mode eats letters; copy mode every key but cmd chords (app/keyboard.rs).
        if pressed && self.hints.is_some() {
            self.hint_key(&press);
            return;
        }
        let chrome_kb = self.chrome.wants_keyboard(&self.state);
        if pressed && !chrome_kb && self.copy.is_some() && self.copy_key(&press) {
            return;
        }
        if pressed && let Some(chord) = &press.chord {
            let mode = self.state.mode.clone();
            let has_mod = chord.cmd || chord.ctrl || chord.alt;
            // While typing into the chrome, only modified chords are shortcuts, and what belongs to a
            // sequence that began with one.
            if !chrome_kb
                || has_mod
                || self.keys.pending()
                || chord.key == "escape" && mode.is_some()
            {
                match self.keys.key(chord, &press.alts, mode.as_deref(), now) {
                    Outcome::Action(name, args) => {
                        if chrome_kb && (name == "paste" || name == "copy") {
                            if name == "paste"
                                && let Some(t) = self.get_clipboard()
                            {
                                self.ui_text(&t);
                            }
                            self.redraw();
                            return;
                        }
                        self.run_action(&name, args);
                        self.redraw();
                        return;
                    }
                    Outcome::Pending | Outcome::Swallow => return,
                    Outcome::None => {}
                }
            }
        }
        if chrome_kb {
            if pressed {
                if let Some(k) = press.ui.clone() {
                    self.ui_key(k);
                }
                if press.mods.super_ || press.mods.ctrl {
                    // A chord is no text.
                } else if self.chrome.takes_letters(&self.state) {
                    if let Some(c) = press.letter {
                        self.ui_text(c.encode_utf8(&mut [0; 4]));
                    }
                } else if let Some(t) = &press.text
                    && !t.chars().any(|c| c.is_control())
                {
                    self.ui_text(t);
                }
                self.redraw();
            }
            return;
        }
        // To the focused pane.
        let Some(k) = self.focused_key() else { return };
        let Some(v) = self.panes.get_mut(&k) else {
            return;
        };
        if !v.preedit.is_empty() {
            return;
        }
        let modes = v.term.lock().modes();
        // Unbound cmd chords stay out of the terminal unless the app asked for all keys.
        if press.mods.super_ && modes.kitty_flags == 0 {
            return;
        }
        let Some(key) = press.key else { return };
        // What the layout of a Mac composes with alt ("∫" for alt+b) is not typed where alt is Alt.
        let composed = cfg!(target_os = "macos") && press.mods.alt;
        let tev = TKeyEvent {
            key,
            mods: press.mods,
            action: press.action,
            text: press.text.as_deref().filter(|_| !composed),
            shifted: press.shifted,
            base_layout: press.base,
        };
        let mut out = Vec::with_capacity(16);
        if lb_term::input::encode_key(&tev, &modes, &mut out) && !out.is_empty() {
            // Only redraw now if the view itself changed; otherwise the echo draws the frame.
            // Drawing here would spend this refresh slot and delay the echo by one interval.
            let mut changed = false;
            if pressed {
                let mut t = v.term.lock();
                changed = t.display_offset() != 0 || !v.scroll.at_rest();
                t.scroll_to_bottom();
                v.scroll.stop();
                t.selection_clear();
                v.predict.input(&t, &out, now);
                // Its echo is far away: show the prediction now.
                changed |= v.predict.shown(&t).is_some();
            }
            let num = v.num;
            self.net.input(&k.0, num, &out);
            if pressed {
                self.note_key_sent(&k, now);
            }
            if self.trace.on {
                self.trace.key_at.get_or_insert(now);
            }
            if changed {
                self.redraw();
            }
        }
    }

    fn target(&self) -> Value {
        match &self.state.focus {
            Some(f) => json!(f.pane),
            None => Value::Null,
        }
    }

    pub(crate) fn call(&mut self, server: &str, method: &str, params: Value) {
        let id = self.net.call(server, method, params);
        self.calls.insert(id, Pending::Ignore);
    }

    fn call_focus(&mut self, method: &str, mut params: Value) {
        let Some(f) = self.state.focus.clone() else {
            return;
        };
        if let Some(o) = params.as_object_mut() {
            o.entry("target").or_insert(json!(f.pane));
        }
        self.call(&f.server, method, params);
    }

    pub(crate) fn run_action(&mut self, name: &str, args: Value) {
        self.waits_no_more();
        if self.trace.on {
            eprintln!("lb-trace action {name} {args}");
        }
        self.chrome.empty.used(name);
        let focus = self.state.focus.clone();
        match name {
            "split.right" | "split.below" | "split.left" | "split.above" => {
                let dir = &name[6..];
                self.call_focus("pane.split", json!({ "direction": dir }));
            }
            "pane.close" | "tab.close" | "session.close" => self.close_action(name, &args),
            "close.undo" => self.undo_close(),
            "layouts.open" | "layouts.save" => self.layouts_action(name, &args),
            "pane.zoom" => self.call_focus("pane.zoom", json!({})),
            n if n.starts_with("pane.move.") => {
                self.call_focus("pane.swap", json!({ "direction": &n[10..] }));
            }
            "pane.fork" => self.call_focus("pane.fork", json!({})),
            "pane.restart" => self.call_focus("pane.restart", json!({})),
            n if n.starts_with("pane.focus.") => {
                let dir = match &n[11..] {
                    "left" => Direction::Left,
                    "right" => Direction::Right,
                    "up" => Direction::Above,
                    _ => Direction::Below,
                };
                if let Some(f) = focus
                    && let Some(p) = crate::layout::neighbor(&self.layout, &f.pane, dir)
                {
                    self.intent(Intent::Focus(Focus { pane: p, ..f }));
                }
            }
            n if n.starts_with("pane.resize.") => {
                let dir = match &n[12..] {
                    "left" => "left",
                    "right" => "right",
                    "up" => "above",
                    _ => "below",
                };
                // Held or repeated keys accelerate; `args.amount` (e.g. the resize mode's
                // alt+arrow fine steps) is used as given.
                let now = Instant::now();
                let streak = match &self.resize_streak {
                    Some((t, a, n)) if a == name && now.duration_since(*t).as_millis() < 250 => {
                        n + 1
                    }
                    _ => 0,
                };
                self.resize_streak = Some((now, name.to_string(), streak));
                let amount = args
                    .get("amount")
                    .and_then(Value::as_f64)
                    .unwrap_or_else(|| resize_step(streak));
                self.call_focus(
                    "pane.resize_split",
                    json!({ "direction": dir, "amount": amount }),
                );
            }
            "tab.new" => {
                let Some(f) = focus else {
                    return self.open_new(None, "session.create", json!({}));
                };
                // Where you are, as a split does.
                let pane = self.state.servers.get(&f.server);
                let pane = pane.and_then(|s| s.panes.get(&f.pane));
                let mut p = json!({ "session": f.session });
                if let Some(cwd) = pane.map(|p| &p.cwd).filter(|c| !c.is_empty()) {
                    p["cwd"] = json!(cwd);
                }
                self.open_new(Some(f.server), "tab.create", p);
            }
            "tab.rename" => {
                if let Some(f) = focus {
                    self.chrome.tabbar.start_rename(&self.state, &f);
                }
            }
            "session.rename" => {
                if let Some((_, s)) = crate::chrome::data::focused_session(&self.state) {
                    self.state.ui_request = Some(UiRequest {
                        server: String::new(),
                        request_id: RENAME_SESSION.into(),
                        title: i18n::t(K::ActRenameSession).trim_end_matches('…').into(),
                        items: None,
                        placeholder: Some(s.name.clone()),
                    });
                }
            }
            "tab.next" | "tab.prev" | "tab.goto" => {
                let Some(f) = focus else { return };
                let Some(sess) = self
                    .state
                    .servers
                    .get(&f.server)
                    .and_then(|s| s.sessions.iter().find(|x| x.id == f.session))
                else {
                    return;
                };
                let n = sess.tabs.len();
                if n == 0 {
                    return;
                }
                let cur = sess.tabs.iter().position(|t| t.id == f.tab).unwrap_or(0);
                let idx = match name {
                    "tab.next" => (cur + 1) % n,
                    "tab.prev" => (cur + n - 1) % n,
                    _ => {
                        let i = args.get("index").and_then(Value::as_i64).unwrap_or(0);
                        match goto_index(i, n) {
                            Some(i) => i,
                            None => return,
                        }
                    }
                };
                let tab = sess.tabs[idx].clone();
                let pane = tab
                    .active_pane
                    .clone()
                    .or_else(|| App::first_pane(&tab.layout).map(str::to_string))
                    .unwrap_or_default();
                self.intent(Intent::Focus(Focus {
                    tab: tab.id,
                    pane,
                    ..f
                }));
            }
            "session.new" => {
                self.open_new(focus.map(|f| f.server), "session.create", json!({}));
            }
            "session.picker" => self.toggle_overlay(Overlay::Picker),
            "palette.open" => {
                self.toggle_overlay(Overlay::Palette);
                if self.state.overlays.palette {
                    self.load_palette_sources();
                }
            }
            "palette.keys" => {
                self.state.overlays.palette = true;
                self.chrome.finder.show_keys();
                self.load_palette_sources();
            }
            "activity.toggle" => self.toggle_overlay(Overlay::Activity),
            "agents.overview" => {
                self.toggle_overlay(Overlay::Agents);
                self.refresh_agent_lines(true);
            }
            "agents.next" => self.next_agent(),
            "fleet.open" => self.fleet_action(&args),
            "fleet.do" => self.fleet_do(&args),
            "settings.open" => match args.get("key").and_then(Value::as_str) {
                // From the palette: the page and row of one option.
                Some(key) => {
                    self.chrome.settings.show(key);
                    self.state.overlays.settings = true;
                }
                None => self.toggle_overlay(Overlay::Settings),
            },
            "history.open" => self.toggle_overlay(Overlay::History),
            "ai.explain" => self.ai_explain(),
            "review.open" => self.open_review(&args),
            "review.ax" => {
                if let Some(a) = crate::review::a11y::act_from(&args) {
                    for i in self.chrome.review.a11y_act(a, &self.state) {
                        self.intent(i);
                    }
                    self.review_requests();
                }
            }
            "sidebar.toggle" => self.state.sidebar_open = !self.state.sidebar_open,
            "mode.enter" => {
                self.state.mode = args
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(str::to_string)
            }
            "mode.exit" => self.state.mode = None,
            "copy" => {
                if let Some(k) = self.focused_key()
                    && let Some(t) = self
                        .panes
                        .get(&k)
                        .and_then(|v| v.term.lock().selection_text())
                {
                    self.set_clipboard(&t, true);
                }
            }
            "paste" => {
                if let Some(t) = self.get_clipboard() {
                    self.paste(t);
                }
            }
            "font.bigger" | "font.smaller" | "font.reset" => {
                let s = match name {
                    "font.bigger" => (self.state.font_size + 1.0).min(72.0),
                    "font.smaller" => (self.state.font_size - 1.0).max(6.0),
                    _ => self.base_font,
                };
                self.intent(Intent::SetFontSize(s));
            }
            "clear" => {
                if let Some(k) = self.focused_key()
                    && let Some(v) = self.panes.get_mut(&k)
                {
                    v.term.lock().clear_history();
                    v.invalidate();
                    let num = v.num;
                    // Ask the shell to redraw its prompt; the server keeps its own copy.
                    self.net.input(&k.0, num, b"\x0c");
                    self.call(&k.0, "pane.clear", json!({ "target": k.1 }));
                }
            }
            "search.open" => {
                if self.state.overlays.find_all {
                    // From all panes back to this one, with the same text.
                    self.state.overlays.find_all = false;
                    let (query, regex, case) = self.chrome.find_all.query();
                    self.chrome.search.start(&query);
                    self.find_here(query, regex, case);
                } else if self.state.search.is_some() && self.chrome.search.focused() {
                    self.find_all_open();
                } else {
                    let (query, regex, case) = self.chrome.search.query();
                    self.chrome.search.start(&query);
                    self.find_here(query, regex, case);
                }
            }
            "search.all" => {
                if self.state.overlays.find_all {
                    self.state.overlays.find_all = false;
                } else {
                    self.find_all_open();
                }
            }
            "hints.open" => self.open_quick_select(true),
            "hints.select" => self.open_quick_select(false),
            "copy_mode.open" => {
                if self.copy.is_some() {
                    self.close_copy_mode();
                } else {
                    self.open_copy_mode();
                }
            }
            // Command blocks (app/blocks.rs).
            n if n.starts_with("block.") && self.block_action(n, &args) => {}
            // Runbooks (app/runbook.rs).
            n if n.starts_with("runbook.") && self.runbook_action(n, &args) => {}
            // SSH domains (app/domains.rs).
            n if n.starts_with("domain.") && self.domain_action(n, &args) => {}
            "context.copy" => self.state.context = Some(ContextPick::Copy),
            "context.send" => self.state.context = Some(ContextPick::Send),
            "app.quit" => self.request_quit(),
            // The window's config is the local server's (apply_config), so that one reloads,
            // whichever server the focused pane is on.
            "config.reload" => {
                let id = self.net.call(super::LOCAL, "config.reload", json!({}));
                self.calls.insert(id, Pending::Reload);
            }
            "config.edit" => self.edit_config(&args),
            "welcome.open" => self.chrome.empty.ask(),
            "welcome.close" => self.chrome.empty.welcome = false,
            "server.log" => match newest_log(&self.home) {
                Some(path) => self.open_file(&path.to_string_lossy(), None, None),
                None => self.notice(i18n::t(K::EmNoLog).into()),
            },
            _ => {
                // Custom (Lua) action: runs in the server.
                let server = focus
                    .as_ref()
                    .map(|f| f.server.clone())
                    .unwrap_or_else(|| super::LOCAL.to_string());
                let ctx = match &focus {
                    Some(f) => json!({ "session": f.session, "tab": f.tab, "pane": f.pane }),
                    None => json!({}),
                };
                self.call(
                    &server,
                    "action.run",
                    json!({ "name": name, "args": args, "context": ctx }),
                );
            }
        }
        // Copy mode belongs to one pane: an action that moved focus ends it.
        if self
            .copy
            .as_ref()
            .is_some_and(|c| Some(&c.key) != self.focused_key().as_ref())
        {
            self.close_copy_mode();
        }
        let _ = self.target();
        self.redraw();
    }

    /// `config.edit`: opens init.lua (or settings.lua, `args.file`) in the user's editor. Never
    /// rewrites a file: init.lua is created only when there is none.
    fn edit_config(&mut self, args: &Value) {
        let settings = args.get("file").and_then(Value::as_str) == Some("settings.lua");
        let path = self
            .home
            .join(if settings { "settings.lua" } else { "init.lua" });
        if !settings {
            let new = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut f| {
                    std::io::Write::write_all(&mut f, b"-- Ladybird config. See docs/config.md.\n")
                });
            if let Err(e) = new
                && e.kind() != std::io::ErrorKind::AlreadyExists
            {
                self.notice(format!("{}: {e}", path.display()));
                return;
            }
        }
        self.open_file(&path.to_string_lossy(), None, None);
    }

    /// What the palette searches besides actions: SSH hosts and the layouts.
    fn load_palette_sources(&mut self) {
        // Not the hosts of whoever runs the tests.
        let hosts = if cfg!(test) {
            Vec::new()
        } else {
            lb_remote::ssh_config::SshConfig::load_user()
                .map(|c| c.aliases())
                .unwrap_or_default()
        };
        if *self.state.hosts != hosts {
            self.state.hosts = std::sync::Arc::new(hosts);
        }
        self.load_layouts();
    }

    pub(crate) fn toggle_overlay(&mut self, which: Overlay) {
        let o = &mut self.state.overlays;
        let slot = match which {
            Overlay::Palette => &mut o.palette,
            Overlay::Picker => &mut o.picker,
            Overlay::Activity => &mut o.activity,
            Overlay::Settings => &mut o.settings,
            Overlay::History => &mut o.history,
            Overlay::Review => &mut o.review,
            Overlay::Agents => &mut o.agents,
            Overlay::Layouts => &mut o.layouts,
            Overlay::Fleet => &mut o.fleet,
            Overlay::FindAll => &mut o.find_all,
        };
        *slot = !*slot;
        if matches!(which, Overlay::Layouts) && self.state.overlays.layouts {
            self.load_layouts();
        }
        if matches!(which, Overlay::History) && self.state.overlays.history {
            self.load_history();
        }
        if matches!(which, Overlay::Picker) && self.state.overlays.picker {
            self.refresh_previews();
        }
    }

    /// `review.open` (palette, sidebar agents row): toggles the review overlay. Preselects
    /// `args.target` (worktree name, label, pane id) or the focused pane's worktree.
    fn open_review(&mut self, args: &Value) {
        if self.state.overlays.review {
            self.state.overlays.review = false;
            return;
        }
        self.state.overlays.review = true;
        let remote = self.fleet_to_review(args);
        let target = args
            .get("target")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| {
                // A path on another machine names nothing here.
                let f = self.state.focus.as_ref();
                let f = f.filter(|f| f.server == super::LOCAL)?;
                let p = self.state.servers.get(&f.server)?.panes.get(&f.pane)?;
                p.lineage
                    .as_ref()?
                    .worktree
                    .as_ref()
                    .map(|w| w.path.clone())
            });
        let proxy = self.proxy.clone();
        self.chrome.review.set_runner(
            crate::review::lb_runner(),
            std::sync::Arc::new(move || {
                let _ = proxy.send_event(super::UserEvent::Review);
            }),
        );
        match remote {
            Some((fleet, attempt)) => self.chrome.review.open_from(Some(fleet), Some(attempt)),
            None => self.chrome.review.open(target),
        }
        self.review_requests();
    }

    /// Ask the focused pane's server for recent unique commands (history finder).
    fn load_history(&mut self) {
        let server = self
            .state
            .focus
            .as_ref()
            .map(|f| f.server.clone())
            .unwrap_or_else(|| super::LOCAL.to_string());
        let h = &mut self.state.history;
        h.generation += 1;
        h.rows.clear();
        h.error = None;
        h.loading = true;
        let generation = h.generation;
        let id = self.net.call(
            &server,
            "history.search",
            json!({ "limit": 1000, "unique": true }),
        );
        self.calls.insert(id, Pending::History(generation));
    }

    /// `Intent::PasteCommand`: type a history command into the focused pane. The body goes
    /// through the paste encoder (bracketed only when the pane asks for it); multi-line
    /// commands are refused unless bracketed paste is on, so no line runs by itself.
    fn paste_command(&mut self, text: &str) {
        let Some(k) = self.focused_key() else { return };
        let (body, run) = match text.strip_suffix('\r') {
            Some(b) => (b, true),
            None => (text, false),
        };
        let body = crate::model::sanitize_command(body);
        let bracketed = self
            .panes
            .get(&k)
            .is_some_and(|v| v.term.lock().modes().bracketed_paste);
        if body.contains('\n') && !bracketed {
            self.state.activity.insert(
                0,
                crate::model::ActivityItem {
                    at: self.state.now,
                    server: k.0.clone(),
                    pane: Some(k.1.clone()),
                    title: i18n::t(K::PasteRefused).into(),
                    body: i18n::t(K::PasteRefusedBody).into(),
                    status: None,
                    read: false,
                    progress: None,
                },
            );
            self.state.activity.truncate(200);
            // The list is closed; without a word here nothing seems to happen.
            self.notice(i18n::t(K::PasteRefused).into());
            return;
        }
        if !body.is_empty() {
            self.paste_to(&k, body.as_bytes(), false);
        }
        if run {
            self.paste_to(&k, b"\r", true);
        }
    }

    /// Ask every online server for the last lines of each pane (session picker previews).
    /// Runs once per picker open; answers arrive as `Pending::Preview`.
    fn refresh_previews(&mut self) {
        self.state.previews.clear();
        let mut want = Vec::new();
        for sv in self.state.servers.values() {
            if sv.conn != crate::model::Conn::Online {
                continue;
            }
            for id in sv.panes.keys() {
                want.push((sv.id.clone(), id.clone()));
            }
        }
        for (server, pane) in want.into_iter().take(256) {
            let id = self.net.call(
                &server,
                "pane.capture",
                json!({ "target": pane, "lines": 12 }),
            );
            self.calls.insert(id, Pending::Preview((server, pane)));
        }
    }

    pub(crate) fn intent(&mut self, i: Intent) {
        if self.trace.on && (self.trace.verbose || !matches!(i, Intent::RedrawIn(_))) {
            eprintln!("lb-trace intent {i:?}");
        }
        match i {
            Intent::Action { name, args } => self.run_action(&name, args),
            Intent::Call {
                server,
                method,
                params,
            } => {
                if method == "config.set" {
                    let key = params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let id = self.net.call(&server, &method, params);
                    self.calls.insert(id, Pending::ConfigSet(key));
                } else {
                    self.call(&server, &method, params);
                }
            }
            Intent::Focus(f) => {
                self.moves += 1;
                let changed_tab = self
                    .state
                    .focus
                    .as_ref()
                    .is_none_or(|o| o.tab != f.tab || o.server != f.server);
                if changed_tab {
                    let id = self
                        .net
                        .call(&f.server, "tab.focus", json!({ "tab": f.tab }));
                    self.calls.insert(id, Pending::Focus(f.clone()));
                }
                if !f.pane.is_empty() {
                    let id = self
                        .net
                        .call(&f.server, "pane.focus", json!({ "target": f.pane }));
                    self.calls.insert(id, Pending::Focus(f.clone()));
                }
                // Optimistic local update so the switch is instant.
                if let Some(sv) = self.state.servers.get_mut(&f.server)
                    && let Some(sess) = sv.sessions.iter_mut().find(|s| s.id == f.session)
                {
                    sess.active_tab = Some(f.tab.clone());
                    if let Some(t) = sess.tabs.iter_mut().find(|t| t.id == f.tab)
                        && !f.pane.is_empty()
                    {
                        t.active_pane = Some(f.pane.clone());
                    }
                }
                self.state.focus = Some(f);
                self.fix_focus();
                self.ack_focused();
                self.layout_tab = None;
            }
            Intent::SetOverlay { which, open } => {
                let o = &mut self.state.overlays;
                let was = o.picker;
                let was_history = o.history;
                match which {
                    Overlay::Palette => o.palette = open,
                    Overlay::Picker => o.picker = open,
                    Overlay::Activity => o.activity = open,
                    Overlay::Settings => o.settings = open,
                    Overlay::History => o.history = open,
                    Overlay::Review => o.review = open,
                    Overlay::Agents => o.agents = open,
                    Overlay::Layouts => o.layouts = open,
                    Overlay::Fleet => o.fleet = open,
                    Overlay::FindAll => o.find_all = open,
                }
                if !was_history && self.state.overlays.history {
                    self.load_history();
                }
                if !was && self.state.overlays.picker {
                    self.refresh_previews();
                }
                self.refresh_agent_lines(false);
            }
            Intent::ToggleSidebar => self.state.sidebar_open = !self.state.sidebar_open,
            Intent::SetTheme(name) => {
                if let Some(t) = self.find_theme(&name) {
                    self.set_theme(t);
                    if let Some(c) = &mut self.state.config {
                        c.theme = name;
                    }
                }
            }
            Intent::PreviewTheme(Some(name)) => {
                if let Some(t) = self.find_theme(&name) {
                    self.set_theme(t);
                }
            }
            Intent::PreviewTheme(None) => self.pick_theme(),
            Intent::SetFontSize(s) => {
                if (s - self.state.font_size).abs() > 0.01 {
                    self.state.font_size = s;
                    self.reload_fonts();
                }
            }
            Intent::AddServer {
                name,
                url,
                token,
                fingerprint,
            } => self.add_remote(name, url, token, fingerprint, true),
            Intent::RemoveServer(id) => {
                self.net.disconnect(&id);
                self.state.fleets.list.retain(|f| f.server != id);
                if let Some(sv) = self.state.servers.remove(&id) {
                    match id.strip_prefix("x-") {
                        // From `lb connect`: gone from servers.json too, or it is back at the
                        // next start.
                        Some(name) => self.unregister(name),
                        None => {
                            let gone = self
                                .remotes
                                .iter()
                                .position(|r| r.1 == sv.url && r.0 == sv.name);
                            if let Some(i) = gone {
                                self.remotes.remove(i);
                                self.save_remotes();
                            }
                        }
                    }
                }
                self.panes.retain(|k, _| k.0 != id);
                self.forget_views();
                self.fix_focus();
            }
            Intent::UiRespond { value } => {
                if let Some(req) = self.state.ui_request.take() {
                    if req.request_id.starts_with(crate::chrome::runbook::REQ) {
                        // The runbook picker: ours.
                        self.runbook_respond(value);
                        self.redraw();
                        return;
                    }
                    // Local surfaces only: a server's own ui.request never reaches them.
                    if req.server.is_empty() && req.request_id.starts_with(super::domains::REQ) {
                        // The domain picker and native SSH questions: ours.
                        self.domain_respond(&req.request_id, value);
                        self.redraw();
                        return;
                    }
                    if req.server.is_empty() && req.request_id == RENAME_SESSION {
                        self.rename_session(value);
                        self.redraw();
                        return;
                    }
                    if req.request_id.starts_with(super::blocks::REQ) {
                        // A block surface (menu, agent picker, confirmation): ours.
                        self.block_respond(value);
                        self.redraw();
                        return;
                    }
                    self.call(
                        &req.server,
                        "ui.respond",
                        json!({ "request_id": req.request_id, "value": value }),
                    );
                }
            }
            Intent::SshPrompt { id, accept, text } => self.ssh_prompt_answer(id, accept, &text),
            Intent::MarkActivityRead => {
                for a in &mut self.state.activity {
                    a.read = true;
                }
            }
            Intent::Redraw => self.redraw(),
            Intent::RedrawIn(secs) => {
                let t =
                    Instant::now() + std::time::Duration::from_secs_f32(secs.clamp(0.0, 3600.0));
                self.redraw_at = Some(self.redraw_at.map_or(t, |x| x.min(t)));
                // Only a later frame: no redraw now.
                return;
            }
            Intent::Search { query, regex, case } => self.search(query, regex, case),
            Intent::SearchStep(d) => self.search_step(d),
            Intent::FindAll { query, regex, case } => self.find_all_typed(query, regex, case),
            Intent::FindAllGo(to) => self.find_all_go(to),
            Intent::SearchClose => {
                self.state.search = None;
                self.search_query = None;
                for v in self.panes.values_mut() {
                    v.search = None;
                    v.blocks.search_scope = None;
                }
            }
            Intent::PasteConfirm(ok) => {
                self.state.paste_confirm = None;
                if let Some((k, text)) = self.paste_held.take()
                    && ok
                {
                    self.paste_to(&k, text.as_bytes(), false);
                }
            }
            Intent::Confirm(yes) => self.confirmed(yes),
            Intent::Layout(op) => self.layout_op(op),
            Intent::Context { what, to } => {
                self.state.context = None;
                self.context(what, to);
            }
            Intent::ContextClose => self.state.context = None,
            Intent::PasteCommand { text } => {
                self.state.overlays.history = false;
                self.paste_command(&text);
            }
            Intent::AiClose => self.ai_close(),
            Intent::AiPasteCommand { text } => self.ai_paste(&text),
        }
        self.redraw();
    }

    /// Answer to `session.rename`.
    fn rename_session(&mut self, value: Option<String>) {
        let name = value.map(|v| v.trim().to_owned()).unwrap_or_default();
        if name.is_empty() {
            return;
        }
        if let Some(f) = self.state.focus.clone() {
            let id = self.net.call(
                &f.server,
                "session.rename",
                json!({ "session": f.session, "name": name }),
            );
            self.calls.insert(id, Pending::Told);
        }
    }

    /// Takes a server out of servers.json (what `lb disconnect` does).
    fn unregister(&mut self, name: &str) {
        let done = lb_remote::registry::Registry::load(&self.home).and_then(|mut r| {
            r.remove(name);
            r.save(&self.home)
        });
        if let Err(e) = done {
            self.notice(format!("{e:#}"));
        }
    }

    // ----- paste -----

    pub(crate) fn paste(&mut self, text: String) {
        let Some(k) = self.focused_key() else { return };
        let limit = self
            .setting("paste_confirm_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(5 * 1024 * 1024) as usize;
        if text.len() > limit {
            let preview: String = text
                .chars()
                .take(200)
                .map(|c| {
                    if c.is_control() && c != '\n' && c != '\t' {
                        '·'
                    } else {
                        c
                    }
                })
                .collect();
            self.state.paste_confirm = Some(PasteConfirm {
                bytes: text.len(),
                preview,
            });
            self.paste_held = Some((k, text));
            return;
        }
        self.paste_to(&k, text.as_bytes(), false);
    }

    /// Encode (bracketed when asked) and queue in chunks so the UI never stalls.
    pub(crate) fn paste_to(&mut self, k: &PaneKey, bytes: &[u8], raw: bool) {
        let (num, modes) = match self.panes.get_mut(k) {
            Some(v) => {
                v.term.lock().scroll_to_bottom();
                v.scroll.stop();
                (v.num, Some(v.term.lock().modes()))
            }
            None => (lb_proto::model::pane_number(&k.1).unwrap_or(0), None),
        };
        let mut out = Vec::with_capacity(bytes.len() + 16);
        match (raw, modes) {
            (false, Some(m)) => lb_term::input::encode_paste(bytes, &m, &mut out),
            // Unknown modes: bracket anyway, through the encoder so an embedded end marker
            // (`ESC[201~`) cannot close the bracket early and run the rest as typed commands.
            (false, None) => lb_term::input::encode_paste(
                bytes,
                &lb_term::Modes {
                    bracketed_paste: true,
                    ..Default::default()
                },
                &mut out,
            ),
            (true, _) => out.extend_from_slice(bytes),
        }
        if out.is_empty() {
            out.extend_from_slice(bytes);
        }
        if let Some(v) = self.panes.get_mut(k) {
            v.predict.barrier(Instant::now());
        }
        for c in out.chunks(PASTE_CHUNK) {
            self.paste_queue.push_back((k.0.clone(), num, c.to_vec()));
        }
        self.pump_paste();
    }

    /// Send at most ~1 MiB per loop turn.
    pub(crate) fn pump_paste(&mut self) {
        let mut budget = 4;
        while budget > 0 {
            let Some((s, n, c)) = self.paste_queue.pop_front() else {
                break;
            };
            self.net.input(&s, n, &c);
            budget -= 1;
        }
    }

    // ----- search -----

    /// Opens the find field on the focused pane.
    fn find_here(&mut self, query: String, regex: bool, case: bool) {
        for v in self.panes.values_mut() {
            v.search = None;
            v.blocks.search_scope = None;
        }
        self.state.search = Some(SearchView {
            regex,
            case,
            ..Default::default()
        });
        self.search_query = Some((query, regex, case));
        self.search_on = None;
    }

    /// The open find field searches the pane it is drawn on: again after the focus moved, or after
    /// the pane was attached anew.
    pub(crate) fn follow_search(&mut self) {
        let (Some(sv), Some(q)) = (&self.state.search, &self.search_query) else {
            return;
        };
        let Some(k) = self.focused_key() else { return };
        let Some(v) = self.panes.get(&k) else { return };
        let here = self.search_on.as_ref() == Some(&k);
        if here && (v.search.is_some() || sv.error.is_some() || q.0.is_empty()) {
            return;
        }
        let scoped = v.blocks.search_scope.is_some();
        let (query, regex, case) = q.clone();
        for v in self.panes.values_mut() {
            v.search = None;
        }
        if let Some(sv) = &mut self.state.search {
            sv.scoped = scoped;
        }
        self.search(query, regex, case);
        self.redraw();
    }

    fn search(&mut self, query: String, regex: bool, case: bool) {
        let Some(k) = self.focused_key() else { return };
        self.search_query = Some((query.clone(), regex, case));
        let pattern = if regex {
            query.clone()
        } else {
            regex_escape(&query)
        };
        let Some(v) = self.panes.get_mut(&k) else {
            return;
        };
        self.search_on = Some(k);
        let sv = self.state.search.get_or_insert_with(SearchView::default);
        sv.regex = regex;
        sv.case = case;
        sv.current = 0;
        sv.total = 0;
        if query.is_empty() {
            v.search = None;
            sv.error = None;
            sv.busy = false;
            return;
        }
        match lb_term::search::Search::new(&pattern, Some(case)) {
            Ok(s) => {
                // `block.search`: only that block's lines.
                let s = match v.blocks.search_scope {
                    Some((a, b)) => s.within(a, b),
                    None => s,
                };
                let mut t = v.term.lock();
                let mut s = SearchState::new(s, &t);
                // First chunk now (the visible part), the rest incrementally.
                let done = s.search.step(&t, 2000);
                sv.total = s.search.count();
                sv.busy = !done;
                sv.error = None;
                // The incremental path does the same when it finishes.
                if done {
                    s.finish(&mut t);
                }
                drop(t);
                sv.current = s.current.map_or(0, |i| i + 1);
                v.search = Some(s);
            }
            Err(e) => {
                sv.error = Some(e);
                v.search = None;
            }
        }
    }

    fn search_step(&mut self, d: i32) {
        let Some(k) = self.focused_key() else { return };
        let Some(v) = self.panes.get_mut(&k) else {
            return;
        };
        let Some(s) = &mut v.search else { return };
        let at = match s.current.and_then(|i| s.search.matches().get(i).copied()) {
            Some(m) => m.start,
            None => (v.term.lock().cursor_abs_line(), 0),
        };
        s.current = s.search.nearest_from(at, d > 0);
        if let Some(m) = s.current.and_then(|i| s.search.matches().get(i).copied()) {
            super::find_all::center(&mut v.term.lock(), m.start.0);
        }
        if let Some(sv) = &mut self.state.search {
            sv.current = s.current.map_or(0, |i| i + 1);
            sv.total = s.search.count();
        }
    }

    // ----- blocks / context -----

    fn last_block_output(&self) -> Option<String> {
        let k = self.focused_key()?;
        let v = self.panes.get(&k)?;
        let t = v.term.lock();
        let b = t
            .blocks()
            .into_iter()
            .rev()
            .find(|b| b.output_end.is_some())?;
        t.block_output(b.id)
    }

    pub(super) fn context(&mut self, what: ContextWhat, to: Option<(String, String)>) {
        let Some(k) = self.focused_key() else { return };
        if what == ContextWhat::LastOutput
            && !self.output_is_here(&k, What::Context(what, to.clone()))
        {
            return;
        }
        let cwd = self
            .state
            .servers
            .get(&k.0)
            .and_then(|s| s.panes.get(&k.1))
            .map(|p| p.cwd.clone())
            .unwrap_or_default();
        let text = match what {
            ContextWhat::LastOutput => self.last_block_output().or_else(|| {
                self.panes
                    .get(&k)
                    .map(|v| v.term.lock().text(false, Some(50)))
            }),
            ContextWhat::Cwd => Some(cwd.clone()),
            ContextWhat::Selection => self.panes.get(&k).and_then(|v| {
                let sel = v.term.lock().selection_text()?;
                let header = self.selection_file_header(v, &cwd);
                Some(match header {
                    Some(h) => format!("{h}\n{sel}"),
                    None => sel,
                })
            }),
        };
        let Some(text) = text else { return };
        match to {
            None => self.set_clipboard(&text, true),
            Some((server, pane)) => {
                let key = (server, pane);
                self.paste_to(&key, text.as_bytes(), false);
            }
        }
    }

    /// `path:line-line` when the selection lies in the output of a `cat`/`bat`/`head`/`nl`
    /// of one file (line numbers counted from the block's first output line).
    fn selection_file_header(&self, v: &crate::term::PaneView, cwd: &str) -> Option<String> {
        let (a, b) = v.term.lock().selection_abs_lines()?;
        let block = v
            .term
            .lock()
            .blocks()
            .into_iter()
            .find(|bl| bl.output_start <= a && bl.output_end.is_none_or(|e| b <= e))?;
        let cmd = block.command?;
        let words = lb_term::shell_split(&cmd);
        let prog = words.first()?.rsplit('/').next()?.to_string();
        if !["cat", "bat", "batcat", "head", "nl", "less", "more"].contains(&prog.as_str()) {
            return None;
        }
        let files: Vec<&String> = words[1..].iter().filter(|w| !w.starts_with('-')).collect();
        if files.len() != 1 {
            return None;
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let path = open::resolve(files[0], cwd, &home);
        let l0 = a - block.output_start + 1;
        let l1 = b - block.output_start + 1;
        Some(format!("{path}:{l0}-{l1}"))
    }

    // ----- links and hints -----

    /// Text of a viewport row plus byte offset → column map.
    pub(crate) fn row_text_map(v: &crate::term::PaneView, row: usize) -> (String, Vec<usize>) {
        let mut s = String::new();
        let mut cols = Vec::new();
        for (c, cv) in v.term.lock().row(row).enumerate() {
            if cv.is_spacer() {
                continue;
            }
            let ch = if cv.c == '\0' { ' ' } else { cv.c };
            for _ in 0..ch.len_utf8() {
                cols.push(c);
            }
            s.push(ch);
        }
        (s, cols)
    }

    /// Links on one viewport row: (start_col, end_col, target).
    pub(crate) fn row_links(v: &crate::term::PaneView, row: usize) -> Vec<(usize, usize, Target)> {
        let (text, cols) = Self::row_text_map(v, row);
        let mut out = Vec::new();
        for l in lb_term::links::find_links(&text) {
            let (Some(&a), Some(&b)) = (
                cols.get(l.range.start),
                cols.get(l.range.end.saturating_sub(1)),
            ) else {
                continue;
            };
            let t = match l.kind {
                lb_term::links::LinkKind::Url => Target::Url(text[l.range.clone()].to_string()),
                lb_term::links::LinkKind::FilePos { path, line, col } => {
                    Target::File { path, line, col }
                }
            };
            out.push((a, b, t));
        }
        out
    }

    /// The link under a viewport cell (OSC 8 first, then detected text).
    pub(crate) fn link_at(
        &self,
        k: &PaneKey,
        row: usize,
        col: usize,
    ) -> Option<(usize, usize, Target)> {
        let v = self.panes.get(k)?;
        let t = v.term.lock();
        if let Some(uri) = t.hyperlink_at(row, col) {
            // Extent of the same hyperlink on this row.
            let mut a = col;
            while a > 0 && t.hyperlink_at(row, a - 1).as_deref() == Some(uri.as_str()) {
                a -= 1;
            }
            let mut b = col;
            while (b + 1) < t.cols() as usize
                && t.hyperlink_at(row, b + 1).as_deref() == Some(uri.as_str())
            {
                b += 1;
            }
            drop(t);
            let t = match uri.strip_prefix("file://") {
                Some(p) => {
                    let p = p.find('/').map(|i| &p[i..]).unwrap_or(p);
                    Target::File {
                        path: p.to_string(),
                        line: None,
                        col: None,
                    }
                }
                None => Target::Url(uri),
            };
            return Some((a, b, t));
        }
        drop(t);
        Self::row_links(v, row)
            .into_iter()
            .find(|(a, b, _)| col >= *a && col <= *b)
    }

    pub(crate) fn resolve_target(&self, k: &PaneKey, t: &Target) -> Target {
        match t {
            Target::File { path, line, col } => {
                let cwd = self
                    .state
                    .servers
                    .get(&k.0)
                    .and_then(|s| s.panes.get(&k.1))
                    .map(|p| p.cwd.clone())
                    .unwrap_or_default();
                let home = std::env::var("HOME").unwrap_or_default();
                Target::File {
                    path: open::resolve(path, &cwd, &home),
                    line: *line,
                    col: *col,
                }
            }
            u => u.clone(),
        }
    }

    pub(crate) fn open_target(&mut self, k: &PaneKey, t: Target) {
        let t = self.resolve_target(k, &t);
        let local = k.0 == super::LOCAL;
        match t {
            // Program output picks link targets: only safe schemes reach the opener.
            Target::Url(u) => match open::url_action(&u) {
                open::UrlAction::Open(u) => spawn_detached(&open::url_opener_argv(&u)),
                open::UrlAction::File(path) => self.open_target(
                    k,
                    Target::File {
                        path,
                        line: None,
                        col: None,
                    },
                ),
                open::UrlAction::Copy(u) => self.set_clipboard(&u, false),
            },
            Target::File { path, line, col } => {
                if !local {
                    self.set_clipboard(&path, false);
                    return;
                }
                match self.exists.get(&path) {
                    Some(true) => self.open_file(&path, line, col),
                    Some(false) => {}
                    None => {
                        let p = self.proxy.clone();
                        let path2 = path.clone();
                        // Exists-check off the UI thread (network mounts can hang).
                        std::thread::spawn(move || {
                            let ok = std::path::Path::new(&path2).exists();
                            let _ = p.send_event(super::UserEvent::Checked(path2, ok, true));
                        });
                        self.pending_open = Some((path, line, col));
                    }
                }
            }
        }
    }

    pub(crate) fn open_file(&mut self, path: &str, line: Option<u32>, col: Option<u32>) {
        let (line, col) = match self.pending_open.take() {
            Some((p, l, c)) if p == path => (l.or(line), c.or(col)),
            _ => (line, col),
        };
        let configured = self
            .state
            .config
            .as_ref()
            .and_then(|c| c.settings.get("open_handler"))
            .and_then(|v| v.as_str());
        let tpl = open::handler_template(
            configured,
            std::env::var("VISUAL").ok().as_deref(),
            std::env::var("EDITOR").ok().as_deref(),
        );
        let (is_dir, exec) = open::file_kind(path);
        if let Some(argv) = open::file_argv(&tpl, path, line, col, is_dir, exec) {
            spawn_detached(&argv);
        }
    }

    // ----- menu -----

    /// (Re)build the menu bar. Not before the first frame: startup builds it on
    /// `UserEvent::BuildMenu` right after the first present (see `App::frame`). Until then
    /// keymap bindings still work (the key engine sees every key when no menu claims it);
    /// only the fixed AppKit items are missing: Cmd+Q, Cmd+H, Cmd+Opt+H, Cmd+M, Cmd+Ctrl+F,
    /// and Cmd+, when settings.open is unbound. Later calls (locale, keymap) rebuild it.
    #[cfg(target_os = "macos")]
    pub(crate) fn install_menu(&self) {
        use super::macos::{chord_equiv, install_menu, menu_spec};
        if self.first_frame {
            return;
        }
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return;
        };
        let keys = |action: &str| {
            let seq = self.keys.keys_for(action)?;
            let [c] = seq else { return None };
            chord_equiv(&c.key, c.cmd, c.ctrl, c.alt, c.shift)
        };
        let sections = menu_spec(&keys);
        let proxy = self.proxy.clone();
        install_menu(
            mtm,
            &sections,
            Box::new(move |a: &str| {
                let _ = proxy.send_event(super::UserEvent::Menu(a.to_string()));
            }),
        );
    }

    /// A menu item was chosen. Menu key equivalents fire before the key engine sees the key,
    /// so copy/paste are routed to a focused overlay field the same way the key engine does.
    pub(crate) fn menu_action(&mut self, name: &str) {
        if self.chrome.wants_keyboard(&self.state) && (name == "paste" || name == "copy") {
            if name == "paste"
                && let Some(t) = self.get_clipboard()
            {
                self.ui_text(&t);
            }
            self.redraw();
            return;
        }
        #[cfg(target_os = "macos")]
        let args = super::macos::menu_args(name);
        #[cfg(not(target_os = "macos"))]
        let args = Value::Null;
        self.run_action(name, args);
    }
}

/// Keyboard resize step (fraction of the split) for the `streak`th repeat of the same key:
/// 2 % for a single press, growing by 1 % every 3 repeats up to 6 %, so a tap is precise and a
/// held key covers ground quickly.
pub(crate) fn resize_step(streak: u32) -> f64 {
    (0.02 + 0.01 * f64::from(streak / 3)).min(0.06)
}

/// `tab.goto`: 0 is the first tab, -1 the last, as in the docs. None when there is no such tab.
fn goto_index(i: i64, n: usize) -> Option<usize> {
    let i = if i < 0 {
        n.checked_sub(usize::try_from(i.unsigned_abs()).ok()?)?
    } else {
        usize::try_from(i).ok()?
    };
    (i < n).then_some(i)
}

fn spawn_detached(argv: &[String]) {
    // Nothing opens on the screen of whoever runs the tests.
    if cfg!(test) {
        return;
    }
    let Some((prog, args)) = argv.split_first() else {
        return;
    };
    let mut cmd = lb_common::program::command(prog);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// What the server wrote last: its own log, or the output of a start that failed before it
/// had one.
fn newest_log(home: &Path) -> Option<PathBuf> {
    [home.join("logs/ladybirdd.log"), home.join("server.log")]
        .into_iter()
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_newest_log_opens_and_the_first_run_is_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert_eq!(newest_log(home), None);
        assert!(crate::app::start::is_first(home));
        assert!(crate::app::start::is_first(&home.join("missing")));
        let start = home.join("server.log");
        std::fs::write(&start, "x").unwrap();
        assert_eq!(newest_log(home), Some(start.clone()));
        assert!(!crate::app::start::is_first(home));
        let log = home.join("logs/ladybirdd.log");
        std::fs::create_dir(home.join("logs")).unwrap();
        std::fs::write(&log, "y").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let f = std::fs::File::options().write(true).open(&start).unwrap();
        f.set_modified(old).unwrap();
        assert_eq!(newest_log(home), Some(log));
    }

    use super::{goto_index, newest_log, regex_escape};

    #[test]
    fn tab_goto_counts_from_the_end_with_negative_numbers() {
        assert_eq!(goto_index(0, 3), Some(0));
        assert_eq!(goto_index(2, 3), Some(2));
        assert_eq!(goto_index(3, 3), None);
        assert_eq!(goto_index(-1, 3), Some(2));
        assert_eq!(goto_index(-3, 3), Some(0));
        assert_eq!(goto_index(-4, 3), None);
        assert_eq!(goto_index(i64::MIN, 3), None);
    }

    #[test]
    fn resize_steps_accelerate_and_cap() {
        use super::resize_step;
        assert_eq!(resize_step(0), 0.02);
        assert_eq!(resize_step(2), 0.02);
        assert!((resize_step(3) - 0.03).abs() < 1e-9);
        assert!((resize_step(12) - 0.06).abs() < 1e-9);
        assert!((resize_step(1000) - 0.06).abs() < 1e-9);
    }

    #[test]
    fn escapes() {
        assert_eq!(regex_escape("a.b*c"), "a\\.b\\*c");
        assert_eq!(regex_escape("[x]"), "\\[x\\]");
    }
}
