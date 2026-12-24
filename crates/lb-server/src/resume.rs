//! Which conversation an agent goes on with when its pane starts again (docs/sessions.md, "Agents
//! and their conversations").
//!
//! `claude --continue` and `codex resume --last` open the newest conversation of a folder. For two
//! panes of one agent in one folder that is the same one, and both would write into it. So these
//! commands are only for a pane that is alone in its folder. Any other goes on with the conversation
//! it is known to have had, else the agent shows its list, and where it has none a new one starts.
//!
//! What the programs call their options comes from their public documentation, read in December 2026:
//! <https://code.claude.com/docs/en/cli-reference.md>, <https://code.claude.com/docs/en/sessions.md>,
//! <https://learn.chatgpt.com/docs/developer-commands?surface=cli> and
//! <https://geminicli.com/docs/cli/session-management/>.

use crate::server::{Model, default_title, lb_shell_join};
use crate::term::{detect_agent, variable};
use lb_proto::model::{Agent, Pane};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// How a command line chooses the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    New,
    /// The newest one of the folder.
    Last,
    /// This one: an id, a name or a file, whatever the agent takes.
    This(String),
    /// The user chooses from the agent's list.
    Ask,
}

/// What follows an option.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    Nothing,
    One,
    /// A value, unless an option comes next.
    Maybe,
    /// Values up to the next option.
    Several,
}
use Takes::{Maybe, Nothing, One, Several};

/// What an option means for the next start.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Means {
    /// Say it again.
    Again,
    /// It was for one start only, or the conversation has it.
    Once,
    Last,
    This,
    Fork,
    /// The conversation goes on in another folder.
    Moved,
    /// The folder the agent works in.
    Folder,
    /// There is no conversation on the screen.
    NoTalk,
}
use Means::{Again, Folder, Fork, Last, Moved, NoTalk, Once, This};

type Opt = (&'static [&'static str], Takes, Means);

/// Claude Code. A conversation has its model and its permission mode, except the one that asks for
/// nothing: that has to be said again (`parse`).
const CLAUDE: &[Opt] = &[
    (&["--continue", "-c"], Nothing, Last),
    (&["--resume", "-r"], Maybe, This),
    (&["--fork-session"], Nothing, Fork),
    (&["--worktree", "-w"], Maybe, Moved),
    (&["--print", "-p"], Nothing, NoTalk),
    (&["--bg", "--background"], Nothing, NoTalk),
    (&["--cloud", "--remote"], Maybe, NoTalk),
    (&["--desktop", "--init-only"], Nothing, NoTalk),
    (&["--exec"], One, NoTalk),
    (&["--help", "-h", "--version", "-v"], Nothing, NoTalk),
    (&["--session-id", "--name", "-n"], One, Once),
    (&["--model", "--permission-mode"], One, Once),
    (&["--from-pr", "--teleport", "--debug"], Maybe, Once),
    (&["--tmux", "--init", "--maintenance"], Nothing, Once),
    (
        &[
            "--dangerously-skip-permissions",
            "--allow-dangerously-skip-permissions",
            "--enable-auto-mode",
            "--chrome",
            "--no-chrome",
            "--ide",
            "--verbose",
            "--safe-mode",
            "--bare",
            "--restricted",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--ax-screen-reader",
        ],
        Nothing,
        Again,
    ),
    (
        &[
            "--settings",
            "--setting-sources",
            "--plugin-dir",
            "--plugin-url",
            "--fallback-model",
            "--effort",
            "--agent",
            "--agents",
            "--advisor",
            "--autocompact",
            "--teammate-mode",
            "--system-prompt",
            "--system-prompt-file",
            "--system-prompt-snapshot",
            "--append-system-prompt",
            "--append-system-prompt-file",
            "--append-subagent-system-prompt",
            "--append-subagent-system-prompt-file",
        ],
        One,
        Again,
    ),
    (&["--remote-control", "--rc"], Maybe, Again),
    (
        &[
            "--add-dir",
            "--mcp-config",
            "--tools",
            "--allowedTools",
            "--allowed-tools",
            "--disallowedTools",
            "--disallowed-tools",
            "--betas",
            "--channels",
        ],
        Several,
        Again,
    ),
];

/// What `claude WORD` does that is no conversation in this pane.
const CLAUDE_COMMANDS: &[&str] = &[
    "agents",
    "attach",
    "auth",
    "auto-mode",
    "daemon",
    "doctor",
    "gateway",
    "import",
    "install",
    "logs",
    "mcp",
    "plugin",
    "plugins",
    "purge",
    "remote-control",
    "respawn",
    "rm",
    "self-hosted-agent-proxy",
    "self-hosted-runner",
    "setup-token",
    "stop",
    "ultrareview",
    "update",
    "upgrade",
];

/// Codex. `resume` and `fork` are commands, not options (`parse`).
const CODEX: &[Opt] = &[
    (&["--last"], Nothing, Last),
    (&["--all", "--include-non-interactive"], Nothing, Once),
    (&["--worktree"], Nothing, Moved),
    (&["--cd", "-C"], One, Folder),
    (&["--image", "-i"], Several, Once),
    (&["--help", "-h", "--version", "-V"], Nothing, NoTalk),
    (
        &[
            "--full-auto",
            "--approve-for-me",
            "--not-so-yolo",
            "--dangerously-bypass-approvals-and-sandbox",
            "--yolo",
            "--dangerously-bypass-hook-trust",
            "--no-alt-screen",
            "--no-daemon",
            "--oss",
            "--search",
            "--strict-config",
        ],
        Nothing,
        Again,
    ),
    (
        &[
            "--config",
            "-c",
            "--profile",
            "-p",
            "--model",
            "-m",
            "--ask-for-approval",
            "-a",
            "--sandbox",
            "-s",
            "--add-dir",
            "--enable",
            "--disable",
            "--local-provider",
            "--remote",
            "--remote-auth-token-env",
        ],
        One,
        Again,
    ),
];

const CODEX_COMMANDS: &[&str] = &[
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "mcp-server",
    "plugin",
    "app",
    "app-server",
    "cloud",
    "completion",
    "debug",
    "doctor",
    "execpolicy",
    "features",
    "sandbox",
    "apply",
    "a",
    "update",
];

/// Gemini CLI: `--resume` alone means the newest. Its list is inside the program (`/resume`).
const GEMINI: &[Opt] = &[
    (&["--resume", "-r"], Maybe, This),
    (&["--prompt", "-p"], One, NoTalk),
    (&["--list-sessions"], Nothing, NoTalk),
    (&["--delete-session"], One, NoTalk),
    (&["--help", "-h", "--version", "-v"], Nothing, NoTalk),
    (&["--prompt-interactive", "-i"], One, Once),
    (&["--yolo", "-y", "--sandbox", "-s"], Nothing, Again),
    (&["--model", "-m", "--approval-mode"], One, Again),
    (&["--include-directories"], One, Again),
];

const AIDER: &[Opt] = &[
    (
        &["--message", "--msg", "-m", "--message-file", "-f"],
        One,
        NoTalk,
    ),
    (&["--help", "-h", "--version"], Nothing, NoTalk),
];

/// Of the others only this much is known: several have it.
const OTHERS: &[Opt] = &[
    (&["--continue", "-c"], Nothing, Last),
    (&["--print", "-p", "--execute", "-x"], Nothing, NoTalk),
    (&["--help", "-h", "--version", "-v"], Nothing, NoTalk),
];

const OTHER_COMMANDS: &[&str] = &["run"];

/// The variable that says where an agent keeps its conversations. Who has two accounts sets it for one of them.
pub fn place_variable(agent: Agent) -> Option<&'static str> {
    match agent {
        Agent::Claude => Some("CLAUDE_CONFIG_DIR"),
        Agent::Codex => Some("CODEX_HOME"),
        Agent::Gemini | Agent::Aider | Agent::Other => None,
    }
}

/// What a word of a command line is there for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// An option, with its values, that holds for the next start too.
    Again,
    /// Any other option, known or not.
    Once,
    /// It chooses the conversation.
    Picks,
    /// What is said first.
    Said,
    /// A plain word behind an option that is not known here: its value, or what is said first.
    Follows,
}

/// A command line that starts an agent, taken apart.
#[derive(Clone, Debug)]
struct Line {
    agent: Agent,
    /// `claude`, whatever its path is.
    name: String,
    /// The program, behind its interpreter if it has one.
    program: Vec<String>,
    words: Vec<(String, Part)>,
    pick: Pick,
    fork: bool,
    moved: bool,
    folder: Option<String>,
    /// It is a conversation that somebody has in the pane.
    talk: bool,
}

fn base_name(word: &str) -> &str {
    let base = word.rsplit('/').next().unwrap_or(word);
    base.strip_suffix(".js")
        .or_else(|| base.strip_suffix(".mjs"))
        .unwrap_or(base)
}

/// The usual name of an agent, where the way it was started does not say it.
fn usual_name(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "claude",
        Agent::Codex => "codex",
        Agent::Gemini => "gemini",
        Agent::Aider => "aider",
        Agent::Other => "",
    }
}

