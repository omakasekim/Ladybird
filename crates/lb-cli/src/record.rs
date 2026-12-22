//! `lb record` (asciicast v2 writer) and `lb replay` (into a new pane, sanitized by the server).
//!
//! asciicast v2: line 1 is a JSON header `{"version":2,"width","height","timestamp",...}`, then one
//! JSON array per line: `[seconds_since_start, "o"|"i"|"r"|"m", "data"]`. Output is written as it
//! arrives and flushed, so a killed recording is still valid up to its last line.

use crate::Ctx;
use crate::conn::Incoming;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use clap::Args;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Args)]
pub struct RecordArgs {
    /// Pane id or label (default: $LADYBIRD_PANE).
    pub target: Option<String>,
    /// Output file (default: <pane>-<unix time>.cast).
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Also record what is typed into the pane ("i" events). Off by default: input holds passwords.
    #[arg(long)]
    pub input: bool,
    /// Stop when the file reaches this size (e.g. 500K, 100M, 2G).
    #[arg(long, default_value = "100M", value_name = "SIZE")]
    pub max_size: String,
    /// Stop after this many seconds.
    #[arg(long, value_name = "SECS")]
    pub duration: Option<f64>,
    /// Title for the header (default: the pane title).
    #[arg(long)]
    pub title: Option<String>,
    /// Start from a blank screen instead of the pane's current screen and scrollback.
    #[arg(long)]
    pub no_snapshot: bool,
    /// Overwrite the output file if it exists.
    #[arg(short, long)]
    pub force: bool,
}

#[derive(Args)]
pub struct ReplayArgs {
    /// An asciicast v2 file (`lb record`, asciinema).
    pub file: PathBuf,
    /// Playback speed multiplier.
    #[arg(long, default_value_t = 1.0)]
    pub speed: f64,
    /// Longest pause between events, in seconds (default: the header's idle_time_limit, else 2).
    #[arg(long, value_name = "SECS")]
    pub idle_limit: Option<f64>,
    /// Only validate the file and print what it holds; create no pane.
    #[arg(long)]
    pub check: bool,
    /// Where the replay pane goes: right, left, below, above or tab (default tab).
    #[arg(long, short)]
    pub split: Option<String>,
    /// Label for the replay pane.
    #[arg(long, short)]
    pub label: Option<String>,
}

/// "500K", "100M", "2G", "1234" → bytes.
pub fn parse_size(s: &str) -> Result<u64> {
    let s = s.trim();
    let (num, mult) = match s.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => {
            let m: u64 = match c.to_ascii_uppercase() {
                'B' => 1,
                'K' => 1 << 10,
                'M' => 1 << 20,
                'G' => 1 << 30,
                _ => bail!("bad size {s:?}: use K, M or G"),
            };
            (&s[..i], m)
        }
        _ => (s, 1),
    };
    let n: u64 = num.trim().parse().map_err(|_| anyhow!("bad size {s:?}"))?;
    let v = n.saturating_mul(mult);
    if v < 1024 {
        bail!("size cap must be at least 1K");
    }
    Ok(v)
}

/// Take the longest valid UTF-8 prefix of `carry` as a string; invalid bytes become U+FFFD and an
/// incomplete character at the end stays in `carry` for the next chunk.
pub fn take_utf8(carry: &mut Vec<u8>) -> String {
    let mut out = String::with_capacity(carry.len());
    let mut i = 0;
    loop {
        match std::str::from_utf8(&carry[i..]) {
            Ok(s) => {
                out.push_str(s);
                i = carry.len();
                break;
            }
            Err(e) => {
                let good = i + e.valid_up_to();
                out.push_str(std::str::from_utf8(&carry[i..good]).unwrap_or_default());
                match e.error_len() {
                    Some(n) => {
                        out.push('\u{FFFD}');
                        i = good + n;
                    }
                    None => {
                        i = good;
                        break;
                    }
                }
            }
        }
    }
    carry.drain(..i);
    out
}

fn is_timeout(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        if let Some(io) = c.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            );
        }
        if let Some(tungstenite::Error::Io(io)) = c.downcast_ref::<tungstenite::Error>() {
            return matches!(
                io.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            );
        }
        false
    })
}

struct CastWriter<W: Write> {
    w: W,
    written: u64,
    cap: u64,
    events: u64,
    start: Instant,
}

