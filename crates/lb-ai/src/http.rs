//! A minimal blocking HTTP/1.1 POST with a streamed response (chunked, Content-Length or
//! read-to-close), split into lines for the NDJSON (Ollama) and SSE (OpenAI) decoders.

use crate::{Api, Error, Target};
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Reads wake this often to look at the cancel flag.
const POLL: Duration = Duration::from_millis(100);
const MAX_HEADER: usize = 64 * 1024;
/// One NDJSON/SSE line, or a whole non-streamed JSON answer.
const MAX_LINE: usize = 1024 * 1024;
/// Error bodies are read up to this.
const MAX_ERROR_BODY: usize = 8 * 1024;

struct Reader<'a> {
    s: TcpStream,
    buf: Vec<u8>,
    pos: usize,
    idle: Duration,
    cancel: Option<&'a AtomicBool>,
    eof: bool,
}

impl Reader<'_> {
    /// Read more bytes into the buffer; Ok(false) at EOF.
    fn fill(&mut self) -> Result<bool, Error> {
        if self.eof {
            return Ok(false);
        }
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        let started = Instant::now();
        let mut tmp = [0u8; 8192];
        loop {
            if self.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(Error::Cancelled);
            }
            match self.s.read(&mut tmp) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(false);
                }
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                    return Ok(true);
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if started.elapsed() >= self.idle {
                        return Err(Error::Timeout);
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(Error::Io(e.to_string())),
            }
        }
    }

    fn avail(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Up to and including the next CRLF/LF, without it. None at EOF with nothing left.
    fn line(&mut self, max: usize) -> Result<Option<Vec<u8>>, Error> {
        loop {
            if let Some(i) = self.avail().iter().position(|&b| b == b'\n') {
                let mut l = self.avail()[..i].to_vec();
                self.pos += i + 1;
                if l.last() == Some(&b'\r') {
                    l.pop();
                }
                return Ok(Some(l));
            }
            if self.avail().len() > max {
                return Err(Error::Model("line too long".into()));
            }
            if !self.fill()? {
                if self.avail().is_empty() {
                    return Ok(None);
                }
                let l = self.avail().to_vec();
                self.pos = self.buf.len();
                return Ok(Some(l));
            }
        }
    }
}

enum Framing {
    Chunked,
    Length(usize),
    Close,
}

/// The decoded response body, delivered in pieces.
struct Body<'a, 'b> {
    r: &'b mut Reader<'a>,
    framing: Framing,
    /// Bytes left in the current chunk (chunked) or in the body (length).
    left: usize,
    done: bool,
}

impl Body<'_, '_> {
    fn next(&mut self) -> Result<Option<Vec<u8>>, Error> {
        if self.done {
            return Ok(None);
        }
        match self.framing {
            Framing::Close => {
                if self.r.avail().is_empty() && !self.r.fill()? {
                    self.done = true;
                    return Ok(None);
                }
                let v = self.r.avail().to_vec();
                self.r.pos = self.r.buf.len();
                Ok(Some(v))
            }
            Framing::Length(_) => {
                if self.left == 0 {
                    self.done = true;
                    return Ok(None);
                }
                if self.r.avail().is_empty() && !self.r.fill()? {
                    return Err(Error::Io("connection closed mid-body".into()));
                }
                let k = self.left.min(self.r.avail().len());
                let v = self.r.avail()[..k].to_vec();
                self.r.pos += k;
                self.left -= k;
                Ok(Some(v))
            }
            Framing::Chunked => {
                if self.left == 0 {
                    let l = self
                        .r
                        .line(1024)?
                        .ok_or_else(|| Error::Io("connection closed mid-chunk".into()))?;
                    let l = String::from_utf8_lossy(&l);
                    let size = l.split(';').next().unwrap_or("").trim();
                    let n = usize::from_str_radix(size, 16)
                        .map_err(|_| Error::Model(format!("bad chunk size {size:?}")))?;
                    if n == 0 {
                        self.done = true;
                        return Ok(None);
                    }
                    self.left = n;
                }
                if self.r.avail().is_empty() && !self.r.fill()? {
                    return Err(Error::Io("connection closed mid-chunk".into()));
                }
                let k = self.left.min(self.r.avail().len());
                let v = self.r.avail()[..k].to_vec();
                self.r.pos += k;
                self.left -= k;
                if self.left == 0 {
                    // The CRLF (or bare LF) after the chunk data.
                    match self.r.line(16)? {
                        Some(l) if l.is_empty() => {}
                        _ => return Err(Error::Model("bad chunk framing".into())),
                    }
                }
                Ok(Some(v))
            }
        }
    }
}

