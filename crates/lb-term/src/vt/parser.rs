//! The VT parser state machine, forked from `vte` 0.15.0 (`src/lib.rs`, Apache-2.0 OR MIT;
//! see `LICENSE-MIT` in this folder). Changes: ground-state text is handed to
//! [`Perform::print_str`] as a whole `&str`, the ESC search is not repeated after each
//! invalid UTF-8 byte, string buffers are bounded and freed, and [`Parser::unfinished`] gives
//! the sequence being read (for snapshots).

use core::str;

use super::params::{MAX_PARAMS, Params};

const MAX_INTERMEDIATES: usize = 2;
const MAX_OSC_PARAMS: usize = 16;
/// Fork addition: more OSC parameters than that, kept apart (OSC 4 with every colour has 513).
const MAX_OSC_MORE: usize = 1024;
const MAX_OSC_RAW: usize = 1024;
/// Fork addition: largest APC string kept (kitty graphics chunks are 4 KiB, but a single
/// unchunked transmission may be large). Longer strings are dropped whole.
const MAX_APC: usize = 64 << 20;
/// Fork addition: largest OSC string kept (vte had no limit, so one unterminated OSC could take
/// all memory). Room for the largest inline image accepted (96 MiB, as base64). Longer strings
/// are dropped whole.
const MAX_OSC: usize = 129 << 20;
/// Fork addition: string buffers that grew past this are freed once the string ends.
const KEEP_BUF: usize = 64 << 10;

/// Parser for raw _VTE_ protocol which delegates actions to a [`Perform`]
///
/// [`Perform`]: trait.Perform.html
///
/// Generic over the value for the size of the raw Operating System Command
/// buffer. Only used when the `std` feature is not enabled.
#[derive(Default)]
pub struct Parser<const OSC_RAW_BUF_SIZE: usize = MAX_OSC_RAW> {
    state: State,
    intermediates: [u8; MAX_INTERMEDIATES],
    intermediate_idx: usize,
    params: Params,
    param: u16,
    osc_raw: Vec<u8>,
    osc_params: [(usize, usize); MAX_OSC_PARAMS],
    osc_num_params: usize,
    /// Fork addition: parameters after the first `MAX_OSC_PARAMS`.
    osc_more: Vec<(usize, usize)>,
    /// Fork addition: the OSC string exceeded `MAX_OSC` and will be dropped.
    osc_overflow: bool,
    ignoring: bool,
    partial_utf8: [u8; 4],
    partial_utf8_len: usize,
    /// Fork addition: the SOS/PM/APC string being read is an APC (kept, not ignored).
    apc: bool,
    /// Fork addition: the APC string exceeded `MAX_APC` and will be dropped.
    apc_overflow: bool,
    apc_raw: Vec<u8>,
}

impl<const OSC_RAW_BUF_SIZE: usize> Parser<OSC_RAW_BUF_SIZE> {
    #[inline]
    fn params(&self) -> &Params {
        &self.params
    }

    #[inline]
    fn intermediates(&self) -> &[u8] {
        &self.intermediates[..self.intermediate_idx]
    }

