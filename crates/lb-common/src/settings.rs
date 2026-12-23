//! Every option the Settings panel can edit: its `config.set` key, where its value sits in a
//! `config.get` result, and which values are valid. Shared by lb-config (`lb config check`,
//! the server's `config.set`) and the GUI, so an option cannot exist in one and not the other,
//! and both refuse the same values with the same reason.

use serde_json::Value;

/// What kind of value an option takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Bool,
    Num {
        min: f64,
        max: f64,
        step: f64,
        /// Whole numbers only.
        int: bool,
        /// null is a value too ("the default").
        nullable: bool,
    },
    /// One of these strings.
    Choice(&'static [&'static str]),
    /// Any subset of these strings.
    Flags(&'static [&'static str]),
    /// Free text; `nullable`: empty means null.
    Text {
        nullable: bool,
    },
    /// A theme name.
    Theme,
    /// A font family name.
    Font,
    /// A command line (argv array), or null.
    Argv,
    /// A list of strings.
    List,
    /// A list of regular expressions.
    Regexes,
    /// Quick-select patterns: `{ name, regex, open? }` tables.
    Patterns,
}

/// One option.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opt {
    /// Dotted `config.set` key.
    pub key: &'static str,
    /// Path in the `config.get` settings when it is not `key` itself (`font_ligatures`).
    flat: Option<&'static str>,
    pub kind: Kind,
}

const fn opt(key: &'static str, kind: Kind) -> Opt {
    Opt {
        key,
        flat: None,
        kind,
    }
}

const fn flat(key: &'static str, flat: &'static str, kind: Kind) -> Opt {
    Opt {
        key,
        flat: Some(flat),
        kind,
    }
}

const fn num(min: f64, max: f64, step: f64, int: bool) -> Kind {
    Kind::Num {
        min,
        max,
        step,
        int,
        nullable: false,
    }
}

const AUTO_ON_OFF: Kind = Kind::Choice(&["auto", "on", "off"]);

/// Quick-select kinds in label priority order (also `lb_config::keyboard::HINT_KINDS`).
pub const HINT_KINDS: &[&str] = &["url", "path", "uuid", "ip", "hash", "number"];

