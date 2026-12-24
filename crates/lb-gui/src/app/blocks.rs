//! The app side of command blocks (logic and drawing are in term/blocks_ui.rs): the
//! `block.*` actions, the block menu, send to an agent with a confirmation, the pager pane,
//! search within a block, blocks adopted on attach, per-frame decorations, the gutter
//! tooltip, the status bar line and the accessibility snapshot.
//!
//! The menu, the agent picker and the confirmation reuse the finder's `ui.pick` surface with
//! request ids under [`REQ`]; those answers are handled here and never go to a server.

use serde_json::{Value, json};

use super::lines::What;
use super::{App, PaneKey};
use crate::i18n::{self, K};
use crate::model::{ActivityItem, BlockInfo, Intent, SearchView, UiRequest};
use crate::render::painter::UiPainter;
use crate::term::PaneView;
use crate::term::blocks_ui::{self, Geom, Settings};
use crate::theme::Resolved;
use crate::ui::{Painter, Rect};

/// Request-id prefix of the block surfaces (answered locally).
pub const REQ: &str = "lb.block.";

/// Largest output handed to a remote pager pane through its environment (one env string is
/// capped at 128 KiB on Linux); the tail is kept.
const PAGER_ENV_MAX: usize = 120 * 1024;

/// Most blocks taken over from the server when a pane is attached.
const IMPORT_MAX: usize = 500;

/// Blocks exposed per pane to assistive tech (newest).
pub const A11Y_MAX: usize = 20;

#[derive(Default)]
pub(crate) struct State {
    pub settings: Settings,
    /// Choices of the open block surface: (label, what it does).
    choices: Vec<(String, Choice)>,
    /// Send to agent: the text, then the chosen pane.
    send: Option<(String, Option<PaneKey>)>,
}

#[derive(Clone, Debug)]
enum Choice {
    /// Run this block action on block `id` of `pane`.
    Action(&'static str, PaneKey, u64),
    /// Send to this agent pane.
    Agent(PaneKey),
    /// Confirmation answer.
    Confirm(bool),
}

/// The block menu: (action, label), for a block that is folded or not.
pub fn menu_items(folded: bool) -> Vec<(&'static str, &'static str)> {
    vec![
        ("block.copy_output", i18n::t(K::ActCopyOutput)),
        ("block.copy_command", i18n::t(K::ActCopyCommand)),
        ("block.copy_block", i18n::t(K::ActCopyBlock)),
        ("block.select", i18n::t(K::ActSelectBlock)),
        ("block.rerun", i18n::t(K::ActRerun)),
        ("block.search", i18n::t(K::ActSearchBlock)),
        (
            "block.fold",
            i18n::t(if folded { K::BlockUnfold } else { K::BlockFold }),
        ),
        ("block.pager", i18n::t(K::ActPager)),
        ("block.send", i18n::t(K::ActSendBlock)),
    ]
}

/// "2.1 KB" for the send confirmation.
fn size_text(bytes: usize) -> String {
    let mut s = String::new();
    crate::chrome::dialogs::human_size(bytes, &mut s);
    s
}

/// The last `max` bytes of `s` on a char boundary.
fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut i = s.len() - max;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

/// Blocks the server sent with `pane.attach`, moved into the mirror's line space. The mirror
/// was just fed the snapshot: while its scrollback has not evicted anything its first line is
/// the server's first line; otherwise the screen bottoms line up.
pub fn import(view: &mut PaneView, result: &Value) -> usize {
    let Some(list) = result.get("blocks").and_then(Value::as_array) else {
        return 0;
    };
    let blocks: Vec<lb_term::Block> = list
        .iter()
        .rev()
        .take(IMPORT_MAX)
        .filter_map(|b| serde_json::from_value(b.clone()).ok())
        .collect();
    let first = result.get("blocks_first_line").and_then(Value::as_i64);
    let bottom = result.get("blocks_bottom_line").and_then(Value::as_i64);
    let mut t = view.term.lock();
    let delta = match (first, bottom) {
        (Some(f), _) if t.history_size() < t.scrollback_limit() => t.first_abs_line() - f,
        (_, Some(b)) => t.viewport_to_abs(usize::from(t.rows()).saturating_sub(1)) - b,
        (Some(f), None) => t.first_abs_line() - f,
        (None, None) => return 0,
    };
    view.line_delta = delta;
    t.import_blocks(&blocks, delta)
}

/// The latest command block of a terminal, for the status bar.
pub fn info(t: &lb_term::Terminal, now_ms: u64) -> Option<BlockInfo> {
    if !t.has_shell_integration() {
        return None;
    }
    let b = t
        .blocks_iter()
        .rev()
        .find(|b| b.output_start >= 0 && b.command.is_some())?;
    Some(BlockInfo {
        exit: b.exit_code,
        running: b.running(),
        duration_ms: b.duration_ms(now_ms),
    })
}

/// The newest blocks of a terminal for the accessibility tree, oldest first.
pub fn a11y_blocks(t: &lb_term::Terminal, now_ms: u64) -> Vec<crate::a11y::tree::BlockSnap> {
    if !t.has_shell_integration() {
        return Vec::new();
    }
    let mut v: Vec<_> = t
        .blocks_iter()
        .rev()
        .filter(|b| b.output_start >= 0)
        .take(A11Y_MAX)
        .map(|b| crate::a11y::tree::BlockSnap {
            id: b.id,
            command: blocks_ui::command_text(b).unwrap_or_default(),
            exit: b.exit_code,
            running: b.running(),
            duration_ms: b.duration_ms(now_ms),
        })
        .collect();
    v.reverse();
    v
}

impl App {
    fn note(&mut self, k: &PaneKey, key: K) {
        self.state.activity.insert(
            0,
            ActivityItem {
                at: self.state.now,
                server: k.0.clone(),
                pane: Some(k.1.clone()),
                title: i18n::t(key).to_owned(),
                body: String::new(),
                status: None,
                read: false,
                progress: None,
            },
        );
        self.state.activity.truncate(200);
    }

