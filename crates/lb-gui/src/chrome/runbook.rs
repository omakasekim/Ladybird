//! Runbook side panel (v0.5, runbooks): the steps of a Markdown runbook that `lb runbook
//! --step FILE` runs in a split, with each step's state from the `.runbook.json` sidecar.
//!
//! - `runbook.open` (app/runbook.rs) lists runbooks near the focused pane ([`find`]), lets the
//!   user pick one, splits the pane below running [`runner_argv`] under a unique label
//!   ([`unique_label`]) and calls [`RunbookPanel::open`].
//! - The panel docks on the right of the workspace ([`RunbookPanel::carve`]). While it is open
//!   it re-reads the sidecar every [`POLL_SECS`] (no polling when closed, nor once the run has
//!   finished). It reads only a sidecar written after the run started, so the last run's
//!   results never show as this one's.
//! - With the panel focused: Enter sends "\n" to the runner (runs the next step), `s` skips,
//!   `q` stops, Escape closes. Before the runner has written its sidecar (it is still asking
//!   about trust or variables in the terminal), Enter focuses the runner pane instead.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use accesskit::{Node, NodeId, Rect as AxRect, Role};
use lb_common::runbook::{self as rb, Runbook, Sidecar, StepState};
use serde_json::json;

use super::Ctx;
use super::style::*;
use super::widgets;
use crate::i18n::{self, K};
use crate::model::Intent;
use crate::theme::{contrast, mix};
use crate::ui::{Icon, Key, Rect, Rgba, Weight};

/// Panel width (logical px).
pub const RUNBOOK_W: f32 = 288.0;
/// Sidecar poll interval while the panel is open and the run is going.
pub const POLL_SECS: f64 = 0.5;
/// Request-id prefix of the runbook picker (answered locally, never by a server).
pub const REQ: &str = "lb.runbook.";
/// Directories searched for runbooks, relative to the pane's cwd.
pub const SUBDIRS: &[&str] = &["", "runbooks", "docs/runbooks"];
/// Most `.md` files read while looking for runbooks.
pub const MAX_SCANNED: usize = 200;
/// Most runbooks offered.
pub const MAX_FOUND: usize = 50;

const HEAD_H: f32 = 56.0;
const ROW_H: f32 = 30.0;
const PAD: f32 = 12.0;
const CLOSE: f32 = 24.0;
/// Least room worth starting a step's command in.
const COMMAND_MIN_W: f32 = 56.0;

/// What the panel follows: the runbook file and the pane that runs it.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub server: String,
    /// Label of the runner pane (`pane.input` resolves it).
    pub label: String,
    /// The runbook, absolute.
    pub file: PathBuf,
    /// `$LADYBIRD_HOME` (fallback sidecar place).
    pub home: PathBuf,
    /// Unix seconds when the run was started; older sidecars are ignored.
    pub started: f64,
}

/// One step as the panel shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub index: usize,
    pub name: String,
    /// First line of the step's script, as written (variables not filled in).
    pub command: String,
    pub state: StepState,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
}

/// The rows of a runbook before anything ran.
pub fn rows_of(book: &Runbook) -> Vec<Row> {
    book.steps
        .iter()
        .map(|s| Row {
            index: s.index,
            name: s.name.clone(),
            command: first_command(&s.script),
            state: if s.skip {
                StepState::Skipped
            } else {
                StepState::Pending
            },
            exit_code: None,
            duration_ms: None,
        })
        .collect()
}

/// The first line of a script that is neither blank nor a comment.
fn first_command(script: &str) -> String {
    script
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(crate::model::sanitize_command)
        .unwrap_or_default()
}

/// Copies the sidecar's step results onto `rows` (matched by step number).
pub fn apply_sidecar(rows: &mut [Row], sc: &Sidecar) {
    for r in rows.iter_mut() {
        if let Some(s) = sc.steps.iter().find(|s| s.index == r.index) {
            r.state = s.state;
            r.exit_code = s.exit_code;
            r.duration_ms = s.duration_ms;
        }
    }
}

