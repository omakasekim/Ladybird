//! The text of a diff, for reading: never all of a huge one in memory, and independent of what the
//! user's git config says about prefixes and submodules.

use super::changes::PrivateIndex;
use super::{Error, Result, Worktree, fail, read_command};
use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Component, Path};
use std::process::{Command, Stdio};

/// Flags of every `git diff` whose text is parsed. The prefixes are git's own: with
/// `diff.mnemonicPrefix` or `diff.noprefix` paths could not be told from them.
pub const PATCH_FLAGS: &[&str] = &[
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "-M",
];

/// Largest number of unchanged lines around a change: every line of any file.
pub const MAX_CONTEXT: u32 = 10_000_000;

/// What to show of a diff.
#[derive(Clone, Copy, Debug)]
pub struct PatchOptions<'a> {
    /// Only these files; empty: all. For a rename name both paths, or it is two changes.
    pub files: &'a [String],
    /// Unchanged lines around each change; `None`: git's default.
    pub context: Option<u32>,
    /// Cut after this many bytes, at the end of a line.
    pub max_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    pub bytes: Vec<u8>,
    /// `bytes` ends early, with a notice.
    pub truncated: bool,
    /// Bytes of the whole diff.
    pub total: u64,
}

/// What the worktree changed since `base`: commits, uncommitted changes and new files that are
/// not ignored, exactly the files that [`super::changes`] counts.
pub fn patch(w: &Worktree, base: &str, o: PatchOptions) -> Result<Patch> {
    check_files(o.files)?;
    let index = PrivateIndex::with_new_files(w)?;
    let mut out = Collect::new(o.max_bytes);
    stream(index.command(), &args(&[base], o), &[], &mut out)?;
    Ok(out.finish())
}

/// The diff between two commits.
pub fn patch_between(dir: &Path, base: &str, tip: &str, o: PatchOptions) -> Result<Patch> {
    check_files(o.files)?;
    let mut out = Collect::new(o.max_bytes);
    stream(read_command(dir), &args(&[base, tip], o), &[], &mut out)?;
    Ok(out.finish())
}

fn args(revs: &[&str], o: PatchOptions) -> Vec<String> {
    let mut v = vec!["diff".to_string()];
    v.extend(PATCH_FLAGS.iter().map(|s| s.to_string()));
    v.extend(o.context.map(|n| format!("-U{}", n.min(MAX_CONTEXT))));
    v.extend(revs.iter().map(|s| s.to_string()));
    v.push("--".into());
    // Literal: `*` or `:(top)` in a file name is never a pattern.
    v.extend(o.files.iter().map(|p| format!(":(literal){p}")));
    v
}

/// Whether a name stays inside the directory it is relative to.
pub fn inside(name: &Path) -> bool {
    !name.as_os_str().is_empty()
        && name
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

pub fn check_files(files: &[String]) -> Result<()> {
    for f in files {
        if !inside(Path::new(f)) || f.contains('\0') {
            fail!("{f:?} is not a path inside the worktree");
        }
    }
    Ok(())
}

/// Keeps the first `cap` bytes of everything pushed and counts the rest.
pub struct Collect {
    buf: Vec<u8>,
    cap: usize,
    total: u64,
}

impl Collect {
    pub fn new(cap: u64) -> Collect {
        Collect {
            buf: Vec::new(),
            cap: usize::try_from(cap).unwrap_or(usize::MAX),
            total: 0,
        }
    }

    pub fn push(&mut self, b: &[u8]) {
        self.total += b.len() as u64;
        let room = self.cap.saturating_sub(self.buf.len());
        self.buf.extend_from_slice(&b[..b.len().min(room)]);
    }

    /// The kept bytes, cut at the last line boundary and with a notice line when something was
    /// dropped.
    pub fn finish(mut self) -> Patch {
        let truncated = self.total > self.buf.len() as u64;
        if truncated {
            let cut = self
                .buf
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |i| i + 1);
            self.buf.truncate(cut);
            self.buf
                .extend_from_slice(cut_notice(cut, self.total).as_bytes());
        }
        Patch {
            bytes: self.buf,
            truncated,
            total: self.total,
        }
    }
}

/// The last line of a diff that was cut.
pub fn cut_notice(at: usize, total: u64) -> String {
    format!("# lb review: diff truncated at {at} bytes ({total} bytes in all)\n")
}

/// Run a git command and stream its output into `out`. `ok`: exit codes besides 0 that are fine.
pub fn stream<S: AsRef<OsStr>>(
    mut c: Command,
    args: &[S],
    ok: &[i32],
    out: &mut Collect,
) -> Result<()> {
    let mut child = c
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error(format!("running git (is git installed?): {e}")))?;
    let err = child.stderr.take();
    let errs = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut e) = err {
            let _ = e.read_to_end(&mut v);
        }
        v
    });
    let mut failed = None;
    if let Some(mut o) = child.stdout.take() {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match o.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => out.push(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
    }
    // Waited for in every case: git must not stay behind as a zombie.
    let status = child
        .wait()
        .map_err(|e| Error(format!("running git: {e}")))?;
    let stderr = errs.join().unwrap_or_default();
    if let Some(e) = failed {
        fail!("reading git diff: {e}");
    }
    if !(status.success() || status.code().is_some_and(|c| ok.contains(&c))) {
        fail!("git diff: {}", String::from_utf8_lossy(&stderr).trim());
    }
    Ok(())
}
