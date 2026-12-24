//! Typing under X11 with an input method, for the window tests: what winit tells of a key when ibus with
//! its Hangul engine (hand_tests.rs) has it first.
//!
//! winit 0.30.13 reports no key that the input method takes, only what it shows and commits then
//! (`platform_impl/linux/x11`). The other keys come after it has committed what it had. A new input
//! context would get no key before the window has the focus anew, so here nothing may ask for one.

use winit::event::{Ime, WindowEvent};
use winit::keyboard::{KeyCode, ModifiersState, NativeKeyCode, PhysicalKey};

use super::hands::{Hands, jamo};
use super::{Drive, parts};
use crate::app::hand::tests::{Ibus, key};

pub(super) struct X11 {
    pub d: Drive,
    /// It writes Hangul, not Latin letters.
    pub hangul: bool,
    /// Shift is let go before the input method answers.
    pub quick: bool,
    /// It does not tell that it shows nothing any more when another window gets the keyboard.
    pub silent: bool,
    method: Ibus,
}

impl X11 {
    pub fn new(mut d: Drive) -> X11 {
        d.app.method_stays = true;
        d.app.settle_typing();
        X11 {
            d,
            hangul: false,
            quick: false,
            silent: false,
            method: Ibus::usual(),
        }
    }

    fn tell(&mut self, all: Vec<Ime>) {
        for ime in all {
            self.d.app.on_window_event(WindowEvent::Ime(ime));
            self.settle();
        }
    }

    fn chord(&mut self, chord: &str) {
        let (mods, name) = parts(chord);
        let shift = ModifiersState::SHIFT;
        let mut chars = name.chars();
        let one = chars.next().filter(|_| chars.next().is_none());
        let letter = one.and_then(|c| jamo(c).map(|both| (key(c), both)));
        let physical = match letter {
            Some((k, _)) => k,
            None if name == "backspace" => PhysicalKey::Code(KeyCode::Backspace),
            None => PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
        };
        for (bit, held) in [
            (ModifiersState::SUPER, KeyCode::SuperLeft),
            (ModifiersState::CONTROL, KeyCode::ControlLeft),
            (ModifiersState::ALT, KeyCode::AltLeft),
            (shift, KeyCode::ShiftLeft),
        ] {
            if mods.contains(bit) {
                self.d.app.went_down(PhysicalKey::Code(held));
            }
        }
        self.d.set_mods(mods);
        self.d.app.went_down(physical);
        // It takes nothing with ctrl, alt or super.
        let takes = match letter {
            _ if !(mods - shift).is_empty() => None,
            Some((_, (plain, shifted))) if self.hangul => {
                let c = if mods == shift { shifted } else { plain };
                Some(self.method.letter(c))
            }
            _ if name == "backspace" => self.method.back(),
            _ => None,
        };
        if let Some(all) = takes {
            if self.quick {
                self.d.set_mods(ModifiersState::empty());
            }
            self.tell(all);
            return self.d.set_mods(ModifiersState::empty());
        }
        let all = self.method.flush();
        self.tell(all);
        self.d.app.passed_on(physical);
        self.d.key(chord);
        self.settle();
    }

    /// Another window gets the keyboard. The input method commits what it has, but winit gives that to
    /// nobody then.
    pub fn leave(&mut self) {
        self.d.app.on_window_event(WindowEvent::Focused(false));
        self.method.flush();
        if !self.silent {
            self.tell(vec![Ime::Preedit(String::new(), None)]);
        }
    }

    pub fn come_back(&mut self) {
        self.d.app.on_window_event(WindowEvent::Focused(true));
        self.settle();
    }
}

impl Hands for X11 {
    fn drive(&mut self) -> &mut Drive {
        &mut self.d
    }

    fn tap(&mut self, keys: &str) {
        for chord in keys.split(' ') {
            self.chord(chord);
        }
    }

    fn settle(&mut self) {
        self.d.turn();
        let app = &self.d.app;
        assert!(app.gate.method, "the input method is switched off");
        assert_eq!(app.ime_resets, 0, "the input method starts anew");
    }
}
