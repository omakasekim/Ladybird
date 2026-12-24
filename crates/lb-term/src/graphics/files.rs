//! Server-side rewrite of kitty graphics file transmissions (`t=f` / `t=t` / `t=s`) into
//! direct transmissions (`t=d`), so no terminal and no remote GUI ever reads files.
//!
//! Spec: <https://sw.kovidgoyal.net/kitty/graphics-protocol/> ("The transmission medium").
//!
//! # Path rules ([`check_path`])
//!
//! 1. The path must be absolute and valid UTF-8 (no NUL bytes). It is canonicalized (symlinks
//!    are followed), and every rule below applies to the canonical path.
//! 2. The canonical path must be a regular file (not a directory, device, FIFO, or socket) with
//!    size `<= rules.max_file_bytes`.
//! 3. Anything under `/proc`, `/sys`, `/dev` (except `/dev/shm` for `t=s` on Linux), `/etc`,
//!    `/private/etc`, `/var/run`, `/run` (or `/private/var/run`) is refused.
//! 4. Any path containing a component starting with `.` (hidden directories or files such as
//!    `~/.ssh`, `~/.aws`, `~/.ladybird`) is refused unless the canonical path is inside a temp
//!    dir.
//! 5. For `t=f` outside temp dirs, the file must start with a PNG, JPEG, or GIF signature (so
//!    arbitrary files can never be displayed as raw pixels). Raw pixel formats (`f=24` / `f=32`)
//!    from files are only allowed inside temp dirs.
//! 6. For `t=t`, the canonical path must be inside a temp dir and must contain
//!    `tty-graphics-protocol`; the file is deleted after reading.
//! 7. Temp dirs are `/tmp`, `/var/tmp`, `/private/tmp`, `/private/var/folders/*/*/T` (macOS
//!    per-user temp), `$TMPDIR`, `/dev/shm`, plus `rules.temp_dirs` (all canonicalized).
//! 8. `t=s` (shared memory, the program's own memory, so raw `f=24` / `f=32` are allowed):
//!    - Linux: `/dev/shm/<name>` (an optional leading `/` is stripped; names with `/` inside
//!      are rejected) is checked with rules 1-3 and read, then unlinked.
//!    - macOS and other non-Linux unix: POSIX shared memory ([`read_posix_shm`]). The name must
//!      be non-empty, have at most one leading `/` and no other `/`, no NUL, not be `.` / `..`,
//!      and be at most 31 bytes (macOS `PSHMNAMLEN`). The object is opened read-only and
//!      `fstat`ed: it must belong to the server's user (`st_uid == getuid()`) and its size must
//!      be `> 0` and `<= rules.max_file_bytes`. `O=` must be below the real size and `O=`+`S=`
//!      must not exceed it (checked arithmetic; the size in the escape code is never trusted
//!      over `fstat`). The needed range is mapped read-only, copied, unmapped, and the object is
//!      `shm_unlink`ed after a successful read (kitty semantics). For `f=24` / `f=32` with `s=`
//!      and `v=`, `s*v*bpp` must not exceed the bytes read. A refused object is not unlinked.
//!    - Elsewhere (Windows) `t=s` is refused.
//!
//! # Off-thread reads
//!
//! [`FileRewriter::scan`] does only the cheap byte scan and returns either the (usually
//! borrowed) output or a list of [`Segment`]s: verbatim bytes and [`FileJob`]s. A job does the
//! file I/O when [`FileJob::run_into`] is called, so the server can run it on another thread
//! and keep the output order. [`FileRewriter::rewrite`] runs the jobs inline.

use std::borrow::Cow;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use base64::Engine as _;
use memchr::{memchr2, memmem};
use serde::{Deserialize, Serialize};

/// Maximum control section size (bytes between `\x1b_G` and `;`) before passing through.
const MAX_CTRL_BYTES: usize = 1024;
/// Maximum payload size (bytes between `;` and `\x1b\`) for a candidate before passing through.
const MAX_PAYLOAD_BYTES: usize = 8192;
/// Maximum base64 bytes per emitted direct-transmission chunk.
const MAX_B64_CHUNK: usize = 4096;
/// Prefix introducing a kitty graphics APC command.
const APC_KITTY: &[u8] = b"\x1b_G";

/// Rules for reading files named by a program (see docs/graphics.md).
#[derive(Clone, Debug)]
pub struct FileRules {
    /// Off: every file transmission is left as is (the terminal then refuses it).
    pub enabled: bool,
    pub max_file_bytes: u64,
    /// Directories that count as temp dirs for t=t (besides the built-in list).
    pub temp_dirs: Vec<PathBuf>,
}

impl Default for FileRules {
    fn default() -> Self {
        FileRules {
            enabled: true,
            max_file_bytes: 64 << 20,
            temp_dirs: Vec::new(),
        }
    }
}

/// Returns `true` when `bytes` starts with a PNG, JPEG, or GIF magic signature.
fn has_image_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xFF\xD8\xFF")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
}

/// True if `canon` is under macOS's per-user temp directory `/private/var/folders/*/*/T`.
fn is_macos_user_temp(canon: &Path) -> bool {
    let mut it = canon.components();
    matches!(it.next(), Some(Component::RootDir))
        && matches!(it.next(), Some(Component::Normal(s)) if s == "private")
        && matches!(it.next(), Some(Component::Normal(s)) if s == "var")
        && matches!(it.next(), Some(Component::Normal(s)) if s == "folders")
        && matches!(it.next(), Some(Component::Normal(_)))
        && matches!(it.next(), Some(Component::Normal(_)))
        && matches!(it.next(), Some(Component::Normal(s)) if s == "T")
}

/// True if `canon` (already canonicalized) is inside any built-in or configured temp dir.
fn is_in_temp_dir(canon: &Path, rules: &FileRules) -> bool {
    if is_macos_user_temp(canon) {
        return true;
    }
    const BUILTIN: &[&str] = &["/tmp", "/var/tmp", "/private/tmp", "/dev/shm"];
    for dir in BUILTIN {
        if let Ok(c) = std::fs::canonicalize(dir)
            && canon.starts_with(&c)
        {
            return true;
        }
    }
    if let Some(tmpdir) = std::env::var_os("TMPDIR")
        && !tmpdir.is_empty()
        && let Ok(c) = std::fs::canonicalize(tmpdir)
        && canon.starts_with(&c)
    {
        return true;
    }
    for dir in &rules.temp_dirs {
        if let Ok(c) = std::fs::canonicalize(dir)
            && canon.starts_with(&c)
        {
            return true;
        }
    }
    false
}

/// True if `canon` is under a forbidden system directory.
fn is_forbidden_dir(canon: &Path, medium: u8) -> bool {
    const ALWAYS_FORBIDDEN: &[&str] = &[
        "/proc",
        "/sys",
        "/etc",
        "/private/etc",
        "/var/run",
        "/run",
        "/private/var/run",
    ];
    for dir in ALWAYS_FORBIDDEN {
        if canon.starts_with(dir) {
            return true;
        }
        if let Ok(c) = std::fs::canonicalize(dir)
            && canon.starts_with(&c)
        {
            return true;
        }
    }
    if canon.starts_with("/dev") {
        if medium == b's' && cfg!(target_os = "linux") {
            let shm_ok = std::fs::canonicalize("/dev/shm")
                .map(|shm| canon.starts_with(&shm) && canon.parent() == Some(shm.as_path()))
                .unwrap_or(false);
            return !shm_ok;
        }
        return true;
    }
    false
}

/// Open a regular file safely without following symlinks or blocking on FIFOs.
fn open_regular(path: &Path) -> Result<std::fs::File, &'static str> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path).map_err(|_| "cannot open file")?;
    let meta = file.metadata().map_err(|_| "cannot stat file")?;
    if !meta.is_file() {
        return Err("not a regular file");
    }
    Ok(file)
}

