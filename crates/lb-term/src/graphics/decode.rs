//! Image decoding / encoding helpers with size and time caps.

use std::io::Cursor;
use std::num::NonZeroU64;
use std::time::Instant;

use png::{BitDepth, ColorType, InterlaceInfo, Transformations};
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];
const GIF87A_MAGIC: &[u8] = b"GIF87a";
const GIF89A_MAGIC: &[u8] = b"GIF89a";

pub(crate) struct Rgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeError {
    TooBig,
    Timeout,
    Bad(&'static str),
}

pub(crate) struct Caps {
    pub max_width: u32,
    pub max_height: u32,
    /// Max decoded bytes (RGBA).
    pub max_bytes: usize,
    pub deadline: Instant,
}

fn check_deadline(caps: &Caps) -> Result<(), DecodeError> {
    if Instant::now() >= caps.deadline {
        return Err(DecodeError::Timeout);
    }
    Ok(())
}

fn check_caps(width: u32, height: u32, caps: &Caps) -> Result<usize, DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::Bad("empty image"));
    }
    if width > caps.max_width || height > caps.max_height {
        return Err(DecodeError::TooBig);
    }
    let w = usize::try_from(width).map_err(|_| DecodeError::TooBig)?;
    let h = usize::try_from(height).map_err(|_| DecodeError::TooBig)?;
    let rgba_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or(DecodeError::TooBig)?;
    if rgba_len > caps.max_bytes {
        return Err(DecodeError::TooBig);
    }
    Ok(rgba_len)
}

fn alloc_zeroed(len: usize) -> Result<Vec<u8>, DecodeError> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| DecodeError::TooBig)?;
    v.resize(len, 0);
    Ok(v)
}

fn row_to_rgba(color: ColorType, src: &[u8], dst: &mut [u8]) -> Result<(), DecodeError> {
    match color {
        ColorType::Grayscale => {
            if src.len().checked_mul(4) != Some(dst.len()) {
                return Err(DecodeError::Bad("bad png row length"));
            }
            for (&g, out) in src.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
                *out = [g, g, g, 255];
            }
        }
        ColorType::GrayscaleAlpha => {
            if src.len().checked_mul(2) != Some(dst.len()) {
                return Err(DecodeError::Bad("bad png row length"));
            }
            for (ga, out) in src
                .as_chunks::<2>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                *out = [ga[0], ga[0], ga[0], ga[1]];
            }
        }
        ColorType::Rgb => {
            let pixels = src.len() / 3;
            if !src.len().is_multiple_of(3) || pixels.checked_mul(4) != Some(dst.len()) {
                return Err(DecodeError::Bad("bad png row length"));
            }
            for (rgb, out) in src
                .as_chunks::<3>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                *out = [rgb[0], rgb[1], rgb[2], 255];
            }
        }
        ColorType::Rgba => {
            if src.len() != dst.len() {
                return Err(DecodeError::Bad("bad png row length"));
            }
            dst.copy_from_slice(src);
        }
        ColorType::Indexed => return Err(DecodeError::Bad("unexpanded indexed png")),
    }
    Ok(())
}