impl Line {
    /// `agent`: what the pane runs, for a program whose name does not say it.
    fn parse(argv: &[String], agent: Option<Agent>) -> Option<Line> {
        if crate::pty::is_shell(argv) {
            return None;
        }
        // The program is the first word that names an agent: `node /usr/local/bin/codex`.
        let found = (1..=argv.len()).find_map(|n| Some((n, detect_agent(&argv[..n])?)));
        let (n, agent) = found.or(argv.first().and(agent).map(|a| (1, a)))?;
        let base = base_name(&argv[n - 1]);
        let name = match agent {
            Agent::Gemini
                if matches!(base, "agy" | "antigravity")
                    || argv[n..].iter().any(|w| w == "--continue") =>
            {
                "agy"
            }
            Agent::Other => base,
            a => usual_name(a),
        };
        let table = match name {
            "claude" => CLAUDE,
            "codex" => CODEX,
            "gemini" => GEMINI,
            "aider" => AIDER,
            _ => OTHERS,
        };
        let mut line = Line {
            agent,
            name: name.to_string(),
            program: argv[..n].to_vec(),
            words: Vec::new(),
            pick: Pick::New,
            fork: false,
            moved: false,
            folder: None,
            talk: true,
        };
        line.read(&argv[n..], table);
        Some(line)
    }

    fn read(&mut self, args: &[String], table: &[Opt]) {
        let known = |key: &str| table.iter().find(|(names, ..)| names.contains(&key));
        let mut at = 0;
        let mut said = 0;
        let mut unknown = false;
        // codex: after `resume` or `fork` the first plain word is a conversation.
        let mut chooses = false;
        while let Some(word) = args.get(at) {
            at += 1;
            if word == "--" {
                self.words
                    .extend(args[at - 1..].iter().map(|w| (w.clone(), Part::Said)));
                return;
            }
            if !word.starts_with('-') || word.len() == 1 {
                let part = match std::mem::take(&mut unknown) {
                    true => Part::Follows,
                    false => self.plain(word, said, &mut chooses),
                };
                said += usize::from(part == Part::Said);
                self.words.push((word.clone(), part));
                continue;
            }
            let (key, joined) = match word.split_once('=') {
                Some((k, v)) if word.starts_with("--") => (k, Some(v)),
                _ => (word.as_str(), None),
            };
            unknown = false;
            let Some(&(_, takes, means)) = known(key) else {
                // `-cp` is `-c -p`.
                let short: Option<Vec<Means>> = word[1..]
                    .chars()
                    .map(|c| match known(&format!("-{c}")) {
                        Some(&(_, Nothing, means)) => Some(means),
                        _ => None,
                    })
                    .collect();
                let parts = short.unwrap_or_default();
                unknown = parts.is_empty() && joined.is_none();
                let mut part = Part::Once;
                for means in parts {
                    part = self.option("", None, means);
                }
                self.words.push((word.clone(), part));
                continue;
            };
            let from = at;
            let more = |at: usize| args.get(at).is_some_and(|w| !w.starts_with('-'));
            if joined.is_none() {
                match takes {
                    Nothing => {}
                    One => at += usize::from(at < args.len()),
                    Maybe => at += usize::from(more(at)),
                    Several => {
                        while more(at) {
                            at += 1;
                        }
                    }
                }
            }
            let value = joined.or(args[from..at].first().map(String::as_str));
            let part = self.option(key, value, means);
            self.words
                .extend(args[from - 1..at].iter().map(|w| (w.clone(), part)));
        }
    }

    /// A word that is no option: a command of the program, a conversation, or the first message.
    fn plain(&mut self, word: &str, said: usize, chooses: &mut bool) -> Part {
        let first = said == 0 && !*chooses;
        match self.name.as_str() {
            "codex" if first && matches!(word, "resume" | "fork") => {
                *chooses = true;
                self.fork = word == "fork";
                if self.pick == Pick::New {
                    self.pick = Pick::Ask;
                }
                Part::Picks
            }
            "codex" if *chooses && said == 0 && self.pick == Pick::Ask => {
                self.pick = Pick::This(word.to_string());
                Part::Picks
            }
            "codex" if first && CODEX_COMMANDS.contains(&word) => {
                self.talk = false;
                Part::Said
            }
            "claude" if first && CLAUDE_COMMANDS.contains(&word) => {
                self.talk = false;
                Part::Said
            }
            _ if first && self.agent == Agent::Other && OTHER_COMMANDS.contains(&word) => {
                self.talk = false;
                Part::Said
            }
            _ => Part::Said,
        }
    }

    fn option(&mut self, key: &str, value: Option<&str>, means: Means) -> Part {
        match means {
            Again => Part::Again,
            // The one permission mode a conversation does not bring back by itself.
            Once if key == "--permission-mode" && value == Some("bypassPermissions") => Part::Again,
            Once => Part::Once,
            Last => {
                self.pick = Pick::Last;
                Part::Picks
            }
            This => {
                self.pick = match value {
                    Some("latest") | None if self.name == "gemini" => Pick::Last,
                    Some(v) => Pick::This(v.to_string()),
                    None => Pick::Ask,
                };
                Part::Picks
            }
            Fork => {
                self.fork = true;
                Part::Picks
            }
            Moved => {
                self.moved = true;
                Part::Once
            }
            Folder => {
                self.folder = value.map(String::from);
                Part::Again
            }
            NoTalk => {
                self.talk = false;
                Part::Once
            }
        }
    }

    /// The conversation it opens, if it names one.
    fn this(&self) -> Option<String> {
        match &self.pick {
            Pick::This(x) if !self.fork => Some(x.clone()),
            _ => None,
        }
    }

    /// Without what is not known: all options, if only the shell knew the value of one.
    fn certain(mut self) -> Line {
        if matches!(&self.pick, Pick::This(x) if x == UNKNOWN) {
            self.pick = Pick::Ask;
        }
        let not = |(w, p): &(String, Part)| *p == Part::Again && w.contains(UNKNOWN);
        if self.words.iter().any(not) {
            self.words.retain(|(_, p)| *p != Part::Again);
        }
        self
    }

    /// The command without what was said first, and without an option that may have its value there.
    fn kept(&self) -> Option<Vec<String>> {
        let mut own = self.clone();
        let next = self.words.iter().skip(1).map(|(_, p)| *p == Part::Follows);
        let words = own.words.drain(..).zip(next.chain([false]));
        let words: Vec<_> = words.filter(|(_, open)| !open).map(|(w, _)| w).collect();
        own.words = words;
        let said = |p| matches!(p, Part::Said | Part::Follows | Part::Picks);
        own.with(self.choice(&self.pick)?, |p| !said(p))
    }

    /// The same, going on with the newest conversation. (A copy is made once, then it is the
    /// pane's own.)
    fn newest(mut self) -> Line {
        self.pick = Pick::Last;
        self.fork = false;
        self
    }

    /// The words that choose `pick`. `None`: this agent cannot be told so.
    fn choice(&self, pick: &Pick) -> Option<Vec<String>> {
        let v = |a: &[&str]| Some(a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let mut words = match (self.name.as_str(), pick) {
            (_, Pick::New) => v(&[]),
            ("claude", Pick::Last) => v(&["--continue"]),
            ("claude", Pick::This(x)) => v(&["--resume", x]),
            ("claude", Pick::Ask) => v(&["--resume"]),
            ("codex", _) => {
                let how = if self.fork { "fork" } else { "resume" };
                return match pick {
                    Pick::Last => v(&[how, "--last"]),
                    Pick::This(x) => v(&[how, x]),
                    _ if self.moved => v(&[how, "--all"]),
                    _ => v(&[how]),
                };
            }
            ("gemini", Pick::Last) => v(&["--resume", "latest"]),
            ("gemini", Pick::This(x)) => v(&["--resume", x]),
            (_, Pick::Last) => v(&["--continue"]),
            _ => None,
        }?;
        if self.fork && self.name == "claude" && *pick != Pick::New {
            words.push("--fork-session".into());
        }
        Some(words)
    }

    /// The program with the options that hold for the next start, choosing `pick`.
    fn again(&self, pick: &Pick) -> Option<Vec<String>> {
        self.with(self.choice(pick)?, |p| p == Part::Again)
    }

    /// The same command, only with another choice. A first message stays for the conversation it was
    /// meant for.
    fn instead(&self, pick: &Pick) -> Option<Vec<String>> {
        let said = matches!(pick, Pick::This(_));
        self.with(self.choice(pick)?, |p| {
            p != Part::Picks && (said || p != Part::Said)
        })
    }

    /// The choice stands where there was one, else at the end.
    fn with(&self, choice: Vec<String>, keep: impl Fn(Part) -> bool) -> Option<Vec<String>> {
        let mut choice = Some(choice);
        let mut out = self.program.clone();
        // Behind the choice of the list a plain word would be taken for a conversation.
        let in_place = self.words.iter().any(|(_, p)| *p == Part::Said && keep(*p));
        for (w, part) in &self.words {
            if *part == Part::Picks && in_place {
                out.extend(choice.take().into_iter().flatten());
            }
            if keep(*part) {
                out.push(w.clone());
            }
        }
        out.extend(choice.into_iter().flatten());
        Some(out)
    }
}

/// A word of a line that was typed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Word {
    text: String,
    /// `false`: only the shell knew what it stands for (`$KEY`, `*.md`).
    known: bool,
}

/// It stands for a word that is not known. No program can have been given it.
const UNKNOWN: &str = "\0";

