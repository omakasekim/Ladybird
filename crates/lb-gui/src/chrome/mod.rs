//! GUI chrome: tab bar, sidebar, session picker, command palette, activity, settings,
//! status bar, search field and small dialogs.
//!
//! Immediate mode: `Chrome::draw` is called by the core for every frame that needs a redraw.
//! It paints with `ui::Painter`, reads `AppState`, and returns `Intent`s. All persistent widget
//! state (carets, list selection, drags, inline rename) lives in `Chrome`.

pub mod activity;
pub mod agents;
pub mod ai;
pub mod data;
pub mod dialogs;
pub mod empty;
pub mod find_all;
pub mod finder;
pub mod fleet;
pub mod fuzzy;
pub mod hints;
pub mod layouts;
pub mod presence;
pub mod recents;
pub mod rich;
pub mod runbook;
pub mod search;
pub mod settings;
pub mod sidebar;
pub mod ssh_prompt;
pub mod statusbar;
pub mod style;
pub mod tabbar;
pub mod text;
pub mod tip;
pub mod toast;
pub mod widgets;

#[cfg(test)]
pub(crate) mod png;
#[cfg(test)]
pub mod surfaces;
#[cfg(test)]
pub mod testing;

use crate::model::{AppState, Intent, Overlay};
use crate::theme::Resolved;
use crate::ui::{Input, Key, Painter, Rect};
use style::*;
use text::Measurer;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChromeLayout {
    pub sidebar: Option<Rect>,
    pub tabbar: Rect,
    pub workspace: Rect,
    pub statusbar: Option<Rect>,
    /// Left inset of the tab bar reserved for the macOS traffic lights.
    pub titlebar_inset: f32,
}

/// Everything a surface needs to draw one frame.
pub struct Ctx<'a> {
    pub p: &'a mut dyn Painter,
    pub m: &'a mut Measurer,
    pub input: &'a Input,
    pub state: &'a AppState,
    pub t: &'a Resolved,
    pub out: &'a mut Vec<Intent>,
    /// Whether this surface receives the keyboard this frame.
    pub keys: bool,
    /// The full window (overlays centre in it).
    pub window: Rect,
    /// Seconds to the next frame some animation needs (min-merged).
    pub redraw_in: Option<f32>,
    /// What the pointer rests on, in words (tip.rs draws it).
    pub tip: Option<tip::Tip>,
}

impl Ctx<'_> {
    pub fn close(&mut self, which: Overlay) {
        self.out.push(Intent::SetOverlay { which, open: false });
    }
    pub fn want_redraw_in(&mut self, s: f32) {
        self.redraw_in = Some(self.redraw_in.map_or(s, |v| v.min(s)));
    }
    pub fn escape(&self) -> bool {
        self.keys && self.input.keys.contains(&Key::Escape)
    }
}

/// Stateless layout (same as `Chrome::layout`).
pub fn layout(window: Rect, state: &AppState) -> ChromeLayout {
    let inset = if cfg!(target_os = "macos") {
        TRAFFIC_LIGHTS_W
    } else {
        0.0
    };
    let (tabbar, rest) = window.take_top(TABBAR_H);
    let (sidebar, rest) = if state.sidebar_open && rest.w > SIDEBAR_W * 2.0 {
        let (s, r) = rest.take_left(SIDEBAR_W);
        (Some(s), r)
    } else {
        (None, rest)
    };
    let (statusbar, workspace) = if state.status_bar {
        let (s, r) = rest.take_bottom(STATUSBAR_H);
        (Some(s), r)
    } else {
        (None, rest)
    };
    ChromeLayout {
        sidebar,
        tabbar,
        workspace,
        statusbar,
        titlebar_inset: inset,
    }
}

/// Which modal surface is on top this frame (at most one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modal {
    /// (v0.6) A native SSH question (passphrase, host key): ssh_prompt.rs. Above everything.
    Ssh,
    /// A yes/no question (dialogs.rs, v0.7).
    Confirm,
    Paste,
    UiRequest,
    /// "Explain last failure" (ai.rs).
    Ai,
    Context(crate::model::ContextPick),
    Settings,
    Palette,
    History,
    Picker,
    Activity,
    /// Agent worktree review (review/): a full-workspace overlay.
    Review,
    /// Agents overview (agents.rs, v0.6).
    Agents,
    /// Layout picker (layouts.rs, v0.7).
    Layouts,
    /// One task given to several agents (fleet.rs, v0.7).
    Fleet,
    /// Find in all panes (find_all.rs, v0.9).
    FindAll,
}