pub(crate) fn decode_png(bytes: &[u8], caps: &Caps) -> Result<Rgba, DecodeError> {
    check_deadline(caps)?;
    if !bytes.starts_with(PNG_MAGIC) {
        return Err(DecodeError::Bad("not a png"));
    }

    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);

    // Read only IHDR first so oversized images are rejected before allocating pixel buffers.
    let header = decoder
        .read_header_info()
        .map_err(|_| DecodeError::Bad("bad png header"))?;
    let (hdr_w, hdr_h) = (header.width, header.height);
    check_caps(hdr_w, hdr_h, caps)?;

    // Bound png's internal buffers (including ancillary chunks and unfiltering rows).
    let row_allowance = usize::try_from(hdr_w)
        .unwrap_or(0)
        .saturating_mul(8)
        .saturating_add(64 * 1024);
    let limits = png::Limits {
        bytes: caps.max_bytes.saturating_add(row_allowance),
    };
    decoder.set_limits(limits);

    check_deadline(caps)?;
    let mut reader = decoder
        .read_info()
        .map_err(|_| DecodeError::Bad("bad png info"))?;

    let (width, height) = reader
        .info()
        .frame_control
        .as_ref()
        .map_or((reader.info().width, reader.info().height), |fc| {
            (fc.width, fc.height)
        });
    let rgba_len = check_caps(width, height, caps)?;

    let (color_type, bit_depth) = reader.output_color_type();
    if bit_depth != BitDepth::Eight {
        return Err(DecodeError::Bad("unexpected png bit depth"));
    }
    if !matches!(
        color_type,
        ColorType::Grayscale | ColorType::GrayscaleAlpha | ColorType::Rgb | ColorType::Rgba
    ) {
        return Err(DecodeError::Bad("unexpanded png color type"));
    }

    let line_size = reader.output_line_size(width).ok_or(DecodeError::TooBig)?;
    let rgba_row = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(4))
        .ok_or(DecodeError::TooBig)?;
    let height_usize = usize::try_from(height).map_err(|_| DecodeError::TooBig)?;

    if reader.info().interlaced {
        let bits_pp =
            u8::try_from(color_type.samples() * 8).map_err(|_| DecodeError::Bad("bad png"))?;
        if color_type == ColorType::Rgba {
            let mut data = alloc_zeroed(rgba_len)?;
            while let Some(row) = reader
                .next_interlaced_row()
                .map_err(|_| DecodeError::Bad("bad png data"))?
            {
                check_deadline(caps)?;
                if let InterlaceInfo::Adam7(adam7) = row.interlace() {
                    png::expand_interlaced_row(&mut data, line_size, row.data(), adam7, bits_pp);
                } else {
                    return Err(DecodeError::Bad("unexpected png interlace"));
                }
            }
            return Ok(Rgba {
                width,
                height,
                data,
            });
        }

        let raw_len = line_size
            .checked_mul(height_usize)
            .ok_or(DecodeError::TooBig)?;
        if raw_len > caps.max_bytes {
            return Err(DecodeError::TooBig);
        }
        let mut raw = alloc_zeroed(raw_len)?;
        while let Some(row) = reader
            .next_interlaced_row()
            .map_err(|_| DecodeError::Bad("bad png data"))?
        {
            check_deadline(caps)?;
            if let InterlaceInfo::Adam7(adam7) = row.interlace() {
                png::expand_interlaced_row(&mut raw, line_size, row.data(), adam7, bits_pp);
            } else {
                return Err(DecodeError::Bad("unexpected png interlace"));
            }
        }

        let mut data = alloc_zeroed(rgba_len)?;
        for y in 0..height_usize {
            check_deadline(caps)?;
            let src = &raw[y * line_size..(y + 1) * line_size];
            let dst = &mut data[y * rgba_row..(y + 1) * rgba_row];
            row_to_rgba(color_type, src, dst)?;
        }
        return Ok(Rgba {
            width,
            height,
            data,
        });
    }

    let mut data = alloc_zeroed(rgba_len)?;
    if color_type == ColorType::Rgba {
        for y in 0..height_usize {
            check_deadline(caps)?;
            let dst = &mut data[y * rgba_row..(y + 1) * rgba_row];
            let got = reader
                .read_row(dst)
                .map_err(|_| DecodeError::Bad("bad png data"))?;
            if got.is_none() {
                return Err(DecodeError::Bad("truncated png"));
            }
        }
    } else {
        let mut row_buf = alloc_zeroed(line_size)?;
        for y in 0..height_usize {
            check_deadline(caps)?;
            let got = reader
                .read_row(&mut row_buf)
                .map_err(|_| DecodeError::Bad("bad png data"))?;
            if got.is_none() {
                return Err(DecodeError::Bad("truncated png"));
            }
            let dst = &mut data[y * rgba_row..(y + 1) * rgba_row];
            row_to_rgba(color_type, &row_buf, dst)?;
        }
    }

    Ok(Rgba {
        width,
        height,
        data,
    })
}

