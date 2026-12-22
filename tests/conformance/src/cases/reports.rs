//! Device reports: DA1 / DA2 / DA3, DECID, DSR 5, CPR, DECXCPR and the DEC-private DSR family
//! (esctest da, da2, decid, decdsr).
//!
//! XTVERSION and DECRQSS live with the conformance agent's own cases, not here. Every reply
//! checked here must also pass [`reply_is_safe`] (docs/SECURITY.md "Terminal replies").

use crate::case;
use crate::esc::*;
use crate::suite::{Case, Expect::*};
use crate::vt::{Vt, parse_cpr, reply_is_safe};

pub fn cases() -> Vec<Case> {
    vec![
        case!(Reports, Pass, da_no_parameter),
        case!(Reports, Pass, da_0),
        case!(Reports, Pass, da_advertises_vt220_sixel_and_colour),
        case!(Reports, Pass, da_nonzero_parameter_is_ignored),
        case!(Reports, Pass, da_repeated_queries_each_answer),
        case!(Reports, Pass, da_answers_on_alt_screen),
        case!(Reports, Pass, da_leaves_screen_and_cursor_alone),
        case!(Reports, Pass, da2_no_parameter),
        case!(Reports, Pass, da2_0),
        case!(Reports, Pass, da2_nonzero_parameter_is_ignored),
        case!(
            Reports,
            Unsupported(
                "DA3 (`CSI = c`, DECRPTUI unit id) is not answered: there is no unit id to report"
            ),
            da3_not_answered
        ),
        case!(Reports, Pass, decid_basic),
        case!(Reports, Pass, decid_equals_da),
        case!(
            Reports,
            Unsupported("8-bit controls (S8C1T) are not implemented: replies stay 7-bit"),
            decid_8bit_reply_stays_7bit
        ),
        case!(Reports, Pass, dsr_status_ok),
        case!(Reports, Pass, dsr_unknown_code_not_answered),
        case!(Reports, Pass, dsr_cpr_basic),
        case!(Reports, Pass, dsr_cpr_home),
        case!(Reports, Pass, dsr_cpr_bottom_right),
        case!(Reports, Pass, dsr_cpr_with_pending_wrap_reports_last_column),
        case!(Reports, Pass, dsr_cpr_after_wide_char),
        case!(Reports, Pass, dsr_cpr_on_alt_screen),
        case!(
            Reports,
            Pass,
            dsr_cpr_with_scroll_region_without_decom_is_absolute
        ),
        case!(Reports, Pass, dsr_cpr_in_origin_mode_is_relative_to_margin),
        case!(Reports, Pass, dsr_replies_keep_order),
        case!(Reports, Pass, decdsr_decxcpr),
        case!(Reports, Pass, decdsr_decxcpr_in_origin_mode),
        case!(Reports, Pass, decdsr_printer_port),
        case!(Reports, Pass, decdsr_udk_locked),
        case!(Reports, Pass, decdsr_keyboard),
        case!(Reports, Pass, decdsr_dec_locator_status),
        case!(Reports, Pass, decdsr_xterm_locator_status),
        case!(Reports, Pass, decdsr_locator_type),
        case!(Reports, Pass, decdsr_decmsr),
        case!(
            Reports,
            KnownFail(
                "DECCKSR answers with Pid 1 whatever was asked: the ('n', [b'?']) arm in crates/lb-term/src/vt/ansi.rs passes only the first parameter to dec_device_status, and xterm.rs hard-codes DCS 1 ! ~ 0000 ST; xterm echoes the request id"
            ),
            decdsr_deccksr
        ),
        case!(Reports, Pass, decdsr_data_integrity),
        case!(Reports, Pass, decdsr_multiple_session_status),
        case!(
            Reports,
            Policy(
                "GUI mirror terminals (set_replies(false)) never answer, so only the server's terminal types replies into the pane (docs/SECURITY.md)"
            ),
            reports_mirror_terminal_never_replies
        ),
    ]
}

// ---- helpers ----------------------------------------------------------------------------

/// Parse `CSI <prefix> p1 ; p2 ... <fin>` into its numeric parameters.
#[track_caller]
fn csi_params(r: &str, prefix: &str, fin: &str) -> Vec<u32> {
    assert!(reply_is_safe(r), "unsafe reply {r:?}");
    let body = r
        .strip_prefix("\x1b[")
        .and_then(|s| s.strip_prefix(prefix))
        .and_then(|s| s.strip_suffix(fin))
        .unwrap_or_else(|| panic!("reply {r:?} is not CSI {prefix} ... {fin}"));
    body.split(';')
        .map(|p| {
            p.parse()
                .unwrap_or_else(|_| panic!("non-numeric parameter {p:?} in {r:?}"))
        })
        .collect()
}

/// A DA1 reply: `CSI ? Pp ; Ps... c` with a known operating level.
#[track_caller]
fn assert_da1(r: &str) -> Vec<u32> {
    let p = csi_params(r, "?", "c");
    assert!(!p.is_empty(), "empty DA1 {r:?}");
    assert!(
        matches!(p[0], 1 | 6 | 62..=65),
        "DA1 operating level {} in {r:?}",
        p[0]
    );
    p
}

