//! Processor and `Perform` -> `Handler` dispatch, forked from `vte` 0.15.0 (`src/ansi.rs`,
//! Apache-2.0 OR MIT, originally from Alacritty; see `LICENSE-MIT` in this folder).
//!
//! Behavioural changes: in [`Performer::print_str`], runs of printable text reach the handler
//! through [`RunHandler::input_run`] instead of one `input` call per char; DCS/APC/OSC 1337 go
//! to the graphics hooks; and a few sequences vte drops or misroutes are dispatched for xterm
//! conformance (docs/conformance.md): LF/VT/FF call `newline` (LNM), `CSI ! p` (DECSTR),
//! `CSI > q` (XTVERSION), `CSI ? Ps n` (DEC DSR), `ESC N`/`ESC O` (SS2/SS3) and `ESC n`/`ESC o`
//! (LS2/LS3), and the functions in [`Ext`]. Colour specs of a bad length are refused. Everything
//! else is vte's code. `lb_term::fork_semantics` detects inputs that
//! reach these, so differential tests against upstream vte can skip them.

use std::fmt::Write;
use std::mem;
use std::str;
use std::str::FromStr;
use std::time::Duration;

use alacritty_terminal::vte::ansi::{
    Attr, C0, CharsetIndex, ClearMode, Color, CursorShape, CursorStyle, Handler, Hyperlink,
    KeyboardModes, KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, NamedColor,
    NamedMode, NamedPrivateMode, PrivateMode, Rgb, ScpCharPath, ScpUpdateMode, StandardCharset,
    StdSyncHandler, TabulationClearMode, Timeout, cursor_icon::CursorIcon,
};

use crate::charset::National;

use super::params::{Params, ParamsIter};
use super::parser::{Parser, Perform};

/// A [`Handler`] that can take a run of printable text at once (fork addition).
///
/// `text` holds no C0 or C1 controls. The result must equal calling [`Handler::input`] for
/// each char in order; the default does exactly that.
pub(crate) trait RunHandler: Handler {
    /// Consume a prefix of `bytes` (ground-state text, no ESC), with the same effect as vte's
    /// per-char dispatch of those bytes. The prefix must end on a char boundary and hold only
    /// valid UTF-8. Returns its length and the last char printed (for REP). The default
    /// consumes nothing.
    #[inline]
    fn input_text(&mut self, _bytes: &[u8]) -> (usize, Option<char>) {
        (0, None)
    }

    /// A complete APC string (kitty graphics `_G...`). Default: ignored, as in vte.
    #[inline]
    fn apc(&mut self, _data: &[u8]) {}

    /// DCS start: first value of each parameter, intermediates and final char.
    #[inline]
    fn dcs_hook(&mut self, _params: &[u16], _intermediates: &[u8], _action: char) {}

    /// DCS passthrough bytes.
    #[inline]
    fn dcs_put(&mut self, _bytes: &[u8]) {}

    /// DCS end.
    #[inline]
    fn dcs_unhook(&mut self) {}

    /// The DCS was cut off by CAN or SUB: forget it.
    #[inline]
    fn dcs_cancel(&mut self) {}

    /// How often REP (`CSI Ps b`) prints the character when it asks for `n`. Default: as often, as in vte.
    #[inline]
    fn repeats(&self, n: usize) -> usize {
        n
    }

    /// OSC 1337 (iTerm2), parameters after `1337` (split on `;`).
    #[inline]
    fn osc_1337(&mut self, _params: &[&[u8]]) {}

    /// XTSMGRAPHICS `CSI ? Pi ; Pa S`. Default: no answer.
    #[inline]
    fn xtsmgraphics(&mut self, _item: u16, _action: u16) {}

    /// DECSTR soft reset `CSI ! p` (fork addition, docs/conformance.md). Default: ignored, as
    /// in vte.
    #[inline]
    fn soft_reset(&mut self) {}

    /// XTVERSION `CSI > Ps q` (fork addition). Default: no answer.
    #[inline]
    fn xtversion(&mut self) {}

    /// DEC-style DSR `CSI ? Ps ; Pid n` (fork addition). Default: no answer.
    #[inline]
    fn dec_device_status(&mut self, _arg: u16, _id: u16) {}

    /// SS2 / SS3 (`ESC N` / `ESC O`): the next printed char comes from G2 / G3 (fork
    /// addition). Default: ignored, as in vte.
    #[inline]
    fn single_shift(&mut self, _index: CharsetIndex) {}

    /// Functions vte has no handler for ([`Ext`], fork addition). Default: ignored, as in vte.
    #[inline]
    fn ext(&mut self, _e: Ext) {}

    /// XTWINOPS `CSI 16 t`, cell size in pixels (fork addition). Default: no answer.
    #[inline]
    fn cell_size_pixels(&mut self) {}

    #[inline]
    fn input_run(&mut self, text: &str) {
        for c in text.chars() {
            self.input(c);
        }
    }
}

/// Functions of a VT420 and xterm that vte drops or takes for something else (fork addition).
/// Numbers are as sent: 1-based, 0 for the default.
#[derive(Debug)]
pub(crate) enum Ext {
    /// `CSI Pl ; Pr s`: DECSLRM, or SCOSC while DECLRMM is off.
    LeftRight(u16, u16),
    /// XTSAVE `CSI ? Pm s`, one mode.
    SaveMode(PrivateMode),
    /// XTRESTORE `CSI ? Pm r`, one mode.
    RestoreMode(PrivateMode),
    /// DECSCA `CSI Ps " q`.
    Protect(u16),
    /// SPA `ESC V` and EPA `ESC W`.
    Guard(bool),
    /// DECSED `CSI ? Ps J`.
    EraseDisplay(ClearMode),
    /// DECSEL `CSI ? Ps K`.
    EraseLine(LineClearMode),
    /// DECERA `CSI Pt ; Pl ; Pb ; Pr $ z`, and DECSERA `$ {` (`selective`).
    EraseRect { rect: [u16; 4], selective: bool },
    /// DECFRA `CSI Pch ; Pt ; Pl ; Pb ; Pr $ x`.
    FillRect(u16, [u16; 4]),
    /// DECCRA `CSI Pt ; Pl ; Pb ; Pr ; Pp ; Pt ; Pl ; Pp $ v`: from, and the new top left.
    CopyRect([u16; 4], [u16; 2]),
    /// DECIC `CSI Pn ' }` and DECDC `CSI Pn ' ~`.
    Columns { n: u16, insert: bool },
    /// DECBI `ESC 6`.
    BackIndex,
    /// DECFI `ESC 9`.
    ForwardIndex,
    /// SCS with a national set.
    National(CharsetIndex, National),
    /// HPR `CSI Pn a`: CUF that a margin does not hold back.
    ColumnRelative(u16),
    /// VPR `CSI Pn e`.
    RowRelative(u16),
}

