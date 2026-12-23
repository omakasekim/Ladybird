//! xterm conformance fixes on top of `alacritty_terminal` (owned by the conformance agent; see
//! docs/conformance.md and tests/conformance).
//!
//! `Counting` (the handler wrapper) calls into here where alacritty 0.26 differs from xterm:
//! - CUU/CUD/CNL/CPL stop at the scroll margins when the cursor is inside them, and do not
//!   re-apply the origin offset in DECOM (alacritty moved the cursor *down* on CUU in DECOM);
//! - CHA/HPA keep the row in DECOM (same offset bug);
//! - CPR is relative to the top margin in DECOM;
//! - DECSC/DECRC also save and restore DECOM, per screen;
//! - SGR 21 is double underline (ECMA-48, xterm), not "bold off";
//! - modes 47, 1047 (alternate screen without cursor save), 1048 (save/restore cursor) and
//!   1016 (SGR-pixel mouse) are implemented, and DECRQM reports them;
//! - DECSTR soft reset, XTVERSION, DECRQSS, DECXCPR and the fixed-answer DEC DSRs;
//! - SS2/SS3 single shifts;
//! - bidi modes (bidi agent): BDSM `CSI 8 h/l`, SCP `CSI Ps SP k`, DECSET 2500/2501, with
//!   DECRQM.
//!
//! Every reply here is fixed text or numbers (docs/SECURITY.md "Terminal replies").

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, Color, CursorShape, Handler, KeyboardModes, KeyboardModesApplyBehavior,
    LineClearMode, NamedColor, NamedPrivateMode, PrivateMode, StandardCharset, TabulationClearMode,
};

use crate::counting::Counting;

/// State alacritty has no place for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct State {
    /// DECOM saved by DECSC, per screen (0 = primary, 1 = alternate).
    pub saved_origin: [bool; 2],
    /// SGR-pixel mouse coordinates (mode 1016) instead of cells.
    pub sgr_pixels: bool,
    /// The alternate screen was entered with 47/1047 (no cursor save): the primary screen's
    /// saved cursor from before, to put back on exit (alacritty's swap overwrites it).
    pub alt_saved: Option<alacritty_terminal::grid::Cursor<Cell>>,
    /// Pending SS2/SS3: the next printed char uses this charset slot.
    pub single_shift: Option<CharsetIndex>,
    /// DECRQSS (`DCS $ q`) being collected: the request bytes (at most 4).
    pub rqss: Option<([u8; 4], u8)>,
    /// Kitty keyboard stack per screen, newest last (alacritty's is private).
    pub kbd: [Vec<u8>; 2],
    /// GL shift state (SI/SO/LS2/LS3) saved by DECSC, per screen. alacritty's cursor keeps
    /// the G0-G3 designations but not which one is active.
    pub saved_gl: [CharsetIndex; 2],
    /// DECSC was used on the alternate screen: its saved cursor survives leaving it.
    pub alt_decsc: bool,
    /// Inside `insert_input` (IRM printing), to call the plain `input` once.
    pub irm_busy: bool,
    /// BDSM (ANSI mode 8), SCP, DECSET 2500/2501 (bidi.rs; bidi agent).
    pub bidi: crate::bidi::BidiMode,
}

#[inline]
fn origin(h: &Counting<'_>) -> bool {
    h.term.mode().contains(TermMode::ORIGIN)
}

#[inline]
fn screen(h: &Counting<'_>) -> usize {
    usize::from(h.term.mode().contains(TermMode::ALT_SCREEN))
}

/// CUU/CPL (`up`) and CUD/CNL: a cursor inside the scroll region stops at its margin, one
/// outside it at the screen edge. `cr` also moves to column 1 (CNL/CPL).
pub(crate) fn vertical(h: &mut Counting<'_>, up: bool, n: usize, cr: bool) {
    let rows = h.term.screen_lines();
    let region = h.mode.scroll_region.clone();
    let g = h.term.grid_mut();
    let cur = g.cursor.point.line.0.max(0) as usize;
    let n = n.max(1);
    let new = if up {
        let lo = if cur >= region.start { region.start } else { 0 };
        cur.saturating_sub(n).max(lo)
    } else {
        let hi = if cur < region.end {
            region.end.saturating_sub(1)
        } else {
            rows - 1
        };
        cur.saturating_add(n).min(hi)
    };
    g.cursor.point.line = Line(new as i32);
    if cr {
        g.cursor.point.column = Column(0);
    }
    g.cursor.input_needs_wrap = false;
}