    /// Fork addition: append the bytes that bring a new parser to this one's state, i.e. the
    /// character or sequence being read (nothing between sequences). Controls inside it took
    /// effect already and are left out. `dcs`: the DCS string so far, from its `ESC P`, when
    /// its handler kept it; without it the rest of the string is made to be ignored.
    pub fn unfinished(&self, dcs: Option<&[u8]>, out: &mut Vec<u8>) {
        // Parameters, private markers and intermediates of a CSI or DCS. `<` after a parameter
        // makes the parser ignore the rest of the sequence.
        let collected = |out: &mut Vec<u8>, ignore: bool| {
            if ignore || self.ignoring {
                out.extend_from_slice(b"0<");
                return;
            }
            let private = self
                .intermediates()
                .iter()
                .take_while(|b| (0x3C..=0x3F).contains(*b))
                .count();
            let (private, rest) = self.intermediates().split_at(private);
            out.extend_from_slice(private);
            let open = self.params.open();
            let closed = self.params.len() - open.len();
            let mut read = 0;
            for p in &self.params {
                if read >= closed {
                    break;
                }
                read += p.len();
                for (i, v) in p.iter().enumerate() {
                    let sep = if i + 1 == p.len() { ';' } else { ':' };
                    out.extend_from_slice(format!("{v}{sep}").as_bytes());
                }
            }
            for v in open {
                out.extend_from_slice(format!("{v}:").as_bytes());
            }
            // A `0` is only needed where no parameter may start any more.
            let first = matches!(self.state, State::CsiParam | State::DcsParam)
                && self.params.is_empty()
                && private.is_empty();
            if self.param != 0 || first {
                out.extend_from_slice(self.param.to_string().as_bytes());
            }
            out.extend_from_slice(rest);
        };
        match self.state {
            State::Ground => {
                out.extend_from_slice(&self.partial_utf8[..self.partial_utf8_len]);
            }
            State::Escape => out.push(0x1B),
            State::EscapeIntermediate => {
                out.push(0x1B);
                out.extend_from_slice(self.intermediates());
                if self.ignoring {
                    out.push(b' ');
                }
            }
            State::CsiEntry | State::CsiParam | State::CsiIntermediate | State::CsiIgnore => {
                out.extend_from_slice(b"\x1b[");
                collected(out, self.state == State::CsiIgnore);
            }
            State::DcsEntry | State::DcsParam | State::DcsIntermediate | State::DcsIgnore => {
                out.extend_from_slice(b"\x1bP");
                match self.state {
                    // Too much of something, not malformed: the final byte still starts a string,
                    // which other bytes end.
                    State::DcsIntermediate if self.ignoring => {
                        out.extend_from_slice(&[b' '; MAX_INTERMEDIATES + 1]);
                    }
                    State::DcsParam if self.ignoring => {
                        out.extend_from_slice(&[b';'; MAX_PARAMS + 1]);
                    }
                    _ => collected(out, self.state == State::DcsIgnore),
                }
            }
            // `~`: a DCS nothing handles.
            State::DcsPassthrough => out.extend_from_slice(dcs.unwrap_or(b"\x1bP~")),
            State::OscString => {
                out.extend_from_slice(b"\x1b]");
                let mut at = 0;
                let first = &self.osc_params[..self.osc_num_params];
                for &(start, end) in first.iter().chain(&self.osc_more) {
                    out.extend_from_slice(&self.osc_raw[start..end]);
                    out.push(b';');
                    at = end;
                }
                out.extend_from_slice(&self.osc_raw[at..]);
            }
            State::SosPmApcString if self.apc && !self.apc_overflow => {
                out.extend_from_slice(b"\x1b_");
                out.extend_from_slice(&self.apc_raw);
            }
            State::SosPmApcString => out.extend_from_slice(b"\x1bX"),
        }
    }

    /// Advance the parser state.
    ///
    /// Requires a [`Perform`] implementation to handle the triggered actions.
    ///
    /// [`Perform`]: trait.Perform.html
    #[inline]
    pub fn advance<P: Perform>(&mut self, performer: &mut P, bytes: &[u8]) {
        let mut i = 0;

        // Handle partial codepoints from previous calls to `advance`.
        if self.partial_utf8_len != 0 {
            i += self.advance_partial_utf8(performer, bytes);
        }

        while i != bytes.len() {
            match self.state {
                State::Ground => i += self.advance_ground(performer, &bytes[i..]),
                State::CsiEntry | State::CsiParam if matches!(bytes[i], b'0'..=b'9' | b';') => {
                    i += self.advance_csi_params(&bytes[i..]);
                }
                State::SosPmApcString if self.apc && !matches!(bytes[i], 0x18 | 0x1A | 0x1B) => {
                    i += self.advance_apc_run(&bytes[i..]);
                }
                State::DcsPassthrough if matches!(bytes[i], 0x20..=0x7E) => {
                    i += self.advance_dcs_run(performer, &bytes[i..]);
                }
                _ => {
                    // Inlining it results in worse codegen.
                    let byte = bytes[i];
                    self.change_state(performer, byte);
                    i += 1;
                }
            }
        }
    }

