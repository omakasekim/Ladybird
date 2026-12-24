//! What lb_term does and this emulator does not mirror: left and right margins, protected cells,
//! rectangles, column functions, national character sets, reverse wraparound, saved modes, soft
//! reset, LNM, single and locking shifts of G2/G3.
//!
//! `vte` drops these or takes them for something else. [`crate::gfx::Tap`] finds them in the
//! stream, [`Ext`] remembers the modes they leave on, and as soon as one of them could make the
//! picture differ from the server's, the client asks for a snapshot (`gfx.resync`). A mode that
//! is on but changes nothing costs nothing. VPR and the homing of DECSLRM are done here.

use vte::ansi::Handler;

use crate::emu::Emu;

/// Positions a national set may replace.
const NATIONAL: &str = "#@[\\]^_`{|}~";

#[derive(Clone, Copy, Default)]
pub struct Ext {
    /// DECLRMM (mode 69): `CSI s` is DECSLRM.
    pub lrmm: bool,
    /// Margins (0-based, inclusive) narrower than the screen: any output may land elsewhere.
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
    /// The next CUD is a VPR.
    pub vpr: bool,
    /// The next SCOSC is a DECSLRM that has been dealt with.
    pub slrm: bool,
}

impl Ext {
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

/// Is this CSI (`head`: what is between `CSI` and the final byte) one for [`csi`]?
#[inline]
pub fn wants_csi(head: &[u8], last: u8) -> bool {
    match last {
        b'e' | b's' | b'v' | b'x' | b'z' | b'{' | b'}' | b'~' | b'q' | b'p' => {
            last != b'~' || head.last() == Some(&b'\'')
        }
        b'J' | b'K' | b'r' => head.first() == Some(&b'?'),
        b'h' | b'l' if head.first() == Some(&b'?') => {
            numbers(&head[1..]).any(|n| matches!(n, 42 | 45 | 69 | 1045))
        }
        b'h' | b'l' => numbers(head).any(|n| n == 20),
        _ => false,
    }
}

/// Such a CSI; the parser has everything before its final byte and gets that one next.
pub fn csi(e: &mut Emu, head: &[u8], last: u8) {
    let private = head.first() == Some(&b'?');
    let inter = head.iter().copied().find(|b| (0x20..0x30).contains(b));
    let on = last == b'h';
    match (last, private, inter) {
        (b'e', false, None) => e.ext.vpr = true,
        (b's', false, None) if e.ext.lrmm => {
            e.ext.slrm = true;
            let mut n = numbers(head);
            let cols = e.cols() as u16;
            let left = n.next().unwrap_or(0).max(1);
            let right = match n.next().unwrap_or(0) {
                0 => cols,
                r => r.min(cols),
            };
            if left < right {
                let narrow = left > 1 || right < cols;
                e.ext.margins = narrow.then(|| (usize::from(left) - 1, usize::from(right) - 1));
                e.gfx.resync |= narrow;
                e.goto(0, 0);
            }
        }
        (b'h' | b'l', true, None) => {
            for n in numbers(&head[1..]) {
                match n {
                    45 => e.ext.rev_wrap = on,
                    1045 => e.ext.rev_wrap_ext = on,
                    // Whether a set applies now is the server's business.
                    42 => e.gfx.resync |= e.ext.national,
                    69 => {
                        e.ext.lrmm = on;
                        e.ext.margins = e.ext.margins.filter(|_| on);
                        e.goto(0, 0);
                    }
                    _ => {}
                }
            }
        }
        (b'h' | b'l', false, None) => e.ext.lnm = on,
        // DECSTR.
        (b'p', false, Some(b'!')) => {
            e.ext = Ext::default();
            e.gfx.resync = true;
        }
        // DECSCA: alone it changes nothing, and it ends the ISO way.
        (b'q', false, Some(b'"')) => e.ext.iso = false,
        // DECSED and DECSEL, XTSAVE and XTRESTORE, rectangles, columns.
        (b'J' | b'K' | b's' | b'r', true, None)
        | (b'v' | b'x' | b'z' | b'{', false, Some(b'$'))
        | (b'}' | b'~', false, Some(b'\'')) => e.gfx.resync = true,
        _ => {}
    }
}

/// `ESC b` for the bytes [`crate::gfx::Tap`] reports.
pub fn esc(e: &mut Emu, b: u8) {
    match b {
        b'V' | b'W' => e.ext.iso = true,
        b'n' | b'o' => {
            e.ext.shifted = true;
            e.ext.was_shifted = true;
        }
        // SS2 and SS3 (one char), DECBI and DECFI.
        _ => e.gfx.resync = true,
    }
}
