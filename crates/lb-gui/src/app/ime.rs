//! IME routing: winit `Ime` events to the preedit (drawn at the caret, never sent) and the
//! committed text (sent once), plus the recovery of the key that ends a Hangul composition.
//!
//! winit 0.30 on macOS drops that key: when a key both commits the marked text and should act
//! itself (space, Enter, Escape, punctuation, arrows after `한`), the Korean input method calls
//! `insertText:` for the syllable and then `insertText:`/`doCommandBySelector:` for the key, and
//! winit swallows the second half (its state is `Committed`), so no `KeyboardInput` press
//! arrives. Only the key's release does. [`CommitKey`] notices "a release, right after a
//! commit, of a key that was never pressed since" and asks the caller to replay it as a press.
//! It only does so while a Korean input source is selected: for Japanese and Chinese input
//! methods the confirming key is consumed on purpose.

use winit::event::Ime;
use winit::keyboard::{Key, NamedKey, PhysicalKey};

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

/// Route one winit IME event.
pub fn route(ime: Ime, fix: &mut CommitKey, sink: &mut dyn ImeSink) {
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
        Ime::Commit(text) => {
            sink.set_ui_preedit(String::new());
            sink.set_pane_preedit(String::new());
            if text.is_empty() {
                return;
            }
            fix.on_commit();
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
    /// Keys pressed since the last commit (a handful at most).
    pressed: Vec<PhysicalKey>,
}

impl CommitKey {
    pub fn on_commit(&mut self) {
        self.armed = true;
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

    /// Feed every keyboard event. Returns true when this release should be replayed as a
    /// press. `korean` is asked lazily, only when a replay is possible.
    pub fn on_key(
        &mut self,
        physical: PhysicalKey,
        logical: &Key,
        pressed: bool,
        korean: &dyn Fn() -> bool,
    ) -> bool {
        if !self.armed {
            return false;
        }
        if pressed {
            if !self.pressed.contains(&physical) && self.pressed.len() < 16 {
                self.pressed.push(physical);
            }
            return false;
        }
        if is_modifier(logical) || self.pressed.contains(&physical) {
            return false;
        }
        self.armed = false;
        self.pressed.clear();
        korean()
    }
}

fn is_modifier(k: &Key) -> bool {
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
            if !pressed && !replay {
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
                match e {
                    Ev::Pre(t) => {
                        let mut fix = std::mem::take(&mut self.fix);
                        route(
                            Ime::Preedit(t.into(), Some((t.len(), t.len()))),
                            &mut fix,
                            self,
                        );
                        self.fix = fix;
                    }
                    Ev::Commit(t) => {
                        let mut fix = std::mem::take(&mut self.fix);
                        route(Ime::Commit(t.into()), &mut fix, self);
                        self.fix = fix;
                    }
                    Ev::Disabled => {
                        let mut fix = std::mem::take(&mut self.fix);
                        route(Ime::Disabled, &mut fix, self);
                        self.fix = fix;
                    }
                    Ev::Key(c, l, p) => self.key(c, l, p),
                }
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