/// Validate a file path against the server's kitty graphics file-transmission rules.
///
/// Rules enforced (all evaluated on the canonicalized path):
/// 1. `path` must be absolute and valid UTF-8 (no NUL bytes); symlinks are resolved via
///    `canonicalize`.
/// 2. Must be a regular file (not a directory, device, FIFO, or socket) with size
///    `<= rules.max_file_bytes`.
/// 3. Refuses anything under `/proc`, `/sys`, `/dev` (except `/dev/shm` for `t=s` on Linux),
///    `/etc`, `/private/etc`, `/var/run`, `/run` (and `/private/var/run`).
/// 4. Refuses any path that has a component starting with `.` (hidden directories or files such
///    as `~/.ssh`, `~/.aws`, `~/.ladybird`) unless the file is inside a temp dir.
/// 5. For `t=f` outside temp dirs, the file must start with a PNG, JPEG, or GIF signature.
/// 6. For `t=t`, the file must be inside a temp dir and its path must contain
///    `tty-graphics-protocol`.
/// 7. Temp dirs are `/tmp`, `/var/tmp`, `/private/tmp`, `/private/var/folders/*/*/T`, `$TMPDIR`,
///    `/dev/shm`, and `rules.temp_dirs` (all canonicalized).
/// 8. `t=s` paths are only allowed on Linux and only directly under `/dev/shm` (other unix
///    systems read POSIX shared memory by name instead, see the module docs).
pub fn check_path(path: &Path, medium: u8, rules: &FileRules) -> Result<PathBuf, &'static str> {
    if !rules.enabled {
        return Err("file transmissions are disabled");
    }
    if medium == b's' && !cfg!(target_os = "linux") {
        return Err("shared memory transmission is only supported on Linux");
    }
    if !matches!(medium, b'f' | b't' | b's') {
        return Err("unsupported transmission medium");
    }
    // 1. Absolute, valid UTF-8, no NUL bytes; canonicalize.
    if !path.is_absolute() {
        return Err("path must be absolute");
    }
    let raw_s = path.to_str().ok_or("path must be valid UTF-8")?;
    if raw_s.bytes().any(|b| b == 0) {
        return Err("path contains NUL byte");
    }
    let canon = std::fs::canonicalize(path).map_err(|_| "cannot canonicalize path")?;
    let canon_s = canon.to_str().ok_or("canonical path must be valid UTF-8")?;

    // 2. Regular file, size <= max_file_bytes.
    let meta = std::fs::metadata(&canon).map_err(|_| "cannot stat file")?;
    if !meta.is_file() {
        return Err("not a regular file");
    }
    if meta.len() > rules.max_file_bytes {
        return Err("file exceeds max_file_bytes");
    }

    // 3. Forbidden system directories.
    if is_forbidden_dir(&canon, medium) {
        return Err("path is in a forbidden directory");
    }

    let in_temp = is_in_temp_dir(&canon, rules);

    // 4. Hidden components refused outside temp dirs.
    if !in_temp {
        for comp in canon.components() {
            if let Component::Normal(name) = comp
                && name.as_encoded_bytes().first() == Some(&b'.')
            {
                return Err("hidden path component refused outside temp dir");
            }
        }
    }

    match medium {
        // 5. t=f outside temp dirs must start with a PNG, JPEG, or GIF signature.
        b'f' => {
            if !in_temp {
                let mut f = open_regular(&canon)?;
                let mut sig = [0u8; 8];
                let n = f.read(&mut sig).map_err(|_| "cannot read file header")?;
                if !has_image_signature(&sig[..n]) {
                    return Err("file outside temp dir is not a PNG, JPEG, or GIF");
                }
            }
        }
        // 6. t=t must be inside a temp dir and contain `tty-graphics-protocol`.
        b't' => {
            if !in_temp {
                return Err("temporary file must be inside a temp dir");
            }
            if !canon_s.contains("tty-graphics-protocol") {
                return Err("temporary file path must contain tty-graphics-protocol");
            }
        }
        // 8. t=s (Linux only) must be directly inside /dev/shm.
        b's' => {
            let shm = std::fs::canonicalize("/dev/shm").map_err(|_| "cannot access /dev/shm")?;
            if canon.parent() != Some(shm.as_path()) {
                return Err("shared memory object must be directly in /dev/shm");
            }
        }
        _ => return Err("unsupported transmission medium"),
    }

    Ok(canon)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
enum State {
    #[default]
    Normal,
    /// A lone trailing ESC was already emitted; watch for `_G` starting the next chunk.
    AfterEsc,
    /// A trailing ESC was emitted and `_` was held back; watch for `G`.
    AfterEscUnderscore,
    /// Collecting control bytes after `\x1b_G` until `;` or `\x1b\`.
    Control { esc_emitted: bool, buf: Vec<u8> },
    /// Collecting payload bytes of a `t=f`/`t=t`/`t=s` candidate until `\x1b\`.
    Payload {
        esc_emitted: bool,
        ctrl: Vec<u8>,
        payload: Vec<u8>,
    },
}

/// A command that a [`FileRewriter`] has not read to its end, with the bytes that it holds back until
/// then: another one goes on from there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Unfinished(State);

/// Streaming rewriter for PTY output. Keeps state across calls.
#[derive(Default)]
pub struct FileRewriter {
    pub rules: FileRules,
    state: State,
}

impl FileRewriter {
    pub fn new(rules: FileRules) -> Self {
        FileRewriter {
            rules,
            state: State::Normal,
        }
    }

    /// Where it is between two calls.
    pub fn unfinished(&self) -> Unfinished {
        Unfinished(self.state.clone())
    }

    /// Go on where another one was.
    pub fn go_on(&mut self, from: Unfinished) {
        self.state = from.0;
    }

