//! The Mac's part of typing_tests.rs: every kind of input source, and every way in which a Korean input
//! method can end a syllable. drive_mac.rs is the keyboard.

use super::super::mac::{After, Bar, Mac, Source};
use super::*;
use crate::model::Overlay;

/// Every way in which a Korean input method can end a syllable, with and without app/macos.rs.
const WAYS: [(After, bool); 4] = [
    (After::Inserts, true),
    (After::Nothing, true),
    (After::Inserts, false),
    (After::Nothing, false),
];

fn window(name: &str, extra: &str) -> Option<Mac> {
    super::window(name, extra).map(Mac::new)
}

#[test]
fn sequences_with_every_input_source() {
    let Some(mut m) = window("seq", "") else {
        return;
    };
    for source in [Source::Abc, Source::Korean, Source::Gureum] {
        m.select(source);
        let word = if source == Source::Abc {
            "word"
        } else {
            "하나"
        };
        for (after, watch) in WAYS {
            (m.after, m.watch) = (after, watch);
            let way = format!("{source:?} {after:?} {watch}");
            for (keys, what) in SEQUENCES.into_iter().chain([("shift+cmd+e", "agents")]) {
                // The syllable before it is finished by the first key, and the next one begins after it.
                m.typed(word);
                m.tap(keys);
                assert_eq!(m.did(), what, "{keys} {way}");
                m.typed(word);
                assert_eq!(m.got(), format!("{word}{word}"), "{keys} {way}");
            }
        }
    }
}

#[test]
fn hands_are_quicker_than_keys() {
    let Some(mut m) = window("quick", "") else {
        return;
    };
    for source in [Source::Korean, Source::Gureum] {
        m.select(source);
        for (after, watch) in WAYS {
            (m.after, m.watch) = (after, watch);
            let way = format!("{source:?} {after:?} {watch}");
            // ctrl is up before the letter is.
            m.typed("하");
            for k in ["ctrl", "b"] {
                m.down(k);
            }
            for k in ["ctrl", "b"] {
                m.up(k);
            }
            m.tap("b");
            assert_eq!(m.did(), "picker", "{way}");
            assert_eq!(m.got(), "하", "{way}");
        }
        m.watch = true;
        for after in [After::Inserts, After::Nothing] {
            m.after = after;
            // The next syllable begins before Enter is up.
            m.typed("하");
            m.down("enter");
            m.down("s");
            m.up("enter");
            m.up("s");
            m.typed("ㅏ");
            // And the space is held for long.
            m.down("space");
            m.down("space");
            m.down("space");
            m.up("space");
            assert_eq!(m.got(), "하^M나   ", "{source:?} {after:?}");
        }
    }
}

#[test]
fn a_sequence_that_nobody_goes_on_with() {
    let Some(mut m) = window("late", "") else {
        return;
    };
    m.select(Source::Korean);
    m.typed("하나");
    m.tap("ctrl+b");
    assert!(!m.allowed(), "the next key is a command");
    m.d.wait_out();
    m.settle();
    assert!(m.allowed(), "without another key");
    m.typed("둘");
    // Not bound: the key is swallowed, as tmux does it, and the next one is typed.
    m.tap("ctrl+b x");
    assert!(m.allowed());
    m.typed("셋");
    m.tap("ctrl+b escape");
    m.typed("넷");
    assert_eq!(m.got(), "하나둘셋넷");
    assert_eq!(m.did(), "nothing");
}

#[test]
fn every_key_after_a_syllable_counts_once() {
    let Some(mut m) = window("words", "") else {
        return;
    };
    let text = "안녕하세요 값이 3개, 읽어요!\n닭 \"ㅋㅋ\" 까치?\n";
    let want = text.replace('\n', "^M");
    for source in [Source::Korean, Source::Gureum] {
        m.select(source);
        for (after, watch) in WAYS {
            (m.after, m.watch) = (after, watch);
            m.typed(text);
            assert_eq!(m.got(), want, "{source:?} {after:?} {watch}");
            // Keys without text, and letters taken back.
            m.typed("한");
            m.tap("escape");
            m.typed("한");
            m.tap("left backspace");
            m.typed("한");
            m.tap("backspace backspace");
            m.typed("ㅣ\t");
            assert_eq!(m.got(), "한^[한^[[D^?히^I", "{source:?} {after:?} {watch}");
        }
    }
}

