//! SGR: renditions, colours (16, 256, direct; `;` and `:` forms), underline styles (`4:x`,
//! SGR 21) and underline colour (58/59), resets (esctest sgr.py plus the ECMA-48 / xterm /
//! kitty extensions).

use lb_term::{CellFlags as F, Color};

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Sgr, Pass, sgr_bold),
        case!(Sgr, Pass, sgr_faint),
        case!(Sgr, Pass, sgr_italic),
        case!(Sgr, Pass, sgr_underline),
        case!(Sgr, Pass, sgr_inverse),
        case!(Sgr, Pass, sgr_invisible),
        case!(Sgr, Pass, sgr_crossed_out),
        case!(
            Sgr,
            Unsupported("blink (SGR 5/6) is accepted and not drawn; no cell flag"),
            sgr_blink_ignored
        ),
        case!(Sgr, Pass, sgr_22_clears_bold_and_faint),
        case!(Sgr, Pass, sgr_23_24_27_28_29_cancel),
        case!(Sgr, Pass, sgr_0_and_empty_reset_everything),
        case!(Sgr, Pass, sgr_multiple_params_in_one),
        case!(Sgr, Pass, sgr_21_is_double_underline),
        case!(Sgr, Pass, sgr_underline_styles_colon),
        case!(Sgr, Pass, sgr_4_0_cancels_underline),
        case!(Sgr, Pass, sgr_underline_styles_replace_each_other),
        case!(Sgr, Pass, sgr_24_cancels_styled_underline),
        case!(Sgr, Pass, sgr_ansi_fg_bg),
        case!(Sgr, Pass, sgr_bright_fg_bg),
        case!(Sgr, Pass, sgr_39_49_default_colors),
        case!(Sgr, Pass, sgr_256_semicolon),
        case!(Sgr, Pass, sgr_256_colon),
        case!(Sgr, Pass, sgr_direct_semicolon),
        case!(Sgr, Pass, sgr_direct_colon_with_colorspace),
        case!(Sgr, Pass, sgr_direct_colon_without_colorspace),
        case!(Sgr, Pass, sgr_bad_color_values_ignored),
        case!(Sgr, Pass, sgr_58_underline_color_256),
        case!(Sgr, Pass, sgr_58_underline_color_direct),
        case!(Sgr, Pass, sgr_58_colon_forms),
        case!(Sgr, Pass, sgr_59_resets_underline_color),
        case!(Sgr, Pass, sgr_0_resets_underline_color),
        case!(Sgr, Pass, sgr_58_does_not_change_fg),
        case!(
            Sgr,
            Unsupported("overline (SGR 53/55) has no cell flag: accepted and ignored"),
            sgr_overline_ignored
        ),
        case!(
            Sgr,
            Unsupported("fonts (SGR 10-20) and ideograms (60-65) are ignored"),
            sgr_fonts_and_ideograms_ignored
        ),
        case!(Sgr, Pass, sgr_attributes_survive_cursor_motion),
        case!(Sgr, Pass, sgr_bce_uses_current_bg),
        case!(Sgr, Pass, sgr_unknown_params_skip_only_themselves),
        case!(Sgr, Pass, sgr_many_params_do_not_panic),
    ]
}

fn pen(t: &mut Vt, seq: &str) -> lb_term::CellView {
    t.w(cup(1, 1)).w(sgr("0")).w(seq).w("x");
    t.cell(1, 1)
}

fn sgr_bold() {
    let mut t = Vt::new();
    assert!(pen(&mut t, &sgr("1")).flags.contains(F::BOLD));
}

fn sgr_faint() {
    let mut t = Vt::new();
    assert!(pen(&mut t, &sgr("2")).flags.contains(F::DIM));
}

fn sgr_italic() {
    let mut t = Vt::new();
    assert!(pen(&mut t, &sgr("3")).flags.contains(F::ITALIC));
}

fn sgr_underline() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("4"));
    assert!(c.flags.contains(F::UNDERLINE));
    assert!(!c.flags.contains(F::DOUBLE_UNDERLINE));
}

fn sgr_inverse() {
    let mut t = Vt::new();
    assert!(pen(&mut t, &sgr("7")).flags.contains(F::INVERSE));
}

fn sgr_invisible() {
    let mut t = Vt::new();
    assert!(pen(&mut t, &sgr("8")).flags.contains(F::HIDDEN));
}

