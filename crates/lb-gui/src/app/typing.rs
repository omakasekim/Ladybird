//! What the keyboard is for at this moment: text for a pane or a field, through the input method, or
//! commands, where the letter on the key counts whatever script is selected.
//!
//! [`App::settle_typing`] runs after everything that can change it (a key, a click, news from the
//! server, a sequence that nobody went on with) and tells the window. A syllable that is being composed
//! is never taken along: it is typed where it is shown, and the next one begins at the new place.
//!
//! Under X11 the input method stays on ([`App::method_stays`]), and app/hand.rs tells what it took.

use std::time::Instant;

use lb_term::input::KeyAction;
use winit::event::Ime;
use winit::keyboard::{
    self, KeyCode, KeyLocation, ModifiersState, NamedKey, NativeKeyCode, PhysicalKey,
};

use super::App;
use super::hand::{self, Letter};
use super::ime::{self, Composing, Gate};
use crate::input::{hangul, layout};
use crate::term::keys::Raw;
use crate::ui::{Key, Mods};

/// What the next key is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typing {
    /// Text for the program in the focused pane.
    Pane,
    /// Text for the search prompt of copy mode.
    Prompt,
    /// Text for a field of the window.
    Chrome,
    /// The next key of a sequence, copy mode, a label, a key mode, the letters of the review.
    Commands,
}

impl App {
    fn typing(&self) -> Typing {
        if self.hints.is_some() || self.keys.pending() {
            return Typing::Commands;
        }
        if self.chrome.wants_keyboard(&self.state) {
            return if self.chrome.takes_letters(&self.state) {
                Typing::Commands
            } else {
                Typing::Chrome
            };
        }
        match self.copy_here() {
            Some(c) if c.cm.prompt.is_some() => Typing::Prompt,
            Some(_) => Typing::Commands,
            None if self.state.mode.is_some() => Typing::Commands,
            None => Typing::Pane,
        }
    }

    /// Text goes where the syllable is shown.
    fn still_at(&self, at: &Composing) -> bool {
        match (at, self.typing()) {
            (Composing::Pane(k), Typing::Pane) | (Composing::Prompt(k), Typing::Prompt) => {
                self.focused_key().as_ref() == Some(k)
            }
            (Composing::Chrome, Typing::Chrome) => true,
            _ => false,
        }
    }

    /// Brings the input method in line with what the keyboard is for.
    pub(crate) fn settle_typing(&mut self) {
        self.keys.expire(Instant::now());
        if self.composing.as_ref().is_some_and(|at| !self.still_at(at)) {
            self.end_composition();
        }
        let typing = self.typing();
        let meta = cfg!(target_os = "macos")
            && typing == Typing::Pane
            && self.setting_on("option_as_alt", true);
        // Option is Alt: alt+n is no accent that waits for its letter. While something is being composed
        // the input method keeps its own keys (option+return for Hanja).
        let alone = meta && self.mods.alt_key() && self.composing.is_none();
        let gate = Gate {
            method: self.method_stays || typing != Typing::Commands && !alone,
            meta,
        };
        if gate != self.gate {
            self.gate = gate;
            self.tell_window();
        }
    }

