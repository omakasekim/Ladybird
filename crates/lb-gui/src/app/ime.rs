//! Input methods: winit's `Ime` events to the preedit (drawn at the caret, never sent) and the
//! committed text (sent once), and what becomes of the key that ends a Hangul syllable.
//!
//! In winit 0.30 on macOS that key is a problem. Space, Enter, Escape, an arrow or ctrl+b after `한`
//! commits the syllable and should act itself. The input method calls `insertText:` for the syllable,
//! AppKit then `insertText:` or `doCommandBySelector:` for the key, and winit keeps the second one to
//! itself (Enter), or hands it over as more committed text (space). Two things take care of it:
//!
//! - [`Watch`] knows beforehand that a key ends the syllable. app/macos.rs asks it before the window sees
//!   the key, and finishes the syllable itself. The key then arrives like any other, at once and with
//!   its modifiers. This is for Korean input sources only: Japanese and Chinese input methods need the
//!   same keys to pick and confirm.
//! - Where it cannot know (an input method of somebody else), [`CommitKey`] notices "a release, right
//!   after a commit, of a key that was never pressed since" and has it replayed as a press, unless its
//!   text was committed.
//!
//! Apple's Korean method treats a space as text of its own where no syllable is being composed, and it comes
//! twice: as committed text two times, or as committed text and as a key. In which way depends on what the
//! input method and winit do between themselves, so nothing is concluded from the order: one press of the
//! space bar is one space ([`Watch::spent`]).
//!
//! Where keys are commands the input method is switched off (app/typing.rs). Under X11 that does not work:
//! see app/hand.rs.

use std::cell::RefCell;

use winit::event::Ime;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

use super::PaneKey;

/// Where the text that is being composed is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Composing {
    Pane(PaneKey),
    /// The search prompt of copy mode in that pane.
    Prompt(PaneKey),
    /// A text field of the window.
    Chrome,
}

/// What the window is told about the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    /// Keys go through the input method. Not where they are commands: there the letter on the key counts.
    pub method: bool,
    /// macOS: Option is Alt, not a way to other characters.
    pub meta: bool,
}

/// What a key is to a Hangul input method while a syllable is being composed.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// A part of the syllable, or not to be known: the input method decides.
    Method,
    /// It ends the syllable, and is a key of its own after that.
    Ends,
    /// It opens the list of Hanja for the syllable. Until that is done all keys are for the list.
    Hanja,
}

/// A key as AppKit reports it (a virtual key code, and the characters it gives with the modifiers held).
#[cfg(any(target_os = "macos", test))]
pub struct MacKey<'a> {
    pub code: u16,
    pub chars: &'a str,
    pub ctrl: bool,
    pub alt: bool,
    pub cmd: bool,
}

/// What `k` does to the syllable that the Korean input source `source` is composing.
#[cfg(any(target_os = "macos", test))]
pub fn fate(source: &str, k: &MacKey) -> Fate {
    const RETURN: u16 = 36;
    const TAB: u16 = 48;
    const SPACE: u16 = 49;
    const DELETE: u16 = 51;
    const ESCAPE: u16 = 53;
    const KEYPAD_ENTER: u16 = 76;
    let enter = matches!(k.code, RETURN | KEYPAD_ENTER);
    if k.ctrl || k.cmd {
        return Fate::Ends;
    }
    if k.alt {
        return if enter { Fate::Hanja } else { Fate::Ends };
    }
    // Takes the last letter of the syllable away.
    if k.code == DELETE {
        return Fate::Method;
    }
    let c = k.chars.chars().next();
    // Arrows, Page Up, F5: AppKit has characters of its own for them.
    let function = c.is_some_and(|c| ('\u{f700}'..='\u{f8ff}').contains(&c));
    if enter || function || matches!(k.code, TAB | SPACE | ESCAPE) {
        return Fate::Ends;
    }
    // Digits and marks are Hangul in other layouts than this one.
    let two_set = source == "com.apple.inputmethod.Korean.2SetKorean";
    if two_set && c.is_some_and(|c| c.is_ascii_digit() || c.is_ascii_punctuation() || c == '₩') {
        return Fate::Ends;
    }
    Fate::Method
}

