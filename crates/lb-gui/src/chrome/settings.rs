//! Settings overlay: theme (live preview), terminal font size, options, servers (list,
//! remove, add) and a config reload. One centred panel; the body scrolls when the window is
//! too short.
//!
//! Every change is applied at once and persisted with the server's `config.set`, which writes
//! `$LADYBIRD_HOME/settings.lua` (the user's init.lua is never touched).
//!
//! Keyboard: Tab / Shift+Tab move through the theme list, the font stepper, the three option
//! switches, the language chips and the add-server fields. In the theme list Up/Down pick and
//! Enter or Space applies; on the stepper Left/Right (or -/+) change the size; Space or Enter
//! flips a switch; on the language row Left/Right pick a language.

use super::Ctx;
use super::style::*;
use super::widgets::{self, ButtonKind, Edit, TextInput};
use crate::i18n::{self, K};
use crate::model::{Conn, Intent, Overlay};
use crate::theme::parse_hex;
use crate::ui::{Icon, Input, Key, Rect, Weight};
use std::fmt::Write as _;

const PAD: f32 = 24.0;
const HEADER_H: f32 = 28.0;
const GAP: f32 = 16.0;
const TITLE_H: f32 = 24.0;
const ROW: f32 = 36.0;
const FORM_GAP: f32 = 8.0;
const ERR_H: f32 = 24.0;
const FIELD_H: f32 = 32.0;
const STEP: f32 = 28.0;
const SWATCH: f32 = 16.0;
/// Pixels per wheel unit.
const FONT_MIN: f32 = 8.0;
const FONT_MAX: f32 = 32.0;

const NAME: usize = 0;
const URL: usize = 1;
const TOKEN: usize = 2;
const FIELDS: usize = 3;
// Non-text focus stops.
const THEMES: usize = 3;
const FONT_STEP: usize = 4;
const OPT0: usize = 5;
/// Optional certificate fingerprint, shown only for wss:// URLs.
const FP: usize = 8;
/// The language chips (Automatic | English | 한국어).
const LANG: usize = 9;
/// Tab order, top to bottom as drawn. FP stays last: it is dropped when hidden.
const ORDER: [usize; 10] = [
    THEMES,
    FONT_STEP,
    OPT0,
    OPT0 + 1,
    OPT0 + 2,
    LANG,
    NAME,
    URL,
    TOKEN,
    FP,
];

/// The option switches: (label, `config.set` key, `config.get` settings key).
const OPTIONS: [(K, &str, &str); 3] = [
    (
        K::OptFollowSystem,
        "follow_system_appearance",
        "follow_system_appearance",
    ),
    (K::OptLigatures, "font.ligatures", "font_ligatures"),
    (K::OptStatusBar, "status_bar", "status_bar"),
];
/// The language switch: `locale` setting values, in the order drawn.
pub(crate) const LOCALES: [&str; 3] = ["auto", "en", "ko"];
const CHIP_H: f32 = 24.0;
const HINT_H: f32 = 20.0;
const TOGGLE_W: f32 = 28.0;
const TOGGLE_H: f32 = 16.0;

const ERR_REQUIRED: K = K::ErrRequired;
const ERR_SCHEME: K = K::ErrScheme;
const ERR_FP: K = K::ErrFingerprint;
const FP_PLACEHOLDER: K = K::FingerprintPlaceholder;

/// A pin-mismatch connection error (lb_remote::pin::TlsPlan::explain): the `host:port` to forget.
pub(crate) fn pin_mismatch(msg: &str) -> Option<&str> {
    if !msg.contains("does NOT match") {
        return None;
    }
    let hp = msg
        .rsplit("lb known forget ")
        .next()?
        .split_whitespace()
        .next()?;
    (!hp.is_empty()).then_some(hp)
}

/// Rows a server takes in the list: one, plus two for a pin-mismatch warning.
fn server_rows_h(st: &crate::model::AppState) -> f32 {
    st.servers
        .values()
        .map(|s| match &s.conn {
            Conn::Offline(m) if pin_mismatch(m).is_some() => ROW + 2.0 * ERR_H,
            _ => ROW,
        })
        .sum()
}

#[derive(Default)]
pub struct SettingsView {
    name: TextInput,
    url: TextInput,
    token: TextInput,
    fp: TextInput,
    /// What is drawn for the token: one '•' per char, caret mapped. The real token never
    /// reaches the painter.
    mask: TextInput,
    focus: Option<usize>,
    /// Keyboard cursor in the theme list.
    theme_cursor: usize,
    error: Option<&'static str>,
    scroll: f32,
    /// Fallback when the server has not sent `themes.list` yet.
    fallback: Vec<lb_proto::Theme>,
    font_label: String,
    font_label_for: Option<f32>,
    /// Mouse-only input for hidden body parts and the masked field (no keys, no preedit).
    mouse_in: Input,
}

/// Height of everything below the header.
/// `servers_h` is [`server_rows_h`]; `wss` adds the fingerprint row under the form.
fn body_h(themes: usize, servers_h: f32, error: bool, follow: bool, wss: bool) -> f32 {
    let theme = TITLE_H + themes as f32 * ROW + if follow { HINT_H } else { 0.0 };
    let font = TITLE_H + ROW;
    let opts = TITLE_H + (OPTIONS.len() + 1) as f32 * ROW;
    let srv = TITLE_H
        + servers_h
        + FORM_GAP
        + ROW
        + if wss { ROW } else { 0.0 }
        + if error { ERR_H } else { 0.0 };
    theme + GAP + font + GAP + opts + GAP + srv + GAP + ROW
}

fn setting_bool(st: &crate::model::AppState, key: &str) -> bool {
    st.config
        .as_ref()
        .and_then(|c| c.settings.get(key))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn setting_str<'a>(st: &'a crate::model::AppState, key: &str) -> Option<&'a str> {
    st.config
        .as_ref()
        .and_then(|c| c.settings.get(key))
        .and_then(|v| v.as_str())
}

/// The server whose settings.lua the panel writes: the local one, else the focused one.
pub(crate) fn config_server(st: &crate::model::AppState) -> Option<String> {
    super::data::servers(st)
        .find(|s| super::data::is_local(s))
        .map(|s| s.id.clone())
        .or_else(|| st.focus.as_ref().map(|f| f.server.clone()))
        .or_else(|| st.servers.keys().next().cloned())
}

