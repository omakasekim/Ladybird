//! Keyboard-only selection in the app: copy mode (term/copymode.rs) and quick select
//! (term/hints.rs). Entering, routing keys, IME, clipboard, opening, drawing and the
//! screen-reader announcements.

use std::time::Instant;

use super::events::Target;
use super::{App, PaneKey};
use crate::i18n::{self, K};
use crate::input::hints::{HintInput, HintResult};
use crate::render::painter::UiPainter;
use crate::term::copymode::{self, CopyMode, Input, Key, KeySet, Outcome};
use crate::term::hints::{self, Found, Open};
use crate::ui::Rect;

/// Copy mode in one pane.
pub(crate) struct CopyState {
    pub key: PaneKey,
    pub cm: CopyMode,
}

/// Quick select over the visible panes.
pub(crate) struct Hints {
    pub targets: Vec<(PaneKey, Found)>,
    /// Label per target (shared by identical texts; empty = more targets than labels).
    pub labels: Vec<String>,
    /// Distinct labels, and the first target holding each.
    pub distinct: Vec<String>,
    pub first: Vec<usize>,
    pub input: HintInput,
    /// `hints.open`: a plain label opens and shift copies (`hints.select`: the reverse).
    pub open_default: bool,
    /// A shifted letter was typed.
    pub shift: bool,
}

/// Copy-mode key from a translated winit press. `None`: not for copy mode (modifier keys,
/// cmd chords, which keep working: cmd+c copies the selection).
pub(crate) fn copy_input(press: &crate::term::keys::Press) -> Option<Input> {
    let chord = press.chord.as_ref()?;
    if chord.cmd {
        return None;
    }
    let key = match chord.key.as_str() {
        "escape" => Key::Escape,
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "home" => Key::Home,
        "end" => Key::End,
        "space" => Key::Char(' '),
        k if k.chars().count() == 1 => {
            let base = press.base.or_else(|| k.chars().next())?;
            let base = latin(base);
            let c = if chord.shift {
                press
                    .shifted
                    .map(latin)
                    .unwrap_or_else(|| base.to_ascii_uppercase())
            } else {
                base
            };
            Key::Char(c)
        }
        _ => return None,
    };
    Some(Input {
        key,
        ctrl: chord.ctrl,
        alt: chord.alt,
    })
}

/// A Hangul 2-set jamo typed with the Korean input source → the Latin key under it, so
/// `j`/`k` and hint labels work without switching layouts.
pub(crate) fn latin(c: char) -> char {
    const MAP: [(char, char); 33] = [
        ('ㅂ', 'q'),
        ('ㅈ', 'w'),
        ('ㄷ', 'e'),
        ('ㄱ', 'r'),
        ('ㅅ', 't'),
        ('ㅛ', 'y'),
        ('ㅕ', 'u'),
        ('ㅑ', 'i'),
        ('ㅐ', 'o'),
        ('ㅔ', 'p'),
        ('ㅁ', 'a'),
        ('ㄴ', 's'),
        ('ㅇ', 'd'),
        ('ㄹ', 'f'),
        ('ㅎ', 'g'),
        ('ㅗ', 'h'),
        ('ㅓ', 'j'),
        ('ㅏ', 'k'),
        ('ㅣ', 'l'),
        ('ㅋ', 'z'),
        ('ㅌ', 'x'),
        ('ㅊ', 'c'),
        ('ㅍ', 'v'),
        ('ㅠ', 'b'),
        ('ㅜ', 'n'),
        ('ㅡ', 'm'),
        ('ㅃ', 'Q'),
        ('ㅉ', 'W'),
        ('ㄸ', 'E'),
        ('ㄲ', 'R'),
        ('ㅆ', 'T'),
        ('ㅒ', 'O'),
        ('ㅖ', 'P'),
    ];
    MAP.iter().find(|(h, _)| *h == c).map_or(c, |(_, l)| *l)
}

impl App {
    /// Read out by a screen reader at the next frame.
    pub(crate) fn say(&mut self, msg: String) {
        self.a11y.builder.announcer.say(msg, Instant::now());
    }

    /// Letters go to copy mode / quick select, not to the input method.
    fn ime_for_modes(&self) {
        if let Some(w) = &self.window {
            w.set_ime_allowed(self.copy.is_none() && self.hints.is_none());
        }
    }

    // ----- copy mode -----

