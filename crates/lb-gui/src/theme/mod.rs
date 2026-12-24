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
use lb_proto::model::StatusState;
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
    /// The caret, and what is selected in a field.
    pub accent: Rgba,
    /// The accent under words (the primary button, the needs-you badge): `accent_text` reads on it.
    pub accent_fill: Rgba,
    pub accent_text: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    /// Selected row in a list (neutral; the accent is kept for few things).
    pub selected: Rgba,
    pub scrim: Rgba,
    pub shadow: Rgba,
    pub focus_ring: Rgba,

    // Status: signs (dots, marks, icons). Words take `ink`.
    pub idle: Rgba,
    pub working: Rgba,
    pub waiting: Rgba,
    pub done: Rgba,
    pub failed: Rgba,
    working_ink: Rgba,
    waiting_ink: Rgba,
    done_ink: Rgba,
    failed_ink: Rgba,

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

/// `top` over the opaque `under`.
pub fn over(top: Rgba, under: Rgba) -> Rgba {
    Rgba(contrast::over(top.0, under.0))
}

const BLACK: Rgba = Rgba([0.0, 0.0, 0.0, 1.0]);
const WHITE: Rgba = Rgba([1.0, 1.0, 1.0, 1.0]);

/// The lowest contrast of `c` on any of `on`.
fn least(c: Rgba, on: &[Rgba]) -> f32 {
    on.iter().map(|s| contrast(c, *s)).fold(f32::MAX, f32::min)
}

/// Black or white, whichever reads better on all of `on`.
fn extreme(on: &[Rgba]) -> Rgba {
    if least(WHITE, on) >= least(BLACK, on) {
        WHITE
    } else {
        BLACK
    }
}

/// `c` where it has a contrast of `want` on all of `on`; else moved toward `to` just far enough,
/// and past it toward black or white when `to` itself is not enough.
pub fn readable(c: Rgba, on: &[Rgba], to: Rgba, want: f32) -> Rgba {
    const STEPS: usize = 20;
    let far = extreme(on);
    let path = |a: Rgba, b: Rgba| (0..=STEPS).map(move |i| mix(a, b, i as f32 / STEPS as f32));
    path(c, to)
        .chain(path(to, far))
        .find(|m| least(*m, on) >= want)
        .unwrap_or(far)
}

/// The contrasts that a theme's colours are brought to, on every surface of the window and on a
/// chosen row there. WCAG asks for 4.5 of text this size and for 3 of signs and outlines.
struct Floors {
    text: f32,
    muted: f32,
    faint: f32,
    /// Status words, also on a tint of their colour.
    ink: f32,
    sign: f32,
}

const USUAL: Floors = Floors {
    text: 7.0,
    muted: 5.5,
    faint: contrast::MIN_TEXT,
    ink: contrast::MIN_TEXT,
    sign: 3.0,
};
/// Setting `increase_contrast`.
const MORE: Floors = Floors {
    text: 12.0,
    muted: 9.0,
    faint: 7.0,
    ink: 7.0,
    sign: contrast::MIN_TEXT,
};