fn connect(t: &Target) -> Result<TcpStream, Error> {
    let mut last = String::from("no address");
    for a in &t.addrs {
        match TcpStream::connect_timeout(a, CONNECT_TIMEOUT) {
            Ok(s) => return Ok(s),
            Err(e) => last = format!("{a}: {e}"),
        }
    }
    Err(Error::Connect(last))
}

/// POST `body` to `t.path` and feed each piece of the answer's text to `emit` (false = stop).
pub(crate) fn post_stream(
    t: &Target,
    body: &str,
    idle: Duration,
    cancel: Option<&AtomicBool>,
    emit: &mut dyn FnMut(&str) -> bool,
) -> Result<(), Error> {
    let mut s = connect(t)?;
    let _ = s.set_nodelay(true);
    s.set_read_timeout(Some(POLL.min(idle)))
        .map_err(|e| Error::Io(e.to_string()))?;
    s.set_write_timeout(Some(idle))
        .map_err(|e| Error::Io(e.to_string()))?;
    let host = if t.host.contains(':') {
        format!("[{}]:{}", t.host, t.port)
    } else {
        format!("{}:{}", t.host, t.port)
    };
    let accept = match t.api {
        Api::Ollama => "application/x-ndjson",
        Api::OpenAi => "text/event-stream",
    };
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: ladybird\r\nContent-Type: application/json\r\n\
         Accept: {accept}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        t.path,
        body.len()
    );
    s.write_all(head.as_bytes())
        .and_then(|_| s.write_all(body.as_bytes()))
        .map_err(|e| Error::Io(e.to_string()))?;

    let mut r = Reader {
        s,
        buf: Vec::with_capacity(16 * 1024),
        pos: 0,
        idle,
        cancel,
        eof: false,
    };
    // Status line and headers (skipping 1xx).
    let (status, headers) = loop {
        let (status, headers) = read_head(&mut r)?;
        if !(100..200).contains(&status) {
            break (status, headers);
        }
    };
    let header = |k: &str| {
        headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
    };
    let framing = if header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        Framing::Chunked
    } else if let Some(n) = header("content-length").and_then(|v| v.trim().parse().ok()) {
        Framing::Length(n)
    } else {
        Framing::Close
    };
    let left = match framing {
        Framing::Length(n) => n,
        _ => 0,
    };
    let ctype = header("content-type").unwrap_or("").to_ascii_lowercase();
    let mut b = Body {
        r: &mut r,
        framing,
        left,
        done: false,
    };

    if !(200..300).contains(&status) {
        let mut raw = Vec::new();
        while raw.len() < MAX_ERROR_BODY {
            match b.next() {
                Ok(Some(v)) => raw.extend_from_slice(&v),
                _ => break,
            }
        }
        raw.truncate(MAX_ERROR_BODY);
        return Err(Error::Http(status, error_message(&raw)));
    }

    // A single JSON document (a server that ignored stream: true).
    let whole = ctype.starts_with("application/json");
    let mut pending: Vec<u8> = Vec::new();
    let mut sse_data: Vec<u8> = Vec::new();
    let mut got_any = false;
    loop {
        let piece = b.next()?;
        let end = piece.is_none();
        if let Some(p) = piece {
            pending.extend_from_slice(&p);
        }
        if whole {
            if pending.len() > MAX_LINE {
                return Err(Error::Model("answer too large".into()));
            }
            if !end {
                continue;
            }
            let v: Value = serde_json::from_slice(&pending)
                .map_err(|e| Error::Model(format!("unreadable answer: {e}")))?;
            if let Some(m) = stream_error(&v) {
                return Err(Error::Model(m));
            }
            let text = match t.api {
                Api::Ollama => v.pointer("/message/content"),
                Api::OpenAi => v.pointer("/choices/0/message/content"),
            }
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Model("answer has no message content".into()))?;
            emit(text);
            return Ok(());
        }
        // Complete lines; at the end, the unterminated tail too.
        loop {
            let line = match pending.iter().position(|&c| c == b'\n') {
                Some(i) => {
                    let mut l: Vec<u8> = pending.drain(..=i).collect();
                    l.pop();
                    if l.last() == Some(&b'\r') {
                        l.pop();
                    }
                    l
                }
                None if end && !pending.is_empty() => std::mem::take(&mut pending),
                None if end => Vec::new(),
                None => {
                    if pending.len() > MAX_LINE {
                        return Err(Error::Model("line too long".into()));
                    }
                    break;
                }
            };
            let step = match t.api {
                Api::Ollama => ollama_line(&line)?,
                Api::OpenAi => sse_line(&line, &mut sse_data, end && pending.is_empty())?,
            };
            match step {
                Step::Text(s) => {
                    got_any = true;
                    if !emit(&s) {
                        return Ok(());
                    }
                }
                Step::Done => return Ok(()),
                Step::Skip => {}
            }
            if end && pending.is_empty() {
                break;
            }
        }
        if end {
            return if got_any {
                Ok(())
            } else {
                Err(Error::Model("empty answer".into()))
            };
        }
    }
}