/// Every option, in the order the settings panel shows them.
pub static OPTIONS: &[Opt] = &[
    // Appearance
    opt("theme", Kind::Theme),
    opt("follow_system_appearance", Kind::Bool),
    opt("theme_light", Kind::Theme),
    opt("theme_dark", Kind::Theme),
    opt("locale", Kind::Choice(&["auto", "en", "ko"])),
    opt("status_bar", Kind::Bool),
    opt("reduce_motion", AUTO_ON_OFF),
    opt("increase_contrast", AUTO_ON_OFF),
    // Text
    opt("font.family", Kind::Font),
    opt("font.size", num(4.0, 96.0, 1.0, false)),
    flat("font.fallback", "font_fallback", Kind::List),
    flat("font.ligatures", "font_ligatures", Kind::Bool),
    flat("font.features", "font_features", Kind::List),
    flat(
        "font.weight",
        "font_weight",
        Kind::Num {
            min: 100.0,
            max: 1000.0,
            step: 50.0,
            int: true,
            nullable: true,
        },
    ),
    opt("line_height", num(0.8, 3.0, 0.05, false)),
    opt("padding", num(0.0, 64.0, 2.0, false)),
    opt("bold_is_bright", Kind::Bool),
    flat("text.bidi", "text_bidi", Kind::Choice(&["implicit", "off"])),
    // Terminal
    opt("shell", Kind::Argv),
    opt("shell_integration", Kind::Bool),
    opt("scrollback_lines", num(0.0, 1_000_000.0, 1000.0, true)),
    opt("cursor_blink", Kind::Bool),
    opt("cursor_smooth", Kind::Bool),
    opt("smooth_scroll", Kind::Bool),
    opt("option_as_alt", Kind::Bool),
    opt("confirm_close_running", Kind::Bool),
    opt("undo_close_s", num(0.0, 60.0, 1.0, true)),
    opt("block_marks", Kind::Choice(&["failed", "all", "off"])),
    opt("block_header", Kind::Choice(&["auto", "always", "off"])),
    opt(
        "predictive_echo",
        Kind::Choice(&["auto", "always", "never"]),
    ),
    flat(
        "graphics.max_mb",
        "graphics_max_mb",
        num(0.0, 65_536.0, 64.0, true),
    ),
    flat(
        "graphics.animation",
        "graphics_animation",
        Kind::Choice(&["focused", "always", "off"]),
    ),
    opt("scrollback_compress", Kind::Bool),
    // Copy, paste and links
    opt("copy_on_select", Kind::Bool),
    opt("copy_mode_keys", Kind::Choice(&["vi", "emacs"])),
    opt("paste_confirm_bytes", num(0.0, 1e12, 1_048_576.0, true)),
    opt("open_handler", Kind::Text { nullable: true }),
    opt("hint_kinds", Kind::Flags(HINT_KINDS)),
    opt("hint_patterns", Kind::Patterns),
    // Agents
    opt("notifications", Kind::Bool),
    opt("attention.input_after", num(0.1, 86_400.0, 1.0, false)),
    opt("attention.stall_after", num(0.1, 86_400.0, 5.0, false)),
    opt("attention.patterns", Kind::List),
    // History
    opt("history.enabled", Kind::Bool),
    opt("history.private", Kind::Bool),
    opt("history.output_lines", num(0.0, 500.0, 5.0, true)),
    opt("history.default_excludes", Kind::Bool),
    opt("history.exclude", Kind::Regexes),
    opt("history.retention_days", num(0.0, 36_500.0, 30.0, true)),
    opt("history.max_mb", num(1.0, 1_048_576.0, 64.0, true)),
    // Local AI
    opt("ai.enabled", Kind::Bool),
    opt("ai.endpoint", Kind::Text { nullable: false }),
    opt("ai.model", Kind::Text { nullable: false }),
    opt("ai.api", Kind::Choice(&["auto", "ollama", "openai"])),
    opt("ai.max_context_lines", num(0.0, 2000.0, 50.0, true)),
    opt("ai.timeout_s", num(1.0, 3600.0, 10.0, true)),
    opt("ai.allow_remote", Kind::Bool),
];

/// The tables whose keys are options of their own: a `ladybird.set` of one key keeps the rest.
pub const TABLES: &[&str] = &["ai", "attention", "history"];

/// The option with this `config.set` key.
pub fn find(key: &str) -> Option<&'static Opt> {
    OPTIONS.iter().find(|o| o.key == key)
}

/// The option whose value sits at this top-level key of the settings (`font_ligatures`).
pub fn find_flat(key: &str) -> Option<&'static Opt> {
    OPTIONS.iter().find(|o| o.flat.unwrap_or(o.key) == key)
}

