//! `lb review` (v0.5): see what an agent changed in its worktree before `lb agent finish`.
//!
//! - No target: one line of stats per worktree lb recorded (of the current repository, or all
//!   with `--all`).
//! - A target (worktree name, pane id or label): the unified diff of the worktree against
//!   `merge-base(INTO, lb/NAME)`: its commits, uncommitted changes to tracked files and untracked
//!   files that are not ignored. Inside Ladybird it opens in a pager pane; with `--print`, or
//!   outside Ladybird, it goes to stdout.
//!
//! Safety (tests in tests/review.rs):
//! - only worktrees lb recorded itself (`worktree::resolve`, same rule as `finish`);
//! - the recorded path must be a real directory: no symlink, canonical, the top level of a linked
//!   worktree of the recorded repository;
//! - a repository whose config can run programs during `git diff` (filters, fsmonitor, textconv,
//!   includes, ...) is refused, and every git call goes through [`read_command`];
//! - lb never reads file contents itself, and escapes the control characters of diff lines before
//!   they reach a terminal.

use crate::Ctx;
use crate::worktree::{self, Worktree};
use anyhow::{Context as _, Result, anyhow, bail};
use clap::Args;
use lb_common::worktree::{config_is_risky, read_command};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::io::{IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

/// Default `--max-bytes`: 8 MiB.
pub const DEFAULT_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// Largest `--context`: every line of any file `--max-bytes` lets through.
pub const MAX_CONTEXT: u32 = 10_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorArg {
    Auto,
    Always,
    Never,
}

#[derive(Args)]
pub struct ReviewArgs {
    /// Worktree name, pane id or label. Without it, list the worktrees with their stats.
    pub target: Option<String>,
    /// List the worktrees of every repository, not only the current one.
    #[arg(long, conflicts_with = "target")]
    pub all: bool,
    /// Write the diff to stdout instead of opening a pager pane.
    #[arg(long)]
    pub print: bool,
    /// Colour the printed diff: auto (when stdout is a terminal), always or never.
    #[arg(long, value_enum, default_value = "auto")]
    pub color: ColorArg,
    /// Pager for the review pane, a shell command (default: `delta` if installed, else `less -R`).
    #[arg(long, value_name = "CMD")]
    pub pager: Option<String>,
    /// Stop the diff after this many bytes (cut at a line boundary).
    #[arg(long, value_name = "N", default_value_t = DEFAULT_MAX_BYTES)]
    pub max_bytes: u64,
    /// Compare against the merge base with this branch (default: the main checkout's branch).
    #[arg(long, value_name = "BRANCH")]
    pub into: Option<String>,
    /// With --print: write the diff bytes unchanged (no escaping of control characters), e.g.
    /// for `git apply`. Never use it on a terminal.
    #[arg(long)]
    pub raw: bool,
    /// Lines of context around each change (default: git's 3).
    #[arg(long, value_name = "N", requires = "target",
          value_parser = clap::value_parser!(u32).range(..=MAX_CONTEXT as i64))]
    pub context: Option<u32>,
    /// Show only this file, by its path in the worktree. Repeat it to name both paths of a rename.
    #[arg(long = "file", value_name = "PATH", requires = "target")]
    pub files: Vec<String>,
}

impl ReviewArgs {
    /// `lb review TARGET`.
    pub fn of(target: &str) -> ReviewArgs {
        ReviewArgs {
            target: Some(target.to_string()),
            all: false,
            print: false,
            color: ColorArg::Auto,
            pager: None,
            max_bytes: DEFAULT_MAX_BYTES,
            into: None,
            raw: false,
            context: None,
            files: Vec::new(),
        }
    }
}

// ------------------------------------------------------------------ git

/// Flags of every `git diff` call.
const DIFF_FLAGS: &[&str] = &["--no-color", "--no-ext-diff", "--no-textconv", "-M"];

