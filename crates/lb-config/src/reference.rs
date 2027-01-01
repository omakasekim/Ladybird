//! Settings schema and generated `docs/config.md` reference.

use std::fmt::Write as _;

use lb_proto::Binding;
use serde_json::Value;

use crate::{BUILTIN_ACTIONS, Platform, default_keymap, default_modes};

/// Documentation metadata for a single configuration setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingDoc {
    pub key: &'static str,
    pub kind: &'static str,
    pub default: &'static str,
    pub doc: &'static str,
}

/// Events `ladybird.on` can subscribe to; anything else is a typo (`lb config check` says so).
pub const EVENTS: &[&str] = &[
    "*",
    "clipboard",
    "config.changed",
    "fleet.changed",
    "notify",
    "pane.attention",
    "pane.bell",
    "pane.cwd",
    "pane.exited",
    "pane.reveal",
    "pane.status",
    "pane.title",
    "state.changed",
];

/// Complete schema of built-in settings.
///
/// `theme`, `font.family` and `font.size` map to fields on [`crate::Config`]. `font.fallback`
/// and `font.ligatures` are set through `ladybird.set { font = { ... } }` and stored in
/// `Config.settings` as `font_fallback` and `font_ligatures`.
pub static SETTINGS: &[SettingDoc] = &[
    SettingDoc {
        key: "theme",
        kind: "string",
        default: "\"Ladybird Night\"",
        doc: "Theme (built-in or from themes/*.json). Setting it turns follow_system_appearance off, unless that is set too.",
    },
    SettingDoc {
        key: "theme_dark",
        kind: "string",
        default: "\"Ladybird Night\"",
        doc: "Dark theme used when follow_system_appearance is true.",
    },
    SettingDoc {
        key: "theme_light",
        kind: "string",
        default: "\"Ladybird Day\"",
        doc: "Light theme used when follow_system_appearance is true.",
    },
    SettingDoc {
        key: "follow_system_appearance",
        kind: "bool",
        default: "true",
        doc: "Switch between theme_light and theme_dark with the system's appearance. Off once theme is set.",
    },
    SettingDoc {
        key: "font.family",
        kind: "string",
        default: "\"Menlo\"",
        doc: "Primary monospace font family (defaults to \"Menlo\" on macOS, \"monospace\" elsewhere).",
    },
    SettingDoc {
        key: "font.size",
        kind: "number",
        default: "13",
        doc: "Font size in logical points (range 4..=96).",
    },
    SettingDoc {
        key: "font.fallback",
        kind: "list of strings",
        default: "{}",
        doc: "Fallback font families tried before built-ins (stored in settings.font_fallback).",
    },
    SettingDoc {
        key: "font.ligatures",
        kind: "bool",
        default: "false",
        doc: "Enable programming ligatures (stored in settings.font_ligatures).",
    },
    SettingDoc {
        key: "font.features",
        kind: "list of strings",
        default: "{}",
        doc: "OpenType features for the terminal font: \"calt\", \"ss01\", \"-liga\" (off), \"cv05=2\" (stored in settings.font_features).",
    },
    SettingDoc {
        key: "font.weight",
        kind: "number|null",
        default: "nil",
        doc: "Weight (wght axis, 100..1000) of a variable terminal font; bold is 300 heavier (stored in settings.font_weight).",
    },
    SettingDoc {
        key: "text.bidi",
        kind: "string",
        default: "\"implicit\"",
        doc: "Right-to-left text (Hebrew, Arabic): \"implicit\" reorders each row for display with the Unicode Bidirectional Algorithm (the grid, cursor and selection stay logical; programs can switch to explicit mode with CSI 8 l), \"off\" never reorders. Set with ladybird.set { text = { bidi = ... } } (stored in settings.text_bidi). See docs/bidi.md.",
    },
    SettingDoc {
        key: "graphics.max_mb",
        kind: "number",
        default: "512",
        doc: "Image memory (kitty, sixel, iTerm2) of all panes together in MiB, in the server and in the GUI; the least recently used images are freed first. 0 keeps only the per-pane caps. Set with ladybird.set { graphics = { max_mb = ... } } (stored in settings.graphics_max_mb). See docs/graphics.md.",
    },
    SettingDoc {
        key: "graphics.animation",
        kind: "string",
        default: "\"focused\"",
        doc: "When animated images (kitty frames, GIFs) play: \"focused\" (only while the window has focus), \"always\", or \"off\" (first frame). Only images on screen animate. Stored in settings.graphics_animation.",
    },
    SettingDoc {
        key: "locale",
        kind: "string",
        default: "\"auto\"",
        doc: "GUI language: \"auto\" (system preferred languages, then LANG), \"en\" or \"ko\".",
    },
    SettingDoc {
        key: "padding",
        kind: "number",
        default: "8",
        doc: "Space around the text of a pane in logical px (range 0..=64); the sides get 2 px more, for the command marks.",
    },
    SettingDoc {
        key: "line_height",
        kind: "number",
        default: "1.0",
        doc: "Line height as a multiple of the font's own (range 0.8..=3.0).",
    },
    SettingDoc {
        key: "scrollback_lines",
        kind: "number",
        default: "10000",
        doc: "Lines of scrollback kept per pane (0..=1000000). New panes only.",
    },
    SettingDoc {
        key: "scrollback_compress",
        kind: "bool",
        default: "true",
        doc: "Keep the older scrollback of quiet panes compressed in memory, in the server and in the GUI. Lines are compressed once a pane has paused. Only when all panes together hold more than 256 MiB that is not compressed yet, the server does it at once.",
    },
    SettingDoc {
        key: "shell",
        kind: "argv|null",
        default: "nil",
        doc: "Default pane command as an argv table; nil launches $SHELL as a login shell.",
    },
    SettingDoc {
        key: "shell_integration",
        kind: "bool",
        default: "true",
        doc: "Enable shell integration hooks for prompts, cwd and command blocks.",
    },
    SettingDoc {
        key: "paste_confirm_bytes",
        kind: "number",
        default: "5242880",
        doc: "Confirm pastes larger than this many bytes (>= 0).",
    },
    SettingDoc {
        key: "open_handler",
        kind: "string|null",
        default: "nil",
        doc: "Command template for opening files (e.g. \"zed {file}:{line}:{col}\"); nil uses $VISUAL/$EDITOR when that is a graphical editor, else the system default app.",
    },
    SettingDoc {
        key: "status_bar",
        kind: "bool",
        default: "false",
        doc: "Show the bottom status bar.",
    },
    SettingDoc {
        key: "confirm_close_running",
        kind: "bool",
        default: "false",
        doc: "Ask before closing a pane, tab or session where a command or an agent is still running.",
    },
    SettingDoc {
        key: "undo_close_s",
        kind: "number",
        default: "8",
        doc: "Seconds a pane, tab or session closed in the GUI can be brought back with everything still running (`close.undo`); 0 ends it at once (range 0..=60).",
    },
    SettingDoc {
        key: "reduce_motion",
        kind: "string",
        default: "\"auto\"",
        doc: "Less motion in the GUI (no pulsing dots, no gliding or blinking cursor, scrolling by whole lines): \"auto\" follows the system setting, \"on\" or \"off\".",
    },
    SettingDoc {
        key: "increase_contrast",
        kind: "string",
        default: "\"auto\"",
        doc: "Stronger borders and text in the GUI chrome: \"auto\" follows the system setting, \"on\" or \"off\".",
    },
    SettingDoc {
        key: "copy_on_select",
        kind: "bool",
        default: "false",
        doc: "Copy text to the clipboard as soon as it is selected.",
    },
    SettingDoc {
        key: "option_as_alt",
        kind: "bool",
        default: "true",
        doc: "Treat the macOS Option key as Alt/Meta in the terminal.",
    },
    SettingDoc {
        key: "cursor_blink",
        kind: "bool",
        default: "false",
        doc: "Blink the terminal cursor.",
    },
    SettingDoc {
        key: "cursor_smooth",
        kind: "bool",
        default: "false",
        doc: "Glide the cursor to its new cell over about 90 ms (big jumps snap).",
    },
    SettingDoc {
        key: "smooth_scroll",
        kind: "bool",
        default: "true",
        doc: "Scroll the scrollback by pixels: a trackpad moves the rows with your fingers, a wheel notch glides. Programs still get whole lines. Off when reduce_motion is on.",
    },
    SettingDoc {
        key: "block_marks",
        kind: "string",
        default: "\"failed\"",
        doc: "Gutter marks next to command blocks: \"failed\" (failed commands only), \"all\" (every command, coloured by exit status) or \"off\".",
    },
    SettingDoc {
        key: "block_header",
        kind: "string",
        default: "\"auto\"",
        doc: "Sticky header with the command whose prompt scrolled away: \"auto\" (while scrolled back or while it runs), \"always\" or \"off\".",
    },
    SettingDoc {
        key: "predictive_echo",
        kind: "string",
        default: "\"auto\"",
        doc: "Show what you type before the server's echo arrives, fainter and underlined until it is confirmed: \"auto\" (remote panes, while the connection is slow), \"always\" (every pane) or \"never\". See ssh.md.",
    },
    SettingDoc {
        key: "notifications",
        kind: "bool",
        default: "false",
        doc: "Desktop (OS) notifications when a background pane needs you or fails. Off by default; in-app badges, the activity list and the agents overview work either way. See attention.md.",
    },
    SettingDoc {
        key: "agents",
        kind: "table",
        default: "{}",
        doc: "Agents of your own for `lb agent spawn`, fleets and plans: `{ opencode = { command = {\"opencode\"}, prompt = \"--prompt\", resume = {\"--continue\"} } }`. `command` is the name when it is left out, `prompt` the option before the prompt (left out: the prompt comes last), `resume` what opens the last conversation after a restart (left out: a new one starts). See mcp.md.",
    },
    SettingDoc {
        key: "attention",
        kind: "table",
        default: "{ input_after = 2, stall_after = 30, patterns = {} }",
        doc: "Agent awareness: seconds of quiet before a running command's cursor line is checked for an input prompt, seconds before it counts as stalled, and extra case-insensitive substrings that mean an agent asks you something. See attention.md.",
    },
    SettingDoc {
        key: "bold_is_bright",
        kind: "bool",
        default: "false",
        doc: "Render bold ANSI colours 0-7 using the bright 8-15 palette.",
    },
    SettingDoc {
        key: "copy_mode_keys",
        kind: "string",
        default: "\"vi\"",
        doc: "Copy mode key set: \"vi\" or \"emacs\" (see Copy mode below).",
    },
    SettingDoc {
        key: "hint_kinds",
        kind: "list of strings",
        default: "{ \"url\", \"path\", \"uuid\", \"ip\", \"hash\", \"number\" }",
        doc: "Built-in quick-select kinds labelled by hints.select / hints.open (see Quick select below).",
    },
    SettingDoc {
        key: "hint_patterns",
        kind: "list of tables",
        default: "{}",
        doc: "Extra quick-select patterns: { name, regex, open? }; open is an http(s)/mailto URL template where {0} is the match.",
    },
    SettingDoc {
        key: "ai",
        kind: "table",
        default: "{ enabled = false, endpoint = \"http://127.0.0.1:11434\", model = \"qwen2.5:1.5b\", max_context_lines = 200, allow_remote = false }",
        doc: "Opt-in local model help (lb ask, lb explain, palette \"Explain last failure\"). Off by default; the endpoint must be loopback unless allow_remote = true. Also: api = \"auto\"|\"ollama\"|\"openai\", timeout_s = 60. See SECURITY.md \"Local AI\".",
    },
    SettingDoc {
        key: "history",
        kind: "table",
        default: "{ enabled = true, private = false, output_lines = 20, default_excludes = true, exclude = {}, retention_days = 365, max_mb = 256 }",
        doc: "Command history behind `lb history` and the history picker (see Command history below).",
    },
];

