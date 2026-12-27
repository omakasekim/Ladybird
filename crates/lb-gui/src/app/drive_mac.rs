//! A Mac's keyboard for the window tests: what an input method and winit's view make of a key before the
//! app hears of it.
//!
//! [`Mac`] keeps what winit 0.30.13 keeps in `platform_impl/macos/view.rs` (the marked text, the state of
//! the input method, whether it is allowed), and does with it what `keyDown:`, `insertText:`,
//! `setMarkedText:`, `doCommandBySelector:`, `unmarkText` and `set_ime_allowed` do there. In front of it
//! is a 2-set Hangul automaton. So the tests show what the app makes of the calls that macOS is known to
//! make. They cannot show that a version of macOS makes other ones.

use std::collections::VecDeque;

use lb_term::input::KeyAction;
use winit::event::{Ime, WindowEvent};
use winit::keyboard::{Key, KeyCode, KeyLocation, ModifiersState, NamedKey, PhysicalKey};

use super::hands::{Hands, jamo};
use super::{Drive, UserEvent};
use crate::app::ime::{self, MacKey};
use crate::input::hangul::Syllable;
use crate::input::layout;
use crate::term::keys::Raw;

/// The input source that is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Abc,
    /// Apple's 2-set Korean.
    Korean,
    /// Somebody else's 2-set Korean, on a Latin layout.
    Gureum,
}

impl Source {
    fn id(self) -> &'static str {
        match self {
            Source::Abc => "com.apple.keylayout.ABC",
            Source::Korean => "com.apple.inputmethod.Korean.2SetKorean",
            Source::Gureum => "org.youknowone.inputmethod.Gureum.han2",
        }
    }
}

/// How the second space of one press comes. Which of these it is on a real Mac is not known for certain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bar {
    /// Inserted twice.
    Inserted,
    /// Marked and inserted twice.
    Marked,
    /// Inserted once, and then the key is passed on.
    Key,
    /// The whole press is reported twice.
    Again,
}

/// What an input method does with the key that ended a syllable, once the syllable is inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum After {
    /// Its text is inserted too, a command is passed on.
    Inserts,
    /// Nothing that the view would tell.
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Disabled,
    Ground,
    Preedit,
    Committed,
}

pub(super) struct Mac {
    pub d: Drive,
    source: Source,
    pub after: After,
    /// Whether app/macos.rs looks at the keys first.
    pub watch: bool,
    pub bar: Bar,
    clock: f64,
    /// A key that is in the menu bar with cmd, and its action. The view hears of its release only.
    pub menu: Option<(&'static str, &'static str)>,
    /// The input source was changed since the last key.
    changed: bool,
    // winit's view.
    allowed: bool,
    state: State,
    marked: String,
    forward: bool,
    held: ModifiersState,
    /// What the view says while the app is busy with something else is given out afterwards.
    later: VecDeque<Ime>,
    resets: u32,
    // The input method.
    syllable: Syllable,
    /// An accent that waits for its letter.
    dead: Option<char>,
}

/// A key: where it is, its number in AppKit where the app looks at that, and what it gives.
#[derive(Clone, Copy)]
struct Cap {
    at: KeyCode,
    code: u16,
    named: Option<NamedKey>,
    /// Without and with shift.
    latin: (char, char),
    hangul: Option<(char, char)>,
}

const NAMED: [(&str, KeyCode, u16, NamedKey, char); 9] = [
    ("enter", KeyCode::Enter, 36, NamedKey::Enter, '\r'),
    ("tab", KeyCode::Tab, 48, NamedKey::Tab, '\t'),
    ("space", KeyCode::Space, 49, NamedKey::Space, ' '),
    (
        "backspace",
        KeyCode::Backspace,
        51,
        NamedKey::Backspace,
        '\u{7f}',
    ),
    ("escape", KeyCode::Escape, 53, NamedKey::Escape, '\u{1b}'),
    (
        "left",
        KeyCode::ArrowLeft,
        123,
        NamedKey::ArrowLeft,
        '\u{f702}',
    ),
    (
        "right",
        KeyCode::ArrowRight,
        124,
        NamedKey::ArrowRight,
        '\u{f703}',
    ),
    (
        "down",
        KeyCode::ArrowDown,
        125,
        NamedKey::ArrowDown,
        '\u{f701}',
    ),
    ("up", KeyCode::ArrowUp, 126, NamedKey::ArrowUp, '\u{f700}'),
];