/// The commands of a line that was typed, with their words. No shell is asked: quotes and `~` are understood,
/// and a word in whose place the shell would put something else is not known.
fn commands(line: &str, home: &str) -> Vec<Vec<Word>> {
    let mut all: Vec<Vec<Word>> = Vec::new();
    let mut now: Vec<Word> = Vec::new();
    let mut word: Option<Word> = None;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && quote != Some('\'') && chars.next_if_eq(&'\n').is_some() {
            // The line goes on in the next one.
            continue;
        }
        if quote.is_none() && (c.is_whitespace() || ";&|()".contains(c)) {
            now.extend(word.take());
            if c == '\n' || !c.is_whitespace() {
                all.push(std::mem::take(&mut now));
            }
            continue;
        }
        let w = word.get_or_insert(Word {
            text: String::new(),
            known: true,
        });
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('\''), _) => w.text.push(c),
            (None, '\'' | '"') => quote = Some(c),
            (_, '\\') => match chars.next() {
                Some(n) => {
                    if quote.is_some() && !"\"\\$`".contains(n) {
                        w.text.push('\\');
                    }
                    w.text.push(n);
                }
                None => w.known = false,
            },
            (None, '~') if w.text.is_empty() || w.text.ends_with('=') => {
                let own = chars.peek().is_none_or(|n| *n == '/' || n.is_whitespace());
                w.known &= own && !home.is_empty();
                w.text.push_str(if own { home } else { "~" });
            }
            _ => {
                let magic = if quote.is_some() {
                    "$`"
                } else {
                    "$`*?[]{}<>!#"
                };
                w.known &= !magic.contains(c);
                w.text.push(c);
            }
        }
    }
    if quote.is_some() {
        // Only a part of it is there.
        return Vec::new();
    }
    now.extend(word);
    all.push(now);
    all
}

/// What a command line says about the agent that it starts.
#[derive(Clone, Debug)]
pub struct Seen {
    pub agent: Agent,
    /// Nobody talks to it: it gives one answer and ends (`claude -p`, `codex exec`), or does something else that is
    /// no conversation (`claude mcp list`).
    pub once: bool,
    /// It has something to do from the start (`claude "Fix the tests"`). Also true when that cannot be told from
    /// the value of an option that is not known here.
    pub task: bool,
    /// How it is typed again, without what was said first.
    line: Line,
    /// `NAME=value` in front of it, and the names of those whose value is not known.
    vars: Vec<String>,
    lacks: Vec<String>,
}

impl Seen {
    /// `text`: the line that was typed, for an agent in a shell. It says how the user starts it: the process is
    /// `node /opt/homebrew/bin/codex` by now, or has the words of an alias that the shell will add again. And
    /// programs in Node that set their title have written it over their own words.
    pub fn of(argv: &[String], text: Option<&str>) -> Option<Seen> {
        let mut real = Line::parse(argv, None)?;
        let said = text.and_then(|t| TypedLine::of(t, real.agent));
        let sure = |s: &TypedLine| !s.line.words.iter().any(|(w, _)| w.contains(UNKNOWN));
        let line = match &said {
            Some(s) if real.words.is_empty() => {
                real = s.line.clone().certain();
                real.clone()
            }
            Some(s) if sure(s) => Line {
                pick: real.pick.clone(),
                fork: real.fork,
                moved: real.moved,
                folder: real.folder.clone(),
                ..s.line.clone()
            },
            // The shell has put something else in place of some words.
            Some(s) => Line {
                program: s.line.program.clone(),
                ..real.clone()
            },
            None => real.clone(),
        };
        let task = |p: &(String, Part)| matches!(p.1, Part::Said | Part::Follows);
        Some(Seen {
            agent: real.agent,
            once: !real.talk,
            task: real.words.iter().any(task),
            line,
            vars: said.as_ref().map(|s| s.vars.clone()).unwrap_or_default(),
            lacks: said.map(|s| s.lacks).unwrap_or_default(),
        })
    }

    /// How the agent in a shell is started again. `place`: the value of its [`place_variable`], if it has one.
    /// `secret`: what is better not kept. `None`: nobody talks to it.
    pub fn typed(
        &self,
        place: Option<String>,
        cwd: Option<String>,
        secret: impl Fn(&str) -> bool,
    ) -> Option<Typed> {
        let mut command = self.line.kept().filter(|_| !self.once)?;
        let mut lacks = Vec::new();
        let long = |words: &[String]| {
            words.len() >= MOST_WORDS || words.iter().map(String::len).sum::<usize>() > LONGEST
        };
        if long(&command) || command.len() > 1 && secret(&lb_shell_join(&command)) {
            command = Line {
                words: Vec::new(),
                ..self.line.clone()
            }
            .kept()?;
            lacks.push("a part of its command line".to_string());
        }
        let own = place_variable(self.agent).filter(|_| place.is_some());
        let place = own.zip(place).map(|(name, dir)| format!("{name}={dir}"));
        let mut vars: Vec<String> = place.into_iter().collect();
        let mut lacking = self.lacks.clone();
        for v in &self.vars {
            let name = variable(v).unwrap_or_default();
            if secret(v) || long(std::slice::from_ref(v)) {
                lacking.push(name.to_string());
            } else if Some(name) != own {
                vars.push(v.clone());
            }
        }
        lacks.extend(lacking.into_iter().filter(|n| Some(n.as_str()) != own));
        Some(Typed {
            command,
            vars,
            lacks,
            cwd: cwd.unwrap_or_default(),
        })
    }
}

/// A command that starts an agent by its own name, as it was typed.
struct TypedLine {
    line: Line,
    /// `NAME=value` in front of it, and the names of those whose value is not known.
    vars: Vec<String>,
    lacks: Vec<String>,
}

impl TypedLine {
    /// The command in `text` that starts `agent`.
    fn of(text: &str, agent: Agent) -> Option<TypedLine> {
        let home = std::env::var("HOME").unwrap_or_default();
        commands(text, &home).iter().find_map(|words| {
            let mut words = words.as_slice();
            if let [env, first, ..] = words
                && env.text == "env"
                && variable(&first.text).is_some()
            {
                words = &words[1..];
            }
            let is_var = |w: &&Word| variable(&w.text).is_some();
            let (vars, command) = words.split_at(words.iter().take_while(is_var).count());
            let argv: Vec<String> = command
                .iter()
                .map(|w| if w.known { w.text.as_str() } else { UNKNOWN }.to_string())
                .collect();
            let line = Line::parse(&argv, None).filter(|l| l.agent == agent)?;
            let (known, not): (Vec<&Word>, Vec<&Word>) = vars.iter().partition(|w| w.known);
            let names = not.into_iter().filter_map(|w| variable(&w.text));
            Some(TypedLine {
                line,
                vars: known.into_iter().map(|w| w.text.clone()).collect(),
                lacks: names.map(String::from).collect(),
            })
        })
    }
}

/// A command line with so many words, or more bytes, is not typed again as a whole. Of such a one only the
/// beginning is known (`procinfo::cmdline_of`).
const MOST_WORDS: usize = 64;
const LONGEST: usize = 8 << 10;

/// An agent that somebody started by typing it into a shell, for as long as it runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Typed {
    /// The program with its words, without what was said first.
    pub command: Vec<String>,
    /// `NAME=value` in front of it, and where it keeps its conversations if that is another place than usual.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<String>,
    /// What is not kept: variables whose value is a secret or only the shell knew, and options with a secret or
    /// without an end. Without them it would be another agent, so it is not started again by itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lacks: Vec<String>,
    /// Where it runs, which need not be where the shell is: `(cd api && claude)`. Empty: not known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
}

impl Typed {
    /// What is typed to run `command` where it ran. `cwd`: where the shell is; `pasted`: the shell takes a paste for
    /// text. `None`: its folder is gone, or some character would be a key.
    pub fn line(&self, command: &[String], shell: &str, cwd: &str, pasted: bool) -> Option<String> {
        let quoted = |word: &str| {
            // fish takes a backslash between quotes for the beginning of something.
            let word = match shell == "fish" {
                true => word.replace('\\', "\\\\"),
                false => word.to_string(),
            };
            lb_shell_join(&[word])
        };
        let mut words = Vec::new();
        if !self.cwd.is_empty() {
            let dir = std::fs::canonicalize(&self.cwd)
                .ok()
                .filter(|d| d.is_dir())?;
            if std::fs::canonicalize(cwd).ok() != Some(dir) {
                words.extend(["cd".into(), quoted(&self.cwd), "&&".into()]);
            }
        }
        for v in &self.vars {
            let (name, value) = v.split_once('=')?;
            words.push(format!("{name}={}", quoted(value)));
        }
        words.extend(command.iter().map(|w| quoted(w)));
        let line = words.join(" ");
        let fits = |c: char| !c.is_control() || pasted && matches!(c, '\n' | '\t');
        line.chars().all(fits).then_some(line)
    }
}

/// Where an agent with these words in front of it keeps its conversations, if that is another place than usual.
fn place(agent: Agent, words: &[String]) -> Option<&str> {
    let name = place_variable(agent)?;
    let own = words.iter().find(|w| variable(w) == Some(name))?;
    Some(&own[name.len() + 1..])
}

/// How an agent is called in a sentence.
fn spoken(agent: Agent, name: &str) -> String {
    match agent {
        Agent::Claude => "Claude".into(),
        Agent::Codex => "Codex".into(),
        Agent::Gemini if name != "agy" => "Gemini".into(),
        Agent::Aider => "Aider".into(),
        _ if name.is_empty() => "This agent".into(),
        _ => name.to_string(),
    }
}

/// The title of the conversation, which Claude Code shows as the terminal's title behind a sign of
/// its own (`✳ Fix the login bug`), and which `claude --resume` takes. `None` before it has one.
/// Without the sign it may be the title that a `shell` has set before.
fn conversation_title(p: &Pane, shell: bool) -> Option<String> {
    let title = p.title.trim();
    let mut chars = title.chars();
    let sign = chars
        .next()
        .is_some_and(|c| !c.is_ascii() && !c.is_alphanumeric());
    let title = match chars.next() {
        Some(' ') if sign => chars.as_str().trim(),
        _ if shell => return None,
        _ => title,
    };
    let none = title.is_empty()
        || title == default_title(&p.command)
        || ["claude code", "claude"].contains(&title.to_lowercase().as_str())
        // It would be taken for an option, or it is cut off.
        || title.starts_with('-')
        || title.ends_with('…');
    (!none).then(|| title.to_string())
}