impl<W: Write> CastWriter<W> {
    /// Write one event line; false when the size cap would be passed (nothing written).
    fn event(&mut self, code: &str, data: &str) -> Result<bool> {
        if data.is_empty() {
            return Ok(true);
        }
        let t = self.start.elapsed().as_secs_f64();
        let line = format!(
            "[{}, {}, {}]\n",
            (t * 1e6).round() / 1e6,
            serde_json::to_string(code)?,
            serde_json::to_string(data)?
        );
        if self.written + line.len() as u64 > self.cap {
            return Ok(false);
        }
        self.w.write_all(line.as_bytes())?;
        self.written += line.len() as u64;
        self.events += 1;
        Ok(true)
    }
}

pub fn record(ctx: &Ctx, a: RecordArgs) -> Result<i32> {
    let target = crate::target_or_env(a.target)?;
    let cap = parse_size(&a.max_size)?;
    let mut conn = ctx.connect()?;
    let att = conn.call("pane.attach", json!({ "target": target }))?;
    let pane = att.get("pane").cloned().unwrap_or(Value::Null);
    let pane_id = pane
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(&target)
        .to_string();
    let _ = conn.call("presence.set", json!({ "name": "recorder" }));
    conn.call(
        "events.subscribe",
        json!({ "kinds": ["pane.exited", "pane.input_tap"] }),
    )?;
    if a.input {
        conn.call("pane.tap", json!({ "target": pane_id, "on": true }))?;
    }
    let path = a.output.unwrap_or_else(|| {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        PathBuf::from(format!("{pane_id}-{ts}.cast"))
    });
    // 0600: a cast holds the screen and, with --input, what was typed (passwords).
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true);
    if a.force {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let file = opts
        .open(&path)
        .with_context(|| format!("create {}", path.display()))?;
    let mut header = json!({
        "version": 2,
        "width": pane.get("cols").and_then(Value::as_u64).unwrap_or(80),
        "height": pane.get("rows").and_then(Value::as_u64).unwrap_or(24),
        "timestamp": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        "env": { "TERM": "xterm-256color" },
    });
    let title = a
        .title
        .or_else(|| pane.get("title").and_then(Value::as_str).map(String::from));
    if let Some(t) = title {
        header["title"] = json!(t);
    }
    let mut w = CastWriter {
        w: BufWriter::new(file),
        written: 0,
        cap,
        events: 0,
        start: Instant::now(),
    };
    let head = format!("{header}\n");
    w.w.write_all(head.as_bytes())?;
    w.written = head.len() as u64;

    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone());
        let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone());
    }
    let mut out_carry: Vec<u8> = Vec::new();
    let mut in_carry: Vec<u8> = Vec::new();
    let mut why = "detached";
    if !a.no_snapshot
        && let Some(s) = att.get("snapshot_b64").and_then(Value::as_str)
    {
        out_carry.extend_from_slice(&B64.decode(s).unwrap_or_default());
        let text = take_utf8(&mut out_carry);
        if !w.event("o", &text)? {
            why = "size cap reached";
            stop.store(true, Ordering::Relaxed);
        }
    }
    w.w.flush()?;
    let deadline = a
        .duration
        .map(|d| Instant::now() + Duration::from_secs_f64(d.max(0.0)));
    let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
    let mut last_flush = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            why = "duration reached";
            break;
        }
        let msg = match conn.recv() {
            Ok(Some(m)) => m,
            Ok(None) => {
                why = "server closed the connection";
                break;
            }
            Err(e) if is_timeout(&e) => {
                if last_flush.elapsed() > Duration::from_millis(200) {
                    w.w.flush()?;
                    last_flush = Instant::now();
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        let Incoming::Json(v) = msg else { continue };
        let ev = v.get("event").and_then(Value::as_str).unwrap_or("");
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        if data.get("pane").and_then(Value::as_str) != Some(pane_id.as_str()) {
            continue;
        }
        let (code, bytes) = match ev {
            "pane.output" => ("o", data.get("data_b64")),
            // After the server dropped output for a slow client: a fresh picture.
            "pane.resync" => ("o", data.get("snapshot_b64")),
            "pane.input_tap" if a.input => ("i", data.get("data_b64")),
            "pane.exited" => {
                why = "pane exited";
                break;
            }
            _ => continue,
        };
        let raw = bytes
            .and_then(Value::as_str)
            .and_then(|s| B64.decode(s).ok())
            .unwrap_or_default();
        let carry = if code == "i" {
            &mut in_carry
        } else {
            &mut out_carry
        };
        carry.extend_from_slice(&raw);
        let text = take_utf8(carry);
        if !w.event(code, &text)? {
            why = "size cap reached";
            break;
        }
        if last_flush.elapsed() > Duration::from_millis(100) {
            w.w.flush()?;
            last_flush = Instant::now();
        }
    }
    if stop.load(Ordering::Relaxed) && why == "detached" {
        why = "stopped";
    }
    // Whatever is left of a broken character.
    let rest = String::from_utf8_lossy(&out_carry).into_owned();
    let _ = w.event("o", &rest);
    w.w.flush()?;
    if a.input {
        let _ = conn.call("pane.tap", json!({ "target": pane_id, "on": false }));
    }
    let res = json!({ "file": path.to_string_lossy(), "pane": pane_id, "events": w.events,
                      "bytes": w.written, "reason": why });
    ctx.out(&res, || {
        format!(
            "recorded {} events ({} bytes) from {pane_id} to {}: {why}",
            w.events,
            w.written,
            path.display()
        )
    })?;
    Ok(0)
}

/// A parsed asciicast v2 header.
#[derive(Debug)]
pub struct CastHeader {
    pub width: u64,
    pub height: u64,
    pub idle_time_limit: Option<f64>,
    pub title: Option<String>,
}

/// One event line.
#[derive(Debug, PartialEq)]
pub struct CastEvent {
    pub time: f64,
    pub code: String,
    pub data: String,
}

pub fn parse_header(line: &str) -> Result<CastHeader> {
    let h: Value = serde_json::from_str(line).context("header is not JSON")?;
    if h.get("version").and_then(Value::as_u64) != Some(2) {
        bail!("not an asciicast v2 file (header version must be 2)");
    }
    let dim = |k: &str| -> Result<u64> {
        h.get(k)
            .and_then(Value::as_u64)
            .filter(|n| (1..=10_000).contains(n))
            .ok_or_else(|| anyhow!("header {k} must be a positive integer"))
    };
    Ok(CastHeader {
        width: dim("width")?,
        height: dim("height")?,
        idle_time_limit: h
            .get("idle_time_limit")
            .and_then(Value::as_f64)
            .filter(|t| *t > 0.0),
        title: h.get("title").and_then(Value::as_str).map(String::from),
    })
}

pub fn parse_event(line: &str, prev: f64) -> Result<CastEvent> {
    let v: Value = serde_json::from_str(line).context("event is not JSON")?;
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| anyhow!("event must be [time, code, data]"))?;
    let time = a[0]
        .as_f64()
        .filter(|t| t.is_finite() && *t >= 0.0)
        .ok_or_else(|| anyhow!("event time must be a non-negative number"))?;
    if time + 1e-6 < prev {
        bail!("event times go backwards ({time} after {prev})");
    }
    let code = a[1]
        .as_str()
        .filter(|c| !c.is_empty())
        .ok_or_else(|| anyhow!("event code must be a string"))?;
    let data = a[2]
        .as_str()
        .ok_or_else(|| anyhow!("event data must be a string"))?;
    Ok(CastEvent {
        time,
        code: code.into(),
        data: data.into(),
    })
}