    /// Hands the state of the gate to the window.
    pub(crate) fn tell_window(&self) {
        let Some(w) = &self.window else { return };
        w.set_ime_allowed(self.gate.method);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{OptionAsAlt, WindowExtMacOS};
            w.set_option_as_alt(if self.gate.meta {
                OptionAsAlt::Both
            } else {
                OptionAsAlt::None
            });
        }
    }

    /// Is a Korean input method selected? (Only macOS needs to know: see app/ime.rs.)
    pub(crate) fn korean(&self) -> bool {
        #[cfg(test)]
        if let Some(korean) = self.test_korean {
            return korean;
        }
        #[cfg(target_os = "macos")]
        {
            objc2::MainThreadMarker::new().is_some_and(super::macos::korean_input_source)
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// An event of the input method.
    pub(crate) fn ime(&mut self, ime: Ime) {
        if !self.method_stays {
            return self.composes(ime);
        }
        let mut hand = std::mem::take(&mut self.hand);
        let all = hand.event(ime, self);
        self.hand = hand;
        for ime in all {
            self.composes(ime);
        }
    }

    fn composes(&mut self, ime: Ime) {
        match &ime {
            // Told to stop, some input methods commit what we have typed already.
            Ime::Commit(text) if self.ended.take().is_some_and(|t| t == *text) => return,
            Ime::Preedit(text, _) if !text.is_empty() => self.ended = None,
            _ => {}
        }
        let mut fix = std::mem::take(&mut self.ime_fix);
        ime::route(ime, self.mods, &mut fix, &mut ImeTarget(self));
        ime::watch(|w| {
            w.composing(self.composed());
            // The key that ended it is still to come.
            if w.ending {
                fix.reset();
            }
        });
        self.ime_fix = fix;
        self.redraw();
    }

    /// Under X11: a key went down, and the input method has it next. Modifiers are nothing to it, and with one
    /// of them (but for shift) backspace does not take a letter back.
    pub(crate) fn went_down(&mut self, key: PhysicalKey) {
        let m = self.mods;
        let chord = m.control_key() || m.alt_key() || m.super_key();
        let backspace = key == PhysicalKey::Code(KeyCode::Backspace);
        if self.method_stays && !(chord && backspace) && !layout::is_modifier(key) {
            self.hand.down(key);
        }
    }

    /// Under X11: a key that the input method let pass. It has committed what it had before.
    pub(crate) fn passed_on(&mut self, key: PhysicalKey) {
        self.end_composition();
        self.hand.passed(key);
    }

    /// Presses a key that the window has not reported.
    fn press(&mut self, key: &keyboard::Key, physical: PhysicalKey, mods: ModifiersState) {
        self.key_event(Raw {
            action: KeyAction::Press,
            logical: key,
            physical,
            location: KeyLocation::Standard,
            base: key,
            text: None,
            all: None,
            mods,
        });
    }

    /// The text that is being composed.
    fn composed(&self) -> &str {
        match &self.composing {
            Some(Composing::Pane(k)) => self.panes.get(k).map_or("", |v| &v.preedit),
            Some(Composing::Prompt(_)) => {
                let prompt = self.copy.as_ref().and_then(|c| c.cm.prompt.as_ref());
                prompt.map_or("", |p| &p.preedit)
            }
            Some(Composing::Chrome) => &self.ui_in.preedit,
            None => "",
        }
    }

    /// Finishes the syllable that is being composed: what is shown is typed, at the place where it is
    /// shown, and the input method forgets it.
    pub(crate) fn end_composition(&mut self) {
        if self.composing.is_none() {
            return;
        }
        let mut text = self.composed().to_owned();
        if ime::watch(|w| w.spent(&text)) {
            text.clear();
        }
        ImeTarget(self).clear();
        match self.composing.take() {
            Some(Composing::Pane(k)) => self.send_text_to(&k, &text),
            Some(Composing::Prompt(_)) => {
                if let Some(c) = &mut self.copy {
                    c.cm.prompt_text(&text);
                }
            }
            // With the field, what was typed into it is gone.
            Some(Composing::Chrome) if self.chrome.wants_keyboard(&self.state) => {
                self.ui_text(&text);
            }
            _ => {}
        }
        // Under X11 the hand knows it.
        self.ended = (!self.method_stays).then_some(text);
        self.forget_composition();
        self.redraw();
    }

    /// The input method starts anew, or if it cannot, what it has in hand counts as used.
    pub(crate) fn forget_composition(&mut self) {
        self.ime_fix.reset();
        ime::watch(|w| w.composing(""));
        if self.method_stays {
            self.hand.use_all();
            return;
        }
        #[cfg(test)]
        {
            self.ime_resets += 1;
        }
        let Some(w) = &self.window else { return };
        #[cfg(target_os = "macos")]
        super::macos::unmark_text(w);
        #[cfg(not(target_os = "macos"))]
        {
            w.set_ime_allowed(false);
            w.set_ime_allowed(self.gate.method);
        }
    }
}

impl hand::Keys for App {
    fn commands(&self) -> bool {
        self.typing() == Typing::Commands
    }

    /// The input method takes no key with ctrl, alt or cmd.
    fn command(&mut self, letter: Letter) {
        let c = letter.c;
        let usual = letter.key.is_none_or(|k| layout::writes(k, c));
        // ㄲ is shift and ㄱ, even when shift was let go meanwhile. `?` is what shift has made already.
        let shift = usual && hangul::is_doubled(c) || self.mods.shift_key() && c.is_alphabetic();
        let mut mods = ModifiersState::empty();
        mods.set(ModifiersState::SHIFT, shift);
        let nowhere = PhysicalKey::Unidentified(NativeKeyCode::Unidentified);
        let key = keyboard::Key::Character(c.to_string().into());
        self.press(&key, letter.key.unwrap_or(nowhere), mods);
    }

    fn backspace(&mut self) {
        let key = keyboard::Key::Named(NamedKey::Backspace);
        self.press(&key, PhysicalKey::Code(KeyCode::Backspace), self.mods);
    }
}

/// Keys and text for the window's own fields and lists. They do the keys of a frame first and its text
/// after them, all with the same modifiers.
#[derive(Debug, Default)]
pub(crate) struct Burst {
    mods: Mods,
    keys: Vec<Key>,
    text: String,
}

impl Burst {
    /// Whether one more key (or text) keeps its place after what is there.
    fn takes(mods: Mods, keys: &[Key], text: &str, key: bool, held: Mods) -> bool {
        (keys.is_empty() || mods == held) && !(key && !text.is_empty())
    }
}

impl App {
    pub(crate) fn ui_mods(&self) -> Mods {
        Mods {
            shift: self.mods.shift_key(),
            ctrl: self.mods.control_key(),
            alt: self.mods.alt_key(),
            cmd: self.mods.super_key(),
        }
    }

    /// Adds to what the next frame does, or to what waits for the one after it: "한" and Enter come at
    /// once when Enter ends the syllable, and the name has to be complete when it is taken.
    fn ui_add(&mut self, key: Option<Key>, text: &str) {
        let held = self.ui_mods();
        let key_comes = key.is_some();
        let takes = match self.ui_later.back() {
            Some(b) => Burst::takes(b.mods, &b.keys, &b.text, key_comes, held),
            None => {
                let i = &self.ui_in;
                Burst::takes(i.mods, &i.keys, &i.text, key_comes, held)
            }
        };
        if !takes {
            self.ui_later.push_back(Burst::default());
        }
        let (mods, keys, to) = match self.ui_later.back_mut() {
            Some(b) => (&mut b.mods, &mut b.keys, &mut b.text),
            None => {
                let i = &mut self.ui_in;
                (&mut i.mods, &mut i.keys, &mut i.text)
            }
        };
        if keys.is_empty() {
            *mods = held;
        }
        keys.extend(key);
        to.push_str(text);
    }

    /// A key for the window itself.
    pub(crate) fn ui_key(&mut self, key: Key) {
        self.ui_add(Some(key), "");
    }

    /// Text for the window itself.
    pub(crate) fn ui_text(&mut self, text: &str) {
        self.ui_add(None, text);
    }

    /// A frame has done its keys and text. True: there are more.
    pub(crate) fn ui_next(&mut self) -> bool {
        let next = self.ui_later.pop_front();
        let more = next.is_some();
        let b = next.unwrap_or_default();
        self.ui_in.mods = b.mods;
        self.ui_in.keys = b.keys;
        self.ui_in.text = b.text;
        more
    }
}

/// The app as the destination of IME output (see app/ime.rs).
struct ImeTarget<'a>(&'a mut App);