fn decode_jpeg(bytes: &[u8], caps: &Caps) -> Result<Rgba, DecodeError> {
    check_deadline(caps)?;
    // Allow u16::MAX during header parsing (SOF allocates only component metadata, <= 4 items),
    // then enforce our own caps and return TooBig before allocating the pixel buffer.
    let options = DecoderOptions::default()
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|_| DecodeError::Bad("bad jpeg header"))?;
    let info = decoder
        .info()
        .ok_or(DecodeError::Bad("missing jpeg info"))?;
    let width = u32::from(info.width);
    let height = u32::from(info.height);
    let rgba_len = check_caps(width, height, caps)?;
    if decoder.output_buffer_size() != Some(rgba_len) {
        return Err(DecodeError::Bad("unexpected jpeg buffer size"));
    }

    check_deadline(caps)?;
    let mut data = alloc_zeroed(rgba_len)?;
    decoder
        .decode_into(&mut data)
        .map_err(|_| DecodeError::Bad("bad jpeg data"))?;
    Ok(Rgba {
        width,
        height,
        data,
    })
}

fn decode_gif(bytes: &[u8], caps: &Caps) -> Result<Rgba, DecodeError> {
    check_deadline(caps)?;
    if bytes.len() < 10 {
        return Err(DecodeError::Bad("truncated gif"));
    }
    let ls_w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let ls_h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    let canvas_len = check_caps(ls_w, ls_h, caps)?;

    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    opts.check_frame_consistency(true);
    let mem_limit = NonZeroU64::new(caps.max_bytes as u64).ok_or(DecodeError::TooBig)?;
    opts.set_memory_limit(gif::MemoryLimit::Bytes(mem_limit));

    let mut decoder = opts
        .read_info(Cursor::new(bytes))
        .map_err(|_| DecodeError::Bad("bad gif header"))?;
    let dec_w = u32::from(decoder.width());
    let dec_h = u32::from(decoder.height());
    check_caps(dec_w, dec_h, caps)?;

    check_deadline(caps)?;
    let frame = decoder
        .read_next_frame()
        .map_err(|_| DecodeError::Bad("bad gif frame"))?
        .ok_or(DecodeError::Bad("empty gif"))?;

    let fl = u32::from(frame.left);
    let ft = u32::from(frame.top);
    let fw = u32::from(frame.width);
    let fh = u32::from(frame.height);
    if fl.saturating_add(fw) > ls_w || ft.saturating_add(fh) > ls_h {
        return Err(DecodeError::Bad("gif frame out of bounds"));
    }
    let expected_frame_len = usize::try_from(fw)
        .ok()
        .and_then(|w| {
            usize::try_from(fh)
                .ok()
                .and_then(|h| w.checked_mul(h)?.checked_mul(4))
        })
        .ok_or(DecodeError::TooBig)?;
    if frame.buffer.len() != expected_frame_len {
        return Err(DecodeError::Bad("bad gif frame buffer"));
    }

    if fl == 0 && ft == 0 && fw == ls_w && fh == ls_h {
        return Ok(Rgba {
            width: ls_w,
            height: ls_h,
            data: frame.buffer.as_ref().to_vec(),
        });
    }

    let mut data = alloc_zeroed(canvas_len)?;
    let canvas_stride = (ls_w as usize) * 4;
    let frame_stride = (fw as usize) * 4;
    for y in 0..(fh as usize) {
        let src_off = y * frame_stride;
        let dst_off = ((ft as usize) + y) * canvas_stride + (fl as usize) * 4;
        data[dst_off..dst_off + frame_stride]
            .copy_from_slice(&frame.buffer[src_off..src_off + frame_stride]);
    }
    Ok(Rgba {
        width: ls_w,
        height: ls_h,
        data,
    })
}

/// One composited GIF frame: the full logical screen, RGBA.
pub(crate) struct GifFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub delay_ms: u32,
}

pub(crate) fn is_gif(bytes: &[u8]) -> bool {
    bytes.starts_with(GIF87A_MAGIC) || bytes.starts_with(GIF89A_MAGIC)
}

