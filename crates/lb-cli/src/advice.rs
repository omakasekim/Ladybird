//! What to do about an error: the second line `lb` prints under it, and MCP clients get too.
//!
//! Errors come from many places (the server, also an older one or one on another machine, git,
//! ssh, the system) and most only know what went wrong. Which command helps is known here. A
//! message that names the next step itself is left alone.

use crate::conn::ServerError;

/// (all of these are in the message, what to do). The first match counts.
type Rule = (&'static [&'static str], &'static str);

const PANES: &str = "lb ls shows the panes with their ids and labels";
const SESSIONS: &str = "lb ls shows the sessions and tabs with their ids";
const LOG: &str = "server.log in the Ladybird home says more; lb doctor checks the installation";
const TOKEN: &str = "copy the address and token again from the server's side (lb share, or \
                     server.json in its home); lb connect URL saves them";
const SSH_SPEC: &str = "write it as [user@]host[:port], or use a Host name from ~/.ssh/config";
const FORWARD: &str = "for example 8080:localhost:80";

const RULES: &[Rule] = &[
    // Panes, tabs, sessions.
    (&["no pane "], PANES),
    (&["no such pane"], PANES),
    (
        &["pane has no terminal"],
        "lb restart PANE starts its program again",
    ),
    (
        &["pane process is not running"],
        "lb restart PANE starts its program again",
    ),
    (&["pane vanished"], PANES),
    (&["pane closed"], PANES),
    (&["no pane or worktree named"], PANES),
    (
        &["pane not in a layout"],
        "it was closed just now; lb ls shows what is there",
    ),
    (&["no such session"], SESSIONS),
    (
        &["no session"],
        "lb new starts one; lb ls shows those that are there",
    ),
    (&["no such tab"], SESSIONS),
    (
        &["label ", " is taken"],
        "choose another name, or give that pane another one: lb label",
    ),
    (
        &["a label may not look like a pane id"],
        "put a letter in front that is not p, for example build7",
    ),
    (
        &["no command blocks"],
        "lb init sets up shell integration; lb capture reads the plain text",
    ),
    (&["no such block"], "lb blocks PANE lists them"),
    (
        &["no failed command in"],
        "lb blocks PANE lists the commands with their exit codes",
    ),
    (
        &["nothing to bring back"],
        "setting undo_s keeps closed panes for longer",
    ),
    (
        &["nothing to undo"],
        "setting undo_s keeps closed panes for longer",
    ),
    (
        &["conflict: timeout"],
        "the pane goes on; wait again, longer with --timeout, or look: lb capture PANE",
    ),
    (
        &["timed out waiting for"],
        "the pane goes on; wait again, longer with --timeout, or look: lb capture PANE",
    ),
    (
        &["does not ask anything any more"],
        "lb attention shows who asks now",
    ),
    (
        &["asks something else now"],
        "lb attention shows the new question",
    ),
    (
        &["has its answer already"],
        "its program has not gone on yet; lb capture PANE shows what it does",
    ),
    (&["is drawing something just now"], "try again in a moment"),
    (
        &["is too low to show all of its question"],
        "make the pane higher, or answer in it",
    ),
    // Layouts, sessions as files, configuration.
    (&["no saved layout"], "lb layout ls lists them"),
    (&["no layout "], "lb layout ls lists them"),
    (
        &["layout ", " exists"],
        "choose another name, or replace it with --force",
    ),
    (&["not a layout file"], "lb layout save NAME writes one"),
    (
        &["not a Ladybird session export"],
        "lb session export writes one",
    ),
    (
        &["export version"],
        "import it with the Ladybird version that wrote it, or a newer one",
    ),
    (
        &["layout version"],
        "use the Ladybird version that wrote it, or a newer one",
    ),
    (
        &["no action "],
        "actions are defined in init.lua; lb config check shows what it says",
    ),
    (
        &["config host not running"],
        "lb config check shows why init.lua did not load",
    ),
    (
        &["did not finish"],
        "it may still be running; lb config check looks at init.lua",
    ),
    // Fleets, plans, runbooks, worktrees.
    (&["has no attempt"], "lb fleet show FLEET lists them"),
    (&["no fleet "], "lb fleet ls lists them"),
    (&["no plans yet"], "lb plan run FILE.toml starts one"),
    (&["no plan "], "lb plan ls lists them"),
    (
        &["plan ", " has a runner already"],
        "lb plan status shows how far it is",
    ),
    (
        &["did not stop the plan within"],
        "try again; lb plan status shows whether it still runs",
    ),
    (
        &["empty command"],
        "write it after the options, for example: lb run make test",
    ),
    (&["no runbook has run yet"], "lb runbook FILE.md runs one"),
    (&["no results yet"], "lb runbook FILE.md runs it"),
    (
        &["runbook pane", " closed"],
        "lb runbook FILE.md --resume goes on where it stopped",
    ),
    (&["not approved"], "read it, then lb runbook trust FILE.md"),
    (
        &["is locked by another"],
        "wait until the other git command is done and try again",
    ),
    (
        &["is not a git repository"],
        "go to one, or name it with --cwd",
    ),
    (
        &["not a git repository"],
        "go to one, or name it with --cwd",
    ),
    (
        &["index.lock"],
        "another git runs there; if none does, delete that file",
    ),
    // History, search, recordings, themes.
    (&["history is unavailable"], LOG),
    (&["history writer stopped"], LOG),
    (
        &["history query timed out"],
        "narrow it down: --since, --cwd or fewer results",
    ),
    (
        &["bad regex"],
        "put a \\ before characters that are meant as they are, such as ( or *",
    ),
    (
        &["not an asciicast"],
        "lb record writes such files; other tools write other formats",
    ),
    (&["empty file"], "lb record writes a recording"),
    (
        &["expected <key>Ansi 0 Color</key>"],
        "export the profile from iTerm2 again: Color Presets > Export",
    ),
    (&["no [colors] table"], "convert it with: alacritty migrate"),
    (&["colour in the"], "add it to the file and import it again"),
    // Shares, addresses, files sent.
    (&["no share "], "lb share ls lists them"),
    (&["no device "], "lb alerts lists them"),
    (
        &["is not on the list"],
        "lb share host ls lists them; lb share host add allows one",
    ),
    (&["unauthorized"], TOKEN),
    (&["token has characters no token has"], TOKEN),
    (
        &["forbidden"],
        "this share does not allow it; its owner can give another role: lb share",
    ),
    (
        &["upload larger than"],
        "copy the file with scp or rsync instead",
    ),
    (&["no such upload"], "start the upload again"),
    (
        &["not a fingerprint"],
        "the server's owner sees it with lb server status",
    ),
    (
        &["bad fingerprint"],
        "the server's owner sees it with lb server status",
    ),
    // What was asked cannot be done like this.
    (
        &["is not a usable branch name"],
        "rename the branch: git branch -m NEW",
    ),
    (
        &["refusing to review"],
        "review it with git yourself, in that directory",
    ),
    (&["contains a NUL byte"], "take that character out"),
    (
        &["cannot send diffs"],
        "look at it there, or restart that server to upgrade it",
    ),
    (
        &["does not exist in"],
        "git branch lists them; name another one with --into",
    ),
    (
        &["both changed"],
        "merge the target branch into the worktree, resolve it there and finish again",
    ),
    (&["nothing to open a PR for"], "commit the work there first"),
    (
        &["gh pr create failed"],
        "gh auth status shows whether gh is logged in",
    ),
    (
        &["empty question"],
        "write it after the options, for example: lb ask why did this fail",
    ),
    (
        &["only http, https, mailto and file URLs open"],
        "open it yourself if you trust it",
    ),
    (
        &["open_handler is empty"],
        "set open_handler in the settings to a command, or remove it",
    ),
    (&["empty duration"], "for example 30m, 2h or 7d"),
    (&["bad duration"], "for example 30m, 2h or 7d"),
    (&["invalid timeout"], "give a number of seconds"),
    (&["bad size"], "for example 500K, 10M or 1G"),
    (
        &["event times go backwards"],
        "the file is damaged; record it again",
    ),
    (
        &["not a Ladybird session file"],
        "lb session export writes one",
    ),
    (
        &["invalid zstd stream"],
        "the file is damaged or cut off; export the session again",
    ),
    (
        &["no match ", " found)"],
        "take a number from the list: lb search TEXT",
    ),
    (&["not trusted"], "read it, then lb runbook trust FILE.md"),
    (
        &["changed since it was approved"],
        "read it again, then lb runbook trust FILE.md",
    ),
    (
        &["no runnable steps"],
        "steps are fenced blocks tagged sh, bash, zsh or console",
    ),
    (&["no step "], "name one of these, or its number"),
    // Plan files.
    (
        &["plan has no [[task]]"],
        "add one: [[task]] with an id and a command",
    ),
    (&["plan has more than"], "split it into several plans"),
    (&["duplicate task id"], "give each task its own id"),
    (&["vars are for runbook tasks"], "use env for other tasks"),
    (
        &["are for agent tasks"],
        "add agent = \"claude\", or take them out",
    ),
    (
        &["depends on"],
        "correct depends_on; lb plan run --dry-run checks the file",
    ),
    (
        &["dependency cycle"],
        "take one of these out of depends_on; lb plan run --dry-run checks the file",
    ),
    (&["bad plan id"], "lb plan ls lists them"),
    (
        &["no free plan id"],
        "give the plan another name, or delete old ones in plans/ of the Ladybird home",
    ),
    (
        &["no free worktree name"],
        "lb agent worktrees lists them; finish those that are done",
    ),
    (
        &["worktree tasks need a local server"],
        "run the plan on that computer, or without worktree",
    ),
    (
        &["unknown agent"],
        "the setting agents in init.lua adds others; lb config check looks at it",
    ),
    (&["a prompt that starts with -"], "put another word first"),
    (
        &["plan: "],
        "correct that line; lb plan run --dry-run checks the file",
    ),
    (
        &["server not reachable"],
        "lb server status shows whether it runs",
    ),
    // Privacy, history, the server's own files.
    (
        &["is private"],
        "lb history --private off turns that off for the pane",
    ),
    (
        &["typed with a leading space"],
        "run it again without the space, or ask about another block",
    ),
    (
        &["no history entry"],
        "lb history shows them with their ids",
    ),
    (&["cannot be moved aside"], LOG),
    (
        &["another ladybirdd is already running"],
        "lb uses it; lb server stop ends it",
    ),
    (
        &["init.lua defines layout"],
        "choose another name, or change it in init.lua",
    ),
    (&["layout ", " init.lua"], "change it in init.lua"),
    (
        &["has no certificate"],
        "remove the tls directory in the Ladybird home; the server makes a new one",
    ),
    // Neither side can help it.
    (
        &["returned no pane"],
        "lb version shows both versions; restart the older side",
    ),
    (
        &["unknown tool"],
        "restart the MCP client, so that it reads the list of tools again",
    ),
    (
        &["is not installed on"],
        "or use the host without Ladybird: lb ssh HOST --plain",
    ),
    (
        &["native SSH domains need"],
        "use the system's ssh: --openssh",
    ),
    (
        &["is not a sha256 file"],
        "download the release and its .sha256 file again",
    ),
    // A new server in the place of the running one.
    (
        &["server is about to stop"],
        "once it has, the installed version starts with the next command",
    ),
    (
        &["is being replaced already"],
        "that takes a few seconds; lb server status shows which version runs",
    ),
    (&["while it took over"], LOG),
    (&["cannot take over: "], LOG),
    (
        &[" does not run: "],
        if cfg!(target_os = "macos") {
            "open the new Ladybird once and allow it to run, which macOS asks for a downloaded app, then try again"
        } else {
            "install Ladybird again, or name another one: lb server restart --program FILE"
        },
    ),
    // The way to a server.
    (
        &["LADYBIRD_NO_AUTOSTART"],
        "start it with lb server start, or unset LADYBIRD_NO_AUTOSTART",
    ),
    (
        &["is ladybirdd installed?"],
        "ladybirdd belongs next to lb; install Ladybird again",
    ),
    (
        &["ladybirdd did not come up"],
        "lb doctor looks for the reason; then try again",
    ),
    (
        &["server closed the connection"],
        "lb server status shows whether it runs; then try again",
    ),
    (
        &["lost the connection to the server"],
        "lb server status shows whether it runs; then try again",
    ),
    (
        &["protocol error from server"],
        "lb version shows both versions; restart the older side",
    ),
    (
        &["server sent invalid JSON"],
        "lb version shows both versions; restart the older side",
    ),
    (&["unknown method"], "lb api lists what this server knows"),
    (
        &["unknown server"],
        "lb servers lists them; lb connect adds one",
    ),
    (&["no known server"], "lb known lists them"),
    (
        &["LADYBIRD_DIST"],
        "or use the host without Ladybird: lb ssh --plain",
    ),
    (
        &["Permission denied (publickey"],
        "check the key with: ssh -v HOST",
    ),
    (&["bad ssh destination"], SSH_SPEC),
    (&["bad port", " in forward"], FORWARD),
    (&["bad forward"], FORWARD),
    (&["bad port"], "a port is a number from 1 to 65535"),
    (&["server URL"], "for example wss://host:7890/#token=..."),
    (
        &["forwarded agent"],
        "connect without -A, or allow it there: AllowAgentForwarding in sshd_config",
    ),
    (
        &["installing on the remote host failed"],
        "install Ladybird there yourself, or use lb ssh HOST --plain",
    ),
    (
        &["no endpoint to connect to"],
        "check HostName and Port in ~/.ssh/config",
    ),
    (
        &["local socket path is too long"],
        "name a shorter home: --home or LADYBIRD_HOME",
    ),
    (
        &["ssh connection to"],
        "check that plain ssh works: ssh HOST",
    ),
    (
        &["ssh ", " failed ("],
        "check that plain ssh works: ssh HOST",
    ),
    (&["unbalanced [ ]"], "write IPv6 addresses as [::1]"),
    (
        &["task has no command"],
        "give the task a command, an agent or a runbook",
    ),
    (
        &["ProxyJump"],
        "correct ProxyJump in ~/.ssh/config, or pass another way with -J",
    ),
    (
        &["refused to listen for -R"],
        "choose another port, or allow it there: AllowTcpForwarding in sshd_config",
    ),
    (
        &["refused a terminal"],
        "allow it there: PermitTTY in sshd_config",
    ),
    (
        &["the remote host refused"],
        "its sshd_config or the key's options forbid it; ask its owner",
    ),
    (
        &["agent forwarding"],
        "connect without -A, or allow it there: AllowAgentForwarding in sshd_config",
    ),
    (
        &["the remote bootstrap printed no socket"],
        "lb ssh HOST --plain shows what a login prints there",
    ),
    (
        &["remote host closed the channel"],
        "try again; lb ssh HOST --plain works without Ladybird there",
    ),
    (
        &["remote ladybirdd's socket cannot be reached"],
        "look there: ssh HOST lb server status",
    ),
    (
        &["TLS handshake"],
        "check that the address and port are a Ladybird server with TLS on (wss://)",
    ),
    (
        &["handshake"],
        "check that the address and port are a Ladybird server",
    ),
    (
        &["Connection refused"],
        "nothing listens there: check the port, and lb server status on that side",
    ),
    (
        &["failed to lookup address"],
        "check the name and your network",
    ),
    (&["resolving "], "check the name and your network"),
    (
        &["resolved to no addresses"],
        "check the name and your network",
    ),
    (
        &["timed out"],
        "check that the host is up and no firewall is in between, then try again",
    ),
    (
        &["connecting to"],
        "check the address, and lb server status on that side",
    ),
    (
        &["connection closed"],
        "try again; lb server status on that side shows whether it runs",
    ),
    (&["HOME", " is not set"], "set LADYBIRD_HOME or pass --home"),
    // The system.
    (
        &["No space left on device"],
        "free some space; lb doctor shows what Ladybird uses",
    ),
    (
        &["Too many open files"],
        "raise the limit (ulimit -n) and restart the server",
    ),
    (
        &["Read-only file system"],
        "name a home that can be written: --home or LADYBIRD_HOME",
    ),
    (
        &["Permission denied"],
        "check who owns it; for the Ladybird home, lb doctor --fix sets it right",
    ),
    (
        &["Operation not permitted"],
        "check who owns it, and the app's access to files in System Settings",
    ),
    (
        &["No such file or directory"],
        "check the path; relative ones count from the current directory",
    ),
    (&["Is a directory"], "name a file"),
    (&["Not a directory"], "check the path"),
    (&["not UTF-8"], "save the file as UTF-8"),
    (&["not valid UTF-8"], "save the file as UTF-8"),
    (&["internal: "], LOG),
];