/// CHA/HPA: column only (alacritty's `goto_col` re-applies the DECOM row offset).
pub(crate) fn goto_col(h: &mut Counting<'_>, col: usize) {
    let last = h.term.columns() - 1;
    let g = h.term.grid_mut();
    g.cursor.point.column = Column(col.min(last));
    g.cursor.input_needs_wrap = false;
}

/// DSR. Returns false when alacritty should answer.
pub(crate) fn device_status(h: &mut Counting<'_>, arg: usize) -> bool {
    if arg != 6 || !origin(h) {
        return false;
    }
    let p = h.term.grid().cursor.point;
    let row = p.line.0 - h.mode.scroll_region.start as i32 + 1;
    h.gfx
        .reply(format!("\x1b[{};{}R", row.max(1), p.column.0 + 1));
    true
}

/// `CSI ? Ps n`: DECXCPR and the DEC status reports xterm answers with fixed text.
pub(crate) fn dec_device_status(h: &mut Counting<'_>, arg: u16) {
    let r = match arg {
        6 => {
            let p = h.term.grid().cursor.point;
            let top = if origin(h) {
                h.mode.scroll_region.start as i32
            } else {
                0
            };
            format!(
                "\x1b[?{};{};1R",
                (p.line.0 - top + 1).max(1),
                p.column.0 + 1
            )
        }
        // Printer: none.
        15 => "\x1b[?13n".to_owned(),
        // User-defined keys: locked (there are none to program).
        25 => "\x1b[?21n".to_owned(),
        // Keyboard: North American, ready, LK201-style.
        26 => "\x1b[?27;1;0;0n".to_owned(),
        // Locator (DEC and xterm forms): none.
        53 | 55 => "\x1b[?50n".to_owned(),
        56 => "\x1b[?57;0n".to_owned(),
        // Macro space: 0 bytes.
        62 => "\x1b[0*{".to_owned(),
        // Memory checksum of macro space (DECCKSR), with the request id.
        63 => "\x1bP1!~0000\x1b\\".to_owned(),
        // Data integrity: no errors.
        75 => "\x1b[?70n".to_owned(),
        // Multiple sessions: not configured.
        85 => "\x1b[?83n".to_owned(),
        _ => return,
    };
    h.gfx.reply(r);
}

/// DECSC / SCOSC.
pub(crate) fn save_cursor(h: &mut Counting<'_>) {
    let s = screen(h);
    h.mode.xt.saved_origin[s] = origin(h);
    h.mode.xt.saved_gl[s] = h.mode.active_charset;
    h.mode.xt.alt_decsc |= s == 1;
    h.term.save_cursor_position();
}

/// DECRC / SCORC: DECOM first (setting it homes the cursor), then the cursor.
pub(crate) fn restore_cursor(h: &mut Counting<'_>) {
    let want = h.mode.xt.saved_origin[screen(h)];
    set_origin(h, want);
    h.term.restore_cursor_position();
    let gl = h.mode.xt.saved_gl[screen(h)];
    h.set_active_charset(gl);
}

fn set_origin(h: &mut Counting<'_>, on: bool) {
    if on == origin(h) {
        return;
    }
    let m = PrivateMode::Named(NamedPrivateMode::Origin);
    if on {
        h.term.set_private_mode(m);
    } else {
        h.term.unset_private_mode(m);
    }
}

/// SGR attributes vte maps differently from xterm.
#[inline]
pub(crate) fn attr(a: Attr) -> Attr {
    match a {
        // vte maps only SGR 21 to `CancelBold` (22 is `CancelBoldDim`).
        Attr::CancelBold => Attr::DoubleUnderline,
        a => a,
    }
}