/// Label of a language choice: "Automatic" in the current language, else the endonym.
pub(crate) fn locale_label(code: &str) -> &'static str {
    match code {
        "en" => i18n::Locale::En.endonym(),
        "ko" => i18n::Locale::Ko.endonym(),
        _ => i18n::t(K::LanguageAuto),
    }
}

/// Persist one setting (settings.lua via `config.set`).
fn persist(cx: &mut Ctx, key: &str, value: serde_json::Value) {
    if let Some(server) = config_server(cx.state) {
        cx.out.push(Intent::Call {
            server,
            method: "config.set".into(),
            params: serde_json::json!({ "key": key, "value": value }),
        });
    }
}

fn set_font(cx: &mut Ctx, v: f32) {
    cx.out.push(Intent::SetFontSize(v));
    persist(cx, "font.size", serde_json::json!(v));
}

/// Panel rect for a window and content height.
pub(crate) fn panel_rect(window: Rect, body: f32) -> Rect {
    let w = SETTINGS_W.min(window.w - 48.0).max(0.0);
    let want = PAD + HEADER_H + GAP + body + PAD;
    let h = want.min((window.h - 96.0).max(PAD * 2.0 + HEADER_H));
    let x = window.x + (window.w - w) * 0.5;
    let y = window.y + ((window.h - h) / 3.0).max(64.0);
    Rect::new(x, y, w, h).snap()
}

fn fmt_size(out: &mut String, v: f32) {
    out.clear();
    if v.fract() == 0.0 {
        let _ = write!(out, "{v:.0}");
    } else {
        let _ = write!(out, "{v:.1}");
    }
}

fn valid_url(url: &str) -> bool {
    ["ws://", "wss://", "unix://"]
        .iter()
        .any(|s| url.starts_with(s) && url.len() > s.len())
}

/// Byte offset of the `n`th char of `s` (or its length).
fn byte_of_char(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(b, _)| b)
}

/// Rows extend 8 px into the panel padding so their content lines up with section titles.
fn row_rect(inner: Rect, y: f32) -> Rect {
    Rect::new(inner.x - 8.0, y, inner.w + 16.0, ROW)
}

impl SettingsView {
    fn reset(&mut self) {
        self.name.clear();
        self.url.clear();
        self.token.clear();
        self.fp.clear();
        self.mask.clear();
        self.focus = None;
        self.theme_cursor = 0;
        self.error = None;
        self.scroll = 0.0;
    }

    fn field(&mut self, i: usize) -> &mut TextInput {
        match i {
            NAME => &mut self.name,
            URL => &mut self.url,
            FP => &mut self.fp,
            _ => &mut self.token,
        }
    }

    fn wss(&self) -> bool {
        self.url.text.trim_start().starts_with("wss://")
    }

    fn submit(&mut self, cx: &mut Ctx) {
        let name = self.name.text.trim();
        let url = self.url.text.trim();
        if name.is_empty() || url.is_empty() {
            self.error = Some(i18n::t(ERR_REQUIRED));
            return;
        }
        if !valid_url(url) {
            self.error = Some(i18n::t(ERR_SCHEME));
            return;
        }
        let fp = self.fp.text.trim();
        let fingerprint = if url.starts_with("wss://") && !fp.is_empty() {
            match lb_remote::pin::normalize(fp) {
                Some(f) => Some(f),
                None => {
                    self.error = Some(i18n::t(ERR_FP));
                    return;
                }
            }
        } else {
            None
        };
        cx.out.push(Intent::AddServer {
            name: name.to_string(),
            url: url.to_string(),
            token: self.token.text.clone(),
            fingerprint,
        });
        self.name.clear();
        self.url.clear();
        self.token.clear();
        self.fp.clear();
        self.mask.clear();
        self.error = None;
        self.focus = Some(NAME);
    }