macro_rules! debug {
    ($($t:tt)*) => {{
        let _ = format_args!($($t)*);
    }};
}

/// Maximum time before a synchronized update is aborted.
const SYNC_UPDATE_TIMEOUT: Duration = Duration::from_millis(150);

/// Maximum number of bytes read in one synchronized update (2MiB).
const SYNC_BUFFER_SIZE: usize = 0x20_0000;

/// Fork: a synchronized-update buffer that grew past this is freed after the update.
const KEEP_SYNC: usize = 0x4_0000;

/// Number of bytes in the BSU/ESU CSI sequences.
const SYNC_ESCAPE_LEN: usize = 8;

/// BSU CSI sequence for beginning or extending synchronized updates.
const BSU_CSI: [u8; SYNC_ESCAPE_LEN] = *b"\x1b[?2026h";

/// ESU CSI sequence for terminating synchronized updates.
const ESU_CSI: [u8; SYNC_ESCAPE_LEN] = *b"\x1b[?2026l";
fn xparse_color(color: &[u8]) -> Option<Rgb> {
    if !color.is_empty() && color[0] == b'#' {
        parse_legacy_color(&color[1..])
    } else if color.len() >= 4 && &color[..4] == b"rgb:" {
        parse_rgb_color(&color[4..])
    } else if let Some(c) = color.strip_prefix(b"rgbi:") {
        parse_intensity_color(c)
    } else {
        None
    }
}

fn all_hex(b: &[u8]) -> bool {
    b.iter().all(u8::is_ascii_hexdigit)
}

/// Fork: `rgbi:<r>/<g>/<b>`, each a fraction of full intensity from 0.0 to 1.0. XParseColor
/// corrects it for the screen's gamma; without a colour profile, as here, it is linear.
fn parse_intensity_color(color: &[u8]) -> Option<Rgb> {
    let mut parts = str::from_utf8(color).ok()?.split('/').map(|p| {
        let plain = p
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
        let v = p.parse::<f64>().ok().filter(|_| plain)?;
        (0.0..=1.0).contains(&v).then(|| (v * 255.0).round() as u8)
    });
    let rgb = Rgb {
        r: parts.next()??,
        g: parts.next()??,
        b: parts.next()??,
    };
    parts.next().is_none().then_some(rgb)
}

/// Fork: does an OSC 4/10/11/12 hold a colour that upstream vte reads differently?
/// (`fork_semantics`.)
pub(crate) fn colours_differ(params: &[&[u8]]) -> bool {
    params.iter().any(|p| match p {
        [b'#', hex @ ..] => parse_legacy_color(hex).is_none(),
        _ => {
            p.starts_with(b"rgbi:")
                || (p.starts_with(b"rgb:") && p.iter().any(|b| b"+-".contains(b)))
        }
    })
}

/// Parse colors in `rgb:r(rrr)/g(ggg)/b(bbb)` format.
fn parse_rgb_color(color: &[u8]) -> Option<Rgb> {
    let colors = str::from_utf8(color).ok()?.split('/').collect::<Vec<_>>();

    if colors.len() != 3 {
        return None;
    }

    // Scale values instead of filling with `0`s.
    let scale = |input: &str| {
        // Fork: `from_str_radix` takes a sign.
        if input.len() > 4 || !all_hex(input.as_bytes()) {
            None
        } else {
            let max = u32::pow(16, input.len() as u32) - 1;
            let value = u32::from_str_radix(input, 16).ok()?;
            Some((255 * value / max) as u8)
        }
    };

    Some(Rgb {
        r: scale(colors[0])?,
        g: scale(colors[1])?,
        b: scale(colors[2])?,
    })
}

/// Parse colors in `#r(rrr)g(ggg)b(bbb)` format.
fn parse_legacy_color(color: &[u8]) -> Option<Rgb> {
    let item_len = color.len() / 3;
    // Fork: three equal parts of one to four hex digits, as XParseColor has it (vte split any
    // length somehow).
    if !color.len().is_multiple_of(3) || !(1..=4).contains(&item_len) || !all_hex(color) {
        return None;
    }

    // Truncate/Fill to two byte precision.
    let color_from_slice = |slice: &[u8]| {
        let col = usize::from_str_radix(str::from_utf8(slice).ok()?, 16).ok()? << 4;
        Some((col >> (4 * slice.len().saturating_sub(1))) as u8)
    };

    Some(Rgb {
        r: color_from_slice(&color[0..item_len])?,
        g: color_from_slice(&color[item_len..item_len * 2])?,
        b: color_from_slice(&color[item_len * 2..])?,
    })
}

fn parse_number(input: &[u8]) -> Option<u8> {
    if input.is_empty() {
        return None;
    }
    let mut num: u8 = 0;
    for c in input {
        let c = *c as char;
        let digit = c.to_digit(10)?;
        num = num
            .checked_mul(10)
            .and_then(|v| v.checked_add(digit as u8))?;
    }
    Some(num)
}

/// Internal state for VTE processor.
#[derive(Debug, Default)]
struct ProcessorState<T: Timeout> {
    /// Last processed character for repetition.
    preceding_char: Option<char>,

    /// Fork: nothing was dispatched since `preceding_char` was printed.
    just_printed: bool,

    /// State for synchronized terminal updates.
    sync_state: SyncState<T>,
}

#[derive(Debug, Default)]
struct SyncState<T: Timeout> {
    /// Handler for synchronized updates.
    timeout: T,

    /// Bytes read during the synchronized update.
    buffer: Vec<u8>,
}

/// The processor wraps a `Parser` to ultimately call methods on a
/// Handler.
#[derive(Default)]
pub struct Processor<T: Timeout = StdSyncHandler> {
    state: ProcessorState<T>,
    parser: Parser,
}

impl<T: Timeout> Processor<T> {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronized update timeout.
    pub fn sync_timeout(&self) -> &T {
        &self.state.sync_state.timeout
    }

    /// Fork: the character REP (`CSI b`) would repeat, if it was printed last (programs only
    /// send REP right after it).
    pub fn repeatable(&self) -> Option<char> {
        self.state
            .preceding_char
            .filter(|_| self.state.just_printed)
    }

