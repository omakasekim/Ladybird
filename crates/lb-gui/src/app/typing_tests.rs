//! Keys and Hangul through the whole window: what the program in the pane gets, byte for byte, and which
//! actions run.

use super::hands::Hands;
use super::x11::X11;
use super::*;

#[cfg(target_os = "macos")]
#[path = "typing_mac_tests.rs"]
mod mac;

/// Every pane shows the bytes it gets: control characters as `^X`, the rest as it is.
const LISTEN: &str = r#"stty raw -echo; printf '$'; exec perl -e '$|=1; while (sysread(STDIN, $_, 4096)) { s/([\x00-\x1f])/"^".chr(64+ord $1)/ge; s/\x7f/^?/g; print }'"#;

/// Actions that show at once whether they ran.
const KEYS: &str = "
ladybird.bind('ctrl+b b', 'session.picker')
ladybird.bind('ctrl+b shift+s', 'settings.open')
ladybird.bind('ctrl+b %', 'palette.open')
ladybird.bind('ctrl+b ctrl+b', 'activity.toggle')
ladybird.bind('ctrl+b space', 'history.open')
ladybird.bind('cmd+shift+e', 'agents.overview')
";

/// The sequences among them as they are pressed, and what they open.
const SEQUENCES: [(&str, &str); 5] = [
    ("ctrl+b b", "picker"),
    ("ctrl+b shift+s", "settings"),
    ("ctrl+b shift+5", "palette"),
    ("ctrl+b ctrl+b", "activity"),
    ("ctrl+b space", "history"),
];

fn window(name: &str, extra: &str) -> Option<Drive> {
    let lua = format!(
        "ladybird.set {{ locale = 'en', shell = {{ '/bin/sh', '-c', [=[{LISTEN}]=] }} }}\n{KEYS}{extra}"
    );
    Drive::new(name, (1100, 700), &lua)
}

/// The same under X11, with the input method switched to Hangul.
fn x11(name: &str) -> Option<X11> {
    let mut m = X11::new(window(name, "")?);
    m.hangul = true;
    Some(m)
}

impl Drive {
    /// Splits the pane, and waits for the program in the new one.
    fn split_listening(&mut self) {
        let n = self.app.layout.panes.len() + 1;
        self.key("cmd+d");
        self.until("the split", |a| a.layout.panes.len() == n);
        self.until("the listener", |a| pane_text(a).contains('$'));
    }

