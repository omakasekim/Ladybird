//! Default keymaps (macOS: cmd-based; Linux and others: ctrl+shift-based) and modes.
//!
//! Every built-in action has at least one default binding (tested), except `mode.exit`, which
//! only makes sense inside a mode, and the [`PALETTE_ONLY`] ones.

use lb_proto::Binding;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Other,
}

impl Platform {
    pub fn current() -> Platform {
        if cfg!(target_os = "macos") {
            Platform::Mac
        } else {
            Platform::Other
        }
    }
}

/// Built-in actions (implemented by the GUI), with descriptions for the palette.
pub const BUILTIN_ACTIONS: &[(&str, &str)] = &[
    ("split.right", "Split pane to the right"),
    ("split.below", "Split pane below"),
    ("split.left", "Split pane to the left"),
    ("split.above", "Split pane above"),
    ("pane.close", "Close pane"),
    ("pane.zoom", "Zoom pane (toggle)"),
    ("pane.focus.left", "Focus pane to the left"),
    ("pane.focus.right", "Focus pane to the right"),
    ("pane.focus.up", "Focus pane above"),
    ("pane.focus.down", "Focus pane below"),
    ("pane.resize.left", "Grow pane to the left"),
    ("pane.resize.right", "Grow pane to the right"),
    ("pane.resize.up", "Grow pane upwards"),
    ("pane.resize.down", "Grow pane downwards"),
    (
        "pane.move.left",
        "Move the pane left: it trades places with its neighbour",
    ),
    ("pane.move.right", "Move the pane right"),
    ("pane.move.up", "Move the pane up"),
    ("pane.move.down", "Move the pane down"),
    ("pane.fork", "Fork pane (same cwd, resume the agent)"),
    ("pane.restart", "Restart the pane's command"),
    ("tab.new", "New tab"),
    ("tab.close", "Close tab"),
    ("tab.next", "Next tab"),
    ("tab.prev", "Previous tab"),
    (
        "tab.goto",
        "Go to tab N (args: { index }; 0 is the first, -1 the last)",
    ),
    ("tab.rename", "Rename the tab"),
    ("session.new", "New session"),
    ("session.picker", "Switch session"),
    ("session.rename", "Rename the session"),
    ("session.close", "Close the session and its panes"),
    (
        "close.undo",
        "Bring back the last closed pane, tab or session (for `undo_close_s` seconds)",
    ),
    (
        "layouts.open",
        "Workspace layouts: preview, open, save, rename, delete",
    ),
    ("layouts.save", "Save the session as a layout"),
    ("palette.open", "Command palette"),
    (
        "palette.keys",
        "Keyboard shortcuts: the palette with only the actions that have keys",
    ),
    (
        "welcome.open",
        "Getting started: the card of the first window; again: close it",
    ),
    ("activity.toggle", "Activity list"),
    ("sidebar.toggle", "Sidebar"),
    ("settings.open", "Settings"),
    ("mode.enter", "Enter a key mode"),
    ("mode.exit", "Leave the key mode"),
    ("copy", "Copy selection"),
    ("paste", "Paste"),
    ("font.bigger", "Bigger font"),
    ("font.smaller", "Smaller font"),
    ("font.reset", "Reset font size"),
    ("clear", "Clear screen and scrollback"),
    (
        "search.open",
        "Search scrollback; again, while the field is open: in all panes",
    ),
    ("search.all", "Search the scrollback of all panes"),
    ("history.open", "Command history"),
    (
        "review.open",
        "Review agent worktrees (diffs, approve, request changes)",
    ),
    ("block.prev", "Jump to previous command"),
    ("block.next", "Jump to next command"),
    ("block.copy_output", "Copy command output"),
    ("block.copy_last_output", "Copy the last command's output"),
    ("block.copy_command", "Copy the command line of a block"),
    ("block.copy_block", "Copy a block's command and output"),
    ("block.select", "Select a block's output"),
    (
        "block.menu",
        "Command block actions (copy, rerun, pager, search, fold, send)",
    ),
    ("block.rerun", "Run a block's command again"),
    ("block.search", "Find in a block's output"),
    ("block.fold", "Fold or unfold a block's output (view only)"),
    ("block.unfold_all", "Unfold every folded output"),
    (
        "block.pager",
        "Open a block's output in a pager pane (less)",
    ),
    (
        "block.send",
        "Send a block's command and output to an agent pane",
    ),
    ("block.goto", "Jump to a block by id (args: { id })"),
    ("hints.open", "Open a link or file on screen"),
    (
        "hints.select",
        "Quick select: label URLs, paths, hashes, IPs, UUIDs and numbers; a label copies, shift+label opens",
    ),
    (
        "copy_mode.open",
        "Copy mode: move over the scrollback and select with the keyboard (vi or emacs keys)",
    ),
    ("context.copy", "Copy context (output, cwd, selection)"),
    ("context.send", "Send context to another pane"),
    ("config.reload", "Reload config"),
    ("config.edit", "Open init.lua in your editor"),
    ("server.log", "Open the server log in your editor"),
    ("app.quit", "Quit Ladybird (sessions keep running)"),
    (
        "runbook.open",
        "Run a Markdown runbook near the focused pane, step by step, with a side panel",
    ),
    (
        "ai.explain",
        "Explain the last failed command with a local model (only when ai.enabled; the suggested command is pasted, never run)",
    ),
    (
        "domain.pick",
        "New tab on an SSH host: a registered server, a ~/.ssh/config host or a plain shell",
    ),
    (
        "fleet.open",
        "Fleets: what several agents made of one task, side by side; look at one, merge it, clean up",
    ),
    (
        "agents.overview",
        "Agents overview: every agent pane with its state, what it waits for, last line and time",
    ),
    (
        "agents.next",
        "Go to the next pane that waits for you, then to failures nobody has seen",
    ),
];

