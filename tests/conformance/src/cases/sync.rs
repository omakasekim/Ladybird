//! Synchronized output (DEC mode 2026): between `CSI ? 2026 h` and `CSI ? 2026 l` the screen is
//! not presented; lb_term buffers the bytes (as alacritty) and applies them on the end marker or
//! after the 150 ms timeout.

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::Vt;

pub fn cases() -> Vec<Case> {
    vec![
        case!(Sync, Pass, sync_decrqm_reports_supported),
        case!(Sync, Pass, sync_holds_output_until_end),
        case!(Sync, Pass, sync_end_applies_in_order),
        case!(Sync, Pass, sync_timeout_flush_applies),
        case!(Sync, Pass, sync_nested_begin_extends),
        case!(Sync, Pass, sync_replies_wait_for_end),
        case!(Sync, Pass, sync_split_markers_across_writes),
        case!(Sync, Pass, sync_end_without_begin_is_harmless),
        case!(Sync, Pass, sync_ris_inside_update),
        case!(
            Sync,
            Policy(
                "the buffer is bounded: an update that never ends is applied once it reaches alacritty's cap instead of growing memory"
            ),
            sync_large_update_is_bounded
        ),
    ]
}

fn sync_decrqm_reports_supported() {
    let mut t = Vt::new();
    // 2 = recognized and reset: programs use this to detect support.
    assert_eq!(t.decrqm(2026, true), 2);
}

fn sync_holds_output_until_end() {
    let mut t = Vt::new();
    t.w(decset(2026)).w("hello");
    assert!(t.t.in_sync_update());
    assert!(t.t.sync_deadline().is_some());
    assert_eq!(t.line(1).trim_end(), "", "nothing applied yet");
    t.w(decreset(2026));
    assert!(!t.t.in_sync_update());
    assert_eq!(t.line(1).trim_end(), "hello");
}

fn sync_end_applies_in_order() {
    let mut t = Vt::new();
    t.w(decset(2026))
        .w("abc")
        .w(cup(1, 1))
        .w("X")
        .w(decreset(2026))
        .w("Y");
    t.assert_rect(1, 1, 4, 1, &["XYc "]);
}

fn sync_timeout_flush_applies() {
    let mut t = Vt::new();
    t.w(decset(2026)).w("late");
    t.flush_sync();
    assert!(!t.t.in_sync_update());
    assert_eq!(t.line(1).trim_end(), "late");
}

fn sync_nested_begin_extends() {
    let mut t = Vt::new();
    t.w(decset(2026)).w("a").w(decset(2026)).w("b");
    assert!(t.t.in_sync_update());
    t.w(decreset(2026));
    assert!(!t.t.in_sync_update());
    assert_eq!(t.line(1).trim_end(), "ab");
}

/// A query inside the update is answered when the update is applied, in order.
fn sync_replies_wait_for_end() {
    let mut t = Vt::new();
    let r = t.query(format!("{}{}\x1b[6n", decset(2026), cup(3, 2)));
    assert_eq!(r, "", "no reply while buffered");
    t.w(decreset(2026));
    assert_eq!(t.read(), "\x1b[2;3R");
}

fn sync_split_markers_across_writes() {
    let mut t = Vt::new();
    t.w("\x1b[?20").w("26h").w("x").w("\x1b[?2").w("026l");
    assert!(!t.t.in_sync_update());
    assert_eq!(t.line(1).trim_end(), "x");
}

fn sync_end_without_begin_is_harmless() {
    let mut t = Vt::new();
    t.w(decreset(2026)).w("ok");
    assert!(!t.t.in_sync_update());
    assert_eq!(t.line(1).trim_end(), "ok");
}

fn sync_ris_inside_update() {
    let mut t = Vt::new();
    t.w("junk")
        .w(decset(2026))
        .w(RIS)
        .w("new")
        .w(decreset(2026));
    assert_eq!(t.line(1).trim_end(), "new");
    assert!(!t.t.in_sync_update());
}

fn sync_large_update_is_bounded() {
    let mut t = Vt::sized(80, 24);
    t.w(decset(2026));
    let chunk = "y".repeat(64 * 1024);
    for _ in 0..64 {
        t.w(&chunk);
    }
    // 4 MiB written without an end marker: what passed the cap has been applied.
    assert!(t.line(24).contains('y'), "data past the cap was applied");
}