/// A pane with an agent, as far as its conversation is concerned.
struct Had<'a> {
    num: u32,
    pane: &'a Pane,
    agent: Agent,
    /// Empty when the pane does not say which program it is.
    name: String,
    /// Where its conversations are: the folder they belong to, and where the agent keeps them if that is another
    /// place than usual. `None`: elsewhere.
    folder: Option<Place>,
    title: Option<String>,
    /// The conversation it was told to open: by its resume command, or when it was started.
    named: Option<String>,
    started: Option<String>,
}

type Place = (PathBuf, Option<String>);

/// The command of the agent in pane `num`: what was typed into its shell, else the pane's own.
fn own<'a>(m: &'a Model, num: u32, p: &'a Pane) -> &'a [String] {
    m.typed.get(&num).map_or(&p.command, |t| &t.command)
}

/// The command of pane `num`, if it is the agent itself. A program that only leads to one may mean anything
/// by its options, unless the pane has a command to go on with that says how it takes them.
fn started(m: &Model, num: u32, p: &Pane) -> Option<Line> {
    if let Some(t) = m.typed.get(&num) {
        return Line::parse(&t.command, None);
    }
    let agent = p.agent.filter(|_| p.resume.is_some());
    Line::parse(&p.command, agent).filter(|l| p.agent.is_none_or(|a| a == l.agent))
}

/// Whose conversations the program in pane `num` goes through.
fn folder(m: &Model, num: u32, p: &Pane, line: Option<&Line>) -> Option<Place> {
    if line.is_some_and(|l| l.moved) {
        return None;
    }
    let typed = m.typed.get(&num);
    let cwd = typed.map(|t| &t.cwd).filter(|c| !c.is_empty());
    let dir = PathBuf::from(cwd.unwrap_or(&p.cwd));
    let dir = match line.and_then(|l| l.folder.as_deref()) {
        Some(f) => dir.join(f),
        None => dir,
    };
    let agent = line.map(|l| l.agent).or(p.agent);
    // `env NAME=value claude`, if it was not typed.
    let words = typed.map(|t| &t.vars).or(line.map(|l| &l.program));
    let place = words.zip(agent).and_then(|(w, a)| place(a, w));
    Some((
        std::fs::canonicalize(&dir).unwrap_or(dir),
        place.map(String::from),
    ))
}

impl<'a> Had<'a> {
    /// `None`: no agent, or none that somebody talks to (`claude -p`).
    fn of(m: &Model, num: u32, p: &'a Pane) -> Option<Had<'a>> {
        if m.is_shell(num) && !m.typed.contains_key(&num) {
            return None;
        }
        let resume = p.resume.as_ref().and_then(|r| Line::parse(r, p.agent));
        let line = started(m, num, p);
        let typed = line.as_ref().filter(|_| m.typed.contains_key(&num));
        let agent = typed.map(|l| l.agent).or(p.agent);
        let agent = agent.or(resume.as_ref().map(|l| l.agent))?;
        if line.as_ref().is_some_and(|l| !l.talk) {
            return None;
        }
        let pinned = m.restore.get(&num).is_some_and(|r| r.title.is_some());
        let title = (agent == Agent::Claude && !pinned)
            .then(|| conversation_title(p, line.is_none() || m.is_shell(num)))
            .flatten();
        let name = line.as_ref().or(resume.as_ref()).map(|l| l.name.clone());
        Some(Had {
            num,
            pane: p,
            agent,
            name: name.unwrap_or_default(),
            folder: folder(m, num, p, line.as_ref()),
            title,
            named: resume.and_then(|l| l.this()),
            started: line.and_then(|l| l.this()),
        })
    }

    fn is(&self, line: &Line) -> bool {
        self.agent == line.agent && (self.name.is_empty() || self.name == line.name)
    }

    /// Whether `x` is a conversation it goes on with, as far as anybody knows. What it was started
    /// with is old news once it shows a title.
    fn has(&self, x: &str) -> bool {
        let started = self.started.as_ref().filter(|_| self.title.is_none());
        [self.title.as_ref(), self.named.as_ref(), started]
            .into_iter()
            .flatten()
            .any(|have| have == x)
    }

    /// How the user knows the pane.
    fn called(&self) -> String {
        lb_term::clean_text(self.pane.label.as_deref().unwrap_or(&self.pane.id))
    }
}

/// `p2`, `p2 and api`, `p2, api and 3 more`.
fn list(panes: &[&Had]) -> String {
    let names: Vec<String> = panes.iter().map(|h| h.called()).collect();
    match names.as_slice() {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// What a pane runs next. Serde: for the server that goes on with the pane (`handover`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Go {
    pub command: Vec<String>,
    /// For the user, before the program starts. Empty: nothing to say.
    pub note: String,
    /// The agent shows its list, and the user has to choose.
    pub asks: bool,
    /// The same with a new conversation, for when there is none to go on with.
    pub fresh: Option<Vec<String>>,
}

impl Go {
    pub fn on(command: Vec<String>) -> Go {
        Go {
            command,
            note: String::new(),
            asks: false,
            fresh: None,
        }
    }
}

/// Which panes are started.
#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    /// All that there are, after a restart of the server.
    All,
    /// One again, or a copy of it. The others are running. `untouched`: nobody typed since it was
    /// started, so it is still in the conversation it was started with.
    Again { untouched: bool },
    /// New ones beside those that are running.
    New,
}

/// The user's own rule for how `agent`, started with `command`, goes on.
fn rule(
    rules: &[(String, Vec<String>)],
    command: &[String],
    agent: Option<Agent>,
) -> Option<Vec<String>> {
    let base = command.first().map(|c| c.rsplit('/').next().unwrap_or(c));
    let agent = agent.map(usual_name).filter(|n| !n.is_empty());
    rules
        .iter()
        .find(|(k, _)| Some(k.as_str()) == base || Some(k.as_str()) == agent)
        .map(|(_, v)| v.clone())
}

/// A command that goes on with a conversation, before anybody looked at the other panes.
struct Wish {
    line: Line,
    /// Somebody named it: only its choice may be changed. Else it is made from the pane's own
    /// command, of which some options hold for one start only.
    named: Option<Vec<String>>,
}

impl Wish {
    fn to(&self, pick: &Pick) -> Option<Vec<String>> {
        let line = &self.line;
        // Word for word where it chooses so already.
        let same = |argv: &&Vec<String>| {
            Line::parse(argv, Some(line.agent))
                .is_some_and(|l| l.pick == *pick && l.fork == line.fork)
        };
        match &self.named {
            Some(argv) => Some(argv)
                .filter(same)
                .cloned()
                .or_else(|| line.instead(pick)),
            None => line.again(pick),
        }
    }
}

enum Goes {
    /// By a command that chooses no conversation, or none that is understood here.
    So(Vec<String>),
    With(Wish),
}

/// How pane `num` goes on: by the command it named (OSC 7711, `run {resume}`, a rule of the user), else with
/// the newest conversation of its agent.
fn goes(m: &Model, num: u32, p: &Pane, rules: &[(String, Vec<String>)]) -> Option<Goes> {
    let line = started(m, num, p);
    let typed = line.as_ref().filter(|_| m.typed.contains_key(&num));
    let agent = typed.map(|l| l.agent).or(p.agent);
    let named = p.resume.clone();
    if let Some(argv) = named.or_else(|| rule(rules, own(m, num, p), agent)) {
        let says = Line::parse(&argv, agent).filter(|l| l.talk && l.pick != Pick::New);
        return Some(match (says, typed) {
            // Its options are those that were typed. The program only knows its conversation.
            (Some(says), Some(own))
                if p.resume.is_some() && (own.agent, &own.name) == (says.agent, &says.name) =>
            {
                Goes::With(Wish {
                    line: Line {
                        pick: says.pick,
                        fork: says.fork,
                        ..own.clone()
                    },
                    named: None,
                })
            }
            (Some(line), _) => Goes::With(Wish {
                line,
                named: Some(argv),
            }),
            (None, _) => Goes::So(argv),
        });
    }
    let agent = agent?;
    let line = match line {
        Some(l) if !l.talk => return None,
        Some(l) => l,
        // `zsh -c "claude ..."`, or a program of the user that starts it.
        None => Line::parse(&[usual_name(agent).to_string()], Some(agent))?,
    };
    if !matches!(line.name.as_str(), "claude" | "codex") {
        return None;
    }
    Some(Goes::With(Wish {
        line: line.newest(),
        named: None,
    }))
}

/// What pane `num` runs so that no other pane has the same conversation.
fn choose(m: &Model, num: u32, p: &Pane, wish: &Wish, all: &[Had], when: When) -> Go {
    let line = &wish.line;
    let fresh = wish.to(&Pick::New);
    let go = |pick: &Pick, note: String| {
        let command = wish.to(pick)?;
        Some(Go {
            fresh: fresh.clone().filter(|f| *f != command && !line.fork),
            asks: *pick == Pick::Ask,
            command,
            note,
        })
    };
    let ask = |why: String| {
        let which = match line.fork {
            true => "Choose the one to copy from the list.",
            false => "Choose it from the list.",
        };
        let new = match line.name.as_str() {
            "gemini" => "So a new one starts; /resume shows the others.",
            _ => "So a new one starts.",
        };
        go(&Pick::Ask, format!("{why} {which}"))
            .or_else(|| go(&Pick::New, format!("{why} {new}")))
            .unwrap_or_else(|| Go::on(own(m, num, p).to_vec()))
    };
    let take = |pick: &Pick, note: String| {
        go(pick, note).unwrap_or_else(|| Go::on(own(m, num, p).to_vec()))
    };
    let others: Vec<&Had> = all.iter().filter(|o| o.num != num && o.is(line)).collect();
    let pick = match &line.pick {
        Pick::This(x) if !line.fork => {
            // The first of two that start gets it. Beside one that runs it is open already.
            let first = |o: &&&Had| matches!(when, When::Again { .. }) || o.num < num;
            return match others.iter().filter(first).find(|o| o.has(x)) {
                Some(o) => ask(format!(
                    "{} goes on with the conversation this pane had.",
                    o.called()
                )),
                None => take(&line.pick, String::new()),
            };
        }
        Pick::Last => &Pick::Last,
        other => return take(other, String::new()),
    };
    let here = folder(m, num, p, Some(line));
    let near: Vec<&Had> = others
        .iter()
        .copied()
        .filter(|o| here.is_some() && o.folder == here)
        .collect();
    let me = Had::of(m, num, p).filter(|_| when != When::New);
    let title = me.as_ref().and_then(|h| h.title.clone());
    let started = me.as_ref().and_then(|h| h.started.clone());
    let free = |x: &String| !others.iter().any(|o| o.has(x));
    if near.is_empty() && here.is_some() {
        // Where nothing was said in the conversation it was started with, the newest is another.
        let its = match (started, title) {
            (Some(x), _) if when == When::Again { untouched: true } => Some(x),
            (Some(_), t) => t,
            _ => None,
        };
        let its = its.filter(free).map(Pick::This);
        return take(its.as_ref().unwrap_or(pick), String::new());
    }
    let who = spoken(line.agent, &line.name);
    let is = if when == When::All { "was" } else { "is" };
    let too = match near.is_empty() {
        true => None,
        false => Some(format!(
            "{who} {is} open in this folder in {} too",
            list(&near)
        )),
    };
    // By its title, if that is the title of no other. Or by what it was started with, which it may
    // have left since: then another pane may have it, and only a title would show that.
    let known = match (&title, started) {
        (_, Some(x)) if when == When::Again { untouched: true } => Some(x),
        (Some(t), _) => Some(t.clone()),
        (None, Some(x)) if near.iter().all(|o| o.title.is_none()) => Some(x),
        _ => None,
    };
    if let Some(x) = known.filter(free) {
        let note = match (&too, line.fork) {
            (None, _) => String::new(),
            (Some(too), true) => format!("{too}. This is a copy of \"{x}\"."),
            (Some(too), false) => format!("{too}. This pane goes on with \"{x}\"."),
        };
        return take(&Pick::This(x), note);
    }
    let whose = match line.fork {
        true => format!(
            "which conversation {} has",
            p.label.as_ref().unwrap_or(&p.id)
        ),
        false => "which conversation was this pane's".to_string(),
    };
    let mut why = match too {
        Some(too) => format!("{too}, and {whose} is not known."),
        None => {
            let mut c = whose.chars();
            let first = c.next().map(|c| c.to_ascii_uppercase());
            format!("{}{} is not known.", first.unwrap_or_default(), c.as_str())
        }
    };
    if let Some(t) = title {
        why.push_str(&format!(" Its title was \"{t}\"."));
    }
    ask(why)
}

fn agents(m: &Model) -> Vec<Had<'_>> {
    m.panes
        .iter()
        .filter_map(|(&n, p)| Had::of(m, n, p))
        .collect()
}