    /// Rewritten output for `input` (borrowed when nothing changed). File reads run inline;
    /// see [`FileRewriter::scan`] to run them elsewhere.
    pub fn rewrite<'a>(&mut self, input: &'a [u8]) -> Cow<'a, [u8]> {
        match self.scan(input) {
            Scan::Done(out) => out,
            Scan::Deferred(segs) => {
                let mut out = Vec::with_capacity(input.len());
                for seg in &segs {
                    match seg {
                        Segment::Bytes(b) => out.extend_from_slice(b),
                        Segment::Job(job) => job.run_into(&mut out),
                    }
                }
                Cow::Owned(out)
            }
        }
    }

    /// The cheap part of [`FileRewriter::rewrite`]: scans `input` (keeping the stream state)
    /// without touching any file. Allocation-free and borrowed when `input` holds no complete
    /// or partial `ESC _ G` file transmission.
    pub fn scan<'a>(&mut self, input: &'a [u8]) -> Scan<'a> {
        let mut segs = Vec::new();
        let tail = self.scan_into(input, &mut segs);
        if segs.is_empty() {
            return Scan::Done(tail);
        }
        if !tail.is_empty() {
            segs.push(Segment::Bytes(tail.into_owned()));
        }
        Scan::Deferred(segs)
    }

    /// Scan `input`; completed file transmissions become jobs in `segs` (after the bytes that
    /// precede them). Returns the output after the last job (all of it when there is none).
    fn scan_into<'a>(&mut self, input: &'a [u8], segs: &mut Vec<Segment>) -> Cow<'a, [u8]> {
        if input.is_empty() {
            return Cow::Borrowed(input);
        }

        let mut out: Option<Vec<u8>> = None;
        let mut emitted = 0usize;
        let mut pos = 0usize;

        // Helper to push verbatim bytes skipped since `emitted` into `out`.
        let flush_verbatim = |out: &mut Option<Vec<u8>>, emitted: &mut usize, upto: usize| {
            let v = out.get_or_insert_with(|| Vec::with_capacity(input.len()));
            if *emitted < upto {
                v.extend_from_slice(&input[*emitted..upto]);
                *emitted = upto;
            }
        };

        while pos < input.len() {
            match std::mem::take(&mut self.state) {
                State::AfterEsc => {
                    if input[pos] == b'_' {
                        // Do not emit `_` yet; hold it in case the next byte is `G`.
                        out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                        emitted = pos + 1;
                        pos += 1;
                        self.state = State::AfterEscUnderscore;
                    } else {
                        self.state = State::Normal;
                    }
                }
                State::AfterEscUnderscore => {
                    if input[pos] == b'G' {
                        out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                        emitted = pos + 1;
                        pos += 1;
                        self.state = State::Control {
                            esc_emitted: true,
                            buf: Vec::new(),
                        };
                    } else {
                        // Not a kitty APC; release the held `_` and continue normally.
                        let v = out.get_or_insert_with(|| Vec::with_capacity(input.len() + 1));
                        v.push(b'_');
                        emitted = pos;
                        self.state = State::Normal;
                    }
                }
                State::Control {
                    esc_emitted,
                    mut buf,
                } => {
                    // Check for ST completion when the previous chunk ended with ESC.
                    if buf.last() == Some(&b'\x1b') {
                        if input[pos] == b'\\' {
                            // Empty-payload kitty APC: pass through unchanged.
                            let v = out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                            push_prefix(v, esc_emitted);
                            v.extend_from_slice(&buf);
                            v.push(b'\\');
                            pos += 1;
                            emitted = pos;
                            self.state = State::Normal;
                            continue;
                        }
                        // False alarm: abort control capture and re-process from `pos`.
                        let v = out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                        push_prefix(v, esc_emitted);
                        v.extend_from_slice(&buf);
                        emitted = pos;
                        self.state = State::Normal;
                        continue;
                    }

                    let rem = &input[pos..];
                    match memchr2(b';', b'\x1b', rem) {
                        Some(rel) => {
                            let sep = rem[rel];
                            if buf.len() + rel > MAX_CTRL_BYTES {
                                let v =
                                    out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                                push_prefix(v, esc_emitted);
                                v.extend_from_slice(&buf);
                                v.extend_from_slice(&rem[..rel]);
                                pos += rel;
                                emitted = pos;
                                self.state = State::Normal;
                                continue;
                            }
                            if sep == b';' {
                                buf.extend_from_slice(&rem[..rel]);
                                pos += rel + 1;
                                if self.rules.enabled && is_file_candidate(&buf) {
                                    out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                                    emitted = pos;
                                    self.state = State::Payload {
                                        esc_emitted,
                                        ctrl: buf,
                                        payload: Vec::new(),
                                    };
                                } else {
                                    let v = out
                                        .get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                                    push_prefix(v, esc_emitted);
                                    v.extend_from_slice(&buf);
                                    v.push(b';');
                                    emitted = pos;
                                    self.state = State::Normal;
                                }
                            } else {
                                // Saw ESC inside control data.
                                if rel + 1 < rem.len() {
                                    if rem[rel + 1] == b'\\' {
                                        // Complete APC without payload: pass through unchanged.
                                        let v = out.get_or_insert_with(|| {
                                            Vec::with_capacity(input.len() + 4)
                                        });
                                        push_prefix(v, esc_emitted);
                                        v.extend_from_slice(&buf);
                                        v.extend_from_slice(&rem[..rel + 2]);
                                        pos += rel + 2;
                                        emitted = pos;
                                        self.state = State::Normal;
                                    } else {
                                        // Unexpected ESC: emit held bytes and re-process from ESC.
                                        let v = out.get_or_insert_with(|| {
                                            Vec::with_capacity(input.len() + 4)
                                        });
                                        push_prefix(v, esc_emitted);
                                        v.extend_from_slice(&buf);
                                        v.extend_from_slice(&rem[..rel]);
                                        pos += rel;
                                        emitted = pos;
                                        self.state = State::Normal;
                                    }
                                } else {
                                    // Trailing ESC at end of chunk: hold to inspect next byte.
                                    buf.extend_from_slice(&rem[..rel + 1]);
                                    out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                                    pos = input.len();
                                    emitted = pos;
                                    self.state = State::Control { esc_emitted, buf };
                                }
                            }
                        }
                        None => {
                            if buf.len() + rem.len() > MAX_CTRL_BYTES {
                                let v =
                                    out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                                push_prefix(v, esc_emitted);
                                v.extend_from_slice(&buf);
                                v.extend_from_slice(rem);
                                pos = input.len();
                                emitted = pos;
                                self.state = State::Normal;
                            } else {
                                buf.extend_from_slice(rem);
                                out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                                pos = input.len();
                                emitted = pos;
                                self.state = State::Control { esc_emitted, buf };
                            }
                        }
                    }
                }
                State::Payload {
                    esc_emitted,
                    ctrl,
                    mut payload,
                } => {
                    // Check for ST completion when the previous chunk ended with ESC.
                    if payload.last() == Some(&b'\x1b') {
                        if input[pos] == b'\\' {
                            payload.pop();
                            let job = FileJob::new(esc_emitted, ctrl, payload, &self.rules);
                            defer(&mut out, segs, job);
                            pos += 1;
                            emitted = pos;
                            self.state = State::Normal;
                            continue;
                        }
                        // Unexpected ESC inside payload: abort and re-process from `pos`.
                        let v = out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                        emit_original(v, esc_emitted, &ctrl, &payload);
                        emitted = pos;
                        self.state = State::Normal;
                        continue;
                    }

                    let rem = &input[pos..];
                    match memchr::memchr(b'\x1b', rem) {
                        Some(rel) => {
                            if payload.len() + rel > MAX_PAYLOAD_BYTES {
                                let v =
                                    out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                                emit_original(v, esc_emitted, &ctrl, &payload);
                                v.extend_from_slice(&rem[..rel]);
                                pos += rel;
                                emitted = pos;
                                self.state = State::Normal;
                                continue;
                            }
                            if rel + 1 < rem.len() {
                                if rem[rel + 1] == b'\\' {
                                    payload.extend_from_slice(&rem[..rel]);
                                    let job = FileJob::new(esc_emitted, ctrl, payload, &self.rules);
                                    defer(&mut out, segs, job);
                                    pos += rel + 2;
                                    emitted = pos;
                                    self.state = State::Normal;
                                } else {
                                    // Unexpected ESC: give up and re-process from ESC.
                                    let v = out
                                        .get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                                    emit_original(v, esc_emitted, &ctrl, &payload);
                                    v.extend_from_slice(&rem[..rel]);
                                    pos += rel;
                                    emitted = pos;
                                    self.state = State::Normal;
                                }
                            } else {
                                // Trailing ESC at end of chunk: hold to check for `\`.
                                payload.extend_from_slice(&rem[..rel + 1]);
                                out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                                pos = input.len();
                                emitted = pos;
                                self.state = State::Payload {
                                    esc_emitted,
                                    ctrl,
                                    payload,
                                };
                            }
                        }
                        None => {
                            if payload.len() + rem.len() > MAX_PAYLOAD_BYTES {
                                let v =
                                    out.get_or_insert_with(|| Vec::with_capacity(input.len() + 4));
                                emit_original(v, esc_emitted, &ctrl, &payload);
                                v.extend_from_slice(rem);
                                pos = input.len();
                                emitted = pos;
                                self.state = State::Normal;
                            } else {
                                payload.extend_from_slice(rem);
                                out.get_or_insert_with(|| Vec::with_capacity(input.len()));
                                pos = input.len();
                                emitted = pos;
                                self.state = State::Payload {
                                    esc_emitted,
                                    ctrl,
                                    payload,
                                };
                            }
                        }
                    }
                }
                State::Normal => {
                    let rem = &input[pos..];
                    let Some(rel) = memmem::find(rem, APC_KITTY) else {
                        // No `\x1b_G` in the remainder. Handle split prefix at chunk end.
                        if rem.ends_with(b"\x1b") {
                            self.state = State::AfterEsc;
                            pos = input.len();
                        } else if rem.ends_with(b"\x1b_") {
                            // Emit through `\x1b`, hold `_` in case the next chunk starts with `G`.
                            self.state = State::AfterEscUnderscore;
                            let keep = input.len() - 1;
                            if let Some(ref mut v) = out {
                                v.extend_from_slice(&input[emitted..keep]);
                                return Cow::Owned(std::mem::take(v));
                            }
                            return Cow::Borrowed(&input[..keep]);
                        } else {
                            self.state = State::Normal;
                            pos = input.len();
                        }
                        continue;
                    };

                    let start = pos + rel;
                    let ctrl_start = start + APC_KITTY.len();
                    let after_g = &input[ctrl_start..];

                    match memchr2(b';', b'\x1b', after_g) {
                        Some(crel) if crel <= MAX_CTRL_BYTES => {
                            let sep = after_g[crel];
                            if sep == b';' {
                                let ctrl = &after_g[..crel];
                                if !self.rules.enabled || !is_file_candidate(ctrl) {
                                    pos = ctrl_start + crel + 1;
                                    self.state = State::Normal;
                                    continue;
                                }
                                let pstart = ctrl_start + crel + 1;
                                let after_semi = &input[pstart..];
                                match memchr::memchr(b'\x1b', after_semi) {
                                    Some(prel) if prel <= MAX_PAYLOAD_BYTES => {
                                        if prel + 1 < after_semi.len() {
                                            if after_semi[prel + 1] == b'\\' {
                                                let payload = &after_semi[..prel];
                                                flush_verbatim(&mut out, &mut emitted, start);
                                                let job = FileJob::new(
                                                    false,
                                                    ctrl.to_vec(),
                                                    payload.to_vec(),
                                                    &self.rules,
                                                );
                                                defer(&mut out, segs, job);
                                                pos = pstart + prel + 2;
                                                emitted = pos;
                                                self.state = State::Normal;
                                            } else {
                                                // Unexpected ESC in payload: pass through.
                                                pos = pstart + prel;
                                                self.state = State::Normal;
                                            }
                                        } else {
                                            // Trailing ESC at end of chunk: hold candidate.
                                            flush_verbatim(&mut out, &mut emitted, start);
                                            self.state = State::Payload {
                                                esc_emitted: false,
                                                ctrl: ctrl.to_vec(),
                                                payload: after_semi[..prel + 1].to_vec(),
                                            };
                                            pos = input.len();
                                            emitted = pos;
                                        }
                                    }
                                    Some(prel) => {
                                        // Payload exceeds MAX_PAYLOAD_BYTES: pass through.
                                        pos = pstart + prel;
                                        self.state = State::Normal;
                                    }
                                    None => {
                                        if after_semi.len() > MAX_PAYLOAD_BYTES {
                                            pos = pstart + MAX_PAYLOAD_BYTES;
                                            self.state = State::Normal;
                                        } else {
                                            flush_verbatim(&mut out, &mut emitted, start);
                                            self.state = State::Payload {
                                                esc_emitted: false,
                                                ctrl: ctrl.to_vec(),
                                                payload: after_semi.to_vec(),
                                            };
                                            pos = input.len();
                                            emitted = pos;
                                        }
                                    }
                                }
                            } else {
                                // Saw ESC before `;` in control section.
                                if crel + 1 < after_g.len() {
                                    if after_g[crel + 1] == b'\\' {
                                        pos = ctrl_start + crel + 2;
                                    } else {
                                        pos = ctrl_start + crel;
                                    }
                                    self.state = State::Normal;
                                } else {
                                    // Trailing ESC at end of chunk while inside control data.
                                    flush_verbatim(&mut out, &mut emitted, start);
                                    self.state = State::Control {
                                        esc_emitted: false,
                                        buf: after_g[..crel + 1].to_vec(),
                                    };
                                    pos = input.len();
                                    emitted = pos;
                                }
                            }
                        }
                        Some(crel) => {
                            // Control section exceeded MAX_CTRL_BYTES: pass through.
                            pos = ctrl_start + crel;
                            self.state = State::Normal;
                        }
                        None => {
                            if after_g.len() > MAX_CTRL_BYTES {
                                pos = ctrl_start + MAX_CTRL_BYTES;
                                self.state = State::Normal;
                            } else {
                                flush_verbatim(&mut out, &mut emitted, start);
                                self.state = State::Control {
                                    esc_emitted: false,
                                    buf: after_g.to_vec(),
                                };
                                pos = input.len();
                                emitted = pos;
                            }
                        }
                    }
                }
            }
        }

        match out {
            None => Cow::Borrowed(input),
            Some(mut v) => {
                if emitted < input.len() {
                    v.extend_from_slice(&input[emitted..]);
                }
                Cow::Owned(v)
            }
        }
    }
}

