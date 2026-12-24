//! The Servers section of the settings panel: connected servers with their state, removing one
//! (asked once, in place), and the form that adds one.

use super::{Act, CTRL_H, FIELD_H, LINE, Stop};
use crate::chrome::Ctx;
use crate::chrome::data;
use crate::chrome::style::*;
use crate::chrome::widgets::{self, ButtonKind, Edit, TextInput};
use crate::i18n::{self, K};
use crate::model::{AppState, Conn, Intent, ServerView};
use crate::ui::{Input, Rect, Weight};
use lb_proto::model::StatusState;

const GAP: f32 = 8.0;

/// A field of the add form, in tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Url,
    Token,
    /// Optional certificate fingerprint, shown only for wss:// addresses.
    Fingerprint,
}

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

fn valid_url(url: &str) -> bool {
    ["ws://", "wss://", "unix://"]
        .iter()
        .any(|s| url.starts_with(s) && url.len() > s.len())
}

/// Byte offset of the `n`th char of `s` (or its length).
fn byte_of_char(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(b, _)| b)
}

/// Shown under a server's name: its address, and its state when it is not simply online.
fn describe(s: &ServerView) -> String {
    let url = s.url.as_str();
    match &s.conn {
        // A remote one with its round trip ("42 ms").
        Conn::Online => match s.link_text() {
            t if t.is_empty() => url.to_owned(),
            t => format!("{url} · {t}"),
        },
        Conn::Connecting => format!("{url} · {}", i18n::t(K::Connecting)),
        // The pin mismatch has its own lines.
        Conn::Offline(m) if m.is_empty() || pin_mismatch(m).is_some() => {
            format!("{url} · {}", s.link_text())
        }
        Conn::Offline(m) => {
            let first = m.lines().next().unwrap_or_default();
            format!("{url} · {}: {first}", s.link_text())
        }
    }
}

/// The section for the accessibility tree.
#[derive(Clone, Debug)]
pub struct Snap {
    /// (id, name, description, can be removed), in display order.
    pub list: Vec<(String, String, String, bool)>,
    pub removing: Option<String>,
    /// (field, label, text); the token only as bullets.
    pub fields: Vec<(Field, &'static str, String)>,
    pub error: Option<&'static str>,
}

#[derive(Default)]
pub struct Page {
    name: TextInput,
    url: TextInput,
    token: TextInput,
    fp: TextInput,
    /// What is drawn for the token: one '•' per char, caret mapped. The real token never
    /// reaches the painter.
    mask: TextInput,
    error: Option<K>,
    /// The server the "Remove …?" question is about.
    pub removing: Option<String>,
}

fn label(f: Field) -> &'static str {
    match f {
        Field::Name => i18n::t(K::ServerName),
        Field::Url => "ws://host:7711/ws",
        Field::Token => i18n::t(K::ServerToken),
        Field::Fingerprint => i18n::t(K::FingerprintPlaceholder),
    }
}

impl Page {
    fn wss(&self) -> bool {
        self.url.text.trim_start().starts_with("wss://")
    }

    fn field(&mut self, f: Field) -> &mut TextInput {
        match f {
            Field::Name => &mut self.name,
            Field::Url => &mut self.url,
            Field::Token => &mut self.token,
            Field::Fingerprint => &mut self.fp,
        }
    }

    /// Typing in a field. True on Enter.
    pub fn type_in(&mut self, f: Field, ev: &Input) -> bool {
        match self.field(f).handle(ev) {
            Edit::Submit => true,
            Edit::Changed => {
                self.error = None;
                false
            }
            _ => false,
        }
    }

    pub fn set_text(&mut self, f: Field, text: &str) {
        self.field(f).set(text);
        self.error = None;
    }

    /// The form as an intent; None (and an error line) when something is missing or wrong.
    pub fn submit(&mut self) -> Option<Intent> {
        let name = self.name.text.trim();
        let url = self.url.text.trim();
        let fp = self.fp.text.trim();
        let mut fingerprint = None;
        self.error = if name.is_empty() || url.is_empty() {
            Some(K::ErrRequired)
        } else if !valid_url(url) {
            Some(K::ErrScheme)
        } else if self.wss() && !fp.is_empty() {
            fingerprint = lb_remote::pin::normalize(fp);
            fingerprint.is_none().then_some(K::ErrFingerprint)
        } else {
            None
        };
        if self.error.is_some() {
            return None;
        }
        let intent = Intent::AddServer {
            name: name.to_owned(),
            url: url.to_owned(),
            token: self.token.text.clone(),
            fingerprint,
        };
        *self = Page::default();
        Some(intent)
    }