/// What has to be known of a syllable before the window sees the next key.
#[derive(Debug, Default)]
pub struct Watch {
    /// The syllable as it is shown.
    syllable: String,
    /// The list of Hanja is open for it, and the keys are for the list.
    hanja: bool,
    /// It is being typed by our own hand: the key that ended it is still to come.
    pub ending: bool,
    /// The key that went down last, where the keys are looked at.
    down: Option<PhysicalKey>,
    /// When that was, as the system counts. The same press can be reported twice.
    #[cfg(any(target_os = "macos", test))]
    at: f64,
    /// It was the space bar, and its space has been typed.
    spaced: bool,
}

impl Watch {
    /// Whether this key went down before another one did. Then it did not end the syllable: quick hands
    /// press the space while the last letter is still down.
    pub fn is_older(&self, key: PhysicalKey) -> bool {
        self.down.is_some_and(|last| last != key)
    }

    /// Asked before `text` is typed: whether it is the space of a press that has given its space already.
    /// Where the keys are not looked at, never.
    pub fn spent(&mut self, text: &str) -> bool {
        let bar = self.down == Some(PhysicalKey::Code(KeyCode::Space));
        bar && text == " " && std::mem::replace(&mut self.spaced, true)
    }

    /// What is being composed. Empty: nothing.
    pub fn composing(&mut self, text: &str) {
        self.syllable.clear();
        self.syllable.push_str(text);
        self.hanja &= !text.is_empty();
    }
}

#[cfg(any(target_os = "macos", test))]
impl Watch {
    /// Any key goes down, or is repeated, before the window hears of it.
    pub fn went_down(&mut self, key: PhysicalKey, at: f64) {
        if self.down != Some(key) || self.at != at {
            self.spaced = false;
        }
        self.down = Some(key);
        self.at = at;
    }

    /// Nothing is being composed that a key could end.
    pub fn idle(&self) -> bool {
        self.syllable.is_empty() || self.hanja
    }

    /// The syllable that this key ends.
    pub fn key_down(&mut self, source: &str, k: &MacKey) -> Option<String> {
        if self.idle() {
            return None;
        }
        match fate(source, k) {
            Fate::Ends => return Some(self.syllable.clone()),
            Fate::Hanja => self.hanja = true,
            Fate::Method => {}
        }
        None
    }
}

/// The [`Watch`] of this thread's window. The keys are looked at from outside of the app.
pub fn watch<T>(f: impl FnOnce(&mut Watch) -> T) -> T {
    thread_local! {
        static WATCH: RefCell<Watch> = RefCell::default();
    }
    WATCH.with_borrow_mut(f)
}

/// Where IME output goes. The app implements this over its panes and the chrome input.
pub trait ImeSink {
    /// An overlay text field has the keyboard (palette, picker, settings, find).
    fn chrome_has_keyboard(&self) -> bool;
    fn set_ui_preedit(&mut self, text: String);
    /// Preedit of the focused pane.
    fn set_pane_preedit(&mut self, text: String);
    /// Drop every preedit (IME turned off).
    fn clear_all_preedit(&mut self);
    fn commit_to_ui(&mut self, text: &str);
    /// Bytes for the focused pane's PTY.
    fn commit_to_pane(&mut self, text: &str);
}

/// Route one winit IME event. `held`: the modifiers.
pub fn route(ime: Ime, held: ModifiersState, fix: &mut CommitKey, sink: &mut dyn ImeSink) {
    let ui = sink.chrome_has_keyboard();
    match ime {
        Ime::Preedit(text, _) => {
            fix.on_preedit(&text);
            // Exactly one place shows the composition.
            if ui {
                sink.set_pane_preedit(String::new());
                sink.set_ui_preedit(text);
            } else {
                sink.set_ui_preedit(String::new());
                sink.set_pane_preedit(text);
            }
        }
        Ime::Commit(text) if watch(|w| w.spent(&text)) => {}
        Ime::Commit(text) => {
            sink.set_ui_preedit(String::new());
            sink.set_pane_preedit(String::new());
            if text.is_empty() {
                return;
            }
            fix.on_commit(&text, held);
            if ui {
                sink.commit_to_ui(&text);
            } else {
                sink.commit_to_pane(&text);
            }
        }
        Ime::Disabled => {
            fix.reset();
            sink.clear_all_preedit();
        }
        Ime::Enabled => {}
    }
}

