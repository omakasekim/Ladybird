//! Round trips through a real kernel PTY (`crate::pty::PtyLoop`): the program writes queries to
//! the slave, the terminal thread answers on the master, and the program reads the answers.

use std::time::Duration;

use crate::case;
use crate::pty::PtyLoop;
use crate::suite::{Case, Expect::*};

pub fn cases() -> Vec<Case> {
    vec![
        case!(Pty, Pass, pty_da1_round_trip),
        case!(Pty, Pass, pty_da2_round_trip),
        case!(Pty, Pass, pty_dsr_and_cpr_round_trip),
        case!(Pty, Pass, pty_decrqm_round_trip),
        case!(Pty, Pass, pty_xtversion_round_trip),
        case!(Pty, Pass, pty_kitty_flags_round_trip),
        case!(Pty, Pass, pty_osc11_round_trip),
        case!(Pty, Pass, pty_decrqss_round_trip),
        case!(Pty, Pass, pty_text_area_size_round_trip),
        case!(Pty, Pass, pty_many_queries_answer_in_order),
        case!(Pty, Pass, pty_screen_after_fence),
        case!(
            Pty,
            Policy("title report (CSI 21 t) is never answered"),
            pty_title_report_silent
        ),
    ]
}

fn pty() -> PtyLoop {
    PtyLoop::spawn(80, 24).expect("openpty")
}

fn pty_da1_round_trip() {
    let mut p = pty();
    assert_eq!(p.query("\x1b[c", "c"), "\x1b[?62;4;22c");
}

fn pty_da2_round_trip() {
    let mut p = pty();
    let r = p.query("\x1b[>c", "c");
    assert!(r.starts_with("\x1b[>0;") && r.ends_with(";1c"), "{r:?}");
}

fn pty_dsr_and_cpr_round_trip() {
    let mut p = pty();
    assert_eq!(p.query("\x1b[5n", "n"), "\x1b[0n");
    assert_eq!(p.query("\x1b[7;11H\x1b[6n", "R"), "\x1b[7;11R");
    assert_eq!(p.query("\x1b[?6n", "R"), "\x1b[?7;11;1R");
}

fn pty_decrqm_round_trip() {
    let mut p = pty();
    assert_eq!(p.query("\x1b[?2004$p", "y"), "\x1b[?2004;2$y");
    assert_eq!(p.query("\x1b[?2004h\x1b[?2004$p", "y"), "\x1b[?2004;1$y");
    assert_eq!(p.query("\x1b[4$p", "y"), "\x1b[4;2$y");
}

fn pty_xtversion_round_trip() {
    let mut p = pty();
    let r = p.query("\x1b[>q", "\x1b\\");
    assert!(r.starts_with("\x1bP>|Ladybird("), "{r:?}");
}

fn pty_kitty_flags_round_trip() {
    let mut p = pty();
    assert_eq!(p.query("\x1b[>5u\x1b[?u", "u"), "\x1b[?5u");
}

fn pty_osc11_round_trip() {
    let mut p = pty();
    let r = p.query("\x1b]11;?\x1b\\", "\x1b\\");
    assert!(
        r.starts_with("\x1b]11;rgb:") && r.len() == "\x1b]11;rgb:0000/0000/0000\x1b\\".len(),
        "{r:?}"
    );
}

fn pty_decrqss_round_trip() {
    let mut p = pty();
    assert_eq!(
        p.query("\x1b[1;31m\x1bP$qm\x1b\\", "\x1b\\"),
        "\x1bP1$r0;1;31m\x1b\\"
    );
    assert_eq!(
        p.query("\x1b[3;20r\x1bP$qr\x1b\\", "\x1b\\"),
        "\x1bP1$r3;20r\x1b\\"
    );
}

fn pty_text_area_size_round_trip() {
    let mut p = pty();
    assert_eq!(p.query("\x1b[18t", "t"), "\x1b[8;24;80t");
}

fn pty_many_queries_answer_in_order() {
    let mut p = pty();
    p.write("\x1b[5n\x1b[c\x1b[3;4H\x1b[6n\x1b[?2026$p\x1b[5n");
    let r = p.read_until(
        |b| b.ends_with(b"\x1b[0n") && b.len() > 4,
        Duration::from_secs(5),
    );
    let r = String::from_utf8_lossy(&r);
    assert_eq!(r, "\x1b[0n\x1b[?62;4;22c\x1b[3;4R\x1b[?2026;2$y\x1b[0n");
}

fn pty_screen_after_fence() {
    let mut p = pty();
    p.write("hello\r\n\x1b[1mworld");
    p.fence();
    let (l1, l2, bold) = p.with_term(|t| {
        (
            t.row_text(0),
            t.row_text(1),
            t.row(1)
                .next()
                .is_some_and(|c| c.flags.contains(lb_term::CellFlags::BOLD)),
        )
    });
    assert_eq!((l1.as_str(), l2.as_str(), bold), ("hello", "world", true));
}

fn pty_title_report_silent() {
    let mut p = pty();
    p.write("\x1b]2;pwn\x07\x1b[21t\x1b[5n");
    let r = p.read_until(|b| b.ends_with(b"\x1b[0n"), Duration::from_secs(5));
    assert_eq!(r, b"\x1b[0n");
}