    /// Clicks into the pane that is the `i`th one on the screen.
    fn click_pane(&mut self, i: usize) {
        let p = &self.app.layout.panes[i];
        let (r, id) = (p.rect, p.pane.clone());
        self.click(r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert_eq!(self.app.focused_key().unwrap().1, id);
    }

    /// Waits until a sequence that nobody goes on with is given up.
    #[track_caller]
    fn wait_out(&mut self) {
        let end = self.app.keys.deadline().expect("a sequence has begun");
        while self.app.keys.pending() {
            // Perhaps nothing is to be drawn that would wake the window by then.
            self.app.redraw_at = None;
            let wakes = self.app.next_deadline(Instant::now());
            assert!(wakes.is_some_and(|t| t <= end), "nothing wakes the window");
            self.sleep(Duration::from_secs(10));
        }
    }
}

#[test]
fn sequences_under_x11() {
    let Some(mut m) = x11("x-seq") else { return };
    for (hangul, word) in [(false, "word"), (true, "하나")] {
        m.hangul = hangul;
        for (keys, what) in SEQUENCES {
            m.typed(word);
            m.tap(keys);
            assert_eq!(m.did(), what, "{keys}");
            m.typed(word);
            assert_eq!(m.got(), format!("{word}{word}"), "{keys}");
        }
    }
    // Not bound. The input method goes on composing with ㅌ: that is no part of what is typed.
    for (then, want) in [
        ("ㅏ가", "ㅏ가"),
        ("각 ", "각 "),
        ("\n", "^M"),
        ("ㅌ티", "ㅌ티"),
    ] {
        m.tap("ctrl+b x");
        m.typed(then);
        assert_eq!(m.got(), want);
    }
    // Given up: the key is typed.
    m.tap("ctrl+b");
    m.d.wait_out();
    m.typed("나");
    assert_eq!(m.got(), "나");
    // The first backspace after a sequence: the input method takes ㅌ back with it. With ctrl it takes none.
    m.typed("나");
    m.tap("ctrl+b x backspace backspace");
    m.tap("ctrl+b x shift+backspace");
    m.typed("ㅏ");
    m.tap("ctrl+b x");
    m.typed("ㅏ");
    m.tap("ctrl+backspace");
    assert_eq!(m.got(), "나^?^?^?ㅏㅏ^H");
}

#[test]
fn copy_mode_under_x11() {
    let Some(mut m) = x11("x-copy") else { return };
    m.hangul = false;
    m.typed(" bb ccc d-dd ");
    m.hangul = true;
    m.typed("한글 하나");
    m.tap("cmd+shift+x");
    m.d.until("the text", |a| pane_text(a).contains("한글 하나"));
    // The letters make syllables to the input method: 짖 of w, l and w, then 지 and 지.
    for (keys, copied) in [
        ("0 w l w l v e y", "cc"),
        ("0 l l l v l l y", "b c"),
        ("shift+4 b v e y", "하나"),
        // W, and shift is let go before the input method answers.
        ("0 w w w shift+w v e y", "한글"),
    ] {
        if m.d.app.copy.is_none() {
            m.tap("cmd+shift+x");
        }
        m.quick = keys.contains("shift+w");
        m.tap(keys);
        assert_eq!(m.d.app.test_clipboard.as_deref(), Some(copied), "{keys}");
        assert!(m.d.app.copy.is_none(), "{keys}");
    }
    // A search is text.
    m.tap("cmd+shift+x 0 /");
    m.typed("한글");
    let prompt = m.d.app.copy.as_ref().unwrap().cm.prompt.clone().unwrap();
    assert_eq!((&*prompt.text, &*prompt.preedit), ("한", "글"));
    m.tap("enter v shift+4 y");
    assert_eq!(m.d.app.test_clipboard.as_deref(), Some("한글 하나"));
    m.typed("다");
    assert_eq!(m.got(), " bb ccc d-dd 한글 하나다");
}

#[test]
fn letters_of_labels_and_modes_under_x11() {
    let Some(mut m) = x11("x-labels") else {
        return;
    };
    m.hangul = false;
    m.typed("https://one.example https://two.example ");
    m.d.until("the links", |a| pane_text(a).contains("two.example"));
    m.hangul = true;
    m.typed("하");
    m.tap("cmd+shift+a");
    let label = m.d.app.hints.as_ref().expect("labels").distinct[0].clone();
    for c in label.chars() {
        m.tap(&c.to_string());
    }
    let copied = m.d.app.test_clipboard.clone().unwrap_or_default();
    assert!(copied.starts_with("https://"), "{copied}");
    assert!(m.d.app.hints.is_none());
    m.typed("나");
    assert_eq!(m.got(), "https://one.example https://two.example 하나");
    // A key mode.
    m.d.split_listening();
    m.typed("하");
    let width = |a: &App| a.layout.panes[0].rect.w;
    m.tap("cmd+r");
    for key in ["h", "l", "l"] {
        let before = width(&m.d.app);
        m.tap(key);
        m.d.until(key, |a| {
            (width(a) > before) == (key == "l") && width(a) != before
        });
    }
    m.tap("q");
    m.typed("나");
    assert_eq!(m.got(), "하나");
}

#[test]
fn the_focus_moves_under_x11() {
    let Some(mut m) = x11("x-focus") else { return };
    m.d.split_listening();
    m.typed("하");
    // The input method still has 하, and makes 한 of the next letter.
    m.d.click_pane(0);
    m.typed("나");
    m.d.click_pane(1);
    m.typed("ㄴ둘");
    assert_eq!(m.got(), "하ㄴ둘");
    m.typed("닭");
    m.d.click_pane(0);
    // It takes back the four letters of the syllable. They mean four characters here, and then the window
    // gets the key itself.
    m.tap("backspace backspace");
    m.typed("셋");
    assert_eq!(m.got(), "나^?^?셋");
    m.d.click_pane(1);
    m.typed("닭");
    m.d.click_pane(0);
    m.tap("backspace backspace backspace backspace backspace");
    m.typed("셋");
    assert_eq!(m.got(), "^?^?^?^?^?셋");
    // Another window, and an input method that says that it forgets the syllable, or one that does not.
    for silent in [false, true] {
        m.silent = silent;
        m.typed("넷");
        m.leave();
        m.come_back();
        m.typed("네 ");
        assert_eq!(m.got(), "넷네 ", "silent: {silent}");
    }
    m.d.click_pane(1);
    assert_eq!(m.got(), "닭닭");
}

#[test]
fn fields_under_x11() {
    let Some(mut m) = x11("x-fields") else { return };
    m.typed("한글 한 ");
    m.d.until("the text", |a| pane_text(a).contains("한글 한"));
    let found = |m: &mut X11, n: usize| {
        m.d.until(&format!("{n} places"), |a| {
            a.state.search.as_ref().is_some_and(|s| s.total == n)
        });
    };
    m.tap("cmd+f");
    m.typed("한");
    m.tap("ctrl+b b");
    assert_eq!(m.did(), "picker");
    found(&mut m, 2);
    m.typed("글");
    m.tap("enter");
    found(&mut m, 1);
    m.tap("escape");
    m.typed("나");
    assert_eq!(m.got(), "한글 한 나");
}

/// Several keys in one frame: the end of a syllable is text and a key at the same time.
#[test]
fn a_field_gets_text_and_keys_in_their_order() {
    let Some(mut d) = Drive::new("order", (1100, 700), "") else {
        return;
    };
    let commit = |d: &mut Drive, text: &str| {
        d.app
            .on_window_event(WindowEvent::Ime(Ime::Commit(text.into())));
    };
    d.key("cmd+p");
    d.typed("rename tab");
    d.key("enter");
    for text in ["이", "름"] {
        commit(&mut d, text);
    }
    d.app.ui_key(crate::ui::Key::Left);
    commit(&mut d, "가");
    d.app.ui_key(crate::ui::Key::Right);
    commit(&mut d, "나");
    d.app.ui_key(crate::ui::Key::Enter);
    d.until("the name", |a| {
        let f = a.state.focus.as_ref().unwrap();
        let tab = crate::chrome::data::locate(&a.state.servers[LOCAL], &f.pane);
        tab.is_some_and(|(_, t)| t.title == "이가름나")
    });
}

/// Input methods on Windows and Linux can commit what they compose when they are told to stop.
#[test]
fn what_was_finished_here_is_not_committed_again() {
    let Some(mut d) = Drive::new("again", (1100, 700), "") else {
        return;
    };
    let commit = |d: &mut Drive, text: &str| {
        d.app
            .on_window_event(WindowEvent::Ime(Ime::Commit(text.into())));
        d.turn();
    };
    d.typed("echo ");
    d.compose("하");
    d.app.on_window_event(WindowEvent::Focused(false));
    commit(&mut d, "하");
    d.app.on_window_event(WindowEvent::Focused(true));
    // The same syllable once more, by hand.
    d.compose("하");
    commit(&mut d, "하");
    commit(&mut d, "하");
    d.typed("\n");
    d.until("the echo", |a| pane_text(a).contains("\n하하하\n"));
}
