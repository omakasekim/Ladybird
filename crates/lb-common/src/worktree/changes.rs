//! What a worktree changed since a commit: commits, files and lines, uncommitted work included.

use super::{Error, Result, Worktree, capture, count, git_read, git_read_bytes, read_command};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// One changed file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    /// The old name of a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub insertions: u64,
    pub deletions: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

/// Every file that differs from a commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub files: Vec<Change>,
    pub insertions: u64,
    pub deletions: u64,
}

/// One commit, newest first in lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub subject: String,
}

/// Commits reachable from `head` and not from `base`: how many, and the newest `limit`.
pub fn commits(dir: &Path, base: &str, head: &str, limit: usize) -> Result<(u64, Vec<Commit>)> {
    let range = format!("{base}..{head}");
    let n = count(dir, &["rev-list", "--count", &range, "--"])?;
    if n == 0 {
        return Ok((0, Vec::new()));
    }
    let out = git_read(
        dir,
        &[
            "log",
            "--no-color",
            "--no-show-signature",
            &format!("--max-count={limit}"),
            "--format=%H%x09%s",
            &range,
            "--",
        ],
    )?;
    let list = out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, s)| Commit {
            id: id.to_string(),
            subject: s.chars().filter(|c| !c.is_control()).collect(),
        })
        .collect();
    Ok((n, list))
}

/// Files and lines that differ between `base` and the worktree as it is now: its commits,
/// uncommitted changes and new files that are not ignored.
///
/// New files are counted by marking them "intent to add" in a private copy of the index, so one
/// `git diff` sees everything (renames too) and the agent's own index is never touched.
pub fn changes(w: &Worktree, base: &str) -> Result<Changes> {
    let index = PrivateIndex::with_new_files(w)?;
    let b = capture(
        index.command(),
        &[
            "diff",
            "--numstat",
            "-z",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            base,
            "--",
        ],
    )?;
    Ok(parse_numstat(&b))
}

/// A copy of a worktree's index in which its new files are marked "intent to add", removed again
/// when dropped.
pub(super) struct PrivateIndex<'a> {
    dir: &'a Path,
    file: Temp,
}

impl PrivateIndex<'_> {
    pub(super) fn with_new_files(w: &Worktree) -> Result<PrivateIndex<'_>> {
        let dir = Path::new(&w.path);
        super::verify(w)?;
        let index = PathBuf::from(git_read(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?);
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let tmp = Temp(index.with_file_name(format!(
            "lb-index-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        )));
        match std::fs::copy(&index, &tmp.0) {
            Ok(_) => {}
            // Everything was removed from the index: git starts from an empty one.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error(format!("reading {}: {e}", index.display()))),
        }
        let out = PrivateIndex { dir, file: tmp };
        // Skipped when nothing is untracked: `add` would rewrite the copy for nothing.
        if !git_read_bytes(
            dir,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "--directory",
                "-z",
            ],
        )?
        .is_empty()
        {
            capture(
                out.command(),
                &["add", "--intent-to-add", "--ignore-errors", "--", "."],
            )?;
        }
        Ok(out)
    }

    pub(super) fn command(&self) -> std::process::Command {
        let mut c = read_command(self.dir);
        c.env("GIT_INDEX_FILE", &self.file.0);
        c
    }
}

/// Files and lines that differ between two commits.
pub fn changes_between(dir: &Path, base: &str, tip: &str) -> Result<Changes> {
    let b = git_read_bytes(
        dir,
        &[
            "diff",
            "--numstat",
            "-z",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            base,
            tip,
            "--",
        ],
    )?;
    Ok(parse_numstat(&b))
}

/// Removes the private index (and its lock) again.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let mut lock = self.0.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(PathBuf::from(lock));
    }
}

/// `git diff --numstat -z`: `INS\tDEL\tPATH\0`, or `INS\tDEL\t\0OLD\0NEW\0` for a rename; binary
/// files have `-` counts.
fn parse_numstat(b: &[u8]) -> Changes {
    let mut out = Changes::default();
    let mut it = b.split(|&c| c == 0);
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    while let Some(tok) = it.next() {
        let mut parts = tok.splitn(3, |&c| c == b'\t');
        let (Some(ins), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let num = |p: &[u8]| -> Option<u64> { std::str::from_utf8(p).ok()?.parse().ok() };
        let mut c = Change {
            insertions: num(ins).unwrap_or(0),
            deletions: num(del).unwrap_or(0),
            binary: ins == b"-",
            ..Default::default()
        };
        if path.is_empty() {
            c.from = it.next().map(text);
            c.path = it.next().map(text).unwrap_or_default();
        } else {
            c.path = text(path);
        }
        if c.path.is_empty() {
            continue;
        }
        out.insertions += c.insertions;
        out.deletions += c.deletions;
        out.files.push(c);
    }
    out
}
