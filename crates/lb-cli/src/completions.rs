//! `lb completions SHELL` (clap_complete scripts plus live pane and session names) and the
//! hidden `lb __complete` helper those scripts call.
//!
//! The static part comes from clap_complete. On top of it, zsh, bash and fish complete pane ids
//! and labels for every `TARGET` argument and session ids and names for `SESSION`, by running
//! `lb __complete targets|sessions`. The helper never starts a server, gives up after a short
//! timeout and prints nothing on errors, so a stopped or wedged server only costs the candidates.

use crate::Ctx;
use clap::{Command, ValueEnum};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::Duration;

/// Shells `lb completions` can generate for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ShellArg {
    Zsh,
    Bash,
    Fish,
    Powershell,
}

impl ShellArg {
    fn clap(self) -> clap_complete::Shell {
        match self {
            ShellArg::Zsh => clap_complete::Shell::Zsh,
            ShellArg::Bash => clap_complete::Shell::Bash,
            ShellArg::Fish => clap_complete::Shell::Fish,
            ShellArg::Powershell => clap_complete::Shell::PowerShell,
        }
    }
}

/// What `lb __complete` lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Kind {
    /// Pane ids and labels.
    Targets,
    /// Session ids and names.
    Sessions,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Targets => "targets",
            Kind::Sessions => "sessions",
        }
    }
}

/// Positional argument ids that get live candidates.
fn kind_of_positional(id: &str) -> Option<Kind> {
    match id {
        "target" => Some(Kind::Targets),
        "session" => Some(Kind::Sessions),
        _ => None,
    }
}

/// A (sub)command path whose first positional argument takes live candidates,
/// e.g. `(["wait"], Targets)` or `(["agent", "watch"], Targets)`.
type Site = (Vec<String>, Kind);