    pub(crate) fn open_copy_mode(&mut self) {
        if self.copy.is_some() {
            return;
        }
        let Some(k) = self.focused_key() else { return };
        let Some(v) = self.panes.get_mut(&k) else {
            return;
        };
        let keys = KeySet::from_setting(
            self.state
                .config
                .as_ref()
                .and_then(|c| c.settings.get("copy_mode_keys"))
                .and_then(|v| v.as_str()),
        );
        v.preedit.clear();
        let cm = {
            let mut t = v.term.lock();
            let mut cm = CopyMode::new(&mut t, keys);
            cm.sync(&mut t);
            cm
        };
        v.invalidate();
        self.copy = Some(CopyState { key: k, cm });
        self.hints = None;
        self.ime_for_modes();
        self.say(
            i18n::t(match keys {
                KeySet::Vi => K::AxAnnCopyMode,
                KeySet::Emacs => K::AxAnnCopyModeEmacs,
            })
            .to_owned(),
        );
        self.redraw();
    }

    /// Leave copy mode without copying (focus moved, pane gone, action again).
    pub(crate) fn close_copy_mode(&mut self) {
        let Some(mut c) = self.copy.take() else {
            return;
        };
        if let Some(v) = self.panes.get_mut(&c.key) {
            c.cm.leave(&mut v.term.lock());
            v.invalidate();
        }
        self.ime_for_modes();
        self.say(i18n::t(K::AxAnnCopyModeOff).to_owned());
        self.redraw();
    }

    /// A key while copy mode is on. False: let the key take its normal path.
    pub(crate) fn copy_key(&mut self, press: &crate::term::keys::Press) -> bool {
        let Some(c) = &self.copy else { return false };
        if self.focused_key().as_ref() != Some(&c.key) {
            self.close_copy_mode();
            return false;
        }
        let Some(inp) = copy_input(press) else {
            // Modifier keys alone are swallowed; cmd chords run as usual.
            return press
                .chord
                .as_ref()
                .is_none_or(|ch| matches!(ch.key.as_str(), "shift" | "control" | "alt" | "super"));
        };
        let Some(c) = self.copy.as_mut() else {
            return false;
        };
        let Some(v) = self.panes.get_mut(&c.key) else {
            self.copy = None;
            self.ime_for_modes();
            return false;
        };
        let out = c.cm.key(&mut v.term.lock(), inp);
        if out != Outcome::Ignored {
            v.invalidate();
        }
        match out {
            Outcome::Ignored | Outcome::Redraw => {}
            Outcome::Copy(text) => {
                self.copy = None;
                self.ime_for_modes();
                let n = text.chars().count();
                if !text.is_empty() {
                    self.set_clipboard(&text, true);
                }
                self.say(i18n::f(K::AxAnnCopied, &[&n.to_string()]));
            }
            Outcome::Exit => {
                self.copy = None;
                self.ime_for_modes();
                self.say(i18n::t(K::AxAnnCopyModeOff).to_owned());
            }
        }
        self.redraw();
        true
    }

    /// Committed IME text while a mode is on (a Hangul search query): to the prompt, never to
    /// the shell. True when consumed.
    pub(crate) fn mode_text(&mut self, text: &str) -> bool {
        if let Some(c) = self.copy.as_mut() {
            c.cm.prompt_text(text);
            self.redraw();
            return true;
        }
        self.hints.is_some()
    }

    /// Called from `frame()` with the overlay painter: the cursor box and pill.
    pub(crate) fn draw_copy_mode(
        &self,
        p: &mut UiPainter,
        cell: crate::render::text::CellMetrics,
        th: &crate::theme::Resolved,
    ) {
        let Some(c) = &self.copy else { return };
        let Some(v) = self.panes.get(&c.key) else {
            return;
        };
        let s = self.scale();
        let (pad_x, pad_y) = self.pads();
        let view = c.cm.view(&v.term.lock());
        let pane = Rect::new(v.rect.x / s, v.rect.y / s, v.rect.w / s, v.rect.h / s);
        copymode::draw(
            p,
            pane,
            ((v.rect.x + pad_x) / s, (v.rect.y + pad_y) / s),
            (cell.w / s, cell.h / s),
            &view,
            th,
        );
    }

    // ----- quick select -----