fn top_modal(state: &AppState) -> Option<Modal> {
    let o = &state.overlays;
    if state.confirm.is_some() {
        Some(Modal::Confirm)
    } else if state.paste_confirm.is_some() {
        Some(Modal::Paste)
    } else if state.ui_request.is_some() {
        Some(Modal::UiRequest)
    } else if state.ai.is_some() {
        Some(Modal::Ai)
    } else if let Some(c) = state.context {
        Some(Modal::Context(c))
    } else if o.settings {
        Some(Modal::Settings)
    } else if o.review && !o.palette {
        Some(Modal::Review)
    } else if o.palette {
        Some(Modal::Palette)
    } else if o.history {
        Some(Modal::History)
    } else if o.find_all {
        Some(Modal::FindAll)
    } else if o.picker {
        Some(Modal::Picker)
    } else if o.layouts {
        Some(Modal::Layouts)
    } else if o.fleet {
        Some(Modal::Fleet)
    } else if o.agents {
        Some(Modal::Agents)
    } else if o.activity {
        Some(Modal::Activity)
    } else {
        None
    }
}

#[derive(Default)]
pub struct Chrome {
    m: Measurer,
    theme: Resolved,
    theme_src: Option<(lb_proto::Theme, bool)>,
    last_modal: Option<Modal>,
    last_window: Rect,
    last_scale: f32,
    search_was_open: bool,
    pub tabbar: tabbar::TabBar,
    pub sidebar: sidebar::Sidebar,
    pub finder: finder::Finder,
    pub find_all: find_all::FindAll,
    pub activity: activity::ActivityView,
    pub agents: agents::AgentsView,
    pub fleet: fleet::FleetView,
    pub settings: settings::SettingsView,
    pub search: search::SearchField,
    pub toast: toast::Toast,
    tips: tip::Tips,
    /// What the pointer is on in a pane: the target of a link, the state of a command.
    pub in_pane: Option<String>,
    /// "Explain last failure" overlay state (ai.rs).
    pub ai: ai::AiPanel,
    /// Runbook side panel (docked right while open).
    pub runbook: runbook::RunbookPanel,
    pub review: crate::review::ReviewView,
    /// (v0.6) SSH passphrase / host-key prompt (set by app/domains.rs).
    pub ssh: ssh_prompt::SshPromptView,
    pub layouts: layouts::LayoutsPicker,
    /// The window with nothing open, and the first-run card.
    pub empty: empty::EmptyView,
    /// Keyboard focus of the open dialog's buttons.
    buttons: dialogs::Buttons,
}

impl Chrome {
    /// The top modal: the SSH prompt (state the chrome owns), else what `state` asks for.
    fn modal(&self, state: &AppState) -> Option<Modal> {
        if self.ssh.is_open() {
            Some(Modal::Ssh)
        } else {
            top_modal(state)
        }
    }

    pub fn layout(&mut self, window: Rect, state: &AppState) -> ChromeLayout {
        self.last_window = window;
        let mut l = layout(window, state);
        self.runbook.carve(&mut l.workspace);
        l
    }

    /// The resolved theme (cached; re-resolved when `state.theme` changes).
    pub fn theme(&mut self, state: &AppState) -> &Resolved {
        let same = |(t, c): &(lb_proto::Theme, bool)| *t == state.theme && *c == state.contrast;
        if !self.theme_src.as_ref().is_some_and(same) {
            self.theme = Resolved::from_theme(&state.theme);
            if state.contrast {
                self.theme = self.theme.clone().with_more_contrast();
            }
            self.theme_src = Some((state.theme.clone(), state.contrast));
        }
        &self.theme
    }