/// How strongly a badge is tinted with its status colour.
pub const TINT: f32 = 0.16;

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
        let sidebar = col(&t.ui.sidebar, &base.ui.sidebar);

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

        let accent_text = pick_text_on(accent);
        let accent_fill = readable(
            accent,
            &[accent_text],
            extreme(&[accent_text]),
            contrast::MIN_TEXT,
        );
        // A line between two parts is seen and does not draw the eye.
        let hairline = {
            let (line, on) = (col(&t.ui.border, &base.ui.border), [bg, surface]);
            let line = readable(line, &on, fg, 1.1);
            (0..=10)
                .map(|i| mix(line, surface, i as f32 / 10.0))
                .find(|c| contrast(*c, surface) <= 1.6)
                .unwrap_or(line)
        };

        let failed = col(&t.ui.failed, &base.ui.failed);
        let waiting = col(&t.ui.waiting, &base.ui.waiting);
        let done = col(&t.ui.done, &base.ui.done);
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

        let r = Resolved {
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
            sidebar,
            surface,
            surface2,
            hairline,
            text: fg,
            text_muted: muted,
            text_faint: mix(muted, bg, 0.14),
            accent,
            accent_fill,
            accent_text,
            hover: with_alpha(fg, if dark { 0.06 } else { 0.05 }),
            pressed: with_alpha(fg, if dark { 0.11 } else { 0.09 }),
            selected: with_alpha(fg, if dark { 0.085 } else { 0.07 }),
            scrim: with_alpha(BLACK, if dark { 0.38 } else { 0.14 }),
            shadow: with_alpha(BLACK, if dark { 0.5 } else { 0.16 }),
            focus_ring: fg,
            idle: mix(muted, bg, 0.3),
            working: col(&t.ui.working, &base.ui.working),
            waiting,
            done,
            failed,
            working_ink: muted,
            waiting_ink: waiting,
            done_ink: done,
            failed_ink: failed,
            gutter_failed: with_alpha(failed, 0.9),
            search_match: with_alpha(waiting, if dark { 0.28 } else { 0.30 }),
            search_current: with_alpha(waiting, if dark { 0.62 } else { 0.55 }),
            link,
            hint_bg: accent_fill,
            hint_text: accent_text,
        };
        r.with_floors(&USUAL)
    }

    /// Themes are made for a terminal; what is quiet there is often too quiet for the small text of
    /// a window. Whatever does not reach its floor is moved toward the text colour, no further than
    /// it takes. The terminal's own colours stay as they are.
    fn with_floors(mut self, f: &Floors) -> Resolved {
        let chosen = |on: Rgba| over(self.selected, on);
        let on = vec![
            self.bg,
            self.chrome_bg,
            self.sidebar,
            self.surface,
            self.surface2,
            chosen(self.sidebar),
            chosen(self.surface),
        ];
        let far = extreme(&on);
        self.text = readable(self.text, &on, far, f.text);
        self.text_muted = readable(self.text_muted, &on, self.text, f.muted);
        self.text_faint = readable(self.text_faint, &on, self.text, f.faint);
        self.idle = readable(self.idle, &on, self.text, 3.0);
        for sign in [
            &mut self.working,
            &mut self.waiting,
            &mut self.done,
            &mut self.failed,
        ] {
            *sign = readable(*sign, &on, far, f.sign);
        }
        // A word on the plain surfaces and on a tint of `sign`.
        let ink = |c: Rgba, sign: Rgba| {
            let badge = |on: &Rgba| over(with_alpha(sign, TINT), *on);
            let tinted = [self.sidebar, self.surface, chosen(self.surface)];
            let on: Vec<Rgba> = on.iter().copied().chain(tinted.iter().map(badge)).collect();
            readable(c, &on, far, f.ink)
        };
        self.working_ink = ink(self.text_muted, self.working);
        self.waiting_ink = ink(self.waiting, self.waiting);
        self.done_ink = ink(self.done, self.done);
        self.failed_ink = ink(self.failed, self.failed);
        // The ring says "here", not "wrong": it has no colour of its own.
        self.focus_ring = mix(self.text, self.surface, 0.3);
        self
    }

    /// The same colours, further apart (setting `increase_contrast`): secondary text comes
    /// close to the main text, lines and fills show clearly.
    pub fn with_more_contrast(mut self) -> Resolved {
        let fill = |a: f32| with_alpha(self.fg, a);
        // As strong as the text on them allows: a theme like Nord leaves little room.
        (self.hover, self.pressed, self.selected) = (fill(0.09), fill(0.18), fill(0.13));
        self.scrim = with_alpha(BLACK, if self.dark { 0.6 } else { 0.35 });
        let far = extreme(&[self.surface]);
        self.hairline = readable(self.hairline, &[self.surface], far, 3.0);
        self.link = readable(self.link, &[self.bg], far, contrast::MIN_TEXT);
        let mut r = self.with_floors(&MORE);
        r.focus_ring = r.text;
        r
    }

    /// The sign for a pane's state.
    pub fn status(&self, s: StatusState) -> Rgba {
        match s {
            StatusState::Idle => self.idle,
            StatusState::Working => self.working,
            StatusState::Waiting => self.waiting,
            StatusState::Done => self.done,
            StatusState::Failed => self.failed,
        }
    }

    /// The same as a word: it reads on every surface, and on a tint of its sign.
    pub fn ink(&self, s: StatusState) -> Rgba {
        match s {
            StatusState::Idle => self.text_muted,
            StatusState::Working => self.working_ink,
            StatusState::Waiting => self.waiting_ink,
            StatusState::Done => self.done_ink,
            StatusState::Failed => self.failed_ink,
        }
    }
}