/// Quick hands press the next key before the last letter is up.
#[test]
fn a_letter_let_go_after_the_space_does_not_come_back() {
    let Some(mut m) = window("rollover", "") else {
        return;
    };
    for source in [Source::Korean, Source::Gureum] {
        m.select(source);
        for (after, watch) in WAYS {
            (m.after, m.watch) = (after, watch);
            for (key, what) in [
                ("space", " "),
                ("enter", "^M"),
                (",", ","),
                ("left", "^[[D"),
            ] {
                m.typed("그르");
                for k in ["f", key] {
                    m.down(k);
                }
                for k in ["f", key] {
                    m.up(k);
                }
                m.typed("나무");
                let want = format!("그를{what}나무");
                assert_eq!(m.got(), want, "{key} {source:?} {after:?} {watch}");
            }
        }
    }
}

#[test]
fn one_press_of_the_space_bar_is_one_space() {
    let Some(mut m) = window("spaces", "") else {
        return;
    };
    for source in [Source::Abc, Source::Korean, Source::Gureum] {
        m.select(source);
        for bar in [Bar::Inserted, Bar::Marked, Bar::Key, Bar::Again] {
            m.bar = bar;
            for (after, watch) in WAYS {
                (m.after, m.watch) = (after, watch);
                let way = format!("{source:?} {bar:?} {after:?} {watch}");
                m.tap("space 6 space , space space");
                // Held down, it repeats.
                m.down("space");
                m.down("space");
                m.up("space");
                assert_eq!(m.got(), " 6 ,    ", "{way}");
                if source != Source::Abc {
                    m.typed("나무");
                    m.tap("space");
                    m.typed("그");
                    m.tap("backspace backspace space");
                    m.typed("비");
                    m.tap("space shift+space");
                    assert_eq!(m.got(), "나무  비  ", "{way}");
                }
            }
        }
    }
}

#[test]
fn chords_are_latin() {
    let Some(mut m) = window("chords", "") else {
        return;
    };
    for source in [Source::Abc, Source::Korean, Source::Gureum] {
        m.select(source);
        // alt+e waits for a letter to put the accent on, in the layout. Here alt is Alt.
        for (keys, bytes) in [
            ("ctrl+c", "^C"),
            ("ctrl+z", "^Z"),
            ("alt+b", "^[b"),
            ("shift+alt+b", "^[B"),
            (
                "alt+e e",
                if source == Source::Korean {
                    "^[eㄷ"
                } else {
                    "^[ee"
                },
            ),
            ("alt+.", "^[."),
        ] {
            m.tap(keys);
            m.select(Source::Abc);
            let got = m.got();
            // The other input method says ㄷ for that e.
            assert_eq!(
                got.replace("^[eㄷ", "^[ee"),
                bytes.replace('ㄷ', "e"),
                "{keys} {source:?}"
            );
            m.select(source);
        }
    }
    // The syllable before the chord.
    for source in [Source::Korean, Source::Gureum] {
        m.select(source);
        for after in [After::Inserts, After::Nothing] {
            m.after = after;
            m.typed("한");
            m.tap("ctrl+c");
            m.typed("글");
            m.tap("alt+b");
            assert_eq!(m.got(), "한^C글^[b", "{source:?} {after:?}");
        }
    }
}

#[test]
fn option_types_the_layouts_characters_if_asked() {
    let Some(mut m) = window("option", "ladybird.set { option_as_alt = false }") else {
        return;
    };
    m.tap("alt+b alt+s alt+e e");
    assert_eq!(m.got(), "∫ßé");
}

