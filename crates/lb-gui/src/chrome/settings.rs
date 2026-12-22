//! Settings overlay: theme (live preview), terminal font size, servers (list, remove, add) and
//! a config reload. One centred panel; the body scrolls when the window is too short.

use super::Ctx;
use super::style::*;
use super::widgets::{self, ButtonKind, Edit, TextInput};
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

const ERR_REQUIRED: &str = "Name and URL are required";
const ERR_SCHEME: &str = "URL must start with ws://, wss:// or unix://";

#[derive(Default)]
pub struct SettingsView {
    name: TextInput,
    url: TextInput,
    token: TextInput,
    /// What is drawn for the token: one '•' per char, caret mapped. The real token never
    /// reaches the painter.
    mask: TextInput,
    focus: Option<usize>,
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
fn body_h(themes: usize, servers: usize, error: bool) -> f32 {
    let theme = TITLE_H + themes as f32 * ROW;
    let font = TITLE_H + ROW;
    let srv = TITLE_H + servers as f32 * ROW + FORM_GAP + ROW + if error { ERR_H } else { 0.0 };
    theme + GAP + font + GAP + srv + GAP + ROW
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
        self.mask.clear();
        self.focus = None;
        self.error = None;
        self.scroll = 0.0;
    }

    fn field(&mut self, i: usize) -> &mut TextInput {
        match i {
            NAME => &mut self.name,
            URL => &mut self.url,
            _ => &mut self.token,
        }
    }

    fn submit(&mut self, cx: &mut Ctx) {
        let name = self.name.text.trim();
        let url = self.url.text.trim();
        if name.is_empty() || url.is_empty() {
            self.error = Some(ERR_REQUIRED);
            return;
        }
        if !valid_url(url) {
            self.error = Some(ERR_SCHEME);
            return;
        }
        cx.out.push(Intent::AddServer {
            name: name.to_string(),
            url: url.to_string(),
            token: self.token.text.clone(),
        });
        self.name.clear();
        self.url.clear();
        self.token.clear();
        self.mask.clear();
        self.error = None;
        self.focus = Some(NAME);
    }

    /// Keyboard: Tab cycling, then the focused field. Returns true on Enter.
    fn handle_keys(&mut self, cx: &mut Ctx) -> bool {
        if !cx.keys {
            return false;
        }
        let input = cx.input;
        let tabs = input.keys.iter().filter(|k| **k == Key::Tab).count();
        for _ in 0..tabs {
            self.focus = Some(match (self.focus, input.mods.shift) {
                (None, false) => NAME,
                (None, true) => TOKEN,
                (Some(i), false) => (i + 1) % FIELDS,
                (Some(i), true) => (i + FIELDS - 1) % FIELDS,
            });
        }
        let Some(f) = self.focus else {
            return false;
        };
        match self.field(f).handle(input) {
            Edit::Submit => true,
            Edit::Changed => {
                self.error = None;
                false
            }
            _ => false,
        }
    }