impl Opt {
    /// The option's value in the `settings` of a `config.get` result (`theme`, `font.family`
    /// and `font.size` are fields of the result itself).
    pub fn read<'a>(&self, settings: &'a Value) -> Option<&'a Value> {
        if let Some(f) = self.flat {
            return settings.get(f);
        }
        match self.key.split_once('.') {
            Some((table, key)) => settings.get(table)?.get(key),
            None => settings.get(self.key),
        }
    }

    /// Checks a value for this option (null always means "back to the default"). `regex`
    /// compiles a pattern. The error is one line, without the option's name.
    pub fn check(
        &self,
        v: &Value,
        regex: &dyn Fn(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        if v.is_null() {
            return Ok(());
        }
        let list = |each: &dyn Fn(&str) -> Result<(), String>| -> Result<(), String> {
            // An empty Lua table reads as an empty object.
            if v.as_object().is_some_and(|o| o.is_empty()) {
                return Ok(());
            }
            let Some(a) = v.as_array() else {
                return Err(expected("a list of strings", v));
            };
            for (i, x) in a.iter().enumerate() {
                let s = x
                    .as_str()
                    .ok_or_else(|| format!("entry {}: {}", i + 1, expected("a string", x)))?;
                each(s).map_err(|e| format!("entry {}: {e}", i + 1))?;
            }
            Ok(())
        };
        match self.kind {
            Kind::Bool => v
                .is_boolean()
                .then_some(())
                .ok_or_else(|| expected("true or false", v)),
            Kind::Num { min, max, int, .. } => {
                let n = v.as_f64().ok_or_else(|| expected("a number", v))?;
                if !(min..=max).contains(&n) {
                    return Err(format!("{n} is out of range ({min} to {max})"));
                }
                if int && n.fract() != 0.0 {
                    return Err(format!("{n} is not a whole number"));
                }
                Ok(())
            }
            Kind::Choice(all) => {
                let s = v.as_str().ok_or_else(|| expected("a string", v))?;
                all.contains(&s)
                    .then_some(())
                    .ok_or_else(|| format!("\"{s}\" is not one of {}", all.join(", ")))
            }
            Kind::Flags(all) => list(&|s| {
                all.contains(&s)
                    .then_some(())
                    .ok_or_else(|| format!("\"{s}\" is not one of {}", all.join(", ")))
            }),
            Kind::Text { nullable } => {
                let s = v.as_str().ok_or_else(|| expected("a string", v))?;
                if !nullable && s.trim().is_empty() {
                    return Err("must not be empty".into());
                }
                Ok(())
            }
            Kind::Theme | Kind::Font => {
                let s = v.as_str().ok_or_else(|| expected("a string", v))?;
                (!s.trim().is_empty())
                    .then_some(())
                    .ok_or_else(|| "must not be empty".into())
            }
            Kind::Argv => {
                let a = v.as_array().ok_or_else(|| expected("a command", v))?;
                match a.first().and_then(Value::as_str) {
                    Some(p) if !p.is_empty() && a.iter().all(Value::is_string) => Ok(()),
                    _ => Err("must be a command: a program and its arguments".into()),
                }
            }
            Kind::List => list(&|_| Ok(())),
            Kind::Regexes => list(regex),
            Kind::Patterns => {
                if v.as_object().is_some_and(|o| o.is_empty()) {
                    return Ok(());
                }
                let a = v
                    .as_array()
                    .ok_or_else(|| expected("a list of tables", v))?;
                for (i, p) in a.iter().enumerate() {
                    check_pattern(p, regex).map_err(|e| format!("entry {}: {e}", i + 1))?;
                }
                Ok(())
            }
        }
    }
}

fn expected(what: &str, v: &Value) -> String {
    let got = match v {
        Value::Null => "nothing",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "a table",
    };
    format!("expected {what}, got {got}")
}