#[test]
fn letters_in_a_key_mode() {
    let Some(mut m) = window("mode", "") else {
        return;
    };
    m.tap("cmd+d");
    m.d.until("the split", |a| a.layout.panes.len() == 2);
    m.d.until("the listener", |a| pane_text(a).contains('$'));
    m.select(Source::Korean);
    m.typed("하");
    let width = |a: &App| a.layout.panes[0].rect.w;
    m.tap("cmd+r");
    for (key, grows) in [("h", false), ("l", true)] {
        let before = width(&m.d.app);
        m.tap(key);
        m.d.until(key, |a| {
            let w = width(a);
            if grows { w > before } else { w < before }
        });
    }
    assert!(!m.allowed());
    m.tap("q");
    m.settle();
    assert!(m.allowed());
    m.typed("나");
    assert_eq!(m.got(), "하나");
}

#[test]
fn letters_and_hangul_in_copy_mode() {
    let Some(mut m) = window("copy", "") else {
        return;
    };
    m.typed("one two ");
    m.select(Source::Korean);
    m.typed("한글 하나");
    // The syllable in hand is typed first, then the keys are commands.
    m.tap("shift+cmd+x");
    m.d.until("the word", |a| pane_text(a).contains("한글 하나"));
    m.tap("0 v e y");
    assert_eq!(m.d.app.test_clipboard.as_deref(), Some("$one"));
    m.tap("shift+cmd+x 0 /");
    m.typed("한글");
    let prompt = m.d.app.copy.as_ref().unwrap().cm.prompt.clone().unwrap();
    assert_eq!((&*prompt.text, &*prompt.preedit), ("한", "글"));
    m.d.shot("copy-hangul-search");
    m.tap("enter v shift+4 y");
    assert_eq!(m.d.app.test_clipboard.as_deref(), Some("한글 하나"));
    assert!(m.d.app.copy.is_none());
    assert_eq!(m.got(), "one two 한글 하나", "nothing of it in the pane");
}

/// Something that is open over copy mode has the keyboard.
#[test]
fn the_palette_over_copy_mode() {
    let Some(mut m) = window("over", "") else {
        return;
    };
    m.tap("shift+cmd+x cmd+p");
    m.typed("toggle side");
    m.tap("enter");
    assert!(m.d.app.state.sidebar_open, "found and chosen");
    assert!(m.d.app.copy.is_some());
    m.tap("q");
    assert!(m.d.app.copy.is_none());
}

/// The menu bar takes a key before the view has it.
#[test]
fn a_key_of_the_menu_bar_after_a_syllable() {
    let Some(mut m) = window("menu", "") else {
        return;
    };
    m.menu = Some(("d", "split.right"));
    for (n, source) in [Source::Korean, Source::Gureum].into_iter().enumerate() {
        m.select(source);
        m.typed("하나");
        m.tap("cmd+d");
        m.d.until("the split", |a| a.layout.panes.len() == n + 2);
        m.d.until("the listener", |a| pane_text(a).contains('$'));
        m.typed("둘");
        assert_eq!(m.got(), "둘");
        m.d.rest(200);
        assert_eq!(m.d.app.layout.panes.len(), n + 2, "once");
        m.tap("alt+cmd+left");
        assert_eq!(m.got(), "하나");
    }
}

#[test]
fn letters_of_labels() {
    let Some(mut m) = window("labels", "") else {
        return;
    };
    m.typed("https://one.example https://two.example ");
    m.d.until("the links", |a| pane_text(a).contains("two.example"));
    m.select(Source::Korean);
    m.typed("하");
    m.tap("shift+cmd+a");
    let label = {
        let h = m.d.app.hints.as_ref().expect("labels");
        h.distinct[0].clone()
    };
    for c in label.chars() {
        m.tap(&c.to_string());
    }
    let copied = m.d.app.test_clipboard.clone().unwrap_or_default();
    assert!(copied.starts_with("https://"), "{copied}");
    assert!(m.d.app.hints.is_none() && m.allowed());
}