fn git_bytes<S: AsRef<OsStr>>(dir: &Path, args: &[S], ok_codes: &[i32]) -> Result<Vec<u8>> {
    let out = read_command(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("running git (is git installed?)")?;
    let ok = out.status.success() || out.status.code().is_some_and(|c| ok_codes.contains(&c));
    if !ok {
        let a: Vec<String> = args
            .iter()
            .map(|a| a.as_ref().to_string_lossy().into_owned())
            .collect();
        bail!(
            "git {}: {}",
            a.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

fn git_str(dir: &Path, args: &[&str]) -> Result<String> {
    let b = git_bytes(dir, args, &[])?;
    Ok(String::from_utf8_lossy(&b).trim_end().to_string())
}

/// A ref name from the command line or a record: no options, no whitespace or control chars.
fn check_ref(what: &str, r: &str) -> Result<()> {
    if r.is_empty() || r.starts_with('-') || r.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("{what} {r:?} is not a usable branch name");
    }
    Ok(())
}

/// [redteam] The recorded worktree must still be what lb created (`lb_common::worktree::verify`),
/// and its repository's config must not be able to run programs.
pub(crate) fn verify(w: &Worktree) -> Result<()> {
    lb_common::worktree::verify(w).map_err(|e| anyhow!("refusing to review {}: {e}", w.path))?;
    if config_is_risky(Path::new(&w.path)) || config_is_risky(Path::new(&w.repo)) {
        bail!(
            "refusing to review {}: the repository's git config sets filters, fsmonitor, textconv, \
             includes or similar, which can run programs during git diff; review it with git yourself",
            w.path
        );
    }
    Ok(())
}

// ------------------------------------------------------------------ stats

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Stats {
    pub files: u64,
    pub insertions: u64,
    pub deletions: u64,
}

/// `git diff --numstat -z` output: `INS\tDEL\tPATH\0`, or `INS\tDEL\t\0OLD\0NEW\0` for a rename;
/// binary files have `-` counts (a file with 0/0).
pub(crate) fn parse_numstat(b: &[u8]) -> Stats {
    let mut s = Stats::default();
    let mut it = b.split(|&c| c == 0);
    while let Some(tok) = it.next() {
        if tok.is_empty() {
            continue;
        }
        let mut parts = tok.splitn(3, |&c| c == b'\t');
        let num = |p: Option<&[u8]>| -> u64 {
            p.and_then(|x| std::str::from_utf8(x).ok())
                .and_then(|x| x.parse().ok())
                .unwrap_or(0)
        };
        let ins = num(parts.next());
        let del = num(parts.next());
        if parts.next().is_none_or(<[u8]>::is_empty) {
            it.next();
            it.next();
        }
        s.files += 1;
        s.insertions += ins;
        s.deletions += del;
    }
    s
}

/// Entries of `git status --porcelain=v1 -z` (a rename or copy carries its old name as an extra
/// field).
pub(crate) fn count_status(b: &[u8]) -> u64 {
    let mut n = 0;
    let mut it = b.split(|&c| c == 0);
    while let Some(tok) = it.next() {
        if tok.len() < 3 {
            continue;
        }
        n += 1;
        if matches!(tok[0], b'R' | b'C') {
            it.next();
        }
    }
    n
}

/// An untracked name from `git ls-files` that is safe to hand to git: relative, no `..`.
pub(crate) fn safe_untracked(name: &Path) -> bool {
    !name.as_os_str().is_empty()
        && name
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

#[cfg(unix)]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(b))
}

#[cfg(not(unix))]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(b).into_owned())
}

fn untracked(wt: &Path) -> Result<Vec<PathBuf>> {
    let b = git_bytes(
        wt,
        &["ls-files", "--others", "--exclude-standard", "-z"],
        &[],
    )?;
    Ok(b.split(|&c| c == 0)
        .filter(|t| !t.is_empty())
        .map(path_from_bytes)
        .collect())
}

/// Everything known about one worktree; `error` set when a step failed.
struct Facts {
    into: Option<String>,
    merge_base: Option<String>,
    ahead: u64,
    dirty: u64,
    stats: Stats,
    untracked: Vec<PathBuf>,
}

fn into_branch(w: &Worktree, into: Option<&str>) -> Result<String> {
    if let Some(i) = into {
        check_ref("--into", i)?;
        return Ok(i.to_string());
    }
    let repo = Path::new(&w.repo);
    if let Ok(b) = git_str(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        && !b.is_empty()
    {
        return Ok(b);
    }
    w.base
        .clone()
        .ok_or_else(|| anyhow!("the main checkout has a detached HEAD: pass --into"))
}

fn facts(w: &Worktree, into: Option<&str>, f: &mut Facts) -> Result<()> {
    verify(w)?;
    let repo = Path::new(&w.repo);
    let wt = Path::new(&w.path);
    let into = into_branch(w, into)?;
    f.into = Some(into.clone());
    let mb = git_str(repo, &["merge-base", &into, &w.branch])
        .with_context(|| format!("no merge base of {into} and {}", w.branch))?;
    check_ref("merge base", &mb)?;
    f.merge_base = Some(mb.clone());
    f.ahead = git_str(
        repo,
        &["rev-list", "--count", &format!("{into}..{}", w.branch)],
    )?
    .trim()
    .parse()
    .unwrap_or(0);
    f.dirty = count_status(&git_bytes(
        wt,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
        &[],
    )?);
    let mut args: Vec<&str> = vec!["diff", "--numstat", "-z"];
    args.extend_from_slice(DIFF_FLAGS);
    args.extend([mb.as_str(), "--"]);
    f.stats = parse_numstat(&git_bytes(wt, &args, &[])?);
    f.untracked = untracked(wt)?;
    f.stats.files += f.untracked.len() as u64;
    Ok(())
}

fn entry(w: &Worktree, pane: Option<&str>, f: &Facts, err: Option<String>) -> Value {
    let mut v = json!({
        "name": w.name,
        "label": w.label,
        "pane": pane.map(String::from).or_else(|| w.pane.clone()),
        "branch": w.branch,
        "path": w.path,
        "repo": w.repo,
        "base": w.base,
        "into": f.into,
        "merge_base": f.merge_base,
        "ahead": f.ahead,
        "dirty": f.dirty,
        "files": f.stats.files,
        "insertions": f.stats.insertions,
        "deletions": f.stats.deletions,
    });
    if let Some(e) = err {
        v["error"] = json!(e);
    }
    v
}

fn empty_facts() -> Facts {
    Facts {
        into: None,
        merge_base: None,
        ahead: 0,
        dirty: 0,
        stats: Stats::default(),
        untracked: Vec::new(),
    }
}

/// Stats of one worktree; on failure zeros and `error`.
fn list_entry(w: &Worktree, into: Option<&str>) -> Value {
    let mut f = empty_facts();
    match facts(w, into, &mut f) {
        Ok(()) => entry(w, None, &f, None),
        Err(e) => {
            let mut z = empty_facts();
            z.into = f.into;
            z.merge_base = f.merge_base;
            entry(w, None, &z, Some(format!("{e:#}")))
        }
    }
}

// ------------------------------------------------------------------ diff

/// Keeps the first `cap` bytes of everything pushed and counts the rest.
pub(crate) struct Collect {
    pub buf: Vec<u8>,
    cap: usize,
    pub total: u64,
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
    /// dropped; and whether it was.
    pub fn finish(mut self) -> (Vec<u8>, bool, u64) {
        if self.total <= self.buf.len() as u64 {
            return (self.buf, false, self.total);
        }
        let cut = self
            .buf
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        self.buf.truncate(cut);
        self.buf.extend_from_slice(
            format!(
                "# lb review: diff truncated at {cut} bytes ({} bytes in all)\n",
                self.total
            )
            .as_bytes(),
        );
        (self.buf, true, self.total)
    }
}

/// Run a git diff and stream its stdout into `col` (never all of a huge diff in memory).
fn stream_git<S: AsRef<OsStr>>(
    dir: &Path,
    args: &[S],
    ok_codes: &[i32],
    col: &mut Collect,
) -> Result<()> {
    let mut child = read_command(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running git (is git installed?)")?;
    let mut err = child.stderr.take().expect("piped stderr");
    let errs = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err.read_to_end(&mut v);
        v
    });
    let mut out = child.stdout.take().expect("piped stdout");
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match out.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => col.push(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e).context("reading git diff"),
        }
    }
    let status = child.wait()?;
    let stderr = errs.join().unwrap_or_default();
    if !(status.success() || status.code().is_some_and(|c| ok_codes.contains(&c))) {
        bail!("git diff: {}", String::from_utf8_lossy(&stderr).trim());
    }
    Ok(())
}