    /// The settings `block_marks` / `block_header`, read once per frame.
    pub(crate) fn block_settings(&mut self) -> Settings {
        let s = Settings::from_settings(self.state.config.as_ref().map(|c| &c.settings));
        self.blocks.settings = s;
        s
    }

    /// `block.*` actions on the focused pane. `args.id` names the block (menu, a11y);
    /// otherwise the pick, the block holding the selection, or the last one. Returns false
    /// for names this does not know (they go on to Lua actions).
    pub(crate) fn block_action(&mut self, name: &str, args: &Value) -> bool {
        let known = matches!(
            name,
            "block.prev"
                | "block.next"
                | "block.goto"
                | "block.select"
                | "block.copy_output"
                | "block.copy_command"
                | "block.copy_block"
                | "block.copy_last_output"
                | "block.rerun"
                | "block.pager"
                | "block.search"
                | "block.fold"
                | "block.unfold_all"
                | "block.send"
                | "block.menu"
        );
        if !known {
            return false;
        }
        let Some(k) = self.focused_key() else {
            return true;
        };
        if !self.block_is_here(&k, name, args) {
            return true;
        }
        let id_arg = args.get("id").and_then(Value::as_u64);
        let Some(v) = self.panes.get_mut(&k) else {
            return true;
        };
        let handle = v.term.clone_handle();
        match name {
            "block.prev" | "block.next" => {
                let before = v.blocks.selected;
                let picked = v.blocks.jump(&mut handle.lock(), name == "block.next");
                v.invalidate();
                if name == "block.prev" {
                    let t = handle.lock();
                    let new = picked.filter(|_| picked != before);
                    let line = new.and_then(|id| t.block(id)).map(|b| b.prompt_line);
                    // There may be more of them above the first line here.
                    let line = line.unwrap_or(t.first_stored_line() - 1);
                    drop(t);
                    let again = match new {
                        Some(id) => What::Action("block.goto".into(), json!({ "id": id })),
                        None => What::Action(name.into(), args.clone()),
                    };
                    self.lines_from(&k, line, again);
                }
                return true;
            }
            "block.goto" => {
                if let Some(id) = id_arg {
                    v.blocks.goto(&mut handle.lock(), id);
                    v.invalidate();
                }
                return true;
            }
            "block.unfold_all" => {
                v.blocks.folded.clear();
                v.invalidate();
                return true;
            }
            "block.copy_last_output" => {
                let t = handle.lock();
                let out = blocks_ui::last_finished(&t).and_then(|b| t.block_output(b.id));
                drop(t);
                match out {
                    Some(o) => self.set_clipboard(&o, true),
                    None => self.note(&k, K::BlockNone),
                }
                return true;
            }
            _ => {}
        }
        // Everything else works on one block.
        let t = handle.lock();
        let block = match id_arg {
            Some(id) => t.block(id),
            None => v.blocks.target(&t),
        }
        .cloned();
        let Some(b) = block else {
            drop(t);
            self.note(&k, K::BlockNone);
            return true;
        };
        let end = blocks_ui::block_end(&t, &b);
        match name {
            "block.select" => {
                drop(t);
                let mut t = handle.lock();
                if b.output_start >= 0 && end >= b.output_start {
                    t.select_abs_lines(b.output_start, end);
                } else {
                    t.select_abs_lines(b.prompt_line, b.prompt_line);
                }
                drop(t);
                v.invalidate();
            }
            "block.copy_output" => {
                let out = t.block_output(b.id).unwrap_or_default();
                drop(t);
                self.set_clipboard(&out, true);
            }
            "block.copy_command" => {
                drop(t);
                if let Some(c) = blocks_ui::command_text(&b) {
                    self.set_clipboard(&c, true);
                }
            }
            "block.copy_block" => {
                let s = blocks_ui::transcript(&t, &b);
                drop(t);
                self.set_clipboard(&s, true);
            }
            "block.rerun" => {
                drop(t);
                // History's rerun path: sanitized, multi-line only with bracketed paste.
                if let Some(c) = blocks_ui::command_text(&b) {
                    self.intent(Intent::PasteCommand {
                        text: format!("{c}\r"),
                    });
                }
            }
            "block.fold" => {
                let r = v.blocks.toggle_fold(&t, b.id);
                drop(t);
                v.invalidate();
                if r.is_none() {
                    self.note(&k, K::BlockCantFold);
                }
            }
            "block.search" => {
                drop(t);
                let scope = if b.output_start >= 0 {
                    (b.output_start, end)
                } else {
                    (b.prompt_line, end)
                };
                for (pk, pv) in self.panes.iter_mut() {
                    pv.search = None;
                    pv.blocks.search_scope = (*pk == k).then_some(scope);
                }
                // What the field still says is searched at once.
                self.search_query = Some(self.chrome.search.query());
                self.search_on = None;
                self.state.search = Some(SearchView {
                    scoped: true,
                    ..Default::default()
                });
            }
            "block.pager" => {
                let out = t.block_output(b.id).unwrap_or_default();
                drop(t);
                self.open_pager(&k, &out);
            }
            "block.send" => {
                let text = blocks_ui::agent_text(&t, &b);
                drop(t);
                self.start_send(&k, text);
            }
            "block.menu" => {
                let folded = v.blocks.is_folded(b.id);
                drop(t);
                self.blocks.choices = menu_items(folded)
                    .into_iter()
                    .map(|(a, l)| (l.to_owned(), Choice::Action(a, k.clone(), b.id)))
                    .collect();
                let title = blocks_ui::command_text(&b)
                    .unwrap_or_else(|| i18n::t(K::BlockUntitled).to_owned());
                self.open_choices(title, "menu");
            }
            _ => {}
        }
        true
    }

