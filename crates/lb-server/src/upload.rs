//! `fs.upload`: sanitized names, unique files under uploads/, chunked writes, 512 MiB cap.

use std::collections::HashMap;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub const MAX_UPLOAD: u64 = 512 * 1024 * 1024;

const MAX_NAME_BYTES: usize = 120;
const FALLBACK_NAME: &str = "upload";
const MAX_UNIQUE_ATTEMPTS: u32 = 100_000;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, PartialEq)]
pub enum UploadError {
    TooLarge,
    NotFound,
    Io(String),
}

struct Open {
    file: File,
    path: PathBuf,
    written: u64,
    last_used: Instant,
}

/// Safe file name: take the last path component (split on both '/' and '\\'),
/// drop NULs and control chars, keep `[A-Za-z0-9._ -]` and any non-ASCII
/// alphanumeric (Hangul etc.), replace others with '_', strip leading dots and
/// spaces, trim trailing dots/spaces, collapse "..", cap at 120 bytes on a char
/// boundary keeping the extension when possible, empty -> "upload". Never
/// returns "", ".", "..", or anything containing '/' or '\\'.
pub fn sanitize_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");

    let mut cleaned = String::with_capacity(base.len());
    let mut prev_dot = false;
    for c in base.chars() {
        if c.is_control() {
            continue;
        }
        let ch = if c.is_alphanumeric() || matches!(c, '.' | '_' | ' ' | '-') {
            c
        } else {
            '_'
        };
        if ch == '.' {
            if prev_dot {
                continue;
            }
            prev_dot = true;
        } else {
            prev_dot = false;
        }
        cleaned.push(ch);
    }

    let trimmed = cleaned.trim_matches(['.', ' ']);
    let capped = if trimmed.len() <= MAX_NAME_BYTES {
        trimmed.to_owned()
    } else {
        cap_name_bytes(trimmed, MAX_NAME_BYTES)
    };

    let final_name = capped.trim_matches(['.', ' ']);
    if final_name.is_empty() || final_name == "." || final_name == ".." {
        FALLBACK_NAME.to_owned()
    } else if final_name.len() == capped.len() {
        capped
    } else {
        final_name.to_owned()
    }
}

fn cap_name_bytes(name: &str, max_bytes: usize) -> String {
    let (stem, ext) = split_stem_ext(name);
    if !ext.is_empty() && ext.len() < max_bytes {
        let stem_budget = max_bytes - ext.len();
        let stem_cut = truncate_char_boundary(stem, stem_budget).trim_end_matches(['.', ' ']);
        let mut out = String::with_capacity(stem_cut.len() + ext.len());
        out.push_str(stem_cut);
        out.push_str(ext);
        out
    } else {
        truncate_char_boundary(name, max_bytes).to_owned()
    }
}

fn truncate_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

fn generate_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    // SplitMix64 mixing so sequential calls within the same nanosecond produce
    // well-distributed 16-hex-char IDs.
    let mut z = nanos ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    format!("{z:016x}")
}

fn ensure_dir(dir: &Path) -> Result<(), UploadError> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(dir)
        .map_err(|e| UploadError::Io(e.to_string()))
}

fn create_unique_file(dir: &Path, safe_name: &str) -> Result<(PathBuf, File), UploadError> {
    let (stem, ext) = split_stem_ext(safe_name);
    let mut candidate = String::with_capacity(safe_name.len() + 12);

    for attempt in 0..=MAX_UNIQUE_ATTEMPTS {
        candidate.clear();
        if attempt == 0 {
            candidate.push_str(safe_name);
        } else {
            use std::fmt::Write as _;
            let _ = write!(candidate, "{stem}-{attempt}{ext}");
        }

        let path = dir.join(&candidate);
        if path.parent() != Some(dir) {
            return Err(UploadError::Io("upload path escapes target dir".to_owned()));
        }

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);

        match opts.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(UploadError::Io(e.to_string())),
        }
    }

    Err(UploadError::Io(
        "could not allocate unique upload file name".to_owned(),
    ))
}

pub struct Uploads {
    dir: PathBuf,
    limit: u64,
    open: Mutex<HashMap<String, Open>>,
    /// An upload was left open: the reaper starts its timer (no idle wakeups otherwise).
    pub kick: tokio::sync::Notify,
}

impl Uploads {
    pub fn new(dir: PathBuf) -> Uploads {
        Uploads {
            dir,
            limit: MAX_UPLOAD,
            open: Mutex::new(HashMap::new()),
            kick: tokio::sync::Notify::new(),
        }
    }

