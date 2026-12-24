//! iTerm2 inline images (OSC 1337 File= / MultipartFile= / FilePart= / FileEnd).
//! Spec: <https://iterm2.com/documentation-images.html>.
//!
//! The web client (`lb-web`) includes this file with `#[path]`: keep it free of everything else in
//! this crate but the base64 decoder.

use super::b64 as from_base64;

/// A size from `width=` / `height=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Dim {
    #[default]
    Auto,
    Cells(u32),
    Pixels(u32),
    Percent(u32),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ItermFile {
    pub name: Option<String>,
    pub inline: bool,
    pub width: Dim,
    pub height: Dim,
    pub preserve_aspect: bool,
    /// Decoded file bytes (empty for `MultipartFile=`).
    pub data: Vec<u8>,
}

pub(crate) enum Osc1337 {
    File(ItermFile),
    MultipartStart(ItermFile),
    /// Base64 text of one part (not decoded yet).
    FilePart(Vec<u8>),
    FileEnd,
    Other,
}

fn parse_dim(val: &[u8]) -> Dim {
    let Ok(s) = std::str::from_utf8(val) else {
        return Dim::Auto;
    };
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("auto") {
        return Dim::Auto;
    }
    if let Some(n) = s.strip_suffix("px") {
        return n.parse::<u32>().map(Dim::Pixels).unwrap_or(Dim::Auto);
    }
    if let Some(n) = s.strip_suffix('%') {
        return n.parse::<u32>().map(Dim::Percent).unwrap_or(Dim::Auto);
    }
    s.parse::<u32>().map(Dim::Cells).unwrap_or(Dim::Auto)
}

fn parse_args(args: &[u8], max_bytes: usize) -> Option<ItermFile> {
    let mut file = ItermFile {
        preserve_aspect: true,
        ..ItermFile::default()
    };
    for part in args.split(|&b| b == b';') {
        if part.is_empty() {
            continue;
        }
        let Some(eq) = memchr::memchr(b'=', part) else {
            continue;
        };
        let key = &part[..eq];
        let val = &part[eq + 1..];
        match key {
            b"name" => {
                if let Some(decoded) = from_base64(val) {
                    file.name = Some(String::from_utf8_lossy(&decoded).into_owned());
                }
            }
            b"size" => {
                if let Ok(s) = std::str::from_utf8(val) {
                    let s = s.trim();
                    if let Ok(sz) = s.parse::<usize>() {
                        if sz > max_bytes {
                            return None;
                        }
                    } else if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
                        // Overflowed usize: strictly larger than max_bytes.
                        return None;
                    }
                }
            }
            b"width" => file.width = parse_dim(val),
            b"height" => file.height = parse_dim(val),
            b"preserveAspectRatio" => match val {
                b"0" => file.preserve_aspect = false,
                b"1" => file.preserve_aspect = true,
                _ => {}
            },
            b"inline" => match val {
                b"0" => file.inline = false,
                b"1" => file.inline = true,
                _ => {}
            },
            _ => {}
        }
    }
    Some(file)
}

fn decode_b64_capped(b64: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    // Reject obvious oversize inputs before copying/decoding.
    let mut non_ws_non_pad: usize = 0;
    let mut has_ws = false;
    for &b in b64 {
        if b.is_ascii_whitespace() {
            has_ws = true;
        } else if b != b'=' {
            non_ws_non_pad += 1;
        }
    }
    if (non_ws_non_pad / 4)
        .saturating_mul(3)
        .saturating_add(match non_ws_non_pad % 4 {
            2 => 1,
            3 => 2,
            _ => 0,
        })
        > max_bytes
    {
        return None;
    }

    let decoded = if has_ws {
        let clean: Vec<u8> = b64
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        from_base64(&clean)?
    } else {
        from_base64(b64)?
    };
    if decoded.len() > max_bytes {
        return None;
    }
    Some(decoded)
}

/// `params`: the OSC parameters after `1337`, split on `;`. `max_bytes`: cap on decoded data.
pub(crate) fn parse(params: &[&[u8]], max_bytes: usize) -> Option<Osc1337> {
    if params.is_empty() {
        return Some(Osc1337::Other);
    }
    let total_len = params
        .iter()
        .fold(params.len().saturating_sub(1), |acc, p| {
            acc.saturating_add(p.len())
        });
    let mut joined = Vec::with_capacity(total_len);
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            joined.push(b';');
        }
        joined.extend_from_slice(p);
    }

    if let Some(rest) = joined.strip_prefix(b"File=") {
        let colon = memchr::memchr(b':', rest)?;
        let (args, b64) = (&rest[..colon], &rest[colon + 1..]);
        let mut file = parse_args(args, max_bytes)?;
        file.data = decode_b64_capped(b64, max_bytes)?;
        Some(Osc1337::File(file))
    } else if let Some(rest) = joined.strip_prefix(b"MultipartFile=") {
        let args = match memchr::memchr(b':', rest) {
            Some(colon) => &rest[..colon],
            None => rest,
        };
        let file = parse_args(args, max_bytes)?;
        Some(Osc1337::MultipartStart(file))
    } else if let Some(rest) = joined.strip_prefix(b"FilePart=") {
        Some(Osc1337::FilePart(rest.to_vec()))
    } else if joined == b"FileEnd" {
        Some(Osc1337::FileEnd)
    } else {
        Some(Osc1337::Other)
    }
}

