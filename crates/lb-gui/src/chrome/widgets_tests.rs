use super::*;
use crate::chrome::testing::{Op, Recorder};
use crate::ui::Mods;

fn keys(k: &[Key], mods: Mods) -> Input {
    Input {
        keys: k.to_vec(),
        mods,
        ..Default::default()
    }
}
fn typed(s: &str) -> Input {
    Input {
        text: s.into(),
        ..Default::default()
    }
}
const NONE: Mods = Mods {
    shift: false,
    ctrl: false,
    alt: false,
    cmd: false,
};
const ALT: Mods = Mods { alt: true, ..NONE };
const CMD: Mods = Mods { cmd: true, ..NONE };
const SHIFT: Mods = Mods {
    shift: true,
    ..NONE
};
const CTRL: Mods = Mods { ctrl: true, ..NONE };

#[test]
fn typing_and_backspace() {
    let mut t = TextInput::default();
    assert_eq!(t.handle(&typed("héllo")), Edit::Changed);
    assert_eq!(t.text, "héllo");
    t.handle(&keys(&[Key::Backspace], NONE));
    assert_eq!(t.text, "héll");
    t.handle(&keys(
        &[Key::Left, Key::Left, Key::Left, Key::Backspace],
        NONE,
    ));
    assert_eq!(t.text, "éll");
    assert_eq!(t.caret, 0);
    assert_eq!(t.handle(&keys(&[Key::Backspace], NONE)), Edit::None);
}

#[test]
fn word_delete_and_line_delete() {
    let mut t = TextInput::with_text("split right now");
    t.handle(&keys(&[Key::End], NONE));
    t.handle(&keys(&[Key::Backspace], ALT));
    assert_eq!(t.text, "split right ");
    t.handle(&keys(&[Key::Backspace], ALT));
    assert_eq!(t.text, "split ");
    t.handle(&keys(&[Key::Char('w')], CTRL));
    assert_eq!(t.text, "");
    t.insert("abc def");
    t.handle(&keys(&[Key::Backspace], CMD));
    assert_eq!(t.text, "");
}

#[test]
fn select_all_and_replace() {
    let mut t = TextInput::with_text("old title");
    assert!(t.has_selection(), "set() selects all for rename");
    t.handle(&typed("new"));
    assert_eq!(t.text, "new");
    t.handle(&keys(&[Key::Char('a')], CMD));
    assert_eq!(t.selection(), (0, 3));
    t.handle(&keys(&[Key::Backspace], NONE));
    assert_eq!(t.text, "");
}

#[test]
fn shift_selection_and_collapse() {
    let mut t = TextInput::with_text("abcd");
    t.handle(&keys(&[Key::End], NONE));
    t.handle(&keys(&[Key::Left, Key::Left], SHIFT));
    assert_eq!(t.selection(), (2, 4));
    t.handle(&keys(&[Key::Left], NONE));
    assert_eq!(
        (t.caret, t.anchor),
        (2, 2),
        "left collapses to selection start"
    );
    t.handle(&keys(&[Key::Right], ALT));
    assert_eq!(t.caret, 4);
    t.handle(&keys(&[Key::Left], CMD));
    assert_eq!(t.caret, 0);
}

#[test]
fn multibyte_and_controls() {
    let mut t = TextInput::default();
    t.handle(&typed("한글\n\u{1b}x\ty"));
    assert_eq!(t.text, "한글x y");
    t.handle(&keys(&[Key::Home, Key::Right, Key::Delete], NONE));
    assert_eq!(t.text, "한x y");
    t.handle(&keys(&[Key::Delete], ALT));
    assert_eq!(t.text, "한 y");
}

#[test]
fn submit_and_cancel() {
    let mut t = TextInput::default();
    assert_eq!(t.handle(&keys(&[Key::Enter], NONE)), Edit::Submit);
    assert_eq!(t.handle(&keys(&[Key::Escape], NONE)), Edit::Cancel);
}