/// After a restart of the server: what every pane goes on with, a shell with the agent that was typed into
/// it. Those that are not in it have nothing to go on with.
pub fn all_again(m: &Model, rules: &[(String, Vec<String>)]) -> BTreeMap<u32, Go> {
    let all = agents(m);
    m.panes
        .iter()
        .filter(|(n, _)| !m.is_shell(**n) || m.typed.contains_key(n))
        .filter_map(|(&n, p)| {
            Some((
                n,
                match goes(m, n, p, rules)? {
                    Goes::So(argv) => Go::on(argv),
                    Goes::With(wish) => choose(m, n, p, &wish, &all, When::All),
                },
            ))
        })
        .collect()
}

/// `pane.restart` of an agent that went on with a conversation when it was started: it keeps the one
/// it has now. `None`: the command of the pane again, as it is. `untouched`: nobody typed into the
/// pane since it was started.
pub fn once_again(
    m: &Model,
    num: u32,
    rules: &[(String, Vec<String>)],
    untouched: bool,
) -> Option<Go> {
    // Of a shell it is the shell that starts again, not the agent in it.
    let p = m.panes.get(&num).filter(|_| !m.is_shell(num))?;
    let line = started(m, num, p).filter(|l| l.talk && l.pick != Pick::New)?;
    let wish = match goes(m, num, p, rules)? {
        // A copy was made then, and is not made again.
        Goes::With(w) if w.named.is_some() || line.fork => w,
        Goes::With(_) => Wish {
            named: Some(p.command.clone()),
            line: line.newest(),
        },
        Goes::So(_) => return None,
    };
    let when = When::Again { untouched };
    Some(choose(m, num, p, &wish, &agents(m), when))
}

/// New panes whose commands go on with an old conversation (`layout.load`, `session.import`). The
/// commands are changed where it is open in another pane already, and where several want the newest.
pub fn start(m: &mut Model, nums: &[u32]) -> BTreeMap<u32, Go> {
    let begins = |m: &Model, o: &Had| {
        let line = started(m, o.num, o.pane).filter(|_| nums.contains(&o.num));
        line.is_some_and(|l| l.pick == Pick::New || l.fork)
    };
    let mut out = BTreeMap::new();
    for &num in nums {
        let Some(p) = m.panes.get(&num) else { continue };
        let Some(line) = started(m, num, p) else {
            continue;
        };
        if !line.talk || line.fork || line.pick == Pick::New {
            continue;
        }
        // What has ended does not write any more, and what begins has a conversation of its own.
        let mut all = agents(m);
        all.retain(|o| o.pane.exit_code.is_none() && !begins(m, o));
        let wish = Wish {
            line,
            named: Some(p.command.clone()),
        };
        out.insert(num, choose(m, num, p, &wish, &all, When::New));
    }
    for (num, go) in &out {
        if let Some(p) = m.panes.get_mut(num) {
            p.command = go.command.clone();
        }
    }
    out
}