    /// Keyboard: Tab cycling, then the focused stop. Returns true on Enter in a text field.
    fn handle_keys(&mut self, cx: &mut Ctx, themes: &[lb_proto::Theme]) -> bool {
        if !cx.keys {
            return false;
        }
        let input = cx.input;
        let tabs = input.keys.iter().filter(|k| **k == Key::Tab).count();
        // The fingerprint field exists only for wss:// URLs.
        let n = if self.wss() {
            ORDER.len()
        } else {
            ORDER.len() - 1
        };
        for _ in 0..tabs {
            let pos = self
                .focus
                .and_then(|f| ORDER[..n].iter().position(|o| *o == f));
            let next = match (pos, input.mods.shift) {
                (None, false) => 0,
                (None, true) => n - 1,
                (Some(i), false) => (i + 1) % n,
                (Some(i), true) => (i + n - 1) % n,
            };
            self.focus = Some(ORDER[next]);
            if ORDER[next] == THEMES {
                self.theme_cursor = themes
                    .iter()
                    .position(|t| t.name == cx.state.theme.name)
                    .unwrap_or(0);
            }
        }
        let Some(f) = self.focus else {
            return false;
        };
        let activate = input.keys.contains(&Key::Enter) || input.text == " ";
        match f {
            THEMES => {
                let n = themes.len();
                if n == 0 {
                    return false;
                }
                for k in &input.keys {
                    match k {
                        Key::Up => self.theme_cursor = (self.theme_cursor + n - 1) % n,
                        Key::Down => self.theme_cursor = (self.theme_cursor + 1) % n,
                        Key::Home => self.theme_cursor = 0,
                        Key::End => self.theme_cursor = n - 1,
                        _ => {}
                    }
                }
                self.theme_cursor = self.theme_cursor.min(n - 1);
                if activate {
                    let name = themes[self.theme_cursor].name.clone();
                    cx.out.push(Intent::SetTheme(name.clone()));
                    persist(cx, "theme", serde_json::json!(name));
                }
                false
            }
            FONT_STEP => {
                let fs = cx.state.font_size;
                let mut v = fs;
                for k in &input.keys {
                    match k {
                        Key::Left | Key::Down => v -= 1.0,
                        Key::Right | Key::Up => v += 1.0,
                        _ => {}
                    }
                }
                for c in input.text.chars() {
                    match c {
                        '-' => v -= 1.0,
                        '+' | '=' => v += 1.0,
                        _ => {}
                    }
                }
                let v = v.clamp(FONT_MIN, FONT_MAX);
                if v != fs {
                    set_font(cx, v);
                }
                false
            }
            LANG => {
                let cur = setting_str(cx.state, "locale").unwrap_or("auto");
                let n = LOCALES.len();
                let mut i = LOCALES.iter().position(|c| *c == cur).unwrap_or(0);
                for k in &input.keys {
                    match k {
                        Key::Left | Key::Up => i = (i + n - 1) % n,
                        Key::Right | Key::Down => i = (i + 1) % n,
                        Key::Home => i = 0,
                        Key::End => i = n - 1,
                        _ => {}
                    }
                }
                if LOCALES[i] != cur {
                    persist(cx, "locale", serde_json::json!(LOCALES[i]));
                }
                false
            }
            o if (OPT0..OPT0 + OPTIONS.len()).contains(&o) => {
                if activate {
                    let (_, key, read) = OPTIONS[o - OPT0];
                    let on = setting_bool(cx.state, read);
                    persist(cx, key, serde_json::json!(!on));
                }
                false
            }
            _ => match self.field(f).handle(input) {
                Edit::Submit => true,
                Edit::Changed => {
                    self.error = None;
                    false
                }
                _ => false,
            },
        }
    }

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        if self.fallback.is_empty() && cx.state.themes.is_empty() {
            self.fallback = crate::theme::builtin();
        }
        let fallback = std::mem::take(&mut self.fallback);
        self.draw_inner(cx, opened, &fallback);
        self.fallback = fallback;
    }

    fn draw_inner(&mut self, cx: &mut Ctx, opened: bool, fallback: &[lb_proto::Theme]) {
        if opened {
            self.reset();
        }
        if cx.escape() {
            cx.close(Overlay::Settings);
            return;
        }
        let st = cx.state;
        let themes: &[lb_proto::Theme] = if st.themes.is_empty() {
            fallback
        } else {
            &st.themes
        };
        if self.handle_keys(cx, themes) {
            self.submit(cx);
        }
        let t = cx.t;
        let follow = setting_bool(st, "follow_system_appearance");
        if self.focus == Some(FP) && !self.wss() {
            self.focus = Some(URL);
        }
        let wss = self.wss();
        let body = body_h(
            themes.len(),
            server_rows_h(st),
            self.error.is_some(),
            follow,
            wss,
        );
        let pr = panel_rect(cx.window, body);
        let input = cx.input;

        if input.clicked && !pr.contains(input.mouse) {
            cx.close(Overlay::Settings);
            return;
        }

        widgets::panel(cx.p, pr, t);
        let inner = pr.inset(PAD, PAD);

        // Header.
        let (head, rest) = inner.take_top(HEADER_H);
        let lh_lg = cx.m.line_h(cx.p, FONT_LG, Weight::Medium);
        cx.m.draw_fit(
            cx.p,
            head.x,
            head.center_v(lh_lg),
            i18n::t(K::Settings),
            FONT_LG,
            Weight::Medium,
            t.text,
            head.w - HEADER_H - 8.0,
        );
        let close = Rect::new(head.right() - HEADER_H, head.y, HEADER_H, HEADER_H);
        if widgets::icon_button(cx.p, input, close, Icon::Close, t.text_muted, t) {
            cx.close(Overlay::Settings);
        }

        // Scrollable body.
        let view = Rect::new(
            rest.x - 8.0,
            rest.y + GAP,
            rest.w + 16.0,
            (rest.h - GAP).max(0.0),
        );
        let max_scroll = (body - view.h).max(0.0);
        if input.scroll != 0.0 && pr.contains(input.mouse) {
            self.scroll += wheel_px(input.scroll);
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);

        // Mouse for the body only while the pointer is inside the visible part.
        let inside = view.contains(input.mouse);
        self.mouse_in.mouse = if inside { input.mouse } else { (-1e6, -1e6) };
        self.mouse_in.clicked = inside && input.clicked;
        self.mouse_in.double = inside && input.double;
        self.mouse_in.down = inside && input.down;
        self.mouse_in.released = input.released;
        self.mouse_in.time = input.time;
        let bi: &Input = if inside { input } else { &self.mouse_in };

        cx.p.push_clip(view);
        let mut y = (view.y - self.scroll).round();
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);

        // Theme.
        cx.p.text(
            inner.x,
            y,
            i18n::t(K::Theme),
            FONT_SM,
            Weight::Medium,
            t.text_muted,
        );
        y += TITLE_H;
        let light = setting_str(st, "theme_light");
        let dark = setting_str(st, "theme_dark");
        for (i, th) in themes.iter().enumerate() {
            let r = row_rect(inner, y);
            let h = widgets::hit(bi, r);
            if h.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if self.focus == Some(THEMES) && i == self.theme_cursor {
                cx.p.rect(r, RADIUS_SM, t.selected);
                cx.p.border(r, RADIUS_SM, HAIRLINE, t.focus_ring);
            }
            let sw = Rect::new(inner.x, r.center_v(SWATCH), SWATCH, SWATCH);
            cx.p.rect(sw, 4.0, parse_hex(&th.background).unwrap_or(t.surface2));
            cx.p.border(sw, 4.0, HAIRLINE, t.hairline);
            widgets::dot(
                cx.p,
                sw.x + SWATCH * 0.5,
                sw.y + SWATCH * 0.5,
                DOT,
                parse_hex(&th.ui.accent).unwrap_or(t.surface2),
                None,
            );
            let current = th.name == st.theme.name;
            let tx = sw.right() + 12.0;
            // With appearance following, mark the light and dark picks.
            let tag = if !follow {
                None
            } else if Some(th.name.as_str()) == dark {
                Some(i18n::t(K::Dark))
            } else if Some(th.name.as_str()) == light {
                Some(i18n::t(K::Light))
            } else {
                None
            };
            let mut right = inner.right() - ICON - 12.0;
            if let Some(tag) = tag {
                let w = cx.m.width(cx.p, tag, FONT_XS, Weight::Regular);
                right -= w + 8.0;
                let lh_xs = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
                cx.p.text(
                    right + 8.0,
                    r.center_v(lh_xs),
                    tag,
                    FONT_XS,
                    Weight::Regular,
                    t.text_faint,
                );
            }
            cx.m.draw_fit(
                cx.p,
                tx,
                r.center_v(lh),
                &th.name,
                FONT,
                Weight::Regular,
                t.text,
                right - tx,
            );
            if current {
                cx.p.icon(
                    Rect::new(inner.right() - ICON, r.center_v(ICON), ICON, ICON),
                    Icon::Check,
                    t.text_muted,
                );
            }
            if h.clicked {
                self.theme_cursor = i;
                let name = serde_json::json!(th.name);
                if follow && input.mods.shift {
                    persist(cx, "theme_light", name);
                } else if follow && input.mods.alt {
                    persist(cx, "theme_dark", name);
                } else if !current {
                    cx.out.push(Intent::SetTheme(th.name.clone()));
                    persist(cx, "theme", name);
                }
            }
            y += ROW;
        }
        if follow {
            let lh_xs = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
            cx.m.draw_fit(
                cx.p,
                inner.x,
                y + (HINT_H - lh_xs) * 0.5,
                i18n::t(K::ThemeClickHint),
                FONT_XS,
                Weight::Regular,
                t.text_faint,
                inner.w,
            );
            y += HINT_H;
        }
        y += GAP;

        // Font size.
        cx.p.text(
            inner.x,
            y,
            i18n::t(K::FontSize),
            FONT_SM,
            Weight::Medium,
            t.text_muted,
        );
        y += TITLE_H;
        {
            let r = Rect::new(inner.x, y, inner.w, ROW);
            cx.p.text(
                inner.x,
                r.center_v(lh),
                i18n::t(K::TerminalFont),
                FONT,
                Weight::Regular,
                t.text,
            );
            let plus = Rect::new(inner.right() - STEP, r.center_v(STEP), STEP, STEP);
            let val = Rect::new(plus.x - 40.0, r.y, 40.0, ROW);
            let minus = Rect::new(val.x - STEP, plus.y, STEP, STEP);
            let fs = st.font_size;
            if self.focus == Some(FONT_STEP) {
                let ring = Rect::new(
                    minus.x - 4.0,
                    minus.y - 4.0,
                    plus.right() - minus.x + 8.0,
                    STEP + 8.0,
                );
                cx.p.border(ring, RADIUS_SM, HAIRLINE, t.focus_ring);
            }
            if widgets::button(cx.p, cx.m, bi, minus, "−", ButtonKind::Secondary, t) {
                let v = (fs - 1.0).clamp(FONT_MIN, FONT_MAX);
                if v != fs {
                    set_font(cx, v);
                }
            }
            if self.font_label_for != Some(fs) {
                fmt_size(&mut self.font_label, fs);
                self.font_label_for = Some(fs);
            }
            let w = cx.m.width(cx.p, &self.font_label, FONT, Weight::Regular);
            cx.p.text(
                (val.x + (val.w - w) * 0.5).round(),
                val.center_v(lh),
                &self.font_label,
                FONT,
                Weight::Regular,
                t.text,
            );
            if widgets::button(cx.p, cx.m, bi, plus, "+", ButtonKind::Secondary, t) {
                let v = (fs + 1.0).clamp(FONT_MIN, FONT_MAX);
                if v != fs {
                    set_font(cx, v);
                }
            }
        }
        y += ROW + GAP;

        // Options.
        cx.p.text(
            inner.x,
            y,
            i18n::t(K::Options),
            FONT_SM,
            Weight::Medium,
            t.text_muted,
        );
        y += TITLE_H;
        for (i, (label, key, read)) in OPTIONS.iter().enumerate() {
            let r = Rect::new(inner.x, y, inner.w, ROW);
            cx.m.draw_fit(
                cx.p,
                inner.x,
                r.center_v(lh),
                i18n::t(*label),
                FONT,
                Weight::Regular,
                t.text,
                inner.w - TOGGLE_W - 12.0,
            );
            let sw = Rect::new(
                inner.right() - TOGGLE_W,
                r.center_v(TOGGLE_H),
                TOGGLE_W,
                TOGGLE_H,
            );
            if self.focus == Some(OPT0 + i) {
                cx.p.border(
                    sw.inset(-3.0, -3.0),
                    RADIUS_SM + 3.0,
                    HAIRLINE,
                    t.focus_ring,
                );
            }
            let on = setting_bool(st, read);
            if widgets::toggle(cx.p, bi, sw, on, t) {
                self.focus = Some(OPT0 + i);
                persist(cx, key, serde_json::json!(!on));
            }
            y += ROW;
        }
        // Language: Automatic | English | 한국어 (each language in its own script).
        {
            let r = Rect::new(inner.x, y, inner.w, ROW);
            let cur = setting_str(st, "locale").unwrap_or("auto");
            let mut x = inner.right();
            let lh_sm = cx.m.line_h(cx.p, FONT_SM, Weight::Medium);
            let mut chips = [Rect::default(); 3];
            for (i, code) in LOCALES.iter().enumerate().rev() {
                let label = locale_label(code);
                let w = (cx.m.width(cx.p, label, FONT_SM, Weight::Medium) + 16.0).round();
                x -= w;
                chips[i] = Rect::new(x, r.center_v(CHIP_H), w, CHIP_H);
                x -= 4.0;
            }
            if self.focus == Some(LANG) {
                let ring = Rect::new(x + 4.0, r.center_v(CHIP_H), inner.right() - x - 4.0, CHIP_H);
                cx.p.border(
                    ring.inset(-3.0, -3.0),
                    RADIUS_SM + 3.0,
                    HAIRLINE,
                    t.focus_ring,
                );
            }
            cx.m.draw_fit(
                cx.p,
                inner.x,
                r.center_v(lh),
                i18n::t(K::Language),
                FONT,
                Weight::Regular,
                t.text,
                (x - inner.x - 8.0).max(0.0),
            );
            for (i, code) in LOCALES.iter().enumerate() {
                let c = chips[i];
                let on = cur == *code;
                let h = widgets::hit(bi, c);
                if on {
                    cx.p.rect(c, RADIUS_SM, t.selected);
                }
                if let Some(f) = widgets::state_fill(t, h) {
                    cx.p.rect(c, RADIUS_SM, f);
                }
                let label = locale_label(code);
                let w = cx.m.width(cx.p, label, FONT_SM, Weight::Medium);
                cx.p.text(
                    (c.x + (c.w - w) * 0.5).round(),
                    c.center_v(lh_sm),
                    label,
                    FONT_SM,
                    Weight::Medium,
                    if on { t.text } else { t.text_muted },
                );
                if h.clicked {
                    self.focus = Some(LANG);
                }
                if h.clicked && !on {
                    persist(cx, "locale", serde_json::json!(code));
                }
            }
            y += ROW;
        }
        y += GAP;

        // Servers.
        cx.p.text(
            inner.x,
            y,
            i18n::t(K::Servers),
            FONT_SM,
            Weight::Medium,
            t.text_muted,
        );
        y += TITLE_H;
        let lh_xs = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let remove_w = (cx.m.width(cx.p, i18n::t(K::Remove), FONT, Weight::Medium) + 16.0).round();
        for s in super::data::servers(st) {
            let r = Rect::new(inner.x, y, inner.w, ROW);
            let color = match s.conn {
                Conn::Online => t.done,
                Conn::Connecting => t.waiting,
                Conn::Offline(_) => t.failed,
            };
            widgets::dot(cx.p, inner.x + DOT * 0.5, r.y + ROW * 0.5, DOT, color, None);
            let local = super::data::is_local(s);
            let right = if local {
                inner.right()
            } else {
                let b = Rect::new(inner.right() - remove_w, r.center_v(STEP), remove_w, STEP);
                if widgets::button(cx.p, cx.m, bi, b, i18n::t(K::Remove), ButtonKind::Ghost, t) {
                    cx.out.push(Intent::RemoveServer(s.id.clone()));
                }
                b.x - 8.0
            };
            let nx = inner.x + DOT + 12.0;
            let nw = cx.m.draw_fit(
                cx.p,
                nx,
                r.center_v(lh),
                &s.name,
                FONT,
                Weight::Regular,
                t.text,
                (right - nx) * 0.5,
            );
            let ux = nx + nw + 8.0;
            cx.m.draw_fit(
                cx.p,
                ux,
                r.center_v(lh_xs),
                &s.url,
                FONT_SM,
                Weight::Regular,
                t.text_faint,
                right - ux,
            );
            y += ROW;
            if let Conn::Offline(msg) = &s.conn
                && let Some(hp) = pin_mismatch(msg)
            {
                // Pin mismatch: say so plainly, with the one command that clears it.
                cx.m.draw_fit(
                    cx.p,
                    nx,
                    y + (ERR_H - lh_xs) * 0.5,
                    i18n::t(K::PinMismatch),
                    FONT_SM,
                    Weight::Regular,
                    t.failed,
                    inner.right() - nx,
                );
                y += ERR_H;
                let hint = i18n::f(K::PinForgetHint, &[hp]);
                cx.m.draw_fit(
                    cx.p,
                    nx,
                    y + (ERR_H - lh_xs) * 0.5,
                    &hint,
                    FONT_SM,
                    Weight::Regular,
                    t.text_muted,
                    inner.right() - nx,
                );
                y += ERR_H;
            }
        }
        y += FORM_GAP;

        // Add form: name, url, token, Add.
        let submit;
        {
            let add_w = 64.0;
            let name_w = 128.0;
            let token_w = 112.0;
            let url_w = (inner.w - name_w - token_w - add_w - 3.0 * FORM_GAP).max(0.0);
            let fy = y + (ROW - FIELD_H) * 0.5;
            let mut x = inner.x;
            let mut rects = [Rect::default(); FIELDS];
            for (i, w) in [name_w, url_w, token_w].into_iter().enumerate() {
                rects[i] = Rect::new(x, fy, w, FIELD_H);
                x += w + FORM_GAP;
            }
            let add = Rect::new(x, fy, add_w, FIELD_H);
            let mut clicked_field = None;
            let ph = [
                i18n::t(K::ServerName),
                "ws://host:7711/ws",
                i18n::t(K::ServerToken),
            ];
            for i in [NAME, URL] {
                let field = if i == NAME {
                    &mut self.name
                } else {
                    &mut self.url
                };
                let focused = self.focus == Some(i);
                if widgets::input_box(cx.p, cx.m, bi, rects[i], field, t, ph[i], focused) {
                    clicked_field = Some(i);
                }
            }
            // Token: draw the mask, then carry mouse caret placement back to the real text.
            self.mask.text.clear();
            for _ in self.token.text.chars() {
                self.mask.text.push('•');
            }
            let bullet = '•'.len_utf8();
            let ci = |s: &str, b: usize| s[..b.min(s.len())].chars().count();
            self.mask.caret = ci(&self.token.text, self.token.caret) * bullet;
            self.mask.anchor = ci(&self.token.text, self.token.anchor) * bullet;
            let focused = self.focus == Some(TOKEN);
            let (mc, ma) = (self.mask.caret, self.mask.anchor);
            if widgets::input_box(
                cx.p,
                cx.m,
                &self.mouse_in,
                rects[TOKEN],
                &mut self.mask,
                t,
                ph[TOKEN],
                focused,
            ) {
                clicked_field = Some(TOKEN);
            }
            if (self.mask.caret, self.mask.anchor) != (mc, ma) {
                self.token.caret = byte_of_char(&self.token.text, self.mask.caret / bullet);
                self.token.anchor = byte_of_char(&self.token.text, self.mask.anchor / bullet);
            }
            if clicked_field.is_some() {
                self.focus = clicked_field;
            }
            submit = widgets::button(cx.p, cx.m, bi, add, i18n::t(K::Add), ButtonKind::Primary, t);
            y += ROW;
            if wss {
                let r = Rect::new(
                    inner.x,
                    y + (ROW - FIELD_H) * 0.5,
                    rects[TOKEN].right() - inner.x,
                    FIELD_H,
                );
                let focused = self.focus == Some(FP);
                if widgets::input_box(
                    cx.p,
                    cx.m,
                    bi,
                    r,
                    &mut self.fp,
                    t,
                    i18n::t(FP_PLACEHOLDER),
                    focused,
                ) {
                    self.focus = Some(FP);
                }
                y += ROW;
            }
            if let Some(e) = self.error {
                cx.m.draw_fit(
                    cx.p,
                    inner.x,
                    y + (ERR_H - lh_xs) * 0.5,
                    e,
                    FONT_SM,
                    Weight::Regular,
                    t.failed,
                    inner.w,
                );
                y += ERR_H;
            }
        }
        y += GAP;

        // Footer.
        {
            let reload = i18n::t(K::ActReloadConfig);
            let w = (cx.m.width(cx.p, reload, FONT, Weight::Medium) + 24.0).round();
            let b = Rect::new(inner.x, y + (ROW - FIELD_H) * 0.5, w, FIELD_H);
            if widgets::button(cx.p, cx.m, bi, b, reload, ButtonKind::Secondary, t) {
                let server = st
                    .focus
                    .as_ref()
                    .map(|f| f.server.clone())
                    .or_else(|| st.servers.keys().next().cloned());
                if let Some(server) = server {
                    cx.out.push(Intent::Call {
                        server,
                        method: "config.reload".into(),
                        params: serde_json::json!({}),
                    });
                }
            }
        }
        cx.p.pop_clip();
        if submit {
            self.submit(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::testing::{Recorder, fixture};
    use crate::chrome::text::Measurer;
    use crate::model::AppState;
    use crate::theme::Resolved;
    use crate::ui::Mods;

    const WIN: Rect = Rect::new(0.0, 0.0, 1000.0, 700.0);

    fn frame(
        v: &mut SettingsView,
        st: &AppState,
        input: &Input,
        opened: bool,
    ) -> (Recorder, Vec<Intent>) {
        let mut rec = Recorder::default();
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut out = Vec::new();
        let mut cx = Ctx {
            p: &mut rec,
            m: &mut m,
            input,
            state: st,
            t: &t,
            out: &mut out,
            keys: true,
            window: WIN,
            redraw_in: None,
        };
        v.draw(&mut cx, opened);
        assert_eq!(rec.clip_depth, 0, "unbalanced clips");
        (rec, out)
    }

    fn click_at(p: (f32, f32)) -> Input {
        Input {
            mouse: (p.0 + 2.0, p.1 + 4.0),
            clicked: true,
            down: true,
            ..Default::default()
        }
    }

    fn click_text(v: &mut SettingsView, st: &AppState, label: &str) -> Vec<Intent> {
        let (rec, _) = frame(v, st, &Input::default(), false);
        let pos = rec
            .text_pos(label)
            .unwrap_or_else(|| panic!("{label:?} not drawn:\n{}", rec.dump()));
        frame(v, st, &click_at(pos), false).1
    }

    fn typed(s: &str) -> Input {
        Input {
            text: s.into(),
            ..Default::default()
        }
    }

    fn keys(k: &[Key], mods: Mods) -> Input {
        Input {
            keys: k.to_vec(),
            mods,
            ..Default::default()
        }
    }

    fn closes(out: &[Intent]) -> bool {
        out.iter().any(|i| {
            matches!(
                i,
                Intent::SetOverlay {
                    which: Overlay::Settings,
                    open: false
                }
            )
        })
    }

    #[test]
    fn settings_draws_sections_and_themes() {
        let st = fixture();
        let mut v = SettingsView::default();
        let (rec, out) = frame(&mut v, &st, &Input::default(), true);
        assert!(out.is_empty(), "{out:?}");
        for s in [
            "Settings",
            "Theme",
            "Font size",
            "Servers",
            "Terminal font",
            "13",
            "Reload config",
        ] {
            assert!(rec.has_text(s), "missing {s}:\n{}", rec.dump());
        }
        for th in &st.themes {
            assert!(rec.has_text(&th.name), "{}", th.name);
        }
        assert_eq!(rec.count_shadows(), 1);
        // Exactly one check: the current theme.
        let checks = rec.icons().iter().filter(|i| **i == Icon::Check).count();
        assert_eq!(checks, 1);
    }

    #[test]
    fn settings_click_theme_emits_set_theme() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let out = click_text(&mut v, &st, "Ladybird Day");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::SetTheme(n) if n == "Ladybird Day")),
            "{out:?}"
        );
    }

    #[test]
    fn settings_empty_themes_fall_back_to_builtin() {
        let mut st = fixture();
        st.themes.clear();
        let mut v = SettingsView::default();
        let (rec, _) = frame(&mut v, &st, &Input::default(), true);
        assert!(rec.has_text("Ladybird Night") && rec.has_text("Ladybird Day"));
    }

    #[test]
    fn settings_font_stepper() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let out = click_text(&mut v, &st, "+");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::SetFontSize(s) if *s == 14.0)),
            "{out:?}"
        );
        let out = click_text(&mut v, &st, "−");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::SetFontSize(s) if *s == 12.0)),
            "{out:?}"
        );
        let mut big = fixture();
        big.font_size = 32.0;
        let out = click_text(&mut v, &big, "+");
        assert!(
            !out.iter().any(|i| matches!(i, Intent::SetFontSize(_))),
            "{out:?}"
        );
        let mut frac = fixture();
        frac.font_size = 13.5;
        let (rec, _) = frame(&mut v, &frac, &Input::default(), false);
        assert!(rec.has_text("13.5"));
    }

    #[test]
    fn settings_remove_only_for_remote() {
        let st = fixture();
        let mut v = SettingsView::default();
        let (rec, _) = frame(&mut v, &st, &Input::default(), true);
        let removes = rec.texts().iter().filter(|s| **s == "Remove").count();
        assert_eq!(removes, 1, "{}", rec.dump());
        assert!(rec.has_text("this Mac") && rec.has_text("build-box"));
        let out = click_text(&mut v, &st, "Remove");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::RemoveServer(id) if id == "build")),
            "{out:?}"
        );
    }

    #[test]
    fn settings_add_server_flow_and_token_masked() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let secret = "s3cr3t-tok";
        let mut seen = Vec::new();
        // Click Name, type; Tab to URL, type; Tab to token, type; Enter.
        click_text(&mut v, &st, "Name");
        let steps = [
            typed("box"),
            keys(&[Key::Tab], Mods::default()),
            typed("ws://box:7711/ws"),
            keys(&[Key::Tab], Mods::default()),
            typed(secret),
            Input::default(),
        ];
        for s in &steps {
            let (rec, out) = frame(&mut v, &st, s, false);
            assert!(out.is_empty(), "{out:?}");
            seen.extend(rec.texts().iter().map(|s| s.to_string()));
            if s.text == secret {
                assert!(rec.has_text("••••••••••"), "{}", rec.dump());
            }
        }
        assert!(
            !seen.iter().any(|s| s.contains(secret)),
            "token leaked to painter"
        );
        let (rec, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
        assert!(!rec.has_text(secret));
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::AddServer { name, url, token, .. }
                if name == "box" && url == "ws://box:7711/ws" && token == secret)),
            "{out:?}"
        );
        // Fields cleared.
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(rec.has_text("Name") && rec.has_text("ws://host:7711/ws") && rec.has_text("Token"));
    }

    #[test]
    fn settings_shift_tab_cycles_back_and_add_button() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let shift = Mods {
            shift: true,
            ..Default::default()
        };
        frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false); // Theme list
        frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // wraps to Token
        frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // URL
        frame(&mut v, &st, &typed("wss://x/ws"), false);
        frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // Name
        frame(&mut v, &st, &typed("x"), false);
        let out = click_text(&mut v, &st, "Add");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::AddServer { name, url, token, .. }
                if name == "x" && url == "wss://x/ws" && token.is_empty())),
            "{out:?}"
        );
    }

    #[test]
    fn wss_url_shows_fingerprint_field_and_validates_it() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(
            !rec.has_text(i18n::t(FP_PLACEHOLDER)),
            "hidden for an empty URL"
        );
        click_text(&mut v, &st, "Name");
        frame(&mut v, &st, &typed("box"), false);
        frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false);
        frame(&mut v, &st, &typed("wss://box:7711/ws"), false);
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(rec.has_text(i18n::t(FP_PLACEHOLDER)), "{}", rec.dump());
        // URL -> Token -> Fingerprint by keyboard.
        frame(
            &mut v,
            &st,
            &keys(&[Key::Tab, Key::Tab], Mods::default()),
            false,
        );
        assert_eq!(v.focus, Some(FP));
        frame(&mut v, &st, &typed("sha256:nope"), false);
        let (_, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
        assert!(out.is_empty(), "{out:?}");
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(rec.has_text(i18n::t(ERR_FP)), "{}", rec.dump());
        v.fp.clear();
        let hex = "AB".repeat(32);
        frame(&mut v, &st, &typed(&hex), false);
        let (_, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
        let want = format!("sha256:{}", "ab".repeat(32));
        assert!(
            out.iter().any(
                |i| matches!(i, Intent::AddServer { url, fingerprint: Some(f), .. }
                if url == "wss://box:7711/ws" && *f == want)
            ),
            "{out:?}"
        );
        // A ws:// URL never carries a fingerprint and skips the field.
        frame(&mut v, &st, &typed("b"), false);
        frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false);
        frame(&mut v, &st, &typed("ws://b/ws"), false);
        frame(
            &mut v,
            &st,
            &keys(&[Key::Tab, Key::Tab], Mods::default()),
            false,
        );
        assert_eq!(v.focus, Some(THEMES), "wraps past the hidden field");
    }

    #[test]
    fn pin_mismatch_shows_inline_with_forget_hint() {
        let mut st = fixture();
        let msg = "TLS certificate of build:7711 does NOT match the pinned in /h/known_servers.json \
                   fingerprint.\n  expected: sha256:aa\n  presented: sha256:bb\nSomeone may be \
                   intercepting this connection.\nCheck the fingerprint on the server, then if the \
                   change is expected run: lb known forget build:7711";
        assert_eq!(pin_mismatch(msg), Some("build:7711"));
        assert_eq!(pin_mismatch("connect timed out"), None);
        let id = st.servers.keys().find(|k| *k != "local").cloned();
        let id = id.unwrap_or_else(|| {
            let mut s = st.servers["local"].clone();
            s.id = "r1".into();
            s.name = "build".into();
            st.servers.insert("r1".into(), s);
            "r1".into()
        });
        st.servers.get_mut(&id).unwrap().conn = Conn::Offline(msg.into());
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(
            rec.has_text("Certificate does not match the pinned fingerprint"),
            "{}",
            rec.dump()
        );
        assert!(rec.has_text("If the change is expected, run: lb known forget build:7711"));
    }

    #[test]
    fn settings_invalid_url_shows_error() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        click_text(&mut v, &st, "Name");
        frame(&mut v, &st, &typed("box"), false);
        frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false);
        frame(&mut v, &st, &typed("http://box"), false);
        let (_, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
        assert!(out.is_empty(), "{out:?}");
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(rec.has_text(i18n::t(ERR_SCHEME)), "{}", rec.dump());
        // Empty form: required error.
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let out = click_text(&mut v, &st, "Add");
        assert!(out.is_empty(), "{out:?}");
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(rec.has_text(i18n::t(ERR_REQUIRED)));
        // Reopening resets the form and error.
        let (rec, _) = frame(&mut v, &st, &Input::default(), true);
        assert!(!rec.has_text(i18n::t(ERR_REQUIRED)));
    }

    #[test]
    fn settings_reload_calls_focused_server() {
        let mut st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        // The footer sits below the fold of a 700 px window: scroll the body to the end.
        let wheel = Input {
            mouse: (500.0, 300.0),
            scroll: -400.0,
            ..Default::default()
        };
        frame(&mut v, &st, &wheel, false);
        let out = click_text(&mut v, &st, "Reload config");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { server, method, .. }
                if server == "local" && method == "config.reload")),
            "{out:?}"
        );
        st.focus = None;
        let out = click_text(&mut v, &st, "Reload config");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { server, .. } if server == "build")),
            "first server by id: {out:?}"
        );
    }

    #[test]
    fn settings_escape_and_outside_click_close() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let (_, out) = frame(&mut v, &st, &keys(&[Key::Escape], Mods::default()), false);
        assert!(closes(&out), "{out:?}");
        let (_, out) = frame(&mut v, &st, &click_at((2.0, 2.0)), false);
        assert!(closes(&out), "{out:?}");
        // A click inside the panel on nothing does not close.
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        let p = rec.text_pos("Settings").unwrap_or_default();
        let (_, out) = frame(&mut v, &st, &click_at((p.0 + 200.0, p.1)), false);
        assert!(!closes(&out), "{out:?}");
        let out = {
            let (rec, _) = frame(&mut v, &st, &Input::default(), false);
            let _ = rec;
            let pr = panel_rect(
                WIN,
                body_h(st.themes.len(), server_rows_h(&st), false, false, false),
            );
            let close = Rect::new(pr.right() - PAD - HEADER_H, pr.y + PAD, HEADER_H, HEADER_H);
            frame(
                &mut v,
                &st,
                &click_at((close.x + 10.0, close.y + 8.0)),
                false,
            )
            .1
        };
        assert!(closes(&out), "close button: {out:?}");
    }

    #[test]
    fn settings_panel_geometry_and_short_window() {
        let st = fixture();
        let pr = panel_rect(
            WIN,
            body_h(st.themes.len(), server_rows_h(&st), false, false, false),
        );
        assert_eq!(pr.w, SETTINGS_W);
        assert!(pr.y >= 64.0);
        let small = panel_rect(Rect::new(0.0, 0.0, 400.0, 300.0), 1000.0);
        assert_eq!(small.w, 352.0);
        assert!(small.h <= 300.0 - 96.0);
        // Scrolled body in a short window keeps clips balanced and hides off-view clicks.
        let mut rec = Recorder::default();
        let t = Resolved::default();
        let mut m = Measurer::default();
        let mut out = Vec::new();
        let input = Input {
            mouse: (200.0, 150.0),
            scroll: -72.0,
            ..Default::default()
        };
        let mut v = SettingsView::default();
        let mut cx = Ctx {
            p: &mut rec,
            m: &mut m,
            input: &input,
            state: &st,
            t: &t,
            out: &mut out,
            keys: true,
            window: Rect::new(0.0, 0.0, 400.0, 300.0),
            redraw_in: None,
        };
        v.draw(&mut cx, true);
        assert!(v.scroll > 0.0);
        assert_eq!(rec.clip_depth, 0);
    }

    fn config_sets(out: &[Intent]) -> Vec<(String, serde_json::Value)> {
        out.iter()
            .filter_map(|i| match i {
                Intent::Call { method, params, .. } if method == "config.set" => Some((
                    params["key"].as_str().unwrap_or_default().to_string(),
                    params["value"].clone(),
                )),
                _ => None,
            })
            .collect()
    }

    fn with_settings(v: serde_json::Value) -> AppState {
        let mut st = fixture();
        if let Some(c) = &mut st.config {
            c.settings = v;
        }
        st
    }

    #[test]
    fn theme_click_applies_and_persists() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let out = click_text(&mut v, &st, "Ladybird Day");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::SetTheme(n) if n == "Ladybird Day"))
        );
        assert_eq!(
            config_sets(&out),
            [("theme".to_string(), serde_json::json!("Ladybird Day"))]
        );
        // Persisted to the local server's settings.lua.
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::Call { server, .. } if server == "local"))
        );
    }

    #[test]
    fn font_stepper_persists() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let out = click_text(&mut v, &st, "+");
        assert_eq!(
            config_sets(&out),
            [("font.size".to_string(), serde_json::json!(14.0))]
        );
    }

    #[test]
    fn option_switches_flip_and_persist() {
        let st = with_settings(serde_json::json!({ "status_bar": true }));
        let mut v = SettingsView::default();
        let (rec, _) = frame(&mut v, &st, &Input::default(), true);
        for (label, ..) in OPTIONS {
            let label = i18n::t(label);
            assert!(rec.has_text(label), "{label}");
        }
        // Click the switch at the right end of the "Status bar" row.
        let (_, y) = rec.text_pos("Status bar").unwrap();
        let inner_right = panel_rect(WIN, 0.0).right() - PAD;
        let out = frame(&mut v, &st, &click_at((inner_right - 20.0, y)), false).1;
        assert_eq!(
            config_sets(&out),
            [("status_bar".to_string(), serde_json::json!(false))]
        );
    }

    #[test]
    fn keyboard_reaches_every_control() {
        let st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let tab = keys(&[Key::Tab], Mods::default());
        // Theme list: Down then Enter applies the next theme.
        frame(&mut v, &st, &tab, false);
        assert_eq!(v.focus, Some(THEMES));
        frame(&mut v, &st, &keys(&[Key::Down], Mods::default()), false);
        let out = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false).1;
        let applied = config_sets(&out);
        assert_eq!(applied.len(), 1, "{out:?}");
        assert_eq!(applied[0].0, "theme");
        assert_ne!(
            applied[0].1,
            serde_json::json!(st.theme.name),
            "moved off the current theme"
        );
        // Font stepper: Right = bigger.
        frame(&mut v, &st, &tab, false);
        let out = frame(&mut v, &st, &keys(&[Key::Right], Mods::default()), false).1;
        assert_eq!(
            config_sets(&out),
            [("font.size".to_string(), serde_json::json!(14.0))]
        );
        // Three switches: Space flips each.
        for (_, key, _) in OPTIONS {
            frame(&mut v, &st, &tab, false);
            let out = frame(&mut v, &st, &typed(" "), false).1;
            assert_eq!(
                config_sets(&out),
                [(key.to_string(), serde_json::json!(true))]
            );
        }
        // Language chips: Right picks the next language.
        frame(&mut v, &st, &tab, false);
        assert_eq!(v.focus, Some(LANG));
        let out = frame(&mut v, &st, &keys(&[Key::Right], Mods::default()), false).1;
        assert_eq!(
            config_sets(&out),
            [("locale".to_string(), serde_json::json!("en"))]
        );
        // Then the add-server fields, in order.
        frame(&mut v, &st, &tab, false);
        assert_eq!(v.focus, Some(NAME));
        // A focus ring is drawn for the focused switch.
        let mut v2 = SettingsView::default();
        frame(&mut v2, &st, &Input::default(), true);
        for _ in 0..3 {
            frame(&mut v2, &st, &tab, false);
        }
        let (rec, _) = frame(&mut v2, &st, &Input::default(), false);
        let t = Resolved::default();
        assert!(rec.ops.iter().any(
            |o| matches!(o, crate::chrome::testing::Op::Border(_, _, _, c) if *c == t.focus_ring)
        ));
    }

    #[test]
    fn follow_appearance_marks_and_modifier_clicks() {
        let st = with_settings(serde_json::json!({
            "follow_system_appearance": true,
            "theme_light": "Ladybird Day",
            "theme_dark": "Ladybird Night",
        }));
        let mut v = SettingsView::default();
        let (rec, _) = frame(&mut v, &st, &Input::default(), true);
        assert!(
            rec.has_text("Light") && rec.has_text("Dark"),
            "{}",
            rec.dump()
        );
        assert!(rec.has_text("Shift-click"));
        let (x, y) = rec.text_pos("Ladybird Night").unwrap();
        let mut shift_click = click_at((x, y));
        shift_click.mods.shift = true;
        let out = frame(&mut v, &st, &shift_click, false).1;
        assert_eq!(
            config_sets(&out),
            [(
                "theme_light".to_string(),
                serde_json::json!("Ladybird Night")
            )]
        );
        assert!(!out.iter().any(|i| matches!(i, Intent::SetTheme(_))));
    }
}