#[track_caller]
fn assert_da2(r: &str) {
    let p = csi_params(r, ">", "c");
    assert_eq!(p.len(), 3, "DA2 has Pp;Pv;Pc: {r:?}");
}

/// The reply is either missing (not implemented) or a safe reply accepted by `ok`.
#[track_caller]
fn none_or(r: &str, ok: impl Fn(&str) -> bool) {
    assert!(reply_is_safe(r), "unsafe reply {r:?}");
    assert!(r.is_empty() || ok(r), "unexpected reply {r:?}");
}

// ---- DA1 / DA2 / DA3 / DECID ------------------------------------------------------------

fn da_no_parameter() {
    let mut t = Vt::new();
    let r = t.query("\x1b[c");
    assert_da1(&r);
}

fn da_0() {
    let mut t = Vt::new();
    let a = t.query("\x1b[c");
    let b = t.query("\x1b[0c");
    assert_da1(&b);
    assert_eq!(a, b, "CSI 0 c answers like CSI c");
}

/// lb_term's DA1 is VT220 (62) with sixel (4) and ANSI colour (22).
fn da_advertises_vt220_sixel_and_colour() {
    let mut t = Vt::new();
    let p = assert_da1(&t.query("\x1b[c"));
    assert_eq!(p[0], 62);
    assert!(p.contains(&4), "sixel advertised: {p:?}");
    assert!(p.contains(&22), "ANSI colour advertised: {p:?}");
}

fn da_nonzero_parameter_is_ignored() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[1c"), "");
}

fn da_repeated_queries_each_answer() {
    let mut t = Vt::new();
    let one = t.query("\x1b[c");
    let two = t.query("\x1b[c\x1b[c");
    assert_eq!(two, format!("{one}{one}"));
}

fn da_answers_on_alt_screen() {
    let mut t = Vt::new();
    t.w(decset(1049));
    assert_da1(&t.query("\x1b[c"));
}

fn da_leaves_screen_and_cursor_alone() {
    let mut t = Vt::new();
    t.w("abc").w(cup(5, 6));
    t.query("\x1b[c\x1b[>c");
    t.assert_cursor(5, 6);
    t.assert_rect(1, 1, 4, 1, &["abc "]);
}

fn da2_no_parameter() {
    let mut t = Vt::new();
    assert_da2(&t.query("\x1b[>c"));
}

fn da2_0() {
    let mut t = Vt::new();
    let a = t.query("\x1b[>c");
    let b = t.query("\x1b[>0c");
    assert_da2(&b);
    assert_eq!(a, b);
}

fn da2_nonzero_parameter_is_ignored() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[>1c"), "");
}

fn da3_not_answered() {
    let mut t = Vt::new();
    // xterm (VT400+) answers DCS ! | <8 hex digits> ST.
    let r = t.query("\x1b[=c");
    none_or(&r, |r| {
        r.strip_prefix("\x1bP!|")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .is_some_and(|h| h.len() == 8 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    });
    assert_eq!(r, "");
}

fn decid_basic() {
    let mut t = Vt::new();
    assert_da1(&t.query("\x1bZ"));
}

fn decid_equals_da() {
    let mut t = Vt::new();
    let a = t.query("\x1b[c");
    assert_eq!(t.query("\x1bZ"), a);
}

fn decid_8bit_reply_stays_7bit() {
    let mut t = Vt::new();
    // S8C1T, then DECID, then S7C1T.
    let r = t.query("\x1b G\x1bZ\x1b F");
    assert!(r.starts_with("\x1b[?"), "7-bit CSI reply: {r:?}");
    assert_da1(&r);
}

// ---- DSR / CPR --------------------------------------------------------------------------

fn dsr_status_ok() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[5n"), "\x1b[0n");
}

fn dsr_unknown_code_not_answered() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[99n"), "");
    assert_eq!(t.query("\x1b[0n"), "");
}

fn dsr_cpr_basic() {
    let mut t = Vt::new();
    t.w(cup(5, 6));
    let r = t.query("\x1b[6n");
    assert!(reply_is_safe(&r));
    assert_eq!(r, "\x1b[6;5R", "row first, then column");
}

fn dsr_cpr_home() {
    let mut t = Vt::new();
    assert_eq!(t.query("\x1b[6n"), "\x1b[1;1R");
}

fn dsr_cpr_bottom_right() {
    let mut t = Vt::new();
    t.w(cup(999, 999));
    assert_eq!(t.query("\x1b[6n"), "\x1b[24;80R");
}

/// After printing in the last column the cursor still reports that column.
fn dsr_cpr_with_pending_wrap_reports_last_column() {
    let mut t = Vt::new();
    t.w(cup(80, 3)).w("x");
    assert!(t.pending_wrap());
    assert_eq!(t.cpr(), (80, 3));
}

fn dsr_cpr_after_wide_char() {
    let mut t = Vt::new();
    t.w(cup(1, 2)).w("\u{4e2d}");
    assert_eq!(t.cpr(), (3, 2));
}

fn dsr_cpr_on_alt_screen() {
    let mut t = Vt::new();
    t.w(decset(1049)).w(cup(7, 8));
    assert_eq!(t.cpr(), (7, 8));
}

fn dsr_cpr_with_scroll_region_without_decom_is_absolute() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(cup(3, 7));
    assert_eq!(t.cpr(), (3, 7));
}

/// xterm: with DECOM set, CPR's row is counted from the top margin.
fn dsr_cpr_in_origin_mode_is_relative_to_margin() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(3, 2));
    assert_eq!(t.cursor(), (3, 6), "grid position");
    let r = t.query("\x1b[6n");
    assert_eq!(parse_cpr(&r), Some((3, 2)), "CPR {r:?}");
}

