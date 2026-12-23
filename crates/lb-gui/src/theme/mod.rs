//! Theme resolution: `lb_proto::Theme` (hex strings) -> ready-to-draw `Rgba` tokens for the
//! terminal and the chrome. Interaction colours (hover, pressed, scrim, shadow) are derived from
//! the theme's own background and foreground, so any user theme looks right in light and dark.

pub mod contrast;
pub mod presets;

/// Built-in themes ("Ladybird Night", "Ladybird Day"), the fallback before `themes.list` arrives.
pub fn builtin() -> Vec<Theme> {
    presets::all()
}

use crate::ui::Rgba;
use lb_proto::{Appearance, Theme};

/// Every colour the GUI draws with, resolved once per theme change.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub name: String,
    pub dark: bool,

    // Terminal.
    pub bg: Rgba,
    pub fg: Rgba,
    pub cursor: Rgba,
    /// Text drawn on top of a block cursor.
    pub cursor_text: Rgba,
    pub selection: Rgba,
    pub ansi: [Rgba; 16],
    /// SGR 2 (faint) foreground.
    pub dim_fg: Rgba,

    // Chrome surfaces.
    /// Tab bar / title bar strip.
    pub chrome_bg: Rgba,
    /// Sidebar background.
    pub sidebar: Rgba,
    /// Overlay panels (palette, picker, settings, activity).
    pub surface: Rgba,
    /// Raised controls inside a surface (inputs, active tab, buttons).
    pub surface2: Rgba,
    /// 1 px separators and outlines.
    pub hairline: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub text_faint: Rgba,
    pub accent: Rgba,
    /// Text on an accent fill.
    pub accent_text: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    /// Selected row in a list (neutral; the accent is kept for few things).
    pub selected: Rgba,
    pub scrim: Rgba,
    pub shadow: Rgba,
    pub focus_ring: Rgba,

    // Status.
    pub idle: Rgba,
    pub working: Rgba,
    pub waiting: Rgba,
    pub done: Rgba,
    pub failed: Rgba,

    // Terminal decorations (drawn by the core).
    /// Thin gutter mark next to a failed command block.
    pub gutter_failed: Rgba,
    /// Background tint for search matches / the current match.
    pub search_match: Rgba,
    pub search_current: Rgba,
    /// Underline + text for hovered OSC 8 links and file links.
    pub link: Rgba,
    /// Hint-mode label pill.
    pub hint_bg: Rgba,
    pub hint_text: Rgba,
}

/// Parses `#rgb`, `#rrggbb` or `#rrggbbaa` (leading `#` optional). sRGB 0..1.
pub fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.trim().trim_start_matches('#');
    if !h.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    let nib = |i: usize| {
        let v = u8::from_str_radix(h.get(i..i + 1)?, 16).ok()?;
        Some(v * 17)
    };
    let (r, g, b, a) = match h.len() {
        3 => (nib(0)?, nib(1)?, nib(2)?, 255),
        6 => (byte(0)?, byte(2)?, byte(4)?, 255),
        8 => (byte(0)?, byte(2)?, byte(4)?, byte(6)?),
        _ => return None,
    };
    Some(Rgba([
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]))
}

/// Linear interpolation in sRGB space (good enough for UI tints).
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let mut o = [0.0; 4];
    for (i, v) in o.iter_mut().enumerate() {
        *v = a.0[i] + (b.0[i] - a.0[i]) * t;
    }
    Rgba(o)
}

pub fn with_alpha(c: Rgba, a: f32) -> Rgba {
    Rgba([c.0[0], c.0[1], c.0[2], a.clamp(0.0, 1.0)])
}

/// Relative luminance (WCAG), 0..1.
pub fn luminance(c: Rgba) -> f32 {
    contrast::luminance(c.0)
}

pub fn contrast(a: Rgba, b: Rgba) -> f32 {
    contrast::ratio_lum(luminance(a), luminance(b))
}