/// Every subcommand (up to two levels deep) whose first positional is a target or session.
fn sites(cmd: &Command) -> Vec<Site> {
    fn walk(cmd: &Command, path: &mut Vec<String>, out: &mut Vec<Site>) {
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            path.push(sub.get_name().to_string());
            let first = sub
                .get_arguments()
                .filter(|a| a.is_positional() && !a.is_hide_set())
                .min_by_key(|a| a.get_index().unwrap_or(usize::MAX));
            if let Some(kind) = first.and_then(|a| kind_of_positional(a.get_id().as_str())) {
                out.push((path.clone(), kind));
            }
            if path.len() < 2 {
                walk(sub, path, out);
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(cmd, &mut Vec::new(), &mut out);
    out
}

/// `cmd` without its hidden subcommands: clap_complete would still offer them.
fn visible(cmd: &Command) -> Command {
    let mut c = Command::new(cmd.get_name().to_string())
        .disable_help_subcommand(true)
        .subcommand_required(true);
    if let Some(v) = cmd.get_version() {
        c = c.version(v.to_string());
    }
    if let Some(a) = cmd.get_about() {
        c = c.about(a.clone());
    }
    for a in cmd.get_arguments() {
        c = c.arg(a.clone());
    }
    for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
        c = c.subcommand(sub.clone());
    }
    c
}

/// The completion script for `shell`. `cmd` is `lb`'s full clap command.
pub fn script(cmd: Command, shell: ShellArg) -> String {
    let sites = sites(&cmd);
    let mut cmd = visible(&cmd);
    let mut buf = Vec::new();
    clap_complete::generate(shell.clap(), &mut cmd, "lb", &mut buf);
    let base = String::from_utf8_lossy(&buf).into_owned();
    match shell {
        ShellArg::Zsh => zsh(base),
        ShellArg::Bash => bash(base, &sites),
        ShellArg::Fish => fish(base, &sites),
        ShellArg::Powershell => base,
    }
}

/// zsh: point every `target` / `session` argument (positional or `--session`) at helpers that
/// ask the server, falling back to nothing when it is not running.
fn zsh(base: String) -> String {
    let mut s = base
        .replace(":target:_default'", ":target:_lb_targets'")
        .replace(":session:_default'", ":session:_lb_sessions'")
        .replace(":SESSION:_default'", ":SESSION:_lb_sessions'");
    let helpers = r#"
(( $+functions[_lb_targets] )) ||
_lb_targets() {
    local -a items
    items=(${(f)"$(lb __complete targets --shell zsh 2>/dev/null)"})
    _describe -t panes 'pane' items
}
(( $+functions[_lb_sessions] )) ||
_lb_sessions() {
    local -a items
    items=(${(f)"$(lb __complete sessions --shell zsh 2>/dev/null)"})
    _describe -t sessions 'session' items
}
"#;
    // The helpers must exist before `compdef` runs `_lb` (and when this file is autoloaded from
    // fpath, before `_lb "$@"` at the bottom). clap's script ends with that dispatch block.
    match s.rfind("\nif [ \"$funcstack[1]\" = \"_lb\" ]") {
        Some(at) => s.insert_str(at + 1, helpers.trim_start()),
        None => s.push_str(helpers),
    }
    s
}

/// bash: wrap clap's `_lb` so the first argument after a target-taking subcommand (and the value
/// of `--session`) completes from the server; everything else is clap's static completion.
fn bash(base: String, sites: &[Site]) -> String {
    let mut s = base.replacen("_lb() {", "_lb_clap() {", 1);
    // clap registers `_lb`; register the wrapper instead.
    s = s.replace("complete -F _lb ", "complete -F _lb_dynamic ");
    let mut targets = Vec::new();
    let mut sessions = Vec::new();
    for (path, kind) in sites.iter().filter(|(p, _)| p.len() == 1) {
        match kind {
            Kind::Targets => targets.push(path[0].as_str()),
            Kind::Sessions => sessions.push(path[0].as_str()),
        }
    }
    let _ = write!(
        s,
        r#"
_lb_dynamic() {{
    local cur="${{COMP_WORDS[COMP_CWORD]}}" prev="${{COMP_WORDS[COMP_CWORD-1]}}"
    local i sub="" subi=0 kind=""
    for ((i = 1; i < COMP_CWORD; i++)); do
        case "${{COMP_WORDS[i]}}" in
            --server|--token|--fingerprint|--home) ((i++)) ;;
            -*) ;;
            *) sub="${{COMP_WORDS[i]}}"; subi=$i; break ;;
        esac
    done
    if [[ "$prev" == "--session" ]]; then
        kind=sessions
    elif [[ -n "$sub" && $COMP_CWORD -eq $((subi + 1)) && "$cur" != -* ]]; then
        case "$sub" in
            {targets}) kind=targets ;;
            {sessions}) kind=sessions ;;
        esac
    fi
    if [[ -n "$kind" ]]; then
        local words
        words="$(lb __complete "$kind" --shell bash 2>/dev/null)"
        if [[ -n "$words" ]]; then
            COMPREPLY=($(compgen -W "$words" -- "$cur"))
            return 0
        fi
    fi
    _lb_clap "$@"
}}
"#,
        targets = alt(&targets),
        sessions = alt(&sessions),
    );
    s
}

/// A bash `case` pattern; a never-matching one when empty.
fn alt(words: &[&str]) -> String {
    if words.is_empty() {
        "__lb_none__".into()
    } else {
        words.join("|")
    }
}

/// fish: extra `complete` lines with a command substitution for each target-taking subcommand.
fn fish(base: String, sites: &[Site]) -> String {
    let mut s = base;
    s.push_str("\n# Live pane and session names from the running server (`lb __complete`).\n");
    for (path, kind) in sites {
        let cond = match path.as_slice() {
            [a] => format!("__fish_lb_using_subcommand {a}"),
            [a, b] => {
                format!("__fish_lb_using_subcommand {a}; and __fish_seen_subcommand_from {b}")
            }
            _ => continue,
        };
        let _ = writeln!(
            s,
            "complete -c lb -n \"{cond}\" -f -a \"(lb __complete {} --shell fish 2>/dev/null)\"",
            kind.as_str()
        );
    }
    let _ = writeln!(
        s,
        "complete -c lb -l session -f -a \"(lb __complete sessions --shell fish 2>/dev/null)\""
    );
    s
}