    pub(crate) fn open_quick_select(&mut self, open_default: bool) {
        if self.hints.is_some() {
            self.close_hints();
            return;
        }
        self.close_copy_mode();
        let Some(server) = self.state.focus.as_ref().map(|f| f.server.clone()) else {
            return;
        };
        let pats = hints::Patterns::from_settings(self.state.config.as_ref().map(|c| &c.settings));
        if self.trace.on {
            for e in &pats.errors {
                eprintln!("lb-trace hints {e}");
            }
        }
        // Focused pane first, so its targets get the short labels.
        let focus = self.focused_key();
        let mut keys: Vec<PaneKey> = self
            .layout
            .panes
            .iter()
            .map(|p| (server.clone(), p.pane.clone()))
            .collect();
        keys.sort_by_key(|k| Some(k) == focus.as_ref());
        let mut targets = Vec::new();
        for k in keys {
            let Some(v) = self.panes.get(&k) else {
                continue;
            };
            for f in hints::find(&v.term.lock(), &pats) {
                targets.push((k.clone(), f));
            }
        }
        // `hints.open`: only what can be opened.
        if open_default {
            targets.retain(|(_, f)| f.open.is_some());
        }
        if self.trace.on {
            eprintln!("lb-trace hints {} targets", targets.len());
        }
        if targets.is_empty() {
            self.say(i18n::t(K::AxAnnHintsNone).to_owned());
            return;
        }
        let found: Vec<Found> = targets.iter().map(|(_, f)| f.clone()).collect();
        let labels = hints::assign(&found);
        let mut distinct = Vec::new();
        let mut first = Vec::new();
        for (i, l) in labels.iter().enumerate() {
            if !l.is_empty() && !distinct.contains(l) {
                distinct.push(l.clone());
                first.push(i);
            }
        }
        let n = distinct.len();
        self.hints = Some(Hints {
            targets,
            labels,
            distinct,
            first,
            input: HintInput::default(),
            open_default,
            shift: false,
        });
        self.ime_for_modes();
        let how = hints_footer(open_default, cfg!(target_os = "macos"));
        self.say(i18n::f(K::AxAnnHints, &[&n.to_string(), &how]));
        self.redraw();
    }

    fn close_hints(&mut self) {
        if self.hints.take().is_some() {
            self.ime_for_modes();
            self.say(i18n::t(K::AxAnnHintsOff).to_owned());
            self.redraw();
        }
    }

    pub(crate) fn hint_key(&mut self, press: &crate::term::keys::Press) {
        let Some(h) = &mut self.hints else { return };
        let Some(chord) = press.chord.as_ref() else {
            return;
        };
        match chord.key.as_str() {
            "escape" => return self.close_hints(),
            "backspace" => {
                h.input.backspace();
                self.redraw();
                return;
            }
            "shift" | "control" | "alt" | "super" => return,
            _ => {}
        }
        if chord.cmd || chord.ctrl {
            return self.close_hints();
        }
        let Some(c) = press.base.map(latin) else {
            return;
        };
        h.shift |= chord.shift || c.is_ascii_uppercase();
        match h.input.push(c, &h.distinct) {
            HintResult::Pending => self.redraw(),
            HintResult::NoMatch => self.close_hints(),
            HintResult::Chosen(i) => {
                let Some(h) = self.hints.take() else { return };
                self.ime_for_modes();
                let Some((k, f)) = h.first.get(i).and_then(|&t| h.targets.get(t)).cloned() else {
                    return;
                };
                let open = h.shift != h.open_default;
                match f.open {
                    Some(o) if open => {
                        let t = match o {
                            Open::Url(u) => Target::Url(u),
                            Open::File { path, line, col } => Target::File { path, line, col },
                        };
                        self.open_target(&k, t);
                    }
                    _ => {
                        self.set_clipboard(&f.text, true);
                        self.say(i18n::f(
                            K::AxAnnCopied,
                            &[&f.text.chars().count().to_string()],
                        ));
                    }
                }
                self.redraw();
            }
        }
    }