#[inline]
fn push_prefix(out: &mut Vec<u8>, esc_emitted: bool) {
    if esc_emitted {
        out.extend_from_slice(b"_G");
    } else {
        out.extend_from_slice(APC_KITTY);
    }
}

fn emit_original(out: &mut Vec<u8>, esc_emitted: bool, ctrl: &[u8], payload: &[u8]) {
    push_prefix(out, esc_emitted);
    out.extend_from_slice(ctrl);
    out.push(b';');
    out.extend_from_slice(payload);
}

/// Move the bytes collected so far into `segs` and queue `job` after them.
fn defer(out: &mut Option<Vec<u8>>, segs: &mut Vec<Segment>, job: FileJob) {
    match out {
        Some(v) if !v.is_empty() => segs.push(Segment::Bytes(std::mem::take(v))),
        Some(_) => {}
        None => *out = Some(Vec::new()),
    }
    segs.push(Segment::Job(job));
}

/// Result of [`FileRewriter::scan`].
pub enum Scan<'a> {
    /// No file transmission completed in this chunk: the output (borrowed when unchanged).
    Done(Cow<'a, [u8]>),
    /// Output in order: verbatim bytes and file reads still to run.
    Deferred(Vec<Segment>),
}

/// One piece of [`Scan::Deferred`] output.
pub enum Segment {
    Bytes(Vec<u8>),
    Job(FileJob),
}

/// A complete `t=f` / `t=t` / `t=s` transmission whose file has not been read yet.
pub struct FileJob {
    /// The leading ESC was already emitted with an earlier chunk.
    esc_emitted: bool,
    ctrl: Vec<u8>,
    payload: Vec<u8>,
    rules: FileRules,
}

impl FileJob {
    fn new(esc_emitted: bool, ctrl: Vec<u8>, payload: Vec<u8>, rules: &FileRules) -> Self {
        FileJob {
            esc_emitted,
            ctrl,
            payload,
            rules: rules.clone(),
        }
    }

    /// Read the file and append the direct transmission to `out`, or the original command
    /// unchanged when any rule refuses it (the terminal then refuses it too).
    pub fn run_into(&self, out: &mut Vec<u8>) {
        if let Some(rewritten) = rewrite_candidate(&self.ctrl, &self.payload, &self.rules) {
            if self.esc_emitted {
                out.extend_from_slice(&rewritten[1..]);
            } else {
                out.extend_from_slice(&rewritten);
            }
        } else {
            emit_original(out, self.esc_emitted, &self.ctrl, &self.payload);
            out.extend_from_slice(b"\x1b\\");
        }
    }
}

struct CtrlInfo {
    medium: u8,
    format: u32,
    size: Option<u64>,
    offset: Option<u64>,
    /// `s=` / `v=` (image width / height in pixels), when valid numbers.
    width: Option<u64>,
    height: Option<u64>,
    quiet: Option<Vec<u8>>,
    bad_num: bool,
}

fn parse_ctrl(ctrl: &[u8]) -> CtrlInfo {
    let mut info = CtrlInfo {
        medium: b'd',
        format: 32,
        size: None,
        offset: None,
        width: None,
        height: None,
        quiet: None,
        bad_num: false,
    };
    for kv in ctrl.split(|&b| b == b',') {
        if kv.len() < 3 || kv[1] != b'=' {
            continue;
        }
        let key = kv[0];
        let val = &kv[2..];
        match key {
            b't' if val.len() == 1 => info.medium = val[0],
            b't' => info.medium = 0,
            b'f' => match std::str::from_utf8(val).ok().and_then(|s| s.parse().ok()) {
                Some(n) => info.format = n,
                None => info.bad_num = true,
            },
            b'S' => match std::str::from_utf8(val).ok().and_then(|s| s.parse().ok()) {
                Some(n) => info.size = Some(n),
                None => info.bad_num = true,
            },
            b'O' => match std::str::from_utf8(val).ok().and_then(|s| s.parse().ok()) {
                Some(n) => info.offset = Some(n),
                None => info.bad_num = true,
            },
            b's' => info.width = std::str::from_utf8(val).ok().and_then(|s| s.parse().ok()),
            b'v' => info.height = std::str::from_utf8(val).ok().and_then(|s| s.parse().ok()),
            b'q' => info.quiet = Some(val.to_vec()),
            _ => {}
        }
    }
    info
}

#[inline]
fn is_file_candidate(ctrl: &[u8]) -> bool {
    matches!(parse_ctrl(ctrl).medium, b'f' | b't' | b's')
}

