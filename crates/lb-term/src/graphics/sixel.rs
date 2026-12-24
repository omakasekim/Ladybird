//! Sixel decoder (DCS P1;P2;P3 q ... ST). Streaming: bytes arrive via `feed`.
//!
//! The web client (`lb-web`) includes this file with `#[path]`: keep it free of everything else in
//! this crate.

use std::time::Instant;

const DEADLINE_CHECK_INTERVAL: usize = 64 * 1024;
const PREALLOC_MAX_PIXELS: u64 = 4 << 20;

/// VT340 default 16-colour palette (RGB percentages converted to 0..=255).
const VT340_DEFAULT_PALETTE: [[u8; 4]; 16] = [
    [0, 0, 0, 255],       //  0:  0,  0,  0
    [51, 51, 204, 255],   //  1: 20, 20, 80 (blue)
    [204, 33, 33, 255],   //  2: 80, 13, 13 (red)
    [51, 204, 51, 255],   //  3: 20, 80, 20 (green)
    [204, 51, 204, 255],  //  4: 80, 20, 80 (magenta)
    [51, 204, 204, 255],  //  5: 20, 80, 80 (cyan)
    [204, 204, 51, 255],  //  6: 80, 80, 20 (yellow)
    [135, 135, 135, 255], //  7: 53, 53, 53 (gray 50%)
    [66, 66, 66, 255],    //  8: 26, 26, 26 (gray 25%)
    [84, 84, 153, 255],   //  9: 33, 33, 60
    [153, 66, 66, 255],   // 10: 60, 26, 26
    [84, 153, 84, 255],   // 11: 33, 60, 33
    [153, 84, 153, 255],  // 12: 60, 33, 60
    [84, 153, 153, 255],  // 13: 33, 60, 60
    [153, 153, 84, 255],  // 14: 60, 60, 33
    [204, 204, 204, 255], // 15: 80, 80, 80 (gray 75%)
];

/// A decoded sixel image, RGBA8, row-major, `width * height * 4` bytes.
pub(crate) struct Sixel {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What stops an image that takes too long: a few bytes can ask for millions of pixels.
pub(crate) trait Guard {
    /// Asked every [`DEADLINE_CHECK_INTERVAL`] bytes and at the end.
    fn late(&mut self) -> bool;
    /// About to fill `pixels` for one sixel. False: do not.
    #[inline]
    fn may_fill(&mut self, _pixels: u64) -> bool {
        true
    }
    /// About to make room for an image of `pixels`. False: do not.
    #[inline]
    fn may_grow(&mut self, _pixels: u64) -> bool {
        true
    }
}

/// A deadline.
impl Guard for Instant {
    fn late(&mut self) -> bool {
        Instant::now() >= *self
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Normal,
    Raster,
    Color,
    Repeat,
}

pub(crate) struct SixelDecoder<G = Instant> {
    bg: [u8; 4],
    max_w: u32,
    max_h: u32,
    guard: G,
    bytes_since_check: usize,

    regs: [[u8; 4]; 256],
    color_idx: u8,

    state: State,
    params: [u32; 5],
    param_idx: usize,
    has_param: bool,

    x: u32,
    y: u32,
    raster_w: u32,
    raster_h: u32,
    max_x: Option<u32>,
    max_y: Option<u32>,

    buf: Vec<[u8; 4]>,
    buf_w: u32,
    buf_h: u32,