fn sgr_crossed_out() {
    let mut t = Vt::new();
    assert!(pen(&mut t, &sgr("9")).flags.contains(F::STRIKEOUT));
}

fn sgr_blink_ignored() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("5;6"));
    assert_eq!(c.c, 'x');
    assert!(c.flags.is_empty(), "{:?}", c.flags);
}

fn sgr_22_clears_bold_and_faint() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("1;2;22"));
    assert!(!c.flags.intersects(F::BOLD | F::DIM));
}

fn sgr_23_24_27_28_29_cancel() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("3;4;7;8;9;23;24;27;28;29"));
    assert!(c.flags.is_empty(), "{:?}", c.flags);
}

fn sgr_0_and_empty_reset_everything() {
    let mut t = Vt::new();
    let c = pen(
        &mut t,
        &format!("{}{}", sgr("1;3;4;7;31;42;58;5;3"), sgr("")),
    );
    assert!(c.flags.is_empty());
    assert_eq!((c.fg, c.bg, c.underline), (Color::Fg, Color::Bg, None));
    let c = pen(&mut t, &format!("{}{}", sgr("1;31"), sgr("0")));
    assert!(c.flags.is_empty());
    assert_eq!(c.fg, Color::Fg);
}

fn sgr_multiple_params_in_one() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("1;3;4;31;42"));
    assert!(c.flags.contains(F::BOLD | F::ITALIC | F::UNDERLINE));
    assert_eq!((c.fg, c.bg), (Color::Indexed(1), Color::Indexed(2)));
}

/// ECMA-48 and xterm: SGR 21 is "doubly underlined" (vte mapped it to "bold off").
fn sgr_21_is_double_underline() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("1;21"));
    assert!(c.flags.contains(F::DOUBLE_UNDERLINE), "{:?}", c.flags);
    assert!(c.flags.contains(F::BOLD), "21 must not cancel bold");
}

fn sgr_underline_styles_colon() {
    let mut t = Vt::new();
    for (p, f) in [
        ("4:1", F::UNDERLINE),
        ("4:2", F::DOUBLE_UNDERLINE),
        ("4:3", F::UNDERCURL),
        ("4:4", F::DOTTED_UNDERLINE),
        ("4:5", F::DASHED_UNDERLINE),
    ] {
        let c = pen(&mut t, &sgr(p));
        assert!(c.flags.contains(f), "{p}: {:?}", c.flags);
    }
}

fn sgr_4_0_cancels_underline() {
    let mut t = Vt::new();
    let c = pen(&mut t, &format!("{}{}", sgr("4:3"), sgr("4:0")));
    assert!(!c.flags.intersects(F::ALL_UNDERLINES), "{:?}", c.flags);
}

fn sgr_underline_styles_replace_each_other() {
    let mut t = Vt::new();
    let c = pen(&mut t, &format!("{}{}", sgr("4:3"), sgr("4:2")));
    assert!(c.flags.contains(F::DOUBLE_UNDERLINE));
    assert!(!c.flags.contains(F::UNDERCURL));
}

fn sgr_24_cancels_styled_underline() {
    let mut t = Vt::new();
    let c = pen(&mut t, &format!("{}{}", sgr("4:4"), sgr("24")));
    assert!(!c.flags.intersects(F::ALL_UNDERLINES));
}

fn sgr_ansi_fg_bg() {
    let mut t = Vt::new();
    for i in 0..8u8 {
        let c = pen(&mut t, &sgr(&format!("{};{}", 30 + i, 40 + i)));
        assert_eq!((c.fg, c.bg), (Color::Indexed(i), Color::Indexed(i)));
    }
}

fn sgr_bright_fg_bg() {
    let mut t = Vt::new();
    for i in 0..8u8 {
        let c = pen(&mut t, &sgr(&format!("{};{}", 90 + i, 100 + i)));
        assert_eq!((c.fg, c.bg), (Color::Indexed(8 + i), Color::Indexed(8 + i)));
    }
}

fn sgr_39_49_default_colors() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("31;42;39;49"));
    assert_eq!((c.fg, c.bg), (Color::Fg, Color::Bg));
}

fn sgr_256_semicolon() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("38;5;200;48;5;17"));
    assert_eq!((c.fg, c.bg), (Color::Indexed(200), Color::Indexed(17)));
}

fn sgr_256_colon() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("38:5:200;48:5:17"));
    assert_eq!((c.fg, c.bg), (Color::Indexed(200), Color::Indexed(17)));
}