fn read_head(r: &mut Reader) -> Result<(u16, Vec<(String, String)>), Error> {
    let mut total = 0;
    let first = r
        .line(MAX_HEADER)?
        .ok_or_else(|| Error::Io("connection closed before an answer".into()))?;
    total += first.len();
    let first = String::from_utf8_lossy(&first).into_owned();
    let mut parts = first.split_whitespace();
    let proto = parts.next().unwrap_or("");
    if !proto.starts_with("HTTP/1.") {
        return Err(Error::Model(format!(
            "not an HTTP answer: {:?}",
            crate::clean(&first)
        )));
    }
    let status: u16 = parts
        .next()
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| Error::Model("bad status line".into()))?;
    let mut headers = Vec::new();
    loop {
        let l = r
            .line(MAX_HEADER)?
            .ok_or_else(|| Error::Io("connection closed in the headers".into()))?;
        total += l.len();
        if total > MAX_HEADER {
            return Err(Error::Model("headers too large".into()));
        }
        if l.is_empty() {
            return Ok((status, headers));
        }
        let l = String::from_utf8_lossy(&l);
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
}

enum Step {
    Text(String),
    Done,
    Skip,
}

/// `{"error": "..."}` (Ollama) or `{"error": {"message": "..."}}` (OpenAI).
fn stream_error(v: &Value) -> Option<String> {
    let e = v.get("error")?;
    let m = e
        .as_str()
        .map(str::to_owned)
        .or_else(|| e.get("message").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| e.to_string());
    Some(crate::clean(&m))
}

fn error_message(raw: &[u8]) -> String {
    let m = serde_json::from_slice::<Value>(raw)
        .ok()
        .and_then(|v| stream_error(&v))
        .unwrap_or_else(|| String::from_utf8_lossy(raw).trim().to_owned());
    let m = crate::clean(&m).replace('\n', " ");
    if m.chars().count() > 300 {
        m.chars().take(300).collect::<String>() + "…"
    } else {
        m
    }
}

fn ollama_line(line: &[u8]) -> Result<Step, Error> {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(Step::Skip);
    }
    let v: Value = serde_json::from_slice(line)
        .map_err(|e| Error::Model(format!("unreadable stream line: {e}")))?;
    if let Some(m) = stream_error(&v) {
        return Err(Error::Model(m));
    }
    let text = v
        .pointer("/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    if v.get("done").and_then(Value::as_bool) == Some(true) {
        return Ok(if text.is_empty() {
            Step::Done
        } else {
            Step::Text(text.to_owned())
        });
    }
    Ok(if text.is_empty() {
        Step::Skip
    } else {
        Step::Text(text.to_owned())
    })
}

/// SSE: `data:` lines accumulate until a blank line ends the event (`last`: the stream
/// ended, so flush what is pending).
fn sse_line(line: &[u8], data: &mut Vec<u8>, last: bool) -> Result<Step, Error> {
    if let Some(d) = line.strip_prefix(b"data:") {
        let d = d.strip_prefix(b" ").unwrap_or(d);
        if !data.is_empty() {
            data.push(b'\n');
        }
        data.extend_from_slice(d);
        if !last {
            return Ok(Step::Skip);
        }
    } else if !line.is_empty() && !last {
        // `event:`, `id:`, `retry:`, `: comment`.
        return Ok(Step::Skip);
    }
    if data.is_empty() {
        return Ok(Step::Skip);
    }
    let ev = std::mem::take(data);
    if ev.trim_ascii() == b"[DONE]" {
        return Ok(Step::Done);
    }
    let v: Value = serde_json::from_slice(&ev)
        .map_err(|e| Error::Model(format!("unreadable stream event: {e}")))?;
    if let Some(m) = stream_error(&v) {
        return Err(Error::Model(m));
    }
    let text = v
        .pointer("/choices/0/delta/content")
        .or_else(|| v.pointer("/choices/0/message/content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    Ok(if text.is_empty() {
        Step::Skip
    } else {
        Step::Text(text.to_owned())
    })
}