impl Default for Resolved {
    fn default() -> Self {
        Resolved::from_theme(&presets::night())
    }
}

/// The theme that a setting names. Capitals do not matter, as in the config's own check, but a name
/// that is written just so goes first.
pub fn by_name<'a>(list: &'a [Theme], name: &str) -> Option<&'a Theme> {
    let alike = |t: &&Theme| t.name.eq_ignore_ascii_case(name);
    list.iter()
        .find(|t| t.name == name)
        .or_else(|| list.iter().find(alike))
}

/// The theme to use: `theme`, or with `follow_system_appearance` the `theme_dark` /
/// `theme_light` setting matching the system appearance. A system that does not say counts as dark.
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
    let key = match system_dark {
        Some(false) => "theme_light",
        _ => "theme_dark",
    };
    let of_system = pick(key).filter(|_| follow);
    of_system.unwrap_or(&c.theme).to_owned()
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

    /// Every theme that comes with Ladybird, as the server has it.
    fn shipped() -> Vec<Theme> {
        let all = lb_config::themes::builtin();
        assert!(all.len() >= 12);
        all
    }

    /// Where the window writes: its surfaces, and a chosen or pointed-at row on them.
    fn surfaces(r: &Resolved) -> Vec<Rgba> {
        let plain = [r.bg, r.chrome_bg, r.sidebar, r.surface, r.surface2];
        let rows = [r.sidebar, r.surface];
        let tints = [r.selected, r.hover];
        let tinted = tints
            .iter()
            .flat_map(|t| rows.iter().map(|on| over(*t, *on)));
        plain.into_iter().chain(tinted).collect()
    }

    #[test]
    fn builtins_resolve_with_readable_text() {
        for t in presets::all() {
            let r = Resolved::from_theme(&t);
            assert_eq!(r.dark, t.appearance == Appearance::Dark, "{}", t.name);
            // Their own text needs no help.
            assert_eq!(r.text, r.fg, "{} text", t.name);
            assert!(contrast(r.text, r.bg) > 10.0, "{} text", t.name);
            assert_eq!(r.ansi.len(), 16);
        }
    }

    /// WCAG AA in every theme: 4.5 for words, however quiet, 3 for signs and outlines.
    #[test]
    fn every_theme_reads_everywhere_in_the_window() {
        for t in shipped() {
            let (n, r) = (&t.name, Resolved::from_theme(&t));
            let on = surfaces(&r);
            for (what, c, want) in [
                ("text", r.text, 7.0),
                ("muted", r.text_muted, 5.4),
                ("faint", r.text_faint, 4.5),
                ("ring", r.focus_ring, 3.0),
                ("idle", r.idle, 3.0),
                ("working", r.working, 3.0),
                ("waiting", r.waiting, 3.0),
                ("done", r.done, 3.0),
                ("failed", r.failed, 3.0),
                ("\"waiting\"", r.ink(StatusState::Waiting), 4.5),
                ("\"done\"", r.ink(StatusState::Done), 4.5),
                ("\"failed\"", r.ink(StatusState::Failed), 4.5),
            ] {
                let got = least(c, &on);
                assert!(got >= want, "{n}: {what} {got:.2} on {on:?}");
            }
            let label = contrast(r.accent_text, r.accent_fill);
            assert!(label >= 4.5, "{n}: a button {label:.2}");
            // Three steps that can be told apart.
            let step = |a, b| least(a, &on) / least(b, &on);
            assert!(step(r.text, r.text_muted) > 1.15, "{n}: text and muted");
            assert!(step(r.text_muted, r.text_faint) > 1.1, "{n}: muted, faint");
        }
    }

    /// A badge: the word on a tint of its own sign.
    #[test]
    fn a_badge_reads_in_every_theme() {
        for t in shipped() {
            let r = Resolved::from_theme(&t);
            for s in [
                StatusState::Waiting,
                StatusState::Done,
                StatusState::Failed,
                StatusState::Working,
            ] {
                for on in [r.sidebar, r.surface, over(r.selected, r.surface)] {
                    let tint = over(with_alpha(r.status(s), TINT), on);
                    let got = contrast(r.ink(s), tint);
                    assert!(got >= 4.5, "{} {s:?}: {got:.2}", t.name);
                }
            }
        }
    }

    /// A line between two parts of the window is there, and no more than that.
    #[test]
    fn hairlines_are_seen_and_stay_thin() {
        for t in shipped() {
            // As the theme has them, as faint as what they stand on, and as strong as its text.
            for border in [&t.ui.border, &t.background, &t.foreground] {
                let mut changed = t.clone();
                changed.ui.border = border.clone();
                let r = Resolved::from_theme(&changed);
                let on = [r.bg, r.surface].map(|s| contrast(r.hairline, s));
                assert!(
                    on.iter().all(|c| *c >= 1.1) && on[1] <= 1.6,
                    "{} with lines in {border}: {on:.2?}",
                    t.name
                );
            }
        }
    }

    #[test]
    fn more_contrast_is_readable_everywhere() {
        for t in shipped() {
            let (n, r) = (&t.name, Resolved::from_theme(&t).with_more_contrast());
            let on = surfaces(&r);
            assert!(least(r.text_muted, &on) >= 7.0, "{n} muted");
            assert!(least(r.text_faint, &on) >= 7.0, "{n} faint");
            assert!(least(r.failed, &on) >= 4.5, "{n} failed");
            assert!(least(r.ink(StatusState::Failed), &on) >= 7.0, "{n} failed");
            assert!(least(r.focus_ring, &on) >= 7.0, "{n} ring");
            assert!(contrast(r.hairline, r.surface) >= 3.0, "{n} line");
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
        assert_eq!(effective_theme_name(&c, None), "Ladybird Night");
        c.settings["theme_dark"] = serde_json::json!("");
        assert_eq!(effective_theme_name(&c, Some(true)), "Mine");
        c.settings = serde_json::Value::Null;
        assert_eq!(effective_theme_name(&c, Some(true)), "Mine");
    }

    #[test]
    fn a_theme_is_found_however_its_name_is_written() {
        let mut all = lb_config::themes::builtin();
        let name = |all: &[Theme], n: &str| by_name(all, n).map(|t| t.name.clone());
        for t in &all {
            for n in [
                t.name.clone(),
                t.name.to_ascii_lowercase(),
                t.name.to_ascii_uppercase(),
            ] {
                assert_eq!(name(&all, &n).as_ref(), Some(&t.name), "{n}");
            }
        }
        assert_eq!(name(&all, "Nor"), None);
        assert_eq!(name(&all, ""), None);
        // Your own beside it keeps its name.
        let nord = by_name(&all, "Nord").cloned().expect("it is built in");
        all.push(Theme {
            name: "nord".into(),
            ..nord
        });
        assert_eq!(name(&all, "nord").as_deref(), Some("nord"));
        assert_eq!(name(&all, "Nord").as_deref(), Some("Nord"));
        assert_eq!(name(&all, "NORD").as_deref(), Some("Nord"));
    }
}