/// How long `lb __complete` waits for the server before giving up silently.
const COMPLETE_TIMEOUT: Duration = Duration::from_millis(400);

/// `lb __complete KIND`: candidates, one per line, formatted for `shell`. Never starts a server,
/// never prints an error, always exits 0.
pub fn complete(ctx: &Ctx, kind: Kind, shell: ShellArg) -> i32 {
    let g = ctx.g.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ctx = Ctx { g };
        let state = (|| {
            let mut c = ctx.connect_existing().ok()??;
            let _ = c.set_read_timeout(Some(COMPLETE_TIMEOUT));
            c.call("state.get", json!({})).ok()
        })();
        let _ = tx.send(state);
    });
    let Ok(Some(state)) = rx.recv_timeout(COMPLETE_TIMEOUT) else {
        return 0;
    };
    let out = render(&candidates(&state, kind), shell);
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(out.as_bytes());
    let _ = o.flush();
    0
}

/// `(value, description)` pairs from a `state.get` result.
pub fn candidates(state: &Value, kind: Kind) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match kind {
        Kind::Targets => {
            let Some(panes) = state.get("panes").and_then(Value::as_object) else {
                return out;
            };
            let mut ids: Vec<&String> = panes.keys().collect();
            // p2 before p10.
            ids.sort_by_key(|id| {
                (
                    id.trim_start_matches(|c: char| !c.is_ascii_digit())
                        .parse::<u64>()
                        .unwrap_or(u64::MAX),
                    id.to_string(),
                )
            });
            for id in ids {
                let p = &panes[id.as_str()];
                let label = s(p, "label");
                let title = s(p, "title");
                let desc = [label.as_str(), title.as_str()]
                    .into_iter()
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(" - ");
                out.push((id.clone(), desc));
                if !label.is_empty() {
                    let desc = if title.is_empty() {
                        id.clone()
                    } else {
                        format!("{id} - {title}")
                    };
                    out.push((label, desc));
                }
            }
        }
        Kind::Sessions => {
            let empty = Vec::new();
            for sess in state
                .get("sessions")
                .and_then(Value::as_array)
                .unwrap_or(&empty)
            {
                let id = s(sess, "id");
                let name = s(sess, "name");
                out.push((id.clone(), name.clone()));
                if !name.is_empty() && name != id {
                    out.push((name, id));
                }
            }
        }
    }
    out
}

