//! `lb attach`: TTY passthrough to one pane using binary frames. Detach with ctrl+\.
//! Pane output goes through [`filter::Filter`] unless `--raw` is given (docs/SECURITY.md).

mod filter;

use crate::conn::{Conn, Incoming, Transport};
use anyhow::{Context, Result, bail};
use base64::Engine as _;
#[cfg(unix)]
use lb_proto::frame::FRAME_BINARY;
#[cfg(any(unix, test))]
use lb_proto::frame::{FRAME_JSON, encode_frame};
use lb_proto::frame::{KIND_INPUT, KIND_OUTPUT, decode_data, encode_data};
#[cfg(unix)]
use rustix::termios::{self, OptionalActions, Termios};
use serde_json::{Value, json};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(unix)]
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(windows)]
use crate::windows::RawMode;

/// ctrl+\ (FS).
const DETACH: u8 = 0x1c;

#[cfg(unix)]
pub(crate) struct RawMode {
    orig: Termios,
}

#[cfg(unix)]
impl RawMode {
    pub(crate) fn enter() -> Result<RawMode> {
        let stdin = std::io::stdin();
        let orig =
            termios::tcgetattr(stdin.as_fd()).context("lb attach needs a terminal on stdin")?;
        let mut raw = orig.clone();
        raw.make_raw();
        termios::tcsetattr(stdin.as_fd(), OptionalActions::Flush, &raw)?;
        Ok(RawMode { orig })
    }
}

#[cfg(unix)]
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(std::io::stdin().as_fd(), OptionalActions::Flush, &self.orig);
    }
}

#[cfg(unix)]
pub(crate) fn is_tty() -> bool {
    termios::isatty(std::io::stdin().as_fd())
}

#[cfg(windows)]
fn is_tty() -> bool {
    crate::windows::is_tty()
}

#[cfg(unix)]
pub(crate) fn term_size() -> Option<(u16, u16)> {
    let ws = termios::tcgetwinsize(std::io::stdout().as_fd()).ok()?;
    (ws.ws_col > 0 && ws.ws_row > 0).then_some((ws.ws_col, ws.ws_row))
}

#[cfg(windows)]
fn term_size() -> Option<(u16, u16)> {
    crate::windows::term_size()
}

pub(crate) enum End {
    Detached,
    Exited(Option<i64>),
    Closed,
}

/// Pane output on its way to the user's terminal: filtered, or untouched with `--raw`.
struct Sink<'a, W: Write> {
    out: &'a mut W,
    filter: Option<filter::Filter>,
    buf: Vec<u8>,
}

impl<W: Write> Sink<'_, W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        match &mut self.filter {
            Some(f) => {
                self.buf.clear();
                f.feed(data, &mut self.buf);
                self.out.write_all(&self.buf)?;
            }
            None => self.out.write_all(data)?,
        }
        self.out.flush()
    }

    /// Undo modes and colours the pane may have left on in the user's terminal.
    fn finish(&mut self) {
        let reset = match &self.filter {
            Some(f) => f.reset_bytes(),
            None => filter::Filter::new().reset_bytes(),
        };
        let _ = self.out.write_all(&reset);
        let _ = self.out.write_all(b"\r\n");
        let _ = self.out.flush();
    }
}

pub fn run(
    conn: Conn,
    target: &str,
    home_flag: Option<&std::path::Path>,
    raw_output: bool,
) -> Result<i32> {
    let (pane_id, end) = session(conn, target, home_flag, raw_output)?;
    Ok(report(&pane_id, end))
}

/// The exit code for how an attach ended (and the line printed after it).
pub(crate) fn report(pane_id: &str, end: End) -> i32 {
    match end {
        End::Detached => {
            eprintln!("[detached from {pane_id}]");
            0
        }
        End::Exited(code) => {
            eprintln!(
                "[{pane_id} exited{}]",
                code.map(|c| format!(" with {c}")).unwrap_or_default()
            );
            code.unwrap_or(0) as i32
        }
        End::Closed => {
            eprintln!("[server closed the connection]");
            1
        }
    }
}