    /// Partially advance the parser state.
    ///
    /// This is equivalent to [`Self::advance`], but stops when
    /// [`Perform::terminated`] is true after reading a byte.
    ///
    /// Returns the number of bytes read before termination.
    ///
    /// See [`Perform::advance`] for more details.
    #[inline]
    #[must_use = "Returned value should be used to processs the remaining bytes"]
    pub fn advance_until_terminated<P: Perform>(
        &mut self,
        performer: &mut P,
        bytes: &[u8],
    ) -> usize {
        let mut i = 0;

        // Handle partial codepoints from previous calls to `advance`.
        if self.partial_utf8_len != 0 {
            i += self.advance_partial_utf8(performer, bytes);
        }

        while i != bytes.len() && !performer.terminated() {
            match self.state {
                State::Ground => i += self.advance_ground(performer, &bytes[i..]),
                State::CsiEntry | State::CsiParam if matches!(bytes[i], b'0'..=b'9' | b';') => {
                    i += self.advance_csi_params(&bytes[i..]);
                }
                State::SosPmApcString if self.apc && !matches!(bytes[i], 0x18 | 0x1A | 0x1B) => {
                    i += self.advance_apc_run(&bytes[i..]);
                }
                State::DcsPassthrough if matches!(bytes[i], 0x20..=0x7E) => {
                    i += self.advance_dcs_run(performer, &bytes[i..]);
                }
                _ => {
                    // Inlining it results in worse codegen.
                    let byte = bytes[i];
                    self.change_state(performer, byte);
                    i += 1;
                }
            }
        }

        i
    }