    /// Called from `frame()`, where the renderer is taken out of `self`; hence `cell`.
    pub(crate) fn draw_hints(
        &self,
        p: &mut UiPainter,
        cell: crate::render::text::CellMetrics,
        th: &crate::theme::Resolved,
    ) {
        let Some(h) = &self.hints else { return };
        let s = self.scale();
        let (pad_x, pad_y) = self.pads();
        let mut panes: Vec<&PaneKey> = Vec::new();
        for (k, _) in &h.targets {
            if !panes.contains(&k) {
                panes.push(k);
            }
        }
        for k in panes {
            let Some(v) = self.panes.get(k) else { continue };
            let items: Vec<(&Found, &str)> = h
                .targets
                .iter()
                .zip(&h.labels)
                .filter(|((pk, _), _)| pk == k)
                .map(|((_, f), l)| (f, l.as_str()))
                .collect();
            let cols = usize::from(v.term.lock().cols());
            hints::draw(
                p,
                ((v.rect.x + pad_x) / s, (v.rect.y + pad_y) / s),
                (cell.w / s, cell.h / s),
                cols,
                &items,
                &h.input.typed,
                th,
            );
        }
        if let Some(v) = self.focused_key().and_then(|k| self.panes.get(&k)) {
            let pane = Rect::new(v.rect.x / s, v.rect.y / s, v.rect.w / s, v.rect.h / s);
            let text = hints_footer(h.open_default, cfg!(target_os = "macos"));
            hints::draw_pill(p, pane, &text, th);
        }
    }
}

/// The quick-select footer: what a label does, and what Shift+label does instead. The Shift
/// key is named the platform's way (`⇧` on macOS, "Shift" elsewhere).
fn hints_footer(open_default: bool, mac: bool) -> String {
    let mut shift = String::new();
    crate::chrome::data::format_keys_for("shift", mac, &mut shift);
    let shift = shift.trim_end_matches('+');
    i18n::f(
        if open_default {
            K::HintsOpen
        } else {
            K::HintsCopy
        },
        &[shift],
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn hints_footer_names_shift_per_platform() {
        crate::i18n::set(crate::i18n::Locale::En);
        assert_eq!(
            super::hints_footer(false, true),
            "Type a label to copy · ⇧ opens"
        );
        assert_eq!(
            super::hints_footer(false, false),
            "Type a label to copy · Shift opens"
        );
        assert_eq!(
            super::hints_footer(true, false),
            "Type a label to open · Shift copies"
        );
    }

    use super::*;
    use crate::input::Chord;
    use crate::term::keys::Press;
    use lb_term::input::{KeyAction, Mods};

    fn press(
        key: &str,
        base: Option<char>,
        shifted: Option<char>,
        shift: bool,
        ctrl: bool,
    ) -> Press {
        Press {
            chord: Some(Chord {
                cmd: false,
                ctrl,
                alt: false,
                shift,
                key: key.into(),
            }),
            alts: Vec::new(),
            key: None,
            mods: Mods::default(),
            action: KeyAction::Press,
            text: None,
            base,
            shifted,
            ui: None,
        }
    }

    #[test]
    fn presses_become_copy_mode_keys() {
        let p = press("g", Some('g'), Some('G'), true, false);
        assert_eq!(copy_input(&p), Some(Input::ch('G')));
        let p = press("4", Some('4'), Some('$'), true, false);
        assert_eq!(copy_input(&p), Some(Input::ch('$')));
        let p = press("v", Some('v'), None, false, true);
        assert_eq!(copy_input(&p), Some(Input::ctrl('v')));
        let p = press("escape", None, None, false, false);
        assert_eq!(copy_input(&p), Some(Input::key(Key::Escape)));
        let p = press("space", None, None, false, true);
        assert_eq!(copy_input(&p), Some(Input::ctrl(' ')));
        // Korean input source: the jamo maps to the key under it.
        let p = press("ㅓ", Some('ㅓ'), None, false, false);
        assert_eq!(copy_input(&p), Some(Input::ch('j')));
        let p = press("ㅎ", Some('ㅎ'), None, true, false);
        assert_eq!(copy_input(&p), Some(Input::ch('G')));
        // cmd chords and bare modifiers are not copy-mode keys.
        let mut p = press("c", Some('c'), None, false, false);
        if let Some(ch) = p.chord.as_mut() {
            ch.cmd = true;
        }
        assert_eq!(copy_input(&p), None);
        let p = press("shift", None, None, true, false);
        assert_eq!(copy_input(&p), None);
    }

    #[test]
    fn hangul_jamo_map_to_qwerty() {
        assert_eq!(latin('ㅁ'), 'a');
        assert_eq!(latin('ㄴ'), 's');
        assert_eq!(latin('ㅃ'), 'Q');
        assert_eq!(latin('x'), 'x');
        assert_eq!(latin('한'), '한');
    }
}