    overflow: bool,
    poisoned: bool,
}

#[inline]
fn pct_to_u8(p: u32) -> u8 {
    ((p.min(100) * 255 + 50) / 100) as u8
}

/// DEC Sixel HLS to RGBA8 (hue 0° = blue, 120° = red, 240° = green; L/S 0..=100).
fn hls_to_rgb(h: u32, l: u32, s: u32) -> [u8; 4] {
    let h = (h % 360) as f64;
    let l = (l.min(100) as f64) / 100.0;
    let s = (s.min(100) as f64) / 100.0;
    if s == 0.0 {
        let v = (l * 255.0 + 0.5) as u8;
        return [v, v, v, 255];
    }
    let max = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let min = 2.0 * l - max;
    let c = max - min;
    let hue_to_rgb = |deg: f64| -> f64 {
        let d = deg.rem_euclid(360.0);
        if d < 60.0 {
            min + c * d / 60.0
        } else if d < 180.0 {
            max
        } else if d < 240.0 {
            min + c * (240.0 - d) / 60.0
        } else {
            min
        }
    };
    let r = (hue_to_rgb(h) * 255.0 + 0.5) as u8;
    let g = (hue_to_rgb(h - 120.0) * 255.0 + 0.5) as u8;
    let b = (hue_to_rgb(h + 120.0) * 255.0 + 0.5) as u8;
    [r, g, b, 255]
}

impl<G: Guard> SixelDecoder<G> {
    /// `params`: the DCS parameters (P1 aspect, P2 background mode, P3 grid). `bg`: colour of
    /// unset pixels when P2 is not 1 (P2 = 1: unset pixels are transparent).
    pub(crate) fn new(params: &[u16], bg: [u8; 4], max_w: u32, max_h: u32, guard: G) -> Self {
        let p2 = params.get(1).copied().unwrap_or(0);
        let bg = if p2 == 1 { [0, 0, 0, 0] } else { bg };
        let mut regs = [[0u8; 4]; 256];
        for (i, slot) in regs.iter_mut().enumerate() {
            *slot = VT340_DEFAULT_PALETTE[i % 16];
        }
        SixelDecoder {
            bg,
            max_w,
            max_h,
            guard,
            bytes_since_check: 0,
            regs,
            color_idx: 0,
            state: State::Normal,
            params: [0; 5],
            param_idx: 0,
            has_param: false,
            x: 0,
            y: 0,
            raster_w: 0,
            raster_h: 0,
            max_x: None,
            max_y: None,
            buf: Vec::new(),
            buf_w: 0,
            buf_h: 0,
            overflow: false,
            poisoned: false,
        }
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        if self.poisoned || self.overflow {
            return;
        }
        let mut remaining = bytes;
        while !remaining.is_empty() {
            let until_check = DEADLINE_CHECK_INTERVAL.saturating_sub(self.bytes_since_check);
            let take = remaining.len().min(until_check.max(1));
            let (chunk, rest) = remaining.split_at(take);
            remaining = rest;

            self.bytes_since_check += chunk.len();
            if self.bytes_since_check >= DEADLINE_CHECK_INTERVAL {
                self.bytes_since_check = 0;
                if self.guard.late() {
                    self.poisoned = true;
                    return;
                }
            }

            self.feed_chunk(chunk);
            if self.poisoned || self.overflow {
                return;
            }
        }
    }