/// Attach until detach, exit or a closed connection (`lb ssh` reconnects on the last).
/// Returns the pane id and how it ended.
pub(crate) fn session(
    mut conn: Conn,
    target: &str,
    home_flag: Option<&std::path::Path>,
    raw_output: bool,
) -> Result<(String, End)> {
    if !is_tty() {
        bail!("lb attach needs an interactive terminal");
    }
    #[cfg(windows)]
    if matches!(conn.transport, Transport::Unix { .. }) {
        let home = crate::home::home_dir(home_flag)?;
        let sf = crate::home::read_server_file(&home)
            .with_context(|| format!("server.json missing in {}", home.display()))?;
        conn = Conn::websocket(
            &format!("ws://127.0.0.1:{}", sf.port),
            Some(&sf.token),
            &home,
            None,
        )?;
    }
    #[cfg(not(windows))]
    let _ = home_flag;
    let attached = conn.call("pane.attach", json!({ "target": target }))?;
    let pane_id = attached
        .pointer("/pane/id")
        .and_then(Value::as_str)
        .unwrap_or(target)
        .to_string();
    let pane_num = lb_proto::model::pane_number(&pane_id).unwrap_or(0);
    // Binary output from now on, and hear about the pane exiting.
    conn.call("conn.binary", json!({}))?;
    conn.call("events.subscribe", json!({ "kinds": ["pane.exited"] }))?;
    if let Some((cols, rows)) = term_size() {
        conn.call(
            "pane.resize",
            json!({ "target": pane_id, "cols": cols, "rows": rows }),
        )?;
    }

    let raw = RawMode::enter()?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(b"\x1b[H\x1b[2J")?;
    let mut sink = Sink {
        out: &mut stdout,
        filter: (!raw_output).then(filter::Filter::new),
        buf: Vec::new(),
    };
    if let Some(snap) = attached.get("snapshot_b64").and_then(Value::as_str)
        && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(snap)
    {
        sink.write(&bytes)?;
    }

    let end = match &conn.transport {
        #[cfg(unix)]
        Transport::Unix { .. } => run_unix(&mut conn, &pane_id, pane_num, &mut sink),
        #[cfg(windows)]
        Transport::Unix { .. } => bail!("internal: windows attach must use WebSocket"),
        Transport::Ws(_) => run_polling(&mut conn, &pane_id, pane_num, &mut sink),
    };
    sink.finish();
    drop(raw);
    Ok((pane_id, end?))
}

/// The bytes to forward, and whether the detach key was seen.
fn split_detach(buf: &[u8]) -> (&[u8], bool) {
    match buf.iter().position(|&b| b == DETACH) {
        Some(i) => (&buf[..i], true),
        None => (buf, false),
    }
}

fn is_exit_for(v: &Value, pane_id: &str) -> Option<Option<i64>> {
    if v.get("event").and_then(Value::as_str) == Some("pane.exited")
        && v.pointer("/data/pane").and_then(Value::as_str) == Some(pane_id)
    {
        return Some(v.pointer("/data/exit_code").and_then(Value::as_i64));
    }
    None
}

fn output_bytes(msg: &Incoming, pane_num: u32, pane_id: &str) -> Option<Vec<u8>> {
    match msg {
        Incoming::Binary(p) => match decode_data(p) {
            Some((KIND_OUTPUT, n, data)) if n == pane_num => Some(data.to_vec()),
            _ => None,
        },
        // JSON fallback for servers that still send pane.output events.
        Incoming::Json(v) if v.get("event").and_then(Value::as_str) == Some("pane.output") => {
            if v.pointer("/data/pane").and_then(Value::as_str) != Some(pane_id) {
                return None;
            }
            let b64 = v.pointer("/data/data_b64").and_then(Value::as_str)?;
            base64::engine::general_purpose::STANDARD.decode(b64).ok()
        }
        _ => None,
    }
}

#[cfg(any(unix, test))]
fn resize_frame(id: u64, pane_id: &str, cols: u16, rows: u16) -> Option<Vec<u8>> {
    let req = json!({"id": id, "method": "pane.resize",
                     "params": {"target": pane_id, "cols": cols, "rows": rows}});
    let bytes = serde_json::to_vec(&req).ok()?;
    let mut frame = Vec::with_capacity(bytes.len() + 5);
    encode_frame(FRAME_JSON, &bytes, &mut frame);
    Some(frame)
}

#[cfg(unix)]
fn run_unix(
    conn: &mut Conn,
    pane_id: &str,
    pane_num: u32,
    out: &mut Sink<'_, impl Write>,
) -> Result<End> {
    let Transport::Unix { stream, .. } = &conn.transport else {
        bail!("internal: unix attach on another transport");
    };
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    let shutdown = stream.try_clone()?;
    let detached = Arc::new(AtomicBool::new(false));
    let ids = Arc::new(AtomicU64::new(1_000_000));

    {
        let writer = writer.clone();
        let detached = detached.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut buf = vec![0u8; 16 * 1024];
            let mut payload = Vec::with_capacity(buf.len() + 5);
            let mut frame = Vec::with_capacity(buf.len() + 10);
            loop {
                let n = match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let (data, stop) = split_detach(&buf[..n]);
                if !data.is_empty() {
                    payload.clear();
                    frame.clear();
                    encode_data(KIND_INPUT, pane_num, data, &mut payload);
                    encode_frame(FRAME_BINARY, &payload, &mut frame);
                    let Ok(mut w) = writer.lock() else { break };
                    if w.write_all(&frame).is_err() {
                        break;
                    }
                }
                if stop {
                    detached.store(true, Ordering::SeqCst);
                    break;
                }
            }
            let _ = shutdown.shutdown(std::net::Shutdown::Both);
        });
    }

    if let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGWINCH]) {
        let writer = writer.clone();
        let pane_id = pane_id.to_string();
        std::thread::spawn(move || {
            for _ in signals.forever() {
                let Some((cols, rows)) = term_size() else {
                    continue;
                };
                let id = ids.fetch_add(1, Ordering::Relaxed);
                let Some(frame) = resize_frame(id, &pane_id, cols, rows) else {
                    continue;
                };
                let Ok(mut w) = writer.lock() else { break };
                if w.write_all(&frame).is_err() {
                    break;
                }
            }
        });
    }

    loop {
        let msg = match conn.recv() {
            Ok(Some(m)) => m,
            Ok(None) | Err(_) => {
                return Ok(if detached.load(Ordering::SeqCst) {
                    End::Detached
                } else {
                    End::Closed
                });
            }
        };
        if let Some(data) = output_bytes(&msg, pane_num, pane_id) {
            out.write(&data)?;
        } else if let Incoming::Json(v) = &msg
            && let Some(code) = is_exit_for(v, pane_id)
        {
            return Ok(End::Exited(code));
        }
    }
}