const HOLDER: &str = "stty -echo -icanon 2>/dev/null; exec sleep 2147483647";

pub fn replay(ctx: &Ctx, a: ReplayArgs) -> Result<i32> {
    if !(a.speed.is_finite() && a.speed > 0.0) {
        bail!("--speed must be a positive number");
    }
    let f = std::fs::File::open(&a.file).with_context(|| format!("open {}", a.file.display()))?;
    let mut lines = BufReader::new(f).lines();
    let first = lines
        .next()
        .ok_or_else(|| anyhow!("empty file"))?
        .context("read header")?;
    let header = parse_header(&first)?;
    let idle = a
        .idle_limit
        .or(header.idle_time_limit)
        .unwrap_or(2.0)
        .max(0.0);

    if a.check {
        let (mut n, mut out, mut inp, mut prev) = (0u64, 0u64, 0u64, 0.0f64);
        for (i, l) in lines.enumerate() {
            let l = l?;
            if l.trim().is_empty() {
                continue;
            }
            let e = parse_event(&l, prev).with_context(|| format!("line {}", i + 2))?;
            prev = e.time;
            n += 1;
            match e.code.as_str() {
                "o" => out += e.data.len() as u64,
                "i" => inp += e.data.len() as u64,
                _ => {}
            }
        }
        let res = json!({ "valid": true, "width": header.width, "height": header.height,
            "events": n, "output_bytes": out, "input_bytes": inp, "duration_s": prev,
            "title": header.title });
        ctx.out(&res, || {
            format!(
                "valid asciicast v2: {}x{}, {n} events, {out} output bytes, {inp} input bytes, {prev:.1}s",
                header.width, header.height
            )
        })?;
        return Ok(0);
    }

    let mut conn = ctx.connect()?;
    let mut p =
        json!({ "command": ["sh", "-c", HOLDER], "split": a.split.as_deref().unwrap_or("tab") });
    if let Some(l) = &a.label {
        p["label"] = json!(l);
    }
    let res = conn.call("run", p)?;
    let pane_id = res
        .pointer("/pane/id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("server returned no pane"))?
        .to_string();
    let _ = conn.call(
        "pane.resize",
        json!({ "target": pane_id, "cols": header.width, "rows": header.height }),
    );
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone());
    }
    let start = Instant::now();
    let mut virt = 0.0f64; // playback clock (idle-capped, unscaled)
    let mut prev = 0.0f64;
    let mut batch = String::new();
    let mut batch_due = 0.0f64;
    let mut n = 0u64;
    let send = |conn: &mut crate::conn::Conn, data: &str, flush: bool| -> Result<()> {
        conn.call(
            "pane.feed",
            json!({ "target": pane_id, "data": data, "flush": flush }),
        )?;
        Ok(())
    };
    for (i, l) in lines.enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let l = l?;
        if l.trim().is_empty() {
            continue;
        }
        let e = parse_event(&l, prev).with_context(|| format!("line {}", i + 2))?;
        virt += (e.time - prev).min(idle);
        prev = e.time;
        if e.code != "o" {
            continue;
        }
        let due = virt / a.speed;
        // Coalesce events closer than a frame.
        if !batch.is_empty() && due - batch_due > 0.016 {
            wait_until(start, batch_due, &stop);
            send(&mut conn, &batch, false)?;
            batch.clear();
        }
        if batch.is_empty() {
            batch_due = due;
        }
        batch.push_str(&e.data);
        n += 1;
        if batch.len() > 256 * 1024 {
            wait_until(start, batch_due, &stop);
            send(&mut conn, &batch, false)?;
            batch.clear();
        }
    }
    wait_until(start, batch_due, &stop);
    send(&mut conn, &batch, true)?;
    let res = json!({ "pane": pane_id, "events": n });
    ctx.out(&res, || format!("replayed {n} events into {pane_id}"))?;
    Ok(0)
}