    /// Fork: drop the character REP would repeat unless it was printed last.
    pub fn forget_stale_repeat(&mut self) {
        self.state.preceding_char = self.repeatable();
    }

    /// Fork: make `c` the character REP repeats (restoring a snapshot).
    pub fn set_repeatable(&mut self, c: char) {
        self.state.preceding_char = Some(c);
        self.state.just_printed = true;
    }

    /// Fork: append what a new processor must read to be where this one is: an open
    /// synchronized update with the output it holds back, or the unfinished sequence
    /// ([`Parser::unfinished`]).
    pub fn unfinished(&self, dcs: Option<&[u8]>, out: &mut Vec<u8>) {
        if self.state.sync_state.timeout.pending_timeout() {
            out.extend_from_slice(&BSU_CSI);
            out.extend_from_slice(&self.state.sync_state.buffer);
        } else {
            self.parser.unfinished(dcs, out);
        }
    }

    /// Process a new byte from the PTY.
    #[inline]
    pub fn advance<H>(&mut self, handler: &mut H, bytes: &[u8])
    where
        H: RunHandler,
    {
        let mut processed = 0;
        while processed != bytes.len() {
            if self.state.sync_state.timeout.pending_timeout() {
                processed += self.advance_sync(handler, &bytes[processed..]);
            } else {
                let mut performer = Performer::new(&mut self.state, handler);
                processed += self
                    .parser
                    .advance_until_terminated(&mut performer, &bytes[processed..]);
            }
        }
    }

    /// End a synchronized update.
    pub fn stop_sync<H>(&mut self, handler: &mut H)
    where
        H: RunHandler,
    {
        self.stop_sync_internal(handler, None);
    }

    /// End a synchronized update.
    ///
    /// The `bsu_offset` parameter should be passed if the sync buffer contains
    /// a new BSU escape that is not part of the current synchronized
    /// update.
    fn stop_sync_internal<H>(&mut self, handler: &mut H, bsu_offset: Option<usize>)
    where
        H: RunHandler,
    {
        // Process all synchronized bytes.
        //
        // NOTE: We do not use `advance_until_terminated` here since BSU sequences are
        // processed automatically during the synchronized update.
        let buffer = mem::take(&mut self.state.sync_state.buffer);
        // Fork: the new BSU goes through the parser too, as it does outside an update: it ends a
        // sequence left open before it.
        let bsu_offset = bsu_offset.map(|at| at + SYNC_ESCAPE_LEN);
        let offset = bsu_offset.unwrap_or(buffer.len());
        let mut performer = Performer::new(&mut self.state, handler);
        self.parser.advance(&mut performer, &buffer[..offset]);
        self.state.sync_state.buffer = buffer;
        // The ESU that got us here is not dispatched.
        self.state.just_printed = false;

        match bsu_offset {
            // Just clear processed bytes if there is a new BSU.
            //
            // NOTE: We do not need to re-process for a new ESU since the `advance_sync`
            // function checks for BSUs in reverse.
            Some(bsu_offset) => {
                let new_len = self.state.sync_state.buffer.len() - bsu_offset;
                self.state.sync_state.buffer.copy_within(bsu_offset.., 0);
                self.state.sync_state.buffer.truncate(new_len);
            }
            // Report mode and clear state if no new BSU is present.
            None => {
                handler.unset_private_mode(NamedPrivateMode::SyncUpdate.into());
                self.state.sync_state.timeout.clear_timeout();
                self.state.sync_state.buffer.clear();
                // Fork: vte reserved the full 2 MiB for every terminal.
                if self.state.sync_state.buffer.capacity() > KEEP_SYNC {
                    self.state.sync_state.buffer = Vec::new();
                }
            }
        }
    }

    /// Process a new byte during a synchronized update.
    ///
    /// Returns the number of bytes processed.
    #[cold]
    fn advance_sync<H>(&mut self, handler: &mut H, bytes: &[u8]) -> usize
    where
        H: RunHandler,
    {
        // Advance sync parser or stop sync if we'd exceed the maximum buffer size.
        if self.state.sync_state.buffer.len() + bytes.len() >= SYNC_BUFFER_SIZE - 1 {
            // Terminate the synchronized update.
            self.stop_sync_internal(handler, None);

            // Just parse the bytes normally.
            let mut performer = Performer::new(&mut self.state, handler);
            self.parser.advance_until_terminated(&mut performer, bytes)
        } else {
            self.state.sync_state.buffer.extend(bytes);
            self.advance_sync_csi(handler, bytes.len());
            bytes.len()
        }
    }

    /// Handle BSU/ESU CSI sequences during synchronized update.
    fn advance_sync_csi<H>(&mut self, handler: &mut H, new_bytes: usize)
    where
        H: RunHandler,
    {
        // Get constraints within which a new escape character might be relevant.
        let buffer_len = self.state.sync_state.buffer.len();
        let start_offset = (buffer_len - new_bytes).saturating_sub(SYNC_ESCAPE_LEN - 1);
        let end_offset = buffer_len.saturating_sub(SYNC_ESCAPE_LEN - 1);
        let search_buffer = &self.state.sync_state.buffer[start_offset..end_offset];

        // Search for termination/extension escapes in the added bytes.
        //
        // NOTE: It is technically legal to specify multiple private modes in the same
        // escape, but we only allow EXACTLY `\e[?2026h`/`\e[?2026l` to keep the parser
        // more simple.
        let mut bsu_offset = None;
        for index in memchr::memchr_iter(0x1B, search_buffer).rev() {
            let offset = start_offset + index;
            let escape = &self.state.sync_state.buffer[offset..offset + SYNC_ESCAPE_LEN];

            if escape == BSU_CSI {
                self.state
                    .sync_state
                    .timeout
                    .set_timeout(SYNC_UPDATE_TIMEOUT);
                bsu_offset = Some(offset);
            } else if escape == ESU_CSI {
                self.stop_sync_internal(handler, bsu_offset);
                break;
            }
        }
    }
}

/// Fork: print `c` `n` times, the short way where there is one ([`RunHandler::input_text`]).
fn print_times<H: RunHandler>(handler: &mut H, c: char, mut n: usize) {
    let len = c.len_utf8();
    let mut text = [0; 256];
    for one in text.chunks_exact_mut(len) {
        c.encode_utf8(one);
    }
    while n > 0 {
        let bytes = n.min(text.len() / len) * len;
        match handler.input_text(&text[..bytes]).0 / len {
            0 => {
                handler.input(c);
                n -= 1;
            }
            done => n -= done,
        }
    }
}