/// DECSET/DECRST of modes alacritty does not know (or needs help with). Returns true when
/// handled here.
pub(crate) fn private_mode(h: &mut Counting<'_>, mode: &PrivateMode, on: bool) -> bool {
    match mode {
        PrivateMode::Unknown(1048) => {
            if on {
                save_cursor(h);
            } else {
                restore_cursor(h);
            }
            true
        }
        PrivateMode::Unknown(47 | 1047) => {
            alt_screen_no_save(h, on);
            true
        }
        // DECSDM: sixel display mode (graphics2; docs/graphics.md).
        PrivateMode::Unknown(80) => {
            h.gfx.sixel_display = on;
            true
        }
        // DECOM reset homes the cursor as set does (alacritty only cleared the flag).
        PrivateMode::Named(NamedPrivateMode::Origin) if !on => {
            h.term.unset_private_mode(*mode);
            let g = h.term.grid_mut();
            g.cursor.point = alacritty_terminal::index::Point::new(Line(0), Column(0));
            g.cursor.input_needs_wrap = false;
            true
        }
        // DECAWM reset also drops a pending wrap (DEC STD 070 "last column flag").
        PrivateMode::Named(NamedPrivateMode::LineWrap) if !on => {
            h.term.unset_private_mode(*mode);
            h.term.grid_mut().cursor.input_needs_wrap = false;
            true
        }
        // DECCOLM: xterm ignores it unless 132-column switching is allowed (`c132`, off by
        // default); the pane size belongs to the window. alacritty cleared the screen.
        PrivateMode::Named(NamedPrivateMode::ColumnMode) => true,
        PrivateMode::Unknown(1016) => {
            if on {
                // One extended-coordinates mode at a time, as in xterm.
                h.term
                    .unset_private_mode(PrivateMode::Named(NamedPrivateMode::SgrMouse));
                h.term
                    .unset_private_mode(PrivateMode::Named(NamedPrivateMode::Utf8Mouse));
            }
            h.mode.xt.sgr_pixels = on;
            true
        }
        // Bidi (bidi.rs): box-drawing mirroring and paragraph direction autodetection.
        PrivateMode::Unknown(2500) => {
            h.mode.xt.bidi.box_mirror = on;
            true
        }
        PrivateMode::Unknown(2501) => {
            h.mode.xt.bidi.autodetect = on;
            true
        }
        PrivateMode::Named(NamedPrivateMode::SgrMouse | NamedPrivateMode::Utf8Mouse) => {
            if on {
                h.mode.xt.sgr_pixels = false;
            }
            false
        }
        PrivateMode::Named(NamedPrivateMode::SwapScreenAndSetRestoreCursor) => {
            let alt = screen(h) == 1;
            if on && !alt {
                // 1049 saves the cursor as DECSC does, DECOM included.
                h.mode.xt.saved_origin[0] = origin(h);
                h.mode.xt.alt_saved = None;
            } else if !on && alt {
                if h.mode.xt.alt_saved.is_some() {
                    // Entered with 47/1047: leave the same way.
                    alt_screen_no_save(h, false);
                    return true;
                }
                h.term.unset_private_mode(*mode);
                let want = h.mode.xt.saved_origin[0];
                let p = h.term.grid().cursor.point;
                set_origin(h, want);
                h.term.grid_mut().cursor.point = p;
                return true;
            }
            false
        }
        _ => false,
    }
}

/// 47 / 1047: switch screens without saving the cursor. The cursor (position, pen, charsets)
/// is shared between the screens, as in xterm, and the primary screen's DECSC slot survives.
fn alt_screen_no_save(h: &mut Counting<'_>, on: bool) {
    let alt = screen(h) == 1;
    if on && !alt {
        let saved = h.term.grid().saved_cursor.clone();
        h.term.swap_alt();
        h.mode.xt.alt_saved = Some(saved);
        h.mode.xt.saved_origin[1] = false;
    } else if !on && alt {
        let cursor = h.term.grid().cursor.clone();
        h.term.swap_alt();
        let g = h.term.grid_mut();
        g.cursor = cursor;
        if let Some(saved) = h.mode.xt.alt_saved.take() {
            g.saved_cursor = saved;
        }
    }
}

