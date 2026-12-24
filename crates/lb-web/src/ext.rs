//! Functions `vte` drops or takes for something else.
//!
//! [`crate::gfx::Tap`] finds them in the stream. They are carried out here, in `emu.rs`,
//! `emu/margins.rs` and `emu/rect.rs`, as lb_term does it. A snapshot is output, and some state has
//! no output that sets it: lb_term names it in [`hidden`], and the client asks for a new snapshot
//! (`gfx.resync`) when a program makes use of it.

use vte::ansi::{ClearMode, Handler, LineClearMode};

use crate::charset::National;
use crate::emu::Emu;
use crate::gfx::Gfx;

/// What a snapshot could not say (`OSC 7711 ; has=<letters>`, lb-term/src/exact.rs).
pub mod hidden {
    /// `m`: modes saved by XTSAVE.
    pub const MODES: u8 = 1;
    /// `n`: national sets saved by DECSC.
    pub const SETS: u8 = 1 << 1;
    /// `w`: rows that wrapped at the right margin.
    pub const WRAPPED: u8 = 1 << 2;
    /// `k`: what is on the alternate screen, for `CSI ? 47 h` to come back to.
    pub const KEPT: u8 = 1 << 3;
    /// `c`: a saved cursor, or the other screen's.
    pub const CURSOR: u8 = 1 << 4;
    /// `l`: lines of the other screen.
    pub const LINES: u8 = 1 << 5;
    /// `h`: older lines, left out because the link is slow.
    pub const OLDER: u8 = 1 << 6;

    /// What DECRC may need, and what a switch of the screens may.
    pub const SAVED: u8 = SETS | CURSOR;
    pub const SWAP: u8 = SAVED | LINES;

    pub fn bits(letters: &[u8]) -> u8 {
        letters.iter().fold(0, |bits, l| {
            bits | match l {
                b'm' => MODES,
                b'n' => SETS,
                b'w' => WRAPPED,
                b'k' => KEPT,
                b'c' => CURSOR,
                b'l' => LINES,
                b'h' => OLDER,
                _ => 0,
            }
        })
    }
}

#[derive(Clone, Default)]
pub struct Ext {
    /// DECLRMM (mode 69): `CSI s` is DECSLRM.
    pub lrmm: bool,
    /// Margins (0-based, inclusive) narrower than the screen.
    pub margins: Option<(usize, usize)>,
    /// Reverse wraparound (mode 45) and the extended one (mode 1045).
    pub rev_wrap: bool,
    pub rev_wrap_ext: bool,
    /// Protection the ISO way (SPA): plain erasing keeps cells.
    pub iso: bool,
    /// DECNRCM (mode 42): the national sets in G0..G3 apply.
    pub nrc: bool,
    /// National sets in G0..G3; the emulator has ASCII there. And those DECSC saved, per screen.
    pub sets: [National; 4],
    pub saved_sets: [[National; 4]; 2],
    /// SS2 / SS3: the next char is from this set.
    pub single_shift: Option<usize>,
    /// Private modes saved by XTSAVE.
    pub saved_modes: Vec<(u16, bool)>,
    /// Some set may replace a char ([`Ext::update`]).
    pub translate: bool,
    /// A printed char needs a closer look: `translate`, a single shift, or there are margins.
    pub special: bool,
    /// The next CUD is a VPR.
    pub vpr: bool,
    /// The next CUF is an HPR.
    pub hpr: bool,
    /// The next SCOSC is a DECSLRM that has been dealt with.
    pub slrm: bool,
    /// The next line feed is an IND.
    pub ind: bool,
    /// The next push or pop of a title is the icon's, and there is no icon.
    pub icon_title: bool,
    /// [`hidden`] state of the server's terminal.
    pub hidden: u8,
}

impl Ext {
    /// After a change of the margins or the sets.
    pub fn update(&mut self) {
        self.translate = (0..4).any(|slot| self.national(slot) != National::None);
        self.special = self.translate || self.single_shift.is_some() || self.margins.is_some();
    }

    /// The set in a slot, if it applies.
    pub fn national(&self, slot: usize) -> National {
        match self.sets[slot] {
            National::Uk => National::Uk,
            set if self.nrc => set,
            _ => National::None,
        }
    }

    /// DECSTR.
    pub fn soft_reset(&mut self) {
        self.lrmm = false;
        self.rev_wrap = false;
        self.rev_wrap_ext = false;
        self.iso = false;
        self.nrc = false;
        self.sets = Default::default();
        self.single_shift = None;
        self.update();
    }

    /// A function depends on `what`: if that is hidden from here, ask for a snapshot.
    pub fn needs(&self, gfx: &mut Gfx, what: u8) {
        gfx.resync |= self.hidden & what != 0;
    }

    /// The flags for the function that was carried out last.
    pub fn done(&mut self) {
        self.vpr = false;
        self.hpr = false;
        self.slrm = false;
        self.ind = false;
        self.icon_title = false;
    }
}

/// Most numbers in a CSI (`vte`'s `MAX_PARAMS`).
pub(crate) const MAX_PARAMS: usize = 32;

/// The numbers of a CSI's parameter bytes; 0 for the default. Control characters in between are
/// executed by the parser and do not count.
fn numbers(params: &[u8]) -> impl Iterator<Item = u16> + '_ {
    params.split(|b| *b == b';').map(|p| {
        p.iter()
            .take_while(|b| **b != b':')
            .filter(|b| b.is_ascii_digit())
            .fold(0u16, |n, b| {
                n.saturating_mul(10).saturating_add(u16::from(b - b'0'))
            })
    })
}

