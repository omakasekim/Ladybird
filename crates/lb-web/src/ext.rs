//! Functions `vte` drops or takes for something else, and what this emulator leaves to the server.
//!
//! [`crate::gfx::Tap`] finds them in the stream. Left and right margins, protected cells,
//! rectangles and column functions are carried out here (`emu/margins.rs`, `emu/rect.rs`).
//! National character sets, single and locking shifts of G2/G3, saved modes, the soft reset and
//! LNM are not mirrored: [`Ext`] remembers the modes they leave on, and as soon as one of them could
//! make the picture differ from the server's, the client asks for a snapshot (`gfx.resync`). A
//! mode that is on but changes nothing costs nothing.

use vte::ansi::{ClearMode, Handler, LineClearMode};

use crate::emu::Emu;

/// Positions a national set may replace.
const NATIONAL: &str = "#@[\\]^_`{|}~";

#[derive(Clone, Copy, Default)]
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
    /// LNM (mode 20).
    pub lnm: bool,
    /// A national set was designated into some slot, so some DECRC may bring one back.
    pub national: bool,
    /// G2 or G3 is in GL (LS2/LS3).
    pub shifted: bool,
    /// It was at some point, so a DECRC may bring it back.
    pub was_shifted: bool,
    /// A printed char needs a closer look: a set may replace it, or there are margins
    /// ([`Ext::update`]).
    pub special: bool,
    /// The next CUD is a VPR.
    pub vpr: bool,
    /// The next CUF is an HPR.
    pub hpr: bool,
    /// The next SCOSC is a DECSLRM that has been dealt with.
    pub slrm: bool,
}

impl Ext {
    /// After a change of the margins or the sets.
    pub fn update(&mut self) {
        self.special = self.national || self.shifted || self.margins.is_some();
    }

    /// Would the server print `c` as something else?
    #[inline]
    pub fn translates(&self, c: char) -> bool {
        (self.national || self.shifted) && (self.shifted || NATIONAL.contains(c))
    }
}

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
        (b'p', false, Some(b'!')) => {
            e.ext = Ext::default();
            e.gfx.resync = true;
        }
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
        // XTSAVE and XTRESTORE.
        (b's' | b'r', true, None) => e.gfx.resync = true,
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
        b'n' | b'o' => {
            e.ext.shifted = true;
            e.ext.was_shifted = true;
            e.ext.update();
        }
        // SS2 and SS3 (one char).
        _ => e.gfx.resync = true,
    }
}
