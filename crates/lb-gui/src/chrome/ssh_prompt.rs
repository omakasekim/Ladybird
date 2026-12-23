//! The SSH prompt overlay (v0.6): the questions a native SSH domain raises, answered inside the
//! window (never an OS dialog, never the terminal).
//!
//! - **Passphrase** for an encrypted identity file: a masked field (dots; never copied, never
//!   drawn in clear, IME preedit hidden). Enter unlocks, Escape skips the key. The text leaves
//!   here as [`Secret`] (wiped on drop) and the unlocked key stays in memory only.
//! - **Unknown host key**: the fingerprint, and "Trust this key and connect" / "Cancel". Focus
//!   starts on Cancel, so Enter alone never trusts a key.
//! - **Changed host key**: a warning. "Refuse" is the primary, focused button (Enter and Escape
//!   both refuse). "Replace the recorded key…" only opens a second step that needs the host entry
//!   (`host` or `[host]:port`) typed exactly before "Replace and connect" does anything.
//!
//! Tab, Left and Right move the focus between the two buttons. Clicking the scrim does nothing:
//! a prompt must be answered.

use super::Ctx;
use super::rich::{self, Rich};
use super::style::*;
use super::widgets::{self, ButtonKind, Edit, TextInput};
use crate::i18n::{self, K};
use crate::model::{Intent, Secret};
use crate::ui::{Input, Key, Rect, Weight};

#[derive(Clone, Debug, PartialEq)]
pub enum PromptKind {
    Passphrase,
    UnknownKey,
    /// `confirm`: what must be typed to replace the recorded key.
    ChangedKey {
        confirm: String,
    },
}

/// One question. `id` is new for every prompt (the overlay resets its field and focus).
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub id: u64,
    pub kind: PromptKind,
    pub title: String,
    /// Plain text (fingerprints, paths), wrapped to the panel.
    pub lines: Vec<String>,
}

#[derive(Default)]
pub struct SshPromptView {
    pub prompt: Option<Prompt>,
    seen: Option<u64>,
    field: TextInput,
    /// Changed key: the typed-confirmation step is showing.
    replacing: bool,
    /// Focused button: 0 = the safe one (cancel / refuse / skip), 1 = the other.
    focus: usize,
}

const W: f32 = 480.0;
const WIN_MARGIN_X: f32 = 48.0;
const MIN_TOP: f32 = 64.0;
const PAD: f32 = 24.0;
const GAP: f32 = 8.0;
const FIELD_H: f32 = 32.0;
const BTN_H: f32 = 32.0;
const BTN_MIN_W: f32 = 88.0;
const BTN_TEXT_PAD: f32 = 16.0;
const MAX_LINES: usize = 12;
/// Drawn instead of each typed character.
const DOT: char = '•';

fn ceil_grid(v: f32) -> f32 {
    (v / GRID).ceil() * GRID
}

/// What the overlay decided this frame.
enum Answer {
    Accept,
    Refuse,
}

impl SshPromptView {
    pub fn is_open(&self) -> bool {
        self.prompt.is_some()
    }

    /// The open prompt, for the accessibility tree (a11y/tree.rs). The typed text is never
    /// part of it.
    pub fn a11y_view(&self) -> Option<Prompt> {
        self.prompt.clone()
    }

    /// The prompt was answered through accessibility: close it if it is still showing.
    pub fn answered(&mut self, id: u64) {
        if self.prompt.as_ref().is_some_and(|p| p.id == id) {
            self.reset(id);
            self.prompt = None;
        }
    }

    /// The typed text (tests).
    #[cfg(test)]
    pub fn typed(&self) -> &str {
        &self.field.text
    }

    /// Whether the changed-key confirmation step is showing (tests).
    #[cfg(test)]
    pub fn replacing(&self) -> bool {
        self.replacing
    }

    /// Text already typed into the current prompt's field (golden scenes).
    #[cfg(test)]
    pub fn type_for_test(&mut self, s: &str) {
        if let Some(id) = self.prompt.as_ref().map(|p| p.id) {
            self.reset(id);
        }
        self.field.set(s);
        self.field.anchor = self.field.caret;
    }

    fn reset(&mut self, id: u64) {
        use zeroize::Zeroize as _;
        self.field.text.zeroize();
        self.field.clear();
        self.seen = Some(id);
        self.replacing = false;
        self.focus = 0;
    }

    fn has_field(&self, kind: &PromptKind) -> bool {
        matches!(kind, PromptKind::Passphrase) || self.replacing
    }

