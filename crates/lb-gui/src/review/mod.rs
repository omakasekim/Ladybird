//! Review overlay (v0.5, review): what parallel agents changed in their worktrees, without
//! leaving Ladybird. A full-workspace overlay with the changed files on the left and a
//! unified or split diff on the right, plus approve (merge), request changes (a message to the
//! agent's pane) and discard.
//!
//! - Data comes from `lb review --json` (worktree list) and `lb review NAME --json` (the diff),
//!   run off the UI thread. All git work, path checks and the hardened git environment live in
//!   lb-cli (`review.rs`); the GUI never runs git or reads worktree files itself.
//! - Actions go through a confirmation step every time: a key or click only opens the dialog,
//!   and only Enter/the confirm button in it runs `lb agent finish NAME --merge` (or
//!   `--discard --force`), or sends the message. Tested in `tests.rs`.
//! - Keys: j/k (↓/↑) files, n/p changes (hunks), enter expands a long file, s unified/split,
//!   [ ] worktrees, a approve, r request changes, d discard, R reload, esc close.

pub mod a11y;
pub mod diff;
pub mod lex;
mod view;

#[cfg(test)]
mod tests;

use crate::chrome::widgets::TextInput;
use crate::model::{AppState, Intent};
use diff::{Diff, Limits};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// One agent worktree, as `lb review --json` lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Worktree {
    pub name: String,
    pub label: Option<String>,
    pub pane: Option<String>,
    pub branch: String,
    pub path: String,
    pub repo: String,
    pub base: Option<String>,
    /// Null in `lb review` only on an entry with `error`.
    #[serde(deserialize_with = "null_as_empty")]
    pub into: String,
    pub merge_base: Option<String>,
    pub ahead: u64,
    pub dirty: u64,
    pub files: u64,
    pub insertions: u64,
    pub deletions: u64,
    pub error: Option<String>,
}

fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

impl Worktree {
    /// Label, else name.
    pub fn title(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.name)
    }
}

/// Runs `lb` with these arguments: stdout on success, a one-line error otherwise.
pub type Runner = Arc<dyn Fn(&[String]) -> Result<String, String> + Send + Sync>;
/// Wakes the event loop after a job finished.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What a confirmation dialog will do when confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    /// `lb agent finish NAME --merge` (with `--commit` when the worktree is dirty).
    Approve,
    /// `lb agent finish NAME --discard --force`.
    Discard,
    /// Type `text` + Enter into the agent's pane.
    Send {
        server: String,
        pane: String,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Browse,
    /// Writing the request-changes message.
    Compose,
    Confirm(Confirm),
    /// A finish command is running.
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Hunk(usize),
    /// Unified: one diff line (hunk, line).
    Line(usize, usize),
    /// Split: old side, new side.
    Pair(Option<(usize, usize)>, Option<(usize, usize)>),
    /// Collapsed: this many lines hidden, enter expands.
    More(usize),
    /// The parser dropped this many lines of the file (size cap).
    Cut(u32),
    Binary,
    /// Rename or mode change only.
    NoText,
}

enum Done {
    List(Result<Vec<Worktree>, String>),
    Diff {
        generation: u64,
        name: String,
        result: Result<Diff, String>,
    },
    Finish {
        what: Confirm,
        name: String,
        result: Result<String, String>,
    },
}

/// Lines a file shows before "N more lines: enter to expand".
pub const COLLAPSED_LINES: usize = 400;

pub struct ReviewView {
    pub worktrees: Vec<Worktree>,
    pub wt: usize,
    pub listing: bool,
    pub list_error: Option<String>,
    pub diff: Option<Diff>,
    /// Worktree name the diff belongs to.
    pub diff_for: Option<String>,
    pub diff_loading: bool,
    pub diff_error: Option<String>,
    pub file: usize,
    pub expanded: HashSet<usize>,
    pub split: bool,
    /// First visible diff row.
    pub scroll: usize,
    pub file_scroll: usize,
    pub mode: Mode,
    /// Last outcome: (text, is_error).
    pub message: Option<(String, bool)>,
    pub(crate) compose: TextInput,
    /// Preselect this worktree (name, label or path) once the list arrives.
    want: Option<String>,
    // Row cache for the selected file.
    rows: Vec<Row>,
    hunk_rows: Vec<usize>,
    spans: Vec<Vec<Vec<(usize, usize, lex::Tok)>>>,
    cache_key: Option<(usize, bool, bool, u64)>,
    generation: u64,
    runner: Option<Runner>,
    waker: Option<Waker>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    /// Run jobs on the calling thread (tests).
    pub inline: bool,
    /// Rows visible in the diff area last frame (page keys).
    pub(crate) page: usize,
    pub(crate) files_page: usize,
    /// Diff panel rect last frame (accessibility bounds).
    pub(crate) panel: crate::ui::Rect,
}