#[test]
fn readline_keys() {
    let mut t = TextInput::with_text("hello world");
    t.handle(&keys(&[Key::Char('a')], CTRL));
    assert_eq!(t.caret, 0);
    t.handle(&keys(&[Key::Char('k')], CTRL));
    assert_eq!(t.text, "");
    t.insert("abc");
    t.handle(&keys(&[Key::Char('u')], CTRL));
    assert_eq!(t.text, "");
}

#[test]
fn list_nav_wraps_and_scrolls() {
    let mut l = ListState::default();
    let n = 20;
    l.handle_keys(&keys(&[Key::Up], NONE), n, 5);
    assert_eq!((l.selected, l.top), (19, 15));
    l.handle_keys(&keys(&[Key::Down], NONE), n, 5);
    assert_eq!((l.selected, l.top), (0, 0));
    l.handle_keys(&keys(&[Key::PageDown, Key::PageDown], NONE), n, 5);
    assert_eq!(l.selected, 10);
    assert!(l.selected >= l.top && l.selected < l.top + 5);
    assert!(l.handle_keys(&keys(&[Key::Enter], NONE), n, 5));
    l.clamp(3, 5);
    assert_eq!((l.selected, l.top), (2, 0));
    assert!(!l.handle_keys(&keys(&[Key::Enter], NONE), 0, 5));
}

#[test]
fn list_wheel() {
    let mut l = ListState::default();
    l.scroll(2.5, 10, 4);
    assert_eq!(l.top, 2);
    l.scroll(0.6, 10, 4);
    assert_eq!(l.top, 3);
    l.scroll(100.0, 10, 4);
    assert_eq!(l.top, 6);
    l.scroll(-100.0, 10, 4);
    assert_eq!(l.top, 0);
}

fn carets(p: &Recorder, th: &Resolved) -> usize {
    p.ops
        .iter()
        .filter(|o| matches!(o, Op::Rect(r, _, c) if *c == th.accent && r.w == 1.5))
        .count()
}

#[test]
fn caret_only_when_focused_and_clip_balanced() {
    let th = Resolved::default();
    let mut m = Measurer::default();
    let mut p = Recorder::default();
    let mut t = TextInput::with_text("abc");
    let r = Rect::new(0.0, 0.0, 200.0, 20.0);
    t.draw(
        &mut p,
        &mut m,
        &Input::default(),
        r,
        &th,
        "Search",
        false,
        13.0,
    );
    assert_eq!(p.clip_depth, 0);
    assert_eq!(carets(&p, &th), 0);
    p.clear();
    t.draw(
        &mut p,
        &mut m,
        &Input::default(),
        r,
        &th,
        "Search",
        true,
        13.0,
    );
    assert_eq!(carets(&p, &th), 1);
    p.clear();
    t.clear();
    t.draw(
        &mut p,
        &mut m,
        &Input::default(),
        r,
        &th,
        "Search",
        true,
        13.0,
    );
    assert!(p.has_text("Search"));
}

#[test]
fn click_places_caret() {
    let th = Resolved::default();
    let mut m = Measurer::default();
    let mut p = Recorder::default();
    let mut t = TextInput::with_text("abcdef");
    let r = Rect::new(10.0, 0.0, 200.0, 20.0);
    let input = Input {
        mouse: (10.0 + 7.0 * 2.0 + 1.0, 10.0),
        clicked: true,
        down: true,
        ..Default::default()
    };
    t.draw(&mut p, &mut m, &input, r, &th, "", true, 13.0);
    assert_eq!((t.caret, t.anchor), (2, 2));
}

