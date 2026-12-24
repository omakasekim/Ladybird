//! Keybinding engine: chords ("cmd+shift+d"), sequences ("ctrl+a d"), key modes. Built-in
//! defaults apply until the server's `config.get` arrives.

pub mod hangul;
pub mod hints;
pub mod layout;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use lb_proto::{Binding, ConfigResult};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Lower-case key name: "a", "1", "=", "enter", "left", "f5", "space".
    pub key: String,
}

impl Chord {
    pub fn new(key: &str) -> Chord {
        Chord {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: key.to_string(),
        }
    }

    /// A modifier or a lock by itself. Its press is reported like that of every other key.
    pub fn is_modifier(&self) -> bool {
        matches!(
            self.key.as_str(),
            "shift" | "control" | "alt" | "super" | "capslock" | "numlock" | "scrolllock"
        )
    }
}

fn norm_key(k: &str) -> Option<String> {
    let l = k.to_ascii_lowercase();
    let n = match l.as_str() {
        "return" | "enter" => "enter",
        "esc" | "escape" => "escape",
        "space" | " " => "space",
        "tab" => "tab",
        "backspace" | "bs" => "backspace",
        "delete" | "del" => "delete",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" => "pageup",
        "pagedown" | "pgdn" => "pagedown",
        "plus" => "+",
        "minus" => "-",
        "equal" | "equals" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "insert" | "ins" => "insert",
        _ => {
            if l.chars().count() == 1 || (l.starts_with('f') && l[1..].parse::<u8>().is_ok()) {
                return Some(l);
            }
            return None;
        }
    };
    Some(n.to_string())
}

/// Parse one chord. `mod` means cmd on macOS, ctrl elsewhere. An upper-case letter implies shift.
pub fn parse_chord(s: &str) -> Option<Chord> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // "cmd++" → key "+": split on '+' but keep a trailing '+' as the key.
    let (mods_part, key_part) = if let Some(stripped) = s.strip_suffix("++") {
        (stripped, "+")
    } else if s == "+" {
        ("", "+")
    } else {
        match s.rfind('+') {
            Some(i) => (&s[..i], &s[i + 1..]),
            None => ("", s),
        }
    };
    let mut c = Chord::new("");
    for m in mods_part.split('+').filter(|m| !m.is_empty()) {
        match m.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "win" | "meta" => c.cmd = true,
            "ctrl" | "control" => c.ctrl = true,
            "alt" | "opt" | "option" => c.alt = true,
            "shift" => c.shift = true,
            "mod" => {
                if cfg!(target_os = "macos") {
                    c.cmd = true
                } else {
                    c.ctrl = true
                }
            }
            _ => return None,
        }
    }
    let mut chars = key_part.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && ch.is_ascii_uppercase()
    {
        c.shift = true;
    }
    c.key = norm_key(key_part)?;
    Some(c)
}

pub fn parse_seq(s: &str) -> Option<Vec<Chord>> {
    let v: Option<Vec<Chord>> = s.split_whitespace().map(parse_chord).collect();
    v.filter(|v| !v.is_empty())
}

#[derive(Clone, Debug)]
struct Bound {
    seq: Vec<Chord>,
    action: String,
    args: Value,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Action(String, Value),
    /// Part of a sequence: swallow the key and wait for the next.
    Pending,
    /// Inside a key mode, an unbound key: swallow it.
    Swallow,
    /// Not bound: deliver to the pane / chrome.
    None,
}

