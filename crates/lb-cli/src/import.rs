//! `lb import herdr`: herdr's workspaces as sessions here (docs/moving-from-herdr.md).
//!
//! [`crate::herdr`] reads what herdr says about itself. Here it is decided what becomes of every
//! pane, said in plain words and asked about; then `session.import` builds it, the same way as a
//! saved session.
//!
//! No conversation of an agent is opened twice. Where an agent may still be at work, the pane is a
//! shell: the command that goes on with the conversation is typed in and waits for Enter. With
//! `--run` an agent starts by itself, but only if herdr says that nothing works on it any more.

use crate::conn::Conn;
use crate::herdr::{
    Front, Herd, Herdr, MAX_BYTES, PROTOCOL, Pane, Space, Talk, Tree, Trouble, line,
};
use crate::init::Prompter;
use crate::{Ctx, str_of, text};
use anyhow::{Result, anyhow, bail};
use base64::Engine as _;
use clap::{Args, Subcommand};
use lb_common::open::shell_quote;
use lb_proto::model::pane_number;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One session document takes no more (lb-server, `MAX_IMPORT_TABS` and `MAX_IMPORT_PANES`).
const MAX_TABS: usize = 64;
const MAX_PANES: usize = 256;
/// The server draws this line below the text a pane was made with.
const IMPORTED: &str = "── imported ──";
/// The shells of a big import start at the same time, so a prompt can take a while.
const PROMPT_WAIT: Duration = Duration::from_secs(20);
/// After this time it is said what is waited for.
const PROMPT_SILENCE: Duration = Duration::from_secs(2);
/// A shell marks its prompt, runs the hooks of its user, draws it and then reads keys. What is typed
/// before that is shown twice. A prompt that stays empty is given this long.
const PROMPT_DRAWN: Duration = Duration::from_secs(3);
/// So long it is watched whether a program that was started ends right away.
const START_WATCH: Duration = Duration::from_secs(3);
/// For all questions about what is in front in herdr's panes.
const FRONT_WAIT: Duration = Duration::from_secs(5);
/// Marks the panes made from herdr (`lineage.origin`); one of its named sessions follows after a `/`.
const ORIGIN: &str = "herdr";
const RECIPE: &str = "herdr-keys";
const RECIPE_LINE: &str = "require(\"recipes.herdr-keys\").setup {}";

#[derive(Subcommand)]
pub enum ImportCmd {
    /// herdr's workspaces, tabs, splits, folders, names and agents as sessions. herdr is only read.
    Herdr(HerdrArgs),
}

#[derive(Args)]
pub struct HerdrArgs {
    /// Read a snapshot saved with `herdr api snapshot > FILE` ("-" is stdin) instead of asking herdr.
    #[arg(long, value_name = "FILE")]
    from: Option<PathBuf>,
    /// Only this workspace, by its name or its id (w1). Can be given several times.
    #[arg(long, short, value_name = "NAME")]
    workspace: Vec<String>,
    /// The session of herdr, when it is not the default one (`herdr session list` shows them).
    #[arg(long, value_name = "NAME")]
    session: Option<String>,
    /// Start agents that nothing works with any more, instead of waiting for Enter in their panes.
    #[arg(long)]
    run: bool,
    /// Make everything, also what was imported before.
    #[arg(long)]
    new: bool,
    /// Show what would be made, and make nothing.
    #[arg(long)]
    dry_run: bool,
    /// Do not ask before making it.
    #[arg(long, short)]
    yes: bool,
}

pub fn run(ctx: &Ctx, cmd: &ImportCmd) -> Result<i32> {
    match cmd {
        ImportCmd::Herdr(a) => herdr(ctx, a),
    }
}

// ------------------------------------------------------------------ agents

/// How an agent goes on with a conversation. What neither our own rules (docs/mcp.md) nor herdr
/// itself use is not in here.
struct Known {
    /// As herdr calls it.
    name: &'static str,
    program: &'static str,
    /// One conversation: `{}` is its id, or its file where `path` says so.
    this: &'static [&'static str],
    path: bool,
    /// The last one of the folder.
    last: &'static [&'static str],
}

const fn known(
    name: &'static str,
    program: &'static str,
    this: &'static [&'static str],
    last: &'static [&'static str],
) -> Known {
    Known {
        name,
        program,
        this,
        path: false,
        last,
    }
}

