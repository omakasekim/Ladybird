//! Trust-on-first-use for per-repo project files (`.ladybird.lua`, `ladybird.toml`).
//!
//! A project file is code (or a layout that runs commands) checked into someone else's repo, so
//! Ladybird only runs it after the user said yes once. The store is
//! `$LADYBIRD_HOME/trusted.json`: `{ "version": 1, "files": { "<canonical path>": { "sha256",
//! "at" } } }`, written atomically with mode 0600. A file whose content changed since it was
//! trusted is reported as `changed` and must be confirmed again.
//!
//! [`read`] returns the bytes it hashed, so the caller runs exactly what was checked (no
//! time-of-check / time-of-use gap).

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Largest project file we read (they are small; this bounds a hostile repo).
const MAX_PROJECT_FILE: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustStatus {
    /// Same hash as the stored one.
    Trusted,
    /// Never trusted.
    New,
    /// Trusted before, but the content changed.
    Changed,
}

impl TrustStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TrustStatus::Trusted => "trusted",
            TrustStatus::New => "new",
            TrustStatus::Changed => "changed",
        }
    }
}

/// A project file as read for a trust decision.
#[derive(Clone, Debug)]
pub struct ReadFile {
    pub path: PathBuf,
    pub sha256: String,
    pub source: String,
    pub status: TrustStatus,
}

fn store_path(home: &Path) -> PathBuf {
    home.join("trusted.json")
}

fn load_store(home: &Path) -> Map<String, Value> {
    std::fs::read(store_path(home))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("files").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

fn save_store(home: &Path, files: Map<String, Value>) -> Result<(), String> {
    let body = serde_json::to_vec_pretty(&json!({ "version": 1, "files": files }))
        .map_err(|e| e.to_string())?;
    std::fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let tmp = home.join(format!("trusted.json.{}.tmp", std::process::id()));
    write_private(&tmp, &body).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, store_path(home)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("trusted.json: {e}")
    })
}

#[cfg(unix)]
fn write_private(p: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(p)?;
    f.write_all(body)
}

#[cfg(not(unix))]
fn write_private(p: &Path, body: &[u8]) -> std::io::Result<()> {
    std::fs::write(p, body)
}

fn canonical(path: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Read `path` and compare its hash with the store.
pub fn read(home: &Path, path: &Path) -> Result<ReadFile, String> {
    let path = canonical(path)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: not a file", path.display()));
    }
    if meta.len() > MAX_PROJECT_FILE {
        return Err(format!("{}: larger than 1 MiB", path.display()));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let sha256 = hex(&sha256(&bytes));
    let source =
        String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", path.display()))?;
    let key = path.to_string_lossy().into_owned();
    let status = match load_store(home)
        .get(&key)
        .and_then(|e| e.get("sha256"))
        .and_then(Value::as_str)
    {
        Some(h) if h == sha256 => TrustStatus::Trusted,
        Some(_) => TrustStatus::Changed,
        None => TrustStatus::New,
    };
    Ok(ReadFile {
        path,
        sha256,
        source,
        status,
    })
}

/// Trust `path` with content hash `sha256` (the hash returned by [`read`], so what is trusted is
/// what the user saw).
pub fn allow(home: &Path, path: &Path, sha256: &str) -> Result<(), String> {
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("trust.allow: bad sha256".into());
    }
    let key = canonical(path)?.to_string_lossy().into_owned();
    let mut files = load_store(home);
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    files.insert(
        key,
        json!({ "sha256": sha256.to_ascii_lowercase(), "at": at }),
    );
    save_store(home, files)
}

/// Forget `path`. Returns whether it was trusted.
pub fn forget(home: &Path, path: &Path) -> Result<bool, String> {
    let key = canonical(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let mut files = load_store(home);
    let had = files.remove(&key).is_some();
    if had {
        save_store(home, files)?;
    }
    Ok(had)
}

/// Trusted paths, sorted.
pub fn list(home: &Path) -> Vec<String> {
    load_store(home).keys().cloned().collect()
}

pub fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

/// SHA-256 (FIPS 180-4). Small and dependency-free; only used on project files.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let mut w = [0u32; 64];
    for block in 0..msg.len() / 64 {
        let chunk = &msg[block * 64..block * 64 + 64];
        for (i, wi) in w.iter_mut().take(16).enumerate() {
            let b = &chunk[i * 4..i * 4 + 4];
            *wi = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}