/// The keys of a Mac until the config of the server on this computer arrives, and for a window without
/// one. A test keeps them equal to lb-config's. Afterwards the config's keymap is the whole keymap.
const MAC: &[(&str, &str)] = &[
    ("cmd+d", "split.right"),
    ("cmd+shift+d", "split.below"),
    ("cmd+w", "pane.close"),
    ("cmd+shift+enter", "pane.zoom"),
    ("cmd+shift+f", "pane.fork"),
    ("cmd+shift+r", "pane.restart"),
    ("cmd+t", "tab.new"),
    ("cmd+shift+w", "tab.close"),
    ("cmd+shift+t", "close.undo"),
    ("cmd+shift+]", "tab.next"),
    ("cmd+shift+[", "tab.prev"),
    ("ctrl+tab", "tab.next"),
    ("ctrl+shift+tab", "tab.prev"),
    ("cmd+n", "session.new"),
    ("cmd+o", "session.picker"),
    ("cmd+p", "palette.open"),
    ("cmd+shift+p", "palette.open"),
    ("cmd+j", "activity.toggle"),
    ("cmd+shift+j", "agents.next"),
    ("cmd+b", "sidebar.toggle"),
    ("cmd+,", "settings.open"),
    ("cmd+c", "copy"),
    ("cmd+v", "paste"),
    ("cmd+=", "font.bigger"),
    ("cmd+plus", "font.bigger"),
    ("cmd+-", "font.smaller"),
    ("cmd+0", "font.reset"),
    ("cmd+k", "clear"),
    ("cmd+f", "search.open"),
    ("cmd+y", "history.open"),
    ("cmd+up", "block.prev"),
    ("cmd+down", "block.next"),
    ("cmd+shift+o", "block.copy_output"),
    ("cmd+shift+b", "block.menu"),
    ("cmd+shift+m", "block.select"),
    ("cmd+shift+z", "block.fold"),
    ("cmd+shift+h", "hints.open"),
    ("cmd+shift+c", "context.copy"),
    ("cmd+shift+s", "context.send"),
    ("cmd+shift+,", "config.reload"),
    ("cmd+q", "app.quit"),
    ("cmd+shift+x", "copy_mode.open"),
    ("cmd+shift+a", "hints.select"),
    ("cmd+alt+left", "pane.focus.left"),
    ("cmd+alt+right", "pane.focus.right"),
    ("cmd+alt+up", "pane.focus.up"),
    ("cmd+alt+down", "pane.focus.down"),
    ("cmd+ctrl+left", "pane.resize.left"),
    ("cmd+ctrl+right", "pane.resize.right"),
    ("cmd+ctrl+up", "pane.resize.up"),
    ("cmd+ctrl+down", "pane.resize.down"),
    ("cmd+alt+shift+left", "pane.move.left"),
    ("cmd+alt+shift+right", "pane.move.right"),
    ("cmd+alt+shift+up", "pane.move.up"),
    ("cmd+alt+shift+down", "pane.move.down"),
    ("cmd+alt+shift+d", "split.left"),
    ("cmd+alt+shift+u", "split.above"),
];

/// The same for every other system.
const OTHER: &[(&str, &str)] = &[
    ("ctrl+shift+d", "split.right"),
    ("ctrl+alt+shift+d", "split.below"),
    ("ctrl+shift+w", "pane.close"),
    ("ctrl+alt+shift+enter", "pane.zoom"),
    ("ctrl+alt+shift+f", "pane.fork"),
    ("ctrl+alt+shift+r", "pane.restart"),
    ("ctrl+shift+t", "tab.new"),
    ("ctrl+alt+shift+w", "tab.close"),
    ("ctrl+alt+shift+t", "close.undo"),
    ("ctrl+alt+shift+]", "tab.next"),
    ("ctrl+alt+shift+[", "tab.prev"),
    ("ctrl+tab", "tab.next"),
    ("ctrl+shift+tab", "tab.prev"),
    ("ctrl+shift+n", "session.new"),
    ("ctrl+shift+o", "session.picker"),
    ("ctrl+shift+p", "palette.open"),
    ("ctrl+alt+shift+p", "palette.open"),
    ("ctrl+shift+j", "activity.toggle"),
    ("ctrl+alt+shift+j", "agents.next"),
    ("ctrl+shift+b", "sidebar.toggle"),
    ("ctrl+shift+,", "settings.open"),
    ("ctrl+shift+c", "copy"),
    ("ctrl+shift+v", "paste"),
    ("ctrl+shift+=", "font.bigger"),
    ("ctrl+shift+plus", "font.bigger"),
    ("ctrl+shift+-", "font.smaller"),
    ("ctrl+shift+0", "font.reset"),
    ("ctrl+shift+k", "clear"),
    ("ctrl+shift+f", "search.open"),
    ("ctrl+shift+y", "history.open"),
    ("ctrl+shift+up", "block.prev"),
    ("ctrl+shift+down", "block.next"),
    ("ctrl+alt+shift+o", "block.copy_output"),
    ("ctrl+alt+shift+b", "block.menu"),
    ("ctrl+alt+shift+m", "block.select"),
    ("ctrl+alt+shift+z", "block.fold"),
    ("ctrl+alt+shift+h", "hints.open"),
    ("ctrl+alt+shift+c", "context.copy"),
    ("ctrl+alt+shift+s", "context.send"),
    ("ctrl+alt+shift+,", "config.reload"),
    ("ctrl+shift+q", "app.quit"),
    ("ctrl+shift+x", "copy_mode.open"),
    ("ctrl+shift+space", "hints.select"),
    ("ctrl+alt+left", "pane.focus.left"),
    ("ctrl+alt+right", "pane.focus.right"),
    ("ctrl+alt+up", "pane.focus.up"),
    ("ctrl+alt+down", "pane.focus.down"),
    ("ctrl+alt+shift+left", "pane.resize.left"),
    ("ctrl+alt+shift+right", "pane.resize.right"),
    ("ctrl+alt+shift+up", "pane.resize.up"),
    ("ctrl+alt+shift+down", "pane.resize.down"),
    ("ctrl+alt+d", "split.left"),
    ("ctrl+alt+u", "split.above"),
];