fn resolve_dim(dim: Dim, cell_px: f64, term_px: f64) -> Option<f64> {
    match dim {
        Dim::Auto => None,
        Dim::Cells(n) if n > 0 => Some(f64::from(n) * cell_px),
        Dim::Pixels(n) if n > 0 => Some(f64::from(n)),
        Dim::Percent(n) if n > 0 => Some(term_px * f64::from(n) / 100.0),
        _ => None,
    }
}

/// Cells the image covers: (cols, rows).
pub(crate) fn cell_extent(
    f: &ItermFile,
    img_w: u32,
    img_h: u32,
    cell_px: (u16, u16),
    term_cols: u16,
    term_rows: u16,
) -> (u16, u16) {
    let cw = f64::from(cell_px.0.max(1));
    let ch = f64::from(cell_px.1.max(1));
    let tc = u32::from(term_cols.max(1));
    let tr = u32::from(term_rows.max(1));
    let term_w = f64::from(tc) * cw;
    let term_h = f64::from(tr) * ch;
    let iw = f64::from(img_w.max(1));
    let ih = f64::from(img_h.max(1));

    let (w, h) = match (
        resolve_dim(f.width, cw, term_w),
        resolve_dim(f.height, ch, term_h),
    ) {
        (None, None) => {
            if iw > term_w {
                let scale = term_w / iw;
                (term_w, ih * scale)
            } else {
                (iw, ih)
            }
        }
        (Some(w), None) => {
            let h = if f.preserve_aspect { ih * (w / iw) } else { ih };
            (w, h)
        }
        (None, Some(h)) => {
            let w = if f.preserve_aspect { iw * (h / ih) } else { iw };
            (w, h)
        }
        (Some(bw), Some(bh)) => {
            if f.preserve_aspect {
                let scale = (bw / iw).min(bh / ih);
                (iw * scale, ih * scale)
            } else {
                (bw, bh)
            }
        }
    };

    let max_cols = f64::from(tc.min(u32::from(u16::MAX)));
    let cols = (w / cw - 1e-9).ceil().clamp(1.0, max_cols) as u16;
    let rows = (h / ch - 1e-9).ceil().clamp(1.0, f64::from(u16::MAX)) as u16;
    (cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_file_all_keys_and_defaults() {
        let params: &[&[u8]] = &[
            b"File=name=Zm9v",
            b"size=3",
            b"width=10",
            b"height=50%",
            b"preserveAspectRatio=0",
            b"inline=1:AAAA",
        ];
        let Some(Osc1337::File(f)) = parse(params, 16) else {
            panic!("expected File");
        };
        assert_eq!(f.name.as_deref(), Some("foo"));
        assert!(f.inline);
        assert_eq!(f.width, Dim::Cells(10));
        assert_eq!(f.height, Dim::Percent(50));
        assert!(!f.preserve_aspect);
        assert_eq!(f.data, vec![0, 0, 0]);

        // Defaults: inline=false, preserve_aspect=true, width/height=Auto.
        let Some(Osc1337::File(d)) = parse(&[b"File=:"], 16) else {
            panic!("expected File");
        };
        assert!(!d.inline);
        assert!(d.preserve_aspect);
        assert_eq!(d.width, Dim::Auto);
        assert_eq!(d.height, Dim::Auto);
        assert!(d.name.is_none());
        assert!(d.data.is_empty());
    }

    #[test]
    fn parse_name_with_padding_and_px_auto_dims() {
        // "a" base64 is "YQ==" (contains '=' inside value).
        let params: &[&[u8]] = &[b"File=name=YQ==", b"width=120px", b"height=auto:AQID"];
        let Some(Osc1337::File(f)) = parse(params, 16) else {
            panic!("expected File");
        };
        assert_eq!(f.name.as_deref(), Some("a"));
        assert_eq!(f.width, Dim::Pixels(120));
        assert_eq!(f.height, Dim::Auto);
        assert_eq!(f.data, vec![1, 2, 3]);
    }

    #[test]
    fn parse_tolerates_missing_padding_and_newlines() {
        // "hi" is "aGk=" -> send without padding and with newlines.
        let Some(Osc1337::File(f)) = parse(&[b"File=inline=1:a\nG\r\nk"], 16) else {
            panic!("expected File");
        };
        assert_eq!(f.data, b"hi");
    }

    #[test]
    fn parse_oversize_rejected() {
        // Declared size > max_bytes.
        assert!(parse(&[b"File=size=100;inline=1:AAAA"], 16).is_none());
        // Overflowing decimal size > max_bytes.
        assert!(parse(&[b"File=size=99999999999999999999999999999;inline=1:"], 16).is_none());
        // Decoded data > max_bytes without declared size.
        assert!(parse(&[b"File=inline=1:AAAA"], 2).is_none());
        // Exact limit allowed.
        let Some(Osc1337::File(f)) = parse(&[b"File=size=3;inline=1:AAAA"], 3) else {
            panic!("expected File");
        };
        assert_eq!(f.data.len(), 3);
        // Multipart oversize declared size.
        assert!(parse(&[b"MultipartFile=size=5;inline=1"], 4).is_none());
    }

    #[test]
    fn parse_missing_colon_is_none() {
        assert!(parse(&[b"File=inline=1"], 16).is_none());
    }

    #[test]
    fn parse_multipart_and_other() {
        let Some(Osc1337::MultipartStart(f)) =
            parse(&[b"MultipartFile=name=Zm9v", b"inline=1"], 16)
        else {
            panic!("expected MultipartStart");
        };
        assert_eq!(f.name.as_deref(), Some("foo"));
        assert!(f.inline);
        assert!(f.preserve_aspect);
        assert!(f.data.is_empty());

        let Some(Osc1337::FilePart(part)) = parse(&[b"FilePart=AQID"], 16) else {
            panic!("expected FilePart");
        };
        assert_eq!(part, b"AQID");

        assert!(matches!(parse(&[b"FileEnd"], 16), Some(Osc1337::FileEnd)));
        assert!(matches!(
            parse(&[b"SetUserVar=foo=YmFy"], 16),
            Some(Osc1337::Other)
        ));
        assert!(matches!(
            parse(&[b"CurrentDir=/tmp"], 16),
            Some(Osc1337::Other)
        ));
        assert!(matches!(parse(&[], 16), Some(Osc1337::Other)));
    }

    #[test]
    fn cell_extent_cases() {
        let base = ItermFile {
            preserve_aspect: true,
            ..ItermFile::default()
        };
        let cell = (8, 16);

        // Both auto, fits in terminal: 80x48 -> 10x3 cells.
        assert_eq!(cell_extent(&base, 80, 48, cell, 80, 24), (10, 3));

        // Both auto, wider than terminal (80 cols * 8px = 640px): 1280x640 -> 640x320 -> 80x20.
        assert_eq!(cell_extent(&base, 1280, 640, cell, 80, 24), (80, 20));

        // Width in cells, height auto, preserve aspect: 200x100 scaled to 10 cols (80px) -> 80x40 -> 10x3.
        let f = ItermFile {
            width: Dim::Cells(10),
            ..base.clone()
        };
        assert_eq!(cell_extent(&f, 200, 100, cell, 80, 24), (10, 3));

        // Width in cells, height auto, no preserve aspect: height stays 100px -> ceil(100/16) = 7.
        let f = ItermFile {
            width: Dim::Cells(10),
            preserve_aspect: false,
            ..base.clone()
        };
        assert_eq!(cell_extent(&f, 200, 100, cell, 80, 24), (10, 7));

        // Height in pixels, width auto, preserve aspect: 100x50 at h=80px -> w=160px -> 20x5.
        let f = ItermFile {
            height: Dim::Pixels(80),
            ..base.clone()
        };
        assert_eq!(cell_extent(&f, 100, 50, cell, 80, 24), (20, 5));

        // Both given with preserve aspect: fit 200x100 inside 160x160 (20 cols x 10 rows) -> 160x80 -> 20x5.
        let f = ItermFile {
            width: Dim::Cells(20),
            height: Dim::Cells(10),
            ..base.clone()
        };
        assert_eq!(cell_extent(&f, 200, 100, cell, 80, 24), (20, 5));

        // Both given without preserve aspect: exact box 20x10.
        let f = ItermFile {
            width: Dim::Cells(20),
            height: Dim::Cells(10),
            preserve_aspect: false,
            ..base.clone()
        };
        assert_eq!(cell_extent(&f, 200, 100, cell, 80, 24), (20, 10));

        // Percent dimensions: 50% of 80 cols = 40 cols, 25% of 24 rows = 6 rows.
        let f = ItermFile {
            width: Dim::Percent(50),
            height: Dim::Percent(25),
            preserve_aspect: false,
            ..base.clone()
        };
        assert_eq!(cell_extent(&f, 10, 10, cell, 80, 24), (40, 6));

        // Minimum 1x1 and clamp cols to term_cols.
        let f = ItermFile {
            width: Dim::Cells(200),
            height: Dim::Pixels(1),
            preserve_aspect: false,
            ..base
        };
        assert_eq!(cell_extent(&f, 1, 1, cell, 80, 24), (80, 1));
    }
}