    /// Whether the lines that an action on a block needs are here (a pane on another computer starts
    /// with its last ones). If not, the action is done as soon as they are.
    fn block_is_here(&mut self, k: &PaneKey, name: &str, args: &Value) -> bool {
        match name {
            "block.goto" | "block.select" | "block.copy_output" | "block.copy_block"
            | "block.fold" | "block.search" | "block.pager" | "block.send" => {
                let id = args.get("id").and_then(Value::as_u64);
                let block = self.panes.get(k).and_then(|v| {
                    let t = v.term.lock();
                    let b = match id {
                        Some(id) => t.block(id),
                        None => v.blocks.target(&t),
                    };
                    b.map(|b| (b.id, b.prompt_line))
                });
                // The same one then, whatever has ended since.
                block.is_none_or(|(id, line)| {
                    let what = What::Action(name.into(), json!({ "id": id }));
                    self.block_lines(k, line, what)
                })
            }
            "block.copy_last_output" => {
                self.output_is_here(k, What::Action(name.into(), args.clone()))
            }
            _ => true,
        }
    }

    /// The same for the output of the last command.
    pub(super) fn output_is_here(&mut self, k: &PaneKey, what: What) -> bool {
        let line = self.panes.get(k).and_then(|v| {
            let t = v.term.lock();
            blocks_ui::last_finished(&t).map(|b| b.prompt_line)
        });
        line.is_none_or(|line| self.block_lines(k, line, what))
    }

