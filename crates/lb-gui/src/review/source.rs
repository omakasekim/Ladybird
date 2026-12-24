//! Where the review overlay gets its data and who carries out what it decides.
//!
//! - **This machine:** `lb review` and `lb agent finish`, run off the UI thread (the GUI never
//!   runs git itself).
//! - **A fleet on a remote server** (docs/fleet.md): `fleet.compare`, `fleet.diff`, `fleet.pick` and
//!   `fleet.clean` over the connection that is open anyway. The view only queues requests
//!   ([`ReviewView::take_requests`]); app/fleet.rs sends them and brings the answers back. Nothing
//!   that such a server says is trusted: names are cleaned before they are shown, paths are never
//!   opened here, and a message to an agent only ever goes to a pane of the same server.

use super::diff::{self, Diff, Limits, clean};
use super::{CONTEXT, Confirm, Done, ReviewView, Worktree, json_error};
use crate::i18n::{self, K};
use crate::model::ServerId;
use serde::Deserialize;
use serde_json::{Value, json};

/// Most of a diff asked for from another machine: it shares the connection with the terminals.
pub const REMOTE_BYTES: u64 = 2 * 1024 * 1024;
/// Attempts listed; a fleet has at most 16.
const MAX_ATTEMPTS: usize = 64;

/// A fleet on another server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub server: ServerId,
    /// What the server is called on screen.
    pub name: String,
    pub fleet: String,
}

/// A request for the app to send. The answer comes back with the same `id`.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: u64,
    pub server: ServerId,
    pub method: &'static str,
    pub params: Value,
}

/// One thing to find out or to do.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Job {
    List,
    Diff {
        generation: u64,
        name: String,
    },
    /// One file again, with other context (an index into [`CONTEXT`]).
    Context {
        generation: u64,
        name: String,
        file: usize,
        level: usize,
        paths: Vec<String>,
    },
    Finish {
        what: Confirm,
        name: String,
        /// `lb` arguments, on this machine.
        args: Vec<String>,
        /// Files to commit first.
        dirty: bool,
    },
}

impl Job {
    /// What `lb` is run with.
    fn args(&self) -> Vec<String> {
        let mut v: Vec<String> = vec!["--json".into(), "review".into()];
        match self {
            Job::List => v.push("--all".into()),
            Job::Diff { name, .. } => v.push(name.clone()),
            Job::Context {
                name, level, paths, ..
            } => {
                v.extend([
                    name.clone(),
                    "--context".into(),
                    CONTEXT[*level].to_string(),
                ]);
                v.extend(paths.iter().map(|p| format!("--file={p}")));
            }
            Job::Finish { args, .. } => return args.clone(),
        }
        v
    }

    /// What a remote server is asked. `None`: it is not something to ask it.
    fn call(&self, fleet: &str) -> Option<(&'static str, Value)> {
        Some(match self {
            Job::List => ("fleet.compare", json!({ "fleet": fleet })),
            Job::Diff { name, .. } => (
                "fleet.diff",
                json!({ "fleet": fleet, "attempt": name, "max_bytes": REMOTE_BYTES }),
            ),
            Job::Context {
                name, level, paths, ..
            } => (
                "fleet.diff",
                json!({
                    "fleet": fleet, "attempt": name, "files": paths,
                    "context": CONTEXT[*level], "max_bytes": REMOTE_BYTES,
                }),
            ),
            Job::Finish {
                what: Confirm::Approve,
                name,
                dirty,
                ..
            } => {
                let mut p = json!({ "fleet": fleet, "attempt": name, "merge": true });
                if *dirty {
                    p["commit"] = json!("");
                }
                ("fleet.pick", p)
            }
            Job::Finish {
                what: Confirm::Discard,
                name,
                ..
            } => (
                "fleet.clean",
                json!({ "fleet": fleet, "attempts": [name], "force": true }),
            ),
            Job::Finish {
                what: Confirm::Send { .. },
                ..
            } => return None,
        })
    }

    /// The outcome, from what `lb` printed.
    fn printed(self, r: Result<String, String>) -> Done {
        let r = r.map_err(|e| json_error(&e));
        match self {
            Job::List => Done::List(r.and_then(|s| super::parse_list(&s))),
            Job::Finish { what, name, .. } => Done::Finish {
                what,
                name,
                result: r.map(|_| None),
            },
            job => {
                let d = r.and_then(|s| {
                    let v = serde_json::from_str(&s).map_err(|e| format!("lb review: {e}"))?;
                    parse_diff(v)
                });
                job.read(d)
            }
        }
    }

    /// The outcome, from what a server answered.
    fn answered(self, r: Result<Value, String>) -> Done {
        match self {
            Job::List => Done::List(r.map(|v| attempts(&v))),
            Job::Finish { what, name, .. } => {
                let result = r.and_then(|v| finished(&what, &name, &v));
                Done::Finish { what, name, result }
            }
            job => job.read(r.and_then(parse_diff)),
        }
    }