const BLACK: Rgba = Rgba([0.0, 0.0, 0.0, 1.0]);
const WHITE: Rgba = Rgba([1.0, 1.0, 1.0, 1.0]);

impl Resolved {
    pub fn from_theme(t: &Theme) -> Resolved {
        let night = presets::night();
        let day = presets::day();
        // Missing or malformed values fall back to the matching built-in.
        let base = if t.appearance == Appearance::Light {
            &day
        } else {
            &night
        };
        let col = |v: &str, fallback: &str| {
            parse_hex(v)
                .or_else(|| parse_hex(fallback))
                .unwrap_or(BLACK)
        };

        let bg = col(&t.background, &base.background);
        let fg = col(&t.foreground, &base.foreground);
        // Trust the actual colours over the declared appearance.
        let dark = luminance(bg) < 0.4;

        let mut ansi = [BLACK; 16];
        for (i, slot) in ansi.iter_mut().enumerate() {
            let fb = base.ansi.get(i).map(String::as_str).unwrap_or("#808080");
            *slot = col(t.ansi.get(i).map(String::as_str).unwrap_or(fb), fb);
        }

        let accent = col(&t.ui.accent, &base.ui.accent);
        let muted = col(&t.ui.muted, &base.ui.muted);
        let cursor = col(&t.cursor, &base.cursor);

        let (chrome_bg, surface, surface2) = if dark {
            (mix(bg, BLACK, 0.22), mix(bg, fg, 0.045), mix(bg, fg, 0.085))
        } else {
            (mix(bg, BLACK, 0.03), mix(bg, WHITE, 0.85), WHITE)
        };

        let pick_text_on = |c: Rgba| {
            if contrast(c, WHITE) >= contrast(c, BLACK) * 0.6 {
                WHITE
            } else {
                BLACK
            }
        };

        let failed = col(&t.ui.failed, &base.ui.failed);
        let waiting = col(&t.ui.waiting, &base.ui.waiting);
        let link = if dark {
            mix(
                col(&t.ansi.get(12).cloned().unwrap_or_default(), "#7fa6f5"),
                fg,
                0.15,
            )
        } else {
            mix(
                col(&t.ansi.get(4).cloned().unwrap_or_default(), "#2f63c9"),
                fg,
                0.1,
            )
        };

        Resolved {
            name: t.name.clone(),
            dark,
            bg,
            fg,
            cursor,
            cursor_text: pick_text_on(cursor),
            selection: col(&t.selection, &base.selection),
            ansi,
            dim_fg: mix(fg, bg, 0.4),
            chrome_bg,
            sidebar: col(&t.ui.sidebar, &base.ui.sidebar),
            surface,
            surface2,
            hairline: col(&t.ui.border, &base.ui.border),
            text: fg,
            text_muted: muted,
            text_faint: mix(muted, bg, 0.14),
            accent,
            accent_text: pick_text_on(accent),
            hover: with_alpha(fg, if dark { 0.06 } else { 0.05 }),
            pressed: with_alpha(fg, if dark { 0.11 } else { 0.09 }),
            selected: with_alpha(fg, if dark { 0.085 } else { 0.07 }),
            scrim: with_alpha(BLACK, if dark { 0.38 } else { 0.14 }),
            shadow: with_alpha(BLACK, if dark { 0.5 } else { 0.16 }),
            focus_ring: with_alpha(accent, 0.85),
            idle: mix(muted, bg, 0.3),
            working: col(&t.ui.working, &base.ui.working),
            waiting,
            done: col(&t.ui.done, &base.ui.done),
            failed,
            gutter_failed: with_alpha(failed, 0.9),
            search_match: with_alpha(waiting, if dark { 0.28 } else { 0.30 }),
            search_current: with_alpha(waiting, if dark { 0.62 } else { 0.55 }),
            link,
            hint_bg: accent,
            hint_text: pick_text_on(accent),
        }
    }

