//! Mouse: chrome hit testing, divider drags, selection, mouse reporting, wheel, links, drops.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lb_term::SelectionKind;
use lb_term::input::{MouseAction, MouseButton as TButton};
use serde_json::json;
use winit::event::{MouseButton, MouseScrollDelta};
use winit::window::CursorIcon;

use super::events::Target;
use super::{App, Drag, PaneKey, Pending};
use crate::model::{Focus, Intent};

/// A view style carrying only the pane padding (all that hit testing needs).
fn pad_style(pad: (f32, f32)) -> crate::term::ViewStyle {
    crate::term::ViewStyle {
        selection: [0.0; 4],
        search_match: [0.0; 4],
        search_current: [0.0; 4],
        cursor: [0.0; 4],
        cursor_text: [0.0; 4],
        link: [0.0; 4],
        failed: [0.0; 4],
        pad_x: pad.0,
        pad_y: pad.1,
    }
}

impl App {
    fn logical_mouse(&self) -> (f32, f32) {
        (self.mouse.0 / self.scale(), self.mouse.1 / self.scale())
    }

    fn pane_under(&self) -> Option<PaneKey> {
        let f = self.state.focus.as_ref()?;
        let id = crate::layout::pane_at(&self.layout, self.mouse)?;
        Some((f.server.clone(), id.to_string()))
    }

    fn cell_under(&self, k: &PaneKey) -> Option<(usize, usize, bool)> {
        let v = self.panes.get(k)?;
        let r = self.r.as_ref()?;
        let st = pad_style(self.pads());
        Some(v.cell_at(self.mouse, &r.glyphs.fonts.cell, &st))
    }

    /// Pixel position of the mouse inside the pane's text area (for SGR-pixel reports).
    fn pixel_under(&self, k: &PaneKey) -> Option<(u32, u32)> {
        let v = self.panes.get(k)?;
        let r = self.r.as_ref()?;
        let st = pad_style(self.pads());
        Some(v.pixel_at(self.mouse, &r.glyphs.fonts.cell, &st))
    }

    fn set_cursor(&self, icon: CursorIcon) {
        if let Some(w) = &self.window {
            w.set_cursor(icon);
        }
    }

    pub(crate) fn mouse_moved(&mut self) {
        let lm = self.logical_mouse();
        match &self.drag {
            Drag::Divider { idx, tab } => {
                let (idx, tab_id) = (*idx, tab.clone());
                if let (Some(d), Some(f)) = (
                    self.layout.dividers.get(idx).cloned(),
                    self.state.focus.clone(),
                ) && let Some(tab) = self.tab_of(&f.server, &tab_id).cloned()
                {
                    let pos = if d.dir == lb_proto::model::SplitDir::Row {
                        self.mouse.0
                    } else {
                        self.mouse.1
                    };
                    let div = self.scale().round().max(1.0);
                    let ratios = crate::layout::drag(&tab, &d, pos, div, 40.0 * self.scale());
                    // Apply locally for instant feedback, then tell the server.
                    if let Some(sv) = self.state.servers.get_mut(&f.server) {
                        for s in &mut sv.sessions {
                            if let Some(t) = s.tabs.iter_mut().find(|t| t.id == tab_id) {
                                set_ratios(&mut t.layout, &d.path, &ratios);
                            }
                        }
                    }
                    self.call(
                        &f.server,
                        "pane.set_ratios",
                        json!({ "tab": tab_id, "path": d.path, "ratios": ratios }),
                    );
                    self.redraw();
                }
                return;
            }
            Drag::Select(k) => {
                let k = k.clone();
                if let Some((row, col, right)) = self.cell_under(&k)
                    && let Some(v) = self.panes.get_mut(&k)
                {
                    v.term.lock().selection_update(row, col, right);
                    // Auto-scroll when dragging past the edges.
                    if self.mouse.1 < v.rect.y {
                        v.term.lock().scroll(1);
                    } else if self.mouse.1 > v.rect.y + v.rect.h {
                        v.term.lock().scroll(-1);
                    }
                    self.redraw();
                }
                return;
            }
            Drag::Report(k) => {
                let k = k.clone();
                self.report_mouse(&k, TButton::Left, MouseAction::Move);
                return;
            }
            Drag::None => {}
        }
        if self.chrome.wants_mouse(lm, &self.state) {
            self.set_cursor(CursorIcon::Default);
            if self.chrome.in_pane.take().is_some() {
                self.clear_hover();
            }
            self.redraw();
            return;
        }
        if let Some(i) = crate::layout::divider_at(&self.layout, self.mouse) {
            let row = self.layout.dividers[i].dir == lb_proto::model::SplitDir::Row;
            self.set_cursor(if row {
                CursorIcon::ColResize
            } else {
                CursorIcon::RowResize
            });
            return;
        }
        self.set_cursor(CursorIcon::Text);
        if let Some(k) = self.pane_under()
            && self
                .panes
                .get(&k)
                .is_some_and(|v| v.term.lock().modes().mouse_motion)
        {
            self.report_mouse(&k, TButton::None, MouseAction::Move);
        }
        self.update_hover();
    }