/// Resolve the decoded payload into a validated path, read the requested slice, and remove the
/// file for `t=t` / `t=s`. Returns `None` on any rule violation or I/O error.
fn rewrite_candidate(ctrl: &[u8], payload: &[u8], rules: &FileRules) -> Option<Vec<u8>> {
    if !rules.enabled {
        return None;
    }
    let info = parse_ctrl(ctrl);
    if info.bad_num || !matches!(info.medium, b'f' | b't' | b's') {
        return None;
    }
    let decoded = super::kitty::b64(payload)?;
    let raw_str = std::str::from_utf8(&decoded).ok()?;
    if raw_str.is_empty() || raw_str.bytes().any(|b| b == 0) {
        return None;
    }

    let path = match info.medium {
        b'f' | b't' => PathBuf::from(raw_str),
        b's' => {
            #[cfg(target_os = "linux")]
            {
                let name = raw_str.strip_prefix('/').unwrap_or(raw_str);
                if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                    return None;
                }
                PathBuf::from("/dev/shm").join(name)
            }
            #[cfg(all(unix, not(target_os = "linux")))]
            {
                let data =
                    read_posix_shm(raw_str, info.offset, info.size, rules.max_file_bytes).ok()?;
                if !raw_dims_fit(&info, data.len()) {
                    return None;
                }
                unlink_posix_shm(raw_str);
                return Some(encode_direct(ctrl, &info, &data));
            }
            #[cfg(not(unix))]
            {
                return None;
            }
        }
        _ => return None,
    };

    let canon = check_path(&path, info.medium, rules).ok()?;

    // Rule 5 (format check): raw formats (f=24/32) from t=f are only allowed inside temp dirs.
    if info.medium == b'f'
        && (info.format == 24 || info.format == 32)
        && !is_in_temp_dir(&canon, rules)
    {
        return None;
    }

    let data = read_slice(&canon, info.offset, info.size, rules.max_file_bytes)?;
    if info.medium == b's' && !raw_dims_fit(&info, data.len()) {
        return None;
    }

    // For t=f outside temp dirs, also ensure the transmitted slice itself starts with an image
    // signature (protects against O= slicing past the image header into arbitrary trailing data).
    if info.medium == b'f' && !is_in_temp_dir(&canon, rules) && !has_image_signature(&data) {
        return None;
    }

    // Delete after reading for t=t (already verified inside temp dir with magic name) and t=s.
    if matches!(info.medium, b't' | b's') {
        let _ = std::fs::remove_file(&canon);
    }

    Some(encode_direct(ctrl, &info, &data))
}

/// For raw formats with `s=` and `v=`, `s * v * bytes-per-pixel` must fit in `len` bytes.
fn raw_dims_fit(info: &CtrlInfo, len: usize) -> bool {
    let bpp = match info.format {
        24 => 3u64,
        32 => 4,
        _ => return true,
    };
    match (info.width, info.height) {
        (Some(w), Some(h)) => w
            .checked_mul(h)
            .and_then(|p| p.checked_mul(bpp))
            .is_some_and(|need| need <= len as u64),
        _ => true,
    }
}

/// macOS `PSHMNAMLEN`: the longest POSIX shared memory name, leading `/` included.
#[cfg(all(unix, not(target_os = "linux")))]
const SHM_NAME_MAX: usize = 31;

/// Rule 8: a POSIX shm name is non-empty, has at most one leading `/` and no other `/`, no NUL,
/// is not `.` / `..`, and is at most [`SHM_NAME_MAX`] bytes.
#[cfg(all(unix, not(target_os = "linux")))]
fn valid_shm_name(name: &str) -> bool {
    let bare = name.strip_prefix('/').unwrap_or(name);
    name.len() <= SHM_NAME_MAX
        && !bare.is_empty()
        && !bare.contains('/')
        && !bare.contains('\0')
        && bare != "."
        && bare != ".."
}

/// Read `[offset, offset + size)` of the POSIX shared memory object `name` (rule 8). Sizes come
/// from `fstat`, never from the escape code. The caller unlinks it once the data is accepted.
#[cfg(all(unix, not(target_os = "linux")))]
fn read_posix_shm(
    name: &str,
    offset: Option<u64>,
    size: Option<u64>,
    max_bytes: u64,
) -> Result<Vec<u8>, &'static str> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

    if !valid_shm_name(name) {
        return Err("invalid shared memory name");
    }
    let cname = CString::new(name).map_err(|_| "invalid shared memory name")?;
    // SAFETY: `cname` is a valid NUL-terminated string that outlives the call. Without O_CREAT the mode
    // is not looked at (FreeBSD's declaration wants one, macOS takes it or leaves it).
    let raw = unsafe { libc::shm_open(cname.as_ptr(), libc::O_RDONLY, 0) };
    if raw < 0 {
        return Err("cannot open shared memory object");
    }
    // SAFETY: shm_open just returned this fd and nothing else owns it; OwnedFd closes it.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is open and `st` points to writable storage for one `stat`.
    if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
        return Err("cannot stat shared memory object");
    }
    // SAFETY: fstat returned 0, so it filled `st`.
    let st = unsafe { st.assume_init() };
    // SAFETY: getuid has no preconditions and cannot fail.
    if st.st_uid != unsafe { libc::getuid() } {
        return Err("shared memory object belongs to another user");
    }
    let total = u64::try_from(st.st_size).map_err(|_| "bad shared memory size")?;
    if total == 0 {
        return Err("shared memory object is empty");
    }
    if total > max_bytes {
        return Err("shared memory object exceeds max_file_bytes");
    }
    let off = offset.unwrap_or(0);
    if off >= total {
        return Err("offset beyond shared memory object");
    }
    let len = match size {
        Some(s) if s > 0 => {
            let end = off.checked_add(s).ok_or("size overflow")?;
            if end > total {
                return Err("size beyond shared memory object");
            }
            s
        }
        _ => total - off,
    };
    let end = usize::try_from(off + len).map_err(|_| "size overflow")?;
    let start = usize::try_from(off).map_err(|_| "size overflow")?;
    // Map from 0 (mmap offsets must be page-aligned; shm objects do not support read()).
    // SAFETY: a fresh read-only shared mapping of `end` bytes (> 0, <= the object's fstat size)
    // of an fd we own; the kernel picks the address.
    let map = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            end,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if map == libc::MAP_FAILED {
        return Err("cannot map shared memory object");
    }
    // SAFETY: `map` is a live readable mapping of `end` bytes until the munmap below. macOS
    // shm objects cannot be shrunk once sized (a second ftruncate fails), so no page of it can
    // go away under us; the bytes may change concurrently, which only changes the image.
    let data = unsafe { std::slice::from_raw_parts(map.cast::<u8>(), end) }[start..].to_vec();
    // SAFETY: unmaps exactly the mapping created above; `data` is an owned copy.
    unsafe { libc::munmap(map, end) };
    Ok(data)
}

/// Kitty semantics: the terminal unlinks a shared memory object after reading it.
#[cfg(all(unix, not(target_os = "linux")))]
fn unlink_posix_shm(name: &str) {
    if let Ok(cname) = std::ffi::CString::new(name) {
        // SAFETY: `cname` is a valid NUL-terminated string that outlives the call.
        unsafe { libc::shm_unlink(cname.as_ptr()) };
    }
}

