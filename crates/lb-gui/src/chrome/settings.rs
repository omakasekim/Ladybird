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
        let mouse_in = std::mem::take(&mut self.mouse_in);
        let bi: &Input = if inside { input } else { &mouse_in };

        cx.p.push_clip(view);
        let mut bd = Body {
            bi,
            mouse: &mouse_in,
            inner,
            y: (view.y - self.scroll).round(),
            lh: cx.m.line_h(cx.p, FONT, Weight::Regular),
        };
        self.draw_themes(cx, &mut bd, themes, follow);
        self.draw_font_size(cx, &mut bd);
        self.draw_options(cx, &mut bd);
        let lh_sm = draw_servers(cx, &mut bd);
        let submit = self.draw_add_form(cx, &mut bd, wss, lh_sm);
        draw_footer(cx, &bd);
        cx.p.pop_clip();
        self.mouse_in = mouse_in;
        if submit {
            self.submit(cx);
        }
    }

    /// Theme list (with the light/dark marks while following the system appearance).
    fn draw_themes(
        &mut self,
        cx: &mut Ctx,
        bd: &mut Body,
        themes: &[lb_proto::Theme],
        follow: bool,
    ) {
        let (st, t) = (cx.state, cx.t);
        let input = cx.input;
        section_title(cx, bd, K::Theme);
        let light = setting_str(st, "theme_light");
        let dark = setting_str(st, "theme_dark");
        for (i, th) in themes.iter().enumerate() {
            let r = row_rect(bd.inner, bd.y);
            let h = widgets::hit(bd.bi, r);
            if h.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
            }
            if self.focus == Some(THEMES) && i == self.theme_cursor {
                cx.p.rect(r, RADIUS_SM, t.selected);
                cx.p.border(r, RADIUS_SM, HAIRLINE, t.focus_ring);
            }
            let sw = Rect::new(bd.inner.x, r.center_v(SWATCH), SWATCH, SWATCH);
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
            let mut right = bd.inner.right() - ICON - 12.0;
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
                r.center_v(bd.lh),
                &th.name,
                FONT,
                Weight::Regular,
                t.text,
                right - tx,
            );
            if current {
                cx.p.icon(
                    Rect::new(bd.inner.right() - ICON, r.center_v(ICON), ICON, ICON),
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
            bd.y += ROW;
        }
        if follow {
            let lh_xs = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
            cx.m.draw_fit(
                cx.p,
                bd.inner.x,
                bd.y + (HINT_H - lh_xs) * 0.5,
                i18n::t(K::ThemeClickHint),
                FONT_XS,
                Weight::Regular,
                t.text_faint,
                bd.inner.w,
            );
            bd.y += HINT_H;
        }
        bd.y += GAP;
    }

    /// Terminal font size stepper.
    fn draw_font_size(&mut self, cx: &mut Ctx, bd: &mut Body) {
        let (st, t) = (cx.state, cx.t);
        section_title(cx, bd, K::FontSize);
        {
            let r = Rect::new(bd.inner.x, bd.y, bd.inner.w, ROW);
            cx.p.text(
                bd.inner.x,
                r.center_v(bd.lh),
                i18n::t(K::TerminalFont),
                FONT,
                Weight::Regular,
                t.text,
            );
            let plus = Rect::new(bd.inner.right() - STEP, r.center_v(STEP), STEP, STEP);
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
            if widgets::button(cx.p, cx.m, bd.bi, minus, "−", ButtonKind::Secondary, t) {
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
                val.center_v(bd.lh),
                &self.font_label,
                FONT,
                Weight::Regular,
                t.text,
            );
            if widgets::button(cx.p, cx.m, bd.bi, plus, "+", ButtonKind::Secondary, t) {
                let v = (fs + 1.0).clamp(FONT_MIN, FONT_MAX);
                if v != fs {
                    set_font(cx, v);
                }
            }
        }
        bd.y += ROW + GAP;
    }

    /// Option toggles and the language chips.
    fn draw_options(&mut self, cx: &mut Ctx, bd: &mut Body) {
        let (st, t) = (cx.state, cx.t);
        section_title(cx, bd, K::Options);
        for (i, (label, key, read)) in OPTIONS.iter().enumerate() {
            let r = Rect::new(bd.inner.x, bd.y, bd.inner.w, ROW);
            cx.m.draw_fit(
                cx.p,
                bd.inner.x,
                r.center_v(bd.lh),
                i18n::t(*label),
                FONT,
                Weight::Regular,
                t.text,
                bd.inner.w - TOGGLE_W - 12.0,
            );
            let sw = Rect::new(
                bd.inner.right() - TOGGLE_W,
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
            if widgets::toggle(cx.p, bd.bi, sw, on, t) {
                self.focus = Some(OPT0 + i);
                persist(cx, key, serde_json::json!(!on));
            }
            bd.y += ROW;
        }
        // Language: Automatic | English | 한국어 (each language in its own script).
        {
            let r = Rect::new(bd.inner.x, bd.y, bd.inner.w, ROW);
            let cur = setting_str(st, "locale").unwrap_or("auto");
            let mut x = bd.inner.right();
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
                let ring = Rect::new(
                    x + 4.0,
                    r.center_v(CHIP_H),
                    bd.inner.right() - x - 4.0,
                    CHIP_H,
                );
                cx.p.border(
                    ring.inset(-3.0, -3.0),
                    RADIUS_SM + 3.0,
                    HAIRLINE,
                    t.focus_ring,
                );
            }
            cx.m.draw_fit(
                cx.p,
                bd.inner.x,
                r.center_v(bd.lh),
                i18n::t(K::Language),
                FONT,
                Weight::Regular,
                t.text,
                (x - bd.inner.x - 8.0).max(0.0),
            );
            for (i, code) in LOCALES.iter().enumerate() {
                let c = chips[i];
                let on = cur == *code;
                let h = widgets::hit(bd.bi, c);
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
            bd.y += ROW;
        }
        bd.y += GAP;
    }

    /// Add-server form: name, url, token (masked), Add, the wss fingerprint row and the error.
    /// Returns whether Add was pressed.
    fn draw_add_form(&mut self, cx: &mut Ctx, bd: &mut Body, wss: bool, lh_xs: f32) -> bool {
        let t = cx.t;
        let add_w = 64.0;
        let name_w = 128.0;
        let token_w = 112.0;
        let url_w = (bd.inner.w - name_w - token_w - add_w - 3.0 * FORM_GAP).max(0.0);
        let fy = bd.y + (ROW - FIELD_H) * 0.5;
        let mut x = bd.inner.x;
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
            if widgets::input_box(cx.p, cx.m, bd.bi, rects[i], field, t, ph[i], focused) {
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
            bd.mouse,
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
        let submit = widgets::button(
            cx.p,
            cx.m,
            bd.bi,
            add,
            i18n::t(K::Add),
            ButtonKind::Primary,
            t,
        );
        bd.y += ROW;
        if wss {
            let r = Rect::new(
                bd.inner.x,
                bd.y + (ROW - FIELD_H) * 0.5,
                rects[TOKEN].right() - bd.inner.x,
                FIELD_H,
            );
            let focused = self.focus == Some(FP);
            if widgets::input_box(
                cx.p,
                cx.m,
                bd.bi,
                r,
                &mut self.fp,
                t,
                i18n::t(FP_PLACEHOLDER),
                focused,
            ) {
                self.focus = Some(FP);
            }
            bd.y += ROW;
        }
        if let Some(e) = self.error {
            cx.m.draw_fit(
                cx.p,
                bd.inner.x,
                bd.y + (ERR_H - lh_xs) * 0.5,
                e,
                FONT_SM,
                Weight::Regular,
                t.failed,
                bd.inner.w,
            );
            bd.y += ERR_H;
        }
        bd.y += GAP;
        submit
    }
}

/// Layout state the settings body sections share while drawing top to bottom.
struct Body<'i> {
    /// Mouse for the body: the real input while the pointer is inside the visible part.
    bi: &'i Input,
    /// Mouse-only input (no keys, no preedit); the masked token field always uses it.
    mouse: &'i Input,
    inner: Rect,
    /// Next row's top.
    y: f32,
    /// Line height of FONT.
    lh: f32,
}