/// Generate the full `docs/config.md` reference document.
pub fn markdown() -> String {
    let mut s = String::new();
    s.push_str("# Configuration\n\n");
    s.push_str(
        "Ladybird is configured with embedded Lua 5.4 (no system Lua installation required). \
         Files live under `$LADYBIRD_HOME` (default `~/.ladybird`):\n\n\
         - `init.lua` -- optional user config. Edit this file for keymaps, modes, actions, event handlers and settings.\n\
         - `settings.lua` -- written by the GUI Settings panel and loaded immediately after `init.lua`, so its values override `init.lua`. Ladybird never modifies `init.lua`. Every setting below can be changed in the panel; \"Reset\" there removes the value from this file again.\n\
         - `themes/*.json` -- custom themes in the same JSON format as built-in themes. A user theme with the same name as a built-in theme replaces it.\n\n\
         Changes hot reload on save (or via `config.reload`). Validate your configuration with `lb config check`. \
         Errors include the file and line number (for example `init.lua:12: ...` or `settings.lua:4: ...`); \
         a broken `settings.lua` does not discard `init.lua`, and while `init.lua` is broken the last version that loaded stays in effect.\n\n",
    );

    s.push_str("## Lua API\n\n");
    s.push_str("All functions live on the global `ladybird` table:\n\n");
    s.push_str("| Function | Description |\n");
    s.push_str("|---|---|\n");
    for (sig, desc) in [
        (
            "ladybird.set { ... }",
            "Set `theme`, `font = { family, size, fallback, ligatures }`, and any setting below. Unknown keys are passed through for the GUI.",
        ),
        (
            "ladybird.bind(keys, action, args?)",
            "Bind a key chord or sequence to a built-in action name, Lua action name, or function. Replaces any earlier binding for the same keys.",
        ),
        (
            "ladybird.unbind(keys)",
            "Remove a binding, including a default one.",
        ),
        (
            "ladybird.mode(name, bindings)",
            "Define a key mode from a list of `{ keys, action, args? }` entries. Enter with `mode.enter { name }` and leave with `mode.exit`.",
        ),
        (
            "ladybird.action(name, description, fn)",
            "Register a custom palette action receiving `(ctx, args)` where `ctx` has `session`, `tab`, `pane` and `args`.",
        ),
        (
            "ladybird.on(event, fn)",
            "Subscribe to server events (`pane.status`, `pane.exited`, `pane.title`, `pane.cwd`, `pane.bell`, `pane.attention`, `notify`, `state.changed`, `config.changed`, `fleet.changed`, or `\"*\"`).",
        ),
        (
            "ladybird.run { command, label?, cwd?, split?, env?, session? }",
            "Start a command in a new tab or split and return `{ pane }`. Also accepts a command string.",
        ),
        (
            "ladybird.send(target, text)",
            "Type text into a pane identified by id or label.",
        ),
        (
            "ladybird.capture(target, opts?)",
            "Return text from a pane (`{ scrollback?, lines?, block? }`).",
        ),
        (
            "ladybird.notify { title, body, target? }",
            "Send a desktop notification. Also accepts a body string.",
        ),
        (
            "ladybird.ui.pick { title, items, timeout? }",
            "Show a picker in the invoking GUI and return the chosen item, or `nil` if cancelled.",
        ),
        (
            "ladybird.ui.input { title, placeholder?, timeout? }",
            "Show a text prompt in the invoking GUI and return the string, or `nil` if cancelled.",
        ),
        (
            "ladybird.resume_rule(program, argv)",
            "Set the command used to restart `program` after session restore.",
        ),
        (
            "ladybird.layout(name, spec)",
            "Declare a workspace layout (tabs, splits, cwd, commands, env, titles) for `lb layout load`; see docs/sessions.md.",
        ),
        (
            "ladybird.state()",
            "Return the full `state.get` result from the server.",
        ),
        (
            "ladybird.call(method, params)",
            "Call any server method (`lb api` lists them) and return its result.",
        ),
        (
            "ladybird.after(seconds, fn)`, `ladybird.every(seconds, fn)`, `ladybird.cancel(id)",
            "Timers; the first two return an id. See docs/recipes.md.",
        ),
        (
            "ladybird.trust`, `ladybird.recipes`, `ladybird.reload()`, `ladybird.sha256(s)",
            "Helpers for recipes and project files; see docs/recipes.md.",
        ),
        (
            "ladybird.home`, `ladybird.version`, `ladybird.platform",
            "`$LADYBIRD_HOME`, the Ladybird version, and `macos` or `linux`.",
        ),
    ] {
        let _ = writeln!(s, "| `{sig}` | {desc} |");
    }
    s.push_str(
        "\n`font.fallback` and `font.ligatures` can be configured inside `ladybird.set { font = { ... } }`, \
         and are stored under `settings.font_fallback` and `settings.font_ligatures` in `Config`.\n\n",
    );

    s.push_str("## Settings\n\n");
    s.push_str("| Key | Type | Default | Description |\n");
    s.push_str("|---|---|---|---|\n");
    for d in SETTINGS {
        let kind = escape_md_cell(d.kind);
        let doc = escape_md_cell(d.doc);
        let _ = writeln!(s, "| `{}` | {kind} | `{}` | {doc} |", d.key, d.default);
    }

    s.push_str(
        "\n## Command history\n\n\
         `ladybird.set { history = { ... } }` (or flat `history.<key>` settings) configures the \
         server-side command history behind `lb history` and the history picker:\n\n\
         | Key | Type | Default | Description |\n\
         |---|---|---|---|\n\
         | `enabled` | bool | `true` | Record finished commands (OSC 133 blocks). |\n\
         | `private` | bool | `false` | Never store output for any pane (per pane: the `history.private { target, on }` method). |\n\
         | `output_lines` | number | `20` | Output lines kept from the head and the tail of each command (max 500). |\n\
         | `default_excludes` | bool | `true` | Redact well-known secrets (tokens, keys, passwords in URLs) before storing. |\n\
         | `exclude` | list of strings | `{}` | Extra regexes: matching commands are not recorded, matching output is redacted. |\n\
         | `retention_days` | number | `365` | Drop entries older than this (0 = keep forever). After a clock jump of over 180 days nothing expires for a week. |\n\
         | `max_mb` | number | `256` | Size cap of `history.db` in MiB (at least 1). |\n\n\
         A command typed with a leading space is never recorded.\n",
    );

    s.push_str(
        "\n## Keys\n\n\
         A chord is its modifiers and a key, joined with `+`: `cmd+shift+d`. The modifiers are `cmd ctrl alt shift`. \
         The key is a letter, a digit, a symbol as it is typed (`%`, `\"`, `?`), `plus`, \
         `enter tab space backspace escape delete insert home end pageup pagedown up down left right` or `f1` to `f24`.\n\n\
         Several chords with spaces between them are a sequence. For `ctrl+b %` press ctrl+b, let go, and press `%` \
         within 1.5 seconds. A second key that is not bound does nothing.\n\n\
         The letter printed on the key counts, whatever is selected: `ctrl+c` is the same key with a Hangul, Cyrillic or \
         Greek layout. The second key of a sequence and the letters of copy mode, of labels and of key modes are commands \
         with an input method too. A syllable that is being composed is finished first, and typed where it is shown.\n",
    );

    s.push_str("\n## Built-in actions\n\n");
    s.push_str("| Action | Description |\n");
    s.push_str("|---|---|\n");
    for (name, desc) in BUILTIN_ACTIONS {
        let _ = writeln!(s, "| `{name}` | {} |", escape_md_cell(desc));
    }

    s.push_str("\n## Default keymap\n\n");
    s.push_str("### macOS\n\n");
    write_bindings_table(&mut s, &default_keymap(Platform::Mac));

    s.push_str("\n### Linux and other platforms\n\n");
    write_bindings_table(&mut s, &default_keymap(Platform::Other));

    s.push_str("\n## Default modes\n");
    for (name, bindings) in default_modes() {
        let _ = write!(s, "\n### `{name}`\n\n");
        write_bindings_table(&mut s, &bindings);
    }

    keyboard_section(&mut s);
    s
}

