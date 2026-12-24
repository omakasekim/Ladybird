//! Review overlay (v0.5, review): what parallel agents changed in their worktrees, without
//! leaving Ladybird. A full-workspace overlay with the changed files on the left and the diff on
//! the right, plus approve (merge), request changes (a message to the agent's pane) and discard.
//!
//! - The diff (`code.rs`, `rows.rs`) is monospace with syntax colours (`lex.rs`), marks the
//!   words that changed (`intra.rs`), goes side by side when there is room, scrolls sideways for
//!   long lines and can show more unchanged lines around the changes. Colours and changed words
//!   are worked out only for lines that come into view, so a huge diff opens at once.
//! - Data comes from `lb review --json` (worktree list) and `lb review NAME --json` (the diff),
//!   run off the UI thread; more context for a file is `lb review NAME --context N --file PATH`.
//!   All git work, path checks and the hardened git environment live in
//!   lb-cli (`review.rs`); the GUI never runs git or reads worktree files itself.
//! - A fleet on a remote server is reviewed through its connection instead (`source.rs`).
//! - Actions go through a confirmation step every time: a key or click only opens the dialog,
//!   and only Enter/the confirm button in it runs `lb agent finish NAME --merge` (or
//!   `--discard --force`), or sends the message. Tested in `tests.rs`.
//! - Keys: j/k (↓/↑) files, n/p changes, enter expands a long file, x more context (X the whole
//!   file), s unified/split, h/l (←/→) sideways, f file list, [ ] worktrees, a approve, r request
//!   changes, d discard, R reload, esc close.

pub mod a11y;
pub(crate) mod code;
pub mod diff;
mod intra;
pub mod lex;
mod rows;
pub mod source;
mod view;

#[cfg(test)]
use rows::COLLAPSED_LINES;

#[cfg(test)]
mod tests;

use crate::chrome::dialogs::Buttons;
use crate::chrome::widgets::TextInput;
use crate::model::{AppState, Intent};
use diff::Diff;
use serde::Deserialize;
use source::{Job, Remote, Request};
use std::collections::{HashMap, HashSet};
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
    /// One file again, with other context (an index into [`CONTEXT`]).
    Context {
        generation: u64,
        file: usize,
        level: usize,
        result: Result<Diff, String>,
    },
    Finish {
        what: Confirm,
        name: String,
        /// Words for an outcome that is not the usual one.
        result: Result<Option<String>, String>,
    },
}