/// Built-in actions with no default key: reached from the palette and the block menu
/// (`block.menu`), or bindable in init.lua.
pub const PALETTE_ONLY: &[&str] = &[
    "block.copy_last_output",
    "block.copy_command",
    "block.copy_block",
    "block.rerun",
    "block.search",
    "block.unfold_all",
    "block.pager",
    "block.send",
    "block.goto",
    "runbook.open",
    "ai.explain",
    "review.open",
    "domain.pick",
    "agents.overview",
    "search.all",
    // On Linux only.
    "pane.move.left",
    "pane.move.right",
    "pane.move.up",
    "pane.move.down",
    "fleet.open",
    "tab.rename",
    "session.rename",
    "session.close",
    "layouts.open",
    "layouts.save",
    "config.edit",
    "server.log",
    "palette.keys",
    "welcome.open",
];

pub fn is_builtin(name: &str) -> bool {
    BUILTIN_ACTIONS.iter().any(|(n, _)| *n == name)
}

fn b(keys: &str, action: &str) -> Binding {
    Binding {
        keys: keys.into(),
        action: action.into(),
        args: Value::Null,
    }
}

fn ba(keys: &str, action: &str, args: Value) -> Binding {
    Binding {
        keys: keys.into(),
        action: action.into(),
        args,
    }
}

