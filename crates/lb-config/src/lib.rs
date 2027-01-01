//! lb-config: Ladybird's Lua configuration (`$LADYBIRD_HOME/init.lua`), keymaps, key modes,
//! custom actions, event handlers and themes. See docs/ARCHITECTURE.md "Lua config" and
//! `docs/CONFIG.md` for the user-facing API.
//!
//! **Lua 5.4** (vendored via `mlua`, compiled into the binary; no system Lua needed). Chosen over
//! LuaJIT for portability (Apple Silicon, no JIT entitlements) and memory safety of the
//! interpreter; config code is tiny, so JIT speed would not matter.
//!
//! **Sandbox:** like other terminal configs, `init.lua` is trusted user code. The standard
//! libraries `io`, `os`, `string`, `table`, `math`, `utf8`, `coroutine` and `package`/`require`
//! are available (`debug` and C module loading are not). A watchdog aborts any Lua call that
//! runs longer than its budget (5 s for loading, 30 s per action/handler, time spent waiting in
//! `ui.pick`/`ui.input` or host calls not counted), so a buggy loop cannot wedge the server.
//!
//! Two entry points:
//! - [`Config::load`]: evaluate `init.lua` once, without a host (for tools and tests).
//! - [`Lua::spawn`]: run Lua on its own thread with a [`Host`] (the server) so actions and `on`
//!   handlers can call back into the server. The server's async runtime never blocks on Lua.

// The default settings are one `json!` object.
#![recursion_limit = "256"]

pub mod check;
pub mod defaults;
pub mod keyboard;
pub mod keys;
pub mod layout;
pub mod overrides;
pub mod recipes;
pub mod reference;
mod runtime;
pub mod themes;
mod timers;
pub mod trust;

use std::collections::BTreeMap;
use std::path::Path;

use lb_proto::{ActionInfo, Binding, ConfigResult, Font};
use serde_json::{Map, Value, json};

pub use defaults::{BUILTIN_ACTIONS, Platform, default_keymap, default_modes, is_builtin};
pub use runtime::{Host, Lua, LuaHandle, NullHost, Paused};
pub use themes::themes;

/// Default settings (merged under `settings` in `config.get`). Unknown keys from `set{}` are
/// passed through untouched so the GUI can add its own.
pub fn default_settings() -> Map<String, Value> {
    let v = json!({
        "scrollback_lines": 10000,
        // Old lines of quiet panes are kept compressed (lb-term cold.rs).
        "scrollback_compress": true,
        // Default pane command (argv array); null = $SHELL as a login shell.
        "shell": Value::Null,
        "shell_integration": true,
        "paste_confirm_bytes": 5 * 1024 * 1024,
        "open_handler": Value::Null,
        "status_bar": false,
        // Off by default: a closed pane can be brought back (undo_close_s).
        "confirm_close_running": false,
        // Seconds a closed pane, tab or session can be brought back in the GUI (0 = never).
        "undo_close_s": 8,
        "copy_on_select": false,
        "option_as_alt": true,
        "cursor_blink": false,
        "cursor_smooth": false,
        "smooth_scroll": true,
        // Desktop (OS) notifications: off unless the user opts in (docs/attention.md).
        // In-app badges, the activity list and the agents overview work either way.
        "notifications": false,
        "bold_is_bright": false,
        "theme_light": themes::DEFAULT_LIGHT,
        "theme_dark": themes::DEFAULT_DARK,
        // Off when `theme` is set (runtime.rs): a chosen theme stays.
        "follow_system_appearance": true,
        "font_fallback": [],
        "font_ligatures": false,
        // OpenType features for the terminal font, e.g. ["calt", "ss01", "-liga", "cv05=2"].
        "font_features": [],
        // wght axis of a variable terminal font (100..1000); null = the font's default.
        "font_weight": Value::Null,
        // Bidi display of right-to-left text: "implicit" (reorder per row) or "off".
        "text_bidi": "implicit",
        // Terminal images (graphics2; docs/graphics.md): process-wide cap of image memory in
        // MiB across panes (least recently used freed first; 0 = only the per-pane caps), and
        // when animations play: "focused" (only while the window has focus), "always", "off".
        "graphics_max_mb": 512,
        "graphics_animation": "focused",
        "padding": 8,
        // Multiplier of the font's own line height.
        "line_height": 1.0,
        // Motion and contrast: "auto" follows the system's accessibility settings.
        "reduce_motion": "auto",
        "increase_contrast": "auto",
        // GUI language: "auto" follows the system preferred languages / LANG.
        "locale": "auto",
        // Command blocks (OSC 133) in the GUI: gutter marks "failed" | "all" | "off", sticky
        // header "auto" | "always" | "off".
        "block_marks": "failed",
        "block_header": "auto",
        "predictive_echo": "auto",
        // Copy mode keys: "vi" (default) or "emacs".
        "copy_mode_keys": "vi",
        // Built-in quick-select kinds (hints.rs) and user regex patterns added to them.
        "hint_kinds": keyboard::HINT_KINDS,
        "hint_patterns": [],
        // Agents of the user's own (lb_common::agents).
        "agents": {},
        // Agent awareness (docs/attention.md): seconds of quiet before a running command's
        // cursor line is checked for an input prompt / before it counts as stalled, and extra
        // case-insensitive "the agent asks you something" substrings.
        "attention": {
            "input_after": 2,
            "stall_after": 30,
            "patterns": [],
        },
        // Opt-in local model help (lb ask / lb explain / "Explain last failure"), crates/lb-ai.
        "ai": {
            "enabled": false,
            "endpoint": "http://127.0.0.1:11434",
            "model": "qwen2.5:1.5b",
            "max_context_lines": 200,
            "allow_remote": false,
        },
    });
    // Command history (docs/config.md "Command history"), crates/lb-server history.rs.
    let history = json!({
        "enabled": true,
        "private": false,
        "output_lines": 20,
        "default_excludes": true,
        "exclude": [],
        "retention_days": 365,
        "max_mb": 256,
    });
    match v {
        Value::Object(mut m) => {
            m.insert("history".into(), history);
            m
        }
        _ => Map::new(),
    }
}