/// Helper type that implements `Perform`.
///
/// Processor creates a Performer when running advance and passes the Performer
/// to `Parser`.
struct Performer<'a, H: RunHandler, T: Timeout> {
    state: &'a mut ProcessorState<T>,
    handler: &'a mut H,

    /// Whether the parser should be prematurely terminated.
    terminated: bool,
}

impl<'a, H: RunHandler + 'a, T: Timeout> Performer<'a, H, T> {
    /// Create a performer.
    #[inline]
    pub fn new<'b>(state: &'b mut ProcessorState<T>, handler: &'b mut H) -> Performer<'b, H, T> {
        Performer {
            state,
            handler,
            terminated: Default::default(),
        }
    }

    /// A non-empty run of printable chars (no controls).
    #[inline]
    fn print_run(&mut self, run: &str) {
        self.handler.input_run(run);
        self.state.preceding_char = run.chars().next_back();
        self.state.just_printed = true;
    }
}

impl<'a, H, T> Perform for Performer<'a, H, T>
where
    H: RunHandler + 'a,
    T: Timeout,
{
    #[inline]
    fn print(&mut self, c: char) {
        self.handler.input(c);
        self.state.preceding_char = Some(c);
        self.state.just_printed = true;
    }

    #[inline]
    fn print_bytes(&mut self, bytes: &[u8]) -> usize {
        let (n, last) = self.handler.input_text(bytes);
        if last.is_some() {
            self.state.preceding_char = last;
        }
        if let Some(&b) = bytes[..n].last() {
            // CR, LF and tabs are consumed here too.
            self.state.just_printed = b >= 0x20;
        }
        n
    }

    /// Split ground text at controls; hand each printable run to the handler in one call.
    #[inline]
    fn print_str(&mut self, text: &str) {
        let b = text.as_bytes();
        let mut seg = 0;
        let mut i = 0;
        while i < b.len() {
            let x = b[i];
            let ctl = if x < 0x20 {
                1
            } else if x == 0xC2 && matches!(b.get(i + 1), Some(0x80..=0x9F)) {
                2
            } else {
                i += 1;
                continue;
            };
            if seg < i {
                self.print_run(&text[seg..i]);
            }
            // C0 byte, or the C1 code point (U+0080..U+009F) as a byte.
            self.execute(b[i + ctl - 1]);
            i += ctl;
            seg = i;
        }
        if seg < b.len() {
            self.print_run(&text[seg..]);
        }
    }

    #[inline]
    fn execute(&mut self, byte: u8) {
        self.state.just_printed = false;
        match byte {
            C0::HT => self.handler.put_tab(1),
            C0::BS => self.handler.backspace(),
            C0::CR => self.handler.carriage_return(),
            // Fork: `newline` honours LNM (vte calls `linefeed`, so LNM never applied). IND
            // (`ESC D`) still calls `linefeed`.
            C0::LF | C0::VT | C0::FF => self.handler.newline(),
            C0::BEL => self.handler.bell(),
            C0::SUB => self.handler.substitute(),
            C0::SI => self.handler.set_active_charset(CharsetIndex::G0),
            C0::SO => self.handler.set_active_charset(CharsetIndex::G1),
            _ => debug!("[unhandled] execute byte={:02x}", byte),
        }
    }

    #[inline]
    fn hook(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let mut vals = [0u16; 16];
        let mut n = 0;
        for p in params.iter() {
            if n == vals.len() {
                break;
            }
            vals[n] = p.first().copied().unwrap_or(0);
            n += 1;
        }
        self.handler.dcs_hook(&vals[..n], intermediates, action);
    }

    #[inline]
    fn put(&mut self, byte: u8) {
        self.handler.dcs_put(&[byte]);
    }

    #[inline]
    fn put_slice(&mut self, bytes: &[u8]) {
        self.handler.dcs_put(bytes);
    }

    #[inline]
    fn unhook(&mut self) {
        self.handler.dcs_unhook();
    }

    #[inline]
    fn cancel(&mut self) {
        self.handler.dcs_cancel();
    }

    #[inline]
    fn apc_dispatch(&mut self, data: &[u8]) {
        self.handler.apc(data);
    }

    #[inline]
    fn osc_dispatch(&mut self, params: &[&[u8]], bell_terminated: bool) {
        let terminator = if bell_terminated { "\x07" } else { "\x1b\\" };

        fn unhandled(params: &[&[u8]]) {
            let mut buf = String::new();
            for items in params {
                buf.push('[');
                for item in *items {
                    let _ = write!(buf, "{:?}", *item as char);
                }
                buf.push_str("],");
            }
            debug!("[unhandled osc_dispatch]: [{}] at line {}", &buf, line!());
        }

        if params.is_empty() || params[0].is_empty() {
            return;
        }

        if params[0] == b"1337" {
            self.handler.osc_1337(&params[1..]);
            return;
        }

        match params[0] {
            // Set window title.
            b"0" | b"2" => {
                if params.len() >= 2 {
                    let title = params[1..]
                        .iter()
                        .flat_map(|x| str::from_utf8(x))
                        .collect::<Vec<&str>>()
                        .join(";")
                        .trim()
                        .to_owned();
                    self.handler.set_title(Some(title));
                    return;
                }
                unhandled(params);
            }

            // Set color index.
            b"4" => {
                if params.len() <= 1 || params.len() % 2 == 0 {
                    unhandled(params);
                    return;
                }

                for chunk in params[1..].chunks(2) {
                    let index = match parse_number(chunk[0]) {
                        Some(index) => index,
                        None => {
                            unhandled(params);
                            continue;
                        }
                    };

                    if let Some(c) = xparse_color(chunk[1]) {
                        self.handler.set_color(index as usize, c);
                    } else if chunk[1] == b"?" {
                        let prefix = format!("4;{index}");
                        self.handler
                            .dynamic_color_sequence(prefix, index as usize, terminator);
                    } else {
                        unhandled(params);
                    }
                }
            }

            // Hyperlink.
            b"8" if params.len() > 2 => {
                let link_params = params[1];

                // NOTE: The escape sequence is of form 'OSC 8 ; params ; URI ST', where
                // URI is URL-encoded. However `;` is a special character and might be
                // passed as is, thus we need to rebuild the URI.
                let mut uri = str::from_utf8(params[2]).unwrap_or_default().to_string();
                for param in params[3..].iter() {
                    uri.push(';');
                    uri.push_str(str::from_utf8(param).unwrap_or_default());
                }

                // The OSC 8 escape sequence must be stopped when getting an empty `uri`.
                if uri.is_empty() {
                    self.handler.set_hyperlink(None);
                    return;
                }

                // Link parameters are in format of `key1=value1:key2=value2`. Currently only
                // key `id` is defined.
                let id = link_params
                    .split(|&b| b == b':')
                    .find_map(|kv| kv.strip_prefix(b"id="))
                    .and_then(|kv| str::from_utf8(kv).ok().map(|e| e.to_owned()));

                self.handler.set_hyperlink(Some(Hyperlink { id, uri }));
            }

            // Get/set Foreground, Background, Cursor colors.
            b"10" | b"11" | b"12" => {
                if params.len() >= 2 {
                    if let Some(mut dynamic_code) = parse_number(params[0]) {
                        for param in &params[1..] {
                            // 10 is the first dynamic color, also the foreground.
                            let offset = dynamic_code as usize - 10;
                            let index = NamedColor::Foreground as usize + offset;

                            // End of setting dynamic colors.
                            if index > NamedColor::Cursor as usize {
                                unhandled(params);
                                break;
                            }

                            if let Some(color) = xparse_color(param) {
                                self.handler.set_color(index, color);
                            } else if param == b"?" {
                                self.handler.dynamic_color_sequence(
                                    dynamic_code.to_string(),
                                    index,
                                    terminator,
                                );
                            } else {
                                unhandled(params);
                            }
                            dynamic_code += 1;
                        }
                        return;
                    }
                }
                unhandled(params);
            }

            // Set mouse cursor shape.
            b"22" if params.len() == 2 => {
                let shape = String::from_utf8_lossy(params[1]);
                match CursorIcon::from_str(&shape) {
                    Ok(cursor_icon) => self.handler.set_mouse_cursor_icon(cursor_icon),
                    Err(_) => debug!("[osc 22] unrecognized cursor icon shape: {shape:?}"),
                }
            }

            // Set cursor style.
            b"50" => {
                if params.len() >= 2
                    && params[1].len() >= 13
                    && params[1][0..12] == *b"CursorShape="
                {
                    let shape = match params[1][12] as char {
                        '0' => CursorShape::Block,
                        '1' => CursorShape::Beam,
                        '2' => CursorShape::Underline,
                        _ => return unhandled(params),
                    };
                    self.handler.set_cursor_shape(shape);
                    return;
                }
                unhandled(params);
            }

            // Set clipboard.
            b"52" => {
                if params.len() < 3 {
                    return unhandled(params);
                }

                let clipboard = params[1].first().unwrap_or(&b'c');
                match params[2] {
                    b"?" => self.handler.clipboard_load(*clipboard, terminator),
                    base64 => self.handler.clipboard_store(*clipboard, base64),
                }
            }

            // Reset color index.
            b"104" => {
                // Reset all color indexes when no parameters are given.
                if params.len() == 1 || params[1].is_empty() {
                    for i in 0..256 {
                        self.handler.reset_color(i);
                    }
                    return;
                }

                // Reset color indexes given as parameters.
                for param in &params[1..] {
                    match parse_number(param) {
                        Some(index) => self.handler.reset_color(index as usize),
                        None => unhandled(params),
                    }
                }
            }

            // Reset foreground color.
            b"110" => self.handler.reset_color(NamedColor::Foreground as usize),

            // Reset background color.
            b"111" => self.handler.reset_color(NamedColor::Background as usize),

            // Reset text cursor color.
            b"112" => self.handler.reset_color(NamedColor::Cursor as usize),

            _ => unhandled(params),
        }
    }

    #[allow(clippy::cognitive_complexity)]
    #[inline]
    fn csi_dispatch(
        &mut self,
        params: &Params,
        intermediates: &[u8],
        has_ignored_intermediates: bool,
        action: char,
    ) {
        self.state.just_printed = false;
        macro_rules! unhandled {
            () => {{
                debug!(
                    "[Unhandled CSI] action={:?}, params={:?}, intermediates={:?}",
                    action, params, intermediates
                );
            }};
        }

        if has_ignored_intermediates || intermediates.len() > 2 {
            unhandled!();
            return;
        }

        let mut params_iter = params.iter();
        let handler = &mut self.handler;

        let mut next_param_or = |default: u16| match params_iter.next() {
            Some(&[param, ..]) if param != 0 => param,
            _ => default,
        };

        match (action, intermediates) {
            ('@', []) => handler.insert_blank(next_param_or(1) as usize),
            ('A', []) => handler.move_up(next_param_or(1) as usize),
            ('B', []) => handler.move_down(next_param_or(1) as usize),
            ('b', []) => {
                if let Some(c) = self.state.preceding_char {
                    let n = handler.repeats(next_param_or(1).into());
                    print_times(&mut **handler, c, n);
                } else {
                    debug!("tried to repeat with no preceding char");
                }
            }
            ('C', []) => handler.move_forward(next_param_or(1) as usize),
            // HPR and VPR, fork: vte made them CUF and CUD.
            ('a', []) => handler.ext(Ext::ColumnRelative(next_param_or(1))),
            ('e', []) => handler.ext(Ext::RowRelative(next_param_or(1))),
            ('c', intermediates) if next_param_or(0) == 0 => {
                handler.identify_terminal(intermediates.first().map(|&i| i as char))
            }
            ('D', []) => handler.move_backward(next_param_or(1) as usize),
            ('d', []) => handler.goto_line(next_param_or(1) as i32 - 1),
            ('E', []) => handler.move_down_and_cr(next_param_or(1) as usize),
            ('F', []) => handler.move_up_and_cr(next_param_or(1) as usize),
            ('G', []) | ('`', []) => handler.goto_col(next_param_or(1) as usize - 1),
            ('W', [b'?']) if next_param_or(0) == 5 => handler.set_tabs(8),
            ('g', []) => {
                let mode = match next_param_or(0) {
                    0 => TabulationClearMode::Current,
                    3 => TabulationClearMode::All,
                    _ => {
                        unhandled!();
                        return;
                    }
                };

                handler.clear_tabs(mode);
            }
            ('H', []) | ('f', []) => {
                let y = next_param_or(1) as i32;
                let x = next_param_or(1) as usize;
                handler.goto(y - 1, x - 1);
            }
            ('h', []) => {
                for param in params_iter.map(|param| param[0]) {
                    handler.set_mode(mode_new(param))
                }
            }
            ('h', [b'?']) => {
                for param in params_iter.map(|param| param[0]) {
                    // Handle sync updates opaquely.
                    if param == NamedPrivateMode::SyncUpdate as u16 {
                        self.state
                            .sync_state
                            .timeout
                            .set_timeout(SYNC_UPDATE_TIMEOUT);
                        self.terminated = true;
                    }

                    handler.set_private_mode(private_mode_new(param))
                }
            }
            ('I', []) => handler.move_forward_tabs(next_param_or(1)),
            // `?`: DECSED, fork addition.
            ('J', [] | [b'?']) => {
                let mode = match next_param_or(0) {
                    0 => ClearMode::Below,
                    1 => ClearMode::Above,
                    2 => ClearMode::All,
                    3 => ClearMode::Saved,
                    _ => {
                        unhandled!();
                        return;
                    }
                };

                if intermediates.is_empty() {
                    handler.clear_screen(mode);
                } else {
                    handler.ext(Ext::EraseDisplay(mode));
                }
            }
            // `?`: DECSEL, fork addition.
            ('K', [] | [b'?']) => {
                let mode = match next_param_or(0) {
                    0 => LineClearMode::Right,
                    1 => LineClearMode::Left,
                    2 => LineClearMode::All,
                    _ => {
                        unhandled!();
                        return;
                    }
                };

                if intermediates.is_empty() {
                    handler.clear_line(mode);
                } else {
                    handler.ext(Ext::EraseLine(mode));
                }
            }
            ('k', [b' ']) => {
                // SCP control.
                let char_path = match next_param_or(0) {
                    0 => ScpCharPath::Default,
                    1 => ScpCharPath::LTR,
                    2 => ScpCharPath::RTL,
                    _ => {
                        unhandled!();
                        return;
                    }
                };

                let update_mode = match next_param_or(0) {
                    0 => ScpUpdateMode::ImplementationDependant,
                    1 => ScpUpdateMode::DataToPresentation,
                    2 => ScpUpdateMode::PresentationToData,
                    _ => {
                        unhandled!();
                        return;
                    }
                };

                handler.set_scp(char_path, update_mode);
            }
            ('L', []) => handler.insert_blank_lines(next_param_or(1) as usize),
            ('l', []) => {
                for param in params_iter.map(|param| param[0]) {
                    handler.unset_mode(mode_new(param))
                }
            }
            ('l', [b'?']) => {
                for param in params_iter.map(|param| param[0]) {
                    handler.unset_private_mode(private_mode_new(param))
                }
            }
            ('M', []) => handler.delete_lines(next_param_or(1) as usize),
            ('m', []) => {
                if params.is_empty() {
                    handler.terminal_attribute(Attr::Reset);
                } else {
                    attrs_from_sgr_parameters(*handler, &mut params_iter);
                }
            }
            ('m', [b'>']) => {
                let mode = match (next_param_or(1) == 4).then(|| next_param_or(0)) {
                    Some(0) => ModifyOtherKeys::Reset,
                    Some(1) => ModifyOtherKeys::EnableExceptWellDefined,
                    Some(2) => ModifyOtherKeys::EnableAll,
                    _ => return unhandled!(),
                };
                handler.set_modify_other_keys(mode);
            }
            ('m', [b'?']) => {
                if params_iter.next() == Some(&[4]) {
                    handler.report_modify_other_keys();
                } else {
                    unhandled!()
                }
            }
            ('n', []) => handler.device_status(next_param_or(0) as usize),
            // DEC-style DSR, fork addition.
            ('n', [b'?']) => {
                let arg = next_param_or(0);
                handler.dec_device_status(arg, next_param_or(0));
            }
            ('P', []) => handler.delete_chars(next_param_or(1) as usize),
            // DECSTR, fork addition.
            ('p', [b'!']) => handler.soft_reset(),
            ('p', [b'$']) => {
                let mode = next_param_or(0);
                handler.report_mode(mode_new(mode));
            }
            ('p', [b'?', b'$']) => {
                let mode = next_param_or(0);
                handler.report_private_mode(private_mode_new(mode));
            }
            // DECSCA, fork addition.
            ('q', [b'"']) => handler.ext(Ext::Protect(next_param_or(0))),
            // XTVERSION, fork addition.
            ('q', [b'>']) if next_param_or(0) == 0 => handler.xtversion(),
            ('q', [b' ']) => {
                // DECSCUSR (CSI Ps SP q) -- Set Cursor Style.
                let cursor_style_id = next_param_or(0);
                let shape = match cursor_style_id {
                    0 => None,
                    1 | 2 => Some(CursorShape::Block),
                    3 | 4 => Some(CursorShape::Underline),
                    5 | 6 => Some(CursorShape::Beam),
                    _ => {
                        unhandled!();
                        return;
                    }
                };
                let cursor_style = shape.map(|shape| CursorStyle {
                    shape,
                    blinking: cursor_style_id % 2 == 1,
                });

                handler.set_cursor_style(cursor_style);
            }
            ('r', []) => {
                let top = next_param_or(1) as usize;
                let bottom = params_iter
                    .next()
                    .map(|param| param[0] as usize)
                    .filter(|&param| param != 0);

                handler.set_scrolling_region(top, bottom);
            }
            ('S', []) => handler.scroll_up(next_param_or(1) as usize),
            // XTSMGRAPHICS (sixel colour registers / geometry query), fork addition.
            ('S', [b'?']) => {
                let item = next_param_or(0);
                let act = next_param_or(0);
                handler.xtsmgraphics(item, act);
            }
            // Fork: SCOSC or DECSLRM (vte: always SCOSC), XTSAVE and XTRESTORE.
            ('s', []) => {
                let left = next_param_or(0);
                handler.ext(Ext::LeftRight(left, next_param_or(0)));
            }
            ('s', [b'?']) => {
                for param in params_iter.map(|param| param[0]) {
                    handler.ext(Ext::SaveMode(private_mode_new(param)));
                }
            }
            ('r', [b'?']) => {
                for param in params_iter.map(|param| param[0]) {
                    handler.ext(Ext::RestoreMode(private_mode_new(param)));
                }
            }
            // Rectangles and columns, fork additions.
            ('z' | '{', [b'$']) => handler.ext(Ext::EraseRect {
                rect: std::array::from_fn(|_| next_param_or(0)),
                selective: action == '{',
            }),
            ('x', [b'$']) => {
                let ch = next_param_or(0);
                handler.ext(Ext::FillRect(ch, std::array::from_fn(|_| next_param_or(0))));
            }
            ('v', [b'$']) => {
                let from = std::array::from_fn(|_| next_param_or(0));
                let _page = next_param_or(0);
                handler.ext(Ext::CopyRect(from, [next_param_or(0), next_param_or(0)]));
            }
            ('}' | '~', [b'\'']) => handler.ext(Ext::Columns {
                n: next_param_or(1),
                insert: action == '}',
            }),
            ('T', []) => handler.scroll_down(next_param_or(1) as usize),
            ('t', []) => match next_param_or(1) as usize {
                14 => handler.text_area_size_pixels(),
                16 => handler.cell_size_pixels(),
                18 => handler.text_area_size_chars(),
                // 22/23 ; 1 push/pop the icon title only; there is no icon (fork: vte treated
                // them as the window title).
                22 | 23 if next_param_or(0) == 1 => {}
                22 => handler.push_title(),
                23 => handler.pop_title(),
                _ => unhandled!(),
            },
            ('u', [b'?']) => handler.report_keyboard_mode(),
            ('u', [b'=']) => {
                let mode = KeyboardModes::from_bits_truncate(next_param_or(0) as u8);
                let behavior = match next_param_or(1) {
                    3 => KeyboardModesApplyBehavior::Difference,
                    2 => KeyboardModesApplyBehavior::Union,
                    // Default is replace.
                    _ => KeyboardModesApplyBehavior::Replace,
                };
                handler.set_keyboard_mode(mode, behavior);
            }
            ('u', [b'>']) => {
                let mode = KeyboardModes::from_bits_truncate(next_param_or(0) as u8);
                handler.push_keyboard_mode(mode);
            }
            ('u', [b'<']) => {
                // The default is 1.
                handler.pop_keyboard_modes(next_param_or(1));
            }
            ('u', []) => handler.restore_cursor_position(),
            ('X', []) => handler.erase_chars(next_param_or(1) as usize),
            ('Z', []) => handler.move_backward_tabs(next_param_or(1)),
            _ => unhandled!(),
        }
    }

    #[inline]
    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        self.state.just_printed = false;
        macro_rules! unhandled {
            () => {{
                debug!(
                    "[unhandled] esc_dispatch ints={:?}, byte={:?} ({:02x})",
                    intermediates, byte as char, byte
                );
            }};
        }

        macro_rules! configure_charset {
            ($charset:path, $intermediates:expr) => {{
                let index: CharsetIndex = match $intermediates {
                    [b'('] => CharsetIndex::G0,
                    [b')'] => CharsetIndex::G1,
                    [b'*'] => CharsetIndex::G2,
                    [b'+'] => CharsetIndex::G3,
                    _ => {
                        unhandled!();
                        return;
                    }
                };
                self.handler.configure_charset(index, $charset)
            }};
        }

        match (byte, intermediates) {
            (b'B', intermediates) => configure_charset!(StandardCharset::Ascii, intermediates),
            (b'D', []) => self.handler.linefeed(),
            (b'E', []) => {
                self.handler.linefeed();
                self.handler.carriage_return();
            }
            (b'H', []) => self.handler.set_horizontal_tabstop(),
            // Single and locking shifts of G2/G3, fork addition.
            (b'N', []) => self.handler.single_shift(CharsetIndex::G2),
            (b'O', []) => self.handler.single_shift(CharsetIndex::G3),
            (b'n', []) => self.handler.set_active_charset(CharsetIndex::G2),
            (b'o', []) => self.handler.set_active_charset(CharsetIndex::G3),
            (b'M', []) => self.handler.reverse_index(),
            (b'Z', []) => self.handler.identify_terminal(None),
            (b'c', []) => self.handler.reset_state(),
            (b'0', intermediates) => {
                configure_charset!(
                    StandardCharset::SpecialCharacterAndLineDrawing,
                    intermediates
                )
            }
            (b'7', []) => self.handler.save_cursor_position(),
            (b'8', [b'#']) => self.handler.decaln(),
            // DECBI, DECFI, SPA, EPA and the national sets, fork additions.
            (b'6', []) => self.handler.ext(Ext::BackIndex),
            (b'9', []) => self.handler.ext(Ext::ForwardIndex),
            (b'V', []) => self.handler.ext(Ext::Guard(true)),
            (b'W', []) => self.handler.ext(Ext::Guard(false)),
            (_, [slot @ b'('..=b'+', rest @ ..]) if !matches!((byte, rest), (b'B' | b'0', [])) => {
                let slot = match slot {
                    b'(' => CharsetIndex::G0,
                    b')' => CharsetIndex::G1,
                    b'*' => CharsetIndex::G2,
                    _ => CharsetIndex::G3,
                };
                match National::from_designator(rest.first().copied(), byte) {
                    Some(set) => self.handler.ext(Ext::National(slot, set)),
                    None => unhandled!(),
                }
            }
            (b'8', []) => self.handler.restore_cursor_position(),
            (b'=', []) => self.handler.set_keypad_application_mode(),
            (b'>', []) => self.handler.unset_keypad_application_mode(),
            // String terminator, do nothing (parser handles as string terminator).
            (b'\\', []) => (),
            _ => unhandled!(),
        }
    }

    #[inline]
    fn terminated(&self) -> bool {
        self.terminated
    }
}

