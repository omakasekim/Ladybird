//! Keyboard-only selection settings: copy mode keys and quick-select (hint) patterns.
//!
//! The GUI implements both (`lb-gui` `term/copymode.rs`, `term/hints.rs`); this module holds
//! the defaults, the validation `lb config check` runs, and the key tables `docs/config.md`
//! lists.

use serde_json::Value;

/// Built-in quick-select kinds, in priority order when two matches overlap. All are on by
/// default (setting `hint_kinds`).
pub const HINT_KINDS: &[&str] = &["url", "path", "uuid", "ip", "hash", "number"];

/// What each built-in kind matches (docs).
pub const HINT_KIND_DOCS: &[(&str, &str)] = &[
    (
        "url",
        "http(s), mailto, file and other URLs, plus OSC 8 hyperlinks",
    ),
    (
        "path",
        "file paths, with `:line[:col]`, `(line,col)` and traceback forms",
    ),
    ("uuid", "UUIDs (8-4-4-4-12 hex)"),
    ("ip", "IPv4 addresses (optional `:port`) and IPv6 addresses"),
    (
        "hash",
        "git hashes: 7 to 40 hex digits with at least one letter and one digit",
    ),
    (
        "number",
        "numbers of 3 or more digits (also decimals and 0x hex)",
    ),
];

/// Copy mode key sets (setting `copy_mode_keys`).
pub const COPY_MODE_KEYS: &[&str] = &["vi", "emacs"];

/// Copy mode, vi keys: (keys, what they do). A count prefix (`5j`) repeats a motion.
pub const VI_KEYS: &[(&str, &str)] = &[
    ("h j k l, arrows", "Left, down, up, right"),
    ("w b e", "Next word, previous word, end of word"),
    ("W B E", "The same over WORDs (runs of non-blanks)"),
    ("0 ^ $", "Start, first non-blank, end of the (wrapped) line"),
    ("gg G", "Top of the scrollback, bottom (`5G`: line 5)"),
    ("ctrl+u ctrl+d", "Half a page up, down"),
    ("ctrl+b ctrl+f, pageup pagedown", "A page up, down"),
    ("H M L", "Top, middle, bottom of the view"),
    (
        "f t F T + char",
        "Jump to (or before) a character on the line; `;` `,` repeat",
    ),
    ("%", "Matching bracket"),
    (
        "/ ?",
        "Search forward, backward (regex, smart case); `n` `N` repeat",
    ),
    ("[[ ]]", "Previous, next prompt (OSC 133 shell integration)"),
    ("v V ctrl+v", "Select characters, lines, a block"),
    ("o", "Swap the selection ends"),
    (
        "y, enter",
        "Copy the selection (or the current line) and leave",
    ),
    ("escape", "Clear the selection, then leave"),
    ("q, ctrl+c", "Leave"),
];

/// Copy mode, emacs keys (`copy_mode_keys = "emacs"`).
pub const EMACS_KEYS: &[(&str, &str)] = &[
    (
        "ctrl+f ctrl+b ctrl+n ctrl+p, arrows",
        "Right, left, down, up",
    ),
    ("alt+f alt+b", "Next word, previous word"),
    ("ctrl+a ctrl+e", "Start, end of the (wrapped) line"),
    ("alt+m", "First non-blank of the line"),
    ("alt+< alt+>", "Top of the scrollback, bottom"),
    ("ctrl+v alt+v, pagedown pageup", "A page down, up"),
    ("alt+r", "Cycle top, middle, bottom of the view"),
    ("ctrl+s ctrl+r", "Search forward, backward; again repeats"),
    ("alt+{ alt+}", "Previous, next prompt (OSC 133)"),
    ("ctrl+space", "Set the mark (start selecting)"),
    ("alt+ctrl+space", "Rectangle (block) selection"),
    ("ctrl+x ctrl+x", "Swap point and mark"),
    (
        "alt+w, enter",
        "Copy the region (or the current line) and leave",
    ),
    ("ctrl+g", "Drop the mark, then leave"),
    ("q, escape", "Leave"),
];