    pub fn draw(&mut self, cx: &mut Ctx, opened: bool) {
        if opened {
            self.reset();
        }
        if self.fallback.is_empty() && cx.state.themes.is_empty() {
            self.fallback = crate::theme::builtin();
        }
        if cx.escape() {
            cx.close(Overlay::Settings);
            return;
        }
        if self.handle_keys(cx) {
            self.submit(cx);
        }

        let st = cx.state;
        let t = cx.t;
        let themes: &[lb_proto::Theme] = if st.themes.is_empty() {
            &self.fallback
        } else {
            &st.themes
        };
        let body = body_h(themes.len(), st.servers.len(), self.error.is_some());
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
            "Settings",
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
        cx.p.text(inner.x, y, "Theme", FONT_SM, Weight::Medium, t.text_muted);
        y += TITLE_H;
        for th in themes {
            let r = row_rect(inner, y);
            let h = widgets::hit(bi, r);
            if h.hover {
                cx.p.rect(r, RADIUS_SM, t.hover);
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
            cx.m.draw_fit(
                cx.p,
                tx,
                r.center_v(lh),
                &th.name,
                FONT,
                Weight::Regular,
                t.text,
                inner.right() - ICON - 12.0 - tx,
            );
            if current {
                cx.p.icon(
                    Rect::new(inner.right() - ICON, r.center_v(ICON), ICON, ICON),
                    Icon::Check,
                    t.text_muted,
                );
            }
            if h.clicked && !current {
                cx.out.push(Intent::SetTheme(th.name.clone()));
            }
            y += ROW;
        }
        y += GAP;

        // Font size.
        cx.p.text(
            inner.x,
            y,
            "Font size",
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
                "Terminal font",
                FONT,
                Weight::Regular,
                t.text,
            );
            let plus = Rect::new(inner.right() - STEP, r.center_v(STEP), STEP, STEP);
            let val = Rect::new(plus.x - 40.0, r.y, 40.0, ROW);
            let minus = Rect::new(val.x - STEP, plus.y, STEP, STEP);
            let fs = st.font_size;
            if widgets::button(cx.p, cx.m, bi, minus, "−", ButtonKind::Secondary, t) {
                let v = (fs - 1.0).clamp(FONT_MIN, FONT_MAX);
                if v != fs {
                    cx.out.push(Intent::SetFontSize(v));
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
                    cx.out.push(Intent::SetFontSize(v));
                }
            }
        }
        y += ROW + GAP;

        // Servers.
        cx.p.text(inner.x, y, "Servers", FONT_SM, Weight::Medium, t.text_muted);
        y += TITLE_H;
        let lh_xs = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let remove_w = (cx.m.width(cx.p, "Remove", FONT, Weight::Medium) + 16.0).round();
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
                if widgets::button(cx.p, cx.m, bi, b, "Remove", ButtonKind::Ghost, t) {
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
            let ph = ["Name", "ws://host:7711/ws", "Token"];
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
            submit = widgets::button(cx.p, cx.m, bi, add, "Add", ButtonKind::Primary, t);
            y += ROW;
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
            let w = (cx.m.width(cx.p, "Reload config", FONT, Weight::Medium) + 24.0).round();
            let b = Rect::new(inner.x, y + (ROW - FIELD_H) * 0.5, w, FIELD_H);
            if widgets::button(cx.p, cx.m, bi, b, "Reload config", ButtonKind::Secondary, t) {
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
                .any(|i| matches!(i, Intent::AddServer { name, url, token }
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
        frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false); // Name
        frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // Token
        frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // URL
        frame(&mut v, &st, &typed("wss://x/ws"), false);
        frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // Name
        frame(&mut v, &st, &typed("x"), false);
        let out = click_text(&mut v, &st, "Add");
        assert!(
            out.iter()
                .any(|i| matches!(i, Intent::AddServer { name, url, token }
                if name == "x" && url == "wss://x/ws" && token.is_empty())),
            "{out:?}"
        );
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
        assert!(rec.has_text(ERR_SCHEME), "{}", rec.dump());
        // Empty form: required error.
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
        let out = click_text(&mut v, &st, "Add");
        assert!(out.is_empty(), "{out:?}");
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        assert!(rec.has_text(ERR_REQUIRED));
        // Reopening resets the form and error.
        let (rec, _) = frame(&mut v, &st, &Input::default(), true);
        assert!(!rec.has_text(ERR_REQUIRED));
    }

    #[test]
    fn settings_reload_calls_focused_server() {
        let mut st = fixture();
        let mut v = SettingsView::default();
        frame(&mut v, &st, &Input::default(), true);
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
            let pr = panel_rect(WIN, body_h(st.themes.len(), st.servers.len(), false));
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
        let pr = panel_rect(WIN, body_h(st.themes.len(), st.servers.len(), false));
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
}