fn sgr_direct_semicolon() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("38;2;10;20;30;48;2;40;50;60"));
    assert_eq!(
        (c.fg, c.bg),
        (Color::Rgb(10, 20, 30), Color::Rgb(40, 50, 60))
    );
}

/// ITU T.416 form with the colour-space id: `38:2::r:g:b` and `48:2:id:r:g:b`.
fn sgr_direct_colon_with_colorspace() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("38:2::10:20:30"));
    assert_eq!(c.fg, Color::Rgb(10, 20, 30));
    let c = pen(&mut t, &sgr("48:2:0:1:2:3"));
    assert_eq!(c.bg, Color::Rgb(1, 2, 3));
}

/// The common (non-T.416) colon form `38:2:r:g:b`.
fn sgr_direct_colon_without_colorspace() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("38:2:10:20:30"));
    assert_eq!(c.fg, Color::Rgb(10, 20, 30));
}

/// Out-of-range components drop the colour; earlier attributes still apply.
fn sgr_bad_color_values_ignored() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("31;38;5;300"));
    assert_eq!(c.fg, Color::Indexed(1));
    let c = pen(&mut t, &sgr("1;38:2::999:0:0"));
    assert!(c.flags.contains(F::BOLD));
    assert_eq!(c.fg, Color::Fg);
}

fn sgr_58_underline_color_256() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("4;58;5;196"));
    assert_eq!(c.underline, Some(Color::Indexed(196)));
}

fn sgr_58_underline_color_direct() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("4:3;58;2;255;128;0"));
    assert_eq!(c.underline, Some(Color::Rgb(255, 128, 0)));
    assert!(c.flags.contains(F::UNDERCURL));
}

fn sgr_58_colon_forms() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("58:5:33"));
    assert_eq!(c.underline, Some(Color::Indexed(33)));
    let c = pen(&mut t, &sgr("58:2::1:2:3"));
    assert_eq!(c.underline, Some(Color::Rgb(1, 2, 3)));
}

fn sgr_59_resets_underline_color() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("58;5;3;59"));
    assert_eq!(c.underline, None);
}

fn sgr_0_resets_underline_color() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("58;5;3;0"));
    assert_eq!(c.underline, None);
}

fn sgr_58_does_not_change_fg() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("32;58;5;3"));
    assert_eq!(c.fg, Color::Indexed(2));
}

fn sgr_overline_ignored() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("53;1"));
    assert!(c.flags.contains(F::BOLD));
    let c = pen(&mut t, &sgr("55"));
    assert!(c.flags.is_empty());
}

fn sgr_fonts_and_ideograms_ignored() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("11;20;60;65;1"));
    assert!(c.flags == F::BOLD, "{:?}", c.flags);
    assert_eq!(c.c, 'x');
}

fn sgr_attributes_survive_cursor_motion() {
    let mut t = Vt::new();
    t.w(sgr("1;35")).w(cup(10, 5)).w(LF).w(CR).w("y");
    let c = t.cell(1, 6);
    assert!(c.flags.contains(F::BOLD));
    assert_eq!(c.fg, Color::Indexed(5));
}

/// Background colour erase: EL/ECH fill with the current background.
fn sgr_bce_uses_current_bg() {
    let mut t = Vt::new();
    t.w(sgr("44")).w(cup(1, 2)).w(el(2)).w(cup(3, 3)).w(ech(2));
    assert_eq!(t.bg(80, 2), Color::Indexed(4));
    assert_eq!(t.bg(4, 3), Color::Indexed(4));
    assert_eq!(t.bg(5, 3), Color::Bg);
}

fn sgr_unknown_params_skip_only_themselves() {
    let mut t = Vt::new();
    let c = pen(&mut t, &sgr("1;99;3;77;4"));
    assert!(c.flags.contains(F::BOLD | F::ITALIC | F::UNDERLINE));
}

fn sgr_many_params_do_not_panic() {
    let mut t = Vt::new();
    let p: Vec<String> = (0..200).map(|i| (i % 110).to_string()).collect();
    t.w(sgr(&p.join(";")))
        .w(cup(1, 1))
        .w("x")
        .w(sgr(&"38:2:".repeat(50)))
        .w("y");
    assert_eq!(t.ch(1, 1), 'x');
    assert_eq!(t.ch(2, 1), 'y');
}