    #[cfg(test)]
    fn with_limit(dir: PathBuf, limit: u64) -> Uploads {
        Uploads {
            dir,
            limit,
            open: Mutex::new(HashMap::new()),
            kick: tokio::sync::Notify::new(),
        }
    }

    /// Start an upload. Creates `dir` (0700) if missing and a unique file
    /// (0600, create_new; "name.ext" -> "name-1.ext", "name-2.ext"...). Writes
    /// `data`. If `more`, returns an upload id (random-looking hex from
    /// time+counter, 16 chars) for append; else the file is complete.
    pub fn start(
        &self,
        name: &str,
        data: &[u8],
        more: bool,
    ) -> Result<(PathBuf, Option<String>), UploadError> {
        let len = data.len() as u64;
        if len > self.limit {
            return Err(UploadError::TooLarge);
        }

        ensure_dir(&self.dir)?;
        let safe = sanitize_name(name);
        let (path, mut file) = create_unique_file(&self.dir, &safe)?;

        if let Err(e) = file.write_all(data) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(UploadError::Io(e.to_string()));
        }

        if !more {
            return Ok((path, None));
        }

        self.kick.notify_one();
        let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let mut id = generate_id();
        while map.contains_key(&id) {
            id = generate_id();
        }
        map.insert(
            id.clone(),
            Open {
                file,
                path: path.clone(),
                written: len,
                last_used: Instant::now(),
            },
        );
        Ok((path, Some(id)))
    }

    /// Append a chunk to an open upload. `more == false` closes it.
    /// If total size exceeds `MAX_UPLOAD`, deletes the partial file, forgets
    /// the id, and returns `Err(TooLarge)`. Unknown id returns `NotFound`.
    pub fn append(&self, id: &str, data: &[u8], more: bool) -> Result<PathBuf, UploadError> {
        let mut entry = {
            let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            map.remove(id).ok_or(UploadError::NotFound)?
        };

        let Some(new_written) = entry.written.checked_add(data.len() as u64) else {
            let path = entry.path;
            drop(entry.file);
            let _ = fs::remove_file(&path);
            return Err(UploadError::TooLarge);
        };
        if new_written > self.limit {
            let path = entry.path;
            drop(entry.file);
            let _ = fs::remove_file(&path);
            return Err(UploadError::TooLarge);
        }

        if let Err(e) = entry.file.write_all(data) {
            let path = entry.path;
            drop(entry.file);
            let _ = fs::remove_file(&path);
            return Err(UploadError::Io(e.to_string()));
        }

        let path = entry.path.clone();
        if more {
            entry.written = new_written;
            entry.last_used = Instant::now();
            let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            map.insert(id.to_owned(), entry);
        }
        Ok(path)
    }

    /// The uploads that wait for more, for another server: id, file, bytes written.
    #[cfg(unix)]
    pub(crate) fn hand_over(&self) -> serde_json::Value {
        let map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let open = map.iter().map(|(id, o)| (id, &o.path, o.written));
        crate::handover::soft::give(&open.collect::<Vec<_>>())
    }

    /// Go on with the uploads of another server. One whose file is not as that one left it is not
    /// continued: the client then gets an error with its next part.
    #[cfg(unix)]
    pub(crate) fn take_over(&self, given: &serde_json::Value) {
        let given: Vec<(String, PathBuf, u64)> =
            crate::handover::soft::take("uploads", given).unwrap_or_default();
        let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        for (id, path, written) in given {
            let file = OpenOptions::new().append(true).open(&path);
            let file = file.and_then(|f| Ok((f.metadata()?.len() == written).then_some(f)));
            match file {
                Ok(Some(file)) => {
                    let last_used = Instant::now();
                    map.insert(
                        id,
                        Open {
                            file,
                            path,
                            written,
                            last_used,
                        },
                    );
                }
                Ok(None) => crate::log(&format!("upload {}: changed", path.display())),
                Err(e) => crate::log(&format!("upload {}: {e}", path.display())),
            }
        }
        if !map.is_empty() {
            self.kick.notify_one();
        }
    }

    /// Uploads still open (waiting for more chunks).
    pub fn open_count(&self) -> usize {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Remove partial uploads idle longer than `max_idle` (delete their files).
    /// Called by the server occasionally.
    pub fn reap(&self, max_idle: Duration) {
        let now = Instant::now();
        let expired: Vec<Open> = {
            let mut map = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            let ids: Vec<String> = map
                .iter()
                .filter(|(_, entry)| now.saturating_duration_since(entry.last_used) > max_idle)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter().filter_map(|id| map.remove(&id)).collect()
        };

        for entry in expired {
            let path = entry.path;
            drop(entry.file);
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path =
                std::env::temp_dir().join(format!("ladybird-upload-{label}-{pid}-{nanos}-{seq}"));
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitize_cases() {
        assert_eq!(sanitize_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_name("..\\..\\win.ini"), "win.ini");
        assert_eq!(sanitize_name(".."), "upload");
        assert_eq!(sanitize_name("."), "upload");
        assert_eq!(sanitize_name(""), "upload");
        assert_eq!(sanitize_name("/"), "upload");
        assert_eq!(sanitize_name(".bashrc"), "bashrc");
        assert_eq!(sanitize_name("a\0b.txt"), "ab.txt");
        assert_eq!(sanitize_name("hello world.png"), "hello world.png");
        assert_eq!(sanitize_name("스크린샷 1.png"), "스크린샷 1.png");
        assert_eq!(sanitize_name("a/../b"), "b");

        // Long ASCII name keeps extension and caps at 120 bytes.
        let long_ascii = format!("{}.txt", "x".repeat(500));
        let sanitized = sanitize_name(&long_ascii);
        assert!(sanitized.len() <= 120);
        assert!(sanitized.ends_with(".txt"));
        assert_eq!(sanitized.len(), 120);

        // Long multi-byte Hangul name caps on a valid char boundary and keeps extension.
        let long_hangul = format!("{}.png", "한".repeat(100));
        let sanitized_hangul = sanitize_name(&long_hangul);
        assert!(sanitized_hangul.len() <= 120);
        assert!(sanitized_hangul.ends_with(".png"));

        // Special characters, control chars, repeated dots, leading/trailing spaces/dots.
        assert_eq!(sanitize_name("a\x01\x1f\x7fb:c*?.txt"), "ab_c__.txt");
        assert_eq!(sanitize_name("  ..foo...bar..  "), "foo.bar");
        assert_eq!(sanitize_name("..."), "upload");
        assert_eq!(sanitize_name("   "), "upload");
    }

    #[test]
    fn unique_naming() {
        let tmp = TempDir::new("unique");
        let uploads = Uploads::new(tmp.0.clone());

        let (p0, id0) = uploads.start("report.pdf", b"0", false).unwrap();
        let (p1, id1) = uploads.start("report.pdf", b"1", false).unwrap();
        let (p2, id2) = uploads.start("report.pdf", b"2", false).unwrap();

        assert!(id0.is_none() && id1.is_none() && id2.is_none());
        assert_eq!(p0.file_name().unwrap(), "report.pdf");
        assert_eq!(p1.file_name().unwrap(), "report-1.pdf");
        assert_eq!(p2.file_name().unwrap(), "report-2.pdf");
        assert_eq!(fs::read(&p0).unwrap(), b"0");
        assert_eq!(fs::read(&p1).unwrap(), b"1");
        assert_eq!(fs::read(&p2).unwrap(), b"2");

        // Also works without extension.
        let (n0, _) = uploads.start("README", b"a", false).unwrap();
        let (n1, _) = uploads.start("README", b"b", false).unwrap();
        assert_eq!(n0.file_name().unwrap(), "README");
        assert_eq!(n1.file_name().unwrap(), "README-1");
    }

    #[test]
    fn new_creates_nothing() {
        let tmp = TempDir::new("lazy");
        let _uploads = Uploads::new(tmp.0.clone());
        assert!(!tmp.0.exists());
    }

    #[cfg(unix)]
    #[test]
    fn file_and_dir_modes() {
        let tmp = TempDir::new("modes");
        let uploads = Uploads::new(tmp.0.clone());
        let (path, _) = uploads.start("secret.txt", b"top secret", false).unwrap();

        let dir_mode = fs::metadata(&tmp.0).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    #[test]
    fn chunked_upload_roundtrip() {
        let tmp = TempDir::new("chunked");
        let uploads = Uploads::new(tmp.0.clone());

        let (p_start, id) = uploads.start("data.bin", b"hello ", true).unwrap();
        let id = id.expect("expected upload id when more=true");
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));

        let p_mid = uploads.append(&id, b"chunked ", true).unwrap();
        let p_end = uploads.append(&id, b"world!", false).unwrap();
        assert_eq!(p_start, p_mid);
        assert_eq!(p_mid, p_end);
        assert_eq!(fs::read(&p_end).unwrap(), b"hello chunked world!");

        // Upload id is closed after more=false.
        assert_eq!(
            uploads.append(&id, b"extra", false),
            Err(UploadError::NotFound)
        );
    }

    #[test]
    fn too_large_on_start_and_append() {
        let tmp = TempDir::new("limit");
        let uploads = Uploads::with_limit(tmp.0.clone(), 10);

        // Start exceeding limit.
        assert_eq!(
            uploads.start("big.bin", &[0u8; 11], false),
            Err(UploadError::TooLarge)
        );
        assert!(!tmp.0.exists());

        // Exact limit succeeds.
        let (exact_path, _) = uploads.start("exact.bin", &[1u8; 10], false).unwrap();
        assert_eq!(fs::read(&exact_path).unwrap().len(), 10);

        // Append exceeding limit deletes partial file and forgets id.
        let (partial_path, id) = uploads.start("part.bin", &[2u8; 6], true).unwrap();
        let id = id.unwrap();
        assert!(partial_path.exists());
        assert_eq!(
            uploads.append(&id, &[3u8; 5], false),
            Err(UploadError::TooLarge)
        );
        assert!(!partial_path.exists());
        assert_eq!(uploads.append(&id, b"x", false), Err(UploadError::NotFound));
    }

    #[test]
    fn not_found_unknown_id() {
        let tmp = TempDir::new("notfound");
        let uploads = Uploads::new(tmp.0.clone());
        assert_eq!(
            uploads.append("0123456789abcdef", b"data", false),
            Err(UploadError::NotFound)
        );
    }

    #[test]
    fn reap_removes_idle_partials() {
        let tmp = TempDir::new("reap");
        let uploads = Uploads::new(tmp.0.clone());

        let (stale_path, stale_id) = uploads.start("stale.bin", b"old", true).unwrap();
        let stale_id = stale_id.unwrap();
        thread::sleep(Duration::from_millis(40));

        let (fresh_path, fresh_id) = uploads.start("fresh.bin", b"new", true).unwrap();
        let fresh_id = fresh_id.unwrap();

        uploads.reap(Duration::from_millis(20));

        assert!(!stale_path.exists());
        assert_eq!(
            uploads.append(&stale_id, b"more", false),
            Err(UploadError::NotFound)
        );
        assert!(fresh_path.exists());
        let done = uploads.append(&fresh_id, b"!", false).unwrap();
        assert_eq!(fs::read(&done).unwrap(), b"new!");
    }

    #[test]
    fn path_traversal_never_escapes_dir() {
        let tmp = TempDir::new("traversal");
        let uploads = Uploads::new(tmp.0.clone());
        let attempts = [
            "../../etc/passwd",
            "..\\..\\win.ini",
            "..",
            ".",
            "",
            "/",
            "\\",
            "a/../b",
            "../../../tmp/evil.txt",
            "foo/bar/../../baz",
            "dir\\..\\..\\escape.sh",
            ".hidden",
            "a\0/../evil",
        ];

        for name in attempts {
            let (path, _) = uploads.start(name, b"payload", false).unwrap();
            assert_eq!(path.parent(), Some(tmp.0.as_path()), "escaped for {name:?}");
            let fname = path.file_name().unwrap().to_str().unwrap();
            assert!(!fname.is_empty());
            assert_ne!(fname, ".");
            assert_ne!(fname, "..");
            assert!(!fname.contains('/'));
            assert!(!fname.contains('\\'));
        }
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_existing_symlink() {
        let tmp = TempDir::new("symlink");
        let target_dir = TempDir::new("symlink-target");
        fs::create_dir_all(&tmp.0).unwrap();
        fs::create_dir_all(&target_dir.0).unwrap();

        let victim = target_dir.0.join("victim.txt");
        fs::write(&victim, b"original").unwrap();

        let link = tmp.0.join("note.txt");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        let uploads = Uploads::new(tmp.0.clone());
        let (path, _) = uploads.start("note.txt", b"uploaded", false).unwrap();

        assert_eq!(path.parent(), Some(tmp.0.as_path()));
        assert_eq!(path.file_name().unwrap(), "note-1.txt");
        assert_eq!(fs::read(&victim).unwrap(), b"original");
        assert_eq!(fs::read(&path).unwrap(), b"uploaded");
    }
}