/// The default keymap for a platform. `p` is the primary modifier chord prefix
/// (`cmd+` on macOS, `ctrl+shift+` elsewhere).
pub fn default_keymap(platform: Platform) -> Vec<Binding> {
    let mac = platform == Platform::Mac;
    // Primary prefix and its shifted variant.
    let (p, ps) = if mac {
        ("cmd+", "cmd+shift+")
    } else {
        ("ctrl+shift+", "ctrl+alt+shift+")
    };
    let k = |s: &str| format!("{p}{s}");
    let ks = |s: &str| format!("{ps}{s}");
    let mut v = vec![
        b(&k("d"), "split.right"),
        b(&ks("d"), "split.below"),
        b(&k("w"), "pane.close"),
        b(&ks("enter"), "pane.zoom"),
        b(&ks("f"), "pane.fork"),
        b(&ks("r"), "pane.restart"),
        b(&k("t"), "tab.new"),
        b(&ks("w"), "tab.close"),
        b(&ks("t"), "close.undo"),
        b(&ks("]"), "tab.next"),
        b(&ks("["), "tab.prev"),
        b("ctrl+tab", "tab.next"),
        b("ctrl+shift+tab", "tab.prev"),
        b(&k("n"), "session.new"),
        b(&k("o"), "session.picker"),
        b(&k("p"), "palette.open"),
        b(&ks("p"), "palette.open"),
        b(&k("j"), "activity.toggle"),
        b(&ks("j"), "agents.next"),
        b(&k("b"), "sidebar.toggle"),
        b(&k(","), "settings.open"),
        ba(&k("r"), "mode.enter", json!({ "name": "resize" })),
        b(&k("c"), "copy"),
        b(&k("v"), "paste"),
        b(&k("="), "font.bigger"),
        b(&k("plus"), "font.bigger"),
        b(&k("-"), "font.smaller"),
        b(&k("0"), "font.reset"),
        b(&k("k"), "clear"),
        b(&k("f"), "search.open"),
        // Not ctrl+r: that stays with the shell's own reverse search.
        b(&k("y"), "history.open"),
        b(&k("up"), "block.prev"),
        b(&k("down"), "block.next"),
        b(&ks("o"), "block.copy_output"),
        b(&ks("b"), "block.menu"),
        b(&ks("m"), "block.select"),
        b(&ks("z"), "block.fold"),
        b(&ks("h"), "hints.open"),
        b(&ks("c"), "context.copy"),
        b(&ks("s"), "context.send"),
        b(&ks(","), "config.reload"),
        b(&k("q"), "app.quit"),
    ];
    // Keyboard selection: wezterm's keys on Linux; on macOS cmd+shift (cmd+x stays cut and
    // cmd+shift+space belongs to the scratchpad recipe).
    let (copy_mode, quick) = if mac {
        ("cmd+shift+x", "cmd+shift+a")
    } else {
        ("ctrl+shift+x", "ctrl+shift+space")
    };
    v.push(b(copy_mode, "copy_mode.open"));
    v.push(b(quick, "hints.select"));
    // Pane focus and resize.
    let (focus, resize) = if mac {
        ("cmd+alt+", "cmd+ctrl+")
    } else {
        ("ctrl+alt+", "ctrl+alt+shift+")
    };
    for d in ["left", "right", "up", "down"] {
        v.push(b(&format!("{focus}{d}"), &format!("pane.focus.{d}")));
        v.push(b(&format!("{resize}{d}"), &format!("pane.resize.{d}")));
    }
    // Moving a pane: the shifted focus keys. On Linux those resize.
    if mac {
        for d in ["left", "right", "up", "down"] {
            v.push(b(&format!("cmd+alt+shift+{d}"), &format!("pane.move.{d}")));
        }
    }
    // Splits in the other two directions (less common): shifted focus prefix.
    let other = if mac { "cmd+alt+shift+" } else { "ctrl+alt+" };
    v.push(b(&format!("{other}d"), "split.left"));
    v.push(b(&format!("{other}u"), "split.above"));
    // Tabs 1..9 (9 = last).
    let goto = if mac { "cmd+" } else { "alt+" };
    for i in 1..=9 {
        v.push(ba(
            &format!("{goto}{i}"),
            "tab.goto",
            json!({ "index": if i == 9 { -1 } else { i - 1 } }),
        ));
    }
    v
}