/// "running", "exit 1 · 2.4 s", "0.4 s", "skipped" (localized).
pub fn status_text(r: &Row) -> String {
    let dur = r.duration_ms.map(crate::term::blocks_ui::fmt_duration);
    match r.state {
        StepState::Pending => i18n::t(K::RbPending).to_owned(),
        StepState::Running => i18n::t(K::BlockRunning).to_owned(),
        StepState::Skipped => i18n::t(K::RbSkipped).to_owned(),
        StepState::Ok => dur.unwrap_or_else(|| i18n::t(K::RbOk).to_owned()),
        StepState::Failed => {
            let mut s = match r.exit_code {
                Some(c) => i18n::f(K::BlockExit, &[&c.to_string()]),
                None => i18n::t(K::RbFailed).to_owned(),
            };
            if let Some(d) = dur {
                s.push_str(" · ");
                s.push_str(&d);
            }
            s
        }
    }
}

/// `c` mixed toward `text` until it reads on `bg` (WCAG AA, 4.5:1).
pub fn readable(c: Rgba, bg: Rgba, text: Rgba) -> Rgba {
    let mut out = c;
    let mut t = 0.0;
    while contrast(out, bg) < crate::theme::contrast::MIN_TEXT && t < 1.0 {
        t += 0.1;
        out = mix(c, text, t);
    }
    out
}

/// A label no pane of `existing` has: `runbook-runner`, `runbook-runner-2`, ... (the CLI's
/// step pane is `runbook-<file name>`).
pub fn unique_label<'a>(existing: impl IntoIterator<Item = &'a str>) -> String {
    let taken: Vec<&str> = existing.into_iter().collect();
    let mut n = 1;
    loop {
        let l = if n == 1 {
            "runbook-runner".to_string()
        } else {
            format!("runbook-runner-{n}")
        };
        if !taken.contains(&l.as_str()) {
            return l;
        }
        n += 1;
    }
}

/// `lb runbook --step FILE`, with the `lb` next to this executable when there is one.
pub fn runner_argv(file: &Path) -> Vec<String> {
    let lb = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("lb")))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "lb".into());
    vec![
        lb,
        "runbook".into(),
        "--step".into(),
        file.to_string_lossy().into_owned(),
    ]
}

/// Runbooks (`*.md` with at least one step that runs) in `cwd` and its `runbooks/` and
/// `docs/runbooks/`, as (path, title or file name), sorted by path. Reads at most
/// [`MAX_SCANNED`] files and returns at most [`MAX_FOUND`].
pub fn find(cwd: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut scanned = 0;
    for sub in SUBDIRS {
        let dir = if sub.is_empty() {
            cwd.to_path_buf()
        } else {
            cwd.join(sub)
        };
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("md")) && p.is_file())
            .collect();
        files.sort();
        for p in files {
            if scanned >= MAX_SCANNED || out.len() >= MAX_FOUND {
                return out;
            }
            scanned += 1;
            if std::fs::metadata(&p).map_or(true, |m| m.len() as usize > rb::MAX_BYTES) {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&p) else {
                continue;
            };
            let Ok(book) = rb::parse(&src) else { continue };
            if !book.steps.iter().any(|s| !s.skip) {
                continue;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            out.push((p, book.title.unwrap_or(name)));
        }
    }
    out
}

/// The picker label of a found runbook: "Title · runbooks/deploy.md".
pub fn pick_label(cwd: &Path, path: &Path, title: &str) -> String {
    let rel = path.strip_prefix(cwd).unwrap_or(path);
    format!("{title} · {}", rel.display())
}

/// What assistive tech gets for the open panel.
#[derive(Clone, Debug, PartialEq)]
pub struct RunbookSnap {
    pub title: String,
    /// "1. build" with the status as description.
    pub rows: Vec<(String, String)>,
    /// The running row, if any.
    pub running: Option<usize>,
    pub focused: bool,
    /// Logical px.
    pub panel: Rect,
}

