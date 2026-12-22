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
/// Refuse frames above this size (protects both ends).
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Encode a socket frame: type, u32 LE length, payload.
pub fn encode_frame(kind: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.reserve(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

/// Try to decode one frame from the front of `buf`. Returns (type, payload range end) consumed length.
/// `Ok(None)` = need more bytes. `Err` = protocol violation.
/// (frame type, payload, bytes consumed)
pub type Frame<'a> = (u8, &'a [u8], usize);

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
pub fn encode_data(kind: u8, pane: u32, data: &[u8], out: &mut Vec<u8>) {
    out.reserve(5 + data.len());
    out.push(kind);
    out.extend_from_slice(&pane.to_le_bytes());
    out.extend_from_slice(data);
}

pub fn decode_data(payload: &[u8]) -> Option<(u8, u32, &[u8])> {
    if payload.len() < 5 {
        return None;
    }
    let pane = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
    Some((payload[0], pane, &payload[5..]))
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
}