fn wait_until(start: Instant, at_s: f64, stop: &AtomicBool) {
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let now = start.elapsed().as_secs_f64();
        if now >= at_s {
            return;
        }
        std::thread::sleep(Duration::from_secs_f64((at_s - now).min(0.1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("100M").unwrap(), 100 << 20);
        assert_eq!(parse_size("500k").unwrap(), 500 << 10);
        assert_eq!(parse_size("2G").unwrap(), 2 << 30);
        assert_eq!(parse_size("4096").unwrap(), 4096);
        assert!(parse_size("10").is_err());
        assert!(parse_size("1X").is_err());
    }

    #[test]
    fn utf8_carry() {
        let mut c = b"ab\xed\x95".to_vec();
        assert_eq!(take_utf8(&mut c), "ab");
        assert_eq!(c, b"\xed\x95");
        c.push(0x9c);
        assert_eq!(take_utf8(&mut c), "한");
        assert!(c.is_empty());
        let mut c = b"a\xffb".to_vec();
        assert_eq!(take_utf8(&mut c), "a\u{FFFD}b");
    }

    #[test]
    fn cast_parsing() {
        let h =
            parse_header(r#"{"version":2,"width":80,"height":24,"idle_time_limit":1.5}"#).unwrap();
        assert_eq!((h.width, h.height, h.idle_time_limit), (80, 24, Some(1.5)));
        assert!(parse_header(r#"{"version":1,"width":80,"height":24}"#).is_err());
        assert!(parse_header(r#"{"version":2,"width":0,"height":24}"#).is_err());
        let e = parse_event(r#"[0.5, "o", "hi"]"#, 0.0).unwrap();
        assert_eq!(e.data, "hi");
        assert!(parse_event(r#"[0.1, "o", "hi"]"#, 0.5).is_err());
        assert!(parse_event(r#"[0.5, "o"]"#, 0.0).is_err());
        assert!(parse_event(r#"["x", "o", "hi"]"#, 0.0).is_err());
    }

    #[test]
    fn writer_respects_cap() {
        let mut w = CastWriter {
            w: Vec::new(),
            written: 0,
            cap: 40,
            events: 0,
            start: Instant::now(),
        };
        assert!(w.event("o", "hello").unwrap());
        assert!(!w.event("o", &"x".repeat(100)).unwrap());
        assert_eq!(w.events, 1);
        let s = String::from_utf8(w.w).unwrap();
        let e = parse_event(s.trim(), 0.0).unwrap();
        assert_eq!((e.code.as_str(), e.data.as_str()), ("o", "hello"));
    }
}