#[test]
fn preedit_drawn_at_caret_not_committed() {
    let th = Resolved::default();
    let mut m = Measurer::default();
    let mut p = Recorder::default();
    let mut t = TextInput::with_text("ab");
    t.handle(&keys(&[Key::Left], NONE)); // collapse selection to start... then move
    t.handle(&keys(&[Key::End, Key::Left], NONE));
    let input = Input {
        preedit: "ㅎ".into(),
        ..Default::default()
    };
    t.draw(
        &mut p,
        &mut m,
        &input,
        Rect::new(0.0, 0.0, 100.0, 20.0),
        &th,
        "x",
        true,
        13.0,
    );
    assert_eq!(p.texts(), vec!["a", "ㅎ", "b"]);
    assert_eq!(t.text, "ab");
    assert_eq!(carets(&p, &th), 1);
}

/// The caret of an empty field does not cut the first letter of its hint.
#[test]
fn the_hint_is_clear_of_the_caret() {
    let (mut p, mut m) = (Recorder::default(), Measurer::default());
    let t = Resolved::from_theme(&crate::theme::presets::day());
    let r = Rect::new(10.0, 10.0, 200.0, 32.0);
    let i = Input::default();
    TextInput::default().draw(&mut p, &mut m, &i, r, &t, "Search", true, 13.0);
    let caret = m.caret.unwrap();
    assert_eq!(caret.x, r.x);
    assert!(p.text_pos("Search").unwrap().0 > caret.right());
}

/// The fade of a list with whole rows ends below the text of its last row.
#[test]
fn a_row_of_two_lines_stays_readable_at_the_edge() {
    let mut p = Recorder::default();
    let view = Rect::new(0.0, 0.0, 300.0, 100.0);
    row_fade(&mut p, view, true, Rgba([1.0; 4]));
    let top = p.ops.iter().filter_map(|o| match o {
        Op::Rect(r, ..) => Some(r.y),
        _ => None,
    });
    assert_eq!(top.fold(f32::MAX, f32::min), 94.0);
}

/// One accent: the caret, what is selected in a field, the number of what needs the user, and the
/// one button that goes on. A switch, a bar or a link in it would look like a warning.
#[test]
fn the_accent_stays_rare() {
    for mut s in crate::chrome::surfaces::all() {
        // A colour nothing else has (in many themes failures are as red as the accent), and too
        // light for white words, so that lines and fills can be told apart.
        s.state.theme.ui.accent = "#0e8b9b".into();
        let t = Resolved::from_theme(&s.state.theme);
        assert_ne!(t.accent, t.accent_fill);
        let p = s.record(960.0, 620.0);
        let mut buttons = Vec::new();
        for o in &p.ops {
            let (r, c) = match o {
                Op::Rect(r, _, c) => (*r, *c),
                Op::Border(r, _, _, c) | Op::Shadow(r, _, _, c) | Op::Icon(r, _, c) => (*r, *c),
                Op::Text(x, y, _, size, _, c) => (Rect::new(*x, *y, 0.0, *size), *c),
                Op::PushClip(_) | Op::PopClip => continue,
            };
            if c == t.accent {
                assert_eq!(r.w, CARET_W, "{}: {o:?}", s.name);
            } else if c == t.accent_fill && r.y >= 36.0 {
                buttons.push(r);
            }
        }
        assert!(buttons.len() <= 1, "{}: {buttons:?}", s.name);
    }
}

/// Whatever list opens after another, its top stays where it was, and there are two widths.
#[test]
fn lists_open_at_one_place() {
    const LISTS: &[&str] = &[
        "palette", "picker", "history", "context", "agents", "layouts", "fleet", "find-all",
    ];
    for (w, h, top) in [
        (1200.0, 900.0, 100.0),
        (960.0, 620.0, 74.0),
        (440.0, 300.0, 44.0),
    ] {
        let mut seen = 0;
        for s in crate::chrome::surfaces::all() {
            let is_list = LISTS.iter().any(|l| s.name.starts_with(l));
            if !is_list || s.name == "fleet-leave" {
                continue;
            }
            let p = s.record(w, h);
            let panel = p.ops.iter().find_map(|o| match o {
                Op::Shadow(r, rad, _, _) if *rad == RADIUS_LG => Some(*r),
                _ => None,
            });
            let r = panel.unwrap_or_else(|| panic!("{}: no panel", s.name));
            assert_eq!(r.y, top, "{} at {w}x{h}", s.name);
            let wide = [600.0, 720.0].map(|max: f32| max.min(w - 48.0));
            assert!(wide.contains(&r.w), "{} at {w}x{h}: {r:?}", s.name);
            assert!(r.y + r.h <= h, "{} at {w}x{h}: {r:?}", s.name);
            seen += 1;
        }
        assert!(seen > 20, "{seen}");
    }
}