/// Unchanged lines around each change, step by step: git's default, then more, then the file.
pub const CONTEXT: [u32; 4] = [3, 20, 100, 10_000_000];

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
    /// Side by side this frame: the reader's choice, else whether there is room.
    pub split: bool,
    /// The reader's choice of view (`s`), if any.
    pub layout: Option<bool>,
    /// The reader's choice to show or hide the file list (`f`), if any.
    pub show_files: Option<bool>,
    /// The file list was drawn last frame.
    files_shown: bool,
    /// First visible diff row, and how many pixels of it are scrolled away.
    pub scroll: usize,
    scroll_px: f32,
    /// First visible code column, and the part of a column a sideways swipe has left over.
    pub hscroll: usize,
    wheel_x: f32,
    pub file_scroll: usize,
    /// How much context a file shows (an index into [`CONTEXT`]), when not the least.
    context: HashMap<usize, usize>,
    /// The file more context is being fetched for.
    context_loading: Option<usize>,
    pub mode: Mode,
    /// Where the keyboard is in a question.
    buttons: Buttons,
    /// Last outcome: (text, is_error).
    pub message: Option<(String, bool)>,
    pub(crate) compose: TextInput,
    /// Preselect this worktree (name, label or path) once the list arrives.
    want: Option<String>,
    /// Rows of the selected file.
    cache: rows::Rows,
    cache_key: Option<(usize, bool, bool, u64)>,
    palette: Option<code::Palette>,
    /// Counts replacements of the diff or a file in it.
    revision: u64,
    /// The newest diff request; answers to older ones are dropped.
    generation: u64,
    /// Fetch the diff again even if the worktree stays the same.
    stale: bool,
    /// The fleet on another server that is reviewed, instead of the worktrees of this machine.
    remote: Option<Remote>,
    /// Counts changes of `remote`: outcomes of the source before are dropped.
    epoch: u64,
    /// Requests to that server that were not sent yet, and those without an answer.
    requests: Vec<Request>,
    waiting: HashMap<u64, Job>,
    next_id: u64,
    runner: Option<Runner>,
    waker: Option<Waker>,
    tx: Sender<(u64, Done)>,
    rx: Receiver<(u64, Done)>,
    /// Run jobs on the calling thread (tests).
    pub inline: bool,
    /// Rows visible in the diff area last frame (page keys).
    pub(crate) page: usize,
    /// Code columns visible last frame.
    pub(crate) page_cols: usize,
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
            layout: None,
            show_files: None,
            files_shown: false,
            scroll: 0,
            scroll_px: 0.0,
            hscroll: 0,
            wheel_x: 0.0,
            file_scroll: 0,
            context: HashMap::new(),
            context_loading: None,
            mode: Mode::Browse,
            buttons: Buttons::default(),
            message: None,
            compose: TextInput::default(),
            want: None,
            cache: rows::Rows::default(),
            cache_key: None,
            palette: None,
            revision: 0,
            generation: 0,
            stale: false,
            remote: None,
            epoch: 0,
            requests: Vec::new(),
            waiting: HashMap::new(),
            next_id: 0,
            runner: None,
            waker: None,
            tx,
            rx,
            inline: false,
            page: 20,
            page_cols: 80,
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
    /// Letters are commands: everywhere but in the message.
    pub fn takes_letters(&self) -> bool {
        self.mode != Mode::Compose
    }

    pub fn set_runner(&mut self, runner: Runner, waker: Waker) {
        self.runner = Some(runner);
        self.waker = Some(waker);
    }

    /// Opened (palette, sidebar, `review.open`): reload the list, preselecting `target`.
    pub fn open(&mut self, target: Option<String>) {
        self.open_from(None, target);
    }

    /// The same for a fleet on another server; `target` is an attempt.
    pub fn open_from(&mut self, remote: Option<Remote>, target: Option<String>) {
        self.set_source(remote);
        self.mode = Mode::Browse;
        self.message = None;
        self.want = target;
        self.reload();
    }

    /// Fetches the list and the shown diff again; the reader's place is kept.
    pub fn reload(&mut self) {
        self.listing = true;
        self.stale = true;
        self.list_error = None;
        self.start(Job::List);
    }

    /// Takes finished jobs. True when something changed (redraw).
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok((epoch, d)) = self.rx.try_recv() {
            if epoch != self.epoch {
                continue;
            }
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
                    self.context_loading = None;
                    // The same worktree again (reload): stay at the same file and line.
                    let again = self.diff_for.as_deref() == Some(name.as_str());
                    let keep = if again && self.diff.is_some() {
                        let at = self.anchor();
                        let path = self.files().get(self.file).map(|f| f.path().to_string());
                        path.map(|p| (p, at))
                    } else {
                        None
                    };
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
                    self.jump_to_top();
                    self.expanded.clear();
                    self.context.clear();
                    self.revision += 1;
                    if let Some((path, at)) = keep
                        && let Some(i) = self.files().iter().position(|f| f.path() == path)
                    {
                        self.select_file(i);
                        if let Some(a) = at {
                            self.restore(a);
                        }
                    }
                }
                Done::Context {
                    generation,
                    file,
                    level,
                    result,
                } => {
                    if generation == self.generation {
                        self.context_loading = None;
                        self.context_arrived(file, level, result);
                    }
                }
                Done::Finish { what, name, result } => {
                    self.mode = Mode::Browse;
                    match result {
                        Ok(note) => {
                            let k = match what {
                                Confirm::Approve => crate::i18n::K::RvMerged,
                                _ => crate::i18n::K::RvDiscarded,
                            };
                            let said = note.unwrap_or_else(|| crate::i18n::f(k, &[&name]));
                            self.message = Some((said, false));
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
        let stale = std::mem::take(&mut self.stale);
        if !stale && self.diff_for.as_deref() == Some(name.as_str()) && self.diff.is_some() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.diff_loading = true;
        self.diff_error = None;
        self.start(Job::Diff { generation, name });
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
            self.jump_to_top();
        }
        if self.file < self.file_scroll {
            self.file_scroll = self.file;
        } else if self.file >= self.file_scroll + self.files_page.max(1) {
            self.file_scroll = self.file + 1 - self.files_page.max(1);
        }
    }

    fn jump_to_top(&mut self) {
        self.scroll = 0;
        self.scroll_px = 0.0;
        self.hscroll = 0;
        self.wheel_x = 0.0;
    }

    /// `x`: the next step of [`CONTEXT`] for the selected file, back to the least after the
    /// whole file. `X` (`all`): straight to the whole file, or back.
    pub fn more_context(&mut self, all: bool) {
        let Some(f) = self.files().get(self.file) else {
            return;
        };
        if !f.has_context() || self.context_loading.is_some() || self.diff_loading {
            return;
        }
        // Both names, so a rename stays one.
        let mut paths = vec![f.path().to_string()];
        paths.extend(f.old_path.clone().filter(|p| *p != paths[0]));
        let Some(name) = self.diff_for.clone() else {
            return;
        };
        let now = self.context.get(&self.file).copied().unwrap_or(0);
        let last = CONTEXT.len() - 1;
        let level = match (now == last, all) {
            (true, _) => 0,
            (false, true) => last,
            (false, false) => now + 1,
        };
        self.context_loading = Some(self.file);
        self.message = None;
        self.start(Job::Context {
            generation: self.generation,
            name,
            file: self.file,
            level,
            paths,
        });
    }

    /// Puts the file with its new context in place of the old one. An answer that is cut short
    /// is refused: expanding must never hide a change.
    fn context_arrived(&mut self, file: usize, level: usize, result: Result<Diff, String>) {
        use crate::i18n::{K, f, t};
        let d = match result {
            Ok(d) => d,
            Err(e) => {
                self.message = Some((f(K::RvFailed, &[&e]), true));
                return;
            }
        };
        let Some(old) = self.files().get(file) else {
            return;
        };
        let cut = d.truncated.is_some() || d.cut_lines > u64::from(old.cut_lines);
        let path = old.path().to_string();
        let Some(new) = d.files.into_iter().find(|f| f.path() == path) else {
            self.message = Some((t(K::RvContextGone).into(), true));
            return;
        };
        if cut {
            self.message = Some((t(K::RvContextBig).into(), true));
            return;
        }
        let at = (file == self.file).then(|| self.anchor()).flatten();
        if let Some(slot) = self.diff.as_mut().and_then(|d| d.files.get_mut(file)) {
            *slot = new;
        }
        self.context.insert(file, level);
        if level == CONTEXT.len() - 1 {
            // The whole file was asked for: no second step to see it.
            self.expanded.insert(file);
        }
        self.revision += 1;
        if let Some(a) = at {
            self.restore(a);
        }
    }

    pub fn toggle_expand(&mut self) {
        self.keeping_place(|v| {
            if !v.expanded.remove(&v.file) {
                v.expanded.insert(v.file);
            }
        });
    }

    /// The agent pane of the current worktree in `st`: a pane whose lineage names the
    /// worktree's path, else the recorded pane id if that pane is still there. Only on the
    /// server whose worktrees these are: another one can have the same paths.
    pub fn agent_pane(&self, st: &AppState) -> Option<(String, String)> {
        let w = self.current()?;
        let server = match &self.remote {
            Some(r) => r.server.as_str(),
            None => crate::app::LOCAL,
        };
        let sv = st.servers.get(server)?;
        let here = |p: &&lb_proto::model::Pane| {
            let wt = p.lineage.as_ref().and_then(|l| l.worktree.as_ref());
            wt.is_some_and(|wt| wt.path == w.path)
        };
        let known = || sv.panes.get(w.pane.as_deref()?);
        let p = match &self.remote {
            // The server says itself which pane it is.
            Some(_) => known(),
            None => sv.panes.values().find(here).or_else(known),
        }?;
        Some((sv.id.clone(), p.id.clone()))
    }

    /// Opens the confirmation for `what` (never runs anything by itself).
    pub fn ask(&mut self, what: Confirm) {
        if self.current().is_some() && self.mode == Mode::Browse {
            // What is thrown away does not come back: Enter alone does not do it.
            self.buttons = Buttons::new(what != Confirm::Discard);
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
            Some((server, pane)) => {
                self.buttons = Buttons::new(true);
                self.mode = Mode::Confirm(Confirm::Send { server, pane, text });
            }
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
                let (name, dirty) = self
                    .current()
                    .map(|w| (w.name.clone(), w.dirty > 0))
                    .unwrap_or_default();
                self.mode = Mode::Busy;
                self.start(Job::Finish {
                    what,
                    name,
                    args,
                    dirty,
                });
            }
        }
    }
}
