//! Screen reader support through AccessKit (VoiceOver on macOS, UIA on Windows, AT-SPI on
//! Linux).
//!
//! - `tree` turns a snapshot of the app into AccessKit nodes and diffs them, so an update
//!   carries only what changed (a keystroke echo sends one text row, not the window).
//! - `live` turns pane status changes into throttled live-region announcements.
//! - [`A11y`] owns the platform adapter. AccessKit activates lazily: until assistive tech asks
//!   for the tree, `update_if_active` never runs our builder, so a frame without a screen
//!   reader pays one branch.
//!
//! Actions (VoiceOver "press" on a tab, picking a palette row, flipping a switch) come back as
//! [`Effect`]s that the app applies with its normal intent path.

mod glue;
pub mod live;
#[cfg(test)]
mod tests;
pub mod tree;

pub use tree::{Builder, FinderKind, FinderSnap, PaneSnap, Snapshot, Target};

use crate::chrome::settings::config_server;
use crate::model::{AppState, Intent};
use crate::review::a11y::Act;
use accesskit::{Action, ActionData, ActionRequest};
use std::time::Instant;

/// Font size range of the settings stepper (same as the settings panel).
pub const FONT_MIN: f32 = 8.0;
pub const FONT_MAX: f32 = 32.0;

/// What the app does for one accessibility action.
#[derive(Debug, Default)]
pub struct Effect {
    pub intents: Vec<Intent>,
    /// Select this row of the open finder list.
    pub finder_select: Option<usize>,
    /// Then choose it (as if Enter was pressed).
    pub finder_choose: bool,
}

fn set_setting(st: &AppState, key: &str, value: serde_json::Value) -> Option<Intent> {
    Some(Intent::Call {
        server: config_server(st)?,
        method: "config.set".into(),
        params: serde_json::json!({ "key": key, "value": value }),
    })
}

/// Translates an action on a known node into what the app should do.
pub fn effect(target: &Target, req: &ActionRequest, st: &AppState) -> Effect {
    let mut e = Effect::default();
    match (target, req.action) {
        (Target::Focus(f), Action::Click | Action::Focus) => {
            e.intents.push(Intent::Focus(f.clone()));
        }
        (Target::FinderRow(i), Action::Focus) => e.finder_select = Some(*i),
        (Target::FinderRow(i), Action::Click) => {
            e.finder_select = Some(*i);
            e.finder_choose = true;
        }
        (Target::Toggle(key, on), Action::Click) => {
            e.intents
                .extend(set_setting(st, key, serde_json::json!(!on)));
        }
        (Target::FontSize, a @ (Action::Increment | Action::Decrement | Action::SetValue)) => {
            let v = match (a, &req.data) {
                (Action::Increment, _) => st.font_size + 1.0,
                (Action::Decrement, _) => st.font_size - 1.0,
                (_, Some(ActionData::NumericValue(v))) => *v as f32,
                _ => return e,
            };
            let v = v.round().clamp(FONT_MIN, FONT_MAX);
            e.intents.push(Intent::SetFontSize(v));
            e.intents
                .extend(set_setting(st, "font.size", serde_json::json!(v)));
        }
        (Target::Paste(yes), Action::Click) => e.intents.push(Intent::PasteConfirm(*yes)),
        (Target::Ai(None), Action::Click) => e.intents.push(Intent::AiClose),
        (Target::Ssh(id, accept), Action::Click) => e.intents.push(Intent::SshPrompt {
            id: *id,
            accept: *accept,
            text: crate::model::Secret::default(),
        }),
        (Target::Ai(Some(text)), Action::Click) => e
            .intents
            .push(Intent::AiPasteCommand { text: text.clone() }),
        (Target::Activity(f), Action::Click) => {
            e.intents.push(Intent::Focus(f.clone()));
            e.intents.push(Intent::SetOverlay {
                which: crate::model::Overlay::Activity,
                open: false,
            });
        }
        (Target::Agents(f), Action::Click) => {
            e.intents.push(Intent::Focus(f.clone()));
            e.intents.push(Intent::SetOverlay {
                which: crate::model::Overlay::Agents,
                open: false,
            });
        }
        (Target::Block(f, id), Action::Click | Action::Focus) => {
            e.intents.push(Intent::Focus(f.clone()));
            e.intents.push(Intent::Action {
                name: "block.goto".into(),
                args: serde_json::json!({ "id": id }),
            });
        }
        // Selecting a file or hunk may follow focus; buttons act only on a press (and then
        // only open the confirmation: review/mod.rs).
        (Target::Review(a @ (Act::File(_) | Act::Hunk(_))), Action::Click | Action::Focus)
        | (Target::Review(a), Action::Click) => {
            e.intents.push(Intent::Action {
                name: "review.ax".into(),
                args: a.args(),
            });
        }
        (Target::Locale(code), Action::Click) => {
            e.intents
                .extend(set_setting(st, "locale", serde_json::json!(code)));
        }
        _ => {}
    }
    e
}

/// The platform adapter plus the tree builder.
#[derive(Default)]
pub struct A11y {
    adapter: Option<accesskit_winit::Adapter>,
    pub builder: Builder,
}

impl A11y {
    /// Creates the adapter. Must run before the window is first shown.
    pub fn attach<T: From<accesskit_winit::Event> + Send + 'static>(
        &mut self,
        el: &winit::event_loop::ActiveEventLoop,
        window: &winit::window::Window,
        proxy: winit::event_loop::EventLoopProxy<T>,
    ) {
        self.adapter = Some(accesskit_winit::Adapter::with_event_loop_proxy(
            el, window, proxy,
        ));
    }

    /// Forwards window events the adapter tracks (focus, resize).
    pub fn process_event(
        &mut self,
        window: &winit::window::Window,
        ev: &winit::event::WindowEvent,
    ) {
        if let Some(a) = &mut self.adapter {
            a.process_event(window, ev);
        }
    }

    /// Pushes an update if assistive tech is listening. `snap` runs only in that case.
    pub fn update<'a>(&mut self, now: Instant, snap: impl FnOnce(&Builder) -> Snapshot<'a>) {
        let Some(a) = &mut self.adapter else { return };
        let b = &mut self.builder;
        a.update_if_active(|| {
            let s = snap(b);
            b.update(&s, now)
        });
    }
}