fn notice(col: &mut Collect, msg: &str) {
    col.push(format!("# lb review: {}\n", sanitize_line(msg)).as_bytes());
}

/// `--file` paths: relative, inside the worktree.
fn check_files(files: &[String]) -> Result<()> {
    for f in files {
        if !safe_untracked(Path::new(f)) || f.contains('\0') {
            bail!("--file {f:?} is not a path inside the worktree");
        }
    }
    Ok(())
}

/// The diff of a verified worktree: commits and uncommitted changes since the merge base, then
/// each untracked file as a new file. Limited to `--file` paths when there are any.
fn diff(w: &Worktree, f: &Facts, a: &ReviewArgs) -> Result<(Vec<u8>, bool, u64)> {
    check_files(&a.files)?;
    let wt = Path::new(&w.path);
    let mb = f.merge_base.as_deref().unwrap_or_default();
    let mut col = Collect::new(a.max_bytes);
    let mut args: Vec<String> = vec!["diff".into()];
    args.extend(DIFF_FLAGS.iter().map(|s| (*s).to_string()));
    if let Some(n) = a.context {
        args.push(format!("-U{n}"));
    }
    args.extend([mb.to_string(), "--".into()]);
    // Literal: `*` or `:(top)` in a file name is never a pattern.
    args.extend(a.files.iter().map(|p| format!(":(literal){p}")));
    stream_git(wt, &args, &[], &mut col)?;
    let wanted = |name: &Path| a.files.is_empty() || a.files.iter().any(|p| Path::new(p) == name);
    for name in f.untracked.iter().filter(|n| wanted(n)) {
        let shown = name.to_string_lossy();
        if !safe_untracked(name) {
            notice(
                &mut col,
                &format!("skipped untracked file {shown:?}: unsafe name"),
            );
            continue;
        }
        // Metadata only: a FIFO or device would block or never end.
        let ok = std::fs::symlink_metadata(wt.join(name))
            .is_ok_and(|m| m.file_type().is_file() || m.file_type().is_symlink());
        if !ok {
            notice(
                &mut col,
                &format!("skipped untracked {shown:?}: not a regular file"),
            );
            continue;
        }
        let mut a: Vec<&OsStr> = vec![OsStr::new("diff")];
        a.extend(DIFF_FLAGS.iter().map(OsStr::new));
        a.extend([
            OsStr::new("--no-index"),
            OsStr::new("--"),
            OsStr::new("/dev/null"),
            name.as_os_str(),
        ]);
        // --no-index exits 1 when the files differ, which they always do here.
        stream_git(wt, &a, &[1], &mut col)?;
    }
    Ok(col.finish())
}