impl Default for ReviewView {
    fn default() -> Self {
        let (tx, rx) = channel();
        ReviewView {
            worktrees: Vec::new(),
            wt: 0,
            listing: false,
            list_error: None,
            diff: None,
            diff_for: None,
            diff_loading: false,
            diff_error: None,
            file: 0,
            expanded: HashSet::new(),
            split: false,
            scroll: 0,
            file_scroll: 0,
            mode: Mode::Browse,
            message: None,
            compose: TextInput::default(),
            want: None,
            rows: Vec::new(),
            hunk_rows: Vec::new(),
            spans: Vec::new(),
            cache_key: None,
            generation: 0,
            runner: None,
            waker: None,
            tx,
            rx,
            inline: false,
            page: 20,
            files_page: 10,
            panel: crate::ui::Rect::default(),
        }
    }
}

/// The `lb` next to this executable (also inside the macOS app bundle), else `lb` on PATH.
pub fn lb_path() -> std::path::PathBuf {
    let name = if cfg!(windows) { "lb.exe" } else { "lb" };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join(name);
        if p.is_file() {
            return p;
        }
    }
    std::path::PathBuf::from(name)
}

/// The real runner: `lb ARGS`, stdin closed, no notifications from the child.
pub fn lb_runner() -> Runner {
    Arc::new(|args: &[String]| {
        let out = std::process::Command::new(lb_path())
            .args(args)
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("running lb: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("lb failed");
            Err(diff::clean(line.trim_start_matches("error: ")))
        }
    })
}

/// The JSON error object `lb --json` prints, or the text itself.
fn json_error(s: &str) -> String {
    serde_json::from_str::<serde_json::Value>(s)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from))
        .unwrap_or_else(|| s.to_string())
}

fn parse_list(out: &str) -> Result<Vec<Worktree>, String> {
    #[derive(Deserialize)]
    struct L {
        worktrees: Vec<Worktree>,
    }
    serde_json::from_str::<L>(out)
        .map(|l| l.worktrees)
        .map_err(|e| format!("lb review: {e}"))
}

fn parse_diff(out: &str) -> Result<Diff, String> {
    #[derive(Deserialize)]
    struct D {
        diff: String,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        bytes: u64,
    }
    let d: D = serde_json::from_str(out).map_err(|e| format!("lb review: {e}"))?;
    let mut parsed = diff::parse(&d.diff, Limits::default());
    if d.truncated && parsed.truncated.is_none() {
        parsed.truncated = Some(format!("{} bytes", d.bytes));
    }
    Ok(parsed)
}

/// Message text safe to type into a pane: one line, no control characters, capped.
pub fn clean_message(s: &str) -> String {
    let one: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(4000)
        .collect();
    one.trim().to_string()
}

impl ReviewView {
    pub fn set_runner(&mut self, runner: Runner, waker: Waker) {
        self.runner = Some(runner);
        self.waker = Some(waker);
    }

    /// Opened (palette, sidebar, `review.open`): reload the list, preselecting `target`.
    pub fn open(&mut self, target: Option<String>) {
        self.mode = Mode::Browse;
        self.message = None;
        self.want = target;
        self.reload();
    }

    pub fn reload(&mut self) {
        self.listing = true;
        self.list_error = None;
        let args = vec!["--json".into(), "review".into(), "--all".into()];
        self.spawn(args, |r| Done::List(r.and_then(|s| parse_list(&s))));
    }

    fn spawn(
        &mut self,
        args: Vec<String>,
        done: impl FnOnce(Result<String, String>) -> Done + Send + 'static,
    ) {
        let Some(runner) = self.runner.clone() else {
            return;
        };
        if self.inline {
            let r = runner(&args).map_err(|e| json_error(&e));
            let _ = self.tx.send(done(r));
            return;
        }
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::Builder::new()
            .name("lb-review".into())
            .spawn(move || {
                let r = runner(&args).map_err(|e| json_error(&e));
                let _ = tx.send(done(r));
                if let Some(w) = waker {
                    w();
                }
            })
            .ok();
    }