const PLACES: [KeyCode; 47] = [
    KeyCode::KeyA,
    KeyCode::KeyB,
    KeyCode::KeyC,
    KeyCode::KeyD,
    KeyCode::KeyE,
    KeyCode::KeyF,
    KeyCode::KeyG,
    KeyCode::KeyH,
    KeyCode::KeyI,
    KeyCode::KeyJ,
    KeyCode::KeyK,
    KeyCode::KeyL,
    KeyCode::KeyM,
    KeyCode::KeyN,
    KeyCode::KeyO,
    KeyCode::KeyP,
    KeyCode::KeyQ,
    KeyCode::KeyR,
    KeyCode::KeyS,
    KeyCode::KeyT,
    KeyCode::KeyU,
    KeyCode::KeyV,
    KeyCode::KeyW,
    KeyCode::KeyX,
    KeyCode::KeyY,
    KeyCode::KeyZ,
    KeyCode::Digit0,
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
    KeyCode::Backquote,
    KeyCode::Minus,
    KeyCode::Equal,
    KeyCode::BracketLeft,
    KeyCode::BracketRight,
    KeyCode::Backslash,
    KeyCode::Semicolon,
    KeyCode::Quote,
    KeyCode::Comma,
    KeyCode::Period,
    KeyCode::Slash,
];

fn cap(name: &str) -> Cap {
    if let Some(&(_, at, code, named, c)) = NAMED.iter().find(|k| k.0 == name) {
        return Cap {
            at,
            code,
            named: Some(named),
            latin: (c, c),
            hangul: None,
        };
    }
    let c = name.chars().next().expect("a key");
    let on = |at: &&KeyCode| layout::us(PhysicalKey::Code(**at)).is_some_and(|k| k.0 == c);
    let at = *PLACES
        .iter()
        .find(on)
        .unwrap_or_else(|| panic!("no key {name}"));
    Cap {
        at,
        // Of a letter or a mark: none of those that app/ime.rs knows by number.
        code: 0,
        named: None,
        latin: layout::us(PhysicalKey::Code(at)).expect("on the keyboard"),
        hangul: jamo(c),
    }
}

fn modifier(name: &str) -> Option<(ModifiersState, KeyCode, NamedKey)> {
    Some(match name {
        "cmd" => (ModifiersState::SUPER, KeyCode::SuperLeft, NamedKey::Super),
        "ctrl" => (
            ModifiersState::CONTROL,
            KeyCode::ControlLeft,
            NamedKey::Control,
        ),
        "alt" => (ModifiersState::ALT, KeyCode::AltLeft, NamedKey::Alt),
        "shift" => (ModifiersState::SHIFT, KeyCode::ShiftLeft, NamedKey::Shift),
        _ => return None,
    })
}

impl Mac {
    pub fn new(mut d: Drive) -> Mac {
        d.app.test_korean = Some(false);
        d.app.settle_typing();
        Mac {
            source: Source::Abc,
            after: After::Inserts,
            watch: true,
            bar: Bar::Inserted,
            clock: 0.0,
            menu: None,
            changed: false,
            allowed: d.app.gate.method,
            state: State::Disabled,
            marked: String::new(),
            forward: false,
            held: ModifiersState::empty(),
            later: VecDeque::new(),
            resets: d.app.ime_resets,
            syllable: Syllable::default(),
            dead: None,
            d,
        }
    }

    // ----- hands -----

    /// Selects another input source, as the menu bar or a key of the system does.
    pub fn select(&mut self, source: Source) {
        self.stop_composing();
        self.changed |= self.source != source;
        self.source = source;
        self.d.app.test_korean = Some(source != Source::Abc);
        self.settle();
    }