/// Replies come back in the order the queries were written (DA1 is queued separately from
/// the DSR replies internally).
fn dsr_replies_keep_order() {
    let mut t = Vt::new();
    let da = t.query("\x1b[c");
    t.w(cup(2, 3));
    let r = t.query("\x1b[5n\x1b[c\x1b[6n\x1b[c");
    assert_eq!(r, format!("\x1b[0n{da}\x1b[3;2R{da}"));
}

// ---- DECDSR (CSI ? Ps n) ----------------------------------------------------------------

/// DECXCPR: `CSI ? row ; col ; page R` (xterm, VT level 4).
fn decdsr_decxcpr() {
    let mut t = Vt::new();
    t.w(cup(5, 6));
    let r = t.query("\x1b[?6n");
    assert_eq!(csi_params(&r, "?", "R"), vec![6, 5, 1]);
}

fn decdsr_decxcpr_in_origin_mode() {
    let mut t = Vt::new();
    t.w(stbm(5, 10)).w(decset(DECOM)).w(cup(3, 2));
    let r = t.query("\x1b[?6n");
    assert_eq!(csi_params(&r, "?", "R"), vec![2, 3, 1]);
}

fn decdsr_printer_port() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?15n");
    let p = csi_params(&r, "?", "n");
    assert_eq!(p.len(), 1, "{r:?}");
    assert!([10, 11, 13, 18, 19].contains(&p[0]), "{r:?}");
}

fn decdsr_udk_locked() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?25n");
    let p = csi_params(&r, "?", "n");
    assert_eq!(p.len(), 1, "{r:?}");
    assert!([20, 21].contains(&p[0]), "{r:?}");
}

/// VT level 4: `CSI ? 27 ; dialect ; status ; type n`.
fn decdsr_keyboard() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?26n");
    let p = csi_params(&r, "?", "n");
    assert_eq!(p.len(), 4, "{r:?}");
    assert_eq!(p[0], 27);
    let dialects = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 22, 28, 29, 30, 31,
        33, 35, 36, 38, 39, 40,
    ];
    assert!(dialects.contains(&p[1]), "dialect {r:?}");
    assert!([0, 3, 8].contains(&p[2]), "status {r:?}");
    assert!([0, 1, 4, 5].contains(&p[3]), "type {r:?}");
}

#[track_caller]
fn locator_status(code: u32) {
    let mut t = Vt::new();
    let r = t.query(format!("\x1b[?{code}n"));
    let p = csi_params(&r, "?", "n");
    assert_eq!(p.len(), 1, "{r:?}");
    assert!([50, 53, 55].contains(&p[0]), "{r:?}");
}

fn decdsr_dec_locator_status() {
    locator_status(55);
}

fn decdsr_xterm_locator_status() {
    locator_status(53);
}

fn decdsr_locator_type() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?56n");
    let p = csi_params(&r, "?", "n");
    assert_eq!(p[0], 57, "{r:?}");
    assert!([0, 1, 2].contains(&p[1]), "{r:?}");
}

/// DECMSR: no macro space, `CSI 0 * {`.
fn decdsr_decmsr() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?62n");
    assert_eq!(csi_params(&r, "", "*{"), vec![0]);
}

/// DECCKSR: `DCS Pid ! ~ checksum ST`, echoing the request id.
fn decdsr_deccksr() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?63;123n");
    assert!(reply_is_safe(&r));
    assert_eq!(r, "\x1bP123!~0000\x1b\\");
}

fn decdsr_data_integrity() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?75n");
    assert_eq!(csi_params(&r, "?", "n"), vec![70]);
}

fn decdsr_multiple_session_status() {
    let mut t = Vt::new();
    let r = t.query("\x1b[?85n");
    let p = csi_params(&r, "?", "n");
    assert_eq!(p.len(), 1, "{r:?}");
    assert!([83, 87].contains(&p[0]), "{r:?}");
}

fn reports_mirror_terminal_never_replies() {
    let mut t = Vt::new();
    t.t.set_replies(false);
    let r = t.query("\x1b[c\x1b[>c\x1bZ\x1b[5n\x1b[6n\x1b[?6n\x1b[4$p\x1b[?25$p");
    assert_eq!(r, "");
}