    fn read(self, result: Result<Diff, String>) -> Done {
        match self {
            Job::Diff { generation, name } => Done::Diff {
                generation,
                name,
                result,
            },
            Job::Context {
                generation,
                file,
                level,
                ..
            } => Done::Context {
                generation,
                file,
                level,
                result,
            },
            Job::List => Done::List(result.map(|_| Vec::new())),
            Job::Finish { what, name, .. } => Done::Finish {
                what,
                name,
                result: result.map(|_| None),
            },
        }
    }
}

pub(super) fn parse_diff(v: Value) -> Result<Diff, String> {
    #[derive(Deserialize)]
    struct D {
        diff: String,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        bytes: u64,
    }
    let d = D::deserialize(v).map_err(|e| format!("lb review: {e}"))?;
    let mut parsed = diff::parse(&d.diff, Limits::default());
    if d.truncated && parsed.truncated.is_none() {
        parsed.truncated = Some(format!("{} bytes", d.bytes));
    }
    Ok(parsed)
}

/// The attempts of `fleet.compare` that have something to look at.
pub(super) fn attempts(v: &Value) -> Vec<Worktree> {
    let f = &v["fleet"];
    let text = |v: &Value| clean(v.as_str().unwrap_or("")).replace('\t', " ");
    let repo = text(&f["repo"]);
    let into = match &f["compared_with"] {
        Value::Null => text(&f["into"]),
        b => text(b),
    };
    let list = f["attempts"].as_array().into_iter().flatten();
    list.filter_map(|a| {
        let id = a["id"].as_str()?;
        // It is sent back as it is, so one that would have to be cleaned is no attempt.
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if id.is_empty() || id.len() > 64 || !id.chars().all(plain) {
            return None;
        }
        let early = matches!(a["state"].as_str(), Some("queued" | "starting"));
        if a["cleaned"] == true || early || !a["worktree"].is_object() {
            return None;
        }
        let w = &a["work"];
        let n = |k: &str| w[k].as_u64().unwrap_or(0);
        Some(Worktree {
            name: id.to_string(),
            pane: a["pane"].as_str().map(str::to_string),
            branch: text(&a["worktree"]["branch"]),
            path: text(&a["worktree"]["path"]),
            repo: repo.clone(),
            into: into.clone(),
            ahead: n("commits"),
            dirty: n("uncommitted"),
            files: n("files"),
            insertions: n("insertions"),
            deletions: n("deletions"),
            error: w["error"].as_str().map(clean),
            ..Default::default()
        })
    })
    .take(MAX_ATTEMPTS)
    .collect()
}

/// What `fleet.pick` or `fleet.clean` came to: words for what is not the usual end, an error when
/// it was not done.
fn finished(what: &Confirm, name: &str, v: &Value) -> Result<Option<String>, String> {
    use crate::app::fleet::{conflicts, kept};
    if *what == Confirm::Discard {
        let kept = kept(v);
        return if kept.is_empty() {
            Ok(None)
        } else {
            Err(kept.join(". "))
        };
    }
    let into = clean(v["into"].as_str().unwrap_or("HEAD"));
    if let Some(files) = conflicts(v) {
        return Err(i18n::f(K::FlConflict, &[name, &into, &files.join(", ")]));
    }
    Ok((v["nothing"] == true).then(|| i18n::f(K::FlNothing, &[&into, name])))
}

impl ReviewView {
    /// Review a fleet of this server from now on; `None`: the worktrees of this machine. What the
    /// other source still answers is dropped.
    pub(super) fn set_source(&mut self, remote: Option<Remote>) {
        if self.remote == remote {
            return;
        }
        self.remote = remote;
        self.epoch += 1;
        self.requests.clear();
        self.waiting.clear();
        self.worktrees.clear();
        self.wt = 0;
        self.diff = None;
        self.diff_for = None;
        self.diff_error = None;
        self.diff_loading = false;
        self.context_loading = None;
        self.revision += 1;
        self.generation += 1;
    }

    pub(super) fn start(&mut self, job: Job) {
        let Some(remote) = &self.remote else {
            return self.run(job);
        };
        let Some((method, params)) = job.call(&remote.fleet) else {
            return;
        };
        self.next_id += 1;
        self.requests.push(Request {
            id: self.next_id,
            server: remote.server.clone(),
            method,
            params,
        });
        self.waiting.insert(self.next_id, job);
    }

    /// The requests to send now.
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    /// The answer to request `id`. Read off the UI thread: a diff can be long.
    pub fn answer(&mut self, id: u64, r: Result<Value, String>) {
        if let Some(job) = self.waiting.remove(&id) {
            self.work(move || job.answered(r.map_err(|e| clean(&e))));
        }
    }

    fn run(&mut self, job: Job) {
        if let Some(runner) = self.runner.clone() {
            self.work(move || {
                let r = runner(&job.args());
                job.printed(r)
            });
        }
    }

    /// Do this away from the UI thread and wake it with the outcome.
    fn work(&mut self, f: impl FnOnce() -> Done + Send + 'static) {
        let (tx, epoch) = (self.tx.clone(), self.epoch);
        if self.inline {
            let _ = tx.send((epoch, f()));
            return;
        }
        let waker = self.waker.clone();
        std::thread::Builder::new()
            .name("lb-review".into())
            .spawn(move || {
                let _ = tx.send((epoch, f()));
                if let Some(w) = waker {
                    w();
                }
            })
            .ok();
    }
}
