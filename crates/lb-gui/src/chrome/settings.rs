//! Settings overlay. One fixed panel: sections on the left, the options of the open section on
//! the right, a search over all of them, and the server list. In a narrow window the sections
//! become one row with arrows.
//!
//! Every option of `lb_common::settings::OPTIONS` has a row (settings/rows.rs): its label, one
//! line of explanation, and a control made from its kind. A change is checked, applied at once
//! and written with the server's `config.set` to `$LADYBIRD_HOME/settings.lua` (the user's
//! init.lua is never touched). "Reset" on a changed option removes it from settings.lua.
//!
//! Keyboard: Tab / Shift+Tab and Up / Down move through the controls, Left / Right change the
//! focused one, Space or Enter activates it, Esc undoes an unfinished edit, clears the search,
//! then closes. Typing on a number starts editing it.

pub(crate) mod rows;
mod servers;

use super::Ctx;
use super::style::*;
use super::widgets::{self, ButtonKind, Edit, TextInput};
use crate::i18n::{self, K, Locale};
use crate::model::{AppState, Conn, Intent, Overlay};
use crate::theme::{parse_hex, with_alpha};
use crate::ui::{Icon, Input, Key, Rect, Weight};
use lb_common::settings::{self, Kind, Opt};
use lb_proto::model::StatusState;
use rows::{Row, Section, fmt_num, unit};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) use servers::{Field, Snap as ServersSnap, pin_mismatch};

const PANEL_W: f32 = 720.0;
const PANEL_H: f32 = 520.0;
const RAIL_W: f32 = 168.0;
/// Panels narrower than this show the sections as one row above the options.
const COMPACT_W: f32 = 560.0;
/// From the panel's edge, or from the line beside the sections, to what stands there.
const PAD: f32 = 24.0;
const COMPACT_PAD: f32 = 16.0;
/// How far a row's or a button's fill reaches beyond its text.
const OUTDENT: f32 = 12.0;
/// From the edge of the close button to the cross in it.
const CROSS_INSET: f32 = 10.0;
const NAV_ROW: f32 = 28.0;
const HEAD_H: f32 = 60.0;
const FIELD_H: f32 = 32.0;
const CTRL_H: f32 = 28.0;
const CHIP_H: f32 = 24.0;
const TOGGLE_W: f32 = 28.0;
const TOGGLE_H: f32 = 16.0;
const STEP: f32 = 28.0;
const NUM_W: f32 = 64.0;
const TEXT_W: f32 = 232.0;
const SWATCH: f32 = 14.0;
const LINE: f32 = 16.0;
const PICK_ROW: f32 = 28.0;
/// Font suggestions shown at once.
const FONT_ROWS: usize = 6;
/// A change shows at once; when the server has not confirmed it after this many seconds, the
/// real value comes back.
const PENDING_S: f64 = 4.0;

