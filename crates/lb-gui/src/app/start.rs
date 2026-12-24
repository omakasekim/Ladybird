//! The first moments of a window: the colours of its first frame, whether this is the first start
//! ever, and when the card of that start (chrome/empty.rs) makes way.

use std::path::Path;

use lb_proto::{Appearance, ConfigResult, Theme};
use serde::{Deserialize, Serialize};

use super::App;
use crate::chrome::style::RectExt;
use crate::render::mono;
use crate::theme;
use crate::ui::Rect;

/// No server and no window ever used this home: the first window shows its card. Whatever
/// happens next leaves one of these files, so the card never comes back by itself.
pub(crate) fn is_first(home: &Path) -> bool {
    const TRACES: &[&str] = &[
        "server.json",
        "server.log",
        "state.json",
        "state.journal",
        "history.db",
        "gui-recents.json",
        "gui-servers.json",
        LOOK,
    ];
    TRACES.iter().all(|f| !home.join(f).exists())
}

const LOOK: &str = "gui-theme.json";

/// The themes for a light and a dark system, as they were last time. The server says which they
/// are a moment after the window is there; a window that starts in other colours flashes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Look {
    light: Theme,
    dark: Theme,
}

impl Look {
    fn load(home: &Path) -> Option<Look> {
        serde_json::from_slice(&std::fs::read(home.join(LOOK)).ok()?).ok()
    }

    /// Nothing is known yet: Ladybird's own themes.
    fn builtin() -> Option<Look> {
        let of = |a: Appearance| theme::builtin().into_iter().find(|t| t.appearance == a);
        Some(Look {
            light: of(Appearance::Light)?,
            dark: of(Appearance::Dark)?,
        })
    }
}

impl App {
    /// Before the first frame, once the system's appearance is known.
    pub(crate) fn first_look(&mut self) {
        self.look = Look::load(&self.home);
        self.pick_theme();
    }

    /// The config a server sent. The one a window starts with has no settings.
    fn server_config(&self) -> Option<&ConfigResult> {
        let c = self.state.config.as_ref();
        c.filter(|c| !c.settings.is_null())
    }

    /// The theme for the system as it is now.
    pub(crate) fn theme_now(&self) -> Option<Theme> {
        if let Some(c) = self.server_config() {
            return self.find_theme(&theme::effective_theme_name(c, self.system_dark));
        }
        let l = self.look.clone().or_else(Look::builtin)?;
        let dark = self.system_dark.unwrap_or(true);
        Some(if dark { l.dark } else { l.light })
    }

    /// Keeps what the next window starts with. Writes only what changed.
    pub(crate) fn keep_look(&mut self) {
        let Some(c) = self.server_config() else {
            return;
        };
        let of = |dark| self.find_theme(&theme::effective_theme_name(c, Some(dark)));
        let (Some(light), Some(dark)) = (of(false), of(true)) else {
            return;
        };
        let look = Some(Look { light, dark });
        if self.look == look {
            return;
        }
        let kept = serde_json::to_vec(&look).map_err(std::io::Error::other);
        let path = self.home.join(LOOK);
        if let Err(e) = kept.and_then(|b| lb_common::fs::write_atomic(&path, &b, 0o600)) {
            lb_common::errln!("ladybird: {}: {e}", path.display());
        }
        self.look = look;
    }

    /// Somebody is at work where the card stands (a program printed there, or fills the screen):
    /// it goes, and does not cover a single letter.
    pub(crate) fn card_makes_way(&mut self) {
        let Some(card) = self.chrome.empty.makes_way() else {
            return;
        };
        let (Some(focus), Some(r)) = (&self.state.focus, &self.r) else {
            return;
        };
        let s = self.scale();
        let card = Rect::new(card.x * s, card.y * s, card.w * s, card.h * s);
        let cell = r.glyphs.fonts.cell;
        let (pad_x, pad_y) = self.pads();
        let below = |p: &crate::layout::PaneRect| {
            let key = (focus.server.clone(), p.pane.clone());
            let Some(v) = self.panes.get(&key) else {
                return false;
            };
            let at = |px: f32, size: f32| (px / size).floor().max(0.0) as usize;
            let left = at(card.x - p.rect.x - pad_x, cell.w);
            let top = at(card.y - p.rect.y - pad_y, cell.h);
            let last = at(card.bottom() - p.rect.y - pad_y, cell.h);
            v.term.with(|t| {
                let rows = usize::from(t.rows());
                t.modes().alt_screen
                    || (top..=last).take_while(|r| *r < rows).any(|row| {
                        let line = t.viewport_to_abs(row);
                        mono::cells(t.text_abs(line, line).trim_end()) > left
                    })
            })
        };
        let mut panes = self.layout.panes.iter();
        if panes.any(|p| p.rect.overlaps(card) && below(p)) {
            self.chrome.empty.welcome = false;
        }
    }
}
