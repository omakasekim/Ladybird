//! Unix-socket framing and binary terminal-data payloads (ARCHITECTURE "Wire protocol").

pub const FRAME_JSON: u8 = b'J';
pub const FRAME_BINARY: u8 = b'B';
pub const KIND_OUTPUT: u8 = 1;
pub const KIND_INPUT: u8 = 2;
/// Server → client: reset this pane's terminal, then feed these bytes (sent after a queue overflow).
pub const KIND_SNAPSHOT: u8 = 3;
/// Both directions: bytes of a `tcp.forward` channel (the u32 is the channel id, not a pane).
/// A zero-length payload closes the channel.
pub const KIND_TCP: u8 = 4;
/// Client → server (flow control, after `conn.flow`): `u8 kind, u32 LE pane, u32 LE bytes`, the
/// number of output bytes of that pane the client has consumed (the payloads of Output and
/// Snapshot frames after their 5-byte header). Servers without flow control ignore it.
pub const KIND_ACK: u8 = 5;
/// Server → client: [`KIND_SNAPSHOT`] with its bytes compressed (raw deflate). Only after
/// `conn.binary {"deflate": true}`; acks count the compressed bytes.
pub const KIND_SNAPSHOT_Z: u8 = 6;
/// Server → client: a snapshot, or a part of the scrollback, with the number of its first line.
/// Only after `conn.binary {"lines": true}`, and then instead of [`KIND_SNAPSHOT`] and of the base64
/// text in answers. After pane number: see [`Lines`].
pub const KIND_LINES: u8 = 7;
/// Smallest and largest window a server grants for `conn.flow`.
pub const FLOW_WINDOW_MIN: u32 = 64 * 1024;
pub const FLOW_WINDOW_MAX: u32 = 16 * 1024 * 1024;
/// Refuse frames above this size (protects both ends).
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Encode a socket frame: type, u32 LE length, payload.
///
/// ```
/// use lb_proto::frame::{FRAME_JSON, decode_frame, encode_frame};
/// let mut buf = Vec::new();
/// encode_frame(FRAME_JSON, br#"{"id":1}"#, &mut buf);
/// assert_eq!(&buf[..5], &[b'J', 8, 0, 0, 0]);
/// let (kind, payload, used) = decode_frame(&buf).unwrap().unwrap();
/// assert_eq!((kind, payload, used), (FRAME_JSON, &br#"{"id":1}"#[..], buf.len()));
/// assert_eq!(decode_frame(&buf[..7]), Ok(None)); // need more bytes
/// assert!(decode_frame(b"X\0\0\0\0").is_err()); // unknown frame type
/// ```
pub fn encode_frame(kind: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.reserve(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

/// (frame type, payload, bytes consumed)
pub type Frame<'a> = (u8, &'a [u8], usize);

/// Try to decode one frame from the front of `buf` (see [`encode_frame`]).
/// `Ok(None)` = need more bytes. `Err` = protocol violation (unknown type, over [`MAX_FRAME`]).
pub fn decode_frame(buf: &[u8]) -> Result<Option<Frame<'_>>, &'static str> {
    if buf.len() < 5 {
        return Ok(None);
    }
    let kind = buf[0];
    if kind != FRAME_JSON && kind != FRAME_BINARY {
        return Err("unknown frame type");
    }
    let len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if len > MAX_FRAME {
        return Err("frame too large");
    }
    if buf.len() < 5 + len {
        return Ok(None);
    }
    Ok(Some((kind, &buf[5..5 + len], 5 + len)))
}

/// Binary terminal payload: kind, u32 LE pane number, bytes.
///
/// ```
/// use lb_proto::frame::{KIND_OUTPUT, decode_data, encode_data};
/// let mut p = Vec::new();
/// encode_data(KIND_OUTPUT, 17, b"hi", &mut p);
/// assert_eq!(decode_data(&p), Some((KIND_OUTPUT, 17, &b"hi"[..])));
/// assert_eq!(decode_data(&p[..4]), None);
/// ```
pub fn encode_data(kind: u8, pane: u32, data: &[u8], out: &mut Vec<u8>) {
    out.reserve(5 + data.len());
    out.push(kind);
    out.extend_from_slice(&pane.to_le_bytes());
    out.extend_from_slice(data);
}

/// The inverse of [`encode_data`]: (kind, pane, bytes); None if shorter than the header.
pub fn decode_data(payload: &[u8]) -> Option<(u8, u32, &[u8])> {
    if payload.len() < 5 {
        return None;
    }
    let pane = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
    Some((payload[0], pane, &payload[5..]))
}

/// The data of a [`KIND_LINES`] payload: `u64 re, i64 first, i64 oldest, u16 cols, u16 rows, u8 flags,
/// bytes`, all little endian. Flags: 1 compressed, 2 more follows.
///
/// ```
/// use lb_proto::frame::{KIND_LINES, Lines, decode_data};
/// let size = (80, 24);
/// let l = Lines { re: 5, first: 1200, oldest: 0, size, deflated: true, more: false, bytes: b"..." };
/// let mut p = Vec::new();
/// l.encode(17, &mut p);
/// let (kind, pane, data) = decode_data(&p).unwrap();
/// assert_eq!((kind, pane, Lines::decode(data)), (KIND_LINES, 17, Some(l)));
/// assert_eq!(Lines::decode(&data[..28]), None);
/// // More than fits in a frame.
/// let bytes = &vec![7; Lines::PART + 1][..];
/// let parts: Vec<Lines> = Lines { bytes, ..l }.parts().collect();
/// assert_eq!(parts, [Lines { more: true, bytes: &bytes[1..], ..l }, Lines { bytes: &[7], ..l }]);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lines<'a> {
    /// The id of the request they belong to, whose answer follows. 0: nobody asked, the pane was
    /// too far behind and starts anew with them.
    pub re: u64,
    /// The number of the first line, in the pane's scrollback.
    pub first: i64,
    /// The number of the oldest line that the server has.
    pub oldest: i64,
    /// Columns and rows of the terminal that the bytes are for: the pane's, or one row for a part of the
    /// scrollback.
    pub size: (u16, u16),
    /// The bytes are compressed (raw deflate).
    pub deflated: bool,
    /// There are more bytes than these: the rest is in the next frame for this pane.
    pub more: bool,
    /// Output that rebuilds the lines.
    pub bytes: &'a [u8],
}