// ------------------------------------------------------------------ output

/// One diff line made safe for a terminal: C0 controls (except tab) and DEL as `^X`, C1 controls
/// as U+FFFD, bidi controls as `<U+202E>` (they reorder what is read, not what is run). A diff of a
/// hostile file must not move the cursor, set titles, write clipboards or hide a command.
pub(crate) fn sanitize_line(s: &str) -> std::borrow::Cow<'_, str> {
    let bidi = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}');
    if !s.chars().any(|c| c != '\t' && (c.is_control() || bidi(c))) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\t' => o.push(c),
            '\x7f' => o.push_str("^?"),
            c if (c as u32) < 0x20 => {
                o.push('^');
                o.push(char::from(c as u8 + 0x40));
            }
            c if c.is_control() => o.push('\u{FFFD}'),
            c if bidi(c) => o.push_str(&format!("<U+{:04X}>", c as u32)),
            c => o.push(c),
        }
    }
    std::borrow::Cow::Owned(o)
}

/// The diff for a terminal: sanitized lines, coloured when `color` (headers bold, `@@` cyan,
/// `+` green, `-` red).
pub(crate) fn render(diff: &[u8], color: bool) -> String {
    let text = String::from_utf8_lossy(diff);
    let mut o = String::with_capacity(text.len() + text.len() / 8);
    let mut in_hunk = false;
    for raw in text.split_inclusive('\n') {
        let (line, nl) = match raw.strip_suffix('\n') {
            Some(l) => (l, true),
            None => (raw, false),
        };
        let line = sanitize_line(line);
        if line.starts_with("diff ") {
            in_hunk = false;
        }
        let style = if line.starts_with("@@") {
            in_hunk = true;
            Some("36")
        } else if !in_hunk || line.starts_with("# lb review:") {
            Some("1")
        } else if line.starts_with('+') {
            Some("32")
        } else if line.starts_with('-') {
            Some("31")
        } else {
            None
        };
        match style {
            Some(s) if color && !line.is_empty() => {
                o.push_str("\x1b[");
                o.push_str(s);
                o.push('m');
                o.push_str(&line);
                o.push_str("\x1b[0m");
            }
            _ => o.push_str(&line),
        }
        if nl {
            o.push('\n');
        }
    }
    o
}

