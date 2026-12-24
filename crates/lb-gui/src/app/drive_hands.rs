//! Hands at a keyboard with Hangul on its keys, for the window tests.

use super::{Drive, pane_text};
use crate::input::hangul;
use crate::input::layout::us_shift;

/// The letters of the 2-set layout, in the order of `KEYS`.
const KEYS: &str = "qwertyuiopasdfghjklzxcvbnm";
const JAMO: &str = "ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡ";
const JAMO_SHIFT: &str = "ㅃㅉㄸㄲㅆㅛㅕㅑㅒㅖㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡ";

/// What a key writes in Hangul, without and with shift.
pub(super) fn jamo(key: char) -> Option<(char, char)> {
    let i = KEYS.find(key)?;
    JAMO.chars().nth(i).zip(JAMO_SHIFT.chars().nth(i))
}

/// The keys that write a character, as a keymap names them.
fn strokes(c: char) -> Vec<String> {
    let with_shift = |c: char| {
        let mut plain = "`1234567890-=[]\\;',./".chars().chain(KEYS.chars());
        let key = plain.find(|k| us_shift(*k) == c);
        key.map(|k| format!("shift+{k}"))
    };
    let on = |set: &str, c: char| {
        let i = set.chars().position(|x| x == c)?;
        KEYS.chars().nth(i)
    };
    let one = |c: char| match (on(JAMO, c), on(JAMO_SHIFT, c)) {
        (Some(k), _) => k.to_string(),
        (_, Some(k)) => format!("shift+{k}"),
        _ => with_shift(c).unwrap_or_else(|| c.to_string()),
    };
    match c {
        '\n' => vec!["enter".into()],
        '\t' => vec!["tab".into()],
        ' ' => vec!["space".into()],
        c => {
            let letters = hangul::letters(&c.to_string());
            letters.into_iter().map(one).collect()
        }
    }
}

/// What types: a Mac's keyboard (drive_mac.rs) or one under X11 (drive_x11.rs).
pub(super) trait Hands {
    fn drive(&mut self) -> &mut Drive;

    /// Presses and releases chords as a keymap writes them, with the space between: `ctrl+b shift+c`.
    fn tap(&mut self, keys: &str);

    /// Lets the window do what it has to.
    fn settle(&mut self);

    /// Types text with the keys it is written with in the selected input source.
    fn typed(&mut self, text: &str) {
        for k in text.chars().flat_map(strokes) {
            self.tap(&k);
        }
    }

    /// What the focused pane got since the last time, with the syllable that is being composed.
    #[track_caller]
    fn got(&mut self) -> String {
        const END: char = '¶';
        self.drive().app.end_composition();
        self.settle();
        let d = self.drive();
        let n = pane_text(&d.app).matches(END).count();
        // Not from the keyboard: it comes after all that was typed whatever became of that.
        d.app.send_text(&END.to_string());
        d.until("the end of the text", |a| {
            pane_text(a).matches(END).count() == n + 1
        });
        let all = pane_text(&d.app);
        let part = all.split(END).nth(n).expect("counted");
        // A line break is only where the pane is at its edge: the program shows them as ^J.
        part.trim_start_matches('$').replace('\n', "")
    }

    /// The action that the last keys ran. What it did is undone.
    #[track_caller]
    fn did(&mut self) -> &'static str {
        let name = self.overlay();
        if name != "nothing" {
            self.tap("escape");
            assert_eq!(self.overlay(), "nothing", "{name} stays open");
        }
        name
    }

    fn overlay(&mut self) -> &'static str {
        let o = &self.drive().app.state.overlays;
        let all = [
            (o.settings, "settings"),
            (o.palette, "palette"),
            (o.activity, "activity"),
            (o.history, "history"),
            (o.picker, "picker"),
            (o.agents, "agents"),
            (o.review, "review"),
        ];
        all.into_iter().find(|o| o.0).map_or("nothing", |o| o.1)
    }
}

#[test]
fn text_and_its_keys() {
    let keys = |text: &str| -> Vec<String> { text.chars().flat_map(strokes).collect() };
    assert_eq!(
        keys("a B?\n"),
        ["a", "space", "shift+b", "shift+/", "enter"]
    );
    assert_eq!(keys("값"), ["r", "k", "q", "t"]);
    assert_eq!(keys("까예"), ["shift+r", "k", "d", "shift+p"]);
}