    fn clear_hover(&mut self) {
        for v in self.panes.values_mut() {
            v.hover = None;
        }
    }

    /// cmd held over a link: underline it and show its target.
    pub(crate) fn update_hover(&mut self) {
        let before = self.chrome.in_pane.clone();
        let mut tip = None;
        let mut hover = None;
        if self.mods.super_key()
            && let Some(k) = self.pane_under()
            && let Some((row, col, _)) = self.cell_under(&k)
            && let Some((a, b, t)) = self.link_at(&k, row, col)
        {
            let t = self.resolve_target(&k, &t);
            tip = Some(match t {
                Target::Url(u) => u,
                Target::File { path, line, col } => match (line, col) {
                    (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
                    (Some(l), None) => format!("{path}:{l}"),
                    _ => path,
                },
            });
            hover = Some((k, (row, a, b)));
            self.set_cursor(CursorIcon::Pointer);
        }
        if tip.is_none() {
            // Over a command block's gutter mark: its status and run time.
            tip = self.block_tip();
        }
        for (key, v) in self.panes.iter_mut() {
            let h = hover.as_ref().filter(|(hk, _)| hk == key).map(|(_, h)| *h);
            if v.hover != h {
                v.hover = h;
                self.needs_redraw = true;
            }
        }
        self.chrome.in_pane = tip;
        if self.chrome.in_pane != before || self.needs_redraw {
            self.redraw();
        }
    }

    fn report_mouse(&mut self, k: &PaneKey, b: TButton, a: MouseAction) -> bool {
        let Some((row, col, _)) = self.cell_under(k) else {
            return false;
        };
        let Some(v) = self.panes.get(k) else {
            return false;
        };
        let modes = v.term.lock().modes();
        let px = if modes.sgr_pixels {
            self.pixel_under(k).unwrap_or((0, 0))
        } else {
            (0, 0)
        };
        let mods = crate::term::keys::mods_of(self.mods);
        let mut out = Vec::new();
        if lb_term::input::encode_mouse_px(b, a, col, row, px, mods, &modes, &mut out) {
            let n = v.num;
            self.net.input(&k.0, n, &out);
            return true;
        }
        false
    }

    pub(crate) fn mouse_button(&mut self, pressed: bool, button: MouseButton) {
        let lm = self.logical_mouse();
        self.last_input = Instant::now();
        if !pressed {
            if button == MouseButton::Left {
                self.ui_in.down = false;
                self.ui_in.released = true;
            }
            match std::mem::replace(&mut self.drag, Drag::None) {
                Drag::Report(k) => {
                    self.report_mouse(&k, TButton::Left, MouseAction::Release);
                }
                Drag::Select(k) => {
                    if self
                        .panes
                        .get(&k)
                        .and_then(|v| v.term.lock().selection_text())
                        .is_some_and(|t| t.is_empty())
                        && let Some(v) = self.panes.get_mut(&k)
                    {
                        v.term.lock().selection_clear();
                    } else if self.setting_on("copy_on_select", false)
                        && let Some(text) = self
                            .panes
                            .get(&k)
                            .and_then(|v| v.term.lock().selection_text())
                    {
                        self.set_clipboard(&text, true);
                    }
                }
                _ => {
                    if button != MouseButton::Left
                        && let Some(k) = self.pane_under()
                    {
                        let b = if button == MouseButton::Right {
                            TButton::Right
                        } else {
                            TButton::Middle
                        };
                        self.report_mouse(&k, b, MouseAction::Release);
                    }
                }
            }
            self.redraw();
            return;
        }
        if button == MouseButton::Left && self.chrome.is_window_drag_region(lm, &self.state) {
            let now = Instant::now();
            let (t, p, _) = self.last_click;
            let dbl = now.duration_since(t) < Duration::from_millis(400)
                && (p.0 - lm.0).abs() < 4.0
                && (p.1 - lm.1).abs() < 4.0;
            self.last_click = (now, lm, 1);
            if let Some(w) = &self.window {
                if dbl {
                    w.set_maximized(!w.is_maximized());
                } else {
                    let _ = w.drag_window();
                }
            }
            return;
        }
        if self.chrome.wants_mouse(lm, &self.state) {
            match button {
                MouseButton::Left => {
                    let now = Instant::now();
                    let (t, p, n) = self.last_click;
                    let dbl = now.duration_since(t) < Duration::from_millis(400)
                        && (p.0 - lm.0).abs() < 4.0
                        && (p.1 - lm.1).abs() < 4.0;
                    self.last_click = (now, lm, if dbl { n + 1 } else { 1 });
                    self.ui_in.clicked = true;
                    self.ui_in.double = dbl;
                    self.ui_in.down = true;
                }
                MouseButton::Right => self.ui_in.right_clicked = true,
                _ => {}
            }
            self.redraw();
            return;
        }
        if button == MouseButton::Left
            && let Some(i) = crate::layout::divider_at(&self.layout, self.mouse)
            && let Some(f) = &self.state.focus
        {
            self.drag = Drag::Divider {
                idx: i,
                tab: f.tab.clone(),
            };
            return;
        }
        let Some(k) = self.pane_under() else { return };
        // A click in a pane takes the keyboard back from the runbook panel.
        self.chrome.runbook.blur();
        // Focus follows click.
        if self.focused_key().as_ref() != Some(&k)
            && let Some(f) = self.state.focus.clone()
        {
            self.intent(Intent::Focus(Focus {
                pane: k.1.clone(),
                ..f
            }));
        }
        let modes = self
            .panes
            .get(&k)
            .map(|v| v.term.lock().modes())
            .unwrap_or_default();
        // cmd+click opens links.
        if button == MouseButton::Left
            && self.mods.super_key()
            && let Some((row, col, _)) = self.cell_under(&k)
            && let Some((_, _, t)) = self.link_at(&k, row, col)
        {
            self.open_target(&k, t);
            return;
        }
        // Mouse reporting (shift bypasses it for selection).
        if modes.mouse && !self.mods.shift_key() {
            let b = match button {
                MouseButton::Left => TButton::Left,
                MouseButton::Right => TButton::Right,
                MouseButton::Middle => TButton::Middle,
                MouseButton::Back => TButton::Back,
                MouseButton::Forward => TButton::Forward,
                MouseButton::Other(_) => return,
            };
            if self.report_mouse(&k, b, MouseAction::Press) {
                if button == MouseButton::Left {
                    self.drag = Drag::Report(k);
                }
                return;
            }
        }
        if button != MouseButton::Left {
            return;
        }
        let now = Instant::now();
        let (t, p, n) = self.last_click;
        let near = (p.0 - self.mouse.0).abs() < 6.0 && (p.1 - self.mouse.1).abs() < 6.0;
        let count = if now.duration_since(t) < Duration::from_millis(400) && near {
            (n % 3) + 1
        } else {
            1
        };
        self.last_click = (now, self.mouse, count);
        let kind = if self.mods.alt_key() {
            SelectionKind::Block
        } else {
            match count {
                2 => SelectionKind::Semantic,
                3 => SelectionKind::Lines,
                _ => SelectionKind::Simple,
            }
        };
        if let Some((row, col, right)) = self.cell_under(&k)
            && let Some(v) = self.panes.get_mut(&k)
        {
            if self.mods.shift_key() && v.term.lock().selection_rect().is_some() {
                v.term.lock().selection_update(row, col, right);
            } else {
                v.term.lock().selection_start(kind, row, col, right);
            }
            self.drag = Drag::Select(k);
            self.redraw();
        }
    }

    pub(crate) fn wheel(&mut self, delta: MouseScrollDelta) {
        let lm = self.logical_mouse();
        let cell_h = self
            .r
            .as_ref()
            .map(|r| r.glyphs.fonts.cell.h)
            .unwrap_or(16.0);
        let px = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * cell_h * 3.0,
            MouseScrollDelta::PixelDelta(p) => p.y as f32,
        };
        if self.chrome.wants_mouse(lm, &self.state) {
            let px_x = match delta {
                MouseScrollDelta::LineDelta(x, _) => x * cell_h * 3.0,
                MouseScrollDelta::PixelDelta(p) => p.x as f32,
            };
            self.ui_in.scroll += px / self.scale();
            self.ui_in.scroll_x += px_x / self.scale();
            self.redraw();
            return;
        }
        let Some(k) = self.pane_under() else { return };
        let smooth = self.setting_on("smooth_scroll", true)
            && !self.state.reduce_motion
            && self.hints.is_none()
            && self.copy.as_ref().is_none_or(|c| c.key != k);
        let to_program = !self.mods.shift_key();
        let Some(v) = self.panes.get_mut(&k) else {
            return;
        };
        let modes = v.term.lock().modes();
        // Programs get whole lines; the scrollback moves by pixels (term/scroll.rs).
        let smooth =
            smooth && v.scrolls_by_pixels() && !modes.alt_screen && !(modes.mouse && to_program);
        let now = std::time::Instant::now();
        if smooth && matches!(delta, MouseScrollDelta::PixelDelta(_)) {
            v.scroll_acc = 0.0;
            // Sideways swipes come with no movement up or down.
            if px != 0.0 {
                v.scroll.pixels(px, now);
                self.redraw();
            }
            return;
        }
        v.scroll_acc += px;
        let lines = (v.scroll_acc / cell_h).trunc() as i32;
        if lines == 0 {
            return;
        }
        v.scroll_acc -= lines as f32 * cell_h;
        let num = v.num;
        let mut out = Vec::new();
        if modes.mouse && to_program {
            let b = if lines > 0 {
                TButton::WheelUp
            } else {
                TButton::WheelDown
            };
            for _ in 0..lines.unsigned_abs().min(10) {
                self.report_mouse(&k, b, MouseAction::Press);
            }
            return;
        }
        if modes.alt_screen && lb_term::input::encode_alternate_scroll(lines, &modes, &mut out) {
            self.net.input(&k.0, num, &out);
            return;
        }
        if smooth {
            v.scroll.lines(lines, cell_h, now);
        } else {
            v.term.lock().scroll(lines);
        }
        self.redraw();
    }

