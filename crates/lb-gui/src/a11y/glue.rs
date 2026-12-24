//! The app side: snapshot the live app into a [`Snapshot`], and apply accessibility events.
//! Kept here so app.rs only gains a few call sites.

use super::{Snapshot, tree};
use crate::app::App;
use crate::ui::Key;
use accesskit_winit::WindowEvent as AxEvent;
use std::time::Instant;

impl App {
    /// Chrome language from settings.locale ("auto" follows the system). A change rebuilds
    /// the native menu bar; the chrome picks it up on the frame being drawn.
    pub(crate) fn apply_locale(&mut self) {
        let l = crate::i18n::resolve(
            self.state
                .config
                .as_ref()
                .and_then(|c| c.settings.get("locale"))
                .and_then(|v| v.as_str()),
        );
        if crate::i18n::set(l) {
            if let Some(sv) = self.state.servers.get_mut(crate::app::LOCAL) {
                sv.name = crate::app::local_name().into();
            }
            #[cfg(target_os = "macos")]
            if self.window.is_some() {
                self.install_menu();
            }
        }
    }

    /// End of a frame: push what changed to assistive tech (nothing runs unless it is active).
    pub(crate) fn a11y_frame(&mut self) {
        let now = Instant::now();
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let pad = self.pads();
        let (state, panes, layout, chrome, r) = (
            &self.state,
            &self.panes,
            &self.layout,
            &self.chrome,
            &self.r,
        );
        let mut ran = false;
        // Everything below runs only while assistive tech is listening.
        self.a11y.update(now, |b| {
            ran = true;
            let size = window.inner_size();
            let cell = r.as_ref().map_or((0.0, 0.0), |r| {
                (r.glyphs.fonts.cell.w, r.glyphs.fonts.cell.h)
            });
            let read_text = b.want_text(now);
            let server = state.focus.as_ref().map(|f| f.server.clone());
            let mut snaps = Vec::with_capacity(layout.panes.len());
            if let Some(server) = server {
                for pr in &layout.panes {
                    let key = (server.clone(), pr.pane.clone());
                    let Some(v) = panes.get(&key) else { continue };
                    // Brief lock: the parse thread owns the terminal between frames.
                    let term = v.term.lock();
                    let (lines, cursor) = if read_text {
                        let (l, c) = tree::pane_text(&term);
                        (Some(l), c)
                    } else {
                        (None, tree::pane_text_cursor(&term))
                    };
                    let blocks = crate::app::blocks::a11y_blocks(&term, lb_term::unix_ms());
                    drop(term);
                    snaps.push(super::PaneSnap {
                        server: server.clone(),
                        id: pr.pane.clone(),
                        rect: v.rect,
                        lines,
                        cursor,
                        cell,
                        pad,
                        blocks,
                    });
                }
            }
            let tab_rects = crate::chrome::data::focused_session(state)
                .map(|(_, s)| {
                    (0..s.tabs.len())
                        .map(|i| chrome.tabbar.tab_rect(i))
                        .collect()
                })
                .unwrap_or_default();
            Snapshot {
                state,
                scale: state.scale,
                window: (size.width as f32, size.height as f32),
                tab_rects,
                panes: snaps,
                finder: chrome
                    .finder
                    .a11y_view(state)
                    .or_else(|| chrome.find_all.a11y_view(state)),
                runbook: chrome.runbook.a11y_view(),
                ssh: chrome.ssh.a11y_view(),
                settings: state
                    .overlays
                    .settings
                    .then(|| chrome.settings.a11y_view(state)),
                review: (state.overlays.review && !state.overlays.palette)
                    .then(|| chrome.review.a11y_snap()),
                ui: chrome.a11y_ui(state),
            }
        });
        if ran && let Some(due) = self.a11y.builder.next_due(now) {
            // A held-back announcement (or throttled text) needs one more update later.
            self.redraw_at = Some(self.redraw_at.map_or(due, |t| t.min(due)));
        }
    }

    pub(crate) fn a11y_event(&mut self, ev: accesskit_winit::Event) {
        match ev.window_event {
            AxEvent::InitialTreeRequested => {
                self.a11y.builder.request_full();
                self.a11y_frame();
            }
            AxEvent::ActionRequested(req) => {
                let Some(target) = self.a11y.builder.target(req.target_node).cloned() else {
                    return;
                };
                let e = super::effect(&target, &req);
                for i in e.intents {
                    self.intent(i);
                }
                for a in e.settings {
                    self.chrome.settings.ask(a);
                }
                if let Some(a) = e.layouts {
                    self.chrome.layouts.ask(a);
                }
                if let Some(a) = e.fleet {
                    self.chrome.fleet.ask(a);
                }
                if let Some(s) = e.layouts_text {
                    self.chrome.layouts.set_text(&s);
                }
                if let Some(row) = e.finder_select {
                    if self.chrome.find_all.a11y_view(&self.state).is_some() {
                        self.chrome.find_all.a11y_select(&self.state, row);
                    } else {
                        self.chrome.finder.a11y_select(row);
                    }
                }
                if e.finder_choose {
                    // Choose through the normal keyboard path on the next frame.
                    self.ui_in.keys.push(Key::Enter);
                }
                self.redraw();
            }
            AxEvent::AccessibilityDeactivated => self.a11y.builder.reset(),
        }
    }
}