impl<'a> Lines<'a> {
    /// The most bytes in one frame.
    pub const PART: usize = 4 << 20;
    const DEFLATED: u8 = 1;
    const MORE: u8 = 2;

    /// The same in as many frames as it takes.
    pub fn parts(self) -> impl Iterator<Item = Lines<'a>> {
        let n = self.bytes.len().div_ceil(Self::PART).max(1);
        (0..n).map(move |i| {
            let rest = &self.bytes[i * Self::PART..];
            Lines {
                more: i + 1 < n,
                bytes: &rest[..rest.len().min(Self::PART)],
                ..self
            }
        })
    }

    /// The whole payload but the bytes.
    pub fn encode_head(&self, pane: u32, out: &mut Vec<u8>) {
        let mut head = [0; 29];
        head[..8].copy_from_slice(&self.re.to_le_bytes());
        head[8..16].copy_from_slice(&self.first.to_le_bytes());
        head[16..24].copy_from_slice(&self.oldest.to_le_bytes());
        head[24..26].copy_from_slice(&self.size.0.to_le_bytes());
        head[26..28].copy_from_slice(&self.size.1.to_le_bytes());
        for (on, flag) in [(self.deflated, Self::DEFLATED), (self.more, Self::MORE)] {
            head[28] |= if on { flag } else { 0 };
        }
        encode_data(KIND_LINES, pane, &head, out);
    }

    pub fn encode(&self, pane: u32, out: &mut Vec<u8>) {
        self.encode_head(pane, out);
        out.extend_from_slice(self.bytes);
    }

    pub fn decode(data: &'a [u8]) -> Option<Lines<'a>> {
        let (re, rest) = data.split_first_chunk::<8>()?;
        let (first, rest) = rest.split_first_chunk::<8>()?;
        let (oldest, rest) = rest.split_first_chunk::<8>()?;
        let (cols, rest) = rest.split_first_chunk::<2>()?;
        let (rows, rest) = rest.split_first_chunk::<2>()?;
        let (flags, bytes) = rest.split_first()?;
        Some(Lines {
            re: u64::from_le_bytes(*re),
            first: i64::from_le_bytes(*first),
            oldest: i64::from_le_bytes(*oldest),
            size: (u16::from_le_bytes(*cols), u16::from_le_bytes(*rows)),
            deflated: flags & Self::DEFLATED != 0,
            more: flags & Self::MORE != 0,
            bytes,
        })
    }
}

/// A complete KIND_ACK data payload (wrap it in a binary frame / WebSocket binary message).
///
/// ```
/// use lb_proto::frame::{decode_ack, encode_ack};
/// let mut p = Vec::new();
/// encode_ack(3, 65536, &mut p);
/// assert_eq!(p.len(), 9);
/// assert_eq!(decode_ack(&p), Some((3, 65536)));
/// assert_eq!(decode_ack(&p[..8]), None);
/// ```
pub fn encode_ack(pane: u32, bytes: u32, out: &mut Vec<u8>) {
    out.reserve(9);
    out.push(KIND_ACK);
    out.extend_from_slice(&pane.to_le_bytes());
    out.extend_from_slice(&bytes.to_le_bytes());
}

/// (pane, bytes) of a KIND_ACK payload; None if it is not one or is malformed.
pub fn decode_ack(payload: &[u8]) -> Option<(u32, u32)> {
    match decode_data(payload)? {
        (KIND_ACK, pane, b) if b.len() == 4 => {
            Some((pane, u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let mut v = Vec::new();
        let mut d = Vec::new();
        encode_data(KIND_OUTPUT, 17, b"hi\x1b[0m", &mut d);
        encode_frame(FRAME_BINARY, &d, &mut v);
        encode_frame(FRAME_JSON, b"{}", &mut v);
        let (k, p, used) = decode_frame(&v).unwrap().unwrap();
        assert_eq!(k, FRAME_BINARY);
        assert_eq!(decode_data(p), Some((KIND_OUTPUT, 17, &b"hi\x1b[0m"[..])));
        let (k2, p2, _) = decode_frame(&v[used..]).unwrap().unwrap();
        assert_eq!((k2, p2), (FRAME_JSON, &b"{}"[..]));
        assert_eq!(decode_frame(&v[..3]).unwrap(), None);
    }

    #[test]
    fn ack_roundtrip_and_malformed() {
        let mut p = Vec::new();
        encode_ack(42, 0xdead_beef, &mut p);
        assert_eq!(p.len(), 9);
        assert_eq!(decode_ack(&p), Some((42, 0xdead_beef)));
        assert_eq!(decode_data(&p).map(|d| d.0), Some(KIND_ACK));
        assert_eq!(decode_ack(&p[..8]), None, "short");
        let mut long = p.clone();
        long.push(0);
        assert_eq!(decode_ack(&long), None, "long");
        let mut other = p.clone();
        other[0] = KIND_OUTPUT;
        assert_eq!(decode_ack(&other), None, "other kind");
        assert_eq!(decode_ack(&[]), None);
    }
}
