//! Chunked uploads (`fs.upload` with `upload_id` / `more`), run on the net thread.
//!
//! The file is read and base64-encoded on tokio's blocking pool one chunk at a time (never the whole
//! file in memory), and up to `WINDOW` chunks are in flight: the server handles one connection's
//! requests in order, so pipelining keeps a high-latency link busy without reordering.

use std::collections::VecDeque;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::{NetEvent, Reply, Shared};

/// Raw bytes per request: ~5.3 MiB of base64, far below the 16 MiB frame cap.
pub(crate) const CHUNK: usize = 4 * 1024 * 1024;
/// Chunks in flight after the first.
const WINDOW: usize = 3;
/// The server's cap (lb_server::upload::MAX_UPLOAD).
pub(crate) const MAX_UPLOAD: u64 = 512 * 1024 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

struct Job {
    shared: Arc<Shared>,
    server: String,
    id: u64,
    name: String,
    total: u64,
    sent: u64,
    last_progress: Instant,
}

impl Job {
    fn event(&self, result: Option<Result<String, String>>) {
        self.shared.push(NetEvent::Upload {
            server: self.server.clone(),
            id: self.id,
            name: self.name.clone(),
            sent: self.sent,
            total: self.total,
            result,
        });
    }

    fn progress(&mut self, n: u64) {
        self.sent += n;
        if self.last_progress.elapsed() >= PROGRESS_EVERY {
            self.last_progress = Instant::now();
            self.event(None);
        }
    }

    fn call(&self, params: Value) -> Result<Reply, String> {
        self.shared
            .call_internal(&self.server, "fs.upload", params)
            .ok_or_else(|| "offline".to_string())
    }
}

async fn wait(r: Reply) -> Result<Value, String> {
    match r.await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.message),
        Err(_) => Err("connection lost".into()),
    }
}

/// Read the next chunk (blocking pool) and base64 it. Returns the file back for the next read.
async fn next_chunk(file: std::fs::File) -> Result<(std::fs::File, String, usize), String> {
    tokio::task::spawn_blocking(move || {
        let mut file = file;
        let mut buf = Vec::with_capacity(CHUNK);
        (&mut file)
            .take(CHUNK as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        let n = buf.len();
        Ok((
            file,
            base64::engine::general_purpose::STANDARD.encode(&buf),
            n,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) async fn run(shared: Arc<Shared>, server: String, id: u64, path: PathBuf, name: String) {
    let mut job = Job {
        shared,
        server,
        id,
        name,
        total: 0,
        sent: 0,
        last_progress: Instant::now(),
    };
    let r = upload(&mut job, path).await;
    job.event(Some(r));
}

async fn upload(job: &mut Job, path: PathBuf) -> Result<String, String> {
    let (file, total) = tokio::task::spawn_blocking(move || {
        let f = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        Ok::<_, String>((f, len))
    })
    .await
    .map_err(|e| e.to_string())??;
    job.total = total;
    if total > MAX_UPLOAD {
        return Err(format!(
            "{} MiB is over the server's 512 MiB upload limit",
            total >> 20
        ));
    }
    job.event(None);
    // First chunk: creates the file and, when more follows, returns the upload id.
    let (mut file, b64, n) = next_chunk(file).await?;
    let more = (n as u64) < total;
    let mut p = json!({ "name": job.name, "data_b64": b64 });
    if more {
        p["more"] = json!(true);
    }
    let first = wait(job.call(p)?).await?;
    job.progress(n as u64);
    let path = first
        .get("path")
        .and_then(Value::as_str)
        .ok_or("server sent no path")?
        .to_string();
    if !more {
        return Ok(path);
    }
    let upload_id = first
        .get("upload_id")
        .cloned()
        .ok_or("server does not support chunked uploads")?;
    let mut inflight: VecDeque<(Reply, usize)> = VecDeque::new();
    let mut offset = n as u64;
    let mut last = Value::Null;
    while offset < total || !inflight.is_empty() {
        if offset < total && inflight.len() < WINDOW {
            let (f, b64, n) = next_chunk(file).await?;
            file = f;
            if n == 0 {
                return Err("file shrank while uploading".into());
            }
            offset += n as u64;
            let p = json!({ "upload_id": upload_id, "data_b64": b64, "more": offset < total });
            inflight.push_back((job.call(p)?, n));
            continue;
        }
        if let Some((r, n)) = inflight.pop_front() {
            last = wait(r).await?;
            job.progress(n as u64);
        }
    }
    Ok(last
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or(path))
}
