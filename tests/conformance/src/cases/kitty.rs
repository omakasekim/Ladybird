//! Kitty keyboard protocol: the flag stack (`CSI > u` push, `CSI < u` pop, `CSI = u` set with
//! replace/union/difference, `CSI ? u` query) and what the encoder sends for each flag.
//! Spec: https://sw.kovidgoyal.net/kitty/keyboard-protocol/

use lb_term::input::{Key, KeyAction, KeyEvent, Mods, encode_key};

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Kitty, Pass, kitty_query_reports_zero_by_default),
        case!(Kitty, Pass, kitty_push_sets_flags),
        case!(Kitty, Pass, kitty_pop_restores_previous),
        case!(Kitty, Pass, kitty_pop_many_and_underflow),
        case!(Kitty, Pass, kitty_set_replace_union_difference),
        case!(Kitty, Pass, kitty_unknown_flag_bits_ignored),
        case!(Kitty, Pass, kitty_stacks_are_per_screen),
        case!(Kitty, Pass, kitty_ris_clears_stack),
        case!(Kitty, Pass, kitty_stack_depth_is_bounded),
        case!(Kitty, Pass, kitty_disambiguate_escape_and_ctrl),
        case!(Kitty, Pass, kitty_disambiguate_keeps_plain_text),
        case!(Kitty, Pass, kitty_report_event_types),
        case!(Kitty, Pass, kitty_report_all_keys_as_escapes),
        case!(Kitty, Pass, kitty_report_associated_text),
        case!(Kitty, Pass, kitty_alternate_keys),
        case!(Kitty, Pass, kitty_functional_keys),
        case!(Kitty, Pass, kitty_legacy_when_flags_zero),
        case!(Kitty, Pass, modify_other_keys_set_and_report),
    ]
}

fn flags(t: &mut Vt) -> String {
    t.query("\x1b[?u")
}