/// WebSocket: this thread owns the socket and polls; stdin and SIGWINCH arrive over a channel.
fn run_polling(
    conn: &mut Conn,
    pane_id: &str,
    pane_num: u32,
    out: &mut Sink<'_, impl Write>,
) -> Result<End> {
    enum Cmd {
        Input(Vec<u8>),
        Detach,
        Resize(u16, u16),
    }
    let (tx, rx) = std::sync::mpsc::channel::<Cmd>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                let n = match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let (data, stop) = split_detach(&buf[..n]);
                if !data.is_empty() && tx.send(Cmd::Input(data.to_vec())).is_err() {
                    break;
                }
                if stop {
                    let _ = tx.send(Cmd::Detach);
                    break;
                }
            }
        });
    }
    #[cfg(unix)]
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGWINCH]) {
        std::thread::spawn(move || {
            for _ in signals.forever() {
                if let Some((c, r)) = term_size()
                    && tx.send(Cmd::Resize(c, r)).is_err()
                {
                    break;
                }
            }
        });
    }
    #[cfg(windows)]
    {
        let mut last = term_size();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let cur = term_size();
                if cur != last {
                    last = cur;
                    if let Some((c, r)) = cur
                        && tx.send(Cmd::Resize(c, r)).is_err()
                    {
                        break;
                    }
                }
            }
        });
    }
    conn.set_read_timeout(Some(Duration::from_millis(8)))?;
    let mut payload = Vec::new();
    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Input(data) => {
                    payload.clear();
                    encode_data(KIND_INPUT, pane_num, &data, &mut payload);
                    conn.send_binary(&payload)?;
                }
                Cmd::Resize(cols, rows) => {
                    let id = conn.next_id();
                    conn.send_json(&json!({"id": id, "method": "pane.resize",
                        "params": {"target": pane_id, "cols": cols, "rows": rows}}))?;
                }
                Cmd::Detach => {
                    let id = conn.next_id();
                    let _ = conn.send_json(
                        &json!({"id": id, "method": "pane.detach", "params": {"target": pane_id}}),
                    );
                    return Ok(End::Detached);
                }
            }
        }
        match conn.recv() {
            Ok(Some(msg)) => {
                if let Some(data) = output_bytes(&msg, pane_num, pane_id) {
                    out.write(&data)?;
                } else if let Incoming::Json(v) = &msg
                    && let Some(code) = is_exit_for(v, pane_id)
                {
                    return Ok(End::Exited(code));
                }
            }
            Ok(None) => return Ok(End::Closed),
            Err(e) => {
                let timeout = e.downcast_ref::<tungstenite::Error>().is_some_and(|te| {
                    matches!(te, tungstenite::Error::Io(io)
                        if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
                });
                if !timeout {
                    return Err(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detach_key_splits_input() {
        assert_eq!(split_detach(b"abc"), (&b"abc"[..], false));
        assert_eq!(split_detach(b"ab\x1ccd"), (&b"ab"[..], true));
        assert_eq!(split_detach(b"\x1c"), (&b""[..], true));
    }

    #[test]
    fn exit_event_matching() {
        let v = json!({"event":"pane.exited","data":{"pane":"p3","exit_code":2}});
        assert_eq!(is_exit_for(&v, "p3"), Some(Some(2)));
        assert_eq!(is_exit_for(&v, "p4"), None);
    }

    #[test]
    fn binary_output_filtered_by_pane() {
        let mut p = Vec::new();
        encode_data(KIND_OUTPUT, 3, b"hi", &mut p);
        assert_eq!(
            output_bytes(&Incoming::Binary(p.clone()), 3, "p3"),
            Some(b"hi".to_vec())
        );
        assert_eq!(output_bytes(&Incoming::Binary(p), 4, "p4"), None);
        let ev = json!({"event":"pane.output","data":{"pane":"p3","data_b64":"aGk="}});
        assert_eq!(
            output_bytes(&Incoming::Json(ev), 3, "p3"),
            Some(b"hi".to_vec())
        );
    }

    #[test]
    fn resize_frame_is_valid() {
        let f = resize_frame(9, "p1", 80, 24).unwrap();
        let (k, p, _) = lb_proto::frame::decode_frame(&f).unwrap().unwrap();
        assert_eq!(k, FRAME_JSON);
        let v: Value = serde_json::from_slice(p).unwrap();
        assert_eq!(v["params"]["cols"], 80);
    }
}