fn table(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "no worktrees (lb agent spawn ... --worktree creates them)".to_string();
    }
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let wn = rows
        .iter()
        .map(|r| s(r, "name").len())
        .max()
        .unwrap_or(4)
        .max(4);
    let wb = rows
        .iter()
        .map(|r| s(r, "branch").len())
        .max()
        .unwrap_or(6)
        .max(6);
    let mut out = Vec::new();
    for r in rows {
        let who = match (s(r, "pane"), s(r, "label")) {
            (p, l) if !p.is_empty() && !l.is_empty() => format!("  [{p}/{l}]"),
            (p, _) if !p.is_empty() => format!("  [{p}]"),
            (_, l) if !l.is_empty() => format!("  [{l}]"),
            _ => String::new(),
        };
        let mut line = format!(
            "{:<wn$}  {:<wb$}  {:>12}  {:>3} files  ahead {}  dirty {}{who}",
            sanitize_line(&s(r, "name")),
            sanitize_line(&s(r, "branch")),
            format!("+{} -{}", n(r, "insertions"), n(r, "deletions")),
            n(r, "files"),
            n(r, "ahead"),
            n(r, "dirty"),
        );
        if let Some(e) = r.get("error").and_then(Value::as_str) {
            line.push_str(&format!("\n  error: {}", sanitize_line(e)));
        }
        out.push(line);
    }
    out.join("\n")
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// Inside Ladybird: open the diff in a pager pane to the right of the calling pane.
fn open_pane(ctx: &Ctx, w: &Worktree, a: &ReviewArgs) -> Result<Option<Value>> {
    let Some(me) = std::env::var("LADYBIRD_PANE")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    if ctx.remote().is_some() {
        return Ok(None);
    }
    let Some(mut conn) = ctx.connect_existing()? else {
        return Ok(None);
    };
    let (pager, color) = match &a.pager {
        Some(p) => (p.clone(), "always"),
        None if on_path("delta") => ("delta --paging always".to_string(), "never"),
        None => ("less -R".to_string(), "always"),
    };
    let exe = std::env::current_exe().context("finding the lb executable")?;
    let mut cmd = shell_quote(&exe.to_string_lossy());
    if let Some(h) = ctx.home_flag() {
        cmd.push_str(&format!(" --home {}", shell_quote(&h.to_string_lossy())));
    }
    cmd.push_str(&format!(
        " review {} --print --color {color} --max-bytes {}",
        shell_quote(&w.name),
        a.max_bytes
    ));
    if let Some(i) = &a.into {
        cmd.push_str(&format!(" --into {}", shell_quote(i)));
    }
    if let Some(n) = a.context {
        cmd.push_str(&format!(" --context {n}"));
    }
    for p in &a.files {
        cmd.push_str(&format!(" --file={}", shell_quote(p)));
    }
    cmd.push_str(&format!(" | {pager}"));
    // A free label: review-NAME, review-NAME-2, ...
    let st = conn.call("state.get", json!({}))?;
    let taken = |l: &str| {
        st.get("panes")
            .and_then(Value::as_object)
            .is_some_and(|ps| {
                ps.values()
                    .any(|p| p.get("label").and_then(Value::as_str) == Some(l))
            })
    };
    let stem = format!("review-{}", worktree::sanitize_name(&w.name));
    let label = (1..100)
        .map(|i| {
            if i == 1 {
                stem.clone()
            } else {
                format!("{stem}-{i}")
            }
        })
        .find(|l| !taken(l));
    let mut p = json!({
        "command": ["/bin/sh", "-c", cmd],
        "split": "right",
        "target": me,
        "cwd": w.path,
    });
    if let Some(l) = label {
        p["label"] = json!(l);
    }
    Ok(Some(conn.call("run", p)?))
}