    pub(crate) fn dropped(&mut self, path: PathBuf) {
        let Some(k) = self.focused_key() else { return };
        if k.0 == super::LOCAL {
            let q = format!(
                "{} ",
                crate::term::open::shell_quote(&path.to_string_lossy())
            );
            self.paste_to(&k, q.as_bytes(), true);
            return;
        }
        // Remote: chunked upload on the net thread (any size up to the server's cap, with progress in
        // the activity list), then paste the server-side path.
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "upload".into());
        let id = self.net.upload(&k.0, path, name);
        self.calls.insert(id, Pending::Upload { pane: k });
    }
}

fn set_ratios(node: &mut lb_proto::model::Node, path: &[usize], ratios: &[f32]) {
    use lb_proto::model::Node;
    match (node, path.split_first()) {
        (Node::Split { ratios: r, .. }, None) => *r = ratios.to_vec(),
        (Node::Split { children, .. }, Some((i, rest))) => {
            if let Some(c) = children.get_mut(*i) {
                set_ratios(c, rest, ratios);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::pad_style;
    use crate::render::text::CellMetrics;
    use crate::term::PaneView;
    use crate::ui::Rect;
    use lb_term::input::{MouseAction, MouseButton, encode_mouse_px};

    fn view() -> PaneView {
        let theme = crate::theme::builtin().into_iter().next().expect("a theme");
        let pal = lb_term::palette::Palette::from_theme(&theme);
        let mut v = PaneView::new("local", "p1", 10, 5, pal);
        v.rect = Rect {
            x: 100.0,
            y: 50.0,
            w: 100.0,
            h: 100.0,
        };
        v
    }

    const CELL: CellMetrics = CellMetrics {
        w: 10.0,
        h: 20.0,
        baseline: 15.0,
        underline_pos: 18.0,
        underline_thick: 1.0,
        strike_pos: 10.0,
    };

    #[test]
    fn sgr_pixels_reports_the_pixel_inside_the_pane() {
        let v = view();
        let st = pad_style((4.0, 2.0));
        // 1016 on (with 1000 so the mouse is reported at all).
        v.term.lock().feed(b"\x1b[?1000h\x1b[?1016h");
        let modes = v.term.lock().modes();
        assert!(modes.sgr_pixels);
        let p = (100.0 + 4.0 + 37.0, 50.0 + 2.0 + 45.0);
        let (row, col, _) = v.cell_at(p, &CELL, &st);
        let px = v.pixel_at(p, &CELL, &st);
        assert_eq!((row, col), (2, 3));
        assert_eq!(px, (37, 45));
        let mods = lb_term::input::Mods::default();
        let mut out = Vec::new();
        assert!(encode_mouse_px(
            MouseButton::Left,
            MouseAction::Press,
            col,
            row,
            px,
            mods,
            &modes,
            &mut out
        ));
        assert_eq!(out, b"\x1b[<0;38;46M");

        // Off: the cell is reported, in SGR form.
        v.term.lock().feed(b"\x1b[?1016l\x1b[?1006h");
        let modes = v.term.lock().modes();
        out.clear();
        assert!(encode_mouse_px(
            MouseButton::Left,
            MouseAction::Press,
            col,
            row,
            px,
            mods,
            &modes,
            &mut out
        ));
        assert_eq!(out, b"\x1b[<0;4;3M");
    }

    #[test]
    fn pixel_at_is_clamped_to_the_grid() {
        let v = view();
        let st = pad_style((4.0, 2.0));
        assert_eq!(v.pixel_at((0.0, 0.0), &CELL, &st), (0, 0));
        assert_eq!(v.pixel_at((10_000.0, 10_000.0), &CELL, &st), (99, 99));
    }
}