#[inline]
fn attrs_from_sgr_parameters<H: Handler>(handler: &mut H, params: &mut ParamsIter<'_>) {
    while let Some(param) = params.next() {
        let attr = match param {
            [0] => Some(Attr::Reset),
            [1] => Some(Attr::Bold),
            [2] => Some(Attr::Dim),
            [3] => Some(Attr::Italic),
            [4, 0] => Some(Attr::CancelUnderline),
            [4, 2] => Some(Attr::DoubleUnderline),
            [4, 3] => Some(Attr::Undercurl),
            [4, 4] => Some(Attr::DottedUnderline),
            [4, 5] => Some(Attr::DashedUnderline),
            [4, ..] => Some(Attr::Underline),
            [5] => Some(Attr::BlinkSlow),
            [6] => Some(Attr::BlinkFast),
            [7] => Some(Attr::Reverse),
            [8] => Some(Attr::Hidden),
            [9] => Some(Attr::Strike),
            [21] => Some(Attr::CancelBold),
            [22] => Some(Attr::CancelBoldDim),
            [23] => Some(Attr::CancelItalic),
            [24] => Some(Attr::CancelUnderline),
            [25] => Some(Attr::CancelBlink),
            [27] => Some(Attr::CancelReverse),
            [28] => Some(Attr::CancelHidden),
            [29] => Some(Attr::CancelStrike),
            [30] => Some(Attr::Foreground(Color::Named(NamedColor::Black))),
            [31] => Some(Attr::Foreground(Color::Named(NamedColor::Red))),
            [32] => Some(Attr::Foreground(Color::Named(NamedColor::Green))),
            [33] => Some(Attr::Foreground(Color::Named(NamedColor::Yellow))),
            [34] => Some(Attr::Foreground(Color::Named(NamedColor::Blue))),
            [35] => Some(Attr::Foreground(Color::Named(NamedColor::Magenta))),
            [36] => Some(Attr::Foreground(Color::Named(NamedColor::Cyan))),
            [37] => Some(Attr::Foreground(Color::Named(NamedColor::White))),
            [38] => {
                let mut iter = params.map(|param| param[0]);
                parse_sgr_color(&mut iter).map(Attr::Foreground)
            }
            [38, params @ ..] => handle_colon_rgb(params).map(Attr::Foreground),
            [39] => Some(Attr::Foreground(Color::Named(NamedColor::Foreground))),
            [40] => Some(Attr::Background(Color::Named(NamedColor::Black))),
            [41] => Some(Attr::Background(Color::Named(NamedColor::Red))),
            [42] => Some(Attr::Background(Color::Named(NamedColor::Green))),
            [43] => Some(Attr::Background(Color::Named(NamedColor::Yellow))),
            [44] => Some(Attr::Background(Color::Named(NamedColor::Blue))),
            [45] => Some(Attr::Background(Color::Named(NamedColor::Magenta))),
            [46] => Some(Attr::Background(Color::Named(NamedColor::Cyan))),
            [47] => Some(Attr::Background(Color::Named(NamedColor::White))),
            [48] => {
                let mut iter = params.map(|param| param[0]);
                parse_sgr_color(&mut iter).map(Attr::Background)
            }
            [48, params @ ..] => handle_colon_rgb(params).map(Attr::Background),
            [49] => Some(Attr::Background(Color::Named(NamedColor::Background))),
            [58] => {
                let mut iter = params.map(|param| param[0]);
                parse_sgr_color(&mut iter).map(|color| Attr::UnderlineColor(Some(color)))
            }
            [58, params @ ..] => {
                handle_colon_rgb(params).map(|color| Attr::UnderlineColor(Some(color)))
            }
            [59] => Some(Attr::UnderlineColor(None)),
            [90] => Some(Attr::Foreground(Color::Named(NamedColor::BrightBlack))),
            [91] => Some(Attr::Foreground(Color::Named(NamedColor::BrightRed))),
            [92] => Some(Attr::Foreground(Color::Named(NamedColor::BrightGreen))),
            [93] => Some(Attr::Foreground(Color::Named(NamedColor::BrightYellow))),
            [94] => Some(Attr::Foreground(Color::Named(NamedColor::BrightBlue))),
            [95] => Some(Attr::Foreground(Color::Named(NamedColor::BrightMagenta))),
            [96] => Some(Attr::Foreground(Color::Named(NamedColor::BrightCyan))),
            [97] => Some(Attr::Foreground(Color::Named(NamedColor::BrightWhite))),
            [100] => Some(Attr::Background(Color::Named(NamedColor::BrightBlack))),
            [101] => Some(Attr::Background(Color::Named(NamedColor::BrightRed))),
            [102] => Some(Attr::Background(Color::Named(NamedColor::BrightGreen))),
            [103] => Some(Attr::Background(Color::Named(NamedColor::BrightYellow))),
            [104] => Some(Attr::Background(Color::Named(NamedColor::BrightBlue))),
            [105] => Some(Attr::Background(Color::Named(NamedColor::BrightMagenta))),
            [106] => Some(Attr::Background(Color::Named(NamedColor::BrightCyan))),
            [107] => Some(Attr::Background(Color::Named(NamedColor::BrightWhite))),
            _ => None,
        };

        match attr {
            Some(attr) => handler.terminal_attribute(attr),
            None => continue,
        }
    }
}