    /// Another window gets the keyboard, and the input method finishes what it is composing. `first`:
    /// before the view hears that it lost the keyboard.
    pub fn leave(&mut self, first: bool) {
        if first {
            self.stop_composing();
        }
        self.d.app.on_window_event(WindowEvent::Focused(false));
        self.answer();
        self.stop_composing();
        self.settle();
    }

    pub fn come_back(&mut self) {
        self.d.app.on_window_event(WindowEvent::Focused(true));
        self.settle();
    }

    pub fn down(&mut self, name: &str) {
        if let Some(m) = modifier(name) {
            return self.flags(m, true);
        }
        let k = cap(name);
        self.clock += 1.0;
        let at = self.clock;
        ime::watch(|w| w.went_down(PhysicalKey::Code(k.at), at));
        if self.watch && self.source != Source::Abc {
            self.look(&k);
        }
        match self.menu.filter(|m| m.0 == name && self.held.super_key()) {
            Some((_, action)) => self.d.app.on_user_event(UserEvent::Menu(action.into())),
            None => self.key_down(&k),
        }
        if self.bar == Bar::Again && self.source == Source::Korean && k.at == KeyCode::Space {
            ime::watch(|w| w.went_down(PhysicalKey::Code(k.at), at));
            self.key_down(&k);
        }
        self.settle();
    }

    pub fn up(&mut self, name: &str) {
        if let Some(m) = modifier(name) {
            return self.flags(m, false);
        }
        // keyUp:
        if matches!(self.state, State::Ground | State::Disabled) {
            self.send(&cap(name), KeyAction::Release);
        }
        self.settle();
    }

    /// The text that the input method has in hand.
    pub fn composing(&self) -> String {
        self.syllable.text()
    }

    /// Whether the keys go through the input method.
    pub fn allowed(&self) -> bool {
        self.allowed
    }

    // ----- app/macos.rs -----

    /// `key_down` there, with this view.
    fn look(&mut self, k: &Cap) {
        let chars = self.characters(k);
        let key = MacKey {
            code: k.code,
            chars: &chars,
            ctrl: self.held.control_key(),
            alt: self.held.alt_key(),
            cmd: self.held.super_key(),
        };
        let id = self.source.id();
        if let Some(syllable) = ime::watch(|w| w.key_down(id, &key)) {
            ime::watch(|w| w.ending = true);
            self.insert_text(&syllable);
            ime::watch(|w| w.ending = false);
            self.unmark_text();
        }
    }

    // ----- winit's view -----

    /// An event for the app, and what the app asks of the view meanwhile.
    fn tell(&mut self, ev: Ime) {
        self.d.app.on_window_event(WindowEvent::Ime(ev));
        self.answer();
    }

    /// Does what the app has asked for. It asked from inside of a handler, so the view's own events
    /// about it wait.
    fn answer(&mut self) {
        if self.resets != self.d.app.ime_resets {
            self.resets = self.d.app.ime_resets;
            self.marked.clear();
            self.syllable = Syllable::default();
            self.dead = None;
            self.later.push_back(Ime::Preedit(String::new(), None));
            if self.state != State::Disabled {
                self.state = State::Ground;
            }
        }
        let allow = self.d.app.gate.method;
        if self.allowed != allow {
            self.allowed = allow;
            if !allow {
                // The input method itself is told nothing.
                self.marked.clear();
                if self.state != State::Disabled {
                    self.state = State::Disabled;
                    self.later.push_back(Ime::Disabled);
                }
            }
        }
    }

    fn insert_text(&mut self, text: &str) {
        let control = text.chars().next().is_some_and(char::is_control);
        if !self.marked.is_empty() && self.state != State::Disabled && !control {
            self.tell(Ime::Preedit(String::new(), None));
            self.tell(Ime::Commit(text.into()));
            self.state = State::Committed;
        }
    }