fn read_slice(
    canon: &Path,
    offset: Option<u64>,
    size: Option<u64>,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    let mut file = open_regular(canon).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let off = offset.unwrap_or(0);
    if off > meta.len() {
        return None;
    }
    if off > 0 {
        file.seek(SeekFrom::Start(off)).ok()?;
    }
    let avail = meta.len() - off;
    let want = match size {
        Some(s) if s > 0 => s.min(avail),
        _ => avail,
    };
    if want > max_bytes {
        return None;
    }
    let mut buf = Vec::new();
    file.take(want.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    buf.truncate(want as usize);
    Some(buf)
}

/// Build the rewritten direct command (`\x1b_G...;\x1b\\`), chunked at 4096 base64 bytes.
fn encode_direct(ctrl: &[u8], info: &CtrlInfo, data: &[u8]) -> Vec<u8> {
    let mut first_keys = Vec::with_capacity(ctrl.len() + 8);
    let mut wrote_t = false;
    for kv in ctrl.split(|&b| b == b',') {
        if kv.is_empty() {
            continue;
        }
        if kv.len() >= 2 && kv[1] == b'=' {
            match kv[0] {
                b'S' | b'O' | b'm' => continue,
                b't' => {
                    if wrote_t {
                        continue;
                    }
                    if !first_keys.is_empty() {
                        first_keys.push(b',');
                    }
                    first_keys.extend_from_slice(b"t=d");
                    wrote_t = true;
                    continue;
                }
                _ => {}
            }
        }
        if !first_keys.is_empty() {
            first_keys.push(b',');
        }
        first_keys.extend_from_slice(kv);
    }
    if !wrote_t {
        if !first_keys.is_empty() {
            first_keys.push(b',');
        }
        first_keys.extend_from_slice(b"t=d");
    }

    let enc = base64::engine::general_purpose::STANDARD.encode(data);
    let b64 = enc.as_bytes();
    let mut out = Vec::with_capacity(b64.len() + first_keys.len() + 32);

    if b64.len() <= MAX_B64_CHUNK {
        out.extend_from_slice(APC_KITTY);
        out.extend_from_slice(&first_keys);
        out.push(b';');
        out.extend_from_slice(b64);
        out.extend_from_slice(b"\x1b\\");
        return out;
    }

    let mut chunks = b64.chunks(MAX_B64_CHUNK).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        out.extend_from_slice(APC_KITTY);
        if first {
            out.extend_from_slice(&first_keys);
            out.extend_from_slice(b",m=");
            out.push(b'0' + more);
            first = false;
        } else {
            if let Some(q) = &info.quiet {
                out.extend_from_slice(b"q=");
                out.extend_from_slice(q);
                out.push(b',');
            }
            out.extend_from_slice(b"m=");
            out.push(b'0' + more);
        }
        out.push(b';');
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn under(base: &Path, prefix: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("{prefix}-{}-{id}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }

        fn in_temp(prefix: &str) -> Self {
            Self::under(&std::env::temp_dir(), prefix)
        }

        /// Directory genuinely outside built-in temp dirs (under workspace `.scratch/graphics`).
        fn outside_temp(prefix: &str) -> Self {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let root = manifest
                .parent()
                .and_then(Path::parent)
                .unwrap()
                .join(".scratch")
                .join("graphics");
            Self::under(&root, prefix)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn b64_std(data: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(data)
    }

    /// Minimal valid 1x1 PNG bytes.
    fn tiny_png() -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&[0x1f, 0x15, 0xc4, 0x89]);
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0xae, 0x42, 0x60, 0x82]);
        png
    }

    fn parse_apc_commands(bytes: &[u8]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(rel) = memmem::find(&bytes[i..], APC_KITTY) {
            let start = i + rel + APC_KITTY.len();
            let end = start + memmem::find(&bytes[start..], b"\x1b\\").unwrap();
            let body = std::str::from_utf8(&bytes[start..end]).unwrap();
            let (ctrl, payload) = body.split_once(';').unwrap();
            out.push((ctrl.to_string(), payload.to_string()));
            i = end + 2;
        }
        out
    }

    /// The server is replaced after any byte (docs/ARCHITECTURE.md): what comes out is the same.
    #[test]
    fn another_rewriter_goes_on_after_any_byte() {
        let dir = TestDir::in_temp("lbfiles-next");
        let file = dir.path().join("a.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(file.to_str().unwrap());
        let input = format!(
            "text\x1b_Ga=T,t=f,f=100;{b64}\x1b\\more\x1b_X\x1b\\\x1b_Ga=q,i=1\x1b\\end\x1b[m"
        );
        let input = input.as_bytes();
        let whole = FileRewriter::default().rewrite(input).into_owned();
        assert!(whole.windows(3).any(|w| w == b"t=d"));
        for cut in 0..=input.len() {
            let mut a = FileRewriter::default();
            let mut out = a.rewrite(&input[..cut]).into_owned();
            let state = serde_json::to_string(&a.unfinished()).unwrap();
            let mut b = FileRewriter::default();
            b.go_on(serde_json::from_str(&state).unwrap());
            out.extend_from_slice(&b.rewrite(&input[cut..]));
            assert_eq!(out, whole, "cut at {cut}");
        }
    }

    #[test]
    fn ordinary_text_borrowed() {
        let mut rw = FileRewriter::new(FileRules::default());
        let text = b"hello world\x1b[31mred\x1b[0m\nline 2";
        let out = rw.rewrite(text);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, text);
    }

    #[test]
    fn direct_command_untouched_and_borrowed() {
        let mut rw = FileRewriter::new(FileRules::default());
        let cmd = b"\x1b_Ga=T,f=100,t=d,i=1;iVBORw0KGgo=\x1b\\";
        let out = rw.rewrite(cmd);
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, cmd);
    }

    #[test]
    fn tf_png_rewritten_to_direct() {
        let dir = TestDir::in_temp("lb-tf-png");
        let file = dir.path().join("img.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();

        let cmd = format!(
            "\x1b_Ga=T,f=100,t=f,i=7,p=2,q=1;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(FileRules::default());
        let out = rw.rewrite(cmd.as_bytes()).into_owned();
        let cmds = parse_apc_commands(&out);
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].0, "a=T,f=100,t=d,i=7,p=2,q=1");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&cmds[0].1)
            .unwrap();
        assert_eq!(decoded, png);
        // t=f must NOT delete the file.
        assert!(file.exists());
    }

    #[test]
    fn chunking_above_4096_with_q() {
        let dir = TestDir::in_temp("lb-chunk");
        let file = dir.path().join("large.bin");
        let data: Vec<u8> = (0..7000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &data).unwrap();

        let cmd = format!(
            "\x1b_Ga=T,f=32,s=50,v=35,t=f,q=2,i=9;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(FileRules::default());
        let out = rw.rewrite(cmd.as_bytes()).into_owned();
        let cmds = parse_apc_commands(&out);
        assert!(cmds.len() >= 3, "expected >=3 chunks, got {}", cmds.len());
        assert_eq!(cmds[0].0, "a=T,f=32,s=50,v=35,t=d,q=2,i=9,m=1");
        for c in &cmds[1..cmds.len() - 1] {
            assert_eq!(c.0, "q=2,m=1");
            assert!(c.1.len() <= 4096);
        }
        assert_eq!(cmds.last().unwrap().0, "q=2,m=0");
        assert!(cmds.last().unwrap().1.len() <= 4096);
        assert!(cmds[0].1.len() == 4096);

        let full_b64: String = cmds.iter().map(|c| c.1.as_str()).collect();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(full_b64)
            .unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn size_and_offset_keys() {
        let dir = TestDir::in_temp("lb-so");
        let file = dir.path().join("data.bin");
        let data: Vec<u8> = (0..100u8).collect();
        std::fs::write(&file, &data).unwrap();

        let cmd = format!(
            "\x1b_Ga=t,f=32,t=f,O=10,S=25,i=3;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(FileRules::default());
        let out = rw.rewrite(cmd.as_bytes()).into_owned();
        let cmds = parse_apc_commands(&out);
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].0, "a=t,f=32,t=d,i=3");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&cmds[0].1)
            .unwrap();
        assert_eq!(decoded, &data[10..35]);
    }

    #[test]
    fn tt_deletes_file_with_magic_name() {
        let dir = TestDir::in_temp("lb-tt");
        let file = dir.path().join("tty-graphics-protocol-test.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();

        let cmd = format!(
            "\x1b_Ga=T,f=100,t=t;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(FileRules::default());
        let out = rw.rewrite(cmd.as_bytes()).into_owned();
        let cmds = parse_apc_commands(&out);
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].0, "a=T,f=100,t=d");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&cmds[0].1)
            .unwrap();
        assert_eq!(decoded, png);
        assert!(!file.exists(), "t=t file must be deleted after reading");
    }

    #[test]
    fn tt_without_magic_name_refused() {
        let dir = TestDir::in_temp("lb-tt-bad");
        let file = dir.path().join("ordinary-name.png");
        std::fs::write(&file, tiny_png()).unwrap();

        let cmd = format!(
            "\x1b_Ga=T,f=100,t=t;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(FileRules::default());
        let out = rw.rewrite(cmd.as_bytes());
        assert_eq!(&*out, cmd.as_bytes());
        assert!(file.exists(), "refused t=t file must not be deleted");
    }

    #[test]
    fn hidden_dir_outside_temp_refused() {
        let dir = TestDir::outside_temp("lb-hidden");
        let hidden = dir.path().join(".ssh");
        std::fs::create_dir_all(&hidden).unwrap();
        let file = hidden.join("pic.png");
        std::fs::write(&file, tiny_png()).unwrap();

        let rules = FileRules::default();
        assert_eq!(
            check_path(&file, b'f', &rules),
            Err("hidden path component refused outside temp dir")
        );

        let cmd = format!(
            "\x1b_Ga=T,f=100,t=f;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(rules);
        let out = rw.rewrite(cmd.as_bytes());
        assert_eq!(&*out, cmd.as_bytes());
    }

    #[test]
    fn etc_passwd_refused() {
        let rules = FileRules::default();
        assert!(check_path(Path::new("/etc/passwd"), b'f', &rules).is_err());
        let cmd = format!("\x1b_Ga=T,f=100,t=f;{}\x1b\\", b64_std(b"/etc/passwd"));
        let mut rw = FileRewriter::new(rules);
        let out = rw.rewrite(cmd.as_bytes());
        assert_eq!(&*out, cmd.as_bytes());
    }

    #[test]
    fn non_image_and_raw_format_outside_temp_refused() {
        // A file that every system has, so that Rule 5 refuses it wherever the repository is: below
        // a hidden folder Rule 4 would, and in a temp dir nobody.
        let program = Path::new(if cfg!(windows) {
            r"C:\Windows\System32\cmd.exe"
        } else {
            "/usr/bin/env"
        });
        let rules = FileRules::default();
        assert_eq!(
            check_path(program, b'f', &rules),
            Err("file outside temp dir is not a PNG, JPEG, or GIF")
        );

        let cmd_program = format!(
            "\x1b_Ga=T,f=100,t=f;{}\x1b\\",
            b64_std(program.to_str().unwrap().as_bytes())
        );
        let mut rw = FileRewriter::new(rules.clone());
        assert_eq!(&*rw.rewrite(cmd_program.as_bytes()), cmd_program.as_bytes());

        // Raw formats (f=24/32) are refused outside temp dirs even for a real PNG file.
        let dir = TestDir::outside_temp("lb-nonimg");
        let png_path = dir.path().join("ok.png");
        std::fs::write(&png_path, tiny_png()).unwrap();
        let cmd_raw = format!(
            "\x1b_Ga=T,f=32,s=1,v=1,t=f;{}\x1b\\",
            b64_std(png_path.to_str().unwrap().as_bytes())
        );
        assert_eq!(&*rw.rewrite(cmd_raw.as_bytes()), cmd_raw.as_bytes());
        let cmd_raw24 = format!(
            "\x1b_Ga=T,f=24,s=1,v=1,t=f;{}\x1b\\",
            b64_std(png_path.to_str().unwrap().as_bytes())
        );
        assert_eq!(&*rw.rewrite(cmd_raw24.as_bytes()), cmd_raw24.as_bytes());
    }

    #[test]
    fn disabled_rules_pass_through() {
        let dir = TestDir::in_temp("lb-disabled");
        let file = dir.path().join("img.png");
        std::fs::write(&file, tiny_png()).unwrap();

        let cmd = format!(
            "\x1b_Ga=T,f=100,t=f;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let rules = FileRules {
            enabled: false,
            ..FileRules::default()
        };
        let mut rw = FileRewriter::new(rules);
        let out = rw.rewrite(cmd.as_bytes());
        assert!(matches!(out, Cow::Borrowed(_)));
        assert_eq!(&*out, cmd.as_bytes());
    }

    #[test]
    fn max_file_bytes_enforced() {
        let dir = TestDir::in_temp("lb-maxbytes");
        let file = dir.path().join("big.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();

        let rules = FileRules {
            max_file_bytes: (png.len() - 1) as u64,
            ..FileRules::default()
        };
        assert!(check_path(&file, b'f', &rules).is_err());
    }

    #[test]
    fn split_at_every_byte_position_matches_unsplit() {
        let dir = TestDir::in_temp("lb-split");
        let file = dir.path().join("img.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();

        let full = format!(
            "before\x1b_Ga=T,f=100,t=f,i=3;{}\x1b\\after",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let bytes = full.as_bytes();
        let expected = FileRewriter::new(FileRules::default())
            .rewrite(bytes)
            .into_owned();
        assert_ne!(
            expected, bytes,
            "sanity: command should have been rewritten"
        );

        // Split into 2 chunks at every single byte offset.
        for split in 0..=bytes.len() {
            let mut rw = FileRewriter::new(FileRules::default());
            let mut got = Vec::new();
            got.extend_from_slice(&rw.rewrite(&bytes[..split]));
            got.extend_from_slice(&rw.rewrite(&bytes[split..]));
            assert_eq!(got, expected, "mismatch when split at byte {split}");
        }

        // Also test 1-byte-at-a-time streaming.
        let mut rw = FileRewriter::new(FileRules::default());
        let mut got = Vec::new();
        for b in bytes {
            got.extend_from_slice(&rw.rewrite(std::slice::from_ref(b)));
        }
        assert_eq!(got, expected, "mismatch when fed 1 byte at a time");
    }

    #[test]
    fn lone_trailing_esc_passes_through_immediately() {
        let dir = TestDir::in_temp("lb-esc");
        let file = dir.path().join("img.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();

        let mut rw = FileRewriter::new(FileRules::default());
        // Lone ESC is emitted immediately, not held back.
        let first = rw.rewrite(b"\x1b");
        assert_eq!(&*first, b"\x1b");

        // If the next chunk starts with `_G`, the rewritten command omits the leading ESC.
        let tail = format!(
            "_Ga=T,f=100,t=f;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let second = rw.rewrite(tail.as_bytes()).into_owned();
        assert!(
            second.starts_with(b"_G"),
            "expected no duplicate leading ESC, got {:?}",
            String::from_utf8_lossy(&second)
        );
        let mut combined = first.into_owned();
        combined.extend_from_slice(&second);
        let cmds = parse_apc_commands(&combined);
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].0, "a=T,f=100,t=d");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&cmds[0].1)
            .unwrap();
        assert_eq!(decoded, png);

        // Lone ESC followed by ordinary CSI sequence stays intact.
        let mut rw2 = FileRewriter::new(FileRules::default());
        assert_eq!(&*rw2.rewrite(b"hi\x1b"), b"hi\x1b");
        let next = rw2.rewrite(b"[31mred");
        assert!(matches!(next, Cow::Borrowed(_)));
        assert_eq!(&*next, b"[31mred");
    }

    #[test]
    fn oversized_control_and_payload_pass_through() {
        let mut rw = FileRewriter::new(FileRules::default());
        let long_ctrl = format!("\x1b_Gt=f,x={};AAAA\x1b\\", "1".repeat(MAX_CTRL_BYTES + 10));
        let out = rw.rewrite(long_ctrl.as_bytes());
        assert_eq!(&*out, long_ctrl.as_bytes());

        let long_payload = format!("\x1b_Gt=f;{}\x1b\\", "A".repeat(MAX_PAYLOAD_BYTES + 10));
        let out2 = rw.rewrite(long_payload.as_bytes());
        assert_eq!(&*out2, long_payload.as_bytes());
    }

    #[test]
    fn scan_plain_is_borrowed_and_jobs_keep_order() {
        let mut rw = FileRewriter::new(FileRules::default());
        let text = b"plain \x1b[1mtext\x1b_Ga=T,t=d;AAAA\x1b\\";
        assert!(matches!(rw.scan(text), Scan::Done(Cow::Borrowed(_))));

        let dir = TestDir::in_temp("lb-scan");
        let file = dir.path().join("img.png");
        let png = tiny_png();
        std::fs::write(&file, &png).unwrap();
        let cmd = format!(
            "\x1b_Ga=T,f=100,t=f;{}\x1b\\",
            b64_std(file.to_str().unwrap().as_bytes())
        );
        let input = format!("before{cmd}middle{cmd}after");
        let Scan::Deferred(segs) = rw.scan(input.as_bytes()) else {
            panic!("expected deferred jobs");
        };
        let kinds: Vec<&str> = segs
            .iter()
            .map(|s| match s {
                Segment::Bytes(b) => std::str::from_utf8(b).unwrap(),
                Segment::Job(_) => "<job>",
            })
            .collect();
        assert_eq!(kinds, ["before", "<job>", "middle", "<job>", "after"]);
        // Nothing was read during the scan: deleting the file now makes the job refuse it.
        std::fs::remove_file(&file).unwrap();
        let mut out = Vec::new();
        if let Segment::Job(j) = &segs[1] {
            j.run_into(&mut out);
        }
        assert_eq!(out, cmd.as_bytes());
    }

    #[test]
    fn raw_dims_checked() {
        let mut info = parse_ctrl(b"f=32,s=2,v=2");
        assert!(raw_dims_fit(&info, 16));
        assert!(!raw_dims_fit(&info, 15));
        info = parse_ctrl(b"f=24,s=2,v=2");
        assert!(raw_dims_fit(&info, 12));
        assert!(!raw_dims_fit(&info, 11));
        info = parse_ctrl(b"f=32,s=18446744073709551615,v=2");
        assert!(!raw_dims_fit(&info, usize::MAX));
        info = parse_ctrl(b"f=100,s=9999,v=9999");
        assert!(raw_dims_fit(&info, 1));
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    mod posix_shm {
        use super::*;

        /// A test shm object, unlinked on drop if the code under test did not unlink it.
        struct Shm(std::ffi::CString);

        impl Shm {
            fn name() -> String {
                let id = COUNTER.fetch_add(1, Ordering::Relaxed);
                format!("/lbt{}-{id}", std::process::id() % 100_000)
            }

            /// Create `name` with `data` written at `at`, sized `size` (no ftruncate if 0).
            fn create(name: &str, size: usize, at: usize, data: &[u8]) -> Shm {
                let c = std::ffi::CString::new(name).unwrap();
                // SAFETY: valid C string; mode passed as the variadic argument for O_CREAT.
                let fd = unsafe {
                    libc::shm_open(
                        c.as_ptr(),
                        libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
                        0o600 as libc::c_uint,
                    )
                };
                assert!(fd >= 0, "shm_open: {}", std::io::Error::last_os_error());
                if size > 0 {
                    // SAFETY: fd is the object just created.
                    assert_eq!(unsafe { libc::ftruncate(fd, size as libc::off_t) }, 0);
                    // SAFETY: fresh RW shared mapping of `size` bytes of our object.
                    let p = unsafe {
                        libc::mmap(
                            std::ptr::null_mut(),
                            size,
                            libc::PROT_READ | libc::PROT_WRITE,
                            libc::MAP_SHARED,
                            fd,
                            0,
                        )
                    };
                    assert_ne!(p, libc::MAP_FAILED);
                    assert!(at + data.len() <= size);
                    // SAFETY: `at + data.len() <= size`, inside the mapping; then unmapped.
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            data.as_ptr(),
                            p.cast::<u8>().add(at),
                            data.len(),
                        );
                        libc::munmap(p, size);
                    }
                }
                // SAFETY: closing the fd we opened.
                unsafe { libc::close(fd) };
                Shm(c)
            }

            fn exists(&self) -> bool {
                // SAFETY: valid C string; the fd is closed right away.
                let fd = unsafe { libc::shm_open(self.0.as_ptr(), libc::O_RDONLY) };
                if fd >= 0 {
                    // SAFETY: closing the fd we opened.
                    unsafe { libc::close(fd) };
                }
                fd >= 0
            }
        }

        impl Drop for Shm {
            fn drop(&mut self) {
                // SAFETY: valid C string; ENOENT is fine.
                unsafe { libc::shm_unlink(self.0.as_ptr()) };
            }
        }

        fn cmd(ctrl: &str, name: &str) -> String {
            format!("\x1b_G{ctrl};{}\x1b\\", b64_std(name.as_bytes()))
        }

        #[test]
        fn ts_png_rewritten_and_unlinked() {
            let name = Shm::name();
            let png = tiny_png();
            let shm = Shm::create(&name, png.len(), 0, &png);
            let c = cmd(&format!("a=T,t=s,f=100,i=4,S={}", png.len()), &name);
            let mut rw = FileRewriter::new(FileRules::default());
            let out = rw.rewrite(format!("x{c}y").as_bytes()).into_owned();
            assert!(out.starts_with(b"x\x1b_G") && out.ends_with(b"\x1b\\y"));
            let cmds = parse_apc_commands(&out);
            assert_eq!(cmds.len(), 1);
            assert_eq!(cmds[0].0, "a=T,t=d,f=100,i=4");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&cmds[0].1)
                .unwrap();
            assert_eq!(decoded, png);
            assert!(!shm.exists(), "t=s object must be unlinked after reading");
        }

        #[test]
        fn ts_offset_and_raw_pixels() {
            let name = Shm::name();
            let px: Vec<u8> = (0..16u8).collect();
            let shm = Shm::create(&name, 4096, 100, &px);
            let c = cmd("a=T,t=s,f=32,s=2,v=2,O=100,S=16", &name);
            let out = FileRewriter::new(FileRules::default())
                .rewrite(c.as_bytes())
                .into_owned();
            let cmds = parse_apc_commands(&out);
            assert_eq!(cmds[0].0, "a=T,t=d,f=32,s=2,v=2");
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&cmds[0].1)
                .unwrap();
            assert_eq!(decoded, px);
            assert!(!shm.exists());

            // s*v*4 larger than the bytes read: refused, and the object is left in place.
            let name = Shm::name();
            let shm = Shm::create(&name, 4096, 0, &px);
            let c = cmd("a=T,t=s,f=32,s=3,v=2,S=16", &name);
            let out = FileRewriter::new(FileRules::default()).rewrite(c.as_bytes());
            assert_eq!(&*out, c.as_bytes());
            assert!(shm.exists());
        }

        #[test]
        fn ts_refusals() {
            let rules = FileRules::default();
            let refused = |c: &str| {
                let out = FileRewriter::new(rules.clone()).rewrite(c.as_bytes());
                assert_eq!(&*out, c.as_bytes(), "expected refusal: {c:?}");
            };
            // Bad names.
            for bad in [
                "",
                "/",
                "//x",
                "/a/b",
                "a/b",
                "/.",
                "..",
                "/a\0b",
                "/0123456789012345678901234567890",
            ] {
                refused(&cmd("a=T,t=s,f=100", bad));
            }
            assert!(valid_shm_name("/012345678901234567890123456789"));
            assert!(valid_shm_name("plain"));
            // Nonexistent.
            refused(&cmd("a=T,t=s,f=100", &Shm::name()));
            // Size 0 (never ftruncated).
            let name = Shm::name();
            let shm = Shm::create(&name, 0, 0, &[]);
            refused(&cmd("a=T,t=s,f=100", &name));
            assert!(shm.exists(), "refused object must not be unlinked");
            // O and S beyond the real size (fstat size, at most a few pages).
            let name = Shm::name();
            let shm = Shm::create(&name, 64, 0, &tiny_png());
            refused(&cmd("a=T,t=s,f=100,O=1048576", &name));
            refused(&cmd("a=T,t=s,f=100,S=1048576", &name));
            refused(&cmd("a=T,t=s,f=100,O=1048000,S=1000", &name));
            refused(&cmd("a=T,t=s,f=100,O=1,S=18446744073709551615", &name));
            assert!(shm.exists());
            // Oversized object.
            let small = FileRules {
                max_file_bytes: 32,
                ..FileRules::default()
            };
            let c = cmd("a=T,t=s,f=100,S=16", &name);
            let out = FileRewriter::new(small).rewrite(c.as_bytes());
            assert_eq!(&*out, c.as_bytes());
            assert!(shm.exists());
            // Disabled rules.
            let off = FileRules {
                enabled: false,
                ..FileRules::default()
            };
            let out = FileRewriter::new(off).rewrite(c.as_bytes());
            assert_eq!(&*out, c.as_bytes());
            assert!(shm.exists());
        }
    }
}