    fn block_lines(&mut self, k: &PaneKey, line: i64, what: What) -> bool {
        let here = self.lines_from(k, line, what);
        if !here {
            self.notice(i18n::t(K::BlockComing).into());
        }
        here
    }

    fn open_choices(&mut self, title: String, what: &str) {
        let items = self.blocks.choices.iter().map(|c| c.0.clone()).collect();
        self.state.ui_request = Some(UiRequest {
            server: String::new(),
            request_id: format!("{REQ}{what}"),
            title,
            items: Some(items),
            placeholder: None,
        });
    }

    /// Answer to one of the block surfaces (Escape gives `None`).
    pub(crate) fn block_respond(&mut self, value: Option<String>) {
        let choice = value.and_then(|v| {
            self.blocks
                .choices
                .iter()
                .find(|c| c.0 == v)
                .map(|c| c.1.clone())
        });
        self.blocks.choices.clear();
        match choice {
            Some(Choice::Action(name, pane, id)) => {
                // The menu's pane is still focused (the menu is modal).
                if self.focused_key().as_ref() == Some(&pane) {
                    self.block_action(name, &json!({ "id": id }));
                }
            }
            Some(Choice::Agent(to)) => {
                if let Some(s) = &mut self.blocks.send {
                    s.1 = Some(to);
                }
                self.confirm_send();
            }
            Some(Choice::Confirm(true)) => {
                if let Some((text, Some(to))) = self.blocks.send.take() {
                    self.paste_to(&to, text.as_bytes(), false);
                    let focus = self
                        .state
                        .servers
                        .get(&to.0)
                        .and_then(|sv| crate::chrome::data::focus_pane(sv, &to.1));
                    if let Some(f) = focus {
                        self.intent(Intent::Focus(f));
                    }
                }
            }
            Some(Choice::Confirm(false)) | None => self.blocks.send = None,
        }
    }

    /// Agent panes other than `from` on every server, as (label, key).
    fn agent_panes(&self, from: &PaneKey) -> Vec<(String, PaneKey)> {
        let many = self.state.servers.len() > 1;
        let mut v = Vec::new();
        for sv in crate::chrome::data::servers(&self.state) {
            for (id, p) in &sv.panes {
                if p.agent.is_none() || (sv.id == from.0 && *id == from.1) {
                    continue;
                }
                let name = crate::chrome::data::pane_name(p);
                let label = if many {
                    format!("{name} ({id}) · {}", sv.name)
                } else {
                    format!("{name} ({id})")
                };
                v.push((label, (sv.id.clone(), id.clone())));
            }
        }
        v
    }

    fn start_send(&mut self, from: &PaneKey, text: String) {
        let agents = self.agent_panes(from);
        if agents.is_empty() {
            self.note(from, K::NoAgents);
            return;
        }
        if agents.len() == 1 {
            self.blocks.send = Some((text, Some(agents[0].1.clone())));
            self.confirm_send();
            return;
        }
        self.blocks.send = Some((text, None));
        self.blocks.choices = agents
            .into_iter()
            .map(|(l, k)| (l, Choice::Agent(k)))
            .collect();
        self.open_choices(i18n::t(K::SendToAgent).to_owned(), "agent");
    }

    fn confirm_send(&mut self) {
        let Some((text, Some(to))) = &self.blocks.send else {
            return;
        };
        let name = self
            .state
            .servers
            .get(&to.0)
            .and_then(|sv| sv.panes.get(&to.1))
            .map_or(to.1.clone(), |p| {
                crate::chrome::data::pane_name(p).to_owned()
            });
        let title = i18n::f(K::SendConfirm, &[&size_text(text.len()), &name]);
        self.blocks.choices = vec![
            (i18n::t(K::Send).to_owned(), Choice::Confirm(true)),
            (i18n::t(K::Cancel).to_owned(), Choice::Confirm(false)),
        ];
        self.open_choices(title, "confirm");
    }