    #[inline(always)]
    fn change_state<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match self.state {
            State::CsiEntry => self.advance_csi_entry(performer, byte),
            State::CsiIgnore => self.advance_csi_ignore(performer, byte),
            State::CsiIntermediate => self.advance_csi_intermediate(performer, byte),
            State::CsiParam => self.advance_csi_param(performer, byte),
            State::DcsEntry => self.advance_dcs_entry(performer, byte),
            State::DcsIgnore => self.anywhere(performer, byte),
            State::DcsIntermediate => self.advance_dcs_intermediate(performer, byte),
            State::DcsParam => self.advance_dcs_param(performer, byte),
            State::DcsPassthrough => self.advance_dcs_passthrough(performer, byte),
            State::Escape => self.advance_esc(performer, byte),
            State::EscapeIntermediate => self.advance_esc_intermediate(performer, byte),
            State::OscString => self.advance_osc_string(performer, byte),
            State::SosPmApcString => self.advance_sos_pm_apc(performer, byte),
            State::Ground => unreachable!(),
        }
    }

    #[inline(always)]
    fn advance_csi_entry<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
            0x20..=0x2F => {
                self.action_collect(byte);
                self.state = State::CsiIntermediate
            }
            0x30..=0x39 => {
                self.action_paramnext(byte);
                self.state = State::CsiParam
            }
            0x3A => {
                self.action_subparam();
                self.state = State::CsiParam
            }
            0x3B => {
                self.action_param();
                self.state = State::CsiParam
            }
            0x3C..=0x3F => {
                self.action_collect(byte);
                self.state = State::CsiParam
            }
            0x40..=0x7E => self.action_csi_dispatch(performer, byte),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_csi_ignore<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
            0x20..=0x3F => (),
            0x40..=0x7E => self.state = State::Ground,
            0x7F => (),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_csi_intermediate<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
            0x20..=0x2F => self.action_collect(byte),
            0x30..=0x3F => self.state = State::CsiIgnore,
            0x40..=0x7E => self.action_csi_dispatch(performer, byte),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_csi_param<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
            0x20..=0x2F => {
                self.action_collect(byte);
                self.state = State::CsiIntermediate
            }
            0x30..=0x39 => self.action_paramnext(byte),
            0x3A => self.action_subparam(),
            0x3B => self.action_param(),
            0x3C..=0x3F => self.state = State::CsiIgnore,
            0x40..=0x7E => self.action_csi_dispatch(performer, byte),
            0x7F => (),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_dcs_entry<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => (),
            0x20..=0x2F => {
                self.action_collect(byte);
                self.state = State::DcsIntermediate
            }
            0x30..=0x39 => {
                self.action_paramnext(byte);
                self.state = State::DcsParam
            }
            0x3A => {
                self.action_subparam();
                self.state = State::DcsParam
            }
            0x3B => {
                self.action_param();
                self.state = State::DcsParam
            }
            0x3C..=0x3F => {
                self.action_collect(byte);
                self.state = State::DcsParam
            }
            0x40..=0x7E => self.action_hook(performer, byte),
            0x7F => (),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_dcs_intermediate<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => (),
            0x20..=0x2F => self.action_collect(byte),
            0x30..=0x3F => self.state = State::DcsIgnore,
            0x40..=0x7E => self.action_hook(performer, byte),
            0x7F => (),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_dcs_param<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => (),
            0x20..=0x2F => {
                self.action_collect(byte);
                self.state = State::DcsIntermediate
            }
            0x30..=0x39 => self.action_paramnext(byte),
            0x3A => self.action_subparam(),
            0x3B => self.action_param(),
            0x3C..=0x3F => self.state = State::DcsIgnore,
            0x40..=0x7E => self.action_hook(performer, byte),
            0x7F => (),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_dcs_passthrough<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x7E => performer.put(byte),
            0x18 | 0x1A => {
                // Fork: cancelled, not ended (xterm drops the string).
                performer.cancel();
                performer.execute(byte);
                self.state = State::Ground
            }
            0x1B => {
                performer.unhook();
                self.reset_params();
                self.state = State::Escape
            }
            0x7F => (),
            0x9C => {
                performer.unhook();
                self.state = State::Ground
            }
            _ => (),
        }
    }

    #[inline(always)]
    fn advance_esc<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
            0x20..=0x2F => {
                self.action_collect(byte);
                self.state = State::EscapeIntermediate
            }
            0x30..=0x4F => {
                performer.esc_dispatch(self.intermediates(), self.ignoring, byte);
                self.state = State::Ground
            }
            0x50 => {
                self.reset_params();
                self.state = State::DcsEntry
            }
            0x51..=0x57 => {
                performer.esc_dispatch(self.intermediates(), self.ignoring, byte);
                self.state = State::Ground
            }
            0x58 => {
                self.apc = false;
                self.state = State::SosPmApcString
            }
            0x59..=0x5A => {
                performer.esc_dispatch(self.intermediates(), self.ignoring, byte);
                self.state = State::Ground
            }
            0x5B => {
                self.reset_params();
                self.state = State::CsiEntry
            }
            0x5C => {
                performer.esc_dispatch(self.intermediates(), self.ignoring, byte);
                self.state = State::Ground
            }
            0x5D => {
                self.osc_raw.clear();
                self.osc_num_params = 0;
                self.osc_more.clear();
                self.osc_overflow = false;
                self.state = State::OscString
            }
            0x5E..=0x5F => {
                self.apc = byte == 0x5F;
                self.apc_overflow = false;
                self.apc_raw.clear();
                self.state = State::SosPmApcString
            }
            0x60..=0x7E => {
                performer.esc_dispatch(self.intermediates(), self.ignoring, byte);
                self.state = State::Ground
            }
            // Anywhere.
            0x18 | 0x1A => {
                performer.execute(byte);
                self.state = State::Ground
            }
            0x1B => (),
            _ => (),
        }
    }

    #[inline(always)]
    fn advance_esc_intermediate<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x17 | 0x19 | 0x1C..=0x1F => performer.execute(byte),
            0x20..=0x2F => self.action_collect(byte),
            0x30..=0x7E => {
                performer.esc_dispatch(self.intermediates(), self.ignoring, byte);
                self.state = State::Ground
            }
            0x7F => (),
            _ => self.anywhere(performer, byte),
        }
    }

    #[inline(always)]
    fn advance_osc_string<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x00..=0x06 | 0x08..=0x17 | 0x19 | 0x1C..=0x1F => (),
            0x07 => {
                self.osc_end(performer, byte);
                self.state = State::Ground
            }
            0x18 | 0x1A => {
                // Fork: cancelled, not ended (xterm drops the string).
                self.osc_clear();
                performer.execute(byte);
                self.state = State::Ground
            }
            0x1B => {
                self.osc_end(performer, byte);
                self.reset_params();
                self.state = State::Escape
            }
            0x3B => self.action_osc_put_param(),
            _ => self.action_osc_put(byte),
        }
    }

    /// Fork addition: SOS/PM/APC string bytes. SOS and PM are ignored as in vte; an APC is
    /// collected and handed to [`Perform::apc_dispatch`] when ESC (the start of ST) ends it.
    /// CAN/SUB abort it.
    #[inline(always)]
    fn advance_sos_pm_apc<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        if self.apc {
            match byte {
                0x1B => {
                    if !self.apc_overflow {
                        performer.apc_dispatch(&self.apc_raw);
                    }
                    self.apc_end();
                }
                0x18 | 0x1A => self.apc_end(),
                _ => self.apc_push(&[byte]),
            }
        }
        self.anywhere(performer, byte)
    }

    fn apc_end(&mut self) {
        self.apc = false;
        self.apc_overflow = false;
        self.apc_raw.clear();
        if self.apc_raw.capacity() > KEEP_BUF {
            self.apc_raw = Vec::new();
        }
    }

    #[inline]
    fn apc_push(&mut self, bytes: &[u8]) {
        if self.apc_overflow {
            return;
        }
        if self.apc_raw.len() + bytes.len() > MAX_APC {
            self.apc_overflow = true;
            self.apc_raw = Vec::new();
            return;
        }
        self.apc_raw.extend_from_slice(bytes);
    }

    /// Fork addition: a run of APC bytes up to the next CAN, SUB or ESC.
    #[inline]
    fn advance_apc_run(&mut self, bytes: &[u8]) -> usize {
        let n = memchr::memchr3(0x18, 0x1A, 0x1B, bytes).unwrap_or(bytes.len());
        self.apc_push(&bytes[..n]);
        n
    }

    /// Fork addition: a run of printable DCS passthrough bytes (0x20..=0x7E), handed over at
    /// once; same effect as `put` for each.
    #[inline]
    fn advance_dcs_run<P: Perform>(&mut self, performer: &mut P, bytes: &[u8]) -> usize {
        let n = bytes
            .iter()
            .position(|b| !matches!(b, 0x20..=0x7E))
            .unwrap_or(bytes.len());
        performer.put_slice(&bytes[..n]);
        n
    }

    #[inline(always)]
    fn anywhere<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        match byte {
            0x18 | 0x1A => {
                performer.execute(byte);
                self.state = State::Ground
            }
            0x1B => {
                self.reset_params();
                self.state = State::Escape
            }
            _ => (),
        }
    }

    #[inline]
    fn action_csi_dispatch<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        if self.params.is_full() {
            self.ignoring = true;
        } else {
            self.params.push(self.param);
        }
        performer.csi_dispatch(
            self.params(),
            self.intermediates(),
            self.ignoring,
            byte as char,
        );

        self.state = State::Ground
    }

    #[inline]
    fn action_hook<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        if self.params.is_full() {
            self.ignoring = true;
        } else {
            self.params.push(self.param);
        }
        performer.hook(
            self.params(),
            self.intermediates(),
            self.ignoring,
            byte as char,
        );
        self.state = State::DcsPassthrough;
    }

    #[inline]
    fn action_collect(&mut self, byte: u8) {
        if self.intermediate_idx == MAX_INTERMEDIATES {
            self.ignoring = true;
        } else {
            self.intermediates[self.intermediate_idx] = byte;
            self.intermediate_idx += 1;
        }
    }

    /// Advance to the next subparameter.
    #[inline]
    fn action_subparam(&mut self) {
        if self.params.is_full() {
            self.ignoring = true;
        } else {
            self.params.extend(self.param);
            self.param = 0;
        }
    }

    /// Advance to the next parameter.
    #[inline]
    fn action_param(&mut self) {
        if self.params.is_full() {
            self.ignoring = true;
        } else {
            self.params.push(self.param);
            self.param = 0;
        }
    }

    /// Advance inside the parameter without terminating it.
    #[inline]
    fn action_paramnext(&mut self, byte: u8) {
        if self.params.is_full() {
            self.ignoring = true;
        } else {
            // Continue collecting bytes into param.
            self.param = self.param.saturating_mul(10);
            self.param = self.param.saturating_add((byte - b'0') as u16);
        }
    }

    /// Add OSC param separator.
    #[inline]
    fn action_osc_put_param(&mut self) {
        let idx = self.osc_raw.len();

        let param_idx = self.osc_num_params;
        match param_idx {
            // First param is special - 0 to current byte index.
            0 => self.osc_params[param_idx] = (0, idx),

            // Fork: vte dropped these.
            MAX_OSC_PARAMS => {
                if self.osc_more.len() < MAX_OSC_MORE {
                    let prev = self
                        .osc_more
                        .last()
                        .unwrap_or(&self.osc_params[param_idx - 1]);
                    self.osc_more.push((prev.1, idx));
                }
                return;
            }

            // All other params depend on previous indexing.
            _ => {
                let prev = self.osc_params[param_idx - 1];
                let begin = prev.1;
                self.osc_params[param_idx] = (begin, idx);
            }
        }

        self.osc_num_params += 1;
    }

    #[inline(always)]
    fn action_osc_put(&mut self, byte: u8) {
        if self.osc_raw.len() >= MAX_OSC {
            self.osc_overflow = true;
        } else {
            self.osc_raw.push(byte);
        }
    }

    fn osc_end<P: Perform>(&mut self, performer: &mut P, byte: u8) {
        self.action_osc_put_param();
        if !self.osc_overflow {
            self.osc_dispatch(performer, byte);
        }
        self.osc_clear();
    }

    fn osc_clear(&mut self) {
        self.osc_raw.clear();
        if self.osc_raw.capacity() > KEEP_BUF {
            self.osc_raw = Vec::new();
        }
        self.osc_num_params = 0;
        if !self.osc_more.is_empty() {
            self.osc_more = Vec::new();
        }
        self.osc_overflow = false;
    }

    /// Reset escape sequence parameters and intermediates.
    #[inline]
    fn reset_params(&mut self) {
        self.intermediate_idx = 0;
        self.ignoring = false;
        self.param = 0;

        self.params.clear();
    }

    /// Separate method for osc_dispatch that borrows self as read-only
    ///
    /// The aliasing is needed here for multiple slices into self.osc_raw
    #[inline]
    fn osc_dispatch<P: Perform>(&self, performer: &mut P, byte: u8) {
        // Safe replacement for vte's MaybeUninit array: 16 empty slices are free to build.
        let mut slices: [&[u8]; MAX_OSC_PARAMS] = [&[]; MAX_OSC_PARAMS];
        let num_params = self.osc_num_params;
        for (slice, &(start, end)) in slices.iter_mut().zip(&self.osc_params[..num_params]) {
            *slice = &self.osc_raw[start..end];
        }
        if !self.osc_more.is_empty() {
            let more = self
                .osc_more
                .iter()
                .map(|&(start, end)| &self.osc_raw[start..end]);
            let all: Vec<&[u8]> = slices.iter().copied().chain(more).collect();
            return performer.osc_dispatch(&all, byte == 0x07);
        }
        performer.osc_dispatch(&slices[..num_params], byte == 0x07);
    }

    /// Advance the parser state from ground.
    ///
    /// The ground state is handled separately since it can only be left using
    /// the escape character (`\x1b`). This allows more efficient parsing by
    /// using SIMD search with [`memchr`].
    ///
    /// Fork change: after an invalid UTF-8 sequence vte returns and searches for the next ESC
    /// again; this loops over the rest of the same ESC-free span instead. The callbacks and
    /// their order are the same (ground callbacks never set `terminated`).
    #[inline]
    fn advance_ground<P: Perform>(&mut self, performer: &mut P, bytes: &[u8]) -> usize {
        // Find the next escape character.
        let num_bytes = bytes.len();
        let plain_chars = memchr::memchr(0x1B, bytes).unwrap_or(num_bytes);

        // If the next character is ESC, just process it and short-circuit.
        if plain_chars == 0 {
            return self.enter_escape(performer, bytes);
        }

        let mut start = 0;
        loop {
            start += performer.print_bytes(&bytes[start..plain_chars]);
            if start == plain_chars {
                break;
            }
            let text = &bytes[start..plain_chars];
            match str::from_utf8(text) {
                Ok(parsed) => {
                    performer.print_str(parsed);
                    break;
                }
                // Handle invalid and partial utf8.
                Err(err) => {
                    // Dispatch all the valid bytes.
                    let valid_bytes = err.valid_up_to();
                    let parsed = str::from_utf8(&text[..valid_bytes]).unwrap_or_default();
                    performer.print_str(parsed);

                    match err.error_len() {
                        Some(len) => {
                            // Execute C1 escapes or emit replacement character.
                            if len == 1 && text[valid_bytes] <= 0x9F {
                                performer.execute(text[valid_bytes]);
                            } else {
                                performer.print('\u{FFFD}');
                            }

                            // Restart processing after the invalid bytes.
                            start += valid_bytes + len;
                            if start == plain_chars {
                                break;
                            }
                        }
                        None => {
                            if plain_chars < num_bytes {
                                // Process bytes cut off by escape.
                                performer.print('\u{FFFD}');
                                break;
                            }
                            // Process bytes cut off by the buffer end.
                            let extra = &text[valid_bytes..];
                            let partial_len = self.partial_utf8_len + extra.len();
                            self.partial_utf8[self.partial_utf8_len..partial_len]
                                .copy_from_slice(extra);
                            self.partial_utf8_len = partial_len;
                            return num_bytes;
                        }
                    }
                }
            }
        }

        // If there's another character, it must be escape so process it directly.
        if plain_chars < num_bytes {
            plain_chars + self.enter_escape(performer, &bytes[plain_chars..])
        } else {
            plain_chars
        }
    }

    /// `bytes` starts with ESC, parser in ground state. Fork addition: a complete
    /// `ESC [ <digits and ;> <final>` (at most 16 params; no private marker, intermediate,
    /// sub-parameter or embedded control) is dispatched here in one go, with the parameter
    /// values vte would build (empty = 0, saturating at 65535). Its state afterwards is ground,
    /// as after vte's own dispatch; the leftover param fields are reset before any later use.
    /// These dispatches never set `terminated` (only `CSI ? 2026 h` does). Anything else: ESC
    /// is consumed and the state machine continues as in vte.
    #[inline]
    fn enter_escape<P: Perform>(&mut self, performer: &mut P, bytes: &[u8]) -> usize {
        if bytes.get(1) == Some(&b'[') {
            let mut params = Params::default();
            let mut param: u16 = 0;
            for (i, &b) in bytes.iter().enumerate().skip(2) {
                match b {
                    b'0'..=b'9' => {
                        param = param.saturating_mul(10).saturating_add(u16::from(b - b'0'));
                    }
                    b';' if params.len() < 15 => {
                        params.push(param);
                        param = 0;
                    }
                    0x40..=0x7E => {
                        params.push(param);
                        performer.csi_dispatch(&params, &[], false, b as char);
                        return i + 1;
                    }
                    _ => break,
                }
            }
        }
        self.state = State::Escape;
        self.reset_params();
        1
    }

    /// Fork addition: digits and `;` in CSI entry/param state, in a tight loop. Same actions
    /// as `advance_csi_entry` / `advance_csi_param` for these bytes (both end in `CsiParam`);
    /// neither can terminate the parser. `bytes[0]` is a digit or `;`.
    #[inline]
    fn advance_csi_params(&mut self, bytes: &[u8]) -> usize {
        let mut n = 0;
        for &byte in bytes {
            match byte {
                b'0'..=b'9' => self.action_paramnext(byte),
                b';' => self.action_param(),
                _ => break,
            }
            n += 1;
        }
        self.state = State::CsiParam;
        n
    }

    /// Advance the parser while processing a partial utf8 codepoint.
    #[inline]
    fn advance_partial_utf8<P: Perform>(&mut self, performer: &mut P, bytes: &[u8]) -> usize {
        // Try to copy up to 3 more characters, to ensure the codepoint is complete.
        let old_bytes = self.partial_utf8_len;
        let to_copy = bytes.len().min(self.partial_utf8.len() - old_bytes);
        self.partial_utf8[old_bytes..old_bytes + to_copy].copy_from_slice(&bytes[..to_copy]);
        self.partial_utf8_len += to_copy;

        // Parse the unicode character.
        match str::from_utf8(&self.partial_utf8[..self.partial_utf8_len]) {
            // If the entire buffer is valid, use the first character and continue parsing.
            Ok(parsed) => {
                let c = parsed.chars().next().unwrap_or('\u{FFFD}');
                performer.print(c);

                self.partial_utf8_len = 0;
                c.len_utf8() - old_bytes
            }
            Err(err) => {
                let valid_bytes = err.valid_up_to();
                // If we have any valid bytes, that means we partially copied another
                // utf8 character into `partial_utf8`. Since we only care about the
                // first character, we just ignore the rest.
                if valid_bytes > 0 {
                    let c = str::from_utf8(&self.partial_utf8[..valid_bytes])
                        .ok()
                        .and_then(|s| s.chars().next())
                        .unwrap_or('\u{FFFD}');

                    performer.print(c);

                    self.partial_utf8_len = 0;
                    return valid_bytes - old_bytes;
                }

                match err.error_len() {
                    // If the partial character was also invalid, emit the replacement
                    // character.
                    Some(invalid_len) => {
                        performer.print('�');

                        self.partial_utf8_len = 0;
                        invalid_len - old_bytes
                    }
                    // If the character still isn't complete, wait for more data.
                    None => to_copy,
                }
            }
        }
    }
}