/// DECRQM for private modes alacritty reports wrongly or not at all. Returns the `Ps` value,
/// or `None` to let alacritty answer.
pub(crate) fn report_private_mode(h: &Counting<'_>, mode: &PrivateMode) -> Option<u8> {
    let set = |b: bool| if b { 1 } else { 2 };
    Some(match mode {
        PrivateMode::Unknown(47 | 1047) => set(screen(h) == 1),
        PrivateMode::Unknown(1048) => 2,
        PrivateMode::Unknown(80) => set(h.gfx.sixel_display),
        PrivateMode::Unknown(1016) => set(h.mode.xt.sgr_pixels),
        PrivateMode::Unknown(2500) => set(h.mode.xt.bidi.box_mirror),
        PrivateMode::Unknown(2501) => set(h.mode.xt.bidi.autodetect),
        // 132-column mode is not offered: the pane size belongs to the window.
        PrivateMode::Named(NamedPrivateMode::ColumnMode) => 4,
        _ => return None,
    })
}

/// ANSI modes handled here: BDSM (mode 8; set = implicit bidi, the default; reset = explicit).
/// Returns true when handled.
pub(crate) fn ansi_mode(
    h: &mut Counting<'_>,
    mode: &alacritty_terminal::vte::ansi::Mode,
    on: bool,
) -> bool {
    match mode {
        alacritty_terminal::vte::ansi::Mode::Unknown(8) => {
            h.mode.xt.bidi.explicit = !on;
            true
        }
        _ => false,
    }
}

/// DECRQM for ANSI modes handled here (`CSI Ps $ p`): the `Ps` value, or `None`.
pub(crate) fn report_ansi_mode(
    h: &Counting<'_>,
    mode: &alacritty_terminal::vte::ansi::Mode,
) -> Option<u8> {
    match mode {
        alacritty_terminal::vte::ansi::Mode::Unknown(8) => {
            Some(if h.mode.xt.bidi.explicit { 2 } else { 1 })
        }
        _ => None,
    }
}

/// SCP (`CSI Ps SP k`): paragraph direction for bidi (bidi.rs). 0 and 1 are left-to-right.
pub(crate) fn set_scp(h: &mut Counting<'_>, path: alacritty_terminal::vte::ansi::ScpCharPath) {
    h.mode.xt.bidi.rtl = matches!(path, alacritty_terminal::vte::ansi::ScpCharPath::RTL);
}

/// DECSTR (`CSI ! p`), xterm's soft reset. The screen and the cursor position stay.
pub(crate) fn soft_reset(h: &mut Counting<'_>) {
    use NamedPrivateMode as N;
    h.term.set_private_mode(PrivateMode::Named(N::ShowCursor));
    h.term
        .unset_mode(alacritty_terminal::vte::ansi::Mode::Named(
            alacritty_terminal::vte::ansi::NamedMode::Insert,
        ));
    set_origin(h, false);
    // xterm turns autowrap on (its resource default), not off as the VT510 manual says.
    h.term.set_private_mode(PrivateMode::Named(N::LineWrap));
    h.term.unset_private_mode(PrivateMode::Named(N::CursorKeys));
    h.term.unset_keypad_application_mode();
    // Margins: alacritty homes the cursor on DECSTBM; keep it where it was.
    let p = h.term.grid().cursor.point;
    let wrap = h.term.grid().cursor.input_needs_wrap;
    h.set_scrolling_region(1, None);
    let g = h.term.grid_mut();
    g.cursor.point = p;
    g.cursor.input_needs_wrap = wrap;
    // Charsets: G0-G3 ASCII, G0 in GL.
    for i in [
        CharsetIndex::G0,
        CharsetIndex::G1,
        CharsetIndex::G2,
        CharsetIndex::G3,
    ] {
        h.configure_charset(i, StandardCharset::Ascii);
    }
    h.set_active_charset(CharsetIndex::G0);
    h.mode.xt.single_shift = None;
    h.term.terminal_attribute(Attr::Reset);
    // The saved cursor goes to the home position with default attributes.
    let s = screen(h);
    h.mode.xt.saved_origin[s] = false;
    h.term.grid_mut().saved_cursor = Default::default();
    h.mode.xt.saved_gl = Default::default();
}