    fn feed_chunk(&mut self, bytes: &[u8]) {
        let mut i = 0;
        let len = bytes.len();
        while i < len {
            let b = bytes[i];
            // Ignore C0 control bytes, spaces, and DEL anywhere in the stream.
            if b <= 0x20 || b == 0x7F {
                i += 1;
                continue;
            }

            match self.state {
                State::Normal => {
                    if (0x3F..=0x7E).contains(&b) {
                        // Fast path: process consecutive sixel bytes in the current band without
                        // per-pixel field reloads or trailing_zeros loops.
                        let y0 = self.y as usize;
                        let stride = self.buf_w as usize;
                        let buf_w = self.buf_w;
                        let color = self.regs[self.color_idx as usize];
                        if y0.saturating_add(5) < self.buf_h as usize
                            && let Some(band_end) =
                                y0.checked_add(6).and_then(|y| y.checked_mul(stride))
                            && band_end <= self.buf.len()
                        {
                            let mut x = self.x;
                            let mut max_x = self.max_x;
                            let mut any_bits: u8 = 0;
                            let band_start = y0 * stride;
                            let mut rows = self.buf[band_start..band_end].chunks_exact_mut(stride);
                            if let (Some(r0), Some(r1), Some(r2), Some(r3), Some(r4), Some(r5)) = (
                                rows.next(),
                                rows.next(),
                                rows.next(),
                                rows.next(),
                                rows.next(),
                                rows.next(),
                            ) {
                                while i < len && x < buf_w {
                                    let s = bytes[i];
                                    if !(0x3F..=0x7E).contains(&s) {
                                        break;
                                    }
                                    let bits = s - 0x3F;
                                    if bits != 0 {
                                        let xi = x as usize;
                                        if bits & 1 != 0 {
                                            r0[xi] = color;
                                        }
                                        if bits & 2 != 0 {
                                            r1[xi] = color;
                                        }
                                        if bits & 4 != 0 {
                                            r2[xi] = color;
                                        }
                                        if bits & 8 != 0 {
                                            r3[xi] = color;
                                        }
                                        if bits & 16 != 0 {
                                            r4[xi] = color;
                                        }
                                        if bits & 32 != 0 {
                                            r5[xi] = color;
                                        }
                                        any_bits |= bits;
                                        max_x = Some(max_x.map_or(x, |m| m.max(x)));
                                    }
                                    x = x.saturating_add(1);
                                    i += 1;
                                }
                            }
                            if any_bits != 0 {
                                let end_y = self.y.saturating_add(7 - any_bits.leading_zeros());
                                self.max_y = Some(self.max_y.map_or(end_y, |m| m.max(end_y)));
                            }
                            self.x = x;
                            self.max_x = max_x;
                            if i >= len || !(0x3F..=0x7E).contains(&bytes[i]) {
                                continue;
                            }
                        }

                        // General path (initial allocation, growth, or partial bottom band).
                        loop {
                            let s = bytes[i];
                            let bits = s - 0x3F;
                            if bits != 0 {
                                self.draw_sixel(bits, 1);
                                if self.overflow {
                                    return;
                                }
                            } else {
                                self.x = self.x.saturating_add(1).min(self.max_w.saturating_add(1));
                            }
                            i += 1;
                            if i >= len
                                || !(0x3F..=0x7E).contains(&bytes[i])
                                || (self.y.saturating_add(5) < self.buf_h && self.x < self.buf_w)
                            {
                                break;
                            }
                        }
                        continue;
                    }
                    match b {
                        b'"' => self.start_cmd(State::Raster),
                        b'#' => self.start_cmd(State::Color),
                        b'!' => self.start_cmd(State::Repeat),
                        b'$' => self.x = 0,
                        b'-' => {
                            self.x = 0;
                            self.y = self.y.saturating_add(6);
                        }
                        _ => {}
                    }
                    i += 1;
                }
                State::Raster | State::Color => {
                    if b.is_ascii_digit() {
                        if self.param_idx < self.params.len() {
                            let v = &mut self.params[self.param_idx];
                            *v = v.saturating_mul(10).saturating_add(u32::from(b - b'0'));
                        }
                        self.has_param = true;
                        i += 1;
                    } else if b == b';' {
                        self.param_idx = (self.param_idx + 1).min(self.params.len());
                        self.has_param = true;
                        i += 1;
                    } else {
                        self.flush_cmd();
                        self.state = State::Normal;
                        if self.overflow {
                            return;
                        }
                        // Re-process `b` in Normal state (do not increment `i`).
                    }
                }
                State::Repeat => {
                    if b.is_ascii_digit() {
                        let v = &mut self.params[0];
                        *v = v.saturating_mul(10).saturating_add(u32::from(b - b'0'));
                        self.has_param = true;
                        i += 1;
                    } else if (0x3F..=0x7E).contains(&b) {
                        let count = self.params[0].max(1);
                        self.state = State::Normal;
                        let bits = b - 0x3F;
                        if bits != 0 {
                            self.draw_sixel(bits, count);
                            if self.overflow {
                                return;
                            }
                        } else {
                            self.x = self
                                .x
                                .saturating_add(count)
                                .min(self.max_w.saturating_add(1));
                        }
                        i += 1;
                    } else {
                        self.state = State::Normal;
                        // Re-process `b` in Normal state (do not increment `i`).
                    }
                }
            }
        }
    }

    #[inline]
    fn start_cmd(&mut self, state: State) {
        self.state = state;
        self.params = [0; 5];
        self.param_idx = 0;
        self.has_param = false;
    }

    fn flush_cmd(&mut self) {
        match self.state {
            State::Raster => {
                if self.param_idx >= 2 {
                    let ph = self.params[2];
                    let pv = self.params[3];
                    if ph > self.max_w || pv > self.max_h {
                        self.overflow = true;
                        return;
                    }
                    if ph > 0 {
                        self.raster_w = self.raster_w.max(ph);
                    }
                    if pv > 0 {
                        self.raster_h = self.raster_h.max(pv);
                    }
                    let area = u64::from(self.raster_w) * u64::from(self.raster_h);
                    if self.raster_w > 0 && self.raster_h > 0 && area <= PREALLOC_MAX_PIXELS {
                        let _ = self.grow_buf(self.raster_w, self.raster_h, true);
                    }
                }
            }
            State::Color => {
                if self.has_param {
                    let pc = (self.params[0] % 256) as u8;
                    self.color_idx = pc;
                    if self.param_idx >= 1 {
                        match self.params[1] {
                            1 => {
                                self.regs[pc as usize] =
                                    hls_to_rgb(self.params[2], self.params[3], self.params[4]);
                            }
                            2 => {
                                self.regs[pc as usize] = [
                                    pct_to_u8(self.params[2]),
                                    pct_to_u8(self.params[3]),
                                    pct_to_u8(self.params[4]),
                                    255,
                                ];
                            }
                            _ => {}
                        }
                    }
                }
            }
            State::Normal | State::Repeat => {}
        }
    }