/// What to do about `text`; `None` when it says so itself or nothing is known.
fn for_text(text: &str) -> Option<&'static str> {
    RULES
        .iter()
        .find(|(parts, _)| parts.iter().all(|p| text.contains(p)))
        .map(|(_, step)| *step)
}

/// Words that show that a message already names the way on.
fn says_it(text: &str) -> bool {
    [
        "; pass ",
        "(pass ",
        ": pass ",
        "pass --",
        ": use ",
        ": turn ",
        "; use ",
        ". Use ",
        "usage:",
        "lb kill-server",
        "try again",
        "(see lb ",
        " with lb ",
        "; see ",
        "run `lb",
        "yourself",
    ]
    .iter()
    .any(|w| text.contains(w))
}

/// The text of an error and what to do about it.
pub fn explain(e: &anyhow::Error) -> (String, Option<String>) {
    let se = e.downcast_ref::<ServerError>();
    let text = se.map_or_else(|| format!("{e:#}"), ToString::to_string);
    if says_it(&text) {
        return (text, None);
    }
    let step = for_text(&text).or(match se.map(|s| s.code.as_str()) {
        Some("bad_request") => {
            Some("lb COMMAND --help shows what it takes; for lb call: lb api METHOD")
        }
        Some("internal") => Some(LOG),
        Some("not_found") => Some("lb ls shows what is there"),
        _ => None,
    });
    (text, step.map(String::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(code: &str, message: &str) -> anyhow::Error {
        ServerError {
            code: code.into(),
            message: message.into(),
        }
        .into()
    }

    #[test]
    fn common_errors_name_the_next_step() {
        for (code, message, want) in [
            ("not_found", "no pane p99", "lb ls"),
            ("not_found", "no such session", "lb ls"),
            ("not_found", "no saved layout x", "lb layout ls"),
            ("not_found", "no fleet x", "lb fleet ls"),
            ("not_found", "no share x", "lb share ls"),
            ("not_found", "something new", "lb ls"),
            ("not_found", "unknown method a.b", "lb api"),
            ("conflict", "timeout", "--timeout"),
            ("conflict", "label a is taken", "lb label"),
            ("conflict", "pane process is not running", "lb restart"),
            (
                "conflict",
                "ladybirdd 2.0.1 was tried and cannot take over: no answer after 60 s. Nothing has changed",
                "server.log",
            ),
            ("bad_request", "missing `cols`", "--help"),
            ("internal", "openpty: nope", "server.log"),
        ] {
            let (text, step) = explain(&server(code, message));
            assert_eq!(text, format!("{code}: {message}"));
            assert!(
                step.as_ref().is_some_and(|s| s.contains(want)),
                "{message}: {step:?}"
            );
        }
    }

    /// The commands named here exist.
    #[test]
    fn the_commands_exist() {
        use clap::CommandFactory;
        let root = crate::Cli::command();
        let mut n = 0;
        for (_, step) in RULES {
            for (i, _) in step.match_indices("lb ") {
                if i > 0 && step.as_bytes()[i - 1].is_ascii_alphanumeric() {
                    continue;
                }
                let mut cmd = &root;
                let end = step[i..]
                    .find([';', ',', ':', '(', ')'])
                    .map_or(step.len(), |e| i + e);
                for w in step[i + 3..end].split(' ') {
                    if let Some(sub) = cmd.find_subcommand(w) {
                        cmd = sub;
                    } else if let Some(o) = w.strip_prefix("--") {
                        assert!(
                            cmd.get_arguments().any(|a| a.get_long() == Some(o)),
                            "{step}: {} has no --{o}",
                            cmd.get_name()
                        );
                    } else if cmd.get_name() == "lb" {
                        // "lb uses it", "lb and ...": a sentence.
                        assert!(["uses", "belongs"].contains(&w), "{step}: no command {w}");
                    } else {
                        assert!(
                            !cmd.is_subcommand_required_set()
                                || !w.chars().all(|c| c.is_ascii_lowercase()),
                            "{step}: {} has no {w}",
                            cmd.get_name()
                        );
                    }
                    n += 1;
                    if cmd.get_name() == "lb" {
                        break;
                    }
                }
            }
        }
        assert!(n > 60, "{n}");
    }

    #[test]
    fn a_message_that_says_it_gets_no_second_one() {
        for m in [
            "p1 is idle, not waiting; pass --force to send anyway",
            "bad time \"x\": use 30m, 2h",
        ] {
            assert_eq!(explain(&anyhow::anyhow!("{m}")).1, None, "{m}");
        }
    }

    /// Every message in the sources of lb, the server and the remote client has a next step: its
    /// own or one from here. A new one that has neither is listed.
    #[test]
    fn every_message_in_the_sources_has_a_next_step() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut bare = Vec::new();
        let mut seen = 0;
        for krate in ["lb-cli", "lb-server", "lb-remote", "lb-common"] {
            let mut dirs = vec![root.join(krate).join("src")];
            while let Some(d) = dirs.pop() {
                for e in std::fs::read_dir(d).unwrap().flatten() {
                    let p = e.path();
                    let name = p.file_name().unwrap().to_string_lossy().to_string();
                    if p.is_dir() {
                        if name != "testing" {
                            dirs.push(p);
                        }
                        continue;
                    }
                    if !name.ends_with(".rs") || name.contains("test") || name == "advice.rs" {
                        continue;
                    }
                    let text = std::fs::read_to_string(&p).unwrap();
                    for (code, m) in messages(&text) {
                        // What git or the system says follows; the rules see it when it happens.
                        if ["git {}: {}", "reading {}: {e}"].contains(&m.as_str()) {
                            continue;
                        }
                        seen += 1;
                        let e = match code {
                            Some(c) => server(c, &m),
                            None => anyhow::anyhow!("{m}"),
                        };
                        let (text, step) = explain(&e);
                        if step.is_none() && !says_it(&text) && !expects(&text) {
                            bare.push(format!("{krate}/{name}: {m}"));
                        }
                    }
                }
            }
        }
        assert!(seen > 300, "found only {seen} messages");
        assert!(
            bare.is_empty(),
            "{} without a next step:\n{}",
            bare.len(),
            bare.join("\n")
        );
    }

    /// It names what would have been right, which is what to type instead.
    fn expects(m: &str) -> bool {
        [
            " must ",
            " needs ",
            "needs a",
            "missing ",
            "takes ",
            "give ",
            "not both",
            "larger than",
            "at most",
            "unknown state",
            "expected",
            "want ",
            "cancelled",
            "names worktree",
            "convert it first",
            "use all=true",
            "bring its",
            "name one: ",
            "(lb agent spawn",
            "(see `lb ",
            "choose another",
            "are for the native client",
            "lb plan status",
            "pass plan",
        ]
        .iter()
        .any(|w| m.contains(w))
    }

    /// The texts of `bail!`, `anyhow!` and `ApiErr::*` up to the tests at the end of a file.
    fn messages(src: &str) -> Vec<(Option<&'static str>, String)> {
        let src = src.split("#[cfg(test)]\nmod ").next().unwrap();
        let mut out = Vec::new();
        for (call, code) in [
            ("bail!(", None),
            ("anyhow!(", None),
            ("ApiErr::bad(", Some("bad_request")),
            ("ApiErr::not_found(", Some("not_found")),
            ("ApiErr::conflict(", Some("conflict")),
            ("ApiErr::internal(", Some("internal")),
        ] {
            for (i, _) in src.match_indices(call) {
                let rest = src[i + call.len()..].trim_start();
                let rest = rest.strip_prefix("format!(").unwrap_or(rest).trim_start();
                let Some(rest) = rest.strip_prefix('"') else {
                    continue;
                };
                let mut m = String::new();
                let mut it = rest.chars().peekable();
                while let Some(c) = it.next() {
                    match c {
                        '"' => break,
                        '\\' => match it.next() {
                            Some('\n') => {
                                while it.peek().is_some_and(|c| c.is_whitespace()) {
                                    it.next();
                                }
                            }
                            Some(c) => m.push(c),
                            None => break,
                        },
                        c => m.push(c),
                    }
                }
                // Only what another error says.
                if m.split(['{', '}'])
                    .step_by(2)
                    .any(|t| t.chars().any(char::is_alphabetic))
                {
                    out.push((code, m));
                }
            }
        }
        out
    }
}