/// XTVERSION: name and version, fixed text.
pub(crate) fn xtversion(h: &mut Counting<'_>) {
    h.gfx.reply(format!(
        "\x1bP>|Ladybird({})\x1b\\",
        env!("CARGO_PKG_VERSION")
    ));
}

/// SS2/SS3: remember the slot for the next printed char.
pub(crate) fn single_shift(h: &mut Counting<'_>, index: CharsetIndex) {
    h.mode.xt.single_shift = Some(index);
}

/// Print `c` through the pending single shift's G2/G3, then shift back.
#[cold]
pub(crate) fn shifted_input(h: &mut Counting<'_>, c: char) {
    let Some(idx) = h.mode.xt.single_shift.take() else {
        return h.input(c);
    };
    let prev = h.mode.active_charset;
    h.term.set_active_charset(idx);
    h.input(c);
    h.term.set_active_charset(prev);
}

// ---- erase / insert / delete and tabs ---------------------------------------------------

/// The pen's background, for erased cells (BCE).
fn blank(h: &Counting<'_>) -> Cell {
    h.term.grid().cursor.template.bg.into()
}

/// After a partial-line edit: blank any wide char left without its spacer and any spacer left
/// without its wide char, as xterm clears a glyph an edit cuts in half. alacritty left the
/// halves, which then drew as half a glyph or shifted later text.
pub(crate) fn repair_wide(h: &mut Counting<'_>) {
    let bg = blank(h);
    let cols = h.term.columns();
    let line = h.term.grid().cursor.point.line;
    let row = &mut h.term.grid_mut()[line];
    let mut prev_wide = false;
    for i in 0..cols {
        let f = row[Column(i)].flags;
        let wide = f.contains(Flags::WIDE_CHAR);
        let spacer = f.contains(Flags::WIDE_CHAR_SPACER);
        if spacer && !prev_wide {
            row[Column(i)] = bg.clone();
        }
        if wide {
            let ok = i + 1 < cols && row[Column(i + 1)].flags.contains(Flags::WIDE_CHAR_SPACER);
            if !ok {
                row[Column(i)] = bg.clone();
            }
            prev_wide = ok;
        } else {
            prev_wide = false;
        }
    }
}

/// Printing in insert mode (IRM): alacritty inserts blanks internally, so a char inserted on
/// a wide char's spacer split it. Repair the line after it, like ICH.
#[cold]
pub(crate) fn insert_input(h: &mut Counting<'_>, c: char) {
    if !h.term.grid().cursor.input_needs_wrap {
        let col = cursor_col(h);
        split_at(h, col);
    }
    h.mode.xt.irm_busy = true;
    h.input(c);
    h.mode.xt.irm_busy = false;
    repair_wide(h);
}

/// Before an edit with a boundary at column `x` of the cursor row: when `x` is a wide char's
/// spacer, the edit would cut the glyph in half, so blank both halves first (xterm). The
/// after-pass (`repair_wide`) alone could pair a surviving wide char with an unrelated spacer
/// shifted next to it.
fn split_at(h: &mut Counting<'_>, x: usize) {
    let cols = h.term.columns();
    if x == 0 || x >= cols {
        return;
    }
    let bg = blank(h);
    let line = h.term.grid().cursor.point.line;
    let row = &mut h.term.grid_mut()[line];
    if row[Column(x)].flags.contains(Flags::WIDE_CHAR_SPACER)
        && row[Column(x - 1)].flags.contains(Flags::WIDE_CHAR)
    {
        row[Column(x - 1)] = bg.clone();
        row[Column(x)] = bg;
    }
}

#[inline]
fn cursor_col(h: &Counting<'_>) -> usize {
    h.term.grid().cursor.point.column.0
}

/// DCH: at most the cells right of the cursor (alacritty clamped to the line width and then
/// cleared from `columns - count`, wiping text left of the cursor).
pub(crate) fn delete_chars(h: &mut Counting<'_>, n: usize) {
    let c = cursor_col(h);
    let n = n.max(1).min(h.term.columns() - c);
    split_at(h, c);
    split_at(h, c + n);
    h.term.delete_chars(n);
    repair_wide(h);
}