    #[inline]
    fn draw_sixel(&mut self, bits: u8, count: u32) {
        let highest = 7 - bits.leading_zeros();
        let end_x = self.x.saturating_add(count);
        let end_y = self.y.saturating_add(highest);
        if end_x > self.max_w || end_y >= self.max_h {
            self.overflow = true;
            return;
        }
        if count > 1
            && !self
                .guard
                .may_fill(u64::from(count) * u64::from(highest + 1))
        {
            self.poisoned = true;
            return;
        }
        if (end_x > self.buf_w || end_y >= self.buf_h)
            && !self.grow_buf(end_x, self.y.saturating_add(6).min(self.max_h), false)
        {
            return;
        }
        self.max_x = Some(self.max_x.map_or(end_x - 1, |m| m.max(end_x - 1)));
        self.max_y = Some(self.max_y.map_or(end_y, |m| m.max(end_y)));

        let stride = self.buf_w as usize;
        let color = self.regs[self.color_idx as usize];
        let x0 = self.x as usize;
        let y0 = self.y as usize;
        let n = count as usize;

        let mut rem = bits;
        while rem != 0 {
            let r = rem.trailing_zeros() as usize;
            rem &= rem - 1;
            let off = (y0 + r) * stride + x0;
            if n == 1 {
                self.buf[off] = color;
            } else {
                self.buf[off..off + n].fill(color);
            }
        }
        self.x = end_x;
    }

    fn grow_buf(&mut self, need_w: u32, need_h: u32, exact: bool) -> bool {
        if need_w > self.max_w || need_h > self.max_h {
            self.overflow = true;
            return false;
        }
        let new_w = if need_w > self.buf_w {
            if exact {
                need_w
            } else {
                need_w
                    .max(self.buf_w.saturating_mul(2))
                    .max(64)
                    .min(self.max_w)
            }
        } else {
            self.buf_w
        };
        // Grow height to exact band end; Vec::try_reserve handles geometric capacity growth
        // so we avoid filling unused trailing rows past the end of the image.
        let new_h = need_h.max(self.buf_h);
        if new_w == self.buf_w && new_h == self.buf_h {
            return true;
        }
        let Some(total) = usize::try_from(new_w)
            .ok()
            .and_then(|w| usize::try_from(new_h).ok().and_then(|h| w.checked_mul(h)))
        else {
            self.overflow = true;
            return false;
        };
        if !self.guard.may_grow(total as u64) {
            self.poisoned = true;
            return false;
        }
        if self
            .buf
            .try_reserve(total.saturating_sub(self.buf.len()))
            .is_err()
        {
            self.overflow = true;
            return false;
        }
        let old_w = self.buf_w as usize;
        let old_h = self.buf_h as usize;
        let nw = new_w as usize;
        self.buf.resize(total, self.bg);
        if old_w > 0 && old_h > 0 && nw > old_w {
            for r in (1..old_h).rev() {
                self.buf.copy_within(r * old_w..r * old_w + old_w, r * nw);
                self.buf[r * nw + old_w..(r + 1) * nw].fill(self.bg);
            }
            self.buf[old_w..nw].fill(self.bg);
        }
        self.buf_w = new_w;
        self.buf_h = new_h;
        true
    }

    /// Did [`Guard`] stop it?
    #[allow(dead_code)] // the web client asks the server then
    pub(crate) fn gave_up(&self) -> bool {
        self.poisoned
    }