    pub fn a11y_view(&self, st: &AppState) -> Snap {
        let mut fields = vec![Field::Name, Field::Url, Field::Token];
        if self.wss() {
            fields.push(Field::Fingerprint);
        }
        Snap {
            list: data::servers(st)
                .map(|s| {
                    (
                        s.id.clone(),
                        s.name.clone(),
                        describe(s),
                        !data::is_local(s),
                    )
                })
                .collect(),
            removing: self.removing.clone(),
            fields: fields
                .into_iter()
                .map(|f| {
                    let text = match f {
                        Field::Name => self.name.text.clone(),
                        Field::Url => self.url.text.clone(),
                        Field::Token => "•".repeat(self.token.text.chars().count()),
                        Field::Fingerprint => self.fp.text.clone(),
                    };
                    (f, label(f), text)
                })
                .collect(),
            error: self.error.map(i18n::t),
        }
    }

    /// Draws the section at `at`; returns its height. `mouse` is `bi` without keys and preedit,
    /// for the masked token.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        mouse: &Input,
        at: Rect,
        focus: Option<Stop>,
        ring: bool,
        stops: &mut Vec<(Stop, Rect)>,
        acts: &mut Vec<Act>,
    ) -> f32 {
        let mut y = at.y + 4.0;
        for (n, s) in data::servers(cx.state).enumerate() {
            y += self.draw_server(
                cx,
                bi,
                n,
                s,
                Rect::new(at.x, y, at.w, 0.0),
                (focus, ring),
                stops,
                acts,
            );
        }
        y += 12.0;
        cx.p.text(
            at.x,
            y,
            i18n::t(K::SetAddServer),
            FONT_SM,
            Weight::Medium,
            cx.t.text_muted,
        );
        y += 24.0;
        y += self.draw_form(
            cx,
            bi,
            mouse,
            Rect::new(at.x, y, at.w, 0.0),
            focus,
            ring,
            stops,
            acts,
        );
        y - at.y
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_server(
        &self,
        cx: &mut Ctx,
        bi: &Input,
        n: usize,
        s: &crate::model::ServerView,
        at: Rect,
        (focus, ring): (Option<Stop>, bool),
        stops: &mut Vec<(Stop, Rect)>,
        acts: &mut Vec<Act>,
    ) -> f32 {
        let t = cx.t;
        const TEXT_H: f32 = 18.0 + LINE;
        let row = Rect::new(at.x, at.y, at.w, TEXT_H + 18.0);
        let color = match s.conn {
            Conn::Online => t.done,
            Conn::Connecting => t.waiting,
            Conn::Offline(_) => t.failed,
        };
        let lh = cx.m.line_h(cx.p, FONT, Weight::Regular);
        widgets::dot(
            cx.p,
            at.x + DOT * 0.5,
            row.y + 8.0 + lh * 0.5,
            DOT,
            color,
            None,
        );
        let x = at.x + DOT + 12.0;
        let mut right = at.x + at.w;
        let asking = self.removing.as_deref() == Some(s.id.as_str());
        if !data::is_local(s) {
            // From the right edge: Remove alone, or Remove and Cancel after the question.
            let id = &s.id;
            let buttons: &[(K, Stop, Act)] = if asking {
                &[
                    (K::Remove, Stop::RemoveYes, Act::Remove(id.clone())),
                    (K::Cancel, Stop::RemoveNo, Act::AskRemove(None)),
                ]
            } else {
                &[(
                    K::Remove,
                    Stop::Server(n as u16),
                    Act::AskRemove(Some(id.clone())),
                )]
            };
            let mut placed = Vec::new();
            for (k, stop, act) in buttons {
                let w = (cx.m.width(cx.p, i18n::t(*k), FONT, Weight::Medium) + 16.0).round();
                // A word without a box ends at the edge itself.
                let (kind, out) = if asking {
                    (ButtonKind::Secondary, 0.0)
                } else {
                    (ButtonKind::Ghost, 8.0)
                };
                let b = Rect::new(right - w + out, row.center_v(CTRL_H), w, CTRL_H);
                if widgets::button(cx.p, cx.m, bi, b, i18n::t(*k), kind, t) {
                    acts.push(act.clone());
                }
                if ring && focus == Some(*stop) {
                    widgets::focus_ring(cx.p, b, RADIUS_SM, t);
                }
                placed.push((*stop, b));
                right = b.x - GAP;
            }
            // Tab order is left to right.
            stops.extend(placed.into_iter().rev());
        }
        let question = asking.then(|| i18n::f(K::SetRemoveServer, &[&s.name]));
        cx.m.draw_fit(
            cx.p,
            x,
            row.y + 8.0,
            question.as_deref().unwrap_or(&s.name),
            FONT,
            Weight::Regular,
            t.text,
            right - x,
        );
        cx.m.draw_fit(
            cx.p,
            x,
            row.y + 26.0,
            &describe(s),
            FONT_SM,
            Weight::Regular,
            t.text_muted,
            right - x,
        );
        let mut h = row.h;
        if let Conn::Offline(msg) = &s.conn
            && let Some(hp) = pin_mismatch(msg)
        {
            // Pin mismatch: say so plainly, with the one command that clears it.
            let w = at.x + at.w - x;
            let hint = i18n::f(K::PinForgetHint, &[hp]);
            for (text, color) in [
                (i18n::t(K::PinMismatch), t.ink(StatusState::Failed)),
                (&hint, t.text_muted),
            ] {
                for (a, b) in cx.m.wrap(cx.p, text, FONT_SM, Weight::Regular, w, 2) {
                    cx.m.draw_fit(
                        cx.p,
                        x,
                        at.y + h - 6.0,
                        &text[a..b],
                        FONT_SM,
                        Weight::Regular,
                        color,
                        w,
                    );
                    h += LINE;
                }
            }
        }
        h
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_form(
        &mut self,
        cx: &mut Ctx,
        bi: &Input,
        mouse: &Input,
        at: Rect,
        focus: Option<Stop>,
        ring: bool,
        stops: &mut Vec<(Stop, Rect)>,
        acts: &mut Vec<Act>,
    ) -> f32 {
        let t = cx.t;
        let add_w = (cx.m.width(cx.p, i18n::t(K::Add), FONT, Weight::Medium) + 28.0).round();
        let wss = self.wss();
        let stacked = at.w < 420.0;
        let mut y = at.y;
        // (field, rect); the button ends the last line.
        let mut places = Vec::with_capacity(4);
        let add;
        if stacked {
            let mut fields = vec![Field::Name, Field::Url, Field::Token];
            if wss {
                fields.push(Field::Fingerprint);
            }
            for f in fields {
                places.push((f, Rect::new(at.x, y, at.w, FIELD_H)));
                y += FIELD_H + 4.0;
            }
            add = Rect::new(at.x, y, add_w, FIELD_H);
            y += FIELD_H;
        } else {
            let (name_w, token_w) = (120.0, 104.0);
            let url_w = at.w - name_w - token_w - add_w - 3.0 * GAP;
            let mut x = at.x;
            for (f, w) in [
                (Field::Name, name_w),
                (Field::Url, url_w),
                (Field::Token, token_w),
            ] {
                places.push((f, Rect::new(x, y, w, FIELD_H)));
                x += w + GAP;
            }
            add = Rect::new(x, y, add_w, FIELD_H);
            y += FIELD_H;
            if wss {
                y += GAP;
                places.push((
                    Field::Fingerprint,
                    Rect::new(at.x, y, at.w - add_w - GAP, FIELD_H),
                ));
                y += FIELD_H;
            }
        }
        for (f, r) in places {
            let stop = Stop::Field(f);
            stops.push((stop, r));
            let focused = focus == Some(stop);
            let clicked = if f == Field::Token {
                self.draw_token(cx, mouse, r, focused)
            } else {
                widgets::input_box(cx.p, cx.m, bi, r, self.field(f), t, label(f), focused)
            };
            if clicked {
                acts.push(Act::Focus(stop));
            }
        }
        stops.push((Stop::AddServer, add));
        let ready = !self.field(Field::Url).text.trim().is_empty();
        if widgets::button(
            cx.p,
            cx.m,
            bi,
            add,
            i18n::t(K::Add),
            if ready {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
            t,
        ) {
            acts.push(Act::AddServer);
        }
        if ring && focus == Some(Stop::AddServer) {
            widgets::focus_ring(cx.p, add, RADIUS_SM, t);
        }
        if let Some(e) = self.error {
            cx.m.draw_fit(
                cx.p,
                at.x,
                y + 8.0,
                i18n::t(e),
                FONT_SM,
                Weight::Regular,
                t.ink(StatusState::Failed),
                at.w,
            );
            y += 8.0 + LINE;
        }
        y - at.y
    }

    /// The token field: draws the mask, then carries caret placement by mouse back to the text.
    fn draw_token(&mut self, cx: &mut Ctx, mouse: &Input, r: Rect, focused: bool) -> bool {
        self.mask.text.clear();
        for _ in self.token.text.chars() {
            self.mask.text.push('•');
        }
        let bullet = '•'.len_utf8();
        let ci = |s: &str, b: usize| s[..b.min(s.len())].chars().count();
        self.mask.caret = ci(&self.token.text, self.token.caret) * bullet;
        self.mask.anchor = ci(&self.token.text, self.token.anchor) * bullet;
        let before = (self.mask.caret, self.mask.anchor);
        let clicked = widgets::input_box(
            cx.p,
            cx.m,
            mouse,
            r,
            &mut self.mask,
            cx.t,
            label(Field::Token),
            focused,
        );
        if (self.mask.caret, self.mask.anchor) != before {
            self.token.caret = byte_of_char(&self.token.text, self.mask.caret / bullet);
            self.token.anchor = byte_of_char(&self.token.text, self.mask.anchor / bullet);
        }
        clicked
    }
}