/// Copy mode and quick select: the keys inside them and the hint kinds.
fn keyboard_section(s: &mut String) {
    use crate::keyboard::{EMACS_KEYS, HINT_KIND_DOCS, VI_KEYS};
    s.push_str(
        "\n## Copy mode\n\n\
         `copy_mode.open` puts a cursor in the focused pane's scrollback. Move it and select with \
         the keys below, copy, and you are back at the prompt; output keeps arriving meanwhile. \
         Motions follow the text, so wide (Hangul, CJK) characters are one step and soft-wrapped \
         lines are one line. The pill in the pane's corner shows the mode and the line.\n",
    );
    for (title, keys) in [
        ("vi keys (default)", VI_KEYS),
        ("emacs keys (`copy_mode_keys = \"emacs\"`)", EMACS_KEYS),
    ] {
        let _ = write!(s, "\n### {title}\n\n| Keys | Does |\n|---|---|\n");
        for (k, d) in keys {
            let _ = writeln!(s, "| `{}` | {} |", escape_md_cell(k), escape_md_cell(d));
        }
    }
    s.push_str(
        "\n## Quick select\n\n\
         `hints.select` labels everything below on screen (all visible panes) with one or two \
         home-row letters. Type a label to copy that text; hold shift while typing it to open \
         it (URLs in the browser, paths in `open_handler`; the same safety rules as cmd+click). \
         `hints.open` labels only what can be opened, and there a plain label opens and shift copies. \
         Identical texts share a label. \
         Backspace undoes a letter, escape leaves.\n\n\
         | Kind | Matches |\n|---|---|\n",
    );
    for (k, d) in HINT_KIND_DOCS {
        let _ = writeln!(s, "| `{k}` | {} |", escape_md_cell(d));
    }
    s.push_str(
        "\nAdd your own with `hint_patterns` (Rust regex syntax; a capture group 1, when \
         present, is the part that is copied):\n\n\
         ```lua\n\
         ladybird.set {\n\
         \x20 hint_patterns = {\n\
         \x20   { name = \"jira\", regex = \"\\\\b[A-Z][A-Z0-9]+-\\\\d+\\\\b\", open = \"https://jira.example.com/browse/{0}\" },\n\
         \x20 },\n\
         }\n\
         ```\n",
    );
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|")
}