/// A section title (small, muted) and the space under it.
fn section_title(cx: &mut Ctx, bd: &mut Body, k: K) {
    cx.p.text(
        bd.inner.x,
        bd.y,
        i18n::t(k),
        FONT_SM,
        Weight::Medium,
        cx.t.text_muted,
    );
    bd.y += TITLE_H;
}

/// Connected servers, with a Remove button for remote ones and the pin-mismatch hint.
/// Returns the FONT_SM line height (the add form below reuses it).
fn draw_servers(cx: &mut Ctx, bd: &mut Body) -> f32 {
    let (st, t) = (cx.state, cx.t);
    section_title(cx, bd, K::Servers);
    let lh_xs = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
    let remove_w = (cx.m.width(cx.p, i18n::t(K::Remove), FONT, Weight::Medium) + 16.0).round();
    for s in super::data::servers(st) {
        let r = Rect::new(bd.inner.x, bd.y, bd.inner.w, ROW);
        let color = match s.conn {
            Conn::Online => t.done,
            Conn::Connecting => t.waiting,
            Conn::Offline(_) => t.failed,
        };
        widgets::dot(
            cx.p,
            bd.inner.x + DOT * 0.5,
            r.y + ROW * 0.5,
            DOT,
            color,
            None,
        );
        let local = super::data::is_local(s);
        let right = if local {
            bd.inner.right()
        } else {
            let b = Rect::new(
                bd.inner.right() - remove_w,
                r.center_v(STEP),
                remove_w,
                STEP,
            );
            if widgets::button(
                cx.p,
                cx.m,
                bd.bi,
                b,
                i18n::t(K::Remove),
                ButtonKind::Ghost,
                t,
            ) {
                cx.out.push(Intent::RemoveServer(s.id.clone()));
            }
            b.x - 8.0
        };
        let nx = bd.inner.x + DOT + 12.0;
        let nw = cx.m.draw_fit(
            cx.p,
            nx,
            r.center_v(bd.lh),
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
        bd.y += ROW;
        if let Conn::Offline(msg) = &s.conn
            && let Some(hp) = pin_mismatch(msg)
        {
            // Pin mismatch: say so plainly, with the one command that clears it.
            cx.m.draw_fit(
                cx.p,
                nx,
                bd.y + (ERR_H - lh_xs) * 0.5,
                i18n::t(K::PinMismatch),
                FONT_SM,
                Weight::Regular,
                t.failed,
                bd.inner.right() - nx,
            );
            bd.y += ERR_H;
            let hint = i18n::f(K::PinForgetHint, &[hp]);
            cx.m.draw_fit(
                cx.p,
                nx,
                bd.y + (ERR_H - lh_xs) * 0.5,
                &hint,
                FONT_SM,
                Weight::Regular,
                t.text_muted,
                bd.inner.right() - nx,
            );
            bd.y += ERR_H;
        }
    }
    bd.y += FORM_GAP;
    lh_xs
}

/// Footer: Reload config.
fn draw_footer(cx: &mut Ctx, bd: &Body) {
    let (st, t) = (cx.state, cx.t);
    let reload = i18n::t(K::ActReloadConfig);
    let w = (cx.m.width(cx.p, reload, FONT, Weight::Medium) + 24.0).round();
    let b = Rect::new(bd.inner.x, bd.y + (ROW - FIELD_H) * 0.5, w, FIELD_H);
    if widgets::button(cx.p, cx.m, bd.bi, b, reload, ButtonKind::Secondary, t) {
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

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