/// Every frame of a GIF, composited on its logical screen (disposal methods applied), at most
/// `max_frames` frames and `max_total` bytes of frames (later frames are dropped, as on a
/// deadline). Returns the frames and the loop count as kitty's `v` (1 = forever; `None` = play
/// once). Delays under 20 ms become 100 ms, as browsers do.
pub(crate) fn decode_gif_frames(
    bytes: &[u8],
    caps: &Caps,
    max_frames: usize,
    max_total: usize,
) -> Result<(Vec<GifFrame>, Option<u32>), DecodeError> {
    check_deadline(caps)?;
    if bytes.len() < 10 {
        return Err(DecodeError::Bad("truncated gif"));
    }
    let ls_w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let ls_h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    let canvas_len = check_caps(ls_w, ls_h, caps)?;
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    opts.check_frame_consistency(true);
    let mem_limit = NonZeroU64::new(caps.max_bytes as u64).ok_or(DecodeError::TooBig)?;
    opts.set_memory_limit(gif::MemoryLimit::Bytes(mem_limit));
    let mut decoder = opts
        .read_info(Cursor::new(bytes))
        .map_err(|_| DecodeError::Bad("bad gif header"))?;
    check_caps(
        u32::from(decoder.width()),
        u32::from(decoder.height()),
        caps,
    )?;
    let mut canvas = alloc_zeroed(canvas_len)?;
    let mut frames: Vec<GifFrame> = Vec::new();
    let mut total = 0usize;
    let stride = ls_w as usize * 4;
    while frames.len() < max_frames.max(1) {
        if check_deadline(caps).is_err() {
            if frames.is_empty() {
                return Err(DecodeError::Timeout);
            }
            break;
        }
        if total + canvas_len > max_total.max(canvas_len) {
            break;
        }
        let frame = match decoder.read_next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(_) if !frames.is_empty() => break,
            Err(_) => return Err(DecodeError::Bad("bad gif frame")),
        };
        let (fl, ft) = (usize::from(frame.left), usize::from(frame.top));
        let (fw, fh) = (usize::from(frame.width), usize::from(frame.height));
        if fl + fw > ls_w as usize || ft + fh > ls_h as usize || frame.buffer.len() != fw * fh * 4 {
            if frames.is_empty() {
                return Err(DecodeError::Bad("gif frame out of bounds"));
            }
            break;
        }
        let saved = (frame.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        for y in 0..fh {
            let src = &frame.buffer[y * fw * 4..(y + 1) * fw * 4];
            let d0 = (ft + y) * stride + fl * 4;
            for (d, sp) in canvas[d0..d0 + fw * 4]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.as_chunks::<4>().0)
            {
                // GIF transparency is on/off: transparent pixels keep what is below.
                if sp[3] != 0 {
                    d.copy_from_slice(sp);
                }
            }
        }
        let delay = u32::from(frame.delay) * 10;
        let mut out = Vec::new();
        out.try_reserve_exact(canvas_len)
            .map_err(|_| DecodeError::TooBig)?;
        out.extend_from_slice(&canvas);
        total += canvas_len;
        frames.push(GifFrame {
            width: ls_w,
            height: ls_h,
            data: out,
            delay_ms: if delay < 20 { 100 } else { delay },
        });
        match frame.dispose {
            gif::DisposalMethod::Background => {
                for y in 0..fh {
                    let d0 = (ft + y) * stride + fl * 4;
                    canvas[d0..d0 + fw * 4].fill(0);
                }
            }
            gif::DisposalMethod::Previous => {
                if let Some(s) = saved {
                    canvas = s;
                }
            }
            _ => {}
        }
    }
    if frames.is_empty() {
        return Err(DecodeError::Bad("empty gif"));
    }
    let loops = match decoder.repeat() {
        gif::Repeat::Infinite => Some(1),
        gif::Repeat::Finite(0) => None,
        gif::Repeat::Finite(n) => Some(u32::from(n) + 1),
    };
    Ok((frames, loops))
}