/// A place the keyboard focus can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    Search,
    Nav,
    /// "Open file" in the config error banner.
    Banner,
    /// An option's control (for a list: the field that adds an entry).
    Opt(&'static str),
    /// A further field of an option (a pattern's regex and address).
    Part(&'static str, u8),
    /// One entry of a list, or one chip of a set.
    Entry(&'static str, u16),
    Reset(&'static str),
    /// Remove button of the n-th server; then the answer to "Remove …?".
    Server(u16),
    RemoveNo,
    RemoveYes,
    Field(servers::Field),
    AddServer,
    EditFile,
    Reload,
}

/// What a click, a key or assistive tech asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Focus(Stop),
    Go(Section),
    Set(&'static str, Value),
    Step(&'static str, f64),
    /// Open or close the list under a theme or font.
    Pick(&'static str),
    Choose(&'static str, usize),
    Flag(&'static str, usize),
    AddEntry(&'static str),
    RemoveEntry(&'static str, usize),
    Reset(&'static str),
    /// Open the file with the error.
    OpenBroken,
    EditFile,
    Reload,
    Close,
    AskRemove(Option<String>),
    Remove(String),
    AddServer,
}

/// A value being typed.
struct Typing {
    key: &'static str,
    field: TextInput,
    /// The text it started with.
    from: String,
}

/// The open list under a theme or font option.
struct Pick {
    key: &'static str,
    cursor: Option<usize>,
}

#[derive(Default)]
pub struct SettingsView {
    section: Section,
    query: TextInput,
    focus: Option<Stop>,
    /// The focus was moved with the keyboard: draw the ring.
    ring: bool,
    /// Every stop of the last frame, in tab order, with its rect.
    stops: Vec<(Stop, Rect)>,
    /// Rows of the last frame (accessibility).
    placed: Vec<(&'static str, Rect)>,
    panel: Rect,
    view: Rect,
    body_h: f32,
    scroll: f32,
    /// Bring the focused control into view after the next draw.
    reveal: bool,
    typing: Option<Typing>,
    /// Texts of the "add an entry" fields, by option and part.
    adds: HashMap<(&'static str, u8), TextInput>,
    pick: Option<Pick>,
    /// Changes sent and not confirmed yet: (key, value, time).
    pending: Vec<(&'static str, Value, f64)>,
    error: Option<(&'static str, String)>,
    servers: servers::Page,
    /// Rows matching the search, for (query, language).
    hits: Vec<&'static Row>,
    hits_for: (String, Locale),
    /// Wrapped explanations by (key, width).
    wraps: HashMap<(K, u32), Vec<(usize, usize)>>,
    /// The language and scale they were wrapped for.
    wraps_for: (Locale, u32),
    /// Built-in themes, until the server has sent `themes.list`.
    fallback: Vec<lb_proto::Theme>,
    /// An option to show when the panel draws next (from the palette).
    goto: Option<&'static str>,
    /// Asked by assistive tech since the last frame.
    asked: Vec<Ask>,
    /// Mouse-only input for hidden body parts and the masked field (no keys, no preedit).
    mouse_in: Input,
}

/// A request from outside a frame (accessibility).
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Act(Act),
    /// Text for an option's field.
    Text(&'static str, String),
    /// Text for a field that adds an entry, or for the server form.
    Fill(Stop, String),
}

fn config(st: &AppState) -> Option<&lb_proto::ConfigResult> {
    st.config.as_ref()
}

/// The option's current value in the config (None: not set and no default known).
pub(crate) fn actual(st: &AppState, o: &Opt) -> Option<Value> {
    match o.key {
        "theme" => Some(json!(config(st)?.theme)),
        "font.family" => Some(json!(config(st)?.font.family)),
        // What is on screen: the zoom shortcuts change it too.
        "font.size" => Some(json!(st.font_size)),
        _ => o.read(&config(st)?.settings).cloned(),
    }
}

/// Is the option set in settings.lua (so "Reset" does something)?
fn overridden(st: &AppState, key: &str) -> bool {
    config(st)
        .and_then(|c| c.settings.get("overrides"))
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|k| k.as_str() == Some(key)))
}

/// The server whose settings.lua the panel writes: the local one, else the focused one.
pub(crate) fn config_server(st: &AppState) -> Option<String> {
    super::data::servers(st)
        .find(|s| super::data::is_local(s))
        .map(|s| s.id.clone())
        .or_else(|| st.focus.as_ref().map(|f| f.server.clone()))
        .or_else(|| st.servers.keys().next().cloned())
}

/// Use a theme from now on (palette): shown at once, and saved in the option that decides, which
/// with `follow_system_appearance` is the one for the current appearance.
pub(crate) fn choose_theme(st: &AppState, name: &str) -> Vec<Intent> {
    let get = |k: &str| st.config.as_ref().and_then(|c| c.settings.get(k));
    let key = if get("follow_system_appearance").and_then(Value::as_bool) != Some(true) {
        "theme"
    } else if get("theme_light")
        .and_then(Value::as_str)
        .is_some_and(|n| n.eq_ignore_ascii_case(&st.theme.name))
    {
        "theme_light"
    } else {
        "theme_dark"
    };
    let mut out = vec![Intent::SetTheme(name.to_owned())];
    if let Some(server) = config_server(st) {
        out.push(Intent::Call {
            server,
            method: "config.set".into(),
            params: json!({ "key": key, "value": name }),
        });
    }
    out
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-4,
        _ => a == b,
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Entries of a list option as the panel prints them.
fn entries(o: &Opt, v: Option<&Value>) -> Vec<String> {
    match o.kind {
        Kind::Patterns => v
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|p| {
                        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default();
                        match s("open") {
                            "" => format!("{}  {}", s("name"), s("regex")),
                            open => format!("{}  {}  →  {open}", s("name"), s("regex")),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => strings(v),
    }
}

/// The value as text to edit.
fn text_of(o: &Opt, v: Option<&Value>) -> String {
    match (o.kind, v) {
        (_, None | Some(Value::Null)) => String::new(),
        (Kind::Num { .. }, Some(v)) => v
            .as_f64()
            .map(|n| fmt_num(n / unit(o.key)))
            .unwrap_or_default(),
        (Kind::Argv, Some(v)) => {
            let argv = strings(Some(v));
            settings::join_command(&argv.iter().map(String::as_str).collect::<Vec<_>>())
        }
        (_, Some(v)) => v.as_str().unwrap_or_default().to_owned(),
    }
}

/// Reads typed text back into a value.
fn parse_text(o: &Opt, s: &str) -> Result<Value, String> {
    let s = s.trim();
    match o.kind {
        Kind::Num { nullable, int, .. } => {
            if s.is_empty() && nullable {
                return Ok(Value::Null);
            }
            let n: f64 = s
                .replace([',', '_'], "")
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .ok_or_else(|| rows::problem(o, &json!(f64::MAX)).unwrap_or_default())?;
            Ok(number(n * unit(o.key), int))
        }
        Kind::Argv => match settings::split_command(s) {
            Ok(argv) if argv.is_empty() => Ok(Value::Null),
            Ok(argv) => Ok(json!(argv)),
            Err(_) => Err(i18n::t(K::ErrQuote).into()),
        },
        Kind::Text { nullable: true } if s.is_empty() => Ok(Value::Null),
        _ => Ok(json!(s)),
    }
}

fn number(n: f64, int: bool) -> Value {
    let n = (n * 1e4).round() / 1e4;
    if int && n.fract() == 0.0 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// The panel in a window.
pub(crate) fn panel_rect(window: Rect) -> Rect {
    let w = PANEL_W.min(window.w - 48.0).max(0.0);
    // A short window gives the panel nearly everything below the tab bar.
    let (top, bottom) = if window.h < 480.0 {
        (TABBAR_H + 8.0, 12.0)
    } else {
        (64.0, 32.0)
    };
    let h = PANEL_H.min(window.h - top - bottom).max(HEAD_H * 2.0);
    let x = window.x + (window.w - w) * 0.5;
    let y = window.y + ((window.h - h) / 3.0).max(top);
    Rect::new(x, y, w, h).snap()
}

impl SettingsView {
    fn open(&mut self) {
        *self = SettingsView {
            section: self.section,
            goto: self.goto.take(),
            fallback: std::mem::take(&mut self.fallback),
            asked: std::mem::take(&mut self.asked),
            focus: Some(Stop::Search),
            ..Default::default()
        };
    }

    /// Show one option (palette): its section, scrolled to it, with the keyboard on it.
    pub fn show(&mut self, key: &str) {
        self.goto = rows::find(key).map(|r| r.key);
    }

    /// Do this on the next frame (accessibility).
    pub fn ask(&mut self, a: Ask) {
        self.asked.push(a);
    }

    fn answer(&mut self, cx: &mut Ctx, a: Ask) {
        match a {
            Ask::Act(a) => self.act(cx, a),
            Ask::Text(key, text) => {
                self.focus_on(cx, Stop::Opt(key));
                self.begin(cx.state, key);
                if let Some(t) = &mut self.typing {
                    t.field.set(&text);
                }
                self.commit(cx);
            }
            Ask::Fill(stop, text) => {
                self.focus_on(cx, stop);
                match stop {
                    Stop::Search => self.query.set(&text),
                    Stop::Opt(k) => self.adds.entry((k, 0)).or_default().set(&text),
                    Stop::Part(k, p) => self.adds.entry((k, p)).or_default().set(&text),
                    Stop::Field(f) => self.servers.set_text(f, &text),
                    _ => {}
                }
            }
        }
    }

    /// `config.set` of `key` was refused or could not be sent.
    pub fn failed(&mut self, key: &str, message: &str) {
        if let Some(r) = rows::find(key) {
            self.pending.retain(|(k, ..)| *k != r.key);
            self.error = Some((r.key, i18n::f(K::SetNotSaved, &[message])));
        }
    }

    /// The value to show: a change on its way, else the config's.
    fn value(&self, st: &AppState, o: &Opt) -> Option<Value> {
        self.pending
            .iter()
            .find(|(k, ..)| *k == o.key)
            .map(|(_, v, _)| v.clone())
            .or_else(|| actual(st, o))
    }

    fn themes<'a>(&'a self, st: &'a AppState) -> &'a [lb_proto::Theme] {
        if st.themes.is_empty() {
            &self.fallback
        } else {
            &st.themes
        }
    }

    /// Font families to offer for the typed text: all fixed-width ones, or those containing it.
    fn fonts(&self, st: &AppState) -> Vec<String> {
        let typed = match &self.typing {
            Some(t) if t.key == "font.family" && t.field.text != t.from => {
                t.field.text.trim().to_lowercase()
            }
            _ => String::new(),
        };
        st.fonts
            .iter()
            .filter(|f| {
                if typed.is_empty() {
                    f.mono
                } else {
                    f.name.to_lowercase().contains(&typed)
                }
            })
            .map(|f| f.name.clone())
            .collect()
    }

    fn pick_len(&self, st: &AppState, key: &str) -> usize {
        if key == "font.family" {
            self.fonts(st).len()
        } else {
            self.themes(st).len()
        }
    }

    fn rows(&self, st: &AppState) -> Vec<&'static Row> {
        if !self.query.text.trim().is_empty() {
            return self.hits.clone();
        }
        rows::ROWS
            .iter()
            .filter(|r| {
                r.section == self.section
                    && rows::supported(r.key)
                    && rows::relevant(r.key, &|k| {
                        settings::find(k)
                            .and_then(|o| self.value(st, o))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(k == "history.enabled")
                    })
            })
            .collect()
    }

    fn search(&mut self) {
        let now = (self.query.text.trim().to_owned(), i18n::current());
        if now != self.hits_for {
            self.hits = rows::ROWS
                .iter()
                .filter(|r| rows::supported(r.key) && rows::matches(r, &now.0))
                .collect();
            self.hits_for = now;
        }
    }

    // --- changes ----------------------------------------------------------------------------

    /// Checks, applies and saves a value. False (and an error under the option) when it is bad.
    fn set(&mut self, cx: &mut Ctx, o: &'static Opt, v: Value) -> bool {
        if let Some(e) = rows::problem(o, &v) {
            self.error = Some((o.key, e));
            return false;
        }
        self.error = None;
        if self.value(cx.state, o).is_some_and(|cur| same(&cur, &v)) {
            return true;
        }
        match (o.key, v.as_str(), v.as_f64()) {
            ("theme", Some(name), _) => cx.out.push(Intent::SetTheme(name.to_owned())),
            ("font.size", _, Some(n)) => cx.out.push(Intent::SetFontSize(n as f32)),
            // The window keeps the colours it has. Saved first: nothing else shows in between.
            ("follow_system_appearance", ..) if v == json!(false) => {
                if let Some(theme) = settings::find("theme") {
                    self.set(cx, theme, json!(cx.state.theme.name));
                }
            }
            _ => {}
        }
        self.pending.retain(|(k, ..)| *k != o.key);
        self.pending.push((o.key, v.clone(), cx.input.time));
        cx.want_redraw_in(PENDING_S as f32);
        self.persist(cx, o.key, v);
        true
    }

    fn persist(&mut self, cx: &mut Ctx, key: &'static str, value: Value) {
        let Some(server) = config_server(cx.state) else {
            self.failed(key, i18n::t(K::SetOffline));
            return;
        };
        cx.out.push(Intent::Call {
            server,
            method: "config.set".into(),
            params: json!({ "key": key, "value": value }),
        });
    }

    /// Ends typing and saves the text when it changed. False when it does not parse.
    fn commit(&mut self, cx: &mut Ctx) -> bool {
        let Some(t) = self.typing.take() else {
            return true;
        };
        if t.field.text == t.from {
            return true;
        }
        let Some(o) = settings::find(t.key) else {
            return true;
        };
        let bad = match parse_text(o, &t.field.text) {
            Err(e) => Some(e),
            Ok(v) if o.kind == Kind::Font => {
                // A name typed in any case becomes the installed one.
                let name = v.as_str().unwrap_or_default().to_lowercase();
                let known = cx
                    .state
                    .fonts
                    .iter()
                    .find(|f| f.name.to_lowercase() == name);
                match known {
                    Some(f) => (!self.set(cx, o, json!(f.name))).then(String::new),
                    None if cx.state.fonts.is_empty() || name.is_empty() => {
                        (!self.set(cx, o, v)).then(String::new)
                    }
                    None => Some(i18n::f(K::ErrFont, &[t.field.text.trim()])),
                }
            }
            Ok(v) => (!self.set(cx, o, v)).then(String::new),
        };
        match bad {
            None => true,
            Some(e) => {
                if !e.is_empty() {
                    self.error = Some((t.key, e));
                }
                self.typing = Some(t);
                false
            }
        }
    }

    fn begin(&mut self, st: &AppState, key: &'static str) {
        let Some(o) = settings::find(key) else { return };
        let from = text_of(o, self.value(st, o).as_ref());
        self.typing = Some(Typing {
            key,
            field: TextInput::with_text(&from),
            from,
        });
    }

    /// Moves the keyboard focus; leaving a field saves it (or drops text that does not parse).
    fn focus_on(&mut self, cx: &mut Ctx, stop: Stop) {
        if self.focus == Some(stop) {
            return;
        }
        let stays = |k: &str| matches!(stop, Stop::Opt(x) | Stop::Part(x, _) | Stop::Entry(x, _) | Stop::Reset(x) if x == k);
        if self
            .typing
            .as_ref()
            .is_some_and(|t| stop != Stop::Opt(t.key))
            && !self.commit(cx)
        {
            self.typing = None;
        }
        if self.pick.as_ref().is_some_and(|p| !stays(p.key)) {
            self.close_pick(cx);
        }
        self.focus = Some(stop);
        self.reveal = true;
        if let Stop::Opt(k) = stop
            && let Some(o) = settings::find(k)
            && matches!(o.kind, Kind::Text { .. } | Kind::Argv | Kind::Font)
        {
            self.begin(cx.state, k);
        }
    }

    fn close_pick(&mut self, cx: &mut Ctx) {
        if self.pick.take().is_some_and(|p| p.key != "font.family") {
            cx.out.push(Intent::PreviewTheme(None));
        }
    }

    fn close(&mut self, cx: &mut Ctx) {
        if !self.commit(cx) {
            self.typing = None;
        }
        self.close_pick(cx);
        cx.close(Overlay::Settings);
    }

    fn act(&mut self, cx: &mut Ctx, a: Act) {
        match a {
            Act::Focus(s) => self.focus_on(cx, s),
            Act::Go(s) => {
                self.focus_on(cx, Stop::Nav);
                self.query.clear();
                if self.section != s {
                    self.section = s;
                    self.scroll = 0.0;
                    self.error = None;
                }
            }
            Act::Set(k, v) => {
                if let Some(o) = settings::find(k) {
                    self.set(cx, o, v);
                }
            }
            Act::Step(k, d) => self.step(cx, k, d),
            Act::Pick(k) => {
                if self.pick.as_ref().is_some_and(|p| p.key == k) {
                    self.close_pick(cx);
                } else {
                    self.focus_on(cx, Stop::Opt(k));
                    let cur = settings::find(k)
                        .and_then(|o| self.value(cx.state, o))
                        .and_then(|v| v.as_str().map(str::to_owned));
                    let cursor = self
                        .themes(cx.state)
                        .iter()
                        .position(|t| Some(&t.name) == cur.as_ref());
                    self.pick = Some(Pick { key: k, cursor });
                    self.reveal = true;
                }
            }
            Act::Choose(k, i) => self.choose(cx, k, i),
            Act::Flag(k, i) => {
                if let Some(o) = settings::find(k)
                    && let Kind::Flags(all) = o.kind
                    && let Some(name) = all.get(i)
                {
                    let mut on = strings(self.value(cx.state, o).as_ref());
                    if on.iter().any(|x| x == name) {
                        on.retain(|x| x != name);
                    } else {
                        on.push((*name).to_owned());
                    }
                    // In the option's own order, whatever was clicked first.
                    on.sort_by_key(|x| all.iter().position(|a| a == x));
                    self.set(cx, o, json!(on));
                }
            }
            Act::AddEntry(k) => self.add_entry(cx, k),
            Act::RemoveEntry(k, i) => {
                if let Some(o) = settings::find(k) {
                    let mut list = self
                        .value(cx.state, o)
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    if i < list.len() {
                        list.remove(i);
                        let left = list.len();
                        self.set(cx, o, Value::Array(list));
                        if matches!(self.focus, Some(Stop::Entry(x, _)) if x == k) {
                            self.focus = Some(if left == 0 {
                                Stop::Opt(k)
                            } else {
                                Stop::Entry(k, i.min(left - 1) as u16)
                            });
                        }
                    }
                }
            }
            Act::Reset(k) => {
                self.pending.retain(|(x, ..)| *x != k);
                self.typing = None;
                self.error = None;
                self.persist(cx, k, Value::Null);
                if self.focus == Some(Stop::Reset(k)) {
                    self.focus = None;
                    self.focus_on(cx, Stop::Opt(k));
                }
            }
            Act::OpenBroken => {
                let file = super::toast::config_error(cx.state)
                    .filter(|e| e.starts_with("settings.lua"))
                    .map_or("init.lua", |_| "settings.lua");
                cx.out.push(Intent::Action {
                    name: "config.edit".into(),
                    args: json!({ "file": file }),
                });
            }
            Act::EditFile => cx.out.push(Intent::Action {
                name: "config.edit".into(),
                args: Value::Null,
            }),
            Act::Reload => cx.out.push(Intent::Action {
                name: "config.reload".into(),
                args: Value::Null,
            }),
            Act::Close => self.close(cx),
            Act::AskRemove(id) => {
                self.focus = Some(if id.is_some() {
                    Stop::RemoveNo
                } else {
                    Stop::Nav
                });
                self.servers.removing = id;
            }
            Act::Remove(id) => {
                self.servers.removing = None;
                self.focus = Some(Stop::Nav);
                cx.out.push(Intent::RemoveServer(id));
            }
            Act::AddServer => {
                if let Some(i) = self.servers.submit() {
                    cx.out.push(i);
                    self.focus = Some(Stop::Field(servers::Field::Name));
                }
            }
        }
    }

    fn step(&mut self, cx: &mut Ctx, key: &'static str, d: f64) {
        let Some(o) = settings::find(key) else { return };
        let cur = self.value(cx.state, o);
        match o.kind {
            Kind::Num {
                min,
                max,
                step,
                int,
                ..
            } => {
                self.typing = None;
                // An empty weight steps from the regular one.
                let start = if key == "font.weight" { 400.0 } else { min };
                let v = cur.as_ref().and_then(Value::as_f64).unwrap_or(start);
                self.set(cx, o, number((v + d * step).clamp(min, max), int));
            }
            Kind::Choice(all) => {
                let i = cur
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(|s| all.iter().position(|x| *x == s))
                    .unwrap_or(0) as i64;
                let n = all.len() as i64;
                let next = (i + d as i64).rem_euclid(n) as usize;
                self.set(cx, o, json!(all[next]));
            }
            _ => {}
        }
    }

    fn choose(&mut self, cx: &mut Ctx, key: &'static str, i: usize) {
        let Some(o) = settings::find(key) else { return };
        let name = if key == "font.family" {
            self.fonts(cx.state).get(i).cloned()
        } else {
            self.themes(cx.state).get(i).map(|t| t.name.clone())
        };
        let Some(name) = name else { return };
        self.typing = None;
        self.close_pick(cx);
        self.set(cx, o, json!(name));
        self.focus = None;
        self.focus_on(cx, Stop::Opt(key));
    }

    fn add_entry(&mut self, cx: &mut Ctx, key: &'static str) {
        let Some(o) = settings::find(key) else { return };
        let part = |p: u8| {
            self.adds
                .get(&(key, p))
                .map(|f| f.text.trim().to_owned())
                .unwrap_or_default()
        };
        let new = if o.kind == Kind::Patterns {
            let mut p = json!({ "name": part(0), "regex": part(1) });
            let open = part(2);
            if !open.is_empty() {
                p["open"] = json!(open);
            }
            p
        } else {
            let s = part(0);
            if s.is_empty() {
                return;
            }
            json!(s)
        };
        let mut list = self
            .value(cx.state, o)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        if list.contains(&new) {
            self.adds.retain(|(k, _), _| *k != key);
            return;
        }
        list.push(new);
        if self.set(cx, o, Value::Array(list)) {
            self.adds.retain(|(k, _), _| *k != key);
            self.focus_on(cx, Stop::Opt(key));
        }
    }

    // --- keyboard ---------------------------------------------------------------------------

    fn first_body_stop(&self) -> Option<Stop> {
        self.stops
            .iter()
            .map(|(s, _)| *s)
            .find(|s| !matches!(s, Stop::Search | Stop::Nav | Stop::EditFile | Stop::Reload))
    }

    fn step_focus(&mut self, cx: &mut Ctx, back: bool) {
        let n = self.stops.len();
        if n == 0 {
            return;
        }
        let at = self.stops.iter().position(|(s, _)| Some(*s) == self.focus);
        let next = match (at, back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.ring = true;
        self.focus_on(cx, self.stops[next].0);
    }

    /// Navigation keys. True when the key was used.
    fn navigate(&mut self, cx: &mut Ctx, k: &Key) -> bool {
        let compact = self.panel.w < COMPACT_W;
        let vertical = match k {
            Key::Up => Some(true),
            Key::Down => Some(false),
            _ => None,
        };
        if let (Some(up), Some(p)) = (vertical, &self.pick) {
            let (key, cursor) = (p.key, p.cursor);
            let n = self.pick_len(cx.state, key);
            if n > 0 {
                let next = match (cursor, up) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                };
                if let Some(p) = &mut self.pick {
                    p.cursor = Some(next);
                }
                if key != "font.family" {
                    let name = self.themes(cx.state)[next].name.clone();
                    cx.out.push(Intent::PreviewTheme(Some(name)));
                }
                self.reveal = true;
            }
            return true;
        }
        match k {
            Key::Tab => self.step_focus(cx, cx.input.mods.shift),
            Key::Up | Key::Down | Key::Left | Key::Right if self.focus == Some(Stop::Nav) => {
                if matches!(k, Key::Right) && !compact {
                    if let Some(s) = self.first_body_stop() {
                        self.ring = true;
                        self.focus_on(cx, s);
                    }
                    return true;
                }
                if matches!(k, Key::Left) && !compact {
                    return true;
                }
                let back = matches!(k, Key::Up | Key::Left);
                let n = Section::ALL.len();
                let i = Section::ALL
                    .iter()
                    .position(|s| *s == self.section)
                    .unwrap_or(0);
                let next = if back { (i + n - 1) % n } else { (i + 1) % n };
                self.ring = true;
                self.act(cx, Act::Go(Section::ALL[next]));
            }
            Key::Down if self.focus == Some(Stop::Search) => {
                if let Some(s) = self.first_body_stop() {
                    self.ring = true;
                    self.focus_on(cx, s);
                }
            }
            Key::Up if self.focus == Some(Stop::Search) => {}
            Key::Up => self.step_focus(cx, true),
            Key::Down => self.step_focus(cx, false),
            Key::PageDown => self.scroll += self.view.h - 32.0,
            Key::PageUp => self.scroll -= self.view.h - 32.0,
            Key::Char('f') if cx.input.mods.cmd || cx.input.mods.ctrl => {
                self.focus_on(cx, Stop::Search);
                self.query.select_all();
            }
            _ => return false,
        }
        true
    }

    /// Esc: one step back. True when the panel closed.
    fn escape(&mut self, cx: &mut Ctx) -> bool {
        self.error = None;
        let edited = self.typing.take().is_some_and(|t| t.field.text != t.from);
        if edited || self.pick.is_some() || self.servers.removing.is_some() {
            self.close_pick(cx);
            self.servers.removing = None;
            if let Some(Stop::Opt(k)) = self.focus {
                self.focus = None;
                self.focus_on(cx, Stop::Opt(k));
            }
            return false;
        }
        if !self.query.text.is_empty() {
            self.query.clear();
            self.scroll = 0.0;
            self.focus_on(cx, Stop::Search);
            return false;
        }
        self.close(cx);
        true
    }

    /// Everything the keyboard does this frame. True when the panel closed.
    fn keys(&mut self, cx: &mut Ctx) -> bool {
        if !cx.keys {
            return false;
        }
        if cx.escape() {
            return self.escape(cx);
        }
        let input = cx.input;
        let mut rest = Vec::new();
        for k in &input.keys {
            if !self.navigate(cx, k) {
                rest.push(k.clone());
            }
        }
        if rest.is_empty() && input.text.is_empty() {
            return false;
        }
        let ev = Input {
            keys: rest,
            text: input.text.clone(),
            mods: input.mods,
            time: input.time,
            ..Default::default()
        };
        let enter = ev.keys.contains(&Key::Enter);
        let press = enter || ev.text == " ";
        let delete = ev
            .keys
            .iter()
            .any(|k| matches!(k, Key::Backspace | Key::Delete));
        match self.focus {
            None | Some(Stop::Search) => {
                self.focus = Some(Stop::Search);
                match self.query.handle(&ev) {
                    Edit::Changed => {
                        self.scroll = 0.0;
                        self.error = None;
                    }
                    Edit::Submit => {
                        self.search();
                        if let Some(s) = self.first_body_stop() {
                            self.ring = true;
                            self.focus_on(cx, s);
                        }
                    }
                    _ => {}
                }
            }
            Some(Stop::Nav) => {
                if press && let Some(s) = self.first_body_stop() {
                    self.ring = true;
                    self.focus_on(cx, s);
                }
            }
            Some(Stop::Opt(k)) => self.option_keys(cx, k, &ev, press),
            Some(Stop::Part(k, p)) => {
                self.error = None;
                if self.adds.entry((k, p)).or_default().handle(&ev) == Edit::Submit {
                    self.add_entry(cx, k);
                }
            }
            Some(Stop::Entry(k, i)) => {
                let flags = matches!(settings::find(k).map(|o| o.kind), Some(Kind::Flags(_)));
                if flags && ev.keys.contains(&Key::Left) {
                    self.step_focus(cx, true);
                } else if flags && ev.keys.contains(&Key::Right) {
                    self.step_focus(cx, false);
                } else if flags && press {
                    self.act(cx, Act::Flag(k, i.into()));
                } else if !flags && (press || delete) {
                    self.act(cx, Act::RemoveEntry(k, i.into()));
                }
            }
            Some(Stop::Field(f)) => {
                if self.servers.type_in(f, &ev) {
                    self.act(cx, Act::AddServer);
                }
            }
            Some(s) if press => {
                let id = |n: u16| {
                    super::data::servers(cx.state)
                        .nth(n.into())
                        .map(|s| s.id.clone())
                };
                let a = match s {
                    Stop::Banner => Some(Act::OpenBroken),
                    Stop::Reset(k) => Some(Act::Reset(k)),
                    Stop::Server(n) => id(n).map(|i| Act::AskRemove(Some(i))),
                    Stop::RemoveNo => Some(Act::AskRemove(None)),
                    Stop::RemoveYes => self.servers.removing.clone().map(Act::Remove),
                    Stop::AddServer => Some(Act::AddServer),
                    Stop::EditFile => Some(Act::EditFile),
                    Stop::Reload => Some(Act::Reload),
                    _ => None,
                };
                if let Some(a) = a {
                    self.act(cx, a);
                }
            }
            Some(_) => {}
        }
        false
    }

    fn option_keys(&mut self, cx: &mut Ctx, key: &'static str, ev: &Input, press: bool) {
        let Some(o) = settings::find(key) else { return };
        let left = ev.keys.contains(&Key::Left);
        let right = ev.keys.contains(&Key::Right);
        match o.kind {
            Kind::Bool => {
                if press {
                    let on = self
                        .value(cx.state, o)
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    self.set(cx, o, json!(!on));
                }
            }
            Kind::Choice(_) => {
                if left {
                    self.step(cx, key, -1.0);
                } else if right || press {
                    self.step(cx, key, 1.0);
                }
            }
            Kind::Num { .. } => {
                if self.typing.is_some() {
                    self.type_value(cx, ev);
                    return;
                }
                if left {
                    self.step(cx, key, -1.0);
                } else if right {
                    self.step(cx, key, 1.0);
                } else if press {
                    self.begin(cx.state, key);
                } else if ev.text == "-" {
                    self.step(cx, key, -1.0);
                } else if ev.text == "+" || ev.text == "=" {
                    self.step(cx, key, 1.0);
                } else if ev
                    .text
                    .starts_with(|c: char| c.is_ascii_digit() || c == '.')
                    || ev.keys.contains(&Key::Backspace)
                {
                    // The old value is selected: the first character replaces it.
                    self.begin(cx.state, key);
                    self.type_value(cx, ev);
                }
            }
            Kind::Theme => {
                if press {
                    match &self.pick {
                        Some(Pick {
                            cursor: Some(i), ..
                        }) => self.choose(cx, key, *i),
                        _ => self.act(cx, Act::Pick(key)),
                    }
                }
            }
            Kind::Text { .. } | Kind::Argv | Kind::Font => {
                if self.typing.is_none() {
                    self.begin(cx.state, key);
                }
                if o.kind == Kind::Font
                    && ev.keys.contains(&Key::Enter)
                    && let Some(Pick {
                        cursor: Some(i), ..
                    }) = &self.pick
                {
                    self.choose(cx, key, *i);
                    return;
                }
                self.type_value(cx, ev);
            }
            Kind::List | Kind::Regexes | Kind::Patterns => {
                self.error = None;
                if self.adds.entry((key, 0)).or_default().handle(ev) == Edit::Submit {
                    self.add_entry(cx, key);
                }
            }
            Kind::Flags(_) => {}
        }
    }

    fn type_value(&mut self, cx: &mut Ctx, ev: &Input) {
        let Some(t) = &mut self.typing else { return };
        let key = t.key;
        match t.field.handle(ev) {
            Edit::Changed => {
                self.error = None;
                if key == "font.family" {
                    self.pick = Some(Pick { key, cursor: None });
                }
            }
            // A value that is refused stays in its field.
            Edit::Submit if self.commit(cx) => {
                self.close_pick(cx);
                if settings::find(key).is_some_and(|o| !matches!(o.kind, Kind::Num { .. })) {
                    self.begin(cx.state, key);
                }
            }
            _ => {}
        }
    }

    // --- drawing ----------------------------------------------------------------------------

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        if self.fallback.is_empty() && cx.state.themes.is_empty() {
            self.fallback = crate::theme::builtin();
        }
        if opened {
            self.open();
        }
        if let Some(k) = self.goto.take()
            && let Some(r) = rows::find(k)
        {
            self.section = r.section;
            self.query.clear();
            // Hidden while it does nothing: show it through the search instead.
            if !self.rows(cx.state).iter().any(|x| x.key == k) {
                self.query = TextInput::with_text(i18n::t(r.label));
            }
            self.ring = true;
            self.focus = None;
            let first = match settings::find(k).map(|o| o.kind) {
                Some(Kind::Flags(_)) => Stop::Entry(k, 0),
                _ => Stop::Opt(k),
            };
            self.focus_on(cx, first);
        }
        for a in std::mem::take(&mut self.asked) {
            self.answer(cx, a);
        }
        // Changes the config has caught up with (or never will).
        let now = cx.input.time;
        let st = cx.state;
        self.pending.retain(|(k, v, at)| {
            now - at < PENDING_S
                && settings::find(k)
                    .and_then(|o| actual(st, o))
                    .is_none_or(|cur| !same(&cur, v))
        });
        if self.keys(cx) {
            return;
        }
        self.search();
        // Explanations wrap again in another language or at another scale.
        let drawn = (i18n::current(), cx.state.scale.to_bits());
        if self.wraps_for != drawn {
            self.wraps.clear();
            self.wraps_for = drawn;
        }
        let pr = panel_rect(cx.window);
        self.panel = pr;
        let input = cx.input;
        if input.clicked && !pr.contains(input.mouse) {
            self.close(cx);
            return;
        }
        if input.clicked {
            self.ring = false;
        }
        let t = cx.t;
        widgets::panel(cx.p, pr, t);
        let mut acts = Vec::new();
        self.stops.clear();
        self.placed.clear();
        let body = if pr.w < COMPACT_W {
            self.draw_compact_head(cx, pr, &mut acts)
        } else {
            self.draw_rail(cx, pr, &mut acts)
        };
        self.draw_body(cx, body, pr.w < COMPACT_W, &mut acts);
        if pr.w >= COMPACT_W {
            self.draw_file_buttons(
                cx,
                Rect::new(pr.x + 12.0, pr.bottom() - 72.0, RAIL_W - 24.0, 60.0),
                input,
                false,
                &mut acts,
            );
        }
        for a in acts {
            self.act(cx, a);
        }
    }

    fn ring(&self, stop: Stop) -> bool {
        self.ring && self.focus == Some(stop)
    }

    fn draw_search(&mut self, cx: &mut Ctx, r: Rect, acts: &mut Vec<Act>) {
        self.stops.push((Stop::Search, r));
        let focused = self.focus == Some(Stop::Search);
        cx.p.rect(r, RADIUS_SM, cx.t.surface2);
        cx.p.border(
            r,
            RADIUS_SM,
            if focused { FOCUS_W } else { HAIRLINE },
            if focused {
                cx.t.focus_ring
            } else {
                cx.t.hairline
            },
        );
        cx.p.icon(
            Rect::new(r.x + 8.0, r.center_v(ICON), ICON, ICON),
            Icon::Search,
            cx.t.text_faint,
        );
        let field = Rect::new(r.x + 28.0, r.y, r.w - 36.0, r.h);
        self.query.draw(
            cx.p,
            cx.m,
            cx.input,
            field,
            cx.t,
            i18n::t(K::SetSearch),
            focused,
            FONT,
        );
        if widgets::hit(cx.input, r).clicked {
            acts.push(Act::Focus(Stop::Search));
        }
    }

    /// Left and right edge of everything that is not the list of sections: the search field
    /// begins where the labels do, and the cross ends where the controls do.
    fn column(&self, compact: bool) -> (f32, f32) {
        let (left, pad) = if compact {
            (self.panel.x, COMPACT_PAD)
        } else {
            (self.panel.x + RAIL_W, PAD)
        };
        (left + pad, self.panel.right() - pad)
    }

    fn draw_close(&self, cx: &mut Ctx, r: Rect, acts: &mut Vec<Act>) {
        if widgets::icon_button(cx.p, cx.input, r, Icon::Close, cx.t.text_muted, cx.t) {
            acts.push(Act::Close);
        }
    }

    /// Wide panel: title and sections at the left, search on top. Returns the body's rect.
    fn draw_rail(&mut self, cx: &mut Ctx, pr: Rect, acts: &mut Vec<Act>) -> Rect {
        let t = cx.t;
        let right = Rect::new(pr.x + RAIL_W, pr.y, pr.w - RAIL_W, pr.h);
        let (x, end) = self.column(false);
        let close = Rect::new(end + CROSS_INSET - CTRL_H, pr.y + 16.0, CTRL_H, CTRL_H);
        let search = Rect::new(x, pr.y + 14.0, close.x - 8.0 - x, FIELD_H);
        self.draw_search(cx, search, acts);
        self.draw_close(cx, close, acts);
        cx.p.rect(
            Rect::new(right.x, pr.y + 1.0, HAIRLINE, pr.h - 2.0),
            0.0,
            t.hairline,
        );
        let lh_lg = cx.m.line_h(cx.p, FONT_LG, Weight::Medium);
        cx.p.text(
            pr.x + PAD,
            search.center_v(lh_lg),
            i18n::t(K::Settings),
            FONT_LG,
            Weight::Medium,
            t.text,
        );
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        let nav = Rect::new(
            pr.x + 12.0,
            pr.y + HEAD_H,
            RAIL_W - 24.0,
            Section::ALL.len() as f32 * NAV_ROW,
        );
        self.stops.push((Stop::Nav, nav));
        let searching = !self.query.text.trim().is_empty();
        for (i, s) in Section::ALL.into_iter().enumerate() {
            let r = Rect::new(nav.x, nav.y + i as f32 * NAV_ROW, nav.w, NAV_ROW);
            let h = widgets::hit(cx.input, r);
            let on = s == self.section && !searching;
            if on {
                cx.p.rect(r, RADIUS_SM, t.selected);
            } else if let Some(f) = widgets::state_fill(t, h) {
                cx.p.rect(r, RADIUS_SM, f);
            }
            if s == self.section && self.ring(Stop::Nav) {
                cx.p.border(r, RADIUS_SM, FOCUS_W, t.focus_ring);
            }
            cx.m.draw_fit(
                cx.p,
                r.x + 12.0,
                r.center_v(lh),
                i18n::t(s.title()),
                FONT,
                Weight::Regular,
                if on { t.text } else { t.text_muted },
                r.w - 24.0,
            );
            if h.clicked {
                acts.push(Act::Go(s));
            }
        }
        Rect::new(
            right.x + HAIRLINE,
            pr.y + HEAD_H - 4.0,
            right.w - HAIRLINE - 1.0,
            pr.h - HEAD_H + 3.0,
        )
    }

    /// Narrow panel: search and close, then "‹ Section ›".
    fn draw_compact_head(&mut self, cx: &mut Ctx, pr: Rect, acts: &mut Vec<Act>) -> Rect {
        let t = cx.t;
        let (x, end) = self.column(true);
        let close = Rect::new(end + CROSS_INSET - CTRL_H, pr.y + 12.0, CTRL_H, CTRL_H);
        let search = Rect::new(x, pr.y + 10.0, close.x - 8.0 - x, FIELD_H);
        self.draw_search(cx, search, acts);
        self.draw_close(cx, close, acts);
        let below = |top: f32| {
            Rect::new(
                pr.x + 1.0,
                top,
                pr.w - 2.0,
                (pr.bottom() - 1.0 - top).max(0.0),
            )
        };
        if !self.query.text.trim().is_empty() {
            // Results come from every section.
            return below(search.bottom() + 8.0);
        }
        let r = Rect::new(
            x - OUTDENT,
            search.bottom() + 4.0,
            end - x + 2.0 * OUTDENT,
            FIELD_H,
        );
        self.stops.push((Stop::Nav, r));
        let i = Section::ALL
            .iter()
            .position(|s| *s == self.section)
            .unwrap_or(0);
        let n = Section::ALL.len();
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        for (label, bx, to) in [
            ("‹", r.x, (i + n - 1) % n),
            ("›", r.right() - CTRL_H, (i + 1) % n),
        ] {
            let b = Rect::new(bx, r.center_v(CTRL_H), CTRL_H, CTRL_H);
            if widgets::button(cx.p, cx.m, cx.input, b, label, ButtonKind::Ghost, t) {
                acts.push(Act::Go(Section::ALL[to]));
            }
        }
        let title = i18n::t(self.section.title());
        let w = cx.m.width(cx.p, title, FONT, Weight::Medium);
        cx.p.text(
            (r.x + (r.w - w) * 0.5).round(),
            r.center_v(lh),
            title,
            FONT,
            Weight::Medium,
            t.text,
        );
        if self.ring(Stop::Nav) {
            cx.p.border(r, RADIUS_SM, FOCUS_W, t.focus_ring);
        }
        below(r.bottom() + 4.0)
    }

    /// "Edit init.lua" and "Reload config": stacked under the sections, or side by side at the
    /// end of a narrow panel.
    fn draw_file_buttons(
        &mut self,
        cx: &mut Ctx,
        r: Rect,
        input: &Input,
        row: bool,
        acts: &mut Vec<Act>,
    ) {
        let t = cx.t;
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        let mut at = (r.x, r.y);
        for (k, stop, act) in [
            (K::SetEditFile, Stop::EditFile, Act::EditFile),
            (K::ActReloadConfig, Stop::Reload, Act::Reload),
        ] {
            let label = i18n::t(k);
            let w = if row {
                cx.m.width(cx.p, label, FONT, Weight::Regular) + 24.0
            } else {
                r.w
            };
            let b = Rect::new(at.0, at.1, w, NAV_ROW);
            self.stops.push((stop, b));
            let h = widgets::hit(input, b);
            if let Some(f) = widgets::state_fill(t, h) {
                cx.p.rect(b, RADIUS_SM, f);
            }
            if self.ring(stop) {
                cx.p.border(b, RADIUS_SM, FOCUS_W, t.focus_ring);
            }
            cx.m.draw_fit(
                cx.p,
                b.x + 12.0,
                b.center_v(lh),
                label,
                FONT,
                Weight::Regular,
                t.text_muted,
                b.w - 16.0,
            );
            if h.clicked {
                acts.push(act);
            }
            if row {
                at.0 += w + 4.0;
            } else {
                at.1 += NAV_ROW + 4.0;
            }
        }
    }

    fn draw_body(&mut self, cx: &mut Ctx, view: Rect, compact: bool, acts: &mut Vec<Act>) {
        let input = cx.input;
        self.view = view;
        if input.scroll != 0.0 && self.panel.contains(input.mouse) {
            self.scroll += wheel_px(input.scroll);
        }
        self.scroll = self.scroll.clamp(0.0, (self.body_h - view.h).max(0.0));
        // The body sees the mouse only inside its visible part.
        let inside = view.contains(input.mouse);
        self.mouse_in.mouse = if inside { input.mouse } else { (-1e6, -1e6) };
        self.mouse_in.clicked = inside && input.clicked;
        self.mouse_in.double = inside && input.double;
        self.mouse_in.down = inside && input.down;
        self.mouse_in.released = input.released;
        self.mouse_in.time = input.time;
        let mouse = std::mem::take(&mut self.mouse_in);
        let bi: &Input = if inside { input } else { &mouse };

        let (x, end) = self.column(compact);
        let w = end - x;
        let y0 = (view.y - self.scroll).round();
        let mut y = y0 + 4.0;
        cx.p.push_clip(view);
        y += self.draw_banner(cx, bi, Rect::new(x, y, w, 0.0), acts);
        let searching = !self.query.text.trim().is_empty();
        let list = self.rows(cx.state);
        let mut last = None;
        for r in &list {
            if searching && last != Some(r.section) {
                last = Some(r.section);
                y += self.draw_heading(cx, x, y, r.section);
            }
            y += self.draw_row(cx, bi, r, Rect::new(x, y, w, 0.0), acts);
        }
        if !searching && self.section == Section::Servers {
            y += self.draw_servers(cx, bi, &mouse, Rect::new(x, y, w, 0.0), acts);
        } else if list.is_empty() {
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            cx.p.text(
                x,
                y + 12.0,
                i18n::t(K::SetNoMatch),
                FONT,
                Weight::Regular,
                cx.t.text_muted,
            );
            y += 24.0 + lh;
        }
        if compact {
            let r = Rect::new(x - OUTDENT, y + 8.0, w + 2.0 * OUTDENT, NAV_ROW);
            self.draw_file_buttons(cx, r, bi, true, acts);
            y += NAV_ROW + 8.0;
        }
        cx.p.pop_clip();
        self.mouse_in = mouse;
        self.body_h = y + 16.0 - y0;
        // More above or below: fade the cut edge, clear of the panel's border and corners.
        let edge = view.inset(RADIUS_LG, HAIRLINE);
        if self.scroll > 0.5 {
            widgets::edge_fade(cx.p, edge, false, cx.t.surface);
        }
        let max = (self.body_h - view.h).max(0.0);
        if self.scroll < max - 0.5 {
            widgets::edge_fade(cx.p, edge, true, cx.t.surface);
        }
        let want = self.scroll_for_focus().clamp(0.0, max);
        if (want - self.scroll).abs() > 0.5 {
            self.scroll = want;
            cx.out.push(Intent::Redraw);
        }
        self.reveal = false;
    }

    /// Where the body must scroll to show the focused control (or the picked row).
    fn scroll_for_focus(&self) -> f32 {
        if !self.reveal {
            return self.scroll;
        }
        let Some(&(stop, r)) = self.stops.iter().find(|(s, _)| Some(*s) == self.focus) else {
            return self.scroll;
        };
        if matches!(
            stop,
            Stop::Search | Stop::Nav | Stop::EditFile | Stop::Reload
        ) && self.panel.w >= COMPACT_W
            || matches!(stop, Stop::Search | Stop::Nav)
        {
            return self.scroll;
        }
        let mut r = r;
        if let (Stop::Opt(k), Some(p)) = (stop, &self.pick)
            && p.key == k
            && let Some(i) = p.cursor
        {
            let i = if k == "font.family" { i % FONT_ROWS } else { i };
            r = Rect::new(r.x, r.bottom() + 8.0 + i as f32 * PICK_ROW, r.w, PICK_ROW);
        }
        const MARGIN: f32 = 32.0;
        if r.y < self.view.y + MARGIN {
            self.scroll + r.y - self.view.y - MARGIN
        } else if r.bottom() > self.view.bottom() - MARGIN {
            self.scroll + r.bottom() - self.view.bottom() + MARGIN
        } else {
            self.scroll
        }
    }

    fn draw_heading(&self, cx: &mut Ctx, x: f32, y: f32, s: Section) -> f32 {
        cx.p.text(
            x,
            y + 8.0,
            i18n::t(s.title()),
            FONT_SM,
            Weight::Medium,
            cx.t.text_muted,
        );
        28.0
    }

    /// A broken or doubtful config, or no server to save to: said once, on top. Returns its
    /// height.
    fn draw_banner(&mut self, cx: &mut Ctx, bi: &Input, at: Rect, acts: &mut Vec<Act>) -> f32 {
        let st = cx.state;
        let t = cx.t;
        let warnings = config(st)
            .and_then(|c| c.settings.get("warnings"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .filter(|w| !w.is_empty());
        let offline = config_server(st)
            .and_then(|s| st.servers.get(&s))
            .is_none_or(|s| matches!(s.conn, Conn::Offline(_)));
        let (title, note, detail, color, file) = if let Some(e) = super::toast::config_error(st) {
            (
                i18n::t(K::ConfigError),
                Some(i18n::t(K::SetBroken)),
                Some(e.to_owned()),
                t.failed,
                true,
            )
        } else if offline {
            (i18n::t(K::SetOffline), None, None, t.waiting, false)
        } else if let Some(w) = warnings {
            (i18n::t(K::SetWarnings), None, Some(w), t.waiting, true)
        } else {
            return 0.0;
        };
        let text_x = at.x + 12.0;
        let open = i18n::t(K::SetOpenFile);
        let bw = if file {
            (cx.m.width(cx.p, open, FONT, Weight::Medium) + 20.0).round()
        } else {
            0.0
        };
        let tw = at.w - 24.0 - if file { bw + 12.0 } else { 0.0 };
        let title_lines = cx.m.wrap(cx.p, title, FONT, Weight::Medium, tw, 2);
        let note_lines = note.map_or_else(Vec::new, |n| {
            cx.m.wrap(cx.p, n, FONT_SM, Weight::Regular, tw, 2)
        });
        let clean: String = detail
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let detail_lines =
            cx.m.wrap(cx.p, &clean, FONT_SM, Weight::Mono, at.w - 24.0, 3);
        let h = 20.0
            + title_lines.len() as f32 * 18.0
            + (note_lines.len() + detail_lines.len()) as f32 * LINE
            + if detail_lines.is_empty() { 0.0 } else { 4.0 };
        let r = Rect::new(at.x, at.y + 4.0, at.w, h);
        cx.p.rect(r, RADIUS_SM, with_alpha(color, 0.10));
        cx.p.border(r, RADIUS_SM, HAIRLINE, with_alpha(color, 0.35));
        let mut y = r.y + 10.0;
        for (a, b) in title_lines {
            cx.m.draw_fit(
                cx.p,
                text_x,
                y,
                &title[a..b],
                FONT,
                Weight::Medium,
                t.text,
                tw,
            );
            y += 18.0;
        }
        for (a, b) in note_lines {
            let s = &note.unwrap_or_default()[a..b];
            cx.m.draw_fit(
                cx.p,
                text_x,
                y,
                s,
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                tw,
            );
            y += LINE;
        }
        y += 4.0;
        for (a, b) in detail_lines {
            cx.m.draw_fit(
                cx.p,
                text_x,
                y,
                &clean[a..b],
                FONT_SM,
                Weight::Mono,
                t.text,
                at.w - 24.0,
            );
            y += LINE;
        }
        if file {
            let b = Rect::new(r.right() - bw - 8.0, r.y + 8.0, bw, CTRL_H);
            self.stops.push((Stop::Banner, b));
            if widgets::button(cx.p, cx.m, bi, b, open, ButtonKind::Secondary, t) {
                acts.push(Act::OpenBroken);
            }
            if self.ring(Stop::Banner) {
                widgets::focus_ring(cx.p, b, RADIUS_SM, t);
            }
        }
        h + 16.0
    }

    /// One option: label, explanation, control (beside them, or below when it needs the room),
    /// and what is wrong with it. Returns its height.
    fn draw_row(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        row: &'static Row,
        at: Rect,
        acts: &mut Vec<Act>,
    ) -> f32 {
        let Some(o) = settings::find(row.key) else {
            return 0.0;
        };
        let t = cx.t;
        let val = self.value(cx.state, o);
        let narrow = at.w < 420.0;
        // The control's width, and whether it goes under the text.
        let (cw, below) = match o.kind {
            Kind::Bool => (TOGGLE_W, false),
            Kind::Num { .. } => (2.0 * STEP + NUM_W, false),
            Kind::Choice(all) => {
                let w = self.chips_w(cx, o.key, all);
                (w, w > at.w * 0.5)
            }
            Kind::Theme | Kind::Text { .. } | Kind::Argv | Kind::Font => {
                (if narrow { at.w } else { TEXT_W }, narrow)
            }
            _ => (at.w, true),
        };
        let text_w = if below { at.w } else { at.w - cw - 16.0 };
        let hint = i18n::t(row.hint);
        let lines = self
            .wraps
            .entry((row.hint, text_w as u32))
            .or_insert_with(|| cx.m.wrap(cx.p, hint, FONT_SM, Weight::Regular, text_w, 2))
            .clone();
        let error = self
            .error
            .as_ref()
            .filter(|(k, _)| *k == row.key)
            .map(|(_, e)| e.clone());
        let text_h =
            18.0 + lines.len() as f32 * LINE + if error.is_some() { LINE + 2.0 } else { 0.0 };
        let list = match o.kind {
            Kind::List | Kind::Regexes | Kind::Patterns => entries(o, val.as_ref()),
            _ => Vec::new(),
        };
        let open = self.pick.as_ref().is_some_and(|p| p.key == row.key);
        let picks = if open {
            let n = self.pick_len(cx.state, row.key);
            if row.key == "font.family" {
                n.min(FONT_ROWS)
            } else {
                n
            }
        } else {
            0
        };
        let control_h = match o.kind {
            Kind::List | Kind::Regexes => list.len() as f32 * CTRL_H + FIELD_H,
            Kind::Patterns => {
                list.len() as f32 * CTRL_H
                    + if narrow {
                        3.0 * (FIELD_H + 4.0)
                    } else {
                        FIELD_H
                    }
            }
            _ => CTRL_H,
        };
        let mut h = 10.0 + text_h + 10.0;
        if below {
            h += 6.0 + control_h;
        }
        if picks > 0 {
            h += 8.0 + picks as f32 * PICK_ROW;
        }
        let h = (h / GRID).ceil() * GRID;
        let r = Rect::new(at.x, at.y, at.w, h);
        self.placed.push((row.key, r));
        let seen = r.bottom() > self.view.y && r.y < self.view.bottom();
        let control = if below {
            Rect::new(at.x, at.y + 10.0 + text_h + 6.0, cw, control_h)
        } else {
            let ch = if o.kind == Kind::Bool {
                TOGGLE_H
            } else {
                CTRL_H
            };
            let base = Rect::new(at.x, at.y + 10.0, at.w, text_h);
            Rect::new(at.x + at.w - cw, base.center_v(ch), cw, ch)
        };

        // Label, Reset, explanation, error.
        let focused = matches!(self.focus, Some(Stop::Opt(k) | Stop::Part(k, _) | Stop::Entry(k, _) | Stop::Reset(k)) if k == row.key);
        let mut y = at.y + 10.0;
        if seen {
            let lw = cx.m.draw_fit(
                cx.p,
                at.x,
                y,
                i18n::t(row.label),
                FONT,
                Weight::Regular,
                t.text,
                text_w,
            );
            y += 18.0;
            for (a, b) in &lines {
                cx.m.draw_fit(
                    cx.p,
                    at.x,
                    y,
                    &hint[*a..*b],
                    FONT_SM,
                    Weight::Regular,
                    t.text_muted,
                    text_w,
                );
                y += LINE;
            }
            if let Some(e) = &error {
                cx.m.draw_fit(
                    cx.p,
                    at.x,
                    y + 2.0,
                    e,
                    FONT_SM,
                    Weight::Regular,
                    t.ink(StatusState::Failed),
                    text_w,
                );
            }
            self.draw_control(cx, bi, o, val.as_ref(), &list, control, acts);
            // Only on the row in hand, so a customised panel stays calm.
            if overridden(cx.state, row.key) && (focused || r.contains(bi.mouse)) {
                let label = i18n::t(K::SetReset);
                let w = cx.m.width(cx.p, label, FONT_SM, Weight::Regular) + 12.0;
                let b = Rect::new(at.x + lw + 8.0, at.y + 8.0, w, 20.0);
                if b.right() <= at.x + text_w || below {
                    let stop = Stop::Reset(row.key);
                    if focused {
                        self.stops.push((stop, b));
                    }
                    let hh = widgets::hit(bi, b);
                    cx.p.rect(b, 5.0, if hh.hover { t.pressed } else { t.selected });
                    let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
                    cx.p.text(
                        b.x + 6.0,
                        b.center_v(lh),
                        label,
                        FONT_SM,
                        Weight::Regular,
                        t.text_muted,
                    );
                    if self.ring(stop) {
                        widgets::focus_ring(cx.p, b, 5.0, t);
                    }
                    if hh.clicked {
                        acts.push(Act::Reset(row.key));
                    }
                }
            }
        } else {
            self.hidden_stops(o, &list, control);
        }
        if picks > 0 {
            let top = r.bottom() - picks as f32 * PICK_ROW - 4.0;
            self.draw_picks(
                cx,
                bi,
                o,
                Rect::new(at.x, top, at.w, picks as f32 * PICK_ROW),
                acts,
            );
        }
        h
    }

    /// Stops of a row outside the view: Tab must still reach them.
    fn hidden_stops(&mut self, o: &'static Opt, list: &[String], r: Rect) {
        match o.kind {
            Kind::Flags(all) => {
                for i in 0..all.len() {
                    self.stops.push((Stop::Entry(o.key, i as u16), r));
                }
            }
            Kind::List | Kind::Regexes | Kind::Patterns => {
                for i in 0..list.len() {
                    let e = Rect::new(r.x, r.y + i as f32 * CTRL_H, r.w, CTRL_H);
                    self.stops.push((Stop::Entry(o.key, i as u16), e));
                }
                let f = Rect::new(r.x, r.bottom() - FIELD_H, r.w, FIELD_H);
                self.stops.push((Stop::Opt(o.key), f));
                if o.kind == Kind::Patterns {
                    self.stops.push((Stop::Part(o.key, 1), f));
                    self.stops.push((Stop::Part(o.key, 2), f));
                }
            }
            _ => self.stops.push((Stop::Opt(o.key), r)),
        }
    }

    fn chips_w(&self, cx: &mut Ctx, key: &str, all: &'static [&'static str]) -> f32 {
        all.iter()
            .map(|v| {
                (cx.m
                    .width(cx.p, rows::choice(key, v), FONT_SM, Weight::Medium)
                    + 16.0)
                    .round()
            })
            .sum::<f32>()
            + 4.0 * (all.len() - 1) as f32
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_control(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        o: &'static Opt,
        val: Option<&Value>,
        list: &[String],
        r: Rect,
        acts: &mut Vec<Act>,
    ) {
        let t = cx.t;
        let stop = Stop::Opt(o.key);
        match o.kind {
            Kind::Bool => {
                self.stops.push((stop, r));
                let on = val.and_then(Value::as_bool).unwrap_or(false);
                // The target is bigger than the switch.
                let area = r.inset(-8.0, -8.0);
                if widgets::hit(bi, area).clicked {
                    acts.push(Act::Focus(stop));
                    acts.push(Act::Set(o.key, json!(!on)));
                }
                widgets::toggle(cx.p, bi, r, on, t);
                if self.ring(stop) {
                    widgets::focus_ring(cx.p, r, r.h * 0.5, t);
                }
            }
            Kind::Num { min, max, .. } => self.draw_number(cx, bi, o, val, (min, max), r, acts),
            Kind::Choice(all) => {
                self.stops.push((stop, r));
                let cur = val.and_then(Value::as_str).unwrap_or(all[0]);
                let mut x = r.x;
                for v in all {
                    let on = cur == *v;
                    let c = self.draw_chip(cx, bi, x, r, rows::choice(o.key, v), on);
                    if c.1 {
                        acts.push(Act::Focus(stop));
                        acts.push(Act::Set(o.key, json!(v)));
                    }
                    x += c.0 + 4.0;
                }
                if self.ring(stop) {
                    let ring = Rect::new(r.x, r.center_v(CHIP_H), x - 4.0 - r.x, CHIP_H);
                    widgets::focus_ring(cx.p, ring, RADIUS_SM, t);
                }
            }
            Kind::Flags(all) => {
                let on = strings(val);
                let mut x = r.x;
                for (i, v) in all.iter().enumerate() {
                    let c = self.draw_chip(
                        cx,
                        bi,
                        x,
                        r,
                        rows::choice(o.key, v),
                        on.iter().any(|a| a == v),
                    );
                    let s = Stop::Entry(o.key, i as u16);
                    let b = Rect::new(x, r.center_v(CHIP_H), c.0, CHIP_H);
                    self.stops.push((s, b));
                    if self.ring(s) {
                        widgets::focus_ring(cx.p, b, RADIUS_SM, t);
                    }
                    if c.1 {
                        acts.push(Act::Focus(s));
                        acts.push(Act::Flag(o.key, i));
                    }
                    x += c.0 + 4.0;
                }
            }
            Kind::Theme => self.draw_theme(cx, bi, o, val, r, acts),
            Kind::Text { .. } | Kind::Argv | Kind::Font => {
                self.stops.push((stop, r));
                let focused = self.focus == Some(stop);
                let ph = rows::placeholder(o, 0);
                let clicked = match &mut self.typing {
                    Some(ty) if ty.key == o.key => {
                        widgets::input_box(cx.p, cx.m, bi, r, &mut ty.field, t, ph, focused)
                    }
                    _ => {
                        let mut f = TextInput::with_text(&text_of(o, val));
                        f.move_home();
                        let quiet = Input::default();
                        widgets::input_box(cx.p, cx.m, &quiet, r, &mut f, t, ph, false);
                        widgets::hit(bi, r).clicked
                    }
                };
                if clicked {
                    acts.push(Act::Focus(stop));
                    if o.kind == Kind::Font && self.pick.is_none() {
                        acts.push(Act::Pick(o.key));
                    }
                }
            }
            Kind::List | Kind::Regexes | Kind::Patterns => {
                self.draw_list(cx, bi, o, list, r, acts);
            }
        }
    }

    /// A chip; returns (width, clicked).
    fn draw_chip(
        &self,
        cx: &mut Ctx,
        bi: &Input,
        x: f32,
        r: Rect,
        label: &str,
        on: bool,
    ) -> (f32, bool) {
        let t = cx.t;
        let tw = cx.m.width(cx.p, label, FONT_SM, Weight::Medium);
        let w = (tw + 16.0).round();
        let c = Rect::new(x, r.center_v(CHIP_H), w, CHIP_H);
        let h = widgets::hit(bi, c);
        if on {
            cx.p.rect(c, RADIUS_SM, t.selected);
            cx.p.border(c, RADIUS_SM, HAIRLINE, t.hairline);
        }
        if let Some(f) = widgets::state_fill(t, h) {
            cx.p.rect(c, RADIUS_SM, f);
        }
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
        cx.p.text(
            (c.x + (c.w - tw) * 0.5).round(),
            c.center_v(lh),
            label,
            FONT_SM,
            Weight::Medium,
            if on { t.text } else { t.text_muted },
        );
        (w, h.clicked)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_number(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        o: &'static Opt,
        val: Option<&Value>,
        (min, max): (f64, f64),
        r: Rect,
        acts: &mut Vec<Act>,
    ) {
        let t = cx.t;
        let stop = Stop::Opt(o.key);
        self.stops.push((stop, r));
        let n = val.and_then(Value::as_f64);
        let minus = Rect::new(r.x, r.y, STEP, CTRL_H);
        let plus = Rect::new(r.right() - STEP, r.y, STEP, CTRL_H);
        let mid = Rect::new(minus.right(), r.y, NUM_W, CTRL_H);
        for (b, label, d, dead) in [
            (minus, "−", -1.0, n.is_some_and(|n| n <= min)),
            (plus, "+", 1.0, n.is_some_and(|n| n >= max)),
        ] {
            if dead {
                let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
                let w = cx.m.width(cx.p, label, FONT, Weight::Medium);
                cx.p.border(b, RADIUS_SM, HAIRLINE, t.hairline);
                cx.p.text(
                    (b.x + (b.w - w) * 0.5).round(),
                    b.center_v(lh),
                    label,
                    FONT,
                    Weight::Medium,
                    t.text_faint,
                );
            } else if widgets::button(cx.p, cx.m, bi, b, label, ButtonKind::Secondary, t) {
                acts.push(Act::Focus(stop));
                acts.push(Act::Step(o.key, d));
            }
        }
        if let Some(ty) = &mut self.typing
            && ty.key == o.key
        {
            let field = mid.inset(4.0, 0.0);
            widgets::input_box(cx.p, cx.m, bi, field, &mut ty.field, t, "", true);
        } else {
            let text = text_of(o, val);
            let (shown, color) = if text.is_empty() {
                (rows::placeholder(o, 0), t.text_muted)
            } else {
                (text.as_str(), t.text)
            };
            let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
            let w = cx.m.width(cx.p, shown, FONT, Weight::Regular);
            cx.m.draw_fit(
                cx.p,
                (mid.x + ((mid.w - w) * 0.5).max(2.0)).round(),
                mid.center_v(lh),
                shown,
                FONT,
                Weight::Regular,
                color,
                mid.w - 4.0,
            );
            if widgets::hit(bi, mid).clicked {
                acts.push(Act::Focus(stop));
                self.begin(cx.state, o.key);
            }
        }
        if self.ring(stop) {
            widgets::focus_ring(cx.p, r, RADIUS_SM, t);
        }
    }

    fn draw_theme(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        o: &'static Opt,
        val: Option<&Value>,
        r: Rect,
        acts: &mut Vec<Act>,
    ) {
        let t = cx.t;
        let stop = Stop::Opt(o.key);
        self.stops.push((stop, r));
        // An unset dark theme is the plain theme; an unset light one the built-in.
        let name = val
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(match o.key {
                "theme_light" => "Ladybird Day",
                _ => cx.state.config.as_ref().map_or("", |c| c.theme.as_str()),
            })
            .to_owned();
        let h = widgets::hit(bi, r);
        cx.p.rect(r, RADIUS_SM, t.surface2);
        if let Some(f) = widgets::state_fill(t, h) {
            cx.p.rect(r, RADIUS_SM, f);
        }
        cx.p.border(r, RADIUS_SM, HAIRLINE, t.hairline);
        let theme = crate::theme::by_name(self.themes(cx.state), &name);
        let x = r.x + 8.0;
        draw_swatch(cx, theme, x, r);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        cx.m.draw_fit(
            cx.p,
            x + SWATCH + 8.0,
            r.center_v(lh),
            &name,
            FONT,
            Weight::Regular,
            t.text,
            r.w - SWATCH - 40.0,
        );
        cx.p.icon(
            Rect::new(r.right() - 20.0, r.center_v(ICON), ICON, ICON),
            Icon::Chevron,
            t.text_muted,
        );
        if self.ring(stop) {
            widgets::focus_ring(cx.p, r, RADIUS_SM, t);
        }
        if h.clicked {
            acts.push(Act::Pick(o.key));
        }
    }

    /// The open list under a theme or font.
    fn draw_picks(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        o: &'static Opt,
        r: Rect,
        acts: &mut Vec<Act>,
    ) {
        let t = cx.t;
        let cursor = self.pick.as_ref().and_then(|p| p.cursor);
        let font = o.kind == Kind::Font;
        let names: Vec<String> = if font {
            self.fonts(cx.state)
        } else {
            self.themes(cx.state)
                .iter()
                .map(|x| x.name.clone())
                .collect()
        };
        // Fonts show one page around the cursor.
        let rows = (r.h / PICK_ROW).round() as usize;
        let first = if font {
            cursor.map_or(0, |c| c / FONT_ROWS * FONT_ROWS)
        } else {
            0
        };
        let current = self.value(cx.state, o);
        let current = current.as_ref().and_then(Value::as_str);
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        for (n, i) in (first..names.len()).take(rows).enumerate() {
            let b = Rect::new(r.x - 8.0, r.y + n as f32 * PICK_ROW, r.w + 16.0, PICK_ROW);
            let h = widgets::hit(bi, b);
            if cursor == Some(i) {
                cx.p.rect(b, RADIUS_SM, t.selected);
            } else if let Some(f) = widgets::state_fill(t, h) {
                cx.p.rect(b, RADIUS_SM, f);
            }
            let mut x = b.x + 8.0;
            if !font {
                let theme = self.themes(cx.state).get(i);
                draw_swatch(cx, theme, x, b);
                x += SWATCH + 8.0;
            }
            cx.m.draw_fit(
                cx.p,
                x,
                b.center_v(lh),
                &names[i],
                FONT,
                Weight::Regular,
                t.text,
                b.right() - 32.0 - x,
            );
            if current == Some(names[i].as_str()) {
                cx.p.icon(
                    Rect::new(b.right() - 8.0 - ICON, b.center_v(ICON), ICON, ICON),
                    Icon::Check,
                    t.text_muted,
                );
            }
            if h.clicked {
                acts.push(Act::Choose(o.key, i));
            }
        }
    }

    fn draw_list(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        o: &'static Opt,
        list: &[String],
        r: Rect,
        acts: &mut Vec<Act>,
    ) {
        let t = cx.t;
        let mono = o.kind != Kind::List || o.key == "font.features";
        let weight = if mono { Weight::Mono } else { Weight::Regular };
        let lh = cx.m.line_h(cx.p, FONT_SM, weight);
        for (i, e) in list.iter().enumerate() {
            let row = Rect::new(r.x, r.y + i as f32 * CTRL_H, r.w, CTRL_H);
            let b = Rect::new(row.right() - 24.0, row.center_v(24.0), 24.0, 24.0);
            let s = Stop::Entry(o.key, i as u16);
            self.stops.push((s, b));
            cx.m.draw_fit(
                cx.p,
                row.x + 8.0,
                row.center_v(lh),
                e,
                FONT_SM,
                weight,
                t.text,
                row.w - 44.0,
            );
            if widgets::icon_button_sized(cx.p, bi, b, Icon::Close, t.text_muted, 10.0, t) {
                acts.push(Act::RemoveEntry(o.key, i));
            }
            if self.ring(s) {
                widgets::focus_ring(cx.p, b, RADIUS_SM, t);
            }
        }
        let fy = r.y + list.len() as f32 * CTRL_H;
        let patterns = o.kind == Kind::Patterns;
        let parts: u8 = if patterns { 3 } else { 1 };
        let stacked = patterns && r.w < 420.0;
        let mut x = r.x;
        for p in 0..parts {
            let f = if stacked {
                Rect::new(r.x, fy + f32::from(p) * (FIELD_H + 4.0), r.w, FIELD_H)
            } else if patterns {
                let w = [0.24, 0.38, 0.38][p as usize] * (r.w - 16.0);
                Rect::new(x, fy, w.floor(), FIELD_H)
            } else {
                Rect::new(r.x, fy, r.w, FIELD_H)
            };
            x = f.right() + 8.0;
            let s = if p == 0 {
                Stop::Opt(o.key)
            } else {
                Stop::Part(o.key, p)
            };
            self.stops.push((s, f));
            let focused = self.focus == Some(s);
            let field = self.adds.entry((o.key, p)).or_default();
            let ph = rows::placeholder(o, p);
            if widgets::input_box(cx.p, cx.m, bi, f, field, t, ph, focused) {
                acts.push(Act::Focus(s));
            }
        }
    }

    fn draw_servers(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        mouse: &Input,
        at: Rect,
        acts: &mut Vec<Act>,
    ) -> f32 {
        let focus = self.focus;
        let ring = self.ring;
        self.servers
            .draw(cx, bi, mouse, at, focus, ring, &mut self.stops, acts)
    }

    // --- accessibility ----------------------------------------------------------------------

    /// The open panel for the accessibility tree.
    pub fn a11y_view(&self, st: &AppState) -> Snap {
        let rows = self
            .placed
            .iter()
            .filter_map(|(key, rect)| {
                let row = rows::find(key)?;
                let o = settings::find(key)?;
                let v = self.value(st, o);
                let value = match o.kind {
                    Kind::Bool => {
                        SnapValue::Switch(v.as_ref().and_then(Value::as_bool).unwrap_or(false))
                    }
                    Kind::Num { min, max, step, .. } => {
                        let u = unit(o.key);
                        SnapValue::Number {
                            v: v.as_ref().and_then(Value::as_f64).map(|n| n / u),
                            min: min / u,
                            max: max / u,
                            step: step / u,
                        }
                    }
                    Kind::Choice(all) => {
                        let cur = v.as_ref().and_then(Value::as_str).unwrap_or(all[0]);
                        SnapValue::Choice(
                            all.iter()
                                .map(|x| (*x, rows::choice(key, x), *x == cur))
                                .collect(),
                        )
                    }
                    Kind::Flags(all) => {
                        let on = strings(v.as_ref());
                        SnapValue::Flags(
                            all.iter()
                                .map(|x| (rows::choice(key, x), on.iter().any(|y| y == x)))
                                .collect(),
                        )
                    }
                    Kind::Theme | Kind::Font => {
                        let open = self.pick.as_ref().filter(|p| p.key == *key);
                        let options = match open {
                            Some(_) if o.kind == Kind::Font => self.fonts(st),
                            Some(_) => self.themes(st).iter().map(|t| t.name.clone()).collect(),
                            None => Vec::new(),
                        };
                        SnapValue::Pick {
                            value: self.typed(key).unwrap_or_else(|| text_of(o, v.as_ref())),
                            options,
                            cursor: open.and_then(|p| p.cursor),
                        }
                    }
                    Kind::Text { .. } | Kind::Argv => {
                        SnapValue::Text(self.typed(key).unwrap_or_else(|| text_of(o, v.as_ref())))
                    }
                    Kind::List | Kind::Regexes | Kind::Patterns => SnapValue::List {
                        entries: entries(o, v.as_ref()),
                        fields: (0..if o.kind == Kind::Patterns { 3 } else { 1 })
                            .map(|p| {
                                let text = self
                                    .adds
                                    .get(&(*key, p))
                                    .map(|f| f.text.clone())
                                    .unwrap_or_default();
                                (rows::placeholder(o, p), text)
                            })
                            .collect(),
                    },
                };
                Some(RowSnap {
                    key,
                    label: i18n::t(row.label),
                    hint: i18n::t(row.hint),
                    rect: *rect,
                    value,
                    error: self
                        .error
                        .as_ref()
                        .filter(|(k, _)| k == key)
                        .map(|(_, e)| e.clone()),
                    reset: overridden(st, key),
                })
            })
            .collect();
        let servers = self.query.text.trim().is_empty() && self.section == Section::Servers;
        Snap {
            panel: self.panel,
            section: self.section,
            query: self.query.text.clone(),
            focus: self.focus,
            rows,
            servers: servers.then(|| self.servers.a11y_view(st)),
            banner: super::toast::config_error(st).map(str::to_owned),
            stops: self.stops.clone(),
        }
    }

    fn typed(&self, key: &str) -> Option<String> {
        self.typing
            .as_ref()
            .filter(|t| t.key == key)
            .map(|t| t.field.text.clone())
    }
}

/// The open settings panel as the accessibility tree shows it.
#[derive(Clone, Debug)]
pub struct Snap {
    pub panel: Rect,
    pub section: Section,
    pub query: String,
    pub focus: Option<Stop>,
    pub rows: Vec<RowSnap>,
    pub servers: Option<servers::Snap>,
    pub banner: Option<String>,
    /// Every control with its rect, in tab order.
    pub stops: Vec<(Stop, Rect)>,
}

#[derive(Clone, Debug)]
pub struct RowSnap {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub rect: Rect,
    pub value: SnapValue,
    pub error: Option<String>,
    /// Set in settings.lua: can be reset.
    pub reset: bool,
}

#[derive(Clone, Debug)]
pub enum SnapValue {
    Switch(bool),
    Number {
        v: Option<f64>,
        min: f64,
        max: f64,
        step: f64,
    },
    /// (value, label, current)
    Choice(Vec<(&'static str, &'static str, bool)>),
    /// (label, on)
    Flags(Vec<(&'static str, bool)>),
    Text(String),
    Pick {
        value: String,
        options: Vec<String>,
        cursor: Option<usize>,
    },
    /// Entries, then the add fields as (label, text).
    List {
        entries: Vec<String>,
        fields: Vec<(&'static str, String)>,
    },
}

/// A theme's background with its accent as a dot.
fn draw_swatch(cx: &mut Ctx, theme: Option<&lb_proto::Theme>, x: f32, r: Rect) {
    let t = cx.t;
    let sw = Rect::new(x, r.center_v(SWATCH), SWATCH, SWATCH);
    let color = |s: Option<&str>| s.and_then(parse_hex).unwrap_or(t.surface2);
    cx.p.rect(sw, 4.0, color(theme.map(|x| x.background.as_str())));
    cx.p.border(sw, 4.0, HAIRLINE, t.hairline);
    widgets::dot(
        cx.p,
        sw.x + SWATCH * 0.5,
        sw.y + SWATCH * 0.5,
        DOT,
        color(theme.map(|x| x.ui.accent.as_str())),
        None,
    );
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
