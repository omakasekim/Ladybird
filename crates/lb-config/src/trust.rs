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

pub use lb_common::hash::{hex, sha256};