/// ICH.
pub(crate) fn insert_blank(h: &mut Counting<'_>, n: usize) {
    let c = cursor_col(h);
    let cols = h.term.columns();
    split_at(h, c);
    // The cells from `cols - n` fall off the row.
    if n.max(1) < cols - c {
        split_at(h, cols - n.max(1));
    }
    h.term.insert_blank(n);
    repair_wide(h);
}

/// ECH.
pub(crate) fn erase_chars(h: &mut Counting<'_>, n: usize) {
    let c = cursor_col(h);
    split_at(h, c);
    split_at(h, c.saturating_add(n.max(1)));
    h.term.erase_chars(n);
    repair_wide(h);
}

/// EL. EL 0 with a pending wrap erases the last column (alacritty skipped it) and every EL
/// resets the last-column flag (DEC STD 070).
pub(crate) fn clear_line(h: &mut Counting<'_>, mode: LineClearMode) {
    h.term.grid_mut().cursor.input_needs_wrap = false;
    let c = cursor_col(h);
    match mode {
        LineClearMode::Right => split_at(h, c),
        LineClearMode::Left => split_at(h, c + 1),
        LineClearMode::All => {}
    }
    let partial = !matches!(mode, LineClearMode::All);
    h.term.clear_line(mode);
    if partial {
        repair_wide(h);
    }
}

/// Before ED 0 / ED 1: split the glyph at the erase boundary on the cursor row.
pub(crate) fn clear_screen_split(h: &mut Counting<'_>, above: bool) {
    let c = cursor_col(h);
    split_at(h, if above { c + 1 } else { c });
}

/// ED 1 after alacritty: it skipped row 1 when the cursor was on row 2 (`line > 1`) and reset
/// the rows above without the pen's background. Erase every row above the cursor with BCE.
pub(crate) fn clear_above_fix(h: &mut Counting<'_>) {
    let bg = blank(h);
    let cur = h.term.grid().cursor.point.line.0.max(0);
    for l in 0..cur {
        for c in &mut h.term.grid_mut()[Line(l)][..] {
            *c = bg.clone();
        }
    }
    repair_wide(h);
}

/// IL / DL leave the cursor at the left margin (xterm), when they act (cursor in the region).
pub(crate) fn to_left_margin(h: &mut Counting<'_>) {
    let line = h.term.grid().cursor.point.line.0.max(0) as usize;
    if h.mode.scroll_region.contains(&line) {
        let g = h.term.grid_mut();
        g.cursor.point.column = Column(0);
        g.cursor.input_needs_wrap = false;
    }
}

/// HT. With a pending wrap the cursor stays in the last column and the wrap stays pending
/// (xterm); alacritty made it a line break.
pub(crate) fn put_tab(h: &mut Counting<'_>, n: u16) {
    if !h.term.grid().cursor.input_needs_wrap {
        h.term.put_tab(n);
    }
}

/// CBT: with no stop to the left the cursor goes to column 1, and the pending wrap is
/// dropped (xterm TabPrev / CursorBack).
pub(crate) fn backward_tabs(h: &mut Counting<'_>, n: u16) {
    h.term.grid_mut().cursor.input_needs_wrap = false;
    h.term.move_backward_tabs(n);
    let col = h.term.grid().cursor.point.column.0;
    if col > 0 && !h.mode.tabs.get(col).copied().unwrap_or(false) {
        h.term.grid_mut().cursor.point.column = Column(0);
    }
}

/// DECST8C (`CSI ? 5 W`): stops every 8 columns (alacritty ignored it).
pub(crate) fn set_tabs(h: &mut Counting<'_>, every: u16) {
    if every != 8 {
        return;
    }
    let saved = h.term.grid().cursor.point.column;
    h.clear_tabs(TabulationClearMode::All);
    for c in (0..h.term.columns()).step_by(8) {
        h.term.grid_mut().cursor.point.column = Column(c);
        h.set_horizontal_tabstop();
    }
    h.term.grid_mut().cursor.point.column = saved;
}

// ---- kitty keyboard stack ------------------------------------------------------------

/// alacritty's `KEYBOARD_MODE_STACK_MAX_DEPTH`.
const KBD_MAX: usize = 4096;