/// The evaluated configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub keymap: Vec<Binding>,
    pub modes: BTreeMap<String, Vec<Binding>>,
    /// Built-in actions first, then Lua actions.
    pub actions: Vec<ActionInfo>,
    pub theme: String,
    pub font: Font,
    pub settings: Map<String, Value>,
    /// `ladybird.resume_rule(program, command)`.
    pub resume_rules: Vec<(String, Vec<String>)>,
    /// `ladybird.layout(name, spec)` (v0.6, docs/sessions.md).
    pub layouts: BTreeMap<String, layout::LayoutSpec>,
    /// Event kinds that have `on` handlers (the server only emits these).
    pub handlers: Vec<String>,
    /// Non-fatal problems (e.g. a binding to an unknown action).
    pub warnings: Vec<String>,
    /// Dotted keys set in settings.lua (the Settings panel offers to reset these).
    pub overrides: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config::defaults(Platform::current())
    }
}

impl Config {
    /// Built-in defaults for a platform (no init.lua).
    pub fn defaults(platform: Platform) -> Config {
        Config {
            keymap: default_keymap(platform),
            modes: default_modes().into_iter().collect(),
            actions: BUILTIN_ACTIONS
                .iter()
                .map(|(n, d)| ActionInfo {
                    name: (*n).to_owned(),
                    description: (*d).to_owned(),
                })
                .collect(),
            theme: themes::DEFAULT_DARK.to_owned(),
            font: Font {
                family: default_font_family().to_owned(),
                size: 13.0,
            },
            settings: default_settings(),
            resume_rules: Vec::new(),
            layouts: BTreeMap::new(),
            handlers: Vec::new(),
            warnings: Vec::new(),
            overrides: Vec::new(),
        }
    }

    /// Evaluate `home/init.lua` (if present) without a host: `run`, `send` and the like fail
    /// with an error at load time, and actions cannot run. Returns the config (defaults on
    /// error) and the error message, with file and line.
    pub fn load(home: &Path) -> (Config, Option<String>) {
        runtime::load_once(home)
    }

    /// The `config.get` result.
    pub fn to_result(&self) -> ConfigResult {
        let mut settings = self.settings.clone();
        if !self.warnings.is_empty() {
            settings.insert("warnings".into(), json!(self.warnings));
        }
        if !self.overrides.is_empty() {
            settings.insert("overrides".into(), json!(self.overrides));
        }
        ConfigResult {
            keymap: self.keymap.clone(),
            modes: self.modes.clone(),
            actions: self.actions.clone(),
            theme: self.theme.clone(),
            font: self.font.clone(),
            settings: Value::Object(settings),
        }
    }

    /// Resume command for a program (`argv`), from `resume_rule`s: matched against the basename
    /// of argv[0] (or of the first non-interpreter argument, e.g. `node …/claude`).
    pub fn resume_for(&self, argv: &[String]) -> Option<Vec<String>> {
        for a in argv.iter().take(4) {
            let base = a.rsplit('/').next().unwrap_or(a);
            if let Some((_, cmd)) = self.resume_rules.iter().rev().find(|(p, _)| p == base) {
                return Some(cmd.clone());
            }
            if !matches!(
                base,
                "node" | "bun" | "deno" | "python" | "python3" | "npx" | "env"
            ) {
                break;
            }
        }
        None
    }

    pub fn has_handler(&self, kind: &str) -> bool {
        self.handlers.iter().any(|h| h == kind || h == "*")
    }

    pub fn setting(&self, key: &str) -> Option<&Value> {
        self.settings.get(key)
    }

    /// The binding for normalised `keys` in the main keymap.
    pub fn binding(&self, keys: &str) -> Option<&Binding> {
        let k = keys::normalize(keys).ok()?;
        self.keymap.iter().find(|b| b.keys == k)
    }
}

fn default_font_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "monospace"
    }
}

#[cfg(test)]
mod recipe_tests;
#[cfg(test)]
mod tests;
