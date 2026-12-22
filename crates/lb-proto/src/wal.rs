//! On-disk framing of the server's write-ahead journal (`$LADYBIRD_HOME/state.journal`), shared by
//! `ladybirdd` (writer, crates/lb-server/src/journal.rs) and `lb doctor` (checker).
//!
//! Header: `MAGIC` (8 bytes) + `u64 LE` generation. Records: `u32 LE len`, `u32 LE crc32(payload)`,
//! payload. A reader stops at the first torn or bad record.

pub const MAGIC: &[u8; 8] = b"LBJRNL01";
pub const HEADER_LEN: usize = 16;
pub const MAX_RECORD: usize = 64 << 20;

const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

/// CRC-32 (IEEE 802.3, reflected), as zlib.
///
/// ```
/// assert_eq!(lb_proto::wal::crc32(b"123456789"), 0xCBF4_3926); // the standard check value
/// assert_eq!(lb_proto::wal::crc32(b""), 0);
/// ```
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c = CRC_TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// The 16-byte header for `generation`.
///
/// ```
/// use lb_proto::wal::{header, parse_header};
/// let h = header(42);
/// assert_eq!(&h[..8], b"LBJRNL01");
/// assert_eq!(parse_header(&h), Some(42));
/// assert_eq!(parse_header(b"LBJRNL0"), None);
/// ```
pub fn header(generation: u64) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..8].copy_from_slice(MAGIC);
    h[8..].copy_from_slice(&generation.to_le_bytes());
    h
}

/// Generation of a journal file's bytes, if the header is valid.
pub fn parse_header(file: &[u8]) -> Option<u64> {
    if file.len() < HEADER_LEN || &file[..8] != MAGIC {
        return None;
    }
    let mut g = [0u8; 8];
    g.copy_from_slice(&file[8..16]);
    Some(u64::from_le_bytes(g))
}

/// Append one record.
pub fn encode_record(payload: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(payload).to_le_bytes());
    out.extend_from_slice(payload);
}

/// Why a scan stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Clean end.
    End,
    /// A record runs past the end (crash mid-write).
    Torn,
    /// Checksum mismatch or absurd length.
    Bad,
}

/// Payloads of a journal body (after the header), up to the first torn or bad record, and the
/// byte offset where the scan stopped.
///
/// ```
/// use lb_proto::wal::{Stop, encode_record, split_records};
/// let mut body = Vec::new();
/// encode_record(b"one", &mut body);
/// encode_record(b"two", &mut body);
/// let good = body.len();
/// assert_eq!(split_records(&body), (vec![&b"one"[..], &b"two"[..]], Stop::End, good));
/// // A crash mid-write leaves a torn tail: the complete records still read back.
/// encode_record(b"three", &mut body);
/// let (recs, stop, at) = split_records(&body[..body.len() - 2]);
/// assert_eq!((recs.len(), stop, at), (2, Stop::Torn, good));
/// ```
pub fn split_records(body: &[u8]) -> (Vec<&[u8]>, Stop, usize) {
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        let rest = &body[off..];
        if rest.is_empty() {
            return (out, Stop::End, off);
        }
        if rest.len() < 8 {
            return (out, Stop::Torn, off);
        }
        let len = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let crc = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]);
        if len > MAX_RECORD {
            return (out, Stop::Bad, off);
        }
        if rest.len() < 8 + len {
            return (out, Stop::Torn, off);
        }
        let payload = &rest[8..8 + len];
        if crc32(payload) != crc {
            return (out, Stop::Bad, off);
        }
        out.push(payload);
        off += 8 + len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_framing() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let mut b = Vec::new();
        encode_record(b"one", &mut b);
        encode_record(b"two!", &mut b);
        let (r, s, off) = split_records(&b);
        assert_eq!(r, vec![&b"one"[..], &b"two!"[..]]);
        assert_eq!((s, off), (Stop::End, b.len()));
        let (r, s, _) = split_records(&b[..b.len() - 1]);
        assert_eq!((r.len(), s), (1, Stop::Torn));
        let mut c = b.clone();
        c[9] ^= 4;
        assert_eq!(split_records(&c).1, Stop::Bad);
        assert_eq!(parse_header(&header(7)), Some(7));
        assert_eq!(parse_header(b"nope"), None);
    }
}
