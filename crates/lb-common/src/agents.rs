//! Agents of the user's own: the setting `agents`, which says how a program that Ladybird does not know is started
//! with a prompt and how it goes on with its conversation (docs/config.md, docs/mcp.md).
//!
//! ```
//! use lb_common::agents::{Agent, find};
//! use serde_json::json;
//! let s = json!({ "agents": { "opencode": { "prompt": "--prompt", "resume": ["--continue"] } } });
//! let a = find(&s, "opencode").unwrap().unwrap();
//! assert_eq!(a.command, ["opencode"]);
//! assert_eq!(a.prompt.as_deref(), Some("--prompt"));
//! assert_eq!(a.resume, ["--continue"]);
//! assert_eq!(find(&s, "goose"), Ok(None));
//! ```

use serde_json::Value;

/// The kinds Ladybird knows by itself.
pub const KNOWN: [&str; 4] = ["claude", "codex", "gemini", "agy"];
/// The longest name. Attempts of a fleet and worktrees are called after it.
pub const MAX_NAME: usize = 16;
/// For hints to the user.
pub const NAME_RULE: &str = "1 to 16 small letters and digits, a letter first";

/// An entry of `agents`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub name: String,
    /// The program with what it always gets. The name when it is left out.
    pub command: Vec<String>,
    /// The option before the prompt; `None`: the prompt is the last word.
    pub prompt: Option<String>,
    /// What opens its last conversation, after the command. Empty: a new one starts.
    pub resume: Vec<String>,
}

pub fn is_name(s: &str) -> bool {
    s.len() <= MAX_NAME
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The names in `settings.agents` that an agent can have, in order.
pub fn names(settings: &Value) -> Vec<&str> {
    let all = settings.get("agents").and_then(Value::as_object);
    let all = all.into_iter().flatten().map(|(k, _)| k.as_str());
    all.filter(|k| is_name(k)).collect()
}

/// The entry `name` of `settings.agents`.
pub fn find(settings: &Value, name: &str) -> Result<Option<Agent>, String> {
    match settings.get("agents").and_then(|a| a.get(name)) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => read(name, v).map(Some),
    }
}

/// Everything that is wrong with the setting, one line each.
pub fn check(v: &Value) -> Vec<String> {
    match v {
        Value::Null => Vec::new(),
        Value::Object(all) => all
            .iter()
            .filter_map(|(name, v)| read(name, v).err())
            .collect(),
        _ => vec!["setting agents: expected a table".into()],
    }
}

fn read(name: &str, v: &Value) -> Result<Agent, String> {
    let bad = |what: &str| Err(format!("setting agents.{name}: {what}"));
    if !is_name(name) {
        return bad(&format!("the name must be {NAME_RULE}"));
    }
    if KNOWN.contains(&name) {
        return bad(
            "Ladybird knows this agent already; choose another name for your own way to start it",
        );
    }
    let Some(t) = v.as_object() else {
        return bad("expected a table");
    };
    if let Some(k) = t
        .keys()
        .find(|k| !matches!(k.as_str(), "command" | "prompt" | "resume"))
    {
        return bad(&format!("unknown key {k:?} (command, prompt, resume)"));
    }
    let Some(command) = words(t.get("command")) else {
        return bad("command must be a list of strings");
    };
    let command = if command.is_empty() {
        vec![name.to_string()]
    } else {
        command
    };
    if command[0].is_empty() {
        return bad("command begins with an empty string");
    }
    let prompt = match t.get("prompt") {
        None | Some(Value::Null) => None,
        Some(Value::String(p)) if p.len() > 1 && p.starts_with('-') => Some(p.clone()),
        Some(_) => return bad("prompt must be the option before the prompt, like \"--prompt\""),
    };
    let Some(resume) = words(t.get("resume")) else {
        return bad("resume must be a list of strings");
    };
    Ok(Agent {
        name: name.into(),
        command,
        prompt,
        resume,
    })
}

/// A list of strings. Lua cannot tell an empty list from an empty table.
fn words(v: Option<&Value>) -> Option<Vec<String>> {
    match v {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Object(o)) if o.is_empty() => Some(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|w| w.as_str().filter(|w| !w.contains('\0')).map(String::from))
            .collect(),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_left_out() {
        let s = json!({ "agents": { "goose": {}, "crush": { "command": {}, "prompt": null, "resume": {} } } });
        for name in ["goose", "crush"] {
            let a = find(&s, name).unwrap().unwrap();
            assert_eq!(
                (a.command, a.prompt, a.resume),
                (vec![name.to_string()], None, vec![])
            );
        }
        assert_eq!(names(&s), ["crush", "goose"]);
        assert!(names(&json!({})).is_empty());
        assert_eq!(find(&json!({}), "goose"), Ok(None));
    }

    #[test]
    fn what_is_wrong() {
        for (name, v, says) in [
            ("Goose", json!({}), "small letters"),
            ("my-agent", json!({}), "small letters"),
            ("2fast", json!({}), "small letters"),
            ("averyveryverylongname", json!({}), "small letters"),
            ("claude", json!({}), "knows this agent"),
            ("goose", json!("goose"), "a table"),
            ("goose", json!({ "args": [] }), "unknown key \"args\""),
            (
                "goose",
                json!({ "command": "goose run" }),
                "command must be",
            ),
            (
                "goose",
                json!({ "command": ["goose", 1] }),
                "command must be",
            ),
            ("goose", json!({ "command": [""] }), "empty string"),
            ("goose", json!({ "command": ["a\0b"] }), "command must be"),
            ("goose", json!({ "prompt": "text" }), "the option before"),
            ("goose", json!({ "prompt": "-" }), "the option before"),
            ("goose", json!({ "prompt": ["-p"] }), "the option before"),
            ("goose", json!({ "resume": "last" }), "resume must be"),
        ] {
            let e = check(&json!({ name: v.clone() }));
            assert_eq!(e.len(), 1, "{name} {v}");
            assert!(
                e[0].starts_with(&format!("setting agents.{name}: ")) && e[0].contains(says),
                "{}",
                e[0]
            );
        }
        assert_eq!(check(&json!([1])), ["setting agents: expected a table"]);
        assert!(check(&json!({ "goose": { "resume": ["--continue"] } })).is_empty());
    }
}