/// Problems with the keyboard settings, as `lb config check` errors (`setting <key>: ...`).
pub fn validate(settings: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(Value::String(k)) = settings.get("copy_mode_keys")
        && !COPY_MODE_KEYS.contains(&k.as_str())
    {
        errors.push(format!(
            "setting copy_mode_keys: \"{k}\" is not one of \"vi\", \"emacs\""
        ));
    }
    if let Some(Value::Array(kinds)) = settings.get("hint_kinds") {
        for k in kinds {
            if let Some(s) = k.as_str()
                && !HINT_KINDS.contains(&s)
            {
                errors.push(format!(
                    "setting hint_kinds: unknown kind \"{s}\" (known: {})",
                    HINT_KINDS.join(", ")
                ));
            }
        }
    }
    match settings.get("hint_patterns") {
        Some(Value::Array(list)) => {
            for (i, p) in list.iter().enumerate() {
                if let Err(e) = check_pattern(p) {
                    errors.push(format!("setting hint_patterns: entry {}: {e}", i + 1));
                }
            }
        }
        Some(Value::Object(m)) if m.is_empty() => {}
        None => {}
        Some(_) => errors
            .push("setting hint_patterns: expected a list of { name, regex, open? } tables".into()),
    }
    errors
}

/// Largest compiled pattern the GUI accepts (bytes of regex program).
pub const PATTERN_SIZE_LIMIT: usize = 1 << 20;

/// Checks one `hint_patterns` entry: `{ name = "jira", regex = "[A-Z]+-\\d+", open = "https://…/{0}" }`.
/// `open` is optional: a URL template where `{0}` is the match (shift+label opens it; only
/// http, https and mailto URLs ever open).
pub fn check_pattern(p: &Value) -> Result<(), String> {
    let Value::Object(m) = p else {
        return Err("expected a table { name, regex, open? }".into());
    };
    for k in m.keys() {
        if !matches!(k.as_str(), "name" | "regex" | "open") {
            return Err(format!("unknown field \"{k}\" (name, regex, open)"));
        }
    }
    match m.get("name") {
        Some(Value::String(n)) if !n.trim().is_empty() => {}
        _ => return Err("missing name".into()),
    }
    let Some(Value::String(re)) = m.get("regex") else {
        return Err("missing regex".into());
    };
    if re.is_empty() {
        return Err("empty regex".into());
    }
    let compiled = regex::RegexBuilder::new(re)
        .size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .map_err(|e| format!("bad regex: {}", one_line(&e.to_string())))?;
    if compiled.is_match("") {
        return Err("regex matches the empty string".into());
    }
    match m.get("open") {
        None | Some(Value::Null) => {}
        Some(Value::String(t)) => {
            let lower = t.trim_start().to_ascii_lowercase();
            if !(lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("mailto:"))
            {
                return Err("open must be an http(s) or mailto URL template".into());
            }
        }
        Some(_) => return Err("open must be a string".into()),
    }
    Ok(())
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> serde_json::Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }

    #[test]
    fn defaults_are_valid() {
        assert!(validate(&crate::default_settings()).is_empty());
        assert_eq!(HINT_KINDS.len(), HINT_KIND_DOCS.len());
        for (k, (d, _)) in HINT_KINDS.iter().zip(HINT_KIND_DOCS) {
            assert_eq!(k, d);
        }
    }

    #[test]
    fn rejects_bad_values() {
        let errs = validate(&map(json!({
            "copy_mode_keys": "helix",
            "hint_kinds": ["url", "phone"],
            "hint_patterns": [
                { "name": "ok", "regex": "[A-Z]+-\\d+", "open": "https://jira.example/{0}" },
                { "name": "bad", "regex": "(" },
                { "regex": "x" },
                { "name": "empty", "regex": "a*" },
                { "name": "js", "regex": "x", "open": "javascript:alert(1)" },
                { "name": "typo", "regx": "x" },
                "plain string",
            ],
        })));
        let has = |needle: &str| errs.iter().any(|e| e.contains(needle));
        assert!(has("copy_mode_keys: \"helix\""), "{errs:?}");
        assert!(has("unknown kind \"phone\""), "{errs:?}");
        assert!(has("entry 2: bad regex"), "{errs:?}");
        assert!(has("entry 3: missing name"), "{errs:?}");
        assert!(has("entry 4: regex matches the empty string"), "{errs:?}");
        assert!(has("entry 5: open must be"), "{errs:?}");
        assert!(has("entry 6: unknown field \"regx\""), "{errs:?}");
        assert!(has("entry 7: expected a table"), "{errs:?}");
        assert!(!has("entry 1"), "{errs:?}");
        assert_eq!(errs.len(), 8, "{errs:?}");
    }
}