fn write_bindings_table(out: &mut String, bindings: &[Binding]) {
    out.push_str("| Keys | Action | Args |\n");
    out.push_str("|---|---|---|\n");
    for b in bindings {
        let args = if b.args == Value::Null {
            "-".to_owned()
        } else {
            format!("`{}`", escape_md_cell(&b.args.to_string()))
        };
        let keys = escape_md_cell(&b.keys);
        let _ = writeln!(out, "| `{keys}` | `{}` | {args} |", b.action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    fn settings_key_for_doc(key: &str) -> Option<&str> {
        match key {
            "theme" | "font.family" | "font.size" => None,
            "font.fallback" => Some("font_fallback"),
            "font.ligatures" => Some("font_ligatures"),
            "font.features" => Some("font_features"),
            "font.weight" => Some("font_weight"),
            "text.bidi" => Some("text_bidi"),
            "graphics.max_mb" => Some("graphics_max_mb"),
            "graphics.animation" => Some("graphics_animation"),
            other => Some(other),
        }
    }

    #[test]
    fn settings_docs_match_default_settings() {
        let defaults = crate::default_settings();
        let default_keys: BTreeSet<&str> = defaults.keys().map(String::as_str).collect();
        let doc_mapped_keys: BTreeSet<&str> = SETTINGS
            .iter()
            .filter_map(|d| settings_key_for_doc(d.key))
            .collect();

        // No duplicate entries in SETTINGS.
        let all_doc_keys: BTreeSet<&str> = SETTINGS.iter().map(|d| d.key).collect();
        assert_eq!(
            all_doc_keys.len(),
            SETTINGS.len(),
            "duplicate SettingDoc key"
        );

        assert_eq!(
            doc_mapped_keys, default_keys,
            "SETTINGS and default_settings() differ"
        );
    }

    #[test]
    fn config_md_is_current() {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/config.md"));
        let generated = markdown();
        if std::env::var("UPDATE_CONFIG_MD").as_deref() == Ok("1") {
            std::fs::write(path, &generated).unwrap();
            return;
        }
        let existing = std::fs::read_to_string(path).unwrap_or_else(|e| {
            panic!(
                "missing {}: {e} (run with UPDATE_CONFIG_MD=1 to generate)",
                path.display()
            )
        });
        assert_eq!(
            existing, generated,
            "docs/config.md is out of date; run UPDATE_CONFIG_MD=1 cargo test -p lb_config config_md_is_current"
        );
    }
}