/// Handle colon separated rgb color escape sequence.
#[inline]
fn handle_colon_rgb(params: &[u16]) -> Option<Color> {
    let rgb_start = if params.len() > 4 { 2 } else { 1 };
    let rgb_iter = params[rgb_start..].iter().copied();
    let mut iter = std::iter::once(params[0]).chain(rgb_iter);

    parse_sgr_color(&mut iter)
}

/// Parse a color specifier from list of attributes.
fn parse_sgr_color(params: &mut dyn Iterator<Item = u16>) -> Option<Color> {
    match params.next() {
        Some(2) => Some(Color::Spec(Rgb {
            r: u8::try_from(params.next()?).ok()?,
            g: u8::try_from(params.next()?).ok()?,
            b: u8::try_from(params.next()?).ok()?,
        })),
        Some(5) => Some(Color::Indexed(u8::try_from(params.next()?).ok()?)),
        _ => None,
    }
}

/// `Mode::new` (private in vte).
fn mode_new(mode: u16) -> Mode {
    match mode {
        4 => Mode::Named(NamedMode::Insert),
        20 => Mode::Named(NamedMode::LineFeedNewLine),
        _ => Mode::Unknown(mode),
    }
}

/// `PrivateMode::new` (private in vte).
fn private_mode_new(mode: u16) -> PrivateMode {
    use NamedPrivateMode as N;
    let named = match mode {
        1 => N::CursorKeys,
        3 => N::ColumnMode,
        6 => N::Origin,
        7 => N::LineWrap,
        12 => N::BlinkingCursor,
        25 => N::ShowCursor,
        1000 => N::ReportMouseClicks,
        1002 => N::ReportCellMouseMotion,
        1003 => N::ReportAllMouseMotion,
        1004 => N::ReportFocusInOut,
        1005 => N::Utf8Mouse,
        1006 => N::SgrMouse,
        1007 => N::AlternateScroll,
        1042 => N::UrgencyHints,
        1049 => N::SwapScreenAndSetRestoreCursor,
        2004 => N::BracketedPaste,
        2026 => N::SyncUpdate,
        _ => return PrivateMode::Unknown(mode),
    };
    PrivateMode::Named(named)
}