    /// A pane below running `less` on the output. Local servers read a private temp file
    /// (removed when less exits); remote ones get the output (its tail, if huge) in the
    /// pager's environment.
    fn open_pager(&mut self, k: &PaneKey, out: &str) {
        let local = self
            .state
            .servers
            .get(&k.0)
            .is_some_and(crate::chrome::data::is_local);
        let mut params = json!({ "target": k.1, "direction": "below" });
        if local {
            match write_pager_file(&self.home.join("tmp"), &k.1, out) {
                Ok(path) => {
                    params["command"] = json!([
                        "sh",
                        "-c",
                        "less -R -- \"$1\"; rm -f -- \"$1\"",
                        "lb-pager",
                        path.to_string_lossy(),
                    ]);
                }
                Err(_) => return,
            }
        } else {
            params["command"] = json!([
                "sh",
                "-c",
                "t=$LB_BLOCK_OUTPUT; unset LB_BLOCK_OUTPUT; printf '%s\\n' \"$t\" | less -R",
            ]);
            params["env"] = json!({ "LB_BLOCK_OUTPUT": tail(out, PAGER_ENV_MAX) });
        }
        self.call(&k.0, "pane.split", params);
    }

    /// Tooltip over a gutter mark: the block's status and run time.
    pub(crate) fn block_tip(&self) -> Option<String> {
        let f = self.state.focus.as_ref()?;
        let pr = self
            .layout
            .panes
            .iter()
            .find(|p| p.rect.contains(self.mouse))?;
        let v = self.panes.get(&(f.server.clone(), pr.pane.clone()))?;
        let r = self.r.as_ref()?;
        let g = Geom {
            rect: v.rect,
            pad: self.pads(),
            cell: (r.glyphs.fonts.cell.w, r.glyphs.fonts.cell.h),
            shift: v.shift,
        };
        if !blocks_ui::in_gutter(&g, self.mouse) {
            return None;
        }
        let mouse_y = self.mouse.1;
        v.term.with(|t| {
            let row = blocks_ui::row_at(&g, mouse_y, usize::from(t.rows()))?;
            let line = t.viewport_to_abs(row);
            let b = blocks_ui::block_at(t, line).filter(|b| b.output_start >= 0)?;
            Some(blocks_ui::tip(b, lb_term::unix_ms()))
        })
    }