    /// The same colours, further apart (setting `increase_contrast`): secondary text comes
    /// close to the main text, lines and fills show clearly, the focus ring is solid.
    pub fn with_more_contrast(mut self) -> Resolved {
        let strong = |c: Rgba, on: Rgba, want: f32| {
            // Toward black or white, whichever is further from the background.
            let to = if luminance(on) < 0.4 { WHITE } else { BLACK };
            (0..=10)
                .map(|i| mix(c, to, i as f32 / 10.0))
                .find(|c| contrast(*c, on) >= want)
                .unwrap_or(to)
        };
        let on = self.surface2;
        self.text = strong(self.text, on, 12.0);
        self.text_muted = strong(self.text_muted, on, 7.0);
        self.text_faint = strong(self.text_faint, on, 4.6);
        self.hairline = strong(self.hairline, self.surface, 3.0);
        self.idle = strong(self.idle, on, 3.0);
        for c in [
            &mut self.working,
            &mut self.waiting,
            &mut self.done,
            &mut self.failed,
            &mut self.link,
        ] {
            *c = strong(*c, on, 4.6);
        }
        self.focus_ring = strong(self.accent, self.surface, 3.0);
        let fill = |a: f32| with_alpha(self.fg, a);
        (self.hover, self.pressed, self.selected) = (fill(0.12), fill(0.22), fill(0.18));
        self.scrim = with_alpha(BLACK, if self.dark { 0.6 } else { 0.35 });
        self
    }

    /// Colour for a pane status.
    pub fn status(&self, s: lb_proto::model::StatusState) -> Rgba {
        use lb_proto::model::StatusState::*;
        match s {
            Idle => self.idle,
            Working => self.working,
            Waiting => self.waiting,
            Done => self.done,
            Failed => self.failed,
        }
    }
}

impl Default for Resolved {
    fn default() -> Self {
        Resolved::from_theme(&presets::night())
    }
}