/// The panel's accessibility nodes: a list of steps. Returns the list id and, when the panel
/// has the keyboard, the node to focus (the running step, else the list).
pub fn a11y_nodes(
    snap: &RunbookSnap,
    scale: f32,
    nodes: &mut Vec<(NodeId, Node)>,
) -> (NodeId, Option<NodeId>) {
    let list_id = crate::a11y::tree::id_of(&["runbook", "list"]);
    let mut list = Node::new(Role::List);
    list.set_label(i18n::f(K::AxRunbook, &[&snap.title]));
    let r = snap.panel;
    let s = f64::from(scale);
    list.set_bounds(AxRect {
        x0: f64::from(r.x) * s,
        y0: f64::from(r.y) * s,
        x1: f64::from(r.x + r.w) * s,
        y1: f64::from(r.y + r.h) * s,
    });
    let mut focus = snap.focused.then_some(list_id);
    for (i, (label, status)) in snap.rows.iter().enumerate() {
        let id = crate::a11y::tree::id_of(&["runbook", "row", &i.to_string()]);
        let mut n = Node::new(Role::ListItem);
        n.set_label(label.as_str());
        n.set_description(status.as_str());
        if snap.running == Some(i) {
            n.set_selected(true);
            if snap.focused {
                focus = Some(id);
            }
        }
        list.push_child(id);
        nodes.push((id, n));
    }
    nodes.push((list_id, list));
    (list_id, focus)
}

struct View {
    run: Run,
    title: String,
    rows: Vec<Row>,
    /// A sidecar of this run was seen (the runner is past its trust and variable prompts).
    live: bool,
    /// The run ended (no more polling).
    finished: bool,
    /// `Input::time` of the last sidecar read.
    last_poll: Option<f64>,
    /// First visible row.
    top: usize,
    /// The running row last frame (scrolled into view when it moves).
    last_running: Option<usize>,
}

#[derive(Default)]
pub struct RunbookPanel {
    view: Option<View>,
    focused: bool,
    rect: Option<Rect>,
    /// Picker choices of `runbook.open` (label, path), while the picker is up.
    pub choices: Vec<(String, PathBuf)>,
    /// Sidecar reads so far (tests check that a closed panel does not poll).
    pub polls: u64,
}