/// `?` and the intermediate byte of a CSI's `head`. `None` when no function here has its form:
/// another private marker, two intermediates, or parameters after one.
fn form(head: &[u8]) -> Option<(bool, Option<u8>)> {
    let mut bytes = head.iter().copied().filter(|b| *b >= 0x20).peekable();
    let private = bytes.next_if_eq(&b'?').is_some();
    let mut inter = None;
    for b in bytes {
        match b {
            0x20..=0x2f if inter.is_none() => inter = Some(b),
            b'0'..=b';' if inter.is_none() => {}
            0x20..=0x3f => return None,
            _ => {}
        }
    }
    Some((private, inter))
}

/// Is this CSI (`head`: what is between `CSI` and the final byte) one for [`csi`]?
#[inline]
pub fn wants_csi(head: &[u8], last: u8) -> bool {
    match last {
        b'a' | b'e' | b's' | b'v' | b'x' | b'z' | b'{' | b'}' | b'q' | b'p' => true,
        b'~' => head.last() == Some(&b'\''),
        b'J' | b'K' | b'r' => head.first() == Some(&b'?'),
        b't' => head.first() == Some(&b'2'),
        _ => false,
    }
}

/// Such a CSI; the parser has everything before its final byte and gets that one next.
pub fn csi(e: &mut Emu, head: &[u8], last: u8) {
    let Some((private, inter)) = form(head) else {
        return;
    };
    let mut n = numbers(head);
    let mut next = || n.next().unwrap_or(0);
    match (last, private, inter) {
        (b'e', false, None) => e.ext.vpr = true,
        (b'a', false, None) => e.ext.hpr = true,
        (b's', false, None) if e.ext.lrmm => {
            e.ext.slrm = true;
            let cols = e.cols() as u16;
            let left = next().max(1);
            let right = match next() {
                0 => cols,
                r => r.min(cols),
            };
            if left < right {
                let narrow = left > 1 || right < cols;
                e.set_margins(narrow.then(|| (usize::from(left) - 1, usize::from(right) - 1)));
                e.goto(0, 0);
            }
        }
        // DECSTR.
        (b'p', false, Some(b'!')) => e.soft_reset(),
        // XTPUSHTITLE and XTPOPTITLE of the icon title only.
        (b't', false, None) => e.ext.icon_title = matches!(next(), 22 | 23) && next() == 1,
        (b'q', false, Some(b'"')) => e.decsca(next()),
        // DECSED and DECSEL.
        (b'J', true, None) => e.erase_display(match next() {
            0 => ClearMode::Below,
            1 => ClearMode::Above,
            2 => ClearMode::All,
            3 => ClearMode::Saved,
            _ => return,
        }),
        (b'K', true, None) => e.erase_line(&match next() {
            0 => LineClearMode::Right,
            1 => LineClearMode::Left,
            2 => LineClearMode::All,
            _ => return,
        }),
        // XTSAVE and XTRESTORE. The parser drops a CSI with more than `MAX_PARAMS` numbers.
        (b's' | b'r', true, None) if numbers(head).count() <= MAX_PARAMS => {
            for mode in numbers(head) {
                if last == b's' {
                    e.save_mode(mode);
                } else {
                    e.restore_mode(mode);
                }
            }
        }
        // DECERA, DECSERA, DECFRA, DECCRA.
        (b'z', false, Some(b'$')) => e.erase_rect(std::array::from_fn(|_| next())),
        (b'{', false, Some(b'$')) => e.selective_erase_rect(std::array::from_fn(|_| next())),
        (b'x', false, Some(b'$')) => {
            let ch = next();
            e.fill_rect(ch, std::array::from_fn(|_| next()));
        }
        (b'v', false, Some(b'$')) => {
            let from = std::array::from_fn(|_| next());
            let _page = next();
            e.copy_rect(from, [next(), next()]);
        }
        // DECIC and DECDC.
        (b'}' | b'~', false, Some(b'\'')) => e.shift_columns_here(next().into(), last == b'}'),
        _ => {}
    }
}

/// `ESC b` for the bytes [`crate::gfx::Tap`] reports.
pub fn esc(e: &mut Emu, b: u8) {
    match b {
        b'V' | b'W' => e.guard(b == b'V'),
        b'6' => e.back_index(),
        b'9' => e.forward_index(),
        b'D' => e.ext.ind = true,
        // LS2 and LS3, then SS2 and SS3 (one char).
        b'n' | b'o' => e.locking_shift(if b == b'n' { 2 } else { 3 }),
        _ => {
            e.ext.single_shift = Some(if b == b'N' { 2 } else { 3 });
            e.ext.update();
        }
    }
}

/// SCS (`head`: the slot, `(` to `+`, and any other intermediates) with a set that is not ASCII or
/// line drawing. An unknown one changes nothing.
pub fn designate(e: &mut Emu, head: &[u8], last: u8) {
    let [slot @ b'('..=b'+', rest @ ..] = head else {
        return;
    };
    // The parser keeps two intermediates and drops any others.
    if let Some(set) = National::from_designator(rest.first().copied(), last) {
        e.designate(usize::from(slot - b'('), set);
    }
}