#[test]
fn letters_and_text_in_the_window() {
    let Some(mut m) = window("fields", "") else {
        return;
    };
    m.select(Source::Korean);
    m.typed("한글 한 ");
    m.d.until("the text", |a| pane_text(a).contains("한글 한"));
    let found = |m: &mut Mac, n: usize| {
        m.d.until(&format!("{n} places"), |a| {
            a.state.search.as_ref().is_some_and(|s| s.total == n)
        });
    };
    m.tap("cmd+f");
    m.typed("한");
    // A sequence that begins in a field does not write its second key there.
    m.tap("ctrl+b b");
    assert_eq!(m.did(), "picker");
    found(&mut m, 2);
    m.typed("글");
    m.tap("enter");
    found(&mut m, 1);
    m.tap("escape");
    // In the review single letters are commands.
    m.typed("하");
    m.d.app.toggle_overlay(Overlay::Review);
    m.d.app.redraw();
    m.settle();
    assert_eq!((m.overlay(), m.allowed()), ("review", false));
    m.tap("q");
    assert_eq!(m.overlay(), "nothing");
    m.typed("나");
    assert_eq!(m.got(), "한글 한 하나");
}

#[test]
fn the_focus_moves_while_a_syllable_is_composed() {
    let Some(mut m) = window("focus", "") else {
        return;
    };
    m.tap("cmd+d");
    m.d.until("the split", |a| a.layout.panes.len() == 2);
    m.d.until("the listener", |a| pane_text(a).contains('$'));
    let rects: Vec<_> = m.d.app.layout.panes.iter().map(|p| p.rect).collect();
    let click = |m: &mut Mac, i: usize| {
        let r = rects[i];
        m.d.click(r.x + r.w / 2.0, r.y + r.h / 2.0);
        m.settle();
        assert_eq!(
            m.d.app.focused_key().unwrap().1,
            m.d.app.layout.panes[i].pane
        );
    };
    m.select(Source::Korean);
    m.typed("하");
    click(&mut m, 0);
    assert_eq!(m.composing(), "", "the input method begins anew");
    m.typed("나");
    click(&mut m, 1);
    m.typed("ㄴ둘");
    assert_eq!(m.got(), "하ㄴ둘");
    click(&mut m, 0);
    m.typed("셋");
    assert_eq!(m.got(), "나셋");
    // The same by a key, and by the server.
    m.typed("넷");
    m.tap("alt+cmd+right");
    m.typed("다");
    let left = m.d.app.layout.panes[0].pane.clone();
    m.d.call("pane.focus", json!({ "target": left }));
    let to = left.clone();
    m.d.until("the focus", move |a| {
        a.focused_key().is_some_and(|k| k.1 == to)
    });
    m.settle();
    m.typed("라");
    assert_eq!(m.got(), "넷라");
    click(&mut m, 1);
    assert_eq!(m.got(), "다");
}

#[test]
fn another_window_or_input_source_meanwhile() {
    let Some(mut m) = window("away", "") else {
        return;
    };
    m.select(Source::Korean);
    for first in [true, false] {
        m.typed("하");
        m.leave(first);
        assert_eq!(m.composing(), "");
        m.come_back();
        // The first key afterwards is one like any other: it acts before it is let go.
        m.down("enter");
        assert_eq!(m.got(), "하^M", "{first}");
        m.up("enter");
        m.typed("나");
        assert_eq!(m.got(), "나", "{first}");
    }
    // caps lock on a Korean Mac.
    m.typed("한");
    m.select(Source::Abc);
    m.typed("a b");
    m.select(Source::Korean);
    m.typed("글 ");
    assert_eq!(m.got(), "한a b글 ");
}