#[derive(PartialEq, Eq, Debug, Default, Copy, Clone)]
enum State {
    CsiEntry,
    CsiIgnore,
    CsiIntermediate,
    CsiParam,
    DcsEntry,
    DcsIgnore,
    DcsIntermediate,
    DcsParam,
    DcsPassthrough,
    Escape,
    EscapeIntermediate,
    OscString,
    SosPmApcString,
    #[default]
    Ground,
}

/// Performs actions requested by the Parser
///
/// Actions in this case mean, for example, handling a CSI escape sequence
/// describing cursor movement, or simply printing characters to the screen.
///
/// The methods on this type correspond to actions described in
/// <http://vt100.net/emu/dec_ansi_parser>. I've done my best to describe them in
/// a useful way in my own words for completeness, but the site should be
/// referenced if something isn't clear. If the site disappears at some point in
/// the future, consider checking archive.org.
pub trait Perform {
    /// Draw a character to the screen and update states.
    fn print(&mut self, _c: char) {}

    /// Execute a C0 or C1 control function.
    fn execute(&mut self, _byte: u8) {}

    /// Ground-state bytes without ESC (fork addition): consume a valid-UTF-8 prefix with the
    /// same effect as `print_str` on it; return its length. Default: nothing.
    #[inline]
    fn print_bytes(&mut self, _bytes: &[u8]) -> usize {
        0
    }