/// Recovers the key press winit drops after a Hangul commit (see the module docs).
#[derive(Debug, Default)]
pub struct CommitKey {
    armed: bool,
    /// The last character committed: when it is the key's own, the key has done its work.
    last: Option<char>,
    /// The modifiers of the swallowed press. They can be gone when the key is released.
    held: ModifiersState,
    /// Keys pressed since the last commit (a handful at most).
    pressed: Vec<PhysicalKey>,
}

impl CommitKey {
    pub fn on_commit(&mut self, text: &str, held: ModifiersState) {
        self.armed = true;
        self.last = text.chars().last();
        self.held = held;
        self.pressed.clear();
    }

    /// Composition continues (e.g. `Commit("한")` then `Preedit("ㄱ")`): the key went to the
    /// input method, there is nothing to recover.
    pub fn on_preedit(&mut self, text: &str) {
        if !text.is_empty() {
            self.armed = false;
        }
    }

    pub fn reset(&mut self) {
        self.armed = false;
        self.pressed.clear();
    }

    /// Feed every keyboard event. When this release should be replayed as a press: the modifiers of that
    /// press. `korean` is asked lazily, only when a replay is possible.
    pub fn on_key(
        &mut self,
        physical: PhysicalKey,
        logical: &Key,
        pressed: bool,
        korean: &dyn Fn() -> bool,
    ) -> Option<ModifiersState> {
        if !self.armed {
            return None;
        }
        if pressed {
            if !self.pressed.contains(&physical) && self.pressed.len() < 16 {
                self.pressed.push(physical);
            }
            return None;
        }
        if is_modifier(logical) || self.pressed.contains(&physical) {
            return None;
        }
        self.armed = false;
        self.pressed.clear();
        let own = match logical {
            Key::Named(NamedKey::Enter) => matches!(self.last, Some('\r' | '\n')),
            Key::Named(NamedKey::Tab) => self.last == Some('\t'),
            k => replay_text(k).is_some_and(|t| t.chars().last() == self.last),
        };
        (!own && korean()).then_some(self.held)
    }
}

pub fn is_modifier(k: &Key) -> bool {
    matches!(
        k,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Super
                | NamedKey::Meta
                | NamedKey::Hyper
                | NamedKey::CapsLock
                | NamedKey::Fn
                | NamedKey::FnLock
        )
    )
}