/// PNG, JPEG or GIF (first frame), by magic bytes.
pub(crate) fn decode_any(bytes: &[u8], caps: &Caps) -> Result<Rgba, DecodeError> {
    if bytes.starts_with(PNG_MAGIC) {
        decode_png(bytes, caps)
    } else if bytes.starts_with(JPEG_MAGIC) {
        decode_jpeg(bytes, caps)
    } else if bytes.starts_with(GIF87A_MAGIC) || bytes.starts_with(GIF89A_MAGIC) {
        decode_gif(bytes, caps)
    } else {
        Err(DecodeError::Bad("unknown image format"))
    }
}

/// zlib (RFC 1950) inflate, at most `max_out` bytes.
pub(crate) fn inflate_zlib(bytes: &[u8], max_out: usize) -> Result<Vec<u8>, DecodeError> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, max_out).map_err(|e| {
        if e.status == miniz_oxide::inflate::TINFLStatus::HasMoreOutput {
            DecodeError::TooBig
        } else {
            DecodeError::Bad("bad zlib")
        }
    })
}

/// zlib deflate, fast level.
pub(crate) fn deflate_zlib(bytes: &[u8]) -> Vec<u8> {
    miniz_oxide::deflate::compress_to_vec_zlib(bytes, 1)
}

/// Does `bytes` start with a PNG, JPEG or GIF signature?
#[cfg(test)]
pub(crate) fn is_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_MAGIC)
        || bytes.starts_with(JPEG_MAGIC)
        || bytes.starts_with(GIF87A_MAGIC)
        || bytes.starts_with(GIF89A_MAGIC)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use std::time::Duration;

    fn default_caps() -> Caps {
        Caps {
            max_width: 1024,
            max_height: 1024,
            max_bytes: 1024 * 1024 * 4,
            deadline: Instant::now() + Duration::from_secs(5),
        }
    }

    fn encode_png(
        w: u32,
        h: u32,
        color: ColorType,
        depth: BitDepth,
        palette: Option<&[u8]>,
        trns: Option<&[u8]>,
        data: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(color);
        enc.set_depth(depth);
        if let Some(p) = palette {
            enc.set_palette(p);
        }
        if let Some(t) = trns {
            enc.set_trns(t);
        }
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        out
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn make_png_ihdr(w: u32, h: u32, bit_depth: u8, color_type: u8, interlace: u8) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(PNG_MAGIC);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.push(bit_depth);
        ihdr.push(color_type);
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(interlace);
        out.extend_from_slice(&(13u32).to_be_bytes());
        out.extend_from_slice(&ihdr);
        out.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        out
    }

    fn make_interlaced_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = make_png_ihdr(w, h, 8, 6, 1);
        // Adam7 passes: (x0, y0, dx, dy)
        const PASSES: [(u32, u32, u32, u32); 7] = [
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ];
        let mut raw = Vec::new();
        for (x0, y0, dx, dy) in PASSES {
            if x0 >= w || y0 >= h {
                continue;
            }
            let mut y = y0;
            while y < h {
                raw.push(0); // filter None
                let mut x = x0;
                while x < w {
                    let i = ((y * w + x) * 4) as usize;
                    raw.extend_from_slice(&rgba[i..i + 4]);
                    x += dx;
                }
                y += dy;
            }
        }
        let z = deflate_zlib(&raw);
        let mut idat = Vec::with_capacity(4 + z.len());
        idat.extend_from_slice(b"IDAT");
        idat.extend_from_slice(&z);
        out.extend_from_slice(&(z.len() as u32).to_be_bytes());
        out.extend_from_slice(&idat);
        out.extend_from_slice(&crc32(&idat).to_be_bytes());
        let iend = b"IEND";
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(iend);
        out.extend_from_slice(&crc32(iend).to_be_bytes());
        out
    }

    #[test]
    fn png_rgba_round_trip() {
        let px = vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 10, 20, 30, 40];
        let bytes = encode_png(2, 2, ColorType::Rgba, BitDepth::Eight, None, None, &px);
        assert!(is_image_magic(&bytes));
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(img.data, px);
    }

    #[test]
    fn png_rgb_round_trip() {
        let rgb = vec![10, 20, 30, 40, 50, 60];
        let bytes = encode_png(2, 1, ColorType::Rgb, BitDepth::Eight, None, None, &rgb);
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.data, vec![10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn png_grayscale_and_gray_alpha() {
        let gray = vec![0, 127, 255];
        let bytes = encode_png(
            3,
            1,
            ColorType::Grayscale,
            BitDepth::Eight,
            None,
            None,
            &gray,
        );
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!(
            img.data,
            vec![0, 0, 0, 255, 127, 127, 127, 255, 255, 255, 255, 255]
        );

        let ga = vec![100, 50, 200, 255];
        let bytes = encode_png(
            2,
            1,
            ColorType::GrayscaleAlpha,
            BitDepth::Eight,
            None,
            None,
            &ga,
        );
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!(img.data, vec![100, 100, 100, 50, 200, 200, 200, 255]);
    }

    #[test]
    fn png_palette_with_and_without_trns() {
        let palette = vec![255, 0, 0, 0, 255, 0, 0, 0, 255];
        let idx = vec![0, 1, 2];
        let bytes = encode_png(
            3,
            1,
            ColorType::Indexed,
            BitDepth::Eight,
            Some(&palette),
            None,
            &idx,
        );
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!(
            img.data,
            vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]
        );

        let trns = vec![128, 255, 0];
        let bytes = encode_png(
            3,
            1,
            ColorType::Indexed,
            BitDepth::Eight,
            Some(&palette),
            Some(&trns),
            &idx,
        );
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!(img.data, vec![255, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 0]);
    }

    #[test]
    fn png_16bit_rgba_and_rgb() {
        let rgba16: Vec<u8> = [0x1234u16, 0x5678, 0x9ABC, 0xDEAD]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect();
        let bytes = encode_png(
            1,
            1,
            ColorType::Rgba,
            BitDepth::Sixteen,
            None,
            None,
            &rgba16,
        );
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!(img.data, vec![0x12, 0x56, 0x9A, 0xDE]);

        let rgb16: Vec<u8> = [0xAA11u16, 0xBB22, 0xCC33]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect();
        let bytes = encode_png(1, 1, ColorType::Rgb, BitDepth::Sixteen, None, None, &rgb16);
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!(img.data, vec![0xAA, 0xBB, 0xCC, 255]);
    }

    #[test]
    fn png_interlaced_adam7() {
        let (w, h) = (5, 5);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                px.extend_from_slice(&[(x * 50) as u8, (y * 50) as u8, 123, 200]);
            }
        }
        let bytes = make_interlaced_rgba_png(w, h, &px);
        let img = decode_png(&bytes, &default_caps()).unwrap();
        assert_eq!((img.width, img.height), (w, h));
        assert_eq!(img.data, px);
    }

    #[test]
    fn png_refuses_too_big_header_without_allocating() {
        let huge = make_png_ihdr(100_000, 100_000, 8, 6, 0);
        let err = decode_png(&huge, &default_caps()).err().unwrap();
        assert_eq!(err, DecodeError::TooBig);

        let mut tight = default_caps();
        tight.max_bytes = 12;
        let px = vec![0u8; 2 * 2 * 4];
        let small = encode_png(2, 2, ColorType::Rgba, BitDepth::Eight, None, None, &px);
        assert_eq!(decode_png(&small, &tight).err(), Some(DecodeError::TooBig));
    }

    #[test]
    fn png_deadline_in_past_times_out() {
        let px = vec![1, 2, 3, 255];
        let bytes = encode_png(1, 1, ColorType::Rgba, BitDepth::Eight, None, None, &px);
        let mut caps = default_caps();
        caps.deadline = Instant::now() - Duration::from_secs(1);
        assert_eq!(decode_png(&bytes, &caps).err(), Some(DecodeError::Timeout));
    }

    #[test]
    fn corrupt_and_unknown_data_rejected() {
        assert!(matches!(
            decode_png(b"not a png", &default_caps()),
            Err(DecodeError::Bad(_))
        ));
        let mut corrupt = PNG_MAGIC.to_vec();
        corrupt.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R', 1, 2, 3]);
        assert!(matches!(
            decode_any(&corrupt, &default_caps()),
            Err(DecodeError::Bad(_))
        ));
        assert!(!is_image_magic(b"hello"));
        assert!(matches!(
            decode_any(b"hello", &default_caps()),
            Err(DecodeError::Bad(_))
        ));
    }

    #[test]
    fn zlib_round_trip_and_limit() {
        let raw: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        let compressed = deflate_zlib(&raw);
        let out = inflate_zlib(&compressed, raw.len()).unwrap();
        assert_eq!(out, raw);

        let err = inflate_zlib(&compressed, raw.len() - 1).err().unwrap();
        assert_eq!(err, DecodeError::TooBig);

        assert!(matches!(
            inflate_zlib(b"not zlib", 1024),
            Err(DecodeError::Bad(_))
        ));
    }

    // Minimal valid 8x8 grayscale baseline JPEG (1 component, DC=0, AC=EOB -> mid-gray 128).
    const TINY_GRAY_JPEG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xff, 0xc0, 0x00, 0x0b,
        0x08, 0x00, 0x08, 0x00, 0x08, 0x01, 0x01, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x14, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00,
        0x00, 0x3f, 0x00, 0x3f, 0xff, 0xd9,
    ];

    // Minimal valid 8x8 YCbCr baseline JPEG (3 components, all DC=0, AC=EOB).
    const TINY_COLOR_JPEG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xff, 0xc0, 0x00, 0x11,
        0x08, 0x00, 0x08, 0x00, 0x08, 0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00,
        0xff, 0xc4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff,
        0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x3f, 0x00, 0x03, 0xff,
        0xd9,
    ];

    #[test]
    fn jpeg_decode_and_caps() {
        assert!(is_image_magic(TINY_GRAY_JPEG));
        let gray = decode_any(TINY_GRAY_JPEG, &default_caps()).unwrap();
        assert_eq!((gray.width, gray.height), (8, 8));
        assert_eq!(gray.data.len(), 8 * 8 * 4);
        assert_eq!(gray.data[3], 255);
        assert!((gray.data[0] as i32 - 128).abs() <= 1);
        assert_eq!(gray.data[0], gray.data[1]);
        assert_eq!(gray.data[1], gray.data[2]);

        let color = decode_any(TINY_COLOR_JPEG, &default_caps()).unwrap();
        assert_eq!((color.width, color.height), (8, 8));
        assert_eq!(color.data.len(), 8 * 8 * 4);
        assert_eq!(color.data[3], 255);

        let mut small_dim = default_caps();
        small_dim.max_width = 4;
        assert_eq!(
            decode_any(TINY_GRAY_JPEG, &small_dim).err(),
            Some(DecodeError::TooBig)
        );
    }

    #[test]
    fn gif_first_frame_and_caps() {
        let mut buf = Vec::new();
        let palette = [255, 0, 0, 0, 255, 0];
        {
            let mut enc = gif::Encoder::new(&mut buf, 2, 2, &palette).unwrap();
            let frame = gif::Frame {
                width: 2,
                height: 2,
                buffer: Cow::Borrowed(&[0, 1, 1, 0]),
                ..Default::default()
            };
            enc.write_frame(&frame).unwrap();
        }
        assert!(is_image_magic(&buf));
        let img = decode_any(&buf, &default_caps()).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(
            img.data,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 255, 0, 0, 255
            ]
        );

        let mut caps = default_caps();
        caps.max_bytes = 4;
        assert_eq!(decode_any(&buf, &caps).err(), Some(DecodeError::TooBig));
    }

    #[test]
    fn gif_subframe_offset_composited_on_canvas() {
        let mut buf = Vec::new();
        let palette = [0, 0, 255, 255, 255, 0];
        {
            let mut enc = gif::Encoder::new(&mut buf, 2, 2, &palette).unwrap();
            let frame = gif::Frame {
                left: 1,
                top: 1,
                width: 1,
                height: 1,
                buffer: Cow::Borrowed(&[0]),
                ..Default::default()
            };
            enc.write_frame(&frame).unwrap();
        }
        let img = decode_any(&buf, &default_caps()).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(
            img.data,
            vec![0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255]
        );
    }
}
