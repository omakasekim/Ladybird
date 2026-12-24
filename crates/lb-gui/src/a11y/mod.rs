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
pub mod overlays;
mod settings;
#[cfg(test)]
mod tests;
pub mod tree;

pub use tree::{Builder, FinderKind, FinderSnap, PaneSnap, Snapshot, Target};

use crate::model::Intent;
use crate::review::a11y::Act;
use accesskit::{Action, ActionRequest};
use std::time::Instant;

/// What the app does for one accessibility action.
#[derive(Debug, Default)]
pub struct Effect {
    pub intents: Vec<Intent>,
    /// Select this row of the open finder list.
    pub finder_select: Option<usize>,
    /// Then choose it (as if Enter was pressed).
    pub finder_choose: bool,
    /// Requests to the settings panel, done on its next frame.
    pub settings: Vec<crate::chrome::settings::Ask>,
    /// The same for the layout picker, and text for its field.
    pub layouts: Option<crate::chrome::layouts::Ask>,
    pub layouts_text: Option<String>,
    /// The same for the fleet panel.
    pub fleet: Option<crate::chrome::fleet::Ask>,
}

/// Translates an action on a known node into what the app should do.
pub fn effect(target: &Target, req: &ActionRequest) -> Effect {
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
        (Target::Settings(does), _) => e.settings.extend(settings::ask(does, req)),
        (Target::Paste(yes), Action::Click) => e.intents.push(Intent::PasteConfirm(*yes)),
        (Target::Confirm(yes), Action::Click) => e.intents.push(Intent::Confirm(*yes)),
        (Target::Layouts(a), Action::Click) => e.layouts = Some(*a),
        (Target::Layouts(a @ crate::chrome::layouts::Ask::Select(_)), Action::Focus) => {
            e.layouts = Some(*a);
        }
        (Target::Fleet(a), Action::Click) => e.fleet = Some(*a),
        (Target::Fleet(a @ crate::chrome::fleet::Ask::Select(_)), Action::Focus) => {
            e.fleet = Some(*a);
        }
        // Moving to a file does not mark it.
        (Target::Fleet(crate::chrome::fleet::Ask::Toggle(i)), Action::Focus) => {
            e.fleet = Some(crate::chrome::fleet::Ask::Select(*i));
        }
        (Target::LayoutsField, _) => e.layouts_text = overlays::field_text(req),
        (Target::Action(name), Action::Click) => e.intents.push(Intent::Action {
            name: (*name).into(),
            args: serde_json::Value::Null,
        }),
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