    /// The small surfaces for the accessibility tree.
    pub fn a11y_ui(&self, state: &AppState) -> crate::a11y::overlays::UiSnap {
        crate::a11y::overlays::UiSnap {
            dialog_yes: self.buttons.yes,
            layouts: (self.modal(state) == Some(Modal::Layouts))
                .then(|| self.layouts.a11y_view(state)),
            fleet: (self.modal(state) == Some(Modal::Fleet)).then(|| self.fleet.a11y_view(state)),
            undo: self.toast.undoable(),
            empty: self.empty.a11y_view(state),
            list: if state.overlays.agents {
                self.agents.a11y_view()
            } else {
                self.activity.a11y_view()
            },
        }
    }

    /// The caret of the text field being typed in, as drawn last (for the input method).
    pub fn caret(&self) -> Option<Rect> {
        self.m.caret
    }

    pub fn wants_keyboard(&self, state: &AppState) -> bool {
        self.modal(state).is_some()
            || self.tabbar.editing()
            || self.runbook.focused()
            || (state.search.is_some() && self.search.focused())
    }

    /// Of what [`Self::wants_keyboard`] covers: letters are commands there (`j` in the review, `s` in a
    /// runbook), not text.
    pub fn takes_letters(&self, state: &AppState) -> bool {
        match self.modal(state) {
            Some(m) => m == Modal::Review && self.review.takes_letters(),
            None => {
                self.runbook.focused()
                    && !self.tabbar.editing()
                    && !(state.search.is_some() && self.search.focused())
            }
        }
    }

    /// Empty tab-bar space where the core may start a native window drag (and zoom on
    /// double-click).
    pub fn is_window_drag_region(&self, pos: (f32, f32), state: &AppState) -> bool {
        self.modal(state).is_none()
            && self
                .tabbar
                .is_drag_region(&layout(self.last_window, state), pos)
    }

    pub fn wants_mouse(&self, pos: (f32, f32), state: &AppState) -> bool {
        if self.modal(state).is_some() {
            return true;
        }
        if [self.toast.rect(), self.empty.rect()]
            .into_iter()
            .flatten()
            .any(|r| r.contains(pos))
        {
            return true;
        }
        let l = layout(self.last_window, state);
        let over_search = state.search.is_some()
            && state
                .focused_pane_rect
                .is_some_and(|r| search::field_rect(r).contains(pos));
        over_search
            || l.tabbar.contains(pos)
            || l.sidebar.is_some_and(|r| r.contains(pos))
            || l.statusbar.is_some_and(|r| r.contains(pos))
            || self.runbook.rect().is_some_and(|r| r.contains(pos))
    }