impl ImeTarget<'_> {
    /// Nothing is shown in a pane any more, whichever it was.
    fn clear_panes(&mut self) {
        for v in self.0.panes.values_mut() {
            v.preedit.clear();
        }
        if let Some(p) = self.0.copy.as_mut().and_then(|c| c.cm.prompt.as_mut()) {
            p.preedit.clear();
        }
    }

    fn clear(&mut self) {
        self.clear_panes();
        self.0.ui_in.preedit.clear();
    }
}

impl ime::ImeSink for ImeTarget<'_> {
    fn chrome_has_keyboard(&self) -> bool {
        self.0.chrome.wants_keyboard(&self.0.state)
    }
    fn set_ui_preedit(&mut self, text: String) {
        self.0.composing = (!text.is_empty()).then_some(Composing::Chrome);
        self.0.ui_in.preedit = text;
    }
    fn set_pane_preedit(&mut self, text: String) {
        self.clear_panes();
        let app = &mut *self.0;
        app.composing = None;
        if text.is_empty() {
            return;
        }
        if app.copy_here().is_some() {
            if let Some(c) = &mut app.copy
                && let Some(p) = &mut c.cm.prompt
            {
                p.preedit = text;
                app.composing = Some(Composing::Prompt(c.key.clone()));
            }
        } else if let Some(k) = app.focused_key()
            && let Some(v) = app.panes.get_mut(&k)
        {
            v.preedit = text;
            app.composing = Some(Composing::Pane(k));
        }
    }
    fn clear_all_preedit(&mut self) {
        self.clear();
        self.0.composing = None;
    }
    fn commit_to_ui(&mut self, text: &str) {
        self.0.ui_text(text);
    }
    fn commit_to_pane(&mut self, text: &str) {
        // Copy mode / quick select: never type into the shell.
        if !self.0.mode_text(text) {
            self.0.send_text(text);
        }
    }
}