/// One printable line per candidate. Values with whitespace or control characters are dropped
/// (no shell can complete them as one word without quoting); descriptions are cleaned and cut.
pub fn render(items: &[(String, String)], shell: ShellArg) -> String {
    let mut out = String::new();
    for (value, desc) in items {
        if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            continue;
        }
        let desc: String = desc
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(60)
            .collect();
        match shell {
            ShellArg::Zsh => {
                let v = value.replace('\\', "\\\\").replace(':', "\\:");
                if desc.is_empty() {
                    let _ = writeln!(out, "{v}");
                } else {
                    let _ = writeln!(out, "{v}:{desc}");
                }
            }
            ShellArg::Fish if !desc.is_empty() => {
                let _ = writeln!(out, "{value}\t{desc}");
            }
            _ => {
                let _ = writeln!(out, "{value}");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn lb() -> Command {
        crate::Cli::command()
    }

    #[test]
    fn sites_cover_target_commands() {
        let sites = sites(&lb());
        let has = |p: &[&str], k: Kind| {
            sites.iter().any(|(path, kind)| {
                path.iter().map(String::as_str).eq(p.iter().copied()) && *kind == k
            })
        };
        for c in [
            "wait", "capture", "send", "attach", "close", "zoom", "label", "split",
        ] {
            assert!(has(&[c], Kind::Targets), "{c} missing from {sites:?}");
        }
        assert!(has(&["tab"], Kind::Sessions));
        assert!(has(&["kill-session"], Kind::Sessions));
        // Hidden helpers never show up.
        assert!(!sites.iter().any(|(p, _)| p[0].starts_with("__")));
    }

    #[test]
    fn every_shell_generates_and_mentions_lb() {
        for sh in ShellArg::value_variants() {
            let s = script(lb(), *sh);
            assert!(s.len() > 1000, "{sh:?} script too short");
            assert!(s.contains("run"), "{sh:?}");
            assert!(
                s.contains("completions"),
                "{sh:?} lacks the completions command"
            );
        }
        // The hidden helpers are never offered as subcommands.
        assert!(!script(lb(), ShellArg::Powershell).contains("__complete"));
    }

    #[test]
    fn zsh_uses_live_helpers() {
        let s = script(lb(), ShellArg::Zsh);
        assert!(s.contains(":target:_lb_targets'"));
        assert!(s.contains("_lb_sessions'"));
        assert!(!s.contains(":target:_default'"));
        let helper = s.find("_lb_targets() {").unwrap_or(usize::MAX);
        let dispatch = s.rfind("compdef _lb lb").unwrap_or(0);
        assert!(
            helper < dispatch,
            "helpers must be defined before the dispatch block"
        );
    }

    #[test]
    fn bash_wraps_clap() {
        let s = script(lb(), ShellArg::Bash);
        assert!(s.contains("_lb_clap() {"));
        assert!(s.contains("complete -F _lb_dynamic "));
        assert!(!s.contains("complete -F _lb "));
        assert!(s.contains("wait|") || s.contains("|wait|") || s.contains("|wait)"));
    }

    #[test]
    fn fish_adds_dynamic_lines() {
        let s = script(lb(), ShellArg::Fish);
        assert!(s.contains("__fish_lb_using_subcommand wait\" -f -a \"(lb __complete targets"));
        assert!(s.contains("__fish_lb_using_subcommand tab\" -f -a \"(lb __complete sessions"));
    }

    fn state() -> Value {
        json!({
            "sessions": [{ "id": "s1", "name": "main" }, { "id": "s2", "name": "s2" }],
            "panes": {
                "p10": { "id": "p10", "title": "zsh" },
                "p2": { "id": "p2", "label": "tests", "title": "cargo test" },
                "p3": { "id": "p3", "label": "has space", "title": "x\u{1b}y" },
                "p4": { "id": "p4", "label": "a:b" },
            }
        })
    }

    #[test]
    fn candidates_and_rendering() {
        let t = candidates(&state(), Kind::Targets);
        assert_eq!(t[0].0, "p2");
        assert_eq!(t[1], ("tests".into(), "p2 - cargo test".into()));
        assert_eq!(t.last().map(|x| x.0.as_str()), Some("p10"));
        let zsh = render(&t, ShellArg::Zsh);
        assert!(zsh.contains("p2:tests - cargo test\n"));
        assert!(zsh.contains("a\\:b:p4\n"));
        // A label with a space cannot be one word: dropped (it stays in p3's description).
        assert!(!zsh.lines().any(|l| l.starts_with("has")));
        assert!(zsh.contains("p3:has space - x y\n"));
        assert!(!zsh.contains('\u{1b}'));
        let bash = render(&t, ShellArg::Bash);
        assert_eq!(bash.lines().filter(|l| l.contains(' ')).count(), 0);
        let fish = render(&t, ShellArg::Fish);
        assert!(fish.contains("tests\tp2 - cargo test\n"));
        let s = candidates(&state(), Kind::Sessions);
        assert_eq!(
            s,
            vec![
                ("s1".into(), "main".into()),
                ("main".into(), "s1".into()),
                ("s2".into(), "s2".into())
            ]
        );
    }
}