fn key(t: &Vt, ev: KeyEvent<'_>) -> String {
    let mut out = Vec::new();
    encode_key(&ev, &t.t.modes(), &mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn kitty_query_reports_zero_by_default() {
    let mut t = Vt::new();
    assert_eq!(flags(&mut t), "\x1b[?0u");
}

fn kitty_push_sets_flags() {
    let mut t = Vt::new();
    t.w("\x1b[>5u");
    assert_eq!(flags(&mut t), "\x1b[?5u");
    assert_eq!(t.t.modes().kitty_flags, 5);
}

fn kitty_pop_restores_previous() {
    let mut t = Vt::new();
    t.w("\x1b[>1u").w("\x1b[>3u");
    assert_eq!(flags(&mut t), "\x1b[?3u");
    t.w("\x1b[<u");
    assert_eq!(flags(&mut t), "\x1b[?1u");
}

fn kitty_pop_many_and_underflow() {
    let mut t = Vt::new();
    t.w("\x1b[>1u\x1b[>2u\x1b[>4u").w("\x1b[<2u");
    assert_eq!(flags(&mut t), "\x1b[?1u");
    t.w("\x1b[<9u");
    assert_eq!(
        flags(&mut t),
        "\x1b[?0u",
        "popping past the bottom empties the stack"
    );
}

fn kitty_set_replace_union_difference() {
    let mut t = Vt::new();
    t.w("\x1b[>1u").w("\x1b[=6u");
    assert_eq!(flags(&mut t), "\x1b[?6u", "default mode 1 replaces");
    t.w("\x1b[=1;2u");
    assert_eq!(flags(&mut t), "\x1b[?7u", "mode 2 sets bits");
    t.w("\x1b[=2;3u");
    assert_eq!(flags(&mut t), "\x1b[?5u", "mode 3 clears bits");
}

fn kitty_unknown_flag_bits_ignored() {
    let mut t = Vt::new();
    t.w("\x1b[>255u");
    assert_eq!(flags(&mut t), "\x1b[?31u");
}

/// The spec keeps separate stacks for the main and alternate screens.
fn kitty_stacks_are_per_screen() {
    let mut t = Vt::new();
    t.w("\x1b[>1u").w(decset(1049));
    assert_eq!(flags(&mut t), "\x1b[?0u");
    t.w("\x1b[>8u").w(decreset(1049));
    assert_eq!(flags(&mut t), "\x1b[?1u");
    t.w(decset(1049));
    assert_eq!(flags(&mut t), "\x1b[?8u");
}

fn kitty_ris_clears_stack() {
    let mut t = Vt::new();
    t.w("\x1b[>3u").w(RIS);
    assert_eq!(flags(&mut t), "\x1b[?0u");
}

/// A program that only pushes must not grow memory without bound; the oldest entries go.
fn kitty_stack_depth_is_bounded() {
    let mut t = Vt::new();
    for _ in 0..10_000 {
        t.w("\x1b[>1u");
    }
    t.w("\x1b[>2u");
    assert_eq!(flags(&mut t), "\x1b[?2u");
    t.w("\x1b[<1u");
    assert_eq!(flags(&mut t), "\x1b[?1u");
}

fn kitty_disambiguate_escape_and_ctrl() {
    let mut t = Vt::new();
    t.w("\x1b[>1u");
    assert_eq!(
        key(&t, KeyEvent::new(Key::Escape, Mods::NONE, None)),
        "\x1b[27u"
    );
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    assert_eq!(
        key(&t, KeyEvent::new(Key::Char('c'), ctrl, None)),
        "\x1b[99;5u"
    );
    let alt = Mods {
        alt: true,
        ..Mods::NONE
    };
    assert_eq!(
        key(&t, KeyEvent::new(Key::Char('a'), alt, None)),
        "\x1b[97;3u"
    );
}

fn kitty_disambiguate_keeps_plain_text() {
    let mut t = Vt::new();
    t.w("\x1b[>1u");
    assert_eq!(
        key(&t, KeyEvent::new(Key::Char('a'), Mods::NONE, Some("a"))),
        "a"
    );
    assert_eq!(key(&t, KeyEvent::new(Key::Enter, Mods::NONE, None)), "\r");
}

fn kitty_report_event_types() {
    let mut t = Vt::new();
    t.w("\x1b[>11u");
    let mut e = KeyEvent::new(Key::Char('a'), Mods::NONE, Some("a"));
    e.action = KeyAction::Repeat;
    assert_eq!(key(&t, e), "\x1b[97;1:2u");
    e.action = KeyAction::Release;
    assert_eq!(key(&t, e), "\x1b[97;1:3u");
}

fn kitty_report_all_keys_as_escapes() {
    let mut t = Vt::new();
    t.w("\x1b[>8u");
    assert_eq!(
        key(&t, KeyEvent::new(Key::Char('a'), Mods::NONE, Some("a"))),
        "\x1b[97u"
    );
    assert_eq!(
        key(&t, KeyEvent::new(Key::Enter, Mods::NONE, None)),
        "\x1b[13u"
    );
}

fn kitty_report_associated_text() {
    let mut t = Vt::new();
    t.w("\x1b[>24u");
    let shift = Mods {
        shift: true,
        ..Mods::NONE
    };
    assert_eq!(
        key(&t, KeyEvent::new(Key::Char('a'), shift, Some("A"))),
        "\x1b[97;2;65u"
    );
}

fn kitty_alternate_keys() {
    let mut t = Vt::new();
    t.w("\x1b[>12u");
    let shift = Mods {
        shift: true,
        ..Mods::NONE
    };
    let mut e = KeyEvent::new(Key::Char('a'), shift, Some("A"));
    e.shifted = Some('A');
    assert_eq!(key(&t, e), "\x1b[97:65;2u");
}

fn kitty_functional_keys() {
    let mut t = Vt::new();
    t.w("\x1b[>1u");
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    assert_eq!(key(&t, KeyEvent::new(Key::Up, ctrl, None)), "\x1b[1;5A");
    assert_eq!(
        key(&t, KeyEvent::new(Key::F(5), Mods::NONE, None)),
        "\x1b[15~"
    );
    assert_eq!(key(&t, KeyEvent::new(Key::Delete, ctrl, None)), "\x1b[3;5~");
}

fn kitty_legacy_when_flags_zero() {
    let t = Vt::new();
    assert_eq!(
        key(&t, KeyEvent::new(Key::Escape, Mods::NONE, None)),
        "\x1b"
    );
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    assert_eq!(key(&t, KeyEvent::new(Key::Char('c'), ctrl, None)), "\x03");
}

/// xterm modifyOtherKeys (`CSI > 4 ; n m`) and its query `CSI ? 4 m`.
fn modify_other_keys_set_and_report() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[?4m"), "\x1b[>4;0m");
    t.w("\x1b[>4;2m");
    assert_eq!(t.t.modes().modify_other_keys, 2);
    assert_eq!(t.query("\x1b[?4m"), "\x1b[>4;2m");
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    let s = key(&t, KeyEvent::new(Key::Char('i'), ctrl, None));
    assert_eq!(s, "\x1b[27;5;105~");
    t.w("\x1b[>4;0m");
    assert_eq!(t.t.modes().modify_other_keys, 0);
}