pub fn run(ctx: &Ctx, a: ReviewArgs) -> Result<i32> {
    let Some(target) = a.target.clone() else {
        let mut recs = worktree::records(ctx);
        if !a.all
            && let Ok(cwd) = std::env::current_dir()
            && let Ok(here) = worktree::main_repo(&cwd)
        {
            recs.retain(|r| Path::new(&r.repo) == here);
        }
        let rows: Vec<Value> = recs
            .iter()
            .map(|w| list_entry(w, a.into.as_deref()))
            .collect();
        let v = json!({ "worktrees": rows });
        ctx.out(&v, || table(&rows))?;
        return Ok(0);
    };
    check_files(&a.files)?;
    let (w, pane) = worktree::resolve(ctx, &target)?;
    let mut f = empty_facts();
    facts(&w, a.into.as_deref(), &mut f)?;
    if !ctx.json_mode()
        && !a.print
        && let Some(res) = open_pane(ctx, &w, &a)?
    {
        let id = res
            .pointer("/pane/id")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string();
        ctx.out(&res, || id)?;
        return Ok(0);
    }
    let (bytes, truncated, total) = diff(&w, &f, &a)?;
    if ctx.json_mode() {
        let v = json!({
            "worktree": entry(&w, pane.as_deref(), &f, None),
            "diff": String::from_utf8_lossy(&bytes),
            "truncated": truncated,
            "bytes": total,
        });
        return ctx.out(&v, String::new).map(|()| 0);
    }
    let mut o = std::io::stdout().lock();
    if a.raw {
        o.write_all(&bytes)?;
    } else {
        let tty = std::io::stdout().is_terminal();
        let color = match a.color {
            ColorArg::Always => true,
            ColorArg::Never => false,
            ColorArg::Auto => tty && std::env::var_os("NO_COLOR").is_none(),
        };
        o.write_all(render(&bytes, color).as_bytes())?;
    }
    o.flush()?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizer_escapes_controls() {
        assert_eq!(sanitize_line("a\tb"), "a\tb");
        assert_eq!(sanitize_line("x\x1b]52;c;aGk=\x07y"), "x^[]52;c;aGk=^Gy");
        assert_eq!(sanitize_line("crlf\r"), "crlf^M");
        assert_eq!(sanitize_line("del\x7f"), "del^?");
        assert_eq!(sanitize_line("c1\u{9b}31m"), "c1\u{FFFD}31m");
        assert_eq!(sanitize_line("한글 ok"), "한글 ok");
    }

    #[test]
    fn render_colours_and_never_passes_escapes() {
        let d = b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new \x1b[2J\n ctx\n";
        let plain = render(d, false);
        assert!(!plain.contains('\x1b'));
        assert!(plain.contains("+new ^[[2J"));
        let c = render(d, true);
        assert!(c.contains("\x1b[1mdiff --git a/x b/x\x1b[0m"));
        assert!(c.contains("\x1b[1m+++ b/x\x1b[0m"), "{c:?}");
        assert!(c.contains("\x1b[36m@@ -1 +1 @@\x1b[0m"));
        assert!(c.contains("\x1b[31m-old\x1b[0m"));
        assert!(c.contains("\x1b[32m+new ^[[2J\x1b[0m"));
        assert!(c.contains("\n ctx\n"));
        // The only ESC bytes are the ones lb wrote.
        assert_eq!(c.matches('\x1b').count(), 12);
    }

    #[test]
    fn truncation_cuts_at_a_line_boundary() {
        let mut c = Collect::new(10);
        c.push(b"line1\nline2\nline3\n");
        let (b, t, total) = c.finish();
        assert!(t);
        assert_eq!(total, 18);
        assert_eq!(
            String::from_utf8(b).unwrap(),
            "line1\n# lb review: diff truncated at 6 bytes (18 bytes in all)\n"
        );
        let mut c = Collect::new(18);
        c.push(b"line1\nline2\n");
        c.push(b"line3\n");
        let (b, t, total) = c.finish();
        assert!(!t);
        assert_eq!((b.len(), total), (18, 18));
        let mut c = Collect::new(3);
        c.push(b"abcdef\n");
        let (b, t, _) = c.finish();
        assert!(t);
        assert!(b.starts_with(b"# lb review: diff truncated at 0 bytes"));
    }

    #[test]
    fn untracked_names_are_filtered() {
        assert!(safe_untracked(Path::new("a/b.txt")));
        assert!(safe_untracked(Path::new("한글.txt")));
        assert!(safe_untracked(Path::new("-rf")));
        assert!(!safe_untracked(Path::new("/etc/passwd")));
        assert!(!safe_untracked(Path::new("../x")));
        assert!(!safe_untracked(Path::new("a/../../x")));
        assert!(!safe_untracked(Path::new("")));
    }

    #[test]
    fn numstat_and_status_parsing() {
        let b =
            b"1\t2\ta.txt\0-\t-\tbin.png\x000\t0\t\0old.txt\0new.txt\x005\t0\t\xed\x95\x9c.txt\0";
        assert_eq!(
            parse_numstat(b),
            Stats {
                files: 4,
                insertions: 6,
                deletions: 2
            }
        );
        assert_eq!(count_status(b" M a\0R  new\0old\0?? u\0"), 3);
        assert_eq!(count_status(b""), 0);
    }

    #[test]
    fn refs_are_checked() {
        assert!(check_ref("b", "lb/x").is_ok());
        assert!(check_ref("b", "--upload-pack=x").is_err());
        assert!(check_ref("b", "a b").is_err());
        assert!(check_ref("b", "").is_err());
    }
}
