//! Configuration validation (`lb config check`).

use std::path::Path;

use serde_json::Value;

use crate::reference::{SETTINGS, SettingDoc};
use crate::{runtime, themes};

/// Result of checking `$LADYBIRD_HOME` configuration files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl CheckReport {
    /// Returns `true` when there are no errors (warnings are allowed).
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Load `init.lua` and `settings.lua` like [`crate::Config::load`], then validate known settings,
/// ranges, unknown keys (with edit-distance suggestions) and theme names in deterministic order.
pub fn check(home: &Path) -> CheckReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let (config, load_errors) = runtime::load_once_errors(home);
    errors.extend(load_errors);
    warnings.extend(config.warnings);

    if !(4.0..=96.0).contains(&config.font.size) {
        errors.push(format!(
            "setting font.size: {} out of range (4..=96)",
            config.font.size
        ));
    }

    let (user_themes, theme_errors) = themes::user_themes(home);
    warnings.extend(theme_errors);
    let mut all_themes = themes::builtin();
    for t in user_themes {
        if let Some(slot) = all_themes.iter_mut().find(|b| b.name == t.name) {
            *slot = t;
        } else {
            all_themes.push(t);
        }
    }

    if themes::find(&all_themes, &config.theme).is_none() {
        warnings.push(format!(
            "unknown theme \"{}\" (setting theme)",
            config.theme
        ));
    }

    let mut keys: Vec<&str> = config.settings.keys().map(String::as_str).collect();
    keys.sort_unstable();

    for key in keys {
        let val = &config.settings[key];
        let Some(doc) = find_setting(key) else {
            warnings.push(format_unknown_key(key));
            continue;
        };

        if let Some(err) = validate_type(key, val, doc.kind) {
            errors.push(err);
            continue;
        }

        if let Some(err) = validate_range(key, val) {
            errors.push(err);
        }

        if matches!(key, "theme_light" | "theme_dark")
            && let Value::String(name) = val
            && themes::find(&all_themes, name).is_none()
        {
            warnings.push(format!("unknown theme \"{name}\" (setting {key})"));
        }
    }

    errors.extend(crate::keyboard::validate(&config.settings));
    warnings.extend(binding_clashes(&config.keymap));

    CheckReport { errors, warnings }
}

/// Key bindings that can never fire as written, or that take keys from the terminal:
/// - a chord bound on its own and also as the start of a sequence (`ctrl+a` and `ctrl+a d`):
///   the sequence is unreachable;
/// - a printable key with no cmd/ctrl/alt (`j`, `shift+g`): typing it would run the action
///   instead of reaching the shell.
pub fn binding_clashes(keymap: &[lb_proto::Binding]) -> Vec<String> {
    let mut out = Vec::new();
    let seqs: Vec<Vec<&str>> = keymap
        .iter()
        .map(|b| b.keys.split_whitespace().collect())
        .collect();
    for (i, a) in seqs.iter().enumerate() {
        for (j, b) in seqs.iter().enumerate() {
            if i != j && a.len() < b.len() && b.starts_with(a) {
                out.push(format!(
                    "binding \"{}\" ({}) hides the sequence \"{}\" ({})",
                    keymap[i].keys, keymap[i].action, keymap[j].keys, keymap[j].action
                ));
            }
        }
        if let Some(first) = a.first() {
            let mods = first.rsplit_once('+').map_or("", |(m, _)| m);
            let key = first.rsplit_once('+').map_or(*first, |(_, k)| k);
            let modified = mods.split('+').any(|m| matches!(m, "cmd" | "ctrl" | "alt"));
            let printable = key.chars().count() == 1 || matches!(key, "space" | "plus");
            if !modified && printable {
                out.push(format!(
                    "binding \"{}\" ({}) has no cmd/ctrl/alt: the key no longer reaches the terminal",
                    keymap[i].keys, keymap[i].action
                ));
            }
        }
    }
    out
}

fn schema_key_for_setting(key: &str) -> &str {
    match key {
        "font_fallback" => "font.fallback",
        "font_ligatures" => "font.ligatures",
        "font_features" => "font.features",
        "font_weight" => "font.weight",
        "text_bidi" => "text.bidi",
        "graphics_max_mb" => "graphics.max_mb",
        "graphics_animation" => "graphics.animation",
        other => other,
    }
}