/// A copy of the conversation in pane `num`, for a new pane beside it. `None`: it has none, its
/// command is run again. `untouched` as in [`once_again`].
pub fn fork(m: &Model, num: u32, rules: &[(String, Vec<String>)], untouched: bool) -> Option<Go> {
    let p = m.panes.get(&num)?;
    if started(m, num, p).is_some_and(|l| !l.talk) {
        return None;
    }
    let mut wish = match goes(m, num, p, rules)? {
        Goes::With(w) => w,
        Goes::So(_) => return None,
    };
    if !matches!(wish.line.name.as_str(), "claude" | "codex") {
        // It cannot copy one, and two panes must not share it.
        return wish.to(&Pick::New).map(Go::on);
    }
    wish.line.fork = true;
    let when = When::Again { untouched };
    Some(choose(m, num, p, &wish, &agents(m), when))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_proto::model::{Status, StatusSource, StatusState};

    /// `_` stands for a space inside a word.
    fn v(line: &str) -> Vec<String> {
        line.split(' ').map(|w| w.replace('_', " ")).collect()
    }

    fn parse(line: &str) -> Line {
        Line::parse(&v(line), None).unwrap_or_else(|| panic!("{line}"))
    }

    fn this(x: &str) -> Pick {
        Pick::This(x.into())
    }

    #[test]
    fn what_a_command_line_chooses() {
        for (line, pick) in [
            ("claude", Pick::New),
            ("claude fix_the_login", Pick::New),
            ("claude -c", Pick::Last),
            ("claude --continue go_on", Pick::Last),
            ("claude --model opus -c", Pick::Last),
            ("claude -r", Pick::Ask),
            ("claude --resume --verbose", Pick::Ask),
            ("claude --resume auth", this("auth")),
            ("claude --resume=auth", this("auth")),
            ("claude -r fix_the_login go_on", this("fix the login")),
            ("claude -- --continue", Pick::New),
            ("node /usr/local/bin/claude --continue", Pick::Last),
            ("codex resume --last", Pick::Last),
            ("codex resume --all --last", Pick::Last),
            ("codex resume", Pick::Ask),
            ("codex resume 0199-ab go_on", this("0199-ab")),
            ("codex -m x resume --last go_on", Pick::Last),
            ("codex resume_the_work", Pick::New),
            ("codex -c model=x", Pick::New),
            ("codex fork 0199-ab", this("0199-ab")),
            ("gemini --resume", Pick::Last),
            ("gemini -r latest", Pick::Last),
            ("gemini --resume 3", this("3")),
            ("agy --continue", Pick::Last),
            ("opencode -c", Pick::Last),
        ] {
            let l = parse(line);
            assert_eq!(l.pick, pick, "{line}");
            assert!(l.talk, "{line}");
        }
        assert!(parse("codex fork 0199").fork && parse("claude -c --fork-session").fork);
        assert!(!parse("codex resume 0199").fork);
        assert!(Line::parse(&v("vim claude.md"), None).is_none());
        assert!(Line::parse(&v("zsh -c claude"), Some(Agent::Claude)).is_none());
        let own = Line::parse(&v("/opt/work/my-agent --continue"), Some(Agent::Claude)).unwrap();
        assert_eq!((own.name.as_str(), own.pick), ("claude", Pick::Last));
    }

    #[test]
    fn what_is_no_conversation() {
        for line in [
            "claude -p what_is_this",
            "claude --print --continue go_on",
            "claude -cp go_on",
            "claude --bg look_at_it",
            "claude mcp list",
            "claude update",
            "claude --version",
            "codex exec fix_it",
            "codex --search review",
            "codex login",
            "gemini -p hello",
        ] {
            assert!(!parse(line).talk, "{line}");
        }
        for line in [
            "claude mcp_does_not_work",
            "claude go mcp",
            "codex fix exec",
        ] {
            assert!(parse(line).talk, "{line}");
        }
    }

    /// Of a pane's own command: what holds for the next start too, and never the first message.
    #[test]
    fn options_that_hold() {
        for (line, again) in [
            ("claude fix_it", "claude --continue"),
            (
                "claude --model opus --dangerously-skip-permissions --add-dir a b --verbose fix_it",
                "claude --dangerously-skip-permissions --add-dir a b --verbose --continue",
            ),
            (
                "claude --permission-mode plan --settings s.json",
                "claude --settings s.json --continue",
            ),
            (
                "claude --permission-mode bypassPermissions --session-id 1-2 go",
                "claude --permission-mode bypassPermissions --continue",
            ),
            (
                "claude --permission-mode=bypassPermissions",
                "claude --permission-mode=bypassPermissions --continue",
            ),
            (
                "claude --not-known-here value --ide",
                "claude --ide --continue",
            ),
            (
                "claude --resume old --mcp-config a.json b.json",
                "claude --mcp-config a.json b.json --continue",
            ),
            (
                "node --max-old-space-size=4096 /x/bin/claude --ide go",
                "node --max-old-space-size=4096 /x/bin/claude --ide --continue",
            ),
            ("codex fix_it", "codex resume --last"),
            (
                "codex -m x -c a=b --search -i a.png b.png",
                "codex -m x -c a=b --search resume --last",
            ),
            (
                "codex resume 0199 --yolo go_on",
                "codex --yolo resume --last",
            ),
        ] {
            let l = parse(line).newest();
            assert_eq!(l.again(&Pick::Last).unwrap(), v(again), "{line}");
        }
    }

    /// Of a command somebody named only the choice is changed.
    #[test]
    fn a_named_command_keeps_everything_else() {
        for (line, pick, want) in [
            (
                "claude --model opus --new 3 --continue",
                this("the login"),
                "claude --model opus --new 3 --resume the_login",
            ),
            (
                "claude --continue --model opus go_on",
                this("x"),
                "claude --resume x --model opus go_on",
            ),
            (
                "claude --continue --model opus go_on",
                Pick::Ask,
                "claude --model opus --resume",
            ),
            (
                "claude -c --fork-session",
                Pick::Ask,
                "claude --resume --fork-session",
            ),
            (
                "codex -m x resume --last go_on",
                this("0199"),
                "codex -m x resume 0199 go_on",
            ),
            (
                "codex resume --last -m x go_on",
                Pick::Ask,
                "codex -m x resume",
            ),
            ("codex fork --last", Pick::Ask, "codex fork"),
            (
                "/opt/my-agy --model opus --continue",
                Pick::New,
                "/opt/my-agy --model opus",
            ),
            ("gemini -y --resume latest", Pick::New, "gemini -y"),
        ] {
            let l = Line::parse(&v(line), Some(Agent::Gemini)).unwrap();
            assert_eq!(l.instead(&pick).unwrap(), v(want), "{line}");
        }
        let agy = parse("agy --continue");
        assert_eq!(agy.instead(&Pick::Ask), None);
    }

    fn pane(num: u32, cwd: &str, line: &str, title: &str) -> Pane {
        let command = v(line);
        Pane {
            id: format!("p{num}"),
            label: None,
            title: title.into(),
            cwd: cwd.into(),
            agent: detect_agent(&command),
            command,
            pid: None,
            cols: 80,
            rows: 24,
            status: Status {
                state: StatusState::Idle,
                reason: None,
                since: 0,
                source: StatusSource::Heuristic,
            },
            exit_code: None,
            resume: None,
            created_at: 0,
            git: None,
            lineage: None,
            attention: Default::default(),
        }
    }

    fn model(panes: Vec<Pane>) -> Model {
        let mut m = Model::default();
        for p in panes {
            m.panes
                .insert(lb_proto::model::pane_number(&p.id).unwrap(), p);
        }
        m
    }

    fn after_restart(m: &Model) -> Vec<String> {
        let line = |(n, g): (u32, Go)| format!("{n} {}", g.command.join(" "));
        all_again(m, &[]).into_iter().map(line).collect()
    }

    #[test]
    fn titles() {
        let title = |t: &str| conversation_title(&pane(1, "/", "claude", t), false);
        assert_eq!(title("✳ Fix the login"), Some("Fix the login".into()));
        assert_eq!(title("⠐ Fix the login"), Some("Fix the login".into()));
        assert_eq!(title("Fix the login"), Some("Fix the login".into()));
        assert_eq!(title("✳ 로그인 고치기"), Some("로그인 고치기".into()));
        assert_eq!(title("로그인 고치기"), Some("로그인 고치기".into()));
        for none in ["", "claude", "✳ Claude Code", "✳ --resume", "✳ A long on…"] {
            assert_eq!(title(none), None, "{none}");
        }
        let shell = |t: &str| conversation_title(&pane(1, "/", "zsh", t), true);
        assert_eq!(shell("~/proj"), None);
        assert_eq!(shell("✳ Fix the login"), Some("Fix the login".into()));
    }

    #[test]
    fn the_commands_of_a_line() {
        let all = |line: &str| {
            let word = |w: &Word| match w.known {
                true => w.text.clone(),
                false => format!("?{}", w.text),
            };
            let words = |c: &Vec<Word>| c.iter().map(word).collect::<Vec<_>>().join("|");
            let all: Vec<String> = commands(line, "/me").iter().map(words).collect();
            all.join(" ; ")
        };
        for (line, want) in [
            ("claude --ide", "claude|--ide"),
            (
                "cd api&&claude 'a b' \"c d\"e",
                "cd|api ;  ; claude|a b|c de",
            ),
            (
                "(cd api; claude); x | y &",
                " ; cd|api ; claude ;  ; x ; y ; ",
            ),
            ("A=1 B='x y' claude", "A=1|B=x y|claude"),
            (
                "claude ~/a ~ ~you D=~/w a~b",
                "claude|/me/a|/me|?~you|D=/me/w|a~b",
            ),
            (
                "claude $X \"$X\" '$X' \\$X *.md 'a*'",
                "claude|?$X|?$X|$X|$X|?*.md|a*",
            ),
            ("claude \"say \\\"hi\\\" \\n\"", "claude|say \"hi\" \\n"),
            ("claude --add-dir \\\n x\\\ny", "claude|--add-dir|xy"),
            ("claude ''", "claude|"),
            // Only a part of it is there.
            ("claude 'fix the", ""),
        ] {
            assert_eq!(all(line), want, "{line}");
        }
    }

    #[test]
    fn what_a_command_line_says_about_an_agent() {
        let of = |line: &str, text| {
            let seen = Seen::of(&v(line), text)?;
            Some((seen.once, seen.task))
        };
        for (line, once, task) in [
            ("claude", false, false),
            ("claude --continue", false, false),
            ("claude --resume auth --model x", false, false),
            ("claude fix_the_tests", false, true),
            ("claude --not-known-here x", false, true),
            ("claude -p why", true, true),
            ("claude mcp list", true, true),
            ("node /x/codex exec go", true, true),
            ("codex resume --last", false, false),
            ("opencode run go", true, true),
            // The words in front of its name are not for the agent.
            ("python3 -m aider", false, false),
            ("aider --message go", true, false),
        ] {
            assert_eq!(of(line, None), Some((once, task)), "{line}");
        }
        assert_eq!(of("vim claude", None), None);
        // Its title is written over its words.
        for (text, want) in [
            ("claude -p 'why?'", (true, true)),
            ("cd x && claude --continue", (false, false)),
            ("codex; A=1 claude 'fix it'", (false, true)),
            ("work", (false, false)),
        ] {
            assert_eq!(of("claude", Some(text)), Some(want), "{text}");
        }
    }

    /// As the user typed it, with the conversation of the process and without the first message.
    #[test]
    fn how_an_agent_is_typed_again() {
        let secret = |v: &str| v.contains("sk-");
        let again = |line: &str, text: &str, place: Option<&str>| {
            let seen = Seen::of(&v(line), Some(text)).unwrap();
            let t = seen.typed(place.map(String::from), None, secret).unwrap();
            let not = t.lacks.iter().map(|n| format!("-{n}"));
            let words: Vec<String> = not.chain(t.vars).chain(t.command).collect();
            words.join(" ")
        };
        for (line, text, want) in [
            ("claude", "claude", "claude"),
            (
                "claude fix_it --ide",
                "claude 'fix it' --ide",
                "claude --ide",
            ),
            (
                "claude --resume a_b go",
                "cd x && claude -r 'a b' go",
                "claude --resume a b",
            ),
            (
                "node /opt/codex.js --search",
                "codex --search",
                "codex --search",
            ),
            (
                "node /x/cli/claude",
                "npx -y claude --ide",
                "npx -y claude --ide",
            ),
            // The words of an alias of the same name come from the shell again, others do not.
            ("codex --full-auto", "codex", "codex"),
            (
                "claude --verbose --ide",
                "yolo --ide",
                "claude --verbose --ide",
            ),
            (
                "claude --add-dir /a/x /a/y",
                "claude --add-dir *",
                "claude --add-dir /a/x /a/y",
            ),
            // A title over its words.
            ("claude", "claude --ide 'fix it'", "claude --ide"),
            ("claude", "claude --add-dir * --ide", "claude"),
            ("claude", "claude --resume $ID", "claude --resume"),
            // Its folder may be another one now.
            (
                "claude --worktree x go",
                "claude --worktree x go",
                "claude --worktree x",
            ),
            ("claude", "A=1 B='x y' claude", "A=1 B=x y claude"),
            ("claude", "env A=1 claude", "A=1 claude"),
            ("claude", "A=$X B=2 claude", "-A B=2 claude"),
            ("claude", "KEY=sk-1 claude", "-KEY claude"),
            (
                "claude",
                "CLAUDE_CONFIG_DIR=$X claude",
                "-CLAUDE_CONFIG_DIR claude",
            ),
            // The word may be the value of an option that is not known here, or what was said first.
            (
                "claude --new x --ide",
                "claude --new x --ide",
                "claude --ide",
            ),
            ("aider --api-key openai=sk-1", "ask", "aider"),
            (
                "aider --api-key=openai=sk-1",
                "ask",
                "-a part of its command line aider",
            ),
            (
                "claude --settings sk-1 --ide",
                "claude --settings sk-1 --ide",
                "-a part of its command line claude",
            ),
        ] {
            assert_eq!(again(line, text, None), want, "{text}");
        }
        let place = |text| again("claude", text, Some("/w"));
        for text in [
            "claude",
            "CLAUDE_CONFIG_DIR=$X claude",
            "CLAUDE_CONFIG_DIR=~/w claude",
        ] {
            assert_eq!(place(text), "CLAUDE_CONFIG_DIR=/w claude", "{text}");
        }
        let seen = |line: &str| Seen::of(&v(line), None).unwrap();
        assert_eq!(seen("claude -p go").typed(None, None, secret), None);
        let long = format!("claude --add-dir {}", "x ".repeat(80));
        let long = seen(long.trim()).typed(None, None, secret).unwrap();
        assert_eq!((long.command, long.lacks.len()), (v("claude"), 1));
    }

    #[test]
    fn the_line_that_is_typed() {
        let dir = lb_common::testdir::TestDir::new("typed-line");
        let sub = dir.join("a b");
        std::fs::create_dir_all(&sub).unwrap();
        let (dir, sub) = (dir.to_str().unwrap(), sub.to_str().unwrap());
        let mut t = Typed::default();
        let line = |t: &Typed, words: &str| t.line(&v(words), "zsh", dir, false);
        assert_eq!(line(&t, "claude --continue").unwrap(), "claude --continue");
        assert_eq!(
            line(&t, "claude --resume Don't_!!_$X").unwrap(),
            "claude --resume 'Don'\\''t !! $X'"
        );
        // zsh looks for a program of that name.
        assert_eq!(line(&t, "claude -r =ls").unwrap(), "claude -r '=ls'");
        t.cwd = dir.into();
        t.vars = vec!["A=1".into(), "B=x y".into()];
        assert_eq!(line(&t, "claude").unwrap(), "A=1 B='x y' claude");
        t.cwd = sub.into();
        assert_eq!(
            line(&t, "claude").unwrap(),
            format!("cd '{sub}' && A=1 B='x y' claude")
        );
        t = Typed::default();
        // Only a paste may have more than one line, and no key is ever typed.
        let two = vec!["claude".to_string(), "one\ntwo".to_string()];
        assert_eq!(t.line(&two, "zsh", dir, false), None);
        assert_eq!(t.line(&two, "zsh", dir, true).unwrap(), "claude 'one\ntwo'");
        assert_eq!(t.line(&["a\x1b[201~".into()], "zsh", dir, true), None);
        let back = vec!["claude".to_string(), "a\\b".to_string()];
        assert_eq!(t.line(&back, "fish", dir, true).unwrap(), "claude 'a\\\\b'");
        assert_eq!(t.line(&back, "zsh", dir, true).unwrap(), "claude 'a\\b'");
        t.cwd = format!("{dir}/gone");
        assert_eq!(line(&t, "claude"), None);
    }

    /// Pane `num` is a shell in `cwd`, in which `line` was typed.
    fn typed_into(m: &mut Model, num: u32, cwd: &str, line: &str, title: &str) {
        let mut p = pane(num, cwd, "zsh -l", title);
        let seen = Seen::of(&v(line), None).unwrap();
        p.agent = Some(seen.agent);
        m.panes.insert(num, p);
        m.shells.insert(num);
        if let Some(t) = seen.typed(None, None, |_| false) {
            m.typed.insert(num, t);
        }
    }

    #[test]
    fn agents_in_shells() {
        let mut m = model(vec![pane(1, "/a", "claude", "✳ One")]);
        typed_into(&mut m, 2, "/a", "claude --ide go", "✳ Two");
        // The title is that of the shell.
        typed_into(&mut m, 3, "/a", "claude", "~/a");
        typed_into(&mut m, 4, "/b", "codex --search", "b");
        // It only answers, and shares no conversation.
        typed_into(&mut m, 5, "/b", "codex exec go", "b");
        typed_into(&mut m, 6, "/c", "claude", "✳ Six");
        assert_eq!(
            after_restart(&m),
            [
                "1 claude --resume One",
                "2 claude --ide --resume Two",
                "3 claude --resume",
                "4 codex --search resume --last",
                "6 claude --continue",
            ]
        );
        let go = all_again(&m, &[]);
        assert!(go[&3].asks && !go[&2].asks);
        assert_eq!(go[&2].fresh, Some(v("claude --ide")));
        // Another account, or another folder than that of its shell.
        m.typed.get_mut(&2).unwrap().vars = vec!["CLAUDE_CONFIG_DIR=/w".into()];
        m.typed.get_mut(&6).unwrap().cwd = "/a".into();
        assert_eq!(
            after_restart(&m),
            [
                "1 claude --resume One",
                "2 claude --ide --continue",
                "3 claude --resume",
                "4 codex --search resume --last",
                "6 claude --resume Six",
            ]
        );
        // One in a pane of its own with the same account as 2.
        let env = ["env", "CLAUDE_CONFIG_DIR=/w", "claude"];
        let mut p = pane(7, "/a", "claude", "✳ Seven");
        p.command = env.map(String::from).to_vec();
        m.panes.insert(7, p);
        let two = after_restart(&m);
        assert_eq!(two[1], "2 claude --ide --resume Two");
        assert_eq!(two[5], format!("7 {} --resume Seven", env.join(" ")));
        m.panes.remove(&7);
        // What the program has said about its conversation, with the options that were typed.
        m.panes.get_mut(&4).unwrap().resume = Some(v("codex resume 01"));
        assert_eq!(after_restart(&m)[3], "4 codex --search resume 01");
        let rules = [("codex".to_string(), v("codex --mine"))];
        m.panes.get_mut(&4).unwrap().resume = None;
        assert_eq!(all_again(&m, &rules)[&4].command, v("codex --mine"));
        // A copy, but a restart of the pane is one of its shell.
        let copy = fork(&m, 2, &[], false).unwrap();
        assert_eq!(copy.command, v("claude --ide --continue --fork-session"));
        assert_eq!(once_again(&m, 2, &[], false), None);
    }

    #[test]
    fn nobody_gets_what_another_may_have() {
        let mut m = model(vec![
            pane(1, "/a", "claude", "✳ One"),
            pane(2, "/a", "claude", "claude"),
            pane(4, "/b", "claude", "✳ Four"),
            pane(5, "/a", "codex", "a"),
        ]);
        typed_into(&mut m, 3, "/b", "claude --worktree x", "✳ Three");
        assert_eq!(
            after_restart(&m),
            [
                "1 claude --resume One",
                "2 claude --resume",
                "3 claude --resume Three",
                "4 claude --continue",
                "5 codex resume --last"
            ]
        );
        // The same folder by other names.
        let real = std::fs::canonicalize("/tmp").unwrap();
        let m = model(vec![
            pane(1, "/tmp", "codex", ""),
            pane(2, real.to_str().unwrap(), "codex", ""),
            pane(3, "/", "codex --cd tmp", ""),
        ]);
        assert_eq!(
            after_restart(&m),
            [
                "1 codex resume",
                "2 codex resume",
                "3 codex --cd tmp resume"
            ]
        );
    }

    /// What it was started with is good enough while nobody shows a title.
    #[test]
    fn started_with_a_conversation() {
        let mut m = model(vec![
            pane(1, "/a", "codex resume 01", ""),
            pane(2, "/a", "codex resume 02 --yolo", ""),
            pane(3, "/a", "codex", ""),
            pane(4, "/a", "codex fork 01", ""),
            pane(5, "/a", "codex resume 02", ""),
        ]);
        assert_eq!(
            after_restart(&m),
            [
                "1 codex resume 01",
                "2 codex --yolo resume",
                "3 codex resume",
                "4 codex resume",
                "5 codex resume"
            ]
        );
        m.panes.remove(&5);
        assert_eq!(after_restart(&m)[1], "2 codex --yolo resume 02");
        // One that shows a title may have moved to a conversation of another.
        let m = model(vec![
            pane(1, "/a", "claude --resume 01", "✳ Claude Code"),
            pane(2, "/a", "claude", "✳ Two"),
        ]);
        assert_eq!(
            after_restart(&m),
            ["1 claude --resume", "2 claude --resume Two"]
        );
    }

    /// `claude -w` works in a folder that is not the pane's.
    #[test]
    fn a_worktree_made_by_the_agent() {
        let m = model(vec![
            pane(1, "/a", "claude --worktree login", "✳ One"),
            pane(2, "/a", "claude", "claude"),
            pane(3, "/a", "codex --worktree", ""),
        ]);
        let go = all_again(&m, &[]);
        assert_eq!(go[&1].command, v("claude --resume One"));
        assert_eq!(go[&1].note, "");
        assert_eq!(go[&2].command, v("claude --continue"));
        assert_eq!(go[&3].command, v("codex resume --all"));
        assert_eq!(
            go[&3].note,
            "Which conversation was this pane's is not known. Choose it from the list."
        );
    }

    #[test]
    fn rules_of_the_user() {
        let mut m = model(vec![
            pane(1, "/a", "claude", "✳ One"),
            pane(2, "/a", "claude", "claude"),
            pane(3, "/a", "gemini", ""),
            pane(4, "/a", "gemini -y", ""),
            pane(5, "/a", "vim x", ""),
            pane(6, "/b", "gemini", ""),
        ]);
        let rules = vec![
            ("claude".to_string(), v("claude --continue --model opus")),
            ("gemini".to_string(), v("gemini --resume latest")),
            ("vim".to_string(), v("vim")),
        ];
        let go = all_again(&m, &rules);
        assert_eq!(go[&1].command, v("claude --model opus --resume One"));
        assert_eq!(go[&2].command, v("claude --model opus --resume"));
        // It has no list to choose from before it starts.
        assert_eq!(go[&3].command, v("gemini"));
        assert!(!go[&3].asks);
        assert_eq!(
            go[&3].note,
            "Gemini was open in this folder in p4 too, and which conversation was this pane's is \
             not known. So a new one starts; /resume shows the others."
        );
        assert_eq!(go[&5].command, v("vim"));
        assert_eq!(go[&6].command, v("gemini --resume latest"));
        // Word for word, also where nothing is chosen.
        for own in ["claude", "my-start claude", "claude -p status"] {
            let rules = vec![("claude".to_string(), v(own))];
            assert_eq!(all_again(&m, &rules)[&2].command, v(own));
        }
        m.panes.retain(|n, _| *n == 1);
        assert_eq!(all_again(&m, &rules)[&1].command, rules[0].1);
    }

    /// A program of the user that leads to an agent: its own options are not the agent's.
    #[test]
    fn a_program_that_starts_an_agent() {
        let mut m = model(vec![
            pane(1, "/a", "my-start -c conf", ""),
            pane(2, "/b", "zsh -lc claude_go", ""),
            pane(3, "/c", "/opt/my-claude fix_it", ""),
        ]);
        for p in m.panes.values_mut() {
            p.agent = Some(Agent::Claude);
        }
        m.panes.get_mut(&3).unwrap().resume = Some(v("/opt/my-claude --continue"));
        assert_eq!(
            after_restart(&m),
            [
                "1 claude --continue",
                "2 claude --continue",
                "3 /opt/my-claude --continue"
            ]
        );
        assert_eq!(once_again(&m, 1, &[], false), None);
        m.panes.get_mut(&3).unwrap().command = v("/opt/my-claude --continue");
        assert!(once_again(&m, 3, &[], false).is_some());
        // Only its command to go on with says what it is.
        let mut p = pane(4, "/c", "work", "");
        p.resume = Some(v("claude --continue"));
        m.panes.insert(4, p);
        assert_eq!(
            after_restart(&m)[2..],
            ["3 /opt/my-claude --resume", "4 claude --resume"]
        );
    }

    #[test]
    fn a_restart_of_one_pane() {
        let mut m = model(vec![
            pane(1, "/a", "claude fix_it", "✳ Fix it"),
            pane(2, "/a", "claude --resume Two", "✳ Two and a half"),
            pane(3, "/a", "claude --model x --resume", "✳ Three"),
            pane(4, "/b", "claude -c go_on", "✳ Four"),
            pane(5, "/a", "codex fork 01", ""),
        ]);
        let again = |m: &Model, n| once_again(m, n, &[], false).map(|g| g.command.join(" "));
        // It began a conversation, and begins it again.
        assert_eq!(again(&m, 1), None);
        assert_eq!(again(&m, 2).unwrap(), "claude --resume Two and a half");
        assert_eq!(again(&m, 3).unwrap(), "claude --model x --resume Three");
        assert_eq!(again(&m, 4).unwrap(), "claude -c go on");
        assert_eq!(again(&m, 5).unwrap(), "codex resume --last");
        let go = once_again(&m, 2, &[], false).unwrap();
        assert_eq!(
            go.note,
            "Claude is open in this folder in p1 and p3 too. This pane goes on with \
             \"Two and a half\"."
        );
        m.panes.get_mut(&1).unwrap().title = "✳ Three".into();
        assert_eq!(again(&m, 3).unwrap(), "claude --model x --resume");
        // Alone: what it was started with, until somebody typed. Then the newest is its own.
        for (line, title, untouched, typed) in [
            (
                "claude --model x --resume",
                "claude",
                "claude --model x --continue",
                "claude --model x --continue",
            ),
            (
                "claude --resume 01 go",
                "claude",
                "claude --resume 01 go",
                "claude --continue",
            ),
            (
                "claude --resume 01",
                "✳ One",
                "claude --resume 01",
                "claude --resume One",
            ),
            (
                "claude --verbose -c --fork-session go",
                "✳ One",
                "claude --verbose --continue",
                "claude --verbose --continue",
            ),
            (
                "codex resume 01 -m x",
                "",
                "codex resume 01 -m x",
                "codex -m x resume --last",
            ),
        ] {
            let m = model(vec![pane(1, "/a", line, title)]);
            for (still, want) in [(true, untouched), (false, typed)] {
                let go = once_again(&m, 1, &[], still).unwrap();
                assert_eq!(go.command.join(" "), want, "{line}");
                assert_eq!(go.note, "");
            }
        }
    }

    /// Alone the newest is its own, unless it only opened an older one.
    #[test]
    fn alone_after_a_restart() {
        for (line, title, want) in [
            ("claude", "✳ One", "1 claude --continue"),
            ("claude --resume 01", "✳ One", "1 claude --resume One"),
            ("claude --resume 01", "✳ Claude Code", "1 claude --continue"),
            ("codex resume 01", "", "1 codex resume --last"),
            (
                "claude --resume 01 --fork-session",
                "✳ One",
                "1 claude --continue",
            ),
        ] {
            let m = model(vec![pane(1, "/a", line, title)]);
            assert_eq!(after_restart(&m), [want]);
        }
    }

    #[test]
    fn new_panes_with_old_conversations() {
        let mut m = model(vec![
            pane(1, "/a", "claude", "✳ One"),
            pane(2, "/a", "claude --continue", "claude"),
            pane(3, "/b", "claude --continue", "claude"),
            pane(4, "/b", "claude", "claude"),
            pane(5, "/a", "codex resume 01", ""),
            pane(6, "/a", "codex resume 01", ""),
            pane(7, "/c", "codex resume --last", ""),
            pane(8, "/c", "codex resume --last", ""),
        ]);
        let go = start(&mut m, &[2, 3, 4, 5, 6, 7, 8]);
        let now = |n: u32| m.panes[&n].command.join(" ");
        assert_eq!(now(2), "claude --resume");
        assert!(go[&2].asks);
        assert_eq!(now(3), "claude --continue");
        assert_eq!(now(4), "claude");
        assert!(!go.contains_key(&4));
        assert_eq!(now(5), "codex resume 01");
        assert_eq!(now(6), "codex resume");
        assert_eq!(
            (now(7), now(8)),
            ("codex resume".into(), "codex resume".into())
        );
    }

    #[test]
    fn copies() {
        let mut m = model(vec![
            pane(1, "/a", "claude --verbose go", "✳ One"),
            pane(2, "/b", "codex resume 01", ""),
            pane(3, "/b", "gemini", ""),
            pane(4, "/b", "claude -p hello", ""),
            pane(5, "/b", "vim x", ""),
        ]);
        let copy = |m: &Model, n| fork(m, n, &[], false).map(|g| g.command.join(" "));
        let one = "claude --verbose --continue --fork-session";
        assert_eq!(copy(&m, 1).unwrap(), one);
        assert_eq!(copy(&m, 2).unwrap(), "codex fork --last");
        // Nobody typed into it yet.
        let still = fork(&m, 2, &[], true).unwrap();
        assert_eq!(still.command, v("codex fork 01"));
        for n in [3, 4, 5] {
            assert_eq!(copy(&m, n), None);
        }
        // Two panes must not share it, and it cannot be copied.
        m.panes.get_mut(&3).unwrap().resume = Some(v("gemini -y --resume latest"));
        assert_eq!(copy(&m, 3).unwrap(), "gemini -y");
        // The newest may be of another pane now.
        m.panes.insert(6, pane(6, "/a", "claude", "claude"));
        m.panes.insert(7, pane(7, "/b", "codex", ""));
        assert_eq!(
            copy(&m, 1).unwrap(),
            "claude --verbose --resume One --fork-session"
        );
        assert_eq!(copy(&m, 6).unwrap(), "claude --resume --fork-session");
        assert_eq!(copy(&m, 2).unwrap(), "codex fork 01");
        assert_eq!(copy(&m, 7).unwrap(), "codex fork");
        let go = fork(&m, 6, &[], false).unwrap();
        assert_eq!(
            go.note,
            "Claude is open in this folder in p1 too, and which conversation p6 has is not known. \
             Choose the one to copy from the list."
        );
        assert_eq!(go.fresh, None);
    }

    #[test]
    fn many_names() {
        let panes: Vec<Pane> = (1..=5).map(|n| pane(n, "/a", "codex", "")).collect();
        let m = model(panes);
        let all = agents(&m);
        let all: Vec<&Had> = all.iter().collect();
        assert_eq!(list(&all[..1]), "p1");
        assert_eq!(list(&all[..2]), "p1 and p2");
        assert_eq!(list(&all[..3]), "p1, p2 and p3");
        assert_eq!(list(&all), "p1, p2 and 3 more");
    }
}