/// A list without rows is one sentence high, whichever it is, and the sentence starts where the
/// rows and the title do.
#[test]
fn an_empty_list_is_one_sentence_high() {
    const EMPTY: &[&str] = &[
        "palette-none",
        "history-empty",
        "history-loading",
        "activity-empty",
        "agents-empty",
        "fleet-none",
        "layouts-empty",
        "find-all-new",
        "find-all-none",
        "find-all-error",
    ];
    let mut seen = 0;
    for s in crate::chrome::surfaces::all() {
        if !EMPTY.contains(&s.name) {
            continue;
        }
        seen += 1;
        let p = s.record(960.0, 620.0);
        let panel = p.ops.iter().enumerate().find_map(|(i, o)| match o {
            Op::Shadow(r, rad, _, _) if *rad == RADIUS_LG => Some((i, *r)),
            _ => None,
        });
        let (at, panel) = panel.unwrap_or_else(|| panic!("{}: no panel", s.name));
        let ops = &p.ops[at..];
        // Between the line under the header and the next one, or the end of the panel.
        let lines: Vec<f32> = ops
            .iter()
            .filter_map(|o| match o {
                Op::Rect(r, _, _) if r.h == HAIRLINE && r.w == panel.w => Some(r.y),
                _ => None,
            })
            .collect();
        let top = lines[0] + HAIRLINE;
        let end = lines.get(1).copied().unwrap_or(panel.y + panel.h);
        assert_eq!(end - top, EMPTY_H, "{}", s.name);
        let said = ops.iter().find_map(|o| match o {
            Op::Text(x, y, ..) if *y > top && *y < end => Some((*x, *y)),
            _ => None,
        });
        let (x, y) = said.unwrap_or_else(|| panic!("{}: no sentence", s.name));
        assert_eq!(x, panel.x + 16.0, "{}", s.name);
        let middle = y + FONT * 1.3 / 2.0;
        assert!(
            (middle - (top + end) / 2.0).abs() <= 1.0,
            "{}: {middle} in {top}..{end}",
            s.name
        );
    }
    assert_eq!(seen, EMPTY.len());
}

/// On, the switch has the colour of the text, like a ticked box.
#[test]
fn a_switch_that_is_on_has_no_colour_of_its_own() {
    for t in [crate::theme::presets::day(), crate::theme::presets::night()] {
        let t = Resolved::from_theme(&t);
        let mut p = Recorder::default();
        let r = Rect::new(40.0, 40.0, 28.0, 16.0);
        toggle(&mut p, &Input::default(), r, true, &t);
        let fills: Vec<Rgba> = p
            .ops
            .iter()
            .filter_map(|o| match o {
                Op::Rect(_, _, c) => Some(*c),
                _ => None,
            })
            .collect();
        assert_eq!(fills, [t.text, t.surface]);
    }
}

/// Off, the switch is as faint as its row: it has an outline.
#[test]
fn a_switch_that_is_off_has_an_outline() {
    let t = Resolved::from_theme(&crate::theme::presets::day());
    for on in [false, true] {
        let mut p = Recorder::default();
        toggle(
            &mut p,
            &Input::default(),
            Rect::new(0.0, 0.0, 28.0, 16.0),
            on,
            &t,
        );
        let outline = p.ops.iter().any(|o| matches!(o, Op::Border(..)));
        assert_eq!(outline, !on);
    }
}