    pub fn draw(&mut self, cx: &mut Ctx) {
        let Some(pr) = self.prompt.clone() else {
            return;
        };
        if self.seen != Some(pr.id) {
            self.reset(pr.id);
        }
        let mut answer: Option<Answer> = None;
        let field_on = self.has_field(&pr.kind);
        let matches = match &pr.kind {
            PromptKind::ChangedKey { confirm } => self.replacing && self.field.text == *confirm,
            _ => true,
        };

        // Keys.
        if cx.keys {
            if field_on {
                // The field takes typing; Enter and Escape come back as Submit / Cancel.
                let quiet;
                let input = if matches!(pr.kind, PromptKind::Passphrase) {
                    // Never show the composition of a passphrase in clear.
                    quiet = Input {
                        preedit: String::new(),
                        ..cx.input.clone()
                    };
                    &quiet
                } else {
                    cx.input
                };
                match self.field.handle(input) {
                    Edit::Submit => match &pr.kind {
                        PromptKind::Passphrase => answer = Some(Answer::Accept),
                        _ if matches => answer = Some(Answer::Accept),
                        _ => {}
                    },
                    Edit::Cancel => answer = Some(Answer::Refuse),
                    Edit::Changed | Edit::None => {}
                }
            } else {
                for k in &cx.input.keys {
                    match k {
                        Key::Escape => answer = Some(Answer::Refuse),
                        Key::Tab | Key::Left | Key::Right => self.focus = 1 - self.focus.min(1),
                        Key::Enter => match (&pr.kind, self.focus) {
                            (PromptKind::ChangedKey { .. }, 1) => {
                                self.replacing = true;
                                self.focus = 0;
                            }
                            (_, 1) => answer = Some(Answer::Accept),
                            _ => answer = Some(Answer::Refuse),
                        },
                        _ => {}
                    }
                }
            }
        }

        // Layout.
        let w = W.min(cx.window.w - WIN_MARGIN_X).max(0.0);
        let inner_w = (w - PAD * 2.0).max(0.0);
        let title_lh = cx.m.line_h(cx.p, FONT_LG, Weight::Medium);
        let lh = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        let title_h = ceil_grid(title_lh);
        let line_h = ceil_grid(lh);
        // Fingerprints and paths are set in the terminal font.
        let codes: Vec<rich::Code> = pr.lines.iter().map(|l| rich::code_words(l)).collect();
        let text = |i: usize| Rich {
            text: &pr.lines[i],
            code: &codes[i],
            size: FONT_SM,
            weight: Weight::Regular,
        };
        let mut wrapped: Vec<(usize, (usize, usize))> = Vec::new();
        for i in 0..pr.lines.len() {
            let lines = text(i).wrap(cx.p, cx.m, inner_w);
            wrapped.extend(lines.into_iter().map(|l| (i, l)));
        }
        wrapped.truncate(MAX_LINES);
        let hint = match &pr.kind {
            PromptKind::ChangedKey { confirm } if self.replacing => {
                Some(i18n::f(K::SshReplaceHint, &[confirm]))
            }
            _ => None,
        };
        let field_on = self.has_field(&pr.kind);
        let mut h = PAD + title_h + GAP + wrapped.len() as f32 * line_h;
        if hint.is_some() {
            h += GAP + line_h;
        }
        if field_on {
            h += GAP * 2.0 + FIELD_H;
        }
        h += GAP * 3.0 + BTN_H + PAD;
        let x = cx.window.x + (cx.window.w - w) * 0.5;
        let y = cx.window.y + ((cx.window.h - h) / 3.0).max(MIN_TOP.min(cx.window.h * 0.1));
        let panel = Rect::new(x, y, w, h).snap();
        widgets::panel(cx.p, panel, cx.t);
        let inner = panel.inset(PAD, PAD);
        let mut cy = inner.y;

        // Title (a changed key is a warning: red).
        let title_color = match pr.kind {
            PromptKind::ChangedKey { .. } => cx.t.ansi[1],
            _ => cx.t.text,
        };
        cx.m.draw_fit(
            cx.p,
            inner.x,
            cy + ((title_h - title_lh) * 0.5).round(),
            &pr.title,
            FONT_LG,
            Weight::Medium,
            title_color,
            inner.w,
        );
        cy += title_h + GAP;
        for &(i, l) in &wrapped {
            let at = (inner.x, cy + ((line_h - lh) * 0.5).round());
            text(i).draw(cx.p, cx.m, at, l, cx.t.text_muted, None);
            cy += line_h;
        }
        if let Some(hint) = &hint {
            cy += GAP;
            cx.m.draw_fit(
                cx.p,
                inner.x,
                cy + ((line_h - lh) * 0.5).round(),
                hint,
                FONT_SM,
                Weight::Medium,
                cx.t.text,
                inner.w,
            );
            cy += line_h;
        }

        // The field: masked for a passphrase, plain for the confirmation.
        if field_on {
            cy += GAP * 2.0;
            let box_r = Rect::new(inner.x, cy, inner.w, FIELD_H);
            cx.p.rect(box_r, RADIUS_SM, cx.t.surface2);
            cx.p.border(box_r, RADIUS_SM, HAIRLINE, cx.t.focus_ring);
            let fr = box_r.inset(10.0, 0.0);
            match pr.kind {
                PromptKind::Passphrase => {
                    let n = self.field.text.chars().count();
                    let caret = self.field.text[..self.field.caret].chars().count();
                    let anchor = self.field.text[..self.field.anchor].chars().count();
                    let dots: String = std::iter::repeat_n(DOT, n).collect();
                    let mut shown = TextInput::with_text(&dots);
                    shown.caret = caret * DOT.len_utf8();
                    shown.anchor = anchor * DOT.len_utf8();
                    let quiet = Input {
                        preedit: String::new(),
                        clicked: false,
                        down: false,
                        double: false,
                        ..cx.input.clone()
                    };
                    shown.draw(
                        cx.p,
                        cx.m,
                        &quiet,
                        fr,
                        cx.t,
                        i18n::t(K::SshPassHint),
                        true,
                        FONT,
                    );
                }
                _ => {
                    self.field
                        .draw(cx.p, cx.m, cx.input, fr, cx.t, "", true, FONT);
                }
            }
            cy += FIELD_H;
        }

        // Buttons, right-aligned: [safe] [other]. The changed-key prompt's primary is Refuse.
        cy += GAP * 3.0;
        let (safe, other) = match (&pr.kind, self.replacing) {
            (PromptKind::Passphrase, _) => (K::SshSkipKey, K::SshUnlock),
            (PromptKind::UnknownKey, _) => (K::Cancel, K::DmTrust),
            (PromptKind::ChangedKey { .. }, false) => (K::SshRefuse, K::SshReplace),
            (PromptKind::ChangedKey { .. }, true) => (K::SshRefuse, K::SshReplaceGo),
        };
        let (safe_kind, other_kind) = match (&pr.kind, matches) {
            (PromptKind::ChangedKey { .. }, true) => (ButtonKind::Primary, ButtonKind::Secondary),
            (PromptKind::ChangedKey { .. }, false) => (ButtonKind::Primary, ButtonKind::Ghost),
            _ => (ButtonKind::Secondary, ButtonKind::Primary),
        };
        let bw = |cx: &mut Ctx, k: K| {
            (cx.m.width(cx.p, i18n::t(k), FONT, Weight::Medium) + BTN_TEXT_PAD * 2.0)
                .max(BTN_MIN_W)
                .round()
        };
        let (w_safe, w_other) = (bw(cx, safe), bw(cx, other));
        let r_other = Rect::new(inner.right() - w_other, cy, w_other, BTN_H);
        let r_safe = Rect::new(r_other.x - GAP - w_safe, cy, w_safe, BTN_H);
        if widgets::button(cx.p, cx.m, cx.input, r_safe, i18n::t(safe), safe_kind, cx.t) {
            answer = Some(Answer::Refuse);
        }
        if widgets::button(
            cx.p,
            cx.m,
            cx.input,
            r_other,
            i18n::t(other),
            other_kind,
            cx.t,
        ) {
            match (&pr.kind, self.replacing) {
                (PromptKind::ChangedKey { .. }, false) => {
                    self.replacing = true;
                    self.focus = 0;
                }
                (PromptKind::ChangedKey { .. }, true) if !matches => {}
                _ => answer = Some(Answer::Accept),
            }
        }
        if !self.has_field(&pr.kind) {
            let fr = if self.focus == 1 { r_other } else { r_safe };
            cx.p.border(fr.inset(-2.0, -2.0), RADIUS_SM + 2.0, 2.0, cx.t.focus_ring);
        }

        if let Some(a) = answer {
            let accept = matches!(a, Answer::Accept);
            let text = Secret(if accept {
                std::mem::take(&mut self.field.text)
            } else {
                String::new()
            });
            self.reset(pr.id);
            self.prompt = None;
            cx.out.push(Intent::SshPrompt {
                id: pr.id,
                accept,
                text,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    //! Through the whole chrome (recording painter, no window): the overlay is the top modal.
    use super::*;
    use crate::chrome::Chrome;
    use crate::chrome::testing::*;

    fn prompt(kind: PromptKind) -> Chrome {
        let mut c = Chrome::default();
        c.ssh.prompt = Some(Prompt {
            id: 7,
            kind,
            title: "t".into(),
            lines: vec!["SHA256:abc".into(), "a long line ".repeat(20)],
        });
        c
    }

    fn frame(c: &mut Chrome, input: &Input) -> (Vec<Intent>, Vec<String>) {
        let st = fixture();
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let mut p = Recorder::default();
        assert!(c.wants_keyboard(&st));
        let out = c.draw(&mut p, input, &st, &l);
        assert_eq!(p.clip_depth, 0);
        (out, p.texts().into_iter().map(str::to_owned).collect())
    }

    fn keys(k: &[Key]) -> Input {
        Input {
            keys: k.to_vec(),
            ..Default::default()
        }
    }

    fn typed(s: &str) -> Input {
        Input {
            text: s.into(),
            ..Default::default()
        }
    }

    fn answer(out: &[Intent]) -> Option<(u64, bool, String)> {
        out.iter().find_map(|i| match i {
            Intent::SshPrompt { id, accept, text } => Some((*id, *accept, text.0.clone())),
            _ => None,
        })
    }

    #[test]
    fn passphrase_is_masked_and_submitted_on_enter() {
        let mut c = prompt(PromptKind::Passphrase);
        let (out, texts) = frame(&mut c, &typed("hunter2"));
        assert!(answer(&out).is_none());
        assert_eq!(c.ssh.typed(), "hunter2");
        assert!(
            !texts.iter().any(|t| t.contains("hunter2")),
            "never drawn in clear: {texts:?}"
        );
        assert!(texts.iter().any(|t| t == "•••••••"), "{texts:?}");
        let (out, _) = frame(&mut c, &keys(&[Key::Enter]));
        assert_eq!(answer(&out), Some((7, true, "hunter2".into())));
        assert!(!c.ssh.is_open());
        assert!(!format!("{out:?}").contains("hunter2"), "Debug hides it");
    }

    #[test]
    fn escape_skips_a_passphrase() {
        let mut c = prompt(PromptKind::Passphrase);
        frame(&mut c, &typed("x"));
        let (out, _) = frame(&mut c, &keys(&[Key::Escape]));
        assert_eq!(answer(&out), Some((7, false, String::new())));
    }

    #[test]
    fn unknown_key_enter_alone_cancels() {
        let mut c = prompt(PromptKind::UnknownKey);
        let (out, texts) = frame(&mut c, &keys(&[Key::Enter]));
        assert_eq!(answer(&out).map(|a| a.1), Some(false));
        assert!(texts.iter().any(|t| t.contains("SHA256:abc")), "{texts:?}");
        let mut c = prompt(PromptKind::UnknownKey);
        let (out, _) = frame(&mut c, &keys(&[Key::Tab, Key::Enter]));
        assert_eq!(
            answer(&out).map(|a| a.1),
            Some(true),
            "trust needs the focus moved"
        );
    }

    #[test]
    fn changed_key_refuses_by_default_and_replace_needs_the_host_typed() {
        let changed = || {
            prompt(PromptKind::ChangedKey {
                confirm: "[box]:2222".into(),
            })
        };
        for k in [Key::Enter, Key::Escape] {
            let mut c = changed();
            let (out, _) = frame(&mut c, &keys(std::slice::from_ref(&k)));
            assert_eq!(answer(&out).map(|a| a.1), Some(false), "{k:?} refuses");
        }
        let mut c = changed();
        let (out, _) = frame(&mut c, &keys(&[Key::Right, Key::Enter]));
        assert!(answer(&out).is_none());
        assert!(c.ssh.replacing());
        // Wrong text: Enter does nothing.
        frame(&mut c, &typed("box"));
        let (out, texts) = frame(&mut c, &keys(&[Key::Enter]));
        assert!(answer(&out).is_none(), "{out:?}");
        assert!(
            texts.iter().any(|t| t.contains("[box]:2222")),
            "the hint names what to type: {texts:?}"
        );
        // The exact entry: replaced.
        let mut c = changed();
        frame(&mut c, &keys(&[Key::Tab, Key::Enter]));
        frame(&mut c, &typed("[box]:2222"));
        let (out, _) = frame(&mut c, &keys(&[Key::Enter]));
        assert_eq!(answer(&out), Some((7, true, "[box]:2222".into())));
        // Escape in the confirmation step still refuses.
        let mut c = changed();
        frame(&mut c, &keys(&[Key::Tab, Key::Enter]));
        let (out, _) = frame(&mut c, &keys(&[Key::Escape]));
        assert_eq!(answer(&out).map(|a| a.1), Some(false));
    }

    #[test]
    fn a_new_prompt_starts_clean() {
        let mut c = prompt(PromptKind::Passphrase);
        frame(&mut c, &typed("secret"));
        if let Some(p) = c.ssh.prompt.as_mut() {
            p.id = 8;
        }
        frame(&mut c, &Input::default());
        assert_eq!(c.ssh.typed(), "");
    }
}