/// Checks one `hint_patterns` entry: `{ name = "jira", regex = "[A-Z]+-\\d+", open = "https://…/{0}" }`.
/// `open` is optional: a URL template where `{0}` is the match (shift+label opens it; only
/// http, https and mailto URLs ever open). `regex` compiles the pattern.
pub fn check_pattern(p: &Value, regex: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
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
    regex(re)?;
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

/// Split a command line into words, with shell quoting ('…', "…", \x) and nothing else: no
/// variables, globs or substitutions. `Err` when a quote is not closed.
pub fn split_command(s: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let (mut sq, mut dq, mut in_word) = (false, false, false);
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\'' if !dq => {
                sq = !sq;
                in_word = true;
            }
            '"' if !sq => {
                dq = !dq;
                in_word = true;
            }
            '\\' if !sq => {
                if let Some(n) = it.next() {
                    cur.push(n);
                }
                in_word = true;
            }
            c if c.is_whitespace() && !sq && !dq => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if sq || dq {
        return Err("a quote is not closed");
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

/// An argv as one command line that [`split_command`] reads back.
pub fn join_command(argv: &[&str]) -> String {
    argv.iter()
        .map(|a| {
            if !a.is_empty()
                && a.chars()
                    .all(|c| c.is_alphanumeric() || "-_./=:,+@%~".contains(c))
            {
                (*a).to_string()
            } else {
                format!("'{}'", a.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn any(_: &str) -> Result<(), String> {
        Ok(())
    }

    fn check(key: &str, v: Value) -> Result<(), String> {
        find(key).unwrap().check(&v, &any)
    }

    #[test]
    fn keys_are_unique_and_tables_are_known() {
        for (i, o) in OPTIONS.iter().enumerate() {
            assert!(OPTIONS[..i].iter().all(|x| x.key != o.key), "{}", o.key);
            if let Kind::Num { min, max, step, .. } = o.kind {
                assert!(min < max && step > 0.0, "{}", o.key);
            }
            if o.flat.is_none()
                && let Some((t, _)) = o.key.split_once('.')
            {
                assert!(TABLES.contains(&t) || t == "font", "{}", o.key);
            }
        }
        assert_eq!(find_flat("font_ligatures").unwrap().key, "font.ligatures");
        assert!(find("nope").is_none());
    }

    #[test]
    fn reads_flat_and_nested_values() {
        let s = json!({ "font_ligatures": true, "ai": { "model": "m" }, "padding": 4 });
        let read = |k: &str| find(k).unwrap().read(&s).cloned();
        assert_eq!(read("font.ligatures"), Some(json!(true)));
        assert_eq!(read("ai.model"), Some(json!("m")));
        assert_eq!(read("padding"), Some(json!(4)));
        assert_eq!(read("history.private"), None);
    }

    #[test]
    fn refuses_wrong_types_ranges_and_choices() {
        assert!(check("status_bar", json!(true)).is_ok());
        assert!(check("status_bar", json!("yes")).is_err());
        assert!(check("status_bar", Value::Null).is_ok(), "null resets");
        assert!(check("font.size", json!(13.5)).is_ok());
        assert!(
            check("font.size", json!(200))
                .unwrap_err()
                .contains("4 to 96")
        );
        assert!(check("scrollback_lines", json!(1.5)).is_err());
        assert!(
            check("block_marks", json!("some"))
                .unwrap_err()
                .contains("failed, all, off")
        );
        assert!(check("hint_kinds", json!(["url", "ip"])).is_ok());
        assert!(check("hint_kinds", json!({})).is_ok(), "an empty Lua table");
        assert!(check("hint_kinds", json!(["phone"])).is_err());
        assert!(check("shell", json!(["zsh", "-l"])).is_ok());
        assert!(check("shell", json!([])).is_err());
        assert!(check("shell", json!("zsh")).is_err());
        assert!(check("ai.model", json!("  ")).is_err());
        assert!(check("open_handler", json!("")).is_ok());
        assert!(
            check("font.features", json!([1]))
                .unwrap_err()
                .contains("entry 1")
        );
        let bad = |_: &str| Err("bad regex".to_string());
        let o = find("history.exclude").unwrap();
        assert!(
            o.check(&json!(["("]), &bad)
                .unwrap_err()
                .contains("bad regex")
        );
        let o = find("hint_patterns").unwrap();
        assert!(
            o.check(&json!([{ "name": "a", "regex": "x" }]), &any)
                .is_ok()
        );
        assert!(o.check(&json!([{ "regex": "x" }]), &any).is_err());
        assert!(
            o.check(&json!([{ "name": "a", "regex": "(" }]), &bad)
                .is_err()
        );
    }

    #[test]
    fn commands_split_and_join() {
        let w = split_command(r#"zsh -c 'echo "a b"' x\ y "" "#).unwrap();
        assert_eq!(w, ["zsh", "-c", "echo \"a b\"", "x y", ""]);
        let refs: Vec<&str> = w.iter().map(String::as_str).collect();
        assert_eq!(split_command(&join_command(&refs)).unwrap(), w);
        assert_eq!(split_command("it's").unwrap_err(), "a quote is not closed");
        assert!(split_command("  ").unwrap().is_empty());
    }
}