/// The whole default keymap: the table of the system, its tabs 1 to 9 (9 is the last one) and the resize mode.
fn defaults(mac: bool) -> Vec<Bound> {
    let (table, tab, resize) = if mac {
        (MAC, "cmd+", "cmd+r")
    } else {
        (OTHER, "alt+", "ctrl+shift+r")
    };
    let key = |keys: &str, action: &str, args: Value| {
        Some(Bound {
            seq: parse_seq(keys)?,
            action: action.to_string(),
            args,
        })
    };
    let plain = table.iter().map(|(k, a)| key(k, a, Value::Null));
    let tabs = (1..=9).map(|i| {
        let index = if i == 9 { -1 } else { i - 1 };
        let args = serde_json::json!({ "index": index });
        key(&format!("{tab}{i}"), "tab.goto", args)
    });
    let mode = serde_json::json!({ "name": "resize" });
    let resize = key(resize, "mode.enter", mode);
    plain.chain(tabs).chain([resize]).flatten().collect()
}

pub struct Engine {
    keymap: Vec<Bound>,
    modes: BTreeMap<String, Vec<Bound>>,
    pending: Vec<Chord>,
    pending_at: Option<Instant>,
    pub timeout: Duration,
}

impl Default for Engine {
    fn default() -> Self {
        let mut e = Engine {
            keymap: Vec::new(),
            modes: BTreeMap::new(),
            pending: Vec::new(),
            pending_at: None,
            timeout: Duration::from_millis(1500),
        };
        e.load(None);
        e
    }
}

fn bound(b: &Binding) -> Option<Bound> {
    Some(Bound {
        seq: parse_seq(&b.keys)?,
        action: b.action.clone(),
        args: b.args.clone(),
    })
}

impl Engine {
    /// The config's keymap, or [`defaults`] while there is none. The config's already starts
    /// from the platform's defaults with `ladybird.unbind` applied: adding ours to it would
    /// bring back what the user removed. (Action "none" also unbinds.)
    pub fn load(&mut self, cfg: Option<&ConfigResult>) {
        let mut map = match cfg {
            Some(_) => Vec::new(),
            None => defaults(cfg!(target_os = "macos")),
        };
        self.modes.clear();
        if let Some(cfg) = cfg {
            for b in cfg.keymap.iter().filter_map(bound) {
                map.retain(|m| m.seq != b.seq);
                if b.action != "none" && !b.action.is_empty() {
                    map.push(b);
                }
            }
            for (name, list) in &cfg.modes {
                self.modes
                    .insert(name.clone(), list.iter().filter_map(bound).collect());
            }
        }
        self.keymap = map;
        self.pending.clear();
        self.pending_at = None;
    }