    /// Draw every visible pane's block decorations (over layer, logical px).
    pub(crate) fn draw_blocks(
        &self,
        p: &mut UiPainter,
        theme: &Resolved,
        cell: (f32, f32),
        focus: Option<&PaneKey>,
    ) {
        let s = self.scale();
        let pads = self.pads();
        let server = self.state.focus.as_ref().map(|f| f.server.as_str());
        let Some(server) = server else { return };
        for pr in &self.layout.panes {
            let key = (server.to_owned(), pr.pane.clone());
            let Some(v) = self.panes.get(&key) else {
                continue;
            };
            if v.blocks.deco.is_empty() {
                continue;
            }
            let g = Geom {
                rect: Rect::new(pr.rect.x / s, pr.rect.y / s, pr.rect.w / s, pr.rect.h / s),
                pad: (pads.0 / s, pads.1 / s),
                cell: (cell.0 / s, cell.1 / s),
                shift: v.shift / s,
            };
            p.push_clip(g.rect);
            blocks_ui::draw(p, theme, &g, &v.blocks.deco, focus == Some(&key));
            p.pop_clip();
        }
    }
}

/// Write `out` to a new private file in `dir` (0700 dir, 0600 file); old ones (over a day,
/// left by a pager that never exited) are removed first.
fn write_pager_file(
    dir: &std::path::Path,
    pane: &str,
    out: &str,
) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        let day = std::time::Duration::from_secs(86_400);
        for e in rd.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age > day);
            let ours = e.file_name().to_string_lossy().starts_with("block-");
            if old && ours {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let safe: String = pane.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let path = dir.join(format!("block-{safe}-{}.txt", lb_term::unix_ms()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    let mut f = o.open(&path)?;
    f.write_all(out.as_bytes())?;
    if !out.ends_with('\n') {
        f.write_all(b"\n")?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_char_boundaries() {
        assert_eq!(tail("hello", 10), "hello");
        assert_eq!(tail("hello", 3), "llo");
        // "한" is 3 bytes: a cut inside it moves forward.
        assert_eq!(tail("a한b", 3), "b");
        assert_eq!(tail("a한b", 4), "한b");
    }

    #[test]
    fn menu_lists_every_block_action_once() {
        crate::i18n::set(crate::i18n::Locale::En);
        let m = menu_items(false);
        let names: Vec<&str> = m.iter().map(|x| x.0).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
        assert!(m.iter().any(|x| x.1 == "Fold output"));
        assert!(menu_items(true).iter().any(|x| x.1 == "Unfold output"));
        // Labels are distinct (answers are matched by label).
        let mut labels: Vec<&str> = m.iter().map(|x| x.1).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), m.len());
        crate::i18n::set(crate::i18n::Locale::Ko);
        let mut labels: Vec<&str> = menu_items(false).iter().map(|x| x.1).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), m.len());
        crate::i18n::set(crate::i18n::Locale::En);
    }

    #[test]
    fn pager_file_is_private_and_old_ones_go() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path().join("tmp");
        let p = write_pager_file(&d, "p3", "a\nb").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(std::fs::read_to_string(&p).ok().as_deref(), Some("a\nb\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |p: &std::path::Path| {
                std::fs::metadata(p)
                    .map(|m| m.permissions().mode() & 0o777)
                    .unwrap_or(0)
            };
            assert_eq!(mode(&p), 0o600);
            assert_eq!(mode(&d), 0o700);
        }
        // Pane ids are sanitized into the name.
        let q = write_pager_file(&d, "../x", "z").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(q.parent(), Some(d.as_path()));
    }

    #[test]
    fn import_lines_up_with_the_server() {
        // The server's terminal saw three commands; the GUI mirror gets the snapshot only.
        let mut server = lb_term::Terminal::new(40, 6, 1000);
        server
            .feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07a\r\nb\r\n\x1b]133;D;0\x07");
        server.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07");
        server.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07sleep 60\r\n\x1b]133;C\x07");
        let snap = server.snapshot();
        let blocks: Vec<lb_term::Block> = server.blocks();
        let result = json!({
            "blocks": blocks,
            "blocks_first_line": server.first_abs_line(),
            "blocks_bottom_line": server.viewport_to_abs(5),
        });
        let pal = lb_term::palette::Palette::from_theme(&crate::theme::presets::night());
        let mut view = PaneView::new("local", "p1", 40, 6, pal);
        view.term.lock().feed_snapshot(&snap);
        assert!(!view.term.lock().has_shell_integration());
        assert_eq!(import(&mut view, &result), 3);
        let t = view.term.lock();
        let got: Vec<(Option<String>, Option<i32>, bool)> = t
            .blocks_iter()
            .map(|b| (b.command.clone(), b.exit_code, b.running()))
            .collect();
        assert_eq!(
            got,
            vec![
                (Some("ls".into()), Some(0), false),
                (Some("false".into()), Some(1), false),
                (Some("sleep 60".into()), None, true),
            ]
        );
        // Same lines as on the server: the output reads back the same.
        let ls = t.blocks_iter().next().map(|b| b.id).unwrap_or(99);
        assert_eq!(t.block_output(ls).as_deref(), Some("a\nb"));
        drop(t);
        // The running one finishes in the mirror when its 133;D arrives.
        view.term.lock().feed(b"done\r\n\x1b]133;D;0\x07");
        let t = view.term.lock();
        let last = t.blocks_iter().next_back().cloned();
        assert_eq!(last.and_then(|b| b.exit_code), Some(0));
    }

    #[test]
    fn info_and_a11y_lists() {
        let mut t = lb_term::Terminal::new(40, 6, 1000);
        assert!(info(&t, 0).is_none());
        t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07false\r\n\x1b]133;C\x07\x1b]133;D;1\x07");
        t.feed(b"\x1b]133;A\x07$ ");
        let i = info(&t, 0).unwrap_or_default();
        assert_eq!((i.exit, i.running), (Some(1), false));
        assert!(i.duration_ms.is_some());
        let a = a11y_blocks(&t, 0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].command, "false");
        assert_eq!(a[0].exit, Some(1));
    }
}