/// The text a replayed key produces (its release carries none).
pub fn replay_text(logical: &Key) -> Option<String> {
    match logical {
        Key::Character(s) if !s.chars().any(char::is_control) => Some(s.to_string()),
        Key::Named(NamedKey::Space) => Some(" ".into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! Headless IME harness. The scripts below are the exact `WindowEvent` sequences winit
    //! 0.30 emits on macOS for the 2-Set Korean input method (derived from winit's
    //! `setMarkedText:` / `insertText:` / `doCommandBySelector:` / `keyDown:` / `keyUp:`
    //! handlers in `platform_impl/macos/view.rs`). They run through [`route`] and
    //! [`CommitKey`] and the real key encoder (`lb_term::input::encode_key`), and the test
    //! asserts the exact bytes written to the PTY.

    use super::*;
    use lb_term::input::{Key as TKey, KeyAction, KeyEvent as TKeyEvent, Mods, encode_key};
    use winit::keyboard::KeyCode;

    #[derive(Clone)]
    enum Ev {
        Pre(&'static str),
        Commit(&'static str),
        /// KeyboardInput: physical key, logical key, pressed.
        Key(KeyCode, Key, bool),
        Disabled,
    }

    #[derive(Default)]
    struct Harness {
        ui: bool,
        ui_preedit: String,
        pane_preedit: String,
        ui_text: String,
        pty: Vec<u8>,
        /// Every pane preedit value shown, in order.
        shown: Vec<String>,
        korean: bool,
        fix: CommitKey,
    }

    impl ImeSink for Harness {
        fn chrome_has_keyboard(&self) -> bool {
            self.ui
        }
        fn set_ui_preedit(&mut self, text: String) {
            self.ui_preedit = text;
        }
        fn set_pane_preedit(&mut self, text: String) {
            if text != self.pane_preedit && !text.is_empty() {
                self.shown.push(text.clone());
            }
            self.pane_preedit = text;
        }
        fn clear_all_preedit(&mut self) {
            self.ui_preedit.clear();
            self.pane_preedit.clear();
        }
        fn commit_to_ui(&mut self, text: &str) {
            self.ui_text.push_str(text);
        }
        fn commit_to_pane(&mut self, text: &str) {
            self.pty.extend_from_slice(text.as_bytes());
        }
    }

    fn tkey(k: &Key) -> Option<TKey> {
        Some(match k {
            Key::Named(NamedKey::Enter) => TKey::Enter,
            Key::Named(NamedKey::Backspace) => TKey::Backspace,
            Key::Named(NamedKey::Escape) => TKey::Escape,
            Key::Named(NamedKey::Space) => TKey::Space,
            Key::Named(NamedKey::Tab) => TKey::Tab,
            Key::Named(NamedKey::ArrowLeft) => TKey::Left,
            Key::Character(s) => TKey::Char(s.chars().next()?),
            _ => return None,
        })
    }

    impl Harness {
        /// What App::key_input does with a key that reaches the pane: preedit swallows it,
        /// otherwise the key encoder writes it.
        fn key(&mut self, code: KeyCode, logical: Key, pressed: bool) {
            let korean = self.korean;
            let replay = self
                .fix
                .on_key(PhysicalKey::Code(code), &logical, pressed, &|| korean);
            if !pressed && replay.is_none() {
                return;
            }
            if self.ui {
                if let Some(t) = replay_text(&logical) {
                    self.ui_text.push_str(&t);
                }
                return;
            }
            if !self.pane_preedit.is_empty() {
                return;
            }
            let Some(key) = tkey(&logical) else { return };
            let text = replay_text(&logical);
            let ev = TKeyEvent {
                key,
                mods: Mods::default(),
                action: KeyAction::Press,
                text: text.as_deref(),
                shifted: None,
                base_layout: None,
            };
            let mut out = Vec::new();
            if encode_key(&ev, &lb_term::Terminal::new(80, 24, 100).modes(), &mut out) {
                self.pty.extend_from_slice(&out);
            }
        }

        fn run(&mut self, script: &[Ev]) {
            for e in script.iter().cloned() {
                let ime = match e {
                    Ev::Pre(t) => Ime::Preedit(t.into(), Some((t.len(), t.len()))),
                    Ev::Commit(t) => Ime::Commit(t.into()),
                    Ev::Disabled => Ime::Disabled,
                    Ev::Key(c, l, p) => {
                        self.key(c, l, p);
                        continue;
                    }
                };
                let mut fix = std::mem::take(&mut self.fix);
                route(ime, ModifiersState::empty(), &mut fix, self);
                self.fix = fix;
            }
        }
    }

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }
    fn named(n: NamedKey) -> Key {
        Key::Named(n)
    }

    /// One jamo key typed while composing: winit sends only IME events for the key down and
    /// nothing for the key up (state stays `Preedit`).
    fn jamo(pre: &'static str) -> Ev {
        Ev::Pre(pre)
    }

    /// 한글: ㅎ ㅏ ㄴ | ㄱ ㅡ ㄹ, then space.
    fn hangul_then(end: Vec<Ev>) -> Vec<Ev> {
        let mut v = vec![
            Ev::Pre(""),
            jamo("ㅎ"),
            jamo("하"),
            jamo("한"),
            // ㄱ: 한 is final, commit it and start 'ㄱ'.
            Ev::Pre(""),
            Ev::Commit("한"),
            jamo("ㄱ"),
            jamo("그"),
            jamo("글"),
        ];
        v.extend(end);
        v
    }

    fn harness() -> Harness {
        Harness {
            korean: true,
            ..Default::default()
        }
    }

    #[test]
    fn hangul_word_then_space() {
        let mut h = harness();
        // Space: insertText("글") commits, the second insertText(" ") is dropped by winit;
        // only the key up arrives.
        h.run(&hangul_then(vec![
            Ev::Pre(""),
            Ev::Commit("글"),
            Ev::Key(KeyCode::Space, named(NamedKey::Space), false),
        ]));
        assert_eq!(String::from_utf8(h.pty.clone()).unwrap(), "한글 ");
        assert_eq!(h.shown, ["ㅎ", "하", "한", "ㄱ", "그", "글"]);
        assert!(h.pane_preedit.is_empty());
    }

    #[test]
    fn hangul_then_enter_sends_text_once_then_cr() {
        let mut h = harness();
        h.run(&hangul_then(vec![
            Ev::Pre(""),
            Ev::Commit("글"),
            // doCommandBySelector(insertNewline:) returns early: no press, only the release.
            Ev::Key(KeyCode::Enter, named(NamedKey::Enter), false),
        ]));
        assert_eq!(h.pty, "한글\r".as_bytes());
    }

    #[test]
    fn annyeonghaseyo_with_backspace_mid_composition() {
        let mut h = harness();
        h.run(&[
            jamo("ㅇ"),
            jamo("아"),
            jamo("안"),
            Ev::Pre(""),
            Ev::Commit("안"),
            jamo("ㄴ"),
            jamo("녀"),
            jamo("녕"),
            // Backspace inside the syllable: the IME edits the preedit jamo by jamo and no
            // key event reaches us (state stays Preedit).
            jamo("녀"),
            jamo("ㄴ"),
            jamo("녀"),
            jamo("녕"),
            Ev::Pre(""),
            Ev::Commit("녕"),
            jamo("ㅎ"),
            jamo("하"),
            Ev::Pre(""),
            Ev::Commit("하"),
            jamo("ㅅ"),
            jamo("세"),
            Ev::Pre(""),
            Ev::Commit("세"),
            jamo("ㅇ"),
            jamo("요"),
            Ev::Pre(""),
            Ev::Commit("요"),
            Ev::Key(KeyCode::Enter, named(NamedKey::Enter), false),
            // Backspace after the commit is a normal key again: it deletes in the shell.
            Ev::Key(KeyCode::Backspace, named(NamedKey::Backspace), true),
            Ev::Key(KeyCode::Backspace, named(NamedKey::Backspace), false),
        ]);
        assert_eq!(String::from_utf8(h.pty).unwrap(), "안녕하세요\r\x7f");
        assert!(h.pane_preedit.is_empty());
    }

    #[test]
    fn real_annyeonghaseyo() {
        let mut h = harness();
        h.run(&[
            jamo("ㅇ"),
            jamo("아"),
            jamo("안"),
            Ev::Pre(""),
            Ev::Commit("안"),
            jamo("ㄴ"),
            jamo("녀"),
            jamo("녕"),
            Ev::Pre(""),
            Ev::Commit("녕"),
            jamo("ㅎ"),
            jamo("하"),
            Ev::Pre(""),
            Ev::Commit("하"),
            jamo("ㅅ"),
            jamo("세"),
            Ev::Pre(""),
            Ev::Commit("세"),
            jamo("ㅇ"),
            jamo("요"),
            Ev::Pre(""),
            Ev::Commit("요"),
            Ev::Key(KeyCode::Space, named(NamedKey::Space), false),
        ]);
        assert_eq!(String::from_utf8(h.pty).unwrap(), "안녕하세요 ");
    }

    #[test]
    fn backspace_that_empties_the_preedit_sends_nothing() {
        let mut h = harness();
        // ㅎ, backspace (IME unmarks: Preedit("") and no key event), then a real backspace
        // in ground state (a normal press + release).
        h.run(&[
            jamo("ㅎ"),
            Ev::Pre(""),
            Ev::Key(KeyCode::Backspace, named(NamedKey::Backspace), true),
            Ev::Key(KeyCode::Backspace, named(NamedKey::Backspace), false),
        ]);
        assert_eq!(h.pty, b"\x7f");
    }

    #[test]
    fn delivered_press_is_not_doubled() {
        let mut h = harness();
        // If winit (or another input method) does deliver the press, the release is not replayed.
        h.run(&hangul_then(vec![
            Ev::Pre(""),
            Ev::Commit("글"),
            Ev::Key(KeyCode::Enter, named(NamedKey::Enter), true),
            Ev::Key(KeyCode::Enter, named(NamedKey::Enter), false),
        ]));
        assert_eq!(h.pty, "한글\r".as_bytes());
    }

    /// The input method can insert the key's own text as well. winit hands that over as committed text,
    /// because the syllable still counts as marked until the key is done.
    #[test]
    fn a_committed_space_is_not_doubled() {
        for (code, key, text) in [
            (KeyCode::Space, named(NamedKey::Space), " "),
            (KeyCode::Period, ch("."), "."),
        ] {
            let mut h = harness();
            h.run(&hangul_then(vec![
                Ev::Pre(""),
                Ev::Commit("글"),
                Ev::Pre(""),
                Ev::Commit(text),
                Ev::Key(code, key.clone(), false),
                // The next one is a key like any other.
                Ev::Key(code, key.clone(), true),
                Ev::Key(code, key, false),
            ]));
            let sent = String::from_utf8(h.pty).unwrap();
            assert_eq!(sent, format!("한글{text}{text}"));
        }
        // Both at once.
        let mut h = harness();
        h.run(&[
            jamo("한"),
            Ev::Pre(""),
            Ev::Commit("한 "),
            Ev::Key(KeyCode::Space, named(NamedKey::Space), false),
        ]);
        assert_eq!(String::from_utf8(h.pty).unwrap(), "한 ");
    }

    /// The calls of Apple's 2-set Korean for a space where nothing is composed.
    #[test]
    fn a_marked_space_that_is_inserted_twice_counts_once() {
        let mut h = harness();
        let bar = PhysicalKey::Code(KeyCode::Space);
        let space = [
            Ev::Pre(" "),
            Ev::Pre(""),
            Ev::Commit(" "),
            Ev::Pre(""),
            Ev::Commit(" "),
            Ev::Key(KeyCode::Space, named(NamedKey::Space), false),
        ];
        watch(|w| w.went_down(bar, 1.0));
        h.run(&space);
        assert_eq!(h.pty, b" ");
        // The same press, reported again.
        watch(|w| w.went_down(bar, 1.0));
        h.run(&space);
        assert_eq!(h.pty, b" ");
        watch(|w| w.went_down(bar, 2.0));
        h.run(&space);
        assert_eq!(h.pty, b"  ");
        // Where the keys are not looked at, every one counts.
        watch(|w| *w = Watch::default());
        h.run(&[jamo("한"), Ev::Pre(""), Ev::Commit("한")]);
        h.run(&[Ev::Commit(" "), Ev::Commit(" ")]);
        assert_eq!(String::from_utf8(h.pty).unwrap(), "  한  ");
    }

    #[test]
    fn a_replayed_key_has_the_modifiers_of_its_press() {
        let mut fix = CommitKey::default();
        let one = PhysicalKey::Code(KeyCode::Digit1);
        fix.on_commit("한", ModifiersState::SHIFT);
        // Shift is up already when the key comes up.
        let held = fix.on_key(one, &ch("1"), false, &|| true);
        assert_eq!(held, Some(ModifiersState::SHIFT));
    }

    #[test]
    fn modifier_release_after_commit_is_ignored() {
        let mut h = harness();
        // ㅆ needs shift; shift is released after the commit that the next key caused.
        h.run(&[
            jamo("ㅆ"),
            Ev::Pre(""),
            Ev::Commit("ㅆ"),
            Ev::Key(KeyCode::ShiftLeft, named(NamedKey::Shift), false),
            Ev::Key(KeyCode::Space, named(NamedKey::Space), false),
        ]);
        assert_eq!(String::from_utf8(h.pty).unwrap(), "ㅆ ");
    }

    #[test]
    fn escape_after_composition_reaches_vim() {
        let mut h = harness();
        h.run(&hangul_then(vec![
            Ev::Pre(""),
            Ev::Commit("글"),
            Ev::Key(KeyCode::Escape, named(NamedKey::Escape), false),
        ]));
        assert_eq!(h.pty, "한글\x1b".as_bytes());
    }

    #[test]
    fn japanese_confirm_enter_is_not_replayed() {
        let mut h = Harness::default(); // korean = false
        h.run(&[
            Ev::Pre("にほん"),
            Ev::Pre("日本"),
            Ev::Pre(""),
            Ev::Commit("日本"),
            Ev::Key(KeyCode::Enter, named(NamedKey::Enter), false),
        ]);
        assert_eq!(h.pty, "日本".as_bytes());
    }

    #[test]
    fn ascii_typing_untouched() {
        let mut h = harness();
        for c in ["l", "s"] {
            let code = if c == "l" {
                KeyCode::KeyL
            } else {
                KeyCode::KeyS
            };
            h.run(&[Ev::Key(code, ch(c), true), Ev::Key(code, ch(c), false)]);
        }
        assert_eq!(h.pty, b"ls");
    }

    #[test]
    fn overlay_gets_preedit_and_commit_not_the_pane() {
        let mut h = harness();
        h.ui = true;
        h.run(&hangul_then(vec![
            Ev::Pre(""),
            Ev::Commit("글"),
            Ev::Key(KeyCode::Space, named(NamedKey::Space), false),
        ]));
        assert!(h.pty.is_empty());
        assert_eq!(h.ui_text, "한글 ");
        assert!(
            h.shown.is_empty(),
            "pane must not show the overlay's preedit"
        );
    }

    #[test]
    fn disabled_clears_preedit_and_disarms() {
        let mut h = harness();
        h.run(&[
            jamo("한"),
            Ev::Disabled,
            Ev::Key(KeyCode::Enter, named(NamedKey::Enter), false),
        ]);
        assert!(h.pane_preedit.is_empty());
        assert!(h.pty.is_empty());
    }

    const TWO_SET: &str = "com.apple.inputmethod.Korean.2SetKorean";

    fn mac(code: u16, chars: &str) -> MacKey<'_> {
        MacKey {
            code,
            chars,
            ctrl: false,
            alt: false,
            cmd: false,
        }
    }

    #[test]
    fn what_ends_a_syllable() {
        use Fate::*;
        for (code, chars, want) in [
            (36, "\r", Ends),
            (76, "\u{3}", Ends),
            (48, "\t", Ends),
            (49, " ", Ends),
            (53, "\u{1b}", Ends),
            (123, "\u{f702}", Ends),
            (117, "\u{f728}", Ends),
            (51, "\u{7f}", Method),
            (15, "ㄱ", Method),
            // A letter where the layout is said to have Hangul: the input method knows better.
            (15, "r", Method),
            (18, "1", Ends),
            (47, ".", Ends),
            (50, "₩", Ends),
            (23, "", Method),
        ] {
            assert_eq!(fate(TWO_SET, &mac(code, chars)), want, "{chars:?}");
        }
        // Other layouts have letters on the digits, and other input methods layouts of their own.
        for source in [
            "com.apple.inputmethod.Korean.3SetKorean",
            "org.youknowone.inputmethod.Gureum.han2",
        ] {
            assert_eq!(fate(source, &mac(18, "1")), Method, "{source}");
            assert_eq!(fate(source, &mac(18, "ᇂ")), Method, "{source}");
            assert_eq!(fate(source, &mac(36, "\r")), Ends, "{source}");
        }
        let with = |set: fn(&mut MacKey), code, chars| {
            let mut k = mac(code, chars);
            set(&mut k);
            fate(TWO_SET, &k)
        };
        assert_eq!(with(|k| k.ctrl = true, 11, "\u{2}"), Ends);
        assert_eq!(with(|k| k.cmd = true, 2, "d"), Ends);
        assert_eq!(with(|k| k.alt = true, 11, "b"), Ends);
        assert_eq!(with(|k| k.alt = true, 36, "\r"), Hanja);
    }

    #[test]
    fn the_list_of_hanja_keeps_its_keys() {
        let mut w = Watch::default();
        let (enter, down) = (mac(36, "\r"), mac(125, "\u{f701}"));
        assert_eq!(w.key_down(TWO_SET, &enter), None, "nothing is composed");
        w.composing("한");
        assert_eq!(w.key_down(TWO_SET, &enter).as_deref(), Some("한"));
        let hanja = MacKey { alt: true, ..enter };
        assert_eq!(w.key_down(TWO_SET, &hanja), None);
        for k in [&down, &mac(36, "\r")] {
            assert_eq!(w.key_down(TWO_SET, k), None);
            w.composing("漢");
        }
        // Chosen: the next syllable is one like any other.
        w.composing("");
        w.composing("글");
        assert_eq!(w.key_down(TWO_SET, &down).as_deref(), Some("글"));
    }

    #[test]
    fn a_key_is_older_once_another_went_down() {
        let (f, space) = (
            PhysicalKey::Code(KeyCode::KeyF),
            PhysicalKey::Code(KeyCode::Space),
        );
        let mut w = Watch::default();
        assert!(!w.is_older(f), "nobody looks at the keys");
        w.went_down(f, 1.0);
        assert!(!w.is_older(f));
        w.went_down(space, 2.0);
        assert!(w.is_older(f));
        assert!(!w.is_older(space));
    }

    #[test]
    fn preedit_is_drawn_at_the_cursor() {
        use crate::render::glyphs::GlyphCache;
        use crate::render::text::Fonts;
        use crate::term::PaneView;
        let fonts = Fonts::new("Menlo", 26.0, None);
        let cell = fonts.cell;
        let mut glyphs = GlyphCache::new(fonts, 512, 2048, 256, 1024);
        let theme = crate::theme::builtin().into_iter().next().unwrap();
        let pal = lb_term::palette::Palette::from_theme(&theme);
        let mut v = PaneView::new("local", "p1", 20, 4, pal);
        v.rect = crate::ui::Rect {
            x: 0.0,
            y: 0.0,
            w: 20.0 * cell.w,
            h: 4.0 * cell.h,
        };
        // Prompt "$ " leaves the cursor at column 2, row 0.
        v.term.lock().feed(b"$ ");
        v.preedit = "한".into();
        let c = [1.0, 1.0, 1.0, 1.0];
        let st = crate::term::ViewStyle {
            selection: c,
            search_match: c,
            search_current: c,
            cursor: c,
            cursor_text: c,
            link: c,
            failed: c,
            pad_x: 20.0,
            pad_y: 16.0,
        };
        v.build(&mut glyphs, &st, true, true, &[]);
        let cx = st.pad_x + 2.0 * cell.w;
        // The underline under the preedit: a fill at the cursor, two cells wide (Hangul is wide).
        let underline = v.batch.insts.iter().find(|i| {
            (i.rect[0] - cx).abs() < 0.5
                && (i.rect[1] - (st.pad_y + cell.h - cell.underline_thick)).abs() < 0.5
                && (i.rect[2] - 2.0 * cell.w).abs() < 0.5
        });
        assert!(underline.is_some(), "no preedit underline at the cursor");
        // And nothing was sent: preedit is display only.
        assert_eq!(v.term.lock().cursor().col, 2);
    }
}