    /// The merged keymap (defaults + config), as protocol bindings, for the chrome.
    pub fn effective(&self) -> Vec<Binding> {
        self.keymap
            .iter()
            .map(|b| Binding {
                keys: b.seq.iter().map(chord_string).collect::<Vec<_>>().join(" "),
                action: b.action.clone(),
                args: b.args.clone(),
            })
            .collect()
    }

    /// Keys bound to an action (for menus and the palette), first match.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn keys_for(&self, action: &str) -> Option<&[Chord]> {
        self.keymap
            .iter()
            .find(|b| b.action == action && b.args.is_null())
            .map(|b| b.seq.as_slice())
    }

    /// A sequence has begun, and the next key belongs to it.
    pub fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// When a sequence that has begun is given up. [`Engine::expire`] does it.
    pub fn deadline(&self) -> Option<Instant> {
        self.pending_at.map(|t| t + self.timeout)
    }

    /// Gives up a sequence whose next key did not come in time.
    pub fn expire(&mut self, now: Instant) {
        if self.deadline().is_some_and(|t| now >= t) {
            self.pending.clear();
            self.pending_at = None;
        }
    }

    /// Feed one key press. `alts` are other spellings of the same press (e.g. the shifted
    /// character with shift removed) tried after `chord`.
    pub fn key(
        &mut self,
        chord: &Chord,
        alts: &[Chord],
        mode: Option<&str>,
        now: Instant,
    ) -> Outcome {
        self.expire(now);
        // Shift on the way to `%` is not the next key of a sequence, nor is ctrl pressed again.
        if chord.is_modifier() && mode.is_none() {
            return if self.pending() {
                Outcome::Pending
            } else {
                Outcome::None
            };
        }
        if let Some(m) = mode {
            let list = self.modes.get(m);
            for c in std::iter::once(chord).chain(alts.iter()) {
                if let Some(b) =
                    list.and_then(|l| l.iter().find(|b| b.seq.len() == 1 && &b.seq[0] == c))
                {
                    return Outcome::Action(b.action.clone(), b.args.clone());
                }
            }
            if chord.key == "escape" && !chord.cmd && !chord.ctrl && !chord.alt {
                return Outcome::Action("mode.exit".into(), Value::Null);
            }
            return Outcome::Swallow;
        }
        let had_pending = !self.pending.is_empty();
        for c in std::iter::once(chord).chain(alts.iter()) {
            let mut seq = self.pending.clone();
            seq.push(c.clone());
            let mut prefix = false;
            for b in &self.keymap {
                if b.seq == seq {
                    let out = Outcome::Action(b.action.clone(), b.args.clone());
                    self.pending.clear();
                    self.pending_at = None;
                    return out;
                }
                if b.seq.len() > seq.len() && b.seq[..seq.len()] == seq[..] {
                    prefix = true;
                }
            }
            if prefix {
                self.pending = seq;
                self.pending_at = Some(now);
                return Outcome::Pending;
            }
        }
        self.pending.clear();
        self.pending_at = None;
        if had_pending {
            // A broken sequence swallows the key that broke it (like tmux).
            return Outcome::Swallow;
        }
        Outcome::None
    }
}

/// Canonical text of a chord: "cmd+shift+d".
pub fn chord_string(c: &Chord) -> String {
    let mut s = String::new();
    for (on, name) in [
        (c.ctrl, "ctrl+"),
        (c.alt, "alt+"),
        (c.shift, "shift+"),
        (c.cmd, "cmd+"),
    ] {
        if on {
            s.push_str(name);
        }
    }
    s.push_str(&c.key);
    s
}

