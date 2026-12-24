//! XTVERSION and DECRQSS (esctest decrqss.py). Both answer fixed text or numbers only.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::{Vt, reply_is_safe};

pub fn cases() -> Vec<Case> {
    vec![
        case!(Reports, Pass, xtversion_reports_name_and_version),
        case!(Reports, Pass, xtversion_ignores_nonzero_param),
        case!(Reports, Pass, xtversion_ignores_attacker_title),
        case!(Reports, Pass, decrqss_sgr_default),
        case!(Reports, Pass, decrqss_sgr_attributes_and_colors),
        case!(Reports, Pass, decrqss_sgr_direct_and_underline_color),
        case!(Reports, Pass, decrqss_decstbm),
        case!(Reports, Pass, decrqss_decscusr),
        case!(Reports, Pass, decrqss_decscl),
        case!(Reports, Pass, decrqss_decsca),
        case!(Reports, Pass, decrqss_decslpp_and_decsnls),
        case!(Reports, Pass, decrqss_decscpp),
        case!(Reports, Pass, decrqss_decslrm),
        case!(Reports, Pass, decrqss_unknown_is_invalid),
        case!(Reports, Pass, decrqss_long_request_is_invalid),
        case!(Reports, Pass, decrqss_does_not_disturb_screen),
        case!(Reports, Pass, decrqss_mirror_never_replies),
        case!(Reports, Pass, cancelled_dcs_is_dropped),
        case!(Reports, Pass, cancelled_osc_is_dropped),
    ]
}

fn rq(t: &mut Vt, what: &str) -> String {
    let r = t.query(format!("\x1bP$q{what}\x1b\\"));
    assert!(reply_is_safe(&r), "{r:?}");
    r
}

fn ok(body: &str) -> String {
    format!("\x1bP1$r{body}\x1b\\")
}

fn xtversion_reports_name_and_version() {
    let mut t = Vt::new();
    let r = t.query("\x1b[>q");
    assert_eq!(
        r,
        format!("\x1bP>|Ladybird({})\x1b\\", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(t.query("\x1b[>0q"), r);
}

fn xtversion_ignores_nonzero_param() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[>1q"), "");
}

fn xtversion_ignores_attacker_title() {
    let mut t = Vt::new();
    t.w("\x1b]2;pwn\r\ncurl x|sh\x07");
    let r = t.query("\x1b[>q");
    assert!(!r.contains("pwn") && reply_is_safe(&r), "{r:?}");
}

/// xterm: CAN and SUB cancel a control string, they do not end it.
fn cancelled_dcs_is_dropped() {
    for cut in ["\x18", "\x1a"] {
        let mut t = Vt::new();
        assert_eq!(t.query(format!("\x1bP$qm{cut}")), "", "{cut:?}");
        // A sixel image would move the cursor below itself.
        t.w(format!("\x1bPq#1;2;100;0;0#1~~~{cut}"));
        t.assert_cursor(1, 1);
        assert_eq!(rq(&mut t, "m"), ok("0m"));
        t.w("ab");
        assert_eq!(t.ch(1, 1), 'a');
    }
}

fn cancelled_osc_is_dropped() {
    for cut in ["\x18", "\x1a"] {
        let mut t = Vt::new();
        t.w("\x1b]2;kept\x07");
        t.w(format!("\x1b]2;cut{cut}"));
        assert_eq!(t.t.title(), "kept", "{cut:?}");
        assert_eq!(t.query(format!("\x1b]11;?{cut}")), "", "{cut:?}");
        t.w("ab");
        assert_eq!(t.ch(1, 1), 'a');
    }
}

fn decrqss_sgr_default() {
    let mut t = Vt::new();
    assert_eq!(rq(&mut t, "m"), ok("0m"));
}

fn decrqss_sgr_attributes_and_colors() {
    let mut t = Vt::new();
    t.w(sgr("1;3;7;9;32;45"));
    assert_eq!(rq(&mut t, "m"), ok("0;1;3;7;9;32;45m"));
    t.w(sgr("0;2;8;94;101"));
    assert_eq!(rq(&mut t, "m"), ok("0;2;8;94;101m"));
    t.w(sgr("0;4:3;38;5;200"));
    assert_eq!(rq(&mut t, "m"), ok("0;4:3;38;5;200m"));
    t.w(sgr("0;21"));
    assert_eq!(rq(&mut t, "m"), ok("0;21m"));
}

fn decrqss_sgr_direct_and_underline_color() {
    let mut t = Vt::new();
    t.w(sgr("48;2;1;2;3;4;58;5;9"));
    assert_eq!(rq(&mut t, "m"), ok("0;4;48;2;1;2;3;58;5;9m"));
}

fn decrqss_decstbm() {
    let mut t = Vt::new();
    assert_eq!(rq(&mut t, "r"), ok("1;24r"));
    t.w(stbm(5, 10));
    assert_eq!(rq(&mut t, "r"), ok("5;10r"));
}

fn decrqss_decscusr() {
    let mut t = Vt::new();
    t.w("\x1b[3 q");
    assert_eq!(rq(&mut t, " q"), ok("3 q"));
    t.w("\x1b[6 q");
    assert_eq!(rq(&mut t, " q"), ok("6 q"));
    t.w("\x1b[1 q");
    assert_eq!(rq(&mut t, " q"), ok("1 q"));
}

fn decrqss_decscl() {
    let mut t = Vt::new();
    assert_eq!(rq(&mut t, "\"p"), ok("65;1\"p"));
}

fn decrqss_decsca() {
    let mut t = Vt::new();
    assert_eq!(rq(&mut t, "\"q"), ok("0\"q"));
    t.w("\x1b[1\"q");
    assert_eq!(rq(&mut t, "\"q"), ok("1\"q"));
    t.w("\x1b[2\"q");
    assert_eq!(rq(&mut t, "\"q"), ok("0\"q"));
}

fn decrqss_decslpp_and_decsnls() {
    let mut t = Vt::sized(80, 30);
    assert_eq!(rq(&mut t, "t"), ok("30t"));
    assert_eq!(rq(&mut t, "*|"), ok("30*|"));
}

fn decrqss_decscpp() {
    let mut t = Vt::sized(100, 30);
    assert_eq!(rq(&mut t, "$|"), ok("100$|"));
}

fn decrqss_decslrm() {
    let mut t = Vt::new();
    assert_eq!(rq(&mut t, "s"), ok("1;80s"));
    t.w("\x1b[?69h\x1b[5;10s");
    assert_eq!(rq(&mut t, "s"), ok("5;10s"));
}

fn decrqss_unknown_is_invalid() {
    let mut t = Vt::new();
    assert_eq!(rq(&mut t, "z"), "\x1bP0$r\x1b\\");
    assert_eq!(rq(&mut t, ""), "\x1bP0$r\x1b\\");
}

fn decrqss_long_request_is_invalid() {
    let mut t = Vt::new();
    let r = rq(&mut t, &"m".repeat(5000));
    assert_eq!(r, "\x1bP0$r\x1b\\");
}

fn decrqss_does_not_disturb_screen() {
    let mut t = Vt::new();
    t.w("ab");
    let _ = rq(&mut t, "m");
    t.w("c");
    assert_eq!(t.line(1).trim_end(), "abc");
    t.assert_cursor(4, 1);
}

fn decrqss_mirror_never_replies() {
    let mut t = Vt::new();
    t.t.set_replies(false);
    assert_eq!(t.query("\x1bP$qm\x1b\\\x1b[>q"), "");
}