/// The theme to use: `theme`, or with `follow_system_appearance` the `theme_dark` /
/// `theme_light` setting matching the system appearance (`theme_dark` defaults to `theme`).
pub fn effective_theme_name(c: &lb_proto::ConfigResult, system_dark: Option<bool>) -> String {
    let s = &c.settings;
    let follow = s
        .get("follow_system_appearance")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let pick = |key: &str| {
        s.get(key)
            .and_then(|v| v.as_str())
            .filter(|n| !n.is_empty())
    };
    match (follow, system_dark) {
        (true, Some(true)) => pick("theme_dark").unwrap_or(&c.theme).to_string(),
        (true, Some(false)) => pick("theme_light").unwrap_or(&c.theme).to_string(),
        _ => c.theme.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_forms() {
        assert_eq!(parse_hex("#fff"), Some(Rgba([1.0, 1.0, 1.0, 1.0])));
        assert_eq!(parse_hex("000000"), Some(Rgba([0.0, 0.0, 0.0, 1.0])));
        let c = parse_hex("#ff000080").unwrap();
        assert!((c.0[3] - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#zzzzzz"), None);
        assert_eq!(parse_hex("#ééé"), None);
        assert_eq!(parse_hex(""), None);
    }

    #[test]
    fn builtins_resolve_with_readable_text() {
        for t in presets::all() {
            let r = Resolved::from_theme(&t);
            assert_eq!(r.dark, t.appearance == Appearance::Dark, "{}", t.name);
            assert!(contrast(r.text, r.bg) > 10.0, "{} text", t.name);
            assert!(contrast(r.text, r.surface) > 10.0, "{} surface", t.name);
            assert!(contrast(r.text_muted, r.bg) > 3.5, "{} muted", t.name);
            assert!(
                contrast(r.accent_text, r.accent) > 3.0,
                "{} accent text",
                t.name
            );
            assert_eq!(r.ansi.len(), 16);
        }
    }

    /// Faint text still says something (where a pane is, when it ran), and a focus ring has to
    /// be found: 3:1 is what WCAG asks of a control's outline.
    #[test]
    fn faint_text_and_focus_rings_can_be_seen() {
        let over = |c: Rgba, on: Rgba| mix(on, with_alpha(c, 1.0), c.0[3]);
        for t in presets::all() {
            let r = Resolved::from_theme(&t);
            for on in [r.bg, r.surface, r.surface2, r.chrome_bg, r.sidebar] {
                let n = &t.name;
                let (faint, muted) = (contrast(r.text_faint, on), contrast(r.text_muted, on));
                assert!(faint >= 3.3 && faint < muted, "{n} faint {faint}");
                let ring = contrast(over(r.focus_ring, on), on);
                assert!(ring >= 3.0, "{n} ring {ring}");
            }
        }
    }

    #[test]
    fn more_contrast_is_readable_everywhere() {
        for t in presets::all() {
            let r = Resolved::from_theme(&t).with_more_contrast();
            for on in [r.bg, r.surface, r.surface2, r.chrome_bg, r.sidebar] {
                let n = &t.name;
                assert!(contrast(r.text_muted, on) >= 6.0, "{n} muted");
                assert!(contrast(r.text_faint, on) >= 4.0, "{n} faint");
                assert!(contrast(r.failed, on) >= 4.0, "{n} failed");
                assert!(contrast(r.focus_ring, on) >= 2.6, "{n} ring");
            }
        }
    }

    #[test]
    fn derived_colours_follow_appearance() {
        let n = Resolved::from_theme(&presets::night());
        let d = Resolved::from_theme(&presets::day());
        // Hover tints toward the foreground: light on dark, dark on light.
        assert!(n.hover.0[0] > 0.5 && d.hover.0[0] < 0.5);
        // Dark chrome strip is darker than the terminal; light one slightly darker too.
        assert!(luminance(n.chrome_bg) < luminance(n.bg));
        assert!(luminance(d.chrome_bg) < luminance(d.bg));
        // Scrims are stronger on dark themes.
        assert!(n.scrim.0[3] > d.scrim.0[3]);
    }

    #[test]
    fn malformed_theme_falls_back() {
        let mut t = presets::night();
        t.background = "nope".into();
        t.ansi.truncate(3);
        t.ui.accent = "#12".into();
        let r = Resolved::from_theme(&t);
        let n = Resolved::from_theme(&presets::night());
        assert_eq!(r.bg, n.bg);
        assert_eq!(r.accent, n.accent);
        assert_eq!(r.ansi[15], n.ansi[15]);
    }

    #[test]
    fn appearance_inferred_from_colours() {
        let mut t = presets::day();
        t.appearance = Appearance::Dark; // mislabelled light theme
        assert!(!Resolved::from_theme(&t).dark);
    }

    #[test]
    fn appearance_following_picks_light_or_dark() {
        let mut c = lb_proto::ConfigResult {
            theme: "Mine".into(),
            ..Default::default()
        };
        c.settings = serde_json::json!({
            "follow_system_appearance": false,
            "theme_light": "Ladybird Day",
            "theme_dark": "Ladybird Night",
        });
        assert_eq!(effective_theme_name(&c, Some(false)), "Mine");
        c.settings["follow_system_appearance"] = serde_json::json!(true);
        assert_eq!(effective_theme_name(&c, Some(false)), "Ladybird Day");
        assert_eq!(effective_theme_name(&c, Some(true)), "Ladybird Night");
        assert_eq!(effective_theme_name(&c, None), "Mine", "unknown appearance");
        c.settings["theme_dark"] = serde_json::json!("");
        assert_eq!(effective_theme_name(&c, Some(true)), "Mine");
        c.settings = serde_json::Value::Null;
        assert_eq!(effective_theme_name(&c, Some(true)), "Mine");
    }
}