const fn known_file(name: &'static str, this: &'static [&'static str]) -> Known {
    Known {
        name,
        program: name,
        this,
        path: true,
        last: &[],
    }
}

const AGENTS: &[Known] = &[
    known("claude", "claude", &["--resume", "{}"], &["--continue"]),
    known("codex", "codex", &["resume", "{}"], &["resume", "--last"]),
    known("gemini", "gemini", &[], &["--resume", "latest"]),
    known("agy", "agy", &["--conversation", "{}"], &["--continue"]),
    known("copilot", "copilot", &["--resume={}"], &[]),
    known("cursor", "cursor-agent", &["--resume", "{}"], &[]),
    known("devin", "devin", &["--resume", "{}"], &[]),
    known("droid", "droid", &["--resume", "{}"], &[]),
    known("grok", "grok", &["--resume", "{}"], &[]),
    known("hermes", "hermes", &["--resume", "{}"], &[]),
    known("qodercli", "qodercli", &["--resume", "{}"], &[]),
    known("qwen", "qwen", &["--resume", "{}"], &[]),
    known("kilo", "kilo", &["--session", "{}"], &[]),
    known("kimi", "kimi", &["--session", "{}"], &[]),
    known("opencode", "opencode", &["--session", "{}"], &[]),
    known("letta", "letta", &["--conversation", "{}"], &[]),
    known("mastracode", "mastracode", &["--thread", "{}"], &[]),
    known_file("omp", &["--resume={}"]),
    known_file("pi", &["--session", "{}"]),
    known("amp", "amp", &[], &[]),
    known("cline", "cline", &[], &[]),
    known("kiro", "kiro-cli", &[], &[]),
    known("maki", "maki", &[], &[]),
    known("muse", "muse", &[], &[]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opens {
    /// The pane's own conversation.
    This,
    /// The last one of the folder: herdr does not know the pane's own.
    Last,
    New,
}

/// How to go on with an agent.
#[derive(Clone, Debug, PartialEq)]
struct Go {
    argv: Vec<String>,
    opens: Opens,
}

impl Go {
    /// To type into a shell.
    fn typed(&self) -> String {
        let words: Vec<String> = self.argv.iter().map(|a| shell_quote(a)).collect();
        words.join(" ")
    }
}

fn argv(program: &str, args: &[&str], talk: &str) -> Vec<String> {
    std::iter::once(program.to_string())
        .chain(args.iter().map(|a| a.replace("{}", talk)))
        .collect()
}

/// The agent of a pane of herdr: the one that runs, else the one that has ended.
fn agent_of(p: &Pane) -> Option<&str> {
    p.agent
        .as_deref()
        .or(p.talk.as_ref().map(|t| t.agent.as_str()))
}

/// The conversation of the agent in this pane, if it can be opened by it.
fn talk_of(p: &Pane) -> Option<&Talk> {
    let agent = agent_of(p)?;
    let k = AGENTS.iter().find(|k| k.name == agent)?;
    p.talk
        .as_ref()
        .filter(|t| t.agent == agent && !k.this.is_empty() && t.path == k.path)
}

/// Where the agent works: its own folder, not the one of the shell around it.
fn folder_of(p: &Pane) -> Option<&str> {
    let (a, b) = if agent_of(p).is_some() {
        (&p.front_folder, &p.folder)
    } else {
        (&p.folder, &p.front_folder)
    };
    a.as_deref().or(b.as_deref())
}

// ------------------------------------------------------------------ what is there

/// What Ladybird has already.
#[derive(Default)]
struct Here {
    /// `(id, name)`
    sessions: Vec<(String, String)>,
    labels: HashSet<String>,
    panes: Vec<HerePane>,
}

struct HerePane {
    id: String,
    session: String,
    folder: String,
    /// The agents that can be at work in it, by herdr's names.
    agents: Vec<&'static str>,
    /// The end of the id of its conversation ([`tail`]).
    talk: Option<String>,
    /// The pane of herdr it was made from, and the name its workspace had.
    from: Option<(String, String)>,
}

/// What a pane made here remembers (`lineage.parent`): the pane of herdr, its agent, and the end of
/// the id of the conversation. So it is known later, also when herdr has forgotten it.
fn mark(p: &PanePlan) -> String {
    let agent = p.agent.as_ref().filter(|_| p.go.is_some());
    let words = [Some(&p.id), agent, p.talk.as_ref()];
    let words: Vec<&str> = words.into_iter().flatten().map(String::as_str).collect();
    words.join(" ")
}

/// Enough of an id, or of a path, to know it again.
fn tail(talk: &str) -> String {
    let n = talk.chars().count();
    talk.chars().skip(n.saturating_sub(12)).collect()
}

impl Here {
    fn read(state: &Value, origin: &str) -> Here {
        let mut here = Here::default();
        let panes = state.get("panes").and_then(Value::as_object);
        for p in panes.into_iter().flat_map(|m| m.values()) {
            here.labels
                .extend(p.get("label").and_then(Value::as_str).map(String::from));
        }
        for s in crate::herdr::list(state, "sessions") {
            let id = str_of(s, "id");
            here.sessions
                .push((id.to_string(), str_of(s, "name").to_string()));
            let mut inside = Vec::new();
            for t in crate::herdr::list(s, "tabs") {
                leaves(&t["layout"], &mut inside);
            }
            for p in inside {
                if let Some(v) = panes.and_then(|m| m.get(&p)) {
                    here.panes.push(HerePane::read(v, id, origin));
                }
            }
        }
        here
    }

    /// The panes that were made from this workspace, by their id in herdr. herdr gives the id of
    /// a closed workspace to a new one, so the name or a folder has to agree as well.
    fn of(&self, o: &Opts, space: &Space) -> HashMap<&str, &HerePane> {
        let from: Vec<(&str, &str, &HerePane)> = self
            .panes
            .iter()
            .filter_map(|h| {
                let (pane, name) = h.from.as_ref()?;
                (pane.split(':').next() == Some(space.id.as_str())).then_some((
                    pane.as_str(),
                    name.as_str(),
                    h,
                ))
            })
            .collect();
        let folder = |id: &str| {
            let mut panes = space.tabs.iter().flat_map(|t| &t.panes);
            panes.find(|p| p.id == id).and_then(folder_of)
        };
        let same = from
            .iter()
            .any(|(pane, name, h)| *name == space.name || o.same(folder(pane), Some(&h.folder)));
        from.into_iter()
            .filter(|_| same)
            .map(|(pane, _, h)| (pane, h))
            .collect()
    }
}

impl HerePane {
    fn read(v: &Value, session: &str, origin: &str) -> HerePane {
        let argv = |k: &str| -> Vec<String> {
            let words = crate::herdr::list(v, k).iter().filter_map(Value::as_str);
            words.map(String::from).collect()
        };
        let (resume, command) = (argv("resume"), argv("command"));
        let program = |c: &[String]| {
            let name = c.first()?.rsplit('/').next()?;
            AGENTS.iter().find(|k| k.program == name).map(|k| k.name)
        };
        // What the server sees in front (lb-term, `detect_agent`): some it only knows as others.
        let seen: &[&str] = match str_of(v, "agent") {
            "claude" => &["claude"],
            "codex" => &["codex"],
            "gemini" => &["gemini", "agy"],
            "other" => &["opencode", "cursor", "amp", "qwen", "pi", "copilot"],
            _ => &[],
        };
        let from = v.get("lineage").unwrap_or(&Value::Null);
        let by = str_of(from, "origin");
        let mark = if by.split('/').next() == Some(ORIGIN) {
            str_of(from, "parent")
        } else {
            ""
        };
        let mut mark = mark
            .splitn(3, ' ')
            .filter(|w| !w.is_empty())
            .map(String::from);
        let (pane, agent, talk) = (mark.next(), mark.next(), mark.next());
        let marked = AGENTS.iter().find(|k| Some(k.name) == agent.as_deref());
        let mut agents = seen.to_vec();
        agents.extend(program(&resume).into_iter().chain(program(&command)));
        agents.extend(marked.map(|k| k.name));
        HerePane {
            id: str_of(v, "id").to_string(),
            session: session.to_string(),
            folder: str_of(v, "cwd").to_string(),
            agents,
            talk: named_talk(&resume)
                .or_else(|| named_talk(&command))
                .or(talk)
                .map(|t| tail(&t)),
            from: pane
                .filter(|_| by == origin)
                .map(|p| (p, str_of(from, "label").to_string())),
        }
    }

    fn may_run(&self, agent: &str) -> bool {
        self.agents.contains(&agent)
    }

    /// Whether the agent of this pane of herdr can be at work here with the same conversation.
    fn may_have(&self, o: &Opts, p: &Pane) -> bool {
        agent_of(p).is_some_and(|a| self.may_run(a))
            && match (&self.talk, talk_of(p)) {
                (Some(a), Some(b)) => *a == tail(&b.value),
                _ => o.same(Some(&self.folder), folder_of(p)),
            }
    }
}

/// The conversation that a command of an agent names.
fn named_talk(argv: &[String]) -> Option<String> {
    let flag = |a: &str| {
        matches!(
            a,
            "resume"
                | "--resume"
                | "-r"
                | "--session"
                | "--session-id"
                | "--conversation"
                | "--thread"
        )
    };
    argv.iter().enumerate().skip(1).find_map(|(i, a)| {
        let named = match a.split_once('=') {
            Some((f, id)) if flag(f) => id,
            _ if flag(a) => argv.get(i + 1)?,
            _ => return None,
        };
        // `gemini --resume latest` and `codex resume --last` name none.
        (!named.is_empty() && !named.starts_with('-') && named != "latest")
            .then(|| named.to_string())
    })
}

fn leaves(node: &Value, out: &mut Vec<String>) {
    if let Some(p) = node.get("pane").and_then(Value::as_str) {
        out.push(p.to_string());
    }
    for c in crate::herdr::list(node, "children") {
        leaves(c, out);
    }
}

/// What the plan depends on besides the snapshot. It is looked at again before anything is made,
/// since the question may have been open for a while.
struct World {
    here: Here,
    /// The herdr of the snapshot as it is now, when it was asked again.
    own: Option<Herd>,
    /// The other running sessions of herdr (all, when the snapshot is from a file), or why they are
    /// not known.
    others: std::result::Result<Vec<Herd>, String>,
    /// What is in front in panes of herdr.
    fronts: HashMap<String, Front>,
}

struct Opts<'a> {
    /// The snapshot is of a herdr that runs now, not from a file.
    live: bool,
    run: bool,
    new: bool,
    /// [`ORIGIN`], with the session of herdr if it has a name.
    origin: String,
    /// The user's `resume_rule` for a program.
    rule: &'a dyn Fn(&str) -> Option<Vec<String>>,
    is_folder: &'a dyn Fn(&str) -> bool,
    /// The folder itself, without links on the way to it.
    real: &'a dyn Fn(&str) -> PathBuf,
}

impl Opts<'_> {
    /// Whether these are one folder. A shell names it as it was typed, the system without links, and
    /// herdr passes on both.
    fn same(&self, a: Option<&str>, b: Option<&str>) -> bool {
        a == b
            || a.zip(b)
                .is_some_and(|(a, b)| (self.real)(a) == (self.real)(b))
    }
}

/// The panes that are to be made: those of the chosen workspaces that are not here yet.
fn fresh(o: &Opts, here: &Here, herd: &Herd, chosen: &HashSet<String>) -> HashSet<String> {
    let mut out = HashSet::new();
    for s in herd.spaces.iter().filter(|s| chosen.contains(&s.id)) {
        let known = here.of(o, s);
        out.extend(
            s.tabs
                .iter()
                .flat_map(|t| &t.panes)
                .filter(|p| o.new || !known.contains_key(p.id.as_str()))
                .map(|p| p.id.clone()),
        );
    }
    out
}

/// Looks around. `starts`: the panes that are about to start; then only these are looked at, but as
/// they are now.
fn look(
    o: &Opts,
    asked: &Herdr,
    herd: &Herd,
    chosen: &HashSet<String>,
    starts: Option<&HashSet<String>>,
    conn: Option<&mut Conn>,
) -> Result<World> {
    let state = match conn {
        Some(c) => c.call("state.get", json!({}))?,
        None => Value::Null,
    };
    let here = Here::read(&state, &o.origin);
    let fresh = fresh(o, &here, herd, chosen);
    let ids = starts.unwrap_or(&fresh);
    let panes: Vec<&Pane> = herd.panes().filter(|p| ids.contains(&p.id)).collect();
    let mut w = World {
        here,
        own: None,
        others: Ok(Vec::new()),
        fronts: HashMap::new(),
    };
    // A file is enough as long as nothing is to start.
    if (o.live || o.run) && panes.iter().any(|p| agent_of(p).is_some()) {
        w.others = asked.running(!o.live).map_err(|t| t.to_string());
        if o.live && starts.is_some() {
            let v = asked.snapshot().ok();
            w.own = v.and_then(|v| Herd::read(&v, &mut |_| None).ok());
        }
    }
    let until = Instant::now() + FRONT_WAIT;
    for p in panes.iter().filter(|p| o.live && p.agent.is_none()) {
        if Instant::now() < until {
            w.fronts.insert(p.id.clone(), asked.front(&p.id));
        }
    }
    Ok(w)
}

// ------------------------------------------------------------------ the plan

#[derive(Clone, Debug, PartialEq, Eq)]
enum Start {
    /// A shell, with nothing to start.
    Shell,
    /// The agent, with the pane.
    Now,
    /// The agent, when Enter is pressed.
    Waits(Why),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    /// It is at work in this pane of herdr.
    Runs(String),
    /// It has ended, and `--run` was not given.
    Ended,
    /// The same, from a file: whether it has ended was not asked.
    Saved,
    /// Something else is in front in its pane.
    Busy(String),
    /// This pane of Ladybird has the conversation.
    Here(String),
    /// Another pane of this import has it.
    Twice(String),
    /// herdr runs, but the snapshot is from a file and may be old.
    HerdrRuns,
    /// It could not be found out, because …
    Unsure(String),
    /// Its folder is gone.
    Gone,
}

struct Plan {
    spaces: Vec<SpacePlan>,
}

struct SpacePlan {
    id: String,
    name: String,
    to: To,
    tabs: Vec<TabPlan>,
    /// The index of the tab that was shown.
    active: usize,
    /// So many panes are here already.
    left_out: usize,
}

enum To {
    /// A new session of this name.
    New(String),
    /// The one it was imported to before.
    Old { id: String, name: String },
}

struct TabPlan {
    id: String,
    number: u64,
    title: Option<String>,
    tree: Tree,
    panes: Vec<PanePlan>,
    active: Option<String>,
    zoomed: bool,
    /// herdr said how it is divided.
    divided: bool,
    /// Its other panes are here already.
    rest: bool,
}

struct PanePlan {
    id: String,
    /// Its name in herdr, and the one it gets here.
    name: Option<String>,
    label: Option<String>,
    folder: Option<String>,
    gone: bool,
    agent: Option<String>,
    /// The end of the id of its conversation ([`tail`]).
    talk: Option<String>,
    go: Option<Go>,
    start: Start,
    /// What runs in it in herdr and is not moved.
    program: Option<String>,
}

impl Plan {
    fn tabs(&self) -> impl Iterator<Item = &TabPlan> {
        self.spaces.iter().flat_map(|s| &s.tabs)
    }

    fn panes(&self) -> impl Iterator<Item = &PanePlan> {
        self.tabs().flat_map(|t| &t.panes)
    }

    fn is_empty(&self) -> bool {
        self.panes().next().is_none()
    }
}

/// A name that is not taken yet, like the server's own (`api`, `api-2`).
fn free_name(name: &str, taken: &mut HashSet<String>, reserved: &dyn Fn(&str) -> bool) -> String {
    let mut out = name.to_string();
    let mut n = 2;
    while reserved(&out) || taken.contains(&out) {
        out = format!("{name}-{n}");
        n += 1;
    }
    taken.insert(out.clone());
    out
}

/// `s3`: a session of that name could not be told from the one with that id.
fn like_session_id(name: &str) -> bool {
    name.strip_prefix('s')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn plan(o: &Opts, w: &World, herd: &Herd, chosen: &HashSet<String>) -> Plan {
    let fresh = fresh(o, &w.here, herd, chosen);
    let mut labels = w.here.labels.clone();
    let mut names: HashSet<String> = w.here.sessions.iter().map(|(_, n)| n.clone()).collect();
    let mut talks: HashMap<Talk, String> = HashMap::new();
    let mut spaces = Vec::new();
    for s in herd.spaces.iter().filter(|s| chosen.contains(&s.id)) {
        let mut tabs = Vec::new();
        let mut active = 0;
        for t in &s.tabs {
            let Some(tree) = t.tree.only(&|id| fresh.contains(id)) else {
                continue;
            };
            if s.active.as_deref() == Some(t.id.as_str()) {
                active = tabs.len();
            }
            let panes: Vec<PanePlan> = t
                .panes
                .iter()
                .filter(|p| fresh.contains(&p.id))
                .map(|p| {
                    let mut p = pane_plan(o, w, herd, p, &mut labels);
                    one_each(&mut p, herd, &mut talks);
                    p
                })
                .collect();
            tabs.push(TabPlan {
                id: t.id.clone(),
                number: t.number,
                title: t.name.clone(),
                tree,
                rest: panes.len() < t.panes.len(),
                active: t.active.clone().filter(|a| fresh.contains(a)),
                zoomed: t.zoomed,
                divided: t.divided,
                panes,
            });
        }
        let known = w.here.of(o, s);
        let old = (!o.new).then(|| home_of(&known, &w.here)).flatten();
        let to = match old {
            Some((id, name)) => To::Old { id, name },
            None => To::New(free_name(&s.name, &mut names, &like_session_id)),
        };
        let all = s.tabs.iter().map(|t| t.panes.len()).sum::<usize>();
        spaces.push(SpacePlan {
            id: s.id.clone(),
            name: s.name.clone(),
            to,
            left_out: all - tabs.iter().map(|t| t.panes.len()).sum::<usize>(),
            tabs,
            active,
        });
    }
    Plan { spaces }
}

/// The session that has most of the panes imported from a workspace.
fn home_of(known: &HashMap<&str, &HerePane>, here: &Here) -> Option<(String, String)> {
    let count = |id: &str| known.values().filter(|h| h.session == id).count();
    here.sessions
        .iter()
        .filter(|(id, _)| count(id) > 0)
        .max_by_key(|(id, _)| count(id))
        .cloned()
}

fn pane_plan(o: &Opts, w: &World, herd: &Herd, p: &Pane, labels: &mut HashSet<String>) -> PanePlan {
    let folder = folder_of(p).map(String::from);
    let gone = folder.as_deref().is_some_and(|f| !(o.is_folder)(f));
    let agent = agent_of(p).map(String::from);
    let go = agent.as_deref().and_then(|a| {
        let folder = folder.as_deref().filter(|_| !gone);
        go(
            o,
            p,
            a,
            folder.is_some_and(|f| last_is_its(o, w, herd, a, f)),
        )
    });
    let start = match &go {
        Some(go) => start(o, w, herd, p, go, gone),
        None => Start::Shell,
    };
    PanePlan {
        id: p.id.clone(),
        name: p.name.clone(),
        // A name like p3 is the id of a pane here.
        label: p
            .name
            .as_deref()
            .filter(|n| pane_number(n).is_none())
            .map(|n| free_name(n, labels, &|n| pane_number(n).is_some())),
        folder,
        gone,
        agent,
        talk: talk_of(p).map(|t| tail(&t.value)),
        go,
        start,
        program: match w.fronts.get(&p.id) {
            Some(Front::Program(n)) if p.agent.is_none() => Some(n.clone()),
            _ => None,
        },
    }
}

/// How to go on with this agent. `last`: the last conversation of the folder can be meant.
fn go(o: &Opts, p: &Pane, agent: &str, last: bool) -> Option<Go> {
    let k = AGENTS.iter().find(|k| k.name == agent)?;
    if let Some(t) = talk_of(p) {
        return Some(Go {
            argv: argv(k.program, k.this, &t.value),
            opens: Opens::This,
        });
    }
    let rule = (o.rule)(k.program).filter(|r| !r.is_empty());
    let built_in = (!k.last.is_empty()).then(|| argv(k.program, k.last, ""));
    let (argv, opens) = match rule.or(built_in) {
        Some(argv) if argv.len() > 1 && last => (argv, Opens::Last),
        Some(argv) if argv.len() == 1 => (argv, Opens::New),
        _ => (vec![k.program.to_string()], Opens::New),
    };
    Some(Go { argv, opens })
}

/// Whether the last conversation of an agent in a folder can only be that of the one pane there.
/// With a second pane of the same agent it could be the other one's, now or as soon as that one is
/// started, and two would go on with it.
fn last_is_its(o: &Opts, w: &World, herd: &Herd, agent: &str, folder: &str) -> bool {
    let there = |p: &&Pane| agent_of(p) == Some(agent) && o.same(folder_of(p), Some(folder));
    // For a file these are the same panes again.
    let others = w.others.iter().flatten().filter(|_| o.live);
    let mut here = w.here.panes.iter();
    herd.panes().filter(there).count() == 1
        && !others.flat_map(Herd::panes).any(|p| there(&p))
        && !here.any(|h| h.may_run(agent) && o.same(Some(&h.folder), Some(folder)))
}

/// Whether the agent of this pane starts with it. Whatever is not known to have ended waits.
fn start(o: &Opts, w: &World, herd: &Herd, p: &Pane, go: &Go, gone: bool) -> Start {
    match reason_to_wait(o, w, herd, p, go, gone) {
        Some(why) => Start::Waits(why),
        None => Start::Now,
    }
}

fn reason_to_wait(o: &Opts, w: &World, herd: &Herd, p: &Pane, go: &Go, gone: bool) -> Option<Why> {
    if gone {
        return Some(Why::Gone);
    }
    if o.live && p.agent.is_some() {
        return Some(Why::Runs(p.id.clone()));
    }
    // A new conversation is in nobody's way.
    if go.opens != Opens::New {
        let own = w.own.as_ref().unwrap_or(herd);
        let mut at_work = std::iter::once(own)
            .chain(w.others.iter().flatten())
            .flat_map(Herd::panes)
            .filter(|q| o.live && q.agent.as_deref() == agent_of(p));
        if let Some(q) = at_work.find(|q| match (talk_of(p), talk_of(q)) {
            (Some(a), Some(b)) => a == b,
            // Not known, so it may be the same.
            _ => o.same(folder_of(q), folder_of(p)),
        }) {
            return Some(Why::Runs(q.id.clone()));
        }
        if let Some(h) = w.here.panes.iter().find(|h| h.may_have(o, p)) {
            return Some(Why::Here(h.id.clone()));
        }
    }
    if !o.run {
        return Some(if o.live { Why::Ended } else { Why::Saved });
    }
    match &w.others {
        Err(e) => return Some(Why::Unsure(e.clone())),
        Ok(all) if !o.live && !all.is_empty() => return Some(Why::HerdrRuns),
        Ok(_) => {}
    }
    if !o.live {
        return None;
    }
    match w.fronts.get(&p.id) {
        Some(Front::Shell) => None,
        Some(Front::Program(n)) => Some(Why::Busy(n.clone())),
        _ => Some(Why::Unsure(
            "herdr does not say what runs in its pane".into(),
        )),
    }
}

/// Two panes of herdr with one conversation: the first keeps it, the other one waits.
fn one_each(p: &mut PanePlan, herd: &Herd, talks: &mut HashMap<Talk, String>) {
    let of = herd.panes().find(|q| q.id == p.id).and_then(talk_of);
    let Some(t) = of else { return };
    match talks.get(t) {
        Some(first) if !matches!(p.start, Start::Waits(Why::Runs(_) | Why::Gone)) => {
            p.start = Start::Waits(Why::Twice(first.clone()));
        }
        None if p.start != Start::Waits(Why::Gone) => {
            talks.insert(t.clone(), p.id.clone());
        }
        _ => {}
    }
}

// ------------------------------------------------------------------ in words

fn many(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// For the terminal: `~/code`, without characters that change how the rest is shown.
fn short(path: &str, home: Option<&Path>) -> String {
    let short = home
        .filter(|h| h.parent().is_some())
        .and_then(|h| Path::new(path).strip_prefix(h).ok())
        .map(|rest| match rest.to_string_lossy() {
            r if r.is_empty() => "~".to_string(),
            r => format!("~/{r}"),
        });
    text::clean(&short.unwrap_or_else(|| path.to_string()))
}

/// Where the panes of a tab are, in words, with their shares of its width and height.
fn places(tree: &Tree) -> HashMap<String, (String, f64, f64)> {
    fn walk(t: &Tree, at: &str, w: f64, h: f64, out: &mut HashMap<String, (String, f64, f64)>) {
        match t {
            Tree::Pane(id) => {
                out.insert(id.clone(), (at.to_string(), w, h));
            }
            Tree::Split { across, parts } => {
                for (i, (share, t)) in parts.iter().enumerate() {
                    let side = side(*across, i, parts.len());
                    let at = if at.is_empty() {
                        side
                    } else {
                        format!("{at} {side}")
                    };
                    let (w, h) = if *across {
                        (w * share, h)
                    } else {
                        (w, h * share)
                    };
                    walk(t, &at, w, h, out);
                }
            }
        }
    }
    let mut out = HashMap::new();
    walk(tree, "", 1.0, 1.0, &mut out);
    out
}

fn side(across: bool, i: usize, of: usize) -> String {
    match (across, of, i) {
        (true, 2 | 3, 0) => "left".into(),
        (false, 2 | 3, 0) => "top".into(),
        (_, 3, 1) => "middle".into(),
        (true, 2 | 3, _) => "right".into(),
        (false, 2 | 3, _) => "bottom".into(),
        (true, ..) => format!("column {}", i + 1),
        (false, ..) => format!("row {}", i + 1),
    }
}

fn percent(share: f64) -> String {
    format!("{}%", (share * 100.0).round())
}

impl TabPlan {
    /// herdr calls a tab without a name by its number.
    fn called(&self) -> String {
        match &self.title {
            Some(t) => t.clone(),
            None if self.number > 0 => format!("tab {}", self.number),
            None => format!("tab {}", self.id),
        }
    }
}

impl Why {
    /// Why the agent of this pane waits, after its name.
    fn words(&self, pane: &str) -> String {
        match self {
            Why::Runs(p) if p == pane => "runs in herdr".into(),
            Why::Runs(p) => format!("may be at work in {p} of herdr"),
            Why::Ended => "has ended in herdr".into(),
            Why::Saved => "was in herdr when the file was saved".into(),
            Why::Busy(n) => format!("may still run, because {n} is in its pane in herdr"),
            Why::Here(p) => format!("may be at work in {p} here"),
            Why::Twice(p) => format!("has the same conversation as {p}"),
            Why::HerdrRuns => "may still run, because herdr does".into(),
            Why::Unsure(e) => format!("may still run ({e})"),
            Why::Gone => "has lost its folder".into(),
        }
    }

    /// For programs that read `--json`.
    fn code(&self) -> &'static str {
        match self {
            Why::Runs(_) => "runs_in_herdr",
            Why::Ended => "ended",
            Why::Saved => "saved",
            Why::Busy(_) => "busy",
            Why::Here(_) => "here",
            Why::Twice(_) => "twice",
            Why::HerdrRuns => "herdr_runs",
            Why::Unsure(_) => "unsure",
            Why::Gone => "folder_gone",
        }
    }
}

impl PanePlan {
    /// `claude "review" in ~/code/api`
    fn what(&self, home: Option<&Path>) -> String {
        let mut s = self.agent.clone().unwrap_or_else(|| "shell".into());
        if let Some(l) = &self.label {
            let _ = write!(s, " \"{l}\"");
        }
        if let Some(f) = &self.folder {
            let _ = write!(s, " in {}", short(f, home));
        }
        s
    }

    /// What differs from herdr.
    fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        match (&self.name, &self.label) {
            (Some(n), None) => out.push(format!(
                "the name {n} is left out, panes here have such ids"
            )),
            (Some(n), Some(l)) if n != l => out.push(format!("the name {n} is taken here")),
            _ => {}
        }
        if self.folder.is_none() {
            out.push("herdr names no folder: your home folder".into());
        } else if self.gone {
            out.push("the folder is gone: your home folder".into());
        }
        match (&self.start, &self.agent) {
            (Start::Now, _) => out.push("starts here".into()),
            (Start::Waits(Why::Gone), Some(_)) => out.push("does not start".into()),
            (Start::Waits(why), Some(_)) => {
                out.push(format!("{}, waits here", why.words(&self.id)));
            }
            (Start::Shell, Some(a)) => {
                out.push(format!("how {a} goes on is not known here: a shell"));
            }
            (_, None) => {}
        }
        match self.go.as_ref().map(|g| g.opens) {
            Some(Opens::Last) => {
                out.push("herdr does not know the conversation: the last one of the folder".into());
            }
            Some(Opens::New) if !self.gone => {
                out.push("herdr does not know the conversation: a new one".into());
            }
            _ => {}
        }
        if let (Some(n), None) = (&self.program, &self.agent) {
            out.push(format!("{n} runs there and is not moved"));
        }
        out
    }

    /// Written into the pane itself, above its first prompt.
    fn letter(&self, space: &str) -> Option<String> {
        let from = format!("From herdr ({space}, {}): ", self.id);
        let mut s = String::new();
        let lost = self.folder.as_ref().filter(|_| self.gone);
        if let Some(f) = lost {
            let _ = writeln!(
                s,
                "The folder {} is gone, so this is your home folder.",
                text::clean(f)
            );
        }
        match (&self.agent, &self.go, &self.start) {
            (Some(a), Some(go), Start::Waits(why)) => {
                let _ = match why {
                    Why::Gone => writeln!(s, "{a} worked there."),
                    Why::Runs(p) if *p == self.id => writeln!(
                        s,
                        "{a} was at work there when this pane was made.\n\
                         End it there first: two at once would work on the same files."
                    ),
                    Why::Runs(_) | Why::Here(_) | Why::Twice(_) => writeln!(
                        s,
                        "{a} {}. Start only one of them:\n\
                         two at once would work on the same files.",
                        // Not its own pane.
                        why.words("")
                    ),
                    Why::Ended => writeln!(s, "{a} has ended there."),
                    _ => writeln!(
                        s,
                        "{a} {}. Make sure that it has ended:\n\
                         two at once would work on the same files.",
                        why.words(&self.id)
                    ),
                };
                let how = match go.opens {
                    Opens::This => "This goes on with its conversation",
                    Opens::Last => {
                        "herdr did not know its conversation. This goes on with the last one of the folder"
                    }
                    Opens::New => "herdr did not know its conversation. This starts a new one",
                };
                let enter = if *why == Why::Gone {
                    ""
                } else {
                    " (Enter is enough if it stands at the prompt)"
                };
                let _ = writeln!(s, "{how}{enter}:\n  {}", go.typed());
            }
            (Some(a), None, _) => {
                let _ = writeln!(
                    s,
                    "{a} was there. How it goes on with a conversation is not known here, so start it \
                     yourself."
                );
            }
            (None, ..) => {
                if let Some(n) = &self.program {
                    let _ = writeln!(
                        s,
                        "{n} was running there. A running program cannot be moved; start it again here."
                    );
                }
            }
            (Some(_), Some(_), _) => {}
        }
        (!s.is_empty()).then(|| from + &s)
    }
}

/// How many panes wait for this kind of reason.
fn waiting(plan: &Plan, of: impl Fn(&Why) -> bool) -> usize {
    plan.panes()
        .filter(|p| matches!(&p.start, Start::Waits(w) if of(w)))
        .count()
}

fn render(plan: &Plan, herd: &Herd, home: Option<&Path>, warnings: &[String]) -> String {
    let mut s = format!(
        "{}: {}, {}, {}\n",
        format!("herdr {}", herd.version).trim_end(),
        many(herd.spaces.len(), "workspace"),
        many(herd.spaces.iter().map(|s| s.tabs.len()).sum(), "tab"),
        many(herd.panes().count(), "pane")
    );
    for w in warnings {
        let _ = writeln!(s, "warning: {w}");
    }
    for space in &plan.spaces {
        s.push('\n');
        let (tabs, panes) = (
            many(space.tabs.len(), "tab"),
            many(space.tabs.iter().map(|t| t.panes.len()).sum(), "pane"),
        );
        let title = format!("{} ({})", space.name, space.id);
        match &space.to {
            To::New(name) => {
                let _ = write!(s, "{title} becomes a session: {tabs}, {panes}");
                if *name != space.name {
                    let _ = write!(s, " - called {name}, because the name is taken here");
                }
            }
            To::Old { id, name } => {
                let _ = write!(s, "{title} is here already as {name} ({id})");
                match (space.tabs.is_empty(), space.left_out) {
                    (true, n) => {
                        let _ = write!(s, ": nothing new, {} left out", many(n, "pane"));
                    }
                    (false, 0) => {
                        let _ = write!(s, ": {tabs}, {panes} more");
                    }
                    (false, n) => {
                        let _ = write!(s, ": {tabs}, {panes} more, {} left out", many(n, "pane"));
                    }
                }
            }
        }
        s.push('\n');
        for t in &space.tabs {
            let _ = write!(s, "  {}", t.called());
            if t.rest {
                s.push_str(" - its other panes are here already, so these get a tab of their own");
            }
            if !t.divided {
                s.push_str(" - herdr did not say how it is divided: side by side");
            }
            s.push('\n');
            let places = places(&t.tree);
            for p in &t.panes {
                s.push_str("    ");
                if let Some((at, w, h)) = places.get(&p.id).filter(|(at, ..)| !at.is_empty()) {
                    let _ = write!(s, "{at}, {} x {}: ", percent(*w), percent(*h));
                }
                s.push_str(&p.what(home));
                let notes = p.notes();
                if !notes.is_empty() {
                    let _ = write!(s, " - {}", notes.join("; "));
                }
                s.push('\n');
            }
        }
    }
    s
}

/// What to know before saying yes, once and not at every pane.
fn advice(plan: &Plan) -> String {
    if plan.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\nNothing in herdr is changed. Programs that run there cannot be moved: their panes open here \
         as shells.\n",
    );
    let waits = waiting(plan, |w| *w != Why::Gone);
    if waits > 0 {
        let _ = writeln!(
            s,
            "{} here for Enter, with the command typed in. Two at once on one conversation would \
             work on the same files, so end an agent in herdr before you start it here.",
            if waits == 1 {
                "1 agent waits".into()
            } else {
                format!("{waits} agents wait")
            }
        );
    }
    let ended = waiting(plan, |w| matches!(w, Why::Ended | Why::Saved));
    if ended > 0 {
        let _ = writeln!(
            s,
            "--run starts {} at once, if nothing works with {} conversation any more.",
            if ended == 1 {
                "1 of them".into()
            } else {
                format!("{ended} of them")
            },
            if ended == 1 { "its" } else { "their" }
        );
    }
    s
}