/// Default modes: `resize` (arrows / hjkl resize and accelerate while held, alt = fine 0.5 %
/// steps, shift = focus, escape / enter leaves).
pub fn default_modes() -> Vec<(String, Vec<Binding>)> {
    let mut resize = Vec::new();
    for (d, vi) in [("left", "h"), ("right", "l"), ("up", "k"), ("down", "j")] {
        resize.push(b(d, &format!("pane.resize.{d}")));
        resize.push(b(vi, &format!("pane.resize.{d}")));
        resize.push(ba(
            &format!("alt+{d}"),
            &format!("pane.resize.{d}"),
            json!({ "amount": 0.005 }),
        ));
        resize.push(b(&format!("shift+{d}"), &format!("pane.focus.{d}")));
    }
    resize.push(b("escape", "mode.exit"));
    resize.push(b("enter", "mode.exit"));
    resize.push(b("q", "mode.exit"));
    vec![("resize".to_owned(), resize)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_builtin_bound_no_dupes_valid_keys() {
        for platform in [Platform::Mac, Platform::Other] {
            let km = default_keymap(platform);
            let mut seen = HashSet::new();
            for bnd in &km {
                let norm = crate::keys::normalize(&bnd.keys)
                    .unwrap_or_else(|e| panic!("{platform:?}: {e}"));
                assert_eq!(norm, bnd.keys, "default keys must be normalised");
                assert!(
                    seen.insert(norm.clone()),
                    "{platform:?}: duplicate binding {norm}"
                );
                assert!(is_builtin(&bnd.action), "{} not builtin", bnd.action);
            }
            let modes = default_modes();
            for (name, _) in BUILTIN_ACTIONS {
                if *name == "mode.exit" {
                    assert!(modes[0].1.iter().any(|b| b.action == "mode.exit"));
                    continue;
                }
                if PALETTE_ONLY.contains(name) {
                    continue;
                }
                assert!(
                    km.iter().any(|b| b.action == *name),
                    "{platform:?}: {name} has no default binding"
                );
            }
            if platform == Platform::Other {
                // Plain ctrl+letter must stay with the shell.
                for bnd in &km {
                    let first = bnd.keys.split(' ').next().unwrap_or("");
                    let is_plain_ctrl = first.starts_with("ctrl+")
                        && first.matches('+').count() == 1
                        && first != "ctrl+tab";
                    assert!(!is_plain_ctrl, "{first} would shadow a shell key");
                    assert!(!first.starts_with("cmd+"), "{first} on linux");
                }
            }
        }
        for platform in [Platform::Mac, Platform::Other] {
            let clashes = crate::check::binding_clashes(&default_keymap(platform));
            assert!(clashes.is_empty(), "{platform:?}: {clashes:?}");
        }
        for (platform, cm, qs) in [
            (Platform::Mac, "cmd+shift+x", "cmd+shift+a"),
            (Platform::Other, "ctrl+shift+x", "ctrl+shift+space"),
        ] {
            let km = default_keymap(platform);
            let find = |k: &str| km.iter().find(|b| b.keys == k).map(|b| b.action.as_str());
            assert_eq!(find(cm), Some("copy_mode.open"));
            assert_eq!(find(qs), Some("hints.select"));
        }
        assert_eq!(
            default_keymap(Platform::Mac)
                .iter()
                .find(|b| b.keys == "cmd+shift+c")
                .map(|b| b.action.as_str()),
            Some("context.copy")
        );
        assert_eq!(
            default_keymap(Platform::Mac)
                .iter()
                .find(|b| b.keys == "cmd+f")
                .map(|b| b.action.as_str()),
            Some("search.open")
        );
        for (platform, keys) in [(Platform::Mac, "cmd+y"), (Platform::Other, "ctrl+shift+y")] {
            assert_eq!(
                default_keymap(platform)
                    .iter()
                    .find(|b| b.keys == keys)
                    .map(|b| b.action.as_str()),
                Some("history.open")
            );
        }
    }
}