    pub fn draw(
        &mut self,
        p: &mut dyn Painter,
        input: &Input,
        state: &AppState,
        l: &ChromeLayout,
    ) -> Vec<Intent> {
        self.theme(state);
        if state.scale != self.last_scale {
            // Glyph metrics can change with the backing scale.
            self.m.clear();
            self.last_scale = state.scale;
        }
        let modal = self.modal(state);
        let opened = modal.is_some() && modal != self.last_modal;
        self.last_modal = modal;
        self.m.caret = None;

        let mut out = Vec::new();
        let window = Rect::new(
            l.tabbar.x,
            l.tabbar.y,
            l.tabbar.w,
            l.workspace
                .bottom()
                .max(l.statusbar.map_or(0.0, |s| s.bottom()))
                - l.tabbar.y,
        );
        // While a modal is up, the surfaces underneath see no mouse and no keys.
        let quiet = Input {
            mouse: (-1e6, -1e6),
            time: input.time,
            ..Default::default()
        };
        let under = if modal.is_some() { &quiet } else { input };
        let mut cx = Ctx {
            p,
            m: &mut self.m,
            input: under,
            state,
            t: &self.theme,
            out: &mut out,
            keys: modal.is_none(),
            window,
            redraw_in: None,
            tip: None,
        };

        self.tabbar.draw(&mut cx, l);
        if let Some(r) = l.sidebar {
            self.sidebar.draw(&mut cx, r);
        }
        if let Some(r) = l.statusbar {
            statusbar::draw(&mut cx, r);
        }
        if let (Some(sv), Some(pane)) = (&state.search, state.focused_pane_rect) {
            let opened = !self.search_was_open;
            self.search.draw(&mut cx, sv, pane, opened);
        }
        self.search_was_open = state.search.is_some();
        self.runbook.draw(&mut cx);
        self.empty.draw(&mut cx, l.workspace);

        if let Some(m) = modal {
            cx.input = input;
            cx.keys = true;
            // Scrim; a click on it closes the modal (except prompts, which must be answered).
            // Popovers (activity) float without dimming; dialogs get a scrim.
            if m != Modal::Activity {
                cx.p.rect(window, 0.0, cx.t.scrim);
            }
            match m {
                Modal::Ssh => self.ssh.draw(&mut cx),
                Modal::Confirm => {
                    if let Some(c) = &state.confirm {
                        if opened {
                            self.buttons = dialogs::Buttons::new(!c.danger);
                        }
                        dialogs::confirm(&mut cx, c, &mut self.buttons);
                    }
                }
                Modal::Paste => {
                    if let Some(pc) = &state.paste_confirm {
                        if opened {
                            self.buttons = dialogs::Buttons::new(true);
                        }
                        dialogs::paste_confirm(&mut cx, pc, &mut self.buttons);
                    }
                }
                Modal::Context(c) => self.finder.draw_context(&mut cx, c, opened),
                Modal::UiRequest => self.finder.draw_request(&mut cx, opened),
                Modal::Ai => {
                    if let Some(v) = &state.ai {
                        self.ai.draw(&mut cx, v);
                    }
                }
                Modal::Palette => self.finder.draw_palette(&mut cx, opened),
                Modal::Picker => self.finder.draw_picker(&mut cx, opened),
                Modal::History => self.finder.draw_history(&mut cx, opened),
                Modal::FindAll => self.find_all.draw(&mut cx, opened),
                Modal::Settings => self.settings.draw(&mut cx, opened),
                Modal::Activity => self.activity.draw(&mut cx, l, opened),
                Modal::Agents => self.agents.draw(&mut cx, opened),
                Modal::Layouts => self.layouts.draw(&mut cx, opened),
                Modal::Fleet => self.fleet.draw(&mut cx, opened),
                Modal::Review => self.review.draw(&mut cx, l.workspace, opened),
            }
        }

        // Notices float over everything and always see the mouse.
        cx.input = input;
        let bottom = l.statusbar.map_or(window.bottom(), |s| s.y);
        self.toast.card = self.empty.rect().filter(|_| cx.state.focus.is_some());
        self.toast.draw(&mut cx, bottom);
        if let Some(s) = &self.in_pane
            && modal.is_none()
            && cx.tip.is_none()
        {
            cx.tip = Some(tip::Tip::at_pointer(input.mouse, s));
        }
        self.tips.draw(&mut cx);

        if let Some(s) = cx.redraw_in {
            out.push(Intent::RedrawIn(s));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn layout_default_has_no_sidebar_or_statusbar() {
        let st = fixture();
        let l = layout(Rect::new(0.0, 0.0, 1200.0, 800.0), &st);
        assert_eq!(l.sidebar, None);
        assert_eq!(l.statusbar, None);
        assert_eq!(l.tabbar, Rect::new(0.0, 0.0, 1200.0, TABBAR_H));
        assert_eq!(
            l.workspace,
            Rect::new(0.0, TABBAR_H, 1200.0, 800.0 - TABBAR_H)
        );
    }

    #[test]
    fn layout_with_sidebar_and_statusbar_tiles_window() {
        let mut st = fixture();
        st.sidebar_open = true;
        st.status_bar = true;
        let w = Rect::new(0.0, 0.0, 1200.0, 800.0);
        let l = layout(w, &st);
        let sb = l.sidebar.unwrap();
        let bar = l.statusbar.unwrap();
        assert_eq!(sb, Rect::new(0.0, TABBAR_H, SIDEBAR_W, 800.0 - TABBAR_H));
        assert_eq!(l.workspace.x, SIDEBAR_W);
        assert_eq!(l.workspace.w + sb.w, 1200.0);
        assert_eq!(bar.bottom(), 800.0);
        assert_eq!(l.workspace.bottom(), bar.y);
        // Every value lands on whole pixels on the 4 px grid.
        for v in [sb.w, bar.h, l.tabbar.h] {
            assert_eq!(v % GRID, 0.0);
        }
    }

    #[test]
    fn narrow_window_drops_sidebar() {
        let mut st = fixture();
        st.sidebar_open = true;
        let l = layout(Rect::new(0.0, 0.0, 400.0, 300.0), &st);
        assert!(l.sidebar.is_none());
    }

    #[test]
    fn keyboard_and_mouse_capture() {
        let mut st = fixture();
        let mut c = Chrome::default();
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        assert!(!c.wants_keyboard(&st));
        assert!(c.wants_mouse((500.0, 10.0), &st), "tab bar");
        assert!(!c.wants_mouse((500.0, 400.0), &st), "pane area");
        st.overlays.palette = true;
        assert!(c.wants_keyboard(&st));
        assert!(c.wants_mouse((500.0, 400.0), &st));
        let _ = l;
    }

    #[test]
    fn idle_frame_is_cheap_and_quiet() {
        let st = fixture();
        let mut c = Chrome::default();
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let mut p = Recorder::default();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        let first = p.measures;
        p.clear();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        assert_eq!(
            p.measures, 0,
            "second frame re-measured text (first frame: {first})"
        );
        assert_eq!(p.count_shadows(), 0, "no shadows without overlays");
        assert_eq!(p.clip_depth, 0);
    }

    #[test]
    fn modal_blocks_input_underneath() {
        let mut st = fixture();
        st.overlays.activity = true;
        let mut c = Chrome::default();
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let mut p = Recorder::default();
        // Click where the "+" new-tab button would be: must not create a tab.
        let input = Input {
            mouse: (l.tabbar.x + 400.0, 18.0),
            clicked: true,
            down: true,
            ..Default::default()
        };
        let out = c.draw(&mut p, &input, &st, &l);
        assert!(
            !out.iter()
                .any(|i| matches!(i, Intent::Action { name, .. } if name == "tab.new")),
            "{out:?}"
        );
    }

    #[test]
    fn busy_frame_stays_cached_and_fast() {
        let mut st = fixture();
        st.sidebar_open = true;
        st.status_bar = true;
        st.overlays.palette = true;
        let mut c = Chrome::default();
        let l = c.layout(Rect::new(0.0, 0.0, 1400.0, 900.0), &st);
        let mut p = Recorder::default();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        let n = 200;
        let t0 = std::time::Instant::now();
        for i in 0..n {
            p.clear();
            let input = Input {
                mouse: (300.0 + i as f32, 300.0),
                time: i as f64 * 0.016,
                ..Default::default()
            };
            let _ = c.draw(&mut p, &input, &st, &l);
            assert_eq!(p.measures, 0, "frame {i} measured text again");
        }
        let per = t0.elapsed() / n;
        // Debug build, recording painter included; release is several times faster.
        assert!(per.as_micros() < 2000, "{per:?} per frame");
    }

    #[test]
    fn modal_priority_and_snapshot() {
        let mut st = fixture();
        st.overlays.palette = true;
        st.overlays.activity = true;
        let mut c = Chrome::default();
        let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &st);
        let mut p = Recorder::default();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        assert_eq!(p.count_shadows(), 1, "exactly one overlay at a time");
        assert!(p.has_text("Split right"), "palette wins over activity");
        let dump = p.dump();
        // Scrim covers the window, then the panel (shadow, fill, hairline).
        assert!(dump.contains("rect 0,0 1000x700 r0"), "{dump}");
        let panel = dump.lines().position(|l| l.starts_with("shadow")).unwrap();
        assert!(dump.lines().nth(panel + 1).unwrap().starts_with("rect"));
        assert!(dump.lines().nth(panel + 2).unwrap().starts_with("border"));
        // A paste confirmation pre-empts everything.
        st.paste_confirm = Some(crate::model::PasteConfirm {
            bytes: 6 << 20,
            preview: "x".repeat(50),
        });
        p.clear();
        let _ = c.draw(&mut p, &Input::default(), &st, &l);
        assert!(p.has_text("Paste 6.0 MB?"));
        assert!(!p.has_text("Split right"));
    }
}