    /// Ground-state text without ESC (fork addition). Must behave exactly like vte's
    /// per-char dispatch: C0 and C1 controls go to `execute`, everything else to `print`.
    #[inline]
    fn print_str(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\x00'..='\x1f' | '\u{80}'..='\u{9f}' => self.execute(c as u8),
                _ => self.print(c),
            }
        }
    }

    /// Invoked when a final character arrives in first part of device control
    /// string.
    ///
    /// The control function should be determined from the private marker, final
    /// character, and execute with a parameter list. A handler should be
    /// selected for remaining characters in the string; the handler
    /// function should subsequently be called by `put` for every character in
    /// the control string.
    ///
    /// The `ignore` flag indicates that more than two intermediates arrived and
    /// subsequent characters were ignored.
    fn hook(&mut self, _params: &Params, _intermediates: &[u8], _ignore: bool, _action: char) {}

    /// Pass bytes as part of a device control string to the handle chosen in
    /// `hook`. C0 controls will also be passed to the handler.
    fn put(&mut self, _byte: u8) {}

    /// Fork addition: several DCS passthrough bytes at once; same as `put` for each.
    #[inline]
    fn put_slice(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.put(b);
        }
    }

    /// Fork addition: a complete APC string (`ESC _ ... ESC \`), without the introducer and
    /// terminator. vte ignores APC; the default does too.
    fn apc_dispatch(&mut self, _data: &[u8]) {}

    /// Called when a device control string is terminated.
    ///
    /// The previously selected handler should be notified that the DCS has
    /// terminated.
    fn unhook(&mut self) {}

    /// Fork addition: CAN or SUB cut the DCS off, so nothing of it counts.
    fn cancel(&mut self) {}

    /// Dispatch an operating system command.
    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {}

    /// A final character has arrived for a CSI sequence
    ///
    /// The `ignore` flag indicates that either more than two intermediates
    /// arrived or the number of parameters exceeded the maximum supported
    /// length, and subsequent characters were ignored.
    fn csi_dispatch(
        &mut self,
        _params: &Params,
        _intermediates: &[u8],
        _ignore: bool,
        _action: char,
    ) {
    }

    /// The final character of an escape sequence has arrived.
    ///
    /// The `ignore` flag indicates that more than two intermediates arrived and
    /// subsequent characters were ignored.
    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, _byte: u8) {}

    /// Whether the parser should terminate prematurely.
    ///
    /// This can be used in conjunction with
    /// [`Parser::advance_until_terminated`] to terminate the parser after
    /// receiving certain escape sequences like synchronized updates.
    ///
    /// This is checked after every parsed byte, so no expensive computation
    /// should take place in this function.
    #[inline(always)]
    fn terminated(&self) -> bool {
        false
    }
}