impl RunbookPanel {
    /// Shows `book` run by `run`, with the keyboard.
    pub fn open(&mut self, run: Run, book: &Runbook) {
        let title = book.title.clone().unwrap_or_else(|| {
            run.file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        self.view = Some(View {
            run,
            title,
            rows: rows_of(book),
            live: false,
            finished: false,
            last_poll: None,
            top: 0,
            last_running: None,
        });
        self.focused = true;
    }

    pub fn close(&mut self) {
        self.view = None;
        self.focused = false;
        self.rect = None;
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.view.is_some()
    }

    /// Whether the panel takes the keyboard.
    pub fn focused(&self) -> bool {
        self.focused && self.view.is_some()
    }

    /// A pane got the click (the core calls this): keys go back to the terminal.
    pub fn blur(&mut self) {
        self.focused = false;
    }

    pub fn rect(&self) -> Option<Rect> {
        self.rect
    }

    #[cfg(test)]
    pub fn rows(&self) -> &[Row] {
        self.view.as_ref().map_or(&[], |v| &v.rows)
    }

    /// Takes the panel's strip off the right of `workspace` while it is open (and the window
    /// is wide enough).
    pub fn carve(&mut self, workspace: &mut Rect) {
        self.rect = None;
        if self.view.is_none() || workspace.w < RUNBOOK_W * 2.0 {
            return;
        }
        let (panel, rest) = workspace.take_right(RUNBOOK_W);
        self.rect = Some(panel);
        *workspace = rest;
    }

    /// Applies a sidecar read for this run (ignored when it predates the run).
    pub fn apply(&mut self, sc: &Sidecar) {
        let Some(v) = &mut self.view else { return };
        if sc.started_at + 2.0 < v.run.started {
            return;
        }
        apply_sidecar(&mut v.rows, sc);
        v.live = true;
        v.finished = sc.finished_at.is_some() || sc.state != "running";
    }

    /// Re-reads the sidecar when [`POLL_SECS`] passed since the last read.
    fn poll(&mut self, now: f64) {
        let Some(v) = &mut self.view else { return };
        if v.finished || v.last_poll.is_some_and(|t| now - t < POLL_SECS) {
            return;
        }
        v.last_poll = Some(now);
        self.polls += 1;
        if let Some(sc) = rb::load_sidecar(&v.run.home, &v.run.file) {
            self.apply(&sc);
        }
    }

    pub fn a11y_view(&self) -> Option<RunbookSnap> {
        let v = self.view.as_ref()?;
        let panel = self.rect?;
        Some(RunbookSnap {
            title: v.title.clone(),
            rows: v
                .rows
                .iter()
                .map(|r| (format!("{}. {}", r.index, r.name), status_text(r)))
                .collect(),
            running: v.rows.iter().position(|r| r.state == StepState::Running),
            focused: self.focused,
            panel,
        })
    }

    fn send(cx: &mut Ctx, run: &Run, data: &str) {
        cx.out.push(Intent::Call {
            server: run.server.clone(),
            method: "pane.input".into(),
            params: json!({ "target": run.label, "data": data }),
        });
    }

    /// Keyboard: Enter / s / q to the runner, Escape closes. Returns false when it closed.
    fn keys(&mut self, cx: &mut Ctx) -> bool {
        if !(cx.keys && self.focused) {
            return true;
        }
        if cx.input.keys.contains(&Key::Escape) {
            self.close();
            cx.out.push(Intent::Redraw);
            return false;
        }
        let Some(v) = &self.view else { return true };
        let enter = cx.input.keys.contains(&Key::Enter);
        let typed = cx.input.text.trim().to_ascii_lowercase();
        if !v.live {
            // Still at the trust or variable prompt: let the user answer in the terminal.
            if enter {
                let pane = cx.state.servers.get(&v.run.server).and_then(|sv| {
                    let id = sv
                        .panes
                        .values()
                        .find(|p| p.label.as_deref() == Some(v.run.label.as_str()))?
                        .id
                        .clone();
                    super::data::focus_pane(sv, &id)
                });
                if let Some(f) = pane {
                    cx.out.push(Intent::Focus(f));
                    self.focused = false;
                }
            }
            return true;
        }
        if v.finished {
            return true;
        }
        let run = v.run.clone();
        if enter {
            Self::send(cx, &run, "\n");
        } else if typed == "s" {
            Self::send(cx, &run, "s\n");
        } else if typed == "q" {
            Self::send(cx, &run, "q\n");
        }
        true
    }

    pub fn draw(&mut self, cx: &mut Ctx) {
        let Some(area) = self.rect else { return };
        self.poll(cx.input.time);
        if self.view.as_ref().is_some_and(|v| !v.finished) {
            cx.want_redraw_in(POLL_SECS as f32);
        }
        if !self.keys(cx) {
            return;
        }
        if cx.input.clicked && area.contains(cx.input.mouse) {
            self.focused = true;
        }
        let focused = self.focused;
        let Some(v) = &mut self.view else { return };
        let t = cx.t;

        cx.p.rect(area, 0.0, t.sidebar);
        cx.p.rect(Rect::new(area.x, area.y, HAIRLINE, area.h), 0.0, t.hairline);
        if focused {
            cx.p.rect(
                Rect::new(area.x + HAIRLINE, area.y, 2.0, area.h),
                0.0,
                t.focus_ring,
            );
        }
        let inner = Rect::new(area.x + HAIRLINE, area.y, area.w - HAIRLINE, area.h);
        let (head, body) = inner.take_top(HEAD_H);

        // Header: title, close button, key hint.
        let close = Rect::new(head.right() - PAD - CLOSE + 4.0, head.y + 8.0, CLOSE, CLOSE);
        let mut closed = false;
        if widgets::icon_button(cx.p, cx.input, close, Icon::Close, t.text_muted, t) {
            closed = true;
        }
        let lh = cx.m.line_h(cx.p, FONT, Weight::Medium);
        cx.m.draw_fit(
            cx.p,
            head.x + PAD,
            (close.y + (CLOSE - lh) * 0.5).round(),
            &v.title,
            FONT,
            Weight::Medium,
            t.text,
            close.x - head.x - PAD - 4.0,
        );
        let hint = if v.finished {
            i18n::t(K::RbFinished)
        } else {
            i18n::t(K::RbHint)
        };
        let sh = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
        cx.m.draw_fit(
            cx.p,
            head.x + PAD,
            head.bottom() - sh - 8.0,
            hint,
            FONT_XS,
            Weight::Regular,
            t.text_faint,
            head.w - 2.0 * PAD,
        );
        cx.p.rect(
            Rect::new(head.x, head.bottom() - HAIRLINE, head.w, HAIRLINE),
            0.0,
            t.hairline,
        );

        // Rows.
        let list = body.inset(0.0, 4.0);
        let visible = ((list.h / ROW_H).floor() as usize).max(1);
        let len = v.rows.len();
        if cx.input.scroll != 0.0 && area.contains(cx.input.mouse) {
            let d = (wheel_px(cx.input.scroll) / ROW_H).round() as isize;
            v.top = (v.top as isize + d).max(0) as usize;
        }
        let running = v.rows.iter().position(|r| r.state == StepState::Running);
        if running != v.last_running {
            if let Some(i) = running
                && (i < v.top || i >= v.top + visible)
            {
                v.top = i.saturating_sub(visible / 2);
            }
            v.last_running = running;
        }
        v.top = v.top.min(len.saturating_sub(visible));
        let failed_c = readable(t.failed, t.sidebar, t.text);
        let rl = cx.m.line_h(cx.p, FONT_SM, Weight::Regular);
        // Step numbers right-aligned in one column, so the names line up ("1." is narrower
        // than "2." in the UI font).
        let mut num = String::new();
        let mut num_col: f32 = 0.0;
        for r in v.rows.iter().skip(v.top).take(visible) {
            num.clear();
            let _ = write!(num, "{}.", r.index);
            num_col = num_col.max(cx.m.width(cx.p, &num, FONT_SM, Weight::Regular));
        }
        cx.p.push_clip(list);
        for (i, r) in v.rows.iter().enumerate().skip(v.top).take(visible) {
            let row = Rect::new(
                list.x + 4.0,
                list.y + ((i - v.top) as f32) * ROW_H,
                list.w - 8.0,
                ROW_H,
            );
            if r.state == StepState::Running {
                cx.p.rect(row, RADIUS_SM, t.selected);
            }
            let (fg, mark_c) = match r.state {
                StepState::Failed => (failed_c, failed_c),
                StepState::Running => (t.text, t.accent),
                StepState::Ok => (t.text, t.done),
                StepState::Pending => (t.text, t.text_faint),
                StepState::Skipped => (t.text_muted, t.text_faint),
            };
            let y = row.center_v(rl);
            let weight = if r.state == StepState::Running {
                Weight::Medium
            } else {
                Weight::Regular
            };
            cx.p.text(row.x + 8.0, y, r.state.mark(), FONT_SM, weight, mark_c);
            num.clear();
            let _ = write!(num, "{}.", r.index);
            let nx = row.x + 24.0;
            let nw = cx.m.width(cx.p, &num, FONT_SM, Weight::Regular);
            cx.p.text(
                nx + num_col - nw,
                y,
                &num,
                FONT_SM,
                Weight::Regular,
                t.text_faint,
            );
            let status = status_text(r);
            let sw = cx.m.width(cx.p, &status, FONT_XS, Weight::Regular);
            let sl = cx.m.line_h(cx.p, FONT_XS, Weight::Regular);
            let sc = if r.state == StepState::Failed {
                failed_c
            } else {
                t.text_muted
            };
            cx.p.text(
                row.right() - 8.0 - sw,
                row.center_v(sl),
                &status,
                FONT_XS,
                Weight::Regular,
                sc,
            );
            let name_x = nx + num_col + 6.0;
            let room = row.right() - 16.0 - sw - name_x;
            let used =
                cx.m.draw_fit(cx.p, name_x, y, &r.name, FONT_SM, weight, fg, room);
            // What it runs, where there is space for a useful part of it.
            let left = room - used - 8.0;
            if !r.command.is_empty() && left >= COMMAND_MIN_W {
                cx.m.draw_fit(
                    cx.p,
                    name_x + used + 8.0,
                    row.center_v(sl),
                    &r.command,
                    FONT_XS,
                    Weight::Mono,
                    t.text_faint,
                    left,
                );
            }
        }
        cx.p.pop_clip();

        if closed {
            self.close();
            cx.out.push(Intent::Redraw);
        }
    }
}

#[cfg(test)]
#[path = "runbook_tests.rs"]
mod tests;