/// How to get herdr's keys, unless init.lua has them.
struct Keys {
    file: PathBuf,
    on: bool,
}

impl Keys {
    fn read(home: &Path) -> Keys {
        let file = home.join("init.lua");
        let on = std::fs::read(&file).is_ok_and(|b| {
            String::from_utf8_lossy(&b).lines().any(|l| {
                let l = l.trim_start();
                !l.starts_with("--") && l.contains(RECIPE)
            })
        });
        Keys { file, on }
    }

    fn json(&self) -> Value {
        json!({ "recipe": format!("recipes.{RECIPE}"), "line": RECIPE_LINE, "file": self.file, "on": self.on })
    }

    fn words(&self, user: Option<&Path>) -> String {
        let mut s = String::new();
        if !self.on {
            let _ = writeln!(
                s,
                "\nherdr's keys (ctrl+b, then c, v, h j k l and so on) are a recipe. Write this line into \
                 {}, then run `lb reload`:\n  {RECIPE_LINE}",
                short(&self.file.to_string_lossy(), user)
            );
        }
        s.push_str("What is different here: docs/moving-from-herdr.md\n");
        s
    }
}

// ------------------------------------------------------------------ for programs

fn plan_json(plan: &Plan, made: Option<&Made>) -> Value {
    let pane = |t: &TabPlan, p: &PanePlan| {
        let places = places(&t.tree);
        let (at, w, h) = places.get(&p.id).cloned().unwrap_or_default();
        let (start, why) = match &p.start {
            Start::Shell => ("shell", None),
            Start::Now => ("now", None),
            Start::Waits(why) => ("waits", Some(why)),
        };
        let mut v = json!({
            "id": p.id,
            "name": p.label,
            "folder": p.folder,
            "folder_gone": p.gone,
            "agent": p.agent,
            "command": p.go.as_ref().map(|g| &g.argv),
            "opens": p.go.as_ref().map(|g| match g.opens {
                Opens::This => "this",
                Opens::Last => "last",
                Opens::New => "new",
            }),
            "start": start,
            "why": why.map(Why::code),
            "program": p.program,
            "place": at,
            "width": w,
            "height": h,
            "notes": p.notes(),
        });
        if let Some(m) = made {
            v["pane"] = json!(m.panes.get(&p.id));
            v["typed"] = json!(m.typed.contains(&p.id));
        }
        v
    };
    let spaces: Vec<Value> = plan
        .spaces
        .iter()
        .map(|s| {
            let (action, name, old) = match &s.to {
                To::New(name) => ("new", name, None),
                To::Old { id, name } if s.tabs.is_empty() => ("none", name, Some(id)),
                To::Old { id, name } => ("add", name, Some(id)),
            };
            let tabs: Vec<Value> = s
                .tabs
                .iter()
                .map(|t| {
                    json!({
                        "id": t.id,
                        "title": t.title,
                        "divided": t.divided,
                        "layout": node(&t.tree),
                        "panes": t.panes.iter().map(|p| pane(t, p)).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "id": s.id,
                "name": s.name,
                "action": action,
                "session_name": name,
                "session": made.and_then(|m| m.sessions.get(&s.id)).or(old),
                "tabs": tabs,
                "left_out": s.left_out,
            })
        })
        .collect();
    json!(spaces)
}

// ------------------------------------------------------------------ making it

fn node(t: &Tree) -> Value {
    match t {
        Tree::Pane(p) => json!({ "pane": p }),
        Tree::Split { across, parts } => json!({
            "split": if *across { "row" } else { "column" },
            "ratios": parts.iter().map(|(share, _)| share).collect::<Vec<_>>(),
            "children": parts.iter().map(|(_, t)| node(t)).collect::<Vec<_>>(),
        }),
    }
}

/// The tabs in portions that one session document takes.
fn portions(tabs: &[TabPlan]) -> Vec<&[TabPlan]> {
    let mut out = Vec::new();
    let (mut from, mut panes) = (0, 0);
    for (i, t) in tabs.iter().enumerate() {
        if i - from == MAX_TABS || (i > from && panes + t.panes.len() > MAX_PANES) {
            out.push(&tabs[from..i]);
            (from, panes) = (i, 0);
        }
        panes += t.panes.len();
    }
    if from < tabs.len() {
        out.push(&tabs[from..]);
    }
    out
}

/// A session document (docs/mcp.md) for `session.import`.
fn document(
    o: &Opts,
    s: &SpacePlan,
    tabs: &[TabPlan],
    active: usize,
    home: Option<&Path>,
) -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut panes = serde_json::Map::new();
    for p in tabs.iter().flat_map(|t| &t.panes) {
        let runs = p.go.as_ref().filter(|_| p.start == Start::Now);
        let folder = match &p.folder {
            Some(f) if !p.gone => Some(f.clone()),
            _ => home.map(|h| h.to_string_lossy().into_owned()),
        };
        let mut v = json!({
            "label": p.label,
            "cwd": folder,
            "shell": runs.is_none(),
            "lineage": { "parent": mark(p), "origin": o.origin, "label": s.name, "forked_at": now },
        });
        if let Some(go) = runs {
            v["command"] = json!(go.argv);
            // After a restart as well: the server's own rule would open the last conversation of the
            // folder, in every pane that has this agent there.
            v["resume"] = json!(go.argv);
        } else if let Some(l) = p.letter(&s.name) {
            let l = l.trim_end().replace('\n', "\r\n");
            v["scrollback_b64"] = json!(base64::engine::general_purpose::STANDARD.encode(l));
        }
        panes.insert(p.id.clone(), v);
    }
    let tabs: Vec<Value> = tabs
        .iter()
        .map(|t| {
            json!({
                "title": t.title,
                "layout": node(&t.tree),
                "active_pane": t.active,
                "zoomed": t.active.as_ref().filter(|_| t.zoomed),
            })
        })
        .collect();
    json!({
        "format": "ladybird.session",
        "version": 1,
        "origin": { "hostname": "herdr", "version": lb_proto::VERSION },
        "session": { "name": s.name, "active_tab": active, "tabs": tabs },
        "panes": panes,
    })
}

/// What came of it, by the ids of herdr.
#[derive(Default)]
struct Made {
    sessions: HashMap<String, String>,
    tabs: HashMap<String, String>,
    panes: HashMap<String, String>,
    /// The panes at whose prompt the command stands.
    typed: HashSet<String>,
    /// `(pane, what went wrong)`
    failed: Vec<(String, String)>,
}

fn make(conn: &mut Conn, o: &Opts, plan: &Plan, home: Option<&Path>) -> Made {
    let mut made = Made::default();
    for s in &plan.spaces {
        let mut into = match &s.to {
            To::Old { id, .. } => Some(id.clone()),
            To::New(_) => None,
        };
        let mut before = 0;
        for tabs in portions(&s.tabs) {
            let doc = document(o, s, tabs, s.active.saturating_sub(before), home);
            before += tabs.len();
            let panes = || tabs.iter().flat_map(|t| &t.panes);
            let mut p = json!({ "doc": doc, "run": panes().any(|p| p.start == Start::Now) });
            match (&into, &s.to) {
                (Some(id), _) => p["into"] = json!(id),
                (None, To::New(name)) => p["name"] = json!(name),
                (None, To::Old { .. }) => {}
            }
            let r = match conn.call("session.import", p) {
                Ok(r) => r,
                Err(e) => {
                    let e = line(&e.to_string(), 300);
                    made.failed
                        .extend(panes().map(|p| (p.id.clone(), e.clone())));
                    continue;
                }
            };
            for f in crate::herdr::list(&r, "failed") {
                let why = line(str_of(f, "error"), 300);
                made.failed.push((str_of(f, "pane").to_string(), why));
            }
            for (old, new) in r["panes"].as_object().into_iter().flatten() {
                if let Some(new) = new.as_str()
                    && !made.failed.iter().any(|(p, _)| p == old)
                {
                    made.panes.insert(old.clone(), new.to_string());
                }
            }
            // A tab or a session of which no pane could be made is not there.
            for v in crate::herdr::list(&r["session"], "tabs") {
                let mut inside = Vec::new();
                leaves(&v["layout"], &mut inside);
                let is_it =
                    |p: &PanePlan| made.panes.get(&p.id).is_some_and(|p| inside.contains(p));
                if let Some(t) = tabs.iter().find(|t| t.panes.iter().any(is_it)) {
                    made.tabs.insert(t.id.clone(), str_of(v, "id").to_string());
                }
            }
            if let Some(id) = r["session"]["id"].as_str() {
                made.sessions.insert(s.id.clone(), id.to_string());
                into = Some(id.to_string());
            }
        }
    }
    made
}

/// The tab that is shown in herdr is shown here as well. A session that was here before keeps its own.
fn focus(conn: &mut Conn, plan: &Plan, herd: &Herd, made: &Made) {
    let new = |s: &&SpacePlan| matches!(s.to, To::New(_)) && made.sessions.contains_key(&s.id);
    let shown = |s: &SpacePlan| s.tabs.get(s.active).and_then(|t| made.tabs.get(&t.id));
    let is_front = |s: &&SpacePlan| {
        let front = herd.focus.as_deref();
        front.is_some() && s.tabs.iter().any(|t| Some(t.id.as_str()) == front)
    };
    let mut order: Vec<&SpacePlan> = plan.spaces.iter().filter(new).collect();
    // The last one stays: that of herdr, else the first.
    order.reverse();
    if let Some(i) = order.iter().position(is_front) {
        let front = order.remove(i);
        order.push(front);
    }
    for t in order.into_iter().filter_map(shown) {
        // Nothing is lost without it.
        let _ = conn.call("tab.focus", json!({ "tab": t }));
    }
}

/// A pane that waits for its prompt.
struct Waiting {
    id: String,
    pane: String,
    command: String,
    /// Since when the prompt is there.
    prompt: Option<Instant>,
}

/// Whether the shell has written something: its prompt, since that is marked already.
fn drawn(conn: &mut Conn, pane: &str) -> bool {
    let r = conn.call("pane.capture", json!({ "target": pane }));
    r.is_ok_and(|r| {
        let below = str_of(&r, "text").rsplit(IMPORTED).next();
        below.is_some_and(|s| !s.trim().is_empty())
    })
}

/// Types the commands of the waiting panes at their prompts, without Enter, and looks whether the
/// programs that were started are still there.
fn type_in(conn: &mut Conn, plan: &Plan, made: &mut Made, say: &mut dyn FnMut(&str)) {
    let mut waiting: Vec<Waiting> = Vec::new();
    let mut started: Vec<(String, String)> = Vec::new();
    for p in plan.panes() {
        let (Some(pane), Some(go)) = (made.panes.get(&p.id).cloned(), &p.go) else {
            continue;
        };
        match &p.start {
            Start::Waits(why) if *why != Why::Gone => waiting.push(Waiting {
                id: p.id.clone(),
                pane,
                command: go.typed(),
                prompt: None,
            }),
            Start::Now => started.push((p.id.clone(), pane)),
            _ => {}
        }
    }
    let from = Instant::now();
    let mut told = false;
    while (!waiting.is_empty() && from.elapsed() < PROMPT_WAIT)
        || (!started.is_empty() && from.elapsed() < START_WATCH)
    {
        if !told && !waiting.is_empty() && from.elapsed() > PROMPT_SILENCE {
            told = true;
            say(&format!(
                "waiting for the prompt in {}",
                many(waiting.len(), "pane")
            ));
        }
        let Ok(r) = conn.call("attention.list", json!({})) else {
            return;
        };
        let rows = crate::herdr::list(&r, "panes");
        let row = |pane: &str| rows.iter().find(|r| str_of(r, "pane") == pane);
        waiting.retain_mut(|w| {
            let Some(r) = row(&w.pane).filter(|r| r["exit_code"].is_null()) else {
                return false;
            };
            if str_of(&r["attention"], "need") != "prompt" {
                w.prompt = None;
                return true;
            }
            let since = *w.prompt.get_or_insert_with(Instant::now);
            if since.elapsed() < PROMPT_DRAWN && !drawn(conn, &w.pane) {
                return true;
            }
            let p = json!({ "target": w.pane, "data": w.command });
            if conn.call("pane.input", p).is_ok() {
                made.typed.insert(w.id.clone());
            }
            false
        });
        started.retain(|(id, pane)| {
            let code = match row(pane) {
                Some(r) if r["exit_code"].is_null() => return true,
                Some(r) => format!("ended at once with exit code {}", r["exit_code"]),
                None => "ended at once".to_string(),
            };
            made.failed.push((id.clone(), code));
            false
        });
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn report(plan: &Plan, made: &Made, late: &[String], home: Option<&Path>) -> String {
    let mut s = String::from("\n");
    for w in late {
        let _ = writeln!(s, "warning: {w}");
    }
    for space in &plan.spaces {
        let Some(id) = made.sessions.get(&space.id) else {
            continue;
        };
        let tabs = space.tabs.iter().filter(|t| made.tabs.contains_key(&t.id));
        let panes = space.tabs.iter().flat_map(|t| &t.panes);
        let (tabs, panes) = (
            many(tabs.count(), "tab"),
            many(
                panes.filter(|p| made.panes.contains_key(&p.id)).count(),
                "pane",
            ),
        );
        let _ = match &space.to {
            To::New(name) => writeln!(s, "made session {name} ({id}): {tabs}, {panes}"),
            To::Old { name, .. } => writeln!(s, "added to session {name} ({id}): {tabs}, {panes}"),
        };
    }
    let mut waits = String::new();
    let mut words = String::new();
    for p in plan.panes() {
        let Some(pane) = made.panes.get(&p.id) else {
            continue;
        };
        if let (Start::Waits(why), Some(_)) = (&p.start, &p.go)
            && *why != Why::Gone
        {
            let list = if made.typed.contains(&p.id) {
                &mut waits
            } else {
                &mut words
            };
            let _ = writeln!(list, "  {pane}  {} - {}", p.what(home), why.words(&p.id));
        }
    }
    if !waits.is_empty() {
        let _ = write!(s, "Enter starts the agent in these panes:\n{waits}");
    }
    if !words.is_empty() {
        let _ = write!(
            s,
            "these panes showed no prompt in time; the command stands in their text:\n{words}"
        );
    }
    for (id, why) in &made.failed {
        let what = plan
            .panes()
            .find(|p| p.id == *id)
            .map_or_else(String::new, |p| format!(" {}", p.what(home)));
        let _ = writeln!(s, "missing: {id}{what}: {why}");
    }
    s
}

// ------------------------------------------------------------------ the command

fn herdr(ctx: &Ctx, a: &HerdrArgs) -> Result<i32> {
    if ctx.remote().is_some() {
        bail!(
            "herdr's folders and agents are on the computer it runs on, and the sessions have to be made \
             there too; run `lb import herdr` on that computer, without --server"
        );
    }
    if a.from.as_deref() == Some(Path::new("-")) && !a.yes && !a.dry_run {
        bail!("stdin has the snapshot, so nobody can answer there; pass --yes or --dry-run");
    }
    let asked = Herdr::new(a.session.clone())?;
    let herd = read(a, &asked)?;
    let chosen = choose(&herd, &a.workspace)?;
    let home = ctx.home()?;
    let user = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let user = user.as_deref();
    let (cfg, _) = lb_config::Config::load(&home);
    // The same few folders are compared over and over.
    let known = RefCell::new(HashMap::new());
    let real = |f: &str| -> PathBuf {
        let mut known = known.borrow_mut();
        let find = || std::fs::canonicalize(f).unwrap_or_else(|_| f.into());
        known.entry(f.to_string()).or_insert_with(find).clone()
    };
    let o = Opts {
        live: a.from.is_none(),
        run: a.run,
        new: a.new,
        origin: match asked.session() {
            Some(s) => format!("{ORIGIN}/{s}"),
            None => ORIGIN.to_string(),
        },
        rule: &|program| cfg.resume_for(&[program.to_string()]),
        is_folder: &|f| Path::new(f).is_dir(),
        real: &real,
    };
    let empty = herd.spaces.is_empty();
    let mut conn = if a.dry_run || empty {
        ctx.connect_existing()?
    } else {
        Some(ctx.connect()?)
    };
    let mut warnings = herd.notes.clone();
    if herd.protocol != PROTOCOL {
        warnings.push(format!(
            "this herdr speaks protocol {}, and {PROTOCOL} is known here: compare the list with herdr",
            herd.protocol
        ));
    }
    if conn.is_none() && !empty {
        warnings.push(
            "ladybirdd is not running, so what was imported before is not left out in this list"
                .into(),
        );
    }
    let world = look(&o, &asked, &herd, &chosen, None, conn.as_mut())?;
    let mut plan = plan(&o, &world, &herd, &chosen);
    if let Some(c) = conn.as_mut() {
        knows_into(c, &plan)?;
    }
    let keys = Keys::read(&home);
    let json = |plan: &Plan, made: Option<&Made>, warnings: &[String]| {
        let failed = made.map_or(&[][..], |m| &m.failed);
        json!({
            "herdr": {
                "version": herd.version,
                "protocol": herd.protocol,
                "session": asked.session(),
                "from": a.from,
            },
            "dry_run": a.dry_run,
            "made": made.is_some(),
            "workspaces": plan_json(plan, made),
            "warnings": warnings,
            "failed": failed.iter().map(|(p, e)| json!({ "id": p, "error": e })).collect::<Vec<_>>(),
            "keys": keys.json(),
        })
    };
    let shown = render(&plan, &herd, user, &warnings) + &advice(&plan);
    if a.dry_run || plan.is_empty() {
        ctx.out(&json(&plan, None, &warnings), || {
            let end = match (plan.is_empty(), empty) {
                (true, true) => "herdr has no workspaces, so there is nothing to import\n".into(),
                (true, false) => "\neverything is here already; --new makes it once more\n".into(),
                (false, _) => format!("{}\nnothing was made (--dry-run)\n", keys.words(user)),
            };
            format!("{shown}{end}")
        })?;
        return Ok(0);
    }
    let stdin = std::io::stdin();
    let mut ask = Prompter {
        yes: a.yes,
        input: Box::new(stdin.lock()),
        // With --json stdout is one document.
        out: if ctx.json_mode() {
            Box::new(std::io::stderr())
        } else {
            Box::new(std::io::stdout())
        },
    };
    ask.say(&text::only_colours(&shown));
    if !ask.confirm("Make this in Ladybird?", true) {
        ask.say("nothing was made; --yes makes it without asking");
        if ctx.json_mode() {
            ctx.out(&json(&plan, None, &warnings), String::new)?;
        }
        return Ok(1);
    }
    let conn = conn
        .as_mut()
        .ok_or_else(|| anyhow!("ladybirdd is gone; try again"))?;
    let starts = plan.panes().filter(|p| p.start == Start::Now);
    let starts = starts.map(|p| p.id.clone()).collect();
    let now = look(&o, &asked, &herd, &chosen, Some(&starts), Some(conn))?;
    let late = still(&o, &now, &herd, &chosen, &mut plan)?;
    let mut made = make(conn, &o, &plan, user);
    focus(conn, &plan, &herd, &made);
    type_in(conn, &plan, &mut made, &mut |s| ask.say(s));
    warnings.extend(late.iter().cloned());
    ctx.out(&json(&plan, Some(&made), &warnings), || {
        report(&plan, &made, &late, user) + &keys.words(user)
    })?;
    Ok(i32::from(!made.failed.is_empty()))
}

/// Before anything is made: is it as it was when the plan was shown? What would have started and may
/// be at work again waits; this says which. What was imported meanwhile is not made twice.
fn still(
    o: &Opts,
    now: &World,
    herd: &Herd,
    chosen: &HashSet<String>,
    plan: &mut Plan,
) -> Result<Vec<String>> {
    let fresh = fresh(o, &now.here, herd, chosen);
    let mut out = Vec::new();
    for p in plan
        .spaces
        .iter_mut()
        .flat_map(|s| &mut s.tabs)
        .flat_map(|t| &mut t.panes)
    {
        if !fresh.contains(&p.id) {
            bail!(
                "{} was imported by something else meanwhile, so nothing was made; try again to see what \
                 is left",
                p.id
            );
        }
        let (Start::Now, Some(go)) = (&p.start, &p.go) else {
            continue;
        };
        let Some(pane) = herd.panes().find(|q| q.id == p.id) else {
            continue;
        };
        p.gone = p.folder.as_deref().is_some_and(|f| !(o.is_folder)(f));
        if let Start::Waits(why) = start(o, now, herd, pane, go, p.gone) {
            let agent = p.agent.as_deref().unwrap_or("the agent");
            let so = if why == Why::Gone {
                "does not start"
            } else {
                "waits"
            };
            out.push(format!(
                "{agent} ({}) {}, so it {so}",
                p.id,
                why.words(&p.id)
            ));
            p.start = Start::Waits(why);
        }
    }
    Ok(out)
}

/// A server from before this lb would make a new session instead of adding to one.
fn knows_into(conn: &mut Conn, plan: &Plan) -> Result<()> {
    let adds = |s: &SpacePlan| {
        (matches!(s.to, To::Old { .. }) && !s.tabs.is_empty()) || portions(&s.tabs).len() > 1
    };
    if !plan.spaces.iter().any(adds) {
        return Ok(());
    }
    let r = conn.call("api.list", json!({}))?;
    let knows = crate::herdr::list(&r, "methods")
        .iter()
        .any(|m| str_of(m, "name") == "session.import" && m["params"].get("into?").is_some());
    if !knows {
        bail!(
            "the running server is Ladybird {}, which cannot add to a session. Restart it to upgrade: lb \
             kill-server, then any lb command (sessions are kept; running programs are stopped)",
            conn.server_version().unwrap_or_else(|| "?".into())
        );
    }
    Ok(())
}

fn read(a: &HerdrArgs, asked: &Herdr) -> Result<Herd> {
    let Some(file) = &a.from else {
        let v = asked
            .snapshot()
            .map_err(|t| no_answer(&t, a.session.as_deref()))?;
        return Herd::read(&v, &mut |pane| asked.layout(pane));
    };
    let bytes = crate::tree::read_capped(file, MAX_BYTES)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| {
        anyhow!(
            "{} is no snapshot of herdr ({e}); make one with `herdr api snapshot > FILE`, then try again",
            file.display()
        )
    })?;
    Herd::read(&v, &mut |_| None)
}

fn no_answer(t: &Trouble, session: Option<&str>) -> anyhow::Error {
    match (t, session) {
        (Trouble::Missing, _) => anyhow!(
            "there is no `herdr` on the PATH; pass --from FILE with a snapshot from the computer it is on \
             (`herdr api snapshot > FILE`)"
        ),
        (Trouble::Off(_), Some(s)) => anyhow!(
            "herdr's session {s} is not running, and only a running one says what it has; `herdr session \
             list` shows them. Start it, then try again"
        ),
        (Trouble::Off(_), None) => anyhow!(
            "herdr is not running, and only a running one says what it has. Start it, then try again; or \
             pass --from FILE with a snapshot from before"
        ),
        (Trouble::Other(said), _) => anyhow!("{said}; see `herdr status`, then try again"),
    }
}

/// The ids of the workspaces that are meant.
fn choose(herd: &Herd, wanted: &[String]) -> Result<HashSet<String>> {
    if wanted.is_empty() {
        return Ok(herd.spaces.iter().map(|s| s.id.clone()).collect());
    }
    let mut out = HashSet::new();
    for w in wanted {
        let found: Vec<&Space> = match herd.spaces.iter().find(|s| s.id == *w) {
            Some(s) => vec![s],
            None => herd.spaces.iter().filter(|s| s.name == *w).collect(),
        };
        if found.is_empty() {
            let all: Vec<String> = herd
                .spaces
                .iter()
                .map(|s| format!("{} ({})", s.name, s.id))
                .collect();
            bail!(
                "herdr has no workspace {:?}; name one: {}",
                line(w, 128),
                if all.is_empty() {
                    "there are none".to_string()
                } else {
                    all.join(", ")
                }
            );
        }
        out.extend(found.iter().map(|s| s.id.clone()));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