    fn set_marked_text(&mut self, text: &str) {
        self.marked = text.into();
        if self.state == State::Disabled {
            self.tell(Ime::Enabled);
        }
        self.state = if text.is_empty() {
            State::Ground
        } else {
            State::Preedit
        };
        let end = (!text.is_empty()).then_some((text.len(), text.len()));
        self.tell(Ime::Preedit(text.into(), end));
    }

    fn unmark_text(&mut self) {
        self.marked.clear();
        self.syllable = Syllable::default();
        self.dead = None;
        self.tell(Ime::Preedit(String::new(), None));
        if self.state != State::Disabled {
            self.state = State::Ground;
        }
    }

    fn do_command(&mut self) {
        if self.state == State::Committed {
            return;
        }
        self.forward = true;
        if !self.marked.is_empty() && self.state == State::Preedit {
            self.state = State::Ground;
        }
    }

    fn key_down(&mut self, k: &Cap) {
        if std::mem::take(&mut self.changed) && self.state != State::Disabled {
            self.state = State::Disabled;
            self.tell(Ime::Disabled);
        }
        let before = self.state;
        self.forward = false;
        if self.allowed {
            self.interpret(k);
            if self.state == State::Committed {
                self.marked.clear();
            }
        }
        let had_ime_input = match self.state {
            State::Committed => {
                self.state = State::Ground;
                true
            }
            State::Preedit => true,
            s => s != before,
        };
        if !had_ime_input || self.forward {
            self.send(k, KeyAction::Press);
        }
    }

    /// `flagsChanged:`. The key itself is reported before the new state.
    fn flags(&mut self, (bit, at, named): (ModifiersState, KeyCode, NamedKey), down: bool) {
        let key = Key::Named(named);
        self.d.app.key_event(Raw {
            action: if down {
                KeyAction::Press
            } else {
                KeyAction::Release
            },
            logical: &key,
            physical: PhysicalKey::Code(at),
            location: KeyLocation::Left,
            base: &key,
            text: None,
            all: None,
            mods: self.held,
        });
        self.answer();
        self.held.set(bit, down);
        let now = self.held;
        self.d
            .app
            .on_window_event(WindowEvent::ModifiersChanged(now.into()));
        self.settle();
    }

    /// `create_key_event`, and the event to the app.
    fn send(&mut self, k: &Cap, action: KeyAction) {
        let chars = Some(self.characters(k)).filter(|c| !c.is_empty());
        let (alone, with_shift) = self.on_layout(k);
        let modified = self.held.control_key() || self.held.super_key();
        let (base, logical) = match k.named {
            Some(n) => (Key::Named(n), Key::Named(n)),
            None => {
                let shifted = if self.held.shift_key() {
                    with_shift
                } else {
                    alone
                };
                let logical = match &chars {
                    Some(c) if !modified => c.clone(),
                    _ => shifted.to_string(),
                };
                (
                    Key::Character(alone.to_string().into()),
                    Key::Character(logical.into()),
                )
            }
        };
        let text = (action != KeyAction::Release)
            .then(|| logical.to_text().map(str::to_owned))
            .flatten();
        self.d.app.key_event(Raw {
            action,
            logical: &logical,
            physical: PhysicalKey::Code(k.at),
            location: KeyLocation::Standard,
            base: &base,
            text: text.as_deref(),
            all: chars.as_deref(),
            mods: self.held,
        });
        self.answer();
    }

    // ----- AppKit -----

    /// What the key gives in the layout, without and with shift.
    fn on_layout(&self, k: &Cap) -> (char, char) {
        match (self.source, k.hangul) {
            (Source::Korean, Some(jamo)) => jamo,
            (Source::Korean, None) if k.at == KeyCode::Backquote => ('₩', '~'),
            _ => k.latin,
        }
    }