    /// Takes finished jobs. True when something changed (redraw).
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(d) = self.rx.try_recv() {
            any = true;
            match d {
                Done::List(r) => {
                    self.listing = false;
                    match r {
                        Ok(v) => self.set_worktrees(v),
                        Err(e) => self.list_error = Some(e),
                    }
                }
                Done::Diff {
                    generation,
                    name,
                    result,
                } => {
                    if generation != self.generation {
                        continue;
                    }
                    self.diff_loading = false;
                    match result {
                        Ok(d) => {
                            self.diff = Some(d);
                            self.diff_for = Some(name);
                            self.diff_error = None;
                        }
                        Err(e) => {
                            self.diff = None;
                            self.diff_error = Some(e);
                        }
                    }
                    self.file = 0;
                    self.file_scroll = 0;
                    self.scroll = 0;
                    self.expanded.clear();
                    self.cache_key = None;
                }
                Done::Finish { what, name, result } => {
                    self.mode = Mode::Browse;
                    match result {
                        Ok(_) => {
                            let k = match what {
                                Confirm::Approve => crate::i18n::K::RvMerged,
                                _ => crate::i18n::K::RvDiscarded,
                            };
                            self.message = Some((crate::i18n::f(k, &[&name]), false));
                            self.diff = None;
                            self.diff_for = None;
                            self.reload();
                        }
                        Err(e) => {
                            self.message =
                                Some((crate::i18n::f(crate::i18n::K::RvFailed, &[&e]), true));
                        }
                    }
                }
            }
        }
        any
    }

    fn set_worktrees(&mut self, v: Vec<Worktree>) {
        let keep = self.worktrees.get(self.wt).map(|w| w.path.clone());
        self.worktrees = v;
        let want = self.want.take();
        let pick = want
            .as_deref()
            .and_then(|t| {
                self.worktrees.iter().position(|w| {
                    w.name == t
                        || w.label.as_deref() == Some(t)
                        || w.path == t
                        || w.pane.as_deref() == Some(t)
                })
            })
            .or_else(|| keep.and_then(|p| self.worktrees.iter().position(|w| w.path == p)))
            .unwrap_or(0);
        self.select_worktree(pick);
    }

    pub fn current(&self) -> Option<&Worktree> {
        self.worktrees.get(self.wt)
    }

    pub fn select_worktree(&mut self, i: usize) {
        if self.worktrees.is_empty() {
            self.wt = 0;
            self.diff = None;
            self.diff_for = None;
            return;
        }
        self.wt = i.min(self.worktrees.len() - 1);
        let name = self.worktrees[self.wt].name.clone();
        if self.diff_for.as_deref() == Some(name.as_str()) && self.diff.is_some() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.diff_loading = true;
        self.diff_error = None;
        let args = vec!["--json".into(), "review".into(), name.clone()];
        self.spawn(args, move |r| Done::Diff {
            generation,
            name,
            result: r.and_then(|s| parse_diff(&s)),
        });
    }

    /// The files of the shown diff (empty while loading).
    pub fn files(&self) -> &[diff::FileDiff] {
        self.diff.as_ref().map_or(&[], |d| d.files.as_slice())
    }

    pub fn select_file(&mut self, i: usize) {
        let n = self.files().len();
        if n == 0 {
            return;
        }
        let i = i.min(n - 1);
        if i != self.file {
            self.file = i;
            self.scroll = 0;
        }
        if self.file < self.file_scroll {
            self.file_scroll = self.file;
        } else if self.file >= self.file_scroll + self.files_page.max(1) {
            self.file_scroll = self.file + 1 - self.files_page.max(1);
        }
    }

    /// Rebuilds the rows of the selected file when the file, view or expansion changed.
    pub fn rows(&mut self) -> &[Row] {
        let expanded = self.expanded.contains(&self.file);
        let key = (self.file, self.split, expanded, self.generation);
        if self.cache_key != Some(key) {
            self.cache_key = Some(key);
            self.build_rows(expanded);
        }
        &self.rows
    }

    pub(crate) fn hunk_rows(&mut self) -> &[usize] {
        let _ = self.rows();
        &self.hunk_rows
    }

    pub(crate) fn spans(&self, h: usize, l: usize) -> &[(usize, usize, lex::Tok)] {
        self.spans
            .get(h)
            .and_then(|v| v.get(l))
            .map_or(&[], Vec::as_slice)
    }

    fn build_rows(&mut self, expanded: bool) {
        self.rows.clear();
        self.hunk_rows.clear();
        self.spans.clear();
        let Some(f) = self.diff.as_ref().and_then(|d| d.files.get(self.file)) else {
            return;
        };
        if f.binary {
            self.rows.push(Row::Binary);
            return;
        }
        if f.hunks.is_empty() && f.cut_lines == 0 {
            self.rows.push(Row::NoText);
            return;
        }
        // Syntax spans, with block-comment state carried per side.
        let lang = lex::lang_for(f.path());
        for h in &f.hunks {
            let (mut old_st, mut new_st) = (lex::State::Normal, lex::State::Normal);
            let mut v = Vec::with_capacity(h.lines.len());
            for l in &h.lines {
                let sp = match (lang, l.kind) {
                    (Some(lang), diff::LineKind::Del) => lex::spans(lang, &l.text, &mut old_st),
                    (Some(lang), diff::LineKind::Add) => lex::spans(lang, &l.text, &mut new_st),
                    (Some(lang), diff::LineKind::Context) => {
                        let s = lex::spans(lang, &l.text, &mut new_st);
                        old_st = new_st;
                        s
                    }
                    _ => vec![(0, l.text.len(), lex::Tok::Plain)],
                };
                v.push(sp);
            }
            self.spans.push(v);
        }
        let mut budget = if expanded {
            usize::MAX
        } else {
            COLLAPSED_LINES
        };
        let total = f.line_count();
        let mut shown = 0usize;
        'hunks: for (hi, h) in f.hunks.iter().enumerate() {
            self.hunk_rows.push(self.rows.len());
            self.rows.push(Row::Hunk(hi));
            if self.split {
                let mut i = 0;
                while i < h.lines.len() {
                    if budget == 0 {
                        break 'hunks;
                    }
                    let l = &h.lines[i];
                    match l.kind {
                        diff::LineKind::Del | diff::LineKind::Add => {
                            // A run of deletions, then additions: pair them up side by side.
                            let mut dels = Vec::new();
                            while i < h.lines.len() && h.lines[i].kind == diff::LineKind::Del {
                                dels.push(i);
                                i += 1;
                            }
                            let mut adds = Vec::new();
                            while i < h.lines.len() && h.lines[i].kind == diff::LineKind::Add {
                                adds.push(i);
                                i += 1;
                            }
                            for k in 0..dels.len().max(adds.len()) {
                                self.rows.push(Row::Pair(
                                    dels.get(k).map(|&x| (hi, x)),
                                    adds.get(k).map(|&x| (hi, x)),
                                ));
                            }
                            let n = dels.len() + adds.len();
                            shown += n;
                            budget = budget.saturating_sub(n);
                        }
                        diff::LineKind::Context => {
                            self.rows.push(Row::Pair(Some((hi, i)), Some((hi, i))));
                            shown += 1;
                            budget -= 1;
                            i += 1;
                        }
                        diff::LineKind::NoNewline => {
                            shown += 1;
                            i += 1;
                        }
                    }
                }
            } else {
                for li in 0..h.lines.len() {
                    if budget == 0 {
                        break 'hunks;
                    }
                    self.rows.push(Row::Line(hi, li));
                    shown += 1;
                    budget -= 1;
                }
            }
        }
        if shown < total {
            self.rows.push(Row::More(total - shown));
        }
        if f.cut_lines > 0 {
            self.rows.push(Row::Cut(f.cut_lines));
        }
    }

    /// n / p: the next or previous hunk, moving on to the neighbouring file at either end.
    pub fn step_hunk(&mut self, forward: bool) {
        let cur = self.scroll;
        let hr = self.hunk_rows().to_vec();
        if forward {
            if let Some(&r) = hr.iter().find(|&&r| r > cur) {
                self.scroll = r;
            } else if self.file + 1 < self.files().len() {
                self.select_file(self.file + 1);
                self.scroll = 0;
            }
        } else if let Some(&r) = hr.iter().rev().find(|&&r| r < cur) {
            self.scroll = r;
        } else if self.file > 0 {
            self.select_file(self.file - 1);
            let last = self.hunk_rows().last().copied().unwrap_or(0);
            self.scroll = last;
        }
    }

    /// The hunk the view is at (the last hunk header at or above the top row), rebuilding the
    /// rows first. Tests only: drawing uses [`Self::cached_hunk`].
    #[cfg(test)]
    pub fn current_hunk(&mut self) -> Option<usize> {
        let cur = self.scroll;
        let hr = self.hunk_rows();
        if hr.is_empty() {
            return None;
        }
        Some(hr.iter().rposition(|&r| r <= cur).unwrap_or(0))
    }

    /// The hunk the view is at (the last hunk header at or above the top row), from the rows
    /// built last frame (no rebuild; `&self`).
    pub fn cached_hunk(&self) -> Option<usize> {
        let hr = &self.hunk_rows;
        if hr.is_empty() {
            return None;
        }
        Some(hr.iter().rposition(|&r| r <= self.scroll).unwrap_or(0))
    }

    pub fn toggle_expand(&mut self) {
        if !self.expanded.remove(&self.file) {
            self.expanded.insert(self.file);
        }
    }

    /// The agent pane of the current worktree in `st`: a pane whose lineage names the
    /// worktree's path, else the recorded pane id if that pane is still there.
    pub fn agent_pane(&self, st: &AppState) -> Option<(String, String)> {
        let w = self.current()?;
        for (sid, sv) in &st.servers {
            for p in sv.panes.values() {
                if p.lineage
                    .as_ref()
                    .and_then(|l| l.worktree.as_ref())
                    .is_some_and(|wt| wt.path == w.path)
                {
                    return Some((sid.clone(), p.id.clone()));
                }
            }
        }
        let id = w.pane.as_deref()?;
        let sv = st.servers.get(crate::app::LOCAL)?;
        sv.panes
            .contains_key(id)
            .then(|| (sv.id.clone(), id.to_string()))
    }

    /// Opens the confirmation for `what` (never runs anything by itself).
    pub fn ask(&mut self, what: Confirm) {
        if self.current().is_some() && self.mode == Mode::Browse {
            self.mode = Mode::Confirm(what);
        }
    }

    /// Request changes: open the message field (Browse only).
    pub fn compose(&mut self) {
        if self.current().is_some() && self.mode == Mode::Browse {
            self.compose.clear();
            self.mode = Mode::Compose;
        }
    }

    /// The compose field was submitted: confirm sending to the agent pane.
    pub fn submit_compose(&mut self, st: &AppState) {
        let text = clean_message(&self.compose.text);
        if text.is_empty() {
            return;
        }
        match self.agent_pane(st) {
            Some((server, pane)) => self.mode = Mode::Confirm(Confirm::Send { server, pane, text }),
            None => {
                self.mode = Mode::Browse;
                self.message = Some((crate::i18n::t(crate::i18n::K::RvNoPane).into(), true));
            }
        }
    }

    pub fn cancel(&mut self) {
        if matches!(self.mode, Mode::Confirm(_) | Mode::Compose) {
            self.mode = Mode::Browse;
        }
    }

    /// The `lb` arguments a confirmed approve/discard runs (None for Send).
    pub fn finish_args(&self, what: &Confirm) -> Option<Vec<String>> {
        let w = self.current()?;
        let mut a: Vec<String> = vec![
            "--json".into(),
            "agent".into(),
            "finish".into(),
            w.name.clone(),
        ];
        match what {
            Confirm::Approve => {
                a.push("--merge".into());
                if w.dirty > 0 {
                    a.push("--commit".into());
                }
            }
            Confirm::Discard => {
                a.push("--discard".into());
                a.push("--force".into());
            }
            Confirm::Send { .. } => return None,
        }
        Some(a)
    }

    /// The user confirmed the open dialog: run it. Returns intents for the app (Send).
    pub fn confirm(&mut self, out: &mut Vec<Intent>) {
        let Mode::Confirm(what) = self.mode.clone() else {
            return;
        };
        match &what {
            Confirm::Send { server, pane, text } => {
                let mut data = text.clone();
                data.push('\r');
                out.push(Intent::Call {
                    server: server.clone(),
                    method: "pane.input".into(),
                    params: serde_json::json!({ "target": pane, "data": data }),
                });
                let who = self
                    .current()
                    .map_or(pane.as_str(), Worktree::title)
                    .to_string();
                self.message = Some((crate::i18n::f(crate::i18n::K::RvSent, &[&who]), false));
                self.mode = Mode::Browse;
            }
            Confirm::Approve | Confirm::Discard => {
                let Some(args) = self.finish_args(&what) else {
                    self.mode = Mode::Browse;
                    return;
                };
                let name = self.current().map(|w| w.name.clone()).unwrap_or_default();
                self.mode = Mode::Busy;
                self.spawn(args, move |r| Done::Finish {
                    what,
                    name,
                    result: r,
                });
            }
        }
    }
}