fn find_setting(key: &str) -> Option<&'static SettingDoc> {
    let target = schema_key_for_setting(key);
    SETTINGS.iter().find(|d| d.key == target)
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "table",
    }
}

fn validate_type(key: &str, val: &Value, kind: &str) -> Option<String> {
    match kind {
        "bool" => {
            if !val.is_boolean() {
                return Some(format!(
                    "setting {key}: expected bool, got {}",
                    json_type_name(val)
                ));
            }
        }
        "number" => {
            if !val.is_number() {
                return Some(format!(
                    "setting {key}: expected number, got {}",
                    json_type_name(val)
                ));
            }
        }
        "string" => {
            if !val.is_string() {
                return Some(format!(
                    "setting {key}: expected string, got {}",
                    json_type_name(val)
                ));
            }
        }
        "number|null" => {
            if !(val.is_number() || val.is_null()) {
                return Some(format!(
                    "setting {key}: expected number|null, got {}",
                    json_type_name(val)
                ));
            }
        }
        "string|null" => {
            if !(val.is_string() || val.is_null()) {
                return Some(format!(
                    "setting {key}: expected string|null, got {}",
                    json_type_name(val)
                ));
            }
        }
        "argv|null" => match val {
            Value::Null => {}
            Value::Array(items) => {
                if items.is_empty() {
                    return Some(format!("setting {key}: expected non-empty argv|null"));
                }
                for (i, item) in items.iter().enumerate() {
                    if !item.is_string() {
                        return Some(format!(
                            "setting {key}: expected argv|null, element {i} is {}",
                            json_type_name(item)
                        ));
                    }
                }
            }
            other => {
                return Some(format!(
                    "setting {key}: expected argv|null, got {}",
                    json_type_name(other)
                ));
            }
        },
        "list of strings" => match val {
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    if !item.is_string() {
                        return Some(format!(
                            "setting {key}: expected list of strings, element {i} is {}",
                            json_type_name(item)
                        ));
                    }
                }
            }
            // Empty Lua `{}` converts to `{}` (empty object) in runtime::to_json.
            Value::Object(m) if m.is_empty() => {}
            other => {
                return Some(format!(
                    "setting {key}: expected list of strings, got {}",
                    json_type_name(other)
                ));
            }
        },
        // [localai] `ai = { ... }`.
        "table" if !val.is_object() => {
            return Some(format!(
                "setting {key}: expected table, got {}",
                json_type_name(val)
            ));
        }
        _ => {}
    }
    None
}

fn validate_range(key: &str, val: &Value) -> Option<String> {
    let n = val.as_f64()?;
    match key {
        "padding" if !(0.0..=64.0).contains(&n) => {
            Some(format!("setting padding: {n} out of range (0..=64)"))
        }
        "line_height" if !(0.8..=3.0).contains(&n) => {
            Some(format!("setting line_height: {n} out of range (0.8..=3.0)"))
        }
        "scrollback_lines" if n < 0.0 => {
            Some(format!("setting scrollback_lines: {n} out of range (>= 0)"))
        }
        "paste_confirm_bytes" if n < 0.0 => Some(format!(
            "setting paste_confirm_bytes: {n} out of range (>= 0)"
        )),
        _ => None,
    }
}