/// Human label for a chord sequence, macOS style ("⌘⇧D").
#[cfg(test)]
pub fn label(seq: &[Chord]) -> String {
    let mut out = String::new();
    for (i, c) in seq.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if c.ctrl {
            out.push('⌃');
        }
        if c.alt {
            out.push('⌥');
        }
        if c.shift {
            out.push('⇧');
        }
        if c.cmd {
            out.push('⌘');
        }
        let k = match c.key.as_str() {
            "enter" => "↩".to_string(),
            "escape" => "⎋".to_string(),
            "left" => "←".to_string(),
            "right" => "→".to_string(),
            "up" => "↑".to_string(),
            "down" => "↓".to_string(),
            "tab" => "⇥".to_string(),
            "space" => "Space".to_string(),
            "backspace" => "⌫".to_string(),
            k => k.to_uppercase(),
        };
        out.push_str(&k);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Chord {
        parse_chord(s).unwrap()
    }

    #[test]
    fn parses() {
        let c = ch("cmd+shift+d");
        assert!(c.cmd && c.shift && !c.ctrl && c.key == "d");
        assert_eq!(ch("cmd+D"), c);
        assert_eq!(ch("cmd++").key, "+");
        assert_eq!(ch("ctrl+Return").key, "enter");
        assert_eq!(ch("f5").key, "f5");
        assert!(parse_chord("hyper+x").is_none());
        assert!(parse_chord("cmd+nosuchkey").is_none());
        assert_eq!(parse_seq("ctrl+a d").unwrap().len(), 2);
    }

    /// The keys of a window on `mac` or elsewhere before a config has come, whatever this computer is.
    fn born(mac: bool) -> Engine {
        Engine {
            keymap: defaults(mac),
            ..Default::default()
        }
    }

    #[test]
    fn defaults_and_override() {
        let mut e = born(true);
        let now = Instant::now();
        assert_eq!(
            e.key(&ch("cmd+d"), &[], None, now),
            Outcome::Action("split.right".into(), Value::Null)
        );
        assert_eq!(e.key(&ch("a"), &[], None, now), Outcome::None);
        let cfg = ConfigResult {
            keymap: vec![
                Binding {
                    keys: "cmd+d".into(),
                    action: "split.below".into(),
                    args: Value::Null,
                },
                Binding {
                    keys: "cmd+k".into(),
                    action: "none".into(),
                    args: Value::Null,
                },
            ],
            ..Default::default()
        };
        e.load(Some(&cfg));
        assert_eq!(
            e.key(&ch("cmd+d"), &[], None, now),
            Outcome::Action("split.below".into(), Value::Null)
        );
        assert_eq!(e.key(&ch("cmd+k"), &[], None, now), Outcome::None);
        // The config's keymap is the whole keymap: a default it lacks was unbound.
        assert_eq!(e.key(&ch("cmd+3"), &[], None, now), Outcome::None);
    }

    #[test]
    fn defaults_are_the_servers() {
        use lb_config::Platform;
        let sorted = |v: Vec<Binding>| {
            let mut v: Vec<String> = v
                .iter()
                .filter_map(bound)
                .map(|b| {
                    let keys: Vec<String> = b.seq.iter().map(chord_string).collect();
                    let args = if b.args.is_null() {
                        String::new()
                    } else {
                        b.args.to_string()
                    };
                    format!("{} {} {args}", keys.join(" "), b.action)
                })
                .collect();
            v.sort();
            v
        };
        for platform in [Platform::Mac, Platform::Other] {
            let theirs = lb_config::default_keymap(platform);
            let n = theirs.len();
            let theirs = sorted(theirs);
            assert_eq!(theirs.len(), n, "a default chord the GUI cannot parse");
            let ours = born(platform == Platform::Mac);
            assert_eq!(sorted(ours.effective()), theirs, "{platform:?}");
            // A window has the keys of its own system from the start.
            if platform == Platform::current() {
                assert_eq!(sorted(Engine::default().effective()), theirs);
            }
        }
    }

    #[test]
    fn sequences_and_timeout() {
        let mut e = Engine::default();
        let cfg = ConfigResult {
            keymap: vec![Binding {
                keys: "ctrl+a r".into(),
                action: "mode.enter".into(),
                args: serde_json::json!({"name":"resize"}),
            }],
            ..Default::default()
        };
        e.load(Some(&cfg));
        let t = Instant::now();
        assert_eq!(e.key(&ch("ctrl+a"), &[], None, t), Outcome::Pending);
        assert_eq!(
            e.key(&ch("r"), &[], None, t),
            Outcome::Action("mode.enter".into(), serde_json::json!({"name":"resize"}))
        );
        // Broken sequence swallows.
        assert_eq!(e.key(&ch("ctrl+a"), &[], None, t), Outcome::Pending);
        assert_eq!(e.key(&ch("x"), &[], None, t), Outcome::Swallow);
        assert_eq!(e.key(&ch("x"), &[], None, t), Outcome::None);
        // Timeout.
        assert_eq!(e.key(&ch("ctrl+a"), &[], None, t), Outcome::Pending);
        let later = t + Duration::from_secs(3);
        assert_eq!(e.key(&ch("r"), &[], None, later), Outcome::None);
        // Without a key it is over at its deadline, too.
        assert_eq!(e.key(&ch("ctrl+a"), &[], None, t), Outcome::Pending);
        let end = e.deadline().unwrap();
        e.expire(end - Duration::from_millis(1));
        assert!(e.pending());
        e.expire(end);
        assert!(!e.pending() && e.deadline().is_none());
    }

    #[test]
    fn a_modifier_alone_is_no_key_of_a_sequence() {
        let mut e = Engine::default();
        let bind = |keys: &str, action: &str| Binding {
            keys: keys.into(),
            action: action.into(),
            args: Value::Null,
        };
        e.load(Some(&ConfigResult {
            keymap: vec![bind("ctrl+b %", "split.right"), bind("ctrl+b ctrl+b", "x")],
            ..Default::default()
        }));
        let t = Instant::now();
        let alone = |k: &str, with: &str| Chord {
            key: k.into(),
            ..ch(&format!("{with}a"))
        };
        for (second, held, want) in [
            ("%", alone("shift", "shift+"), "split.right"),
            ("ctrl+b", alone("control", "ctrl+"), "x"),
        ] {
            assert_eq!(
                e.key(&alone("control", ""), &[], None, t),
                Outcome::None,
                "a program that asked for all keys gets it"
            );
            assert_eq!(e.key(&ch("ctrl+b"), &[], None, t), Outcome::Pending);
            assert_eq!(e.key(&held, &[], None, t), Outcome::Pending);
            assert_eq!(
                e.key(&alone("capslock", ""), &[], None, t),
                Outcome::Pending
            );
            assert_eq!(
                e.key(&ch(second), &[], None, t),
                Outcome::Action(want.into(), Value::Null)
            );
        }
    }

    #[test]
    fn modes() {
        let mut e = Engine::default();
        let mut modes = BTreeMap::new();
        modes.insert(
            "resize".to_string(),
            vec![Binding {
                keys: "left".into(),
                action: "pane.resize.left".into(),
                args: Value::Null,
            }],
        );
        e.load(Some(&ConfigResult {
            modes,
            ..Default::default()
        }));
        let t = Instant::now();
        assert_eq!(
            e.key(&ch("left"), &[], Some("resize"), t),
            Outcome::Action("pane.resize.left".into(), Value::Null)
        );
        assert_eq!(e.key(&ch("q"), &[], Some("resize"), t), Outcome::Swallow);
        assert_eq!(
            e.key(&ch("escape"), &[], Some("resize"), t),
            Outcome::Action("mode.exit".into(), Value::Null)
        );
    }

    #[test]
    fn alternates() {
        let mut e = born(true);
        // cmd+shift+= produces '+': the alt spelling matches "cmd++".
        let pressed = ch("cmd+shift+=");
        let alt = Chord {
            shift: false,
            key: "+".into(),
            ..pressed.clone()
        };
        assert_eq!(
            e.key(&pressed, &[alt], None, Instant::now()),
            Outcome::Action("font.bigger".into(), Value::Null)
        );
    }

    #[test]
    fn effective_roundtrips() {
        let e = born(true);
        let eff = e.effective();
        assert!(
            eff.iter()
                .any(|b| b.keys == "shift+cmd+d" && b.action == "split.below")
        );
        for b in &eff {
            assert!(parse_seq(&b.keys).is_some(), "{}", b.keys);
        }
    }

    #[test]
    fn labels() {
        assert_eq!(label(&[ch("cmd+shift+d")]), "⇧⌘D");
    }
}