/// Active kitty flags, from the terminal mode.
fn kbd_flags(h: &Counting<'_>) -> u8 {
    let m = h.term.mode();
    let mut f = 0;
    for (flag, bit) in [
        (TermMode::DISAMBIGUATE_ESC_CODES, 1),
        (TermMode::REPORT_EVENT_TYPES, 2),
        (TermMode::REPORT_ALTERNATE_KEYS, 4),
        (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
        (TermMode::REPORT_ASSOCIATED_TEXT, 16),
    ] {
        if m.contains(flag) {
            f |= bit;
        }
    }
    f
}

/// `CSI > flags u`. At the depth limit the top entry is replaced: alacritty 0.26 would remove
/// from the *title* stack there and panic when that is empty (a pane crash any program could
/// trigger).
pub(crate) fn kbd_push(h: &mut Counting<'_>, mode: KeyboardModes) {
    let s = screen(h);
    if h.mode.xt.kbd[s].len() >= KBD_MAX {
        h.mode.xt.kbd[s].pop();
        h.term.pop_keyboard_modes(1);
    }
    h.mode.xt.kbd[s].push(mode.bits());
    h.term.push_keyboard_mode(mode);
}

/// `CSI < n u`.
pub(crate) fn kbd_pop(h: &mut Counting<'_>, n: u16) {
    let s = screen(h);
    let left = h.mode.xt.kbd[s].len().saturating_sub(usize::from(n));
    h.mode.xt.kbd[s].truncate(left);
    h.term.pop_keyboard_modes(n);
}

/// `CSI = flags ; mode u` changes the flags of the top stack entry (kitty spec). alacritty
/// changed only the active flags, so `CSI ? u` (which reads the stack) kept the old value and
/// a later pop restored the wrong one. Done as pop + push of the new flags.
pub(crate) fn kbd_set(h: &mut Counting<'_>, mode: KeyboardModes, how: KeyboardModesApplyBehavior) {
    let cur = kbd_flags(h);
    let bits = mode.bits();
    let new = match how {
        KeyboardModesApplyBehavior::Replace => bits,
        KeyboardModesApplyBehavior::Union => cur | bits,
        KeyboardModesApplyBehavior::Difference => cur & !bits,
    };
    let new = KeyboardModes::from_bits_truncate(new);
    if !h.mode.xt.kbd[screen(h)].is_empty() {
        kbd_pop(h, 1);
    }
    kbd_push(h, new);
}

// ---- DECRQSS --------------------------------------------------------------------------

/// `DCS $ q` starts a DECRQSS request. Returns true when it is one.
pub(crate) fn rqss_hook(h: &mut Counting<'_>, intermediates: &[u8], action: char) -> bool {
    if intermediates == b"$" && action == 'q' {
        h.mode.xt.rqss = Some(([0; 4], 0));
        return true;
    }
    false
}

/// Collect request bytes. Returns true while a request is open.
pub(crate) fn rqss_put(h: &mut Counting<'_>, bytes: &[u8]) -> bool {
    let Some((buf, n)) = h.mode.xt.rqss.as_mut() else {
        return false;
    };
    for &b in bytes {
        if usize::from(*n) < buf.len() {
            buf[usize::from(*n)] = b;
        }
        *n = n.saturating_add(1);
    }
    true
}

/// End of the request: answer `DCS 1 $ r <setting> ST`, or `DCS 0 $ r ST` when the request is
/// not one we report. Returns true when a request was open.
pub(crate) fn rqss_unhook(h: &mut Counting<'_>) -> bool {
    let Some((buf, n)) = h.mode.xt.rqss.take() else {
        return false;
    };
    let req: &[u8] = if usize::from(n) <= buf.len() {
        &buf[..usize::from(n)]
    } else {
        b"\xff"
    };
    let body = match req {
        b"m" => Some(sgr_report(&h.term.grid().cursor.template)),
        b"r" => {
            let r = &h.mode.scroll_region;
            Some(format!("{};{}r", r.start + 1, r.end))
        }
        b" q" => {
            let s = h.term.cursor_style();
            let base = match s.shape {
                CursorShape::Underline => 3,
                CursorShape::Beam => 5,
                _ => 1,
            };
            Some(format!("{} q", base + u8::from(!s.blinking)))
        }
        // Conformance level: VT500 family, 7-bit controls.
        b"\"p" => Some("65;1\"p".to_owned()),
        // Character protection (DECSCA): never set, not supported.
        b"\"q" => Some("0\"q".to_owned()),
        b"t" => Some(format!("{}t", h.term.screen_lines())),
        b"*|" => Some(format!("{}*|", h.term.screen_lines())),
        b"$|" => Some(format!("{}$|", h.term.columns())),
        _ => None,
    };
    h.gfx.reply(match body {
        Some(b) => format!("\x1bP1$r{b}\x1b\\"),
        None => "\x1bP0$r\x1b\\".to_owned(),
    });
    true
}

/// Append `;<code>` for colour `c`. `base` is 30 (fg) or 40 (bg) for the 16 named colours
/// (`base + 60` for the bright ones), `None` for the underline colour (58 has no short form).
fn sgr_color(out: &mut String, c: Color, base: Option<usize>, ext: u8) {
    use std::fmt::Write as _;
    match c {
        Color::Named(n) => {
            let mut i = n as usize;
            let dim = NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize;
            if dim.contains(&i) {
                i -= NamedColor::DimBlack as usize;
            } else if i >= 16 {
                return; // default colours
            }
            match base {
                Some(b) if i < 8 => {
                    let _ = write!(out, ";{}", b + i);
                }
                Some(b) => {
                    let _ = write!(out, ";{}", b + 60 + i - 8);
                }
                None => {
                    let _ = write!(out, ";{ext};5;{i}");
                }
            }
        }
        Color::Indexed(i) => {
            let _ = write!(out, ";{ext};5;{i}");
        }
        Color::Spec(rgb) => {
            let _ = write!(out, ";{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
    }
}

/// The pen as an SGR string (`0;1;31m`), for DECRQSS.
fn sgr_report(t: &Cell) -> String {
    let mut s = String::from("0");
    for (f, code) in [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::UNDERLINE, "4"),
        (Flags::DOUBLE_UNDERLINE, "21"),
        (Flags::UNDERCURL, "4:3"),
        (Flags::DOTTED_UNDERLINE, "4:4"),
        (Flags::DASHED_UNDERLINE, "4:5"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
    ] {
        if t.flags.contains(f) {
            s.push(';');
            s.push_str(code);
        }
    }
    sgr_color(&mut s, t.fg, Some(30), 38);
    sgr_color(&mut s, t.bg, Some(40), 48);
    if let Some(u) = t.underline_color() {
        sgr_color(&mut s, u, None, 58);
    }
    s.push('m');
    s
}

// ---- differential-test support -----------------------------------------------------------

/// Does `input` reach a sequence the forked parser dispatches differently from upstream vte
/// (see `vt/ansi.rs`)? LNM set (`CSI 20 h`: LF then also returns), DECSTR (`CSI ! p`),
/// SS2/SS3/LS2/LS3 (`ESC N`/`O`/`n`/`o`). Differential tests that compare against upstream vte
/// only check such inputs for panics. Replies (XTVERSION, DEC DSR) don't change the grid and
/// are not counted.
#[doc(hidden)]
pub fn fork_semantics(input: &[u8]) -> bool {
    use alacritty_terminal::vte::{Params, Parser, Perform};
    struct Detect(bool);
    impl Perform for Detect {
        fn csi_dispatch(&mut self, params: &Params, inter: &[u8], ignore: bool, action: char) {
            if ignore {
                return;
            }
            match (action, inter) {
                ('h', []) => {
                    if params.iter().any(|p| p.first() == Some(&20)) {
                        self.0 = true;
                    }
                }
                ('p', [b'!']) => self.0 = true,
                ('t', []) => {
                    let mut it = params.iter().map(|p| p.first().copied().unwrap_or(0));
                    match (it.next(), it.next()) {
                        (Some(16), _) | (Some(22 | 23), Some(1)) => self.0 = true,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        fn esc_dispatch(&mut self, inter: &[u8], _ignore: bool, byte: u8) {
            if inter.is_empty() && matches!(byte, b'N' | b'O' | b'n' | b'o') {
                self.0 = true;
            }
        }
    }
    let mut d = Detect(false);
    Parser::new().advance(&mut d, input);
    d.0
}