    /// `-[NSEvent characters]`: with every modifier.
    fn characters(&self, k: &Cap) -> String {
        let m = self.held;
        let pick = |(a, b): (char, char)| if m.shift_key() { b } else { a };
        let c = pick(k.latin);
        if k.named.is_some() {
            return c.to_string();
        }
        if m.control_key() {
            let c = k.latin.0;
            return if c.is_ascii_lowercase() {
                char::from(c as u8 - b'a' + 1).to_string()
            } else {
                c.to_string()
            };
        }
        if m.super_key() {
            return c.to_string();
        }
        if m.alt_key() {
            // Option is Alt: winit gives the view the key without it.
            if self.d.app.gate.meta {
                return pick(self.on_layout(k)).to_string();
            }
            return match (self.source, c) {
                // The Korean layout has the Latin letters there.
                (Source::Korean, c) => c.to_string(),
                (_, 'b') => "∫".into(),
                (_, 's') => "ß".into(),
                // The accents.
                (_, 'e' | 'u' | 'i' | 'n' | '`') => String::new(),
                (_, c) => c.to_string(),
            };
        }
        pick(self.on_layout(k)).to_string()
    }

    /// `interpretKeyEvents:`: the input method is asked first, then the key bindings of AppKit.
    fn interpret(&mut self, k: &Cap) {
        let m = self.held;
        let plain = !m.control_key() && !m.super_key() && !m.alt_key();
        if plain && self.source != Source::Abc {
            if let Some((alone, with_shift)) = k.hangul {
                let jamo = if m.shift_key() { with_shift } else { alone };
                let done = self.syllable.add(jamo);
                if !done.is_empty() {
                    self.insert_text(&done);
                }
                let now = self.syllable.text();
                return self.set_marked_text(&now);
            }
            if k.named == Some(NamedKey::Backspace) && self.syllable.back() {
                let now = self.syllable.text();
                return self.set_marked_text(&now);
            }
        }
        let done = std::mem::take(&mut self.syllable).text();
        if !done.is_empty() {
            self.insert_text(&done);
            if self.after == After::Nothing {
                return;
            }
        }
        // Where nothing is composed, Apple's method marks a space, and it comes twice. (After a syllable that
        // app/macos.rs has finished, nothing is composed.)
        if plain && done.is_empty() && self.source == Source::Korean && k.at == KeyCode::Space {
            self.set_marked_text(" ");
            self.insert_text(" ");
            match self.bar {
                Bar::Inserted | Bar::Again => self.insert_text(" "),
                Bar::Marked => {
                    self.set_marked_text(" ");
                    self.insert_text(" ");
                }
                Bar::Key => self.set_marked_text(""),
            }
            return;
        }
        let chars = self.characters(k);
        if let Some(accent) = self.dead.take() {
            let made = match (accent, chars.as_str()) {
                ('e', "e") => "é".to_owned(),
                (_, c) => format!("´{c}"),
            };
            return self.insert_text(&made);
        }
        if m.alt_key() && chars.is_empty() {
            self.dead = Some(k.latin.0);
            return self.set_marked_text("´");
        }
        let text = !chars.chars().any(|c| c.is_control() || c >= '\u{f700}');
        if text && !m.control_key() && !m.super_key() {
            self.insert_text(&chars);
        } else {
            self.do_command();
        }
    }

    /// The input method is told to finish (the input source or the window changes).
    fn stop_composing(&mut self) {
        let done = std::mem::take(&mut self.syllable).text();
        if !done.is_empty() {
            self.insert_text(&done);
        }
    }
}

impl Hands for Mac {
    fn drive(&mut self) -> &mut Drive {
        &mut self.d
    }

    fn tap(&mut self, keys: &str) {
        for chord in keys.split(' ') {
            // `+` itself is a key: shift+=.
            let names: Vec<&str> = chord.split('+').collect();
            for n in &names {
                self.down(n);
            }
            for n in names.iter().rev() {
                self.up(n);
            }
        }
    }

    /// Something else happened to the app: the mouse, news from the server, time.
    fn settle(&mut self) {
        self.answer();
        while let Some(ev) = self.later.pop_front() {
            self.tell(ev);
        }
        self.d.turn();
        self.answer();
        while let Some(ev) = self.later.pop_front() {
            self.tell(ev);
        }
    }
}