fn format_unknown_key(key: &str) -> String {
    let candidates = SETTINGS.iter().map(|d| d.key).chain([
        "font_fallback",
        "font_ligatures",
        "font_features",
        "font_weight",
        "text_bidi",
        "graphics_max_mb",
        "graphics_animation",
    ]);
    let mut best: Option<(usize, &str)> = None;
    for cand in candidates {
        let dist = edit_distance(key, cand);
        if dist <= 2 {
            match best {
                Some((bd, bc)) if (dist, cand) >= (bd, bc) => {}
                _ => best = Some((dist, cand)),
            }
        }
    }
    if let Some((_, suggestion)) = best {
        format!("unknown setting \"{key}\" (did you mean \"{suggestion}\"?)")
    } else {
        format!("unknown setting \"{key}\"")
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut cur = vec![0; b_chars.len() + 1];
    for (i, ac) in a.chars().enumerate() {
        cur[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b_chars.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_home(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lb-config-check-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (f, src) in files {
            fs::write(dir.join(f), src).unwrap();
        }
        dir
    }

    #[test]
    fn clean_defaults_pass() {
        let h = temp_home("clean", &[]);
        let r = check(&h);
        assert!(r.ok(), "{r:?}");
        assert!(r.errors.is_empty());
        assert!(r.warnings.is_empty());
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn detects_type_errors_ranges_unknown_keys_and_themes() {
        let init = r#"
            ladybird.set {
                padding = "wide",
                line_height = 5.0,
                scrollback_lines = -10,
                status_bra = true,
                totally_unknown_setting = 1,
                theme = "No Such Theme",
                theme_dark = "Missing Dark",
                font_fallback = { "Menlo", 123 },
                font = { ligatures = true },
            }
        "#;
        let h = temp_home("errors", &[("init.lua", init)]);
        let r = check(&h);
        assert!(!r.ok());
        assert!(
            r.errors
                .iter()
                .any(|e| e == "setting padding: expected number, got string"),
            "{:?}",
            r.errors
        );
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("line_height") && e.contains("out of range")),
            "{:?}",
            r.errors
        );
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("scrollback_lines") && e.contains("out of range")),
            "{:?}",
            r.errors
        );
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("font_fallback") && e.contains("list of strings")),
            "{:?}",
            r.errors
        );
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("status_bra") && w.contains("did you mean \"status_bar\"")),
            "{:?}",
            r.warnings
        );
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("totally_unknown_setting") && !w.contains("did you mean")),
            "{:?}",
            r.warnings
        );
        assert!(
            r.warnings.iter().any(|w| w.contains("No Such Theme")),
            "{:?}",
            r.warnings
        );
        assert!(
            r.warnings.iter().any(|w| w.contains("Missing Dark")),
            "{:?}",
            r.warnings
        );
        // Deterministic across runs.
        assert_eq!(r, check(&h));
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn keyboard_settings_and_binding_clashes() {
        let init = r#"
            ladybird.set {
                copy_mode_keys = "emacs",
                hint_kinds = { "url", "hash" },
                hint_patterns = { { name = "jira", regex = "[A-Z]+-\\d+" } },
            }
        "#;
        let h = temp_home("kb-ok", &[("init.lua", init)]);
        let r = check(&h);
        assert!(r.ok(), "{r:?}");
        assert!(r.warnings.is_empty(), "{r:?}");
        let _ = fs::remove_dir_all(&h);

        let init = r#"
            ladybird.set {
                copy_mode_keys = "helix",
                hint_patterns = { { name = "bad", regex = "(" } },
            }
            ladybird.bind("ctrl+a", "tab.new")
            ladybird.bind("ctrl+a d", "split.right")
            ladybird.bind("j", "tab.next")
        "#;
        let h = temp_home("kb-bad", &[("init.lua", init)]);
        let r = check(&h);
        assert!(!r.ok());
        assert!(
            r.errors.iter().any(|e| e.contains("copy_mode_keys")),
            "{r:?}"
        );
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("hint_patterns: entry 1: bad regex")),
            "{r:?}"
        );
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("\"ctrl+a\" (tab.new) hides the sequence \"ctrl+a d\"")),
            "{r:?}"
        );
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("\"j\" (tab.next) has no cmd/ctrl/alt")),
            "{r:?}"
        );
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn collects_both_init_and_settings_errors() {
        let h = temp_home(
            "both-err",
            &[
                ("init.lua", "error('init boom')"),
                ("settings.lua", "error('settings boom')"),
            ],
        );
        let r = check(&h);
        assert!(!r.ok());
        assert!(r.errors.iter().any(|e| e.contains("init.lua:1: init boom")));
        assert!(
            r.errors
                .iter()
                .any(|e| e.contains("settings.lua:1: settings boom"))
        );
        let _ = fs::remove_dir_all(&h);
    }
}