    /// `None`: empty, too big, timed out or invalid.
    pub(crate) fn finish(mut self) -> Option<Sixel> {
        if self.poisoned || self.overflow || self.guard.late() {
            return None;
        }
        if self.state == State::Raster {
            self.flush_cmd();
            if self.overflow {
                return None;
            }
        }
        let width = self.raster_w.max(self.max_x.map_or(0, |x| x + 1));
        let height = self.raster_h.max(self.max_y.map_or(0, |y| y + 1));
        if width == 0 || height == 0 || width > self.max_w || height > self.max_h {
            return None;
        }
        if (width > self.buf_w || height > self.buf_h) && !self.grow_buf(width, height, true) {
            return None;
        }
        if width < self.buf_w {
            let fw = width as usize;
            let bw = self.buf_w as usize;
            for r in 1..height as usize {
                self.buf.copy_within(r * bw..r * bw + fw, r * fw);
            }
        }
        let total = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))?;
        self.buf.truncate(total);
        Some(Sixel {
            width,
            height,
            rgba: self.buf.into_flattened(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn decode(params: &[u16], bg: [u8; 4], max_w: u32, max_h: u32, data: &[u8]) -> Option<Sixel> {
        let mut d = SixelDecoder::new(
            params,
            bg,
            max_w,
            max_h,
            Instant::now() + Duration::from_secs(5),
        );
        d.feed(data);
        d.finish()
    }

    fn decode_byte_by_byte(
        params: &[u16],
        bg: [u8; 4],
        max_w: u32,
        max_h: u32,
        data: &[u8],
    ) -> Option<Sixel> {
        let mut d = SixelDecoder::new(
            params,
            bg,
            max_w,
            max_h,
            Instant::now() + Duration::from_secs(5),
        );
        for b in data.chunks(1) {
            d.feed(b);
        }
        d.finish()
    }

    fn px(img: &Sixel, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        [
            img.rgba[i],
            img.rgba[i + 1],
            img.rgba[i + 2],
            img.rgba[i + 3],
        ]
    }

    #[test]
    fn empty_returns_none() {
        assert!(decode(&[], [0, 0, 0, 255], 100, 100, b"").is_none());
        assert!(decode(&[], [0, 0, 0, 255], 100, 100, b"#1;2;100;0;0???").is_none());
    }

    #[test]
    fn single_red_pixel_column() {
        // #1 defined as RGB 100,0,0 -> [255,0,0,255]; `~` sets all 6 rows of col 0.
        let img = decode(&[], [0, 0, 0, 255], 100, 100, b"#1;2;100;0;0~").unwrap();
        assert_eq!((img.width, img.height), (1, 6));
        for y in 0..6 {
            assert_eq!(px(&img, 0, y), [255, 0, 0, 255]);
        }
    }

    #[test]
    fn repeat_carriage_return_and_newline() {
        // Band 0: 4 green pixels at row 0 ('@' = bit 0), CR, 2 blue pixels at row 1 ('A' = bit 1).
        // Band 1: 3 red pixels at row 0 (global y=6).
        let bg = [10, 20, 30, 255];
        let data = b"#1;2;0;100;0!4@#$#2;2;0;0;100!2A-#3;2;100;0;0!3@";
        let img = decode(&[], bg, 100, 100, data).unwrap();
        assert_eq!((img.width, img.height), (4, 7));

        for x in 0..4 {
            assert_eq!(px(&img, x, 0), [0, 255, 0, 255]);
        }
        assert_eq!(px(&img, 0, 1), [0, 0, 255, 255]);
        assert_eq!(px(&img, 1, 1), [0, 0, 255, 255]);
        assert_eq!(px(&img, 2, 1), bg);
        assert_eq!(px(&img, 3, 1), bg);
        for x in 0..3 {
            assert_eq!(px(&img, x, 6), [255, 0, 0, 255]);
        }
        assert_eq!(px(&img, 3, 6), bg);
        // Unset middle rows are bg.
        for y in 2..6 {
            for x in 0..4 {
                assert_eq!(px(&img, x, y), bg);
            }
        }
    }

    #[test]
    fn hls_and_rgb_definitions() {
        // DEC HLS: H=0 blue, H=120 red, H=240 green, H=60 magenta, H=180 yellow, H=300 cyan.
        let data = b"#1;1;0;50;100@#2;1;120;50;100@#3;1;240;50;100@#4;1;60;50;100@#5;1;180;50;100@#6;1;300;50;100@#7;1;0;50;0@#8;2;50;25;75@";
        let img = decode(&[], [0, 0, 0, 255], 100, 100, data).unwrap();
        assert_eq!((img.width, img.height), (8, 1));
        assert_eq!(px(&img, 0, 0), [0, 0, 255, 255]);
        assert_eq!(px(&img, 1, 0), [255, 0, 0, 255]);
        assert_eq!(px(&img, 2, 0), [0, 255, 0, 255]);
        assert_eq!(px(&img, 3, 0), [255, 0, 255, 255]);
        assert_eq!(px(&img, 4, 0), [255, 255, 0, 255]);
        assert_eq!(px(&img, 5, 0), [0, 255, 255, 255]);
        assert_eq!(px(&img, 6, 0), [128, 128, 128, 255]);
        assert_eq!(px(&img, 7, 0), [128, 64, 191, 255]);
    }

    #[test]
    fn vt340_default_palette_repeats() {
        // Register 18 == register 2 (red: 80,13,13 -> 204,33,33).
        let img = decode(&[], [0, 0, 0, 255], 100, 100, b"#2@#18@").unwrap();
        assert_eq!(px(&img, 0, 0), [204, 33, 33, 255]);
        assert_eq!(px(&img, 1, 0), [204, 33, 33, 255]);
    }

    #[test]
    fn transparent_vs_bg_mode() {
        let bg = [11, 22, 33, 255];
        let data = b"#1;2;100;0;0?@";
        // P2 = 0 (default): unset pixels use bg.
        let opaque = decode(&[0, 0, 0], bg, 100, 100, data).unwrap();
        assert_eq!(px(&opaque, 0, 0), bg);
        assert_eq!(px(&opaque, 1, 0), [255, 0, 0, 255]);
        // P2 = 1: unset pixels are transparent.
        let trans = decode(&[0, 1, 0], bg, 100, 100, data).unwrap();
        assert_eq!(px(&trans, 0, 0), [0, 0, 0, 0]);
        assert_eq!(px(&trans, 1, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn raster_attributes_larger_than_drawn() {
        let bg = [5, 6, 7, 255];
        let img = decode(&[], bg, 100, 100, b"\"1;1;10;12#1;2;100;100;0@").unwrap();
        assert_eq!((img.width, img.height), (10, 12));
        assert_eq!(px(&img, 0, 0), [255, 255, 0, 255]);
        assert_eq!(px(&img, 9, 11), bg);

        // Raster-only (no pixels drawn) still produces the declared size.
        let blank = decode(&[0, 1, 0], bg, 100, 100, b"\"1;1;5;4").unwrap();
        assert_eq!((blank.width, blank.height), (5, 4));
        assert_eq!(px(&blank, 4, 3), [0, 0, 0, 0]);
    }

    #[test]
    fn split_feeding_matches_single_feed() {
        let data = b"\"1;1;20;14\r\n#1;2;100;0;0 !5~ $ #2;1;240;50;100 ? !3A - #3;2;0;0;100 !10o";
        let bg = [1, 2, 3, 255];
        let whole = decode(&[], bg, 100, 100, data).unwrap();
        let split = decode_byte_by_byte(&[], bg, 100, 100, data).unwrap();
        assert_eq!((whole.width, whole.height), (split.width, split.height));
        assert_eq!(whole.rgba, split.rgba);
    }

    #[test]
    fn caps_reject_huge_raster_and_repeat() {
        assert!(decode(&[], [0, 0, 0, 255], 64, 64, b"\"1;1;99999;99999").is_none());
        assert!(decode(&[], [0, 0, 0, 255], 64, 64, b"\"1;1;65;10#1@").is_none());
        assert!(decode(&[], [0, 0, 0, 255], 64, 64, b"#1!999999999~").is_none());
        assert!(decode(&[], [0, 0, 0, 255], 64, 4, b"#1~").is_none());
        // Blank repeat clamped cleanly; single pixel drawn after it exceeds cap -> None.
        assert!(decode(&[], [0, 0, 0, 255], 64, 64, b"#1!999999999?@").is_none());
        // Pure blank repeat with no drawn pixels -> None (empty).
        assert!(decode(&[], [0, 0, 0, 255], 64, 64, b"!999999999?").is_none());
        // Within cap succeeds (row 2 only, height 4).
        let ok = decode(&[], [0, 0, 0, 255], 64, 4, b"#1;2;100;0;0C").unwrap();
        assert_eq!((ok.width, ok.height), (1, 3));
        assert_eq!(px(&ok, 0, 2), [255, 0, 0, 255]);
    }

    #[test]
    fn deadline_already_passed_returns_none() {
        let mut d = SixelDecoder::new(
            &[],
            [0, 0, 0, 255],
            100,
            100,
            Instant::now() - Duration::from_secs(1),
        );
        d.feed(b"#1;2;100;0;0~");
        assert!(d.finish().is_none());
    }
}
