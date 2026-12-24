//! Command history (v0.3): every finished OSC 133 block is recorded in
//! `$LADYBIRD_HOME/history.db` (SQLite, mode 0600): command, cwd, exit code, start and
//! duration, pane/session/host, git branch, and the first and last lines of its output.
//!
//! The PTY path never waits on it. The parse thread copies at most `2 * output_lines` rows of
//! text under the terminal lock it already holds briefly, then `try_send`s one record into a
//! bounded queue (full queue: the record is dropped and counted). One writer thread owns the
//! database: it applies the exclude patterns, redacts secrets, inserts in batched transactions,
//! prunes by age and size, and answers queries.
//!
//! Store choice, measured on an Apple M4 with 100,000 commands of about 1 KB of output each:
//! SQLite with FTS5, a trigram index over commands (substring search) and a word index over
//! output. One row costs 30 µs in batches; most searches take 0.2 to 3 ms, one that reads
//! or matches everything up to 19 ms. A JSON-lines file scanned in memory was quicker to write,
//! but kept every row resident and had neither retention nor filters.
//!
//! Settings (`ladybird.set { history = { ... } }`, all optional):
//! `enabled` (true), `retention_days` (365, 0 = forever), `max_mb` (256), `output_lines` (20),
//! `exclude` (extra regexes; a matching command is not recorded, matches in output are
//! redacted), `default_excludes` (true: token/password patterns below), `private` (false: true =
//! never store output for any pane). Per pane: `history.private { target, on }`.
//! A command typed with a leading space is never recorded.

use crate::pty::PaneRt;
use crate::server::{ApiErr, ApiResult, Server};
use parking_lot::Mutex;
use regex::Regex;
use rusqlite::{Connection, params_from_iter, types::Value as Sql};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod dates;
use dates::Dates;

/// Records waiting for the writer; beyond this they are dropped (never block the parser).
const QUEUE: usize = 4096;
/// Most records per transaction.
const BATCH: usize = 256;
/// Cap per stored output side (head or tail).
const MAX_SIDE_BYTES: usize = 8 * 1024;
/// Cap on a stored command.
const MAX_COMMAND_BYTES: usize = 16 * 1024;
const MAX_LIMIT: usize = 10_000;
/// Prune after this many inserts (and hourly, and at start).
const PRUNE_EVERY: u64 = 500;

/// Secrets: a command matching one is not recorded; matches in output are replaced.
pub const DEFAULT_EXCLUDES: &[&str] = &[
    // key=value / key: value / --password value style assignments of secret-looking names.
    // A quoted value is redacted whole (`TOKEN="a b"`), not just up to its first space.
    r#"(?i)\b[\w.-]*(password|passwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|credential)s?\b\s*[=:]\s*("[^"\n]*"?|'[^'\n]*'?|\S+)"#,
    // Any flag ending in a secret word: --password x, --client-secret x, --access-token x.
    r"(?i)--[\w-]*(password|passwd|token|secret|api-key)(=|\s+)\S+",
    // fish: set -gx GITHUB_TOKEN value
    r"(?i)\bset\s+(-[a-z]+\s+)*[\w.-]*(password|passwd|secret|token|api[_-]?key|access[_-]?key|credential)s?\s+\S+",
    // curl -u user:pass / --user user:pass
    r"(?i)\bcurl\b.*\s(-u\s*|--user[=\s]\s*)['\x22]?[^\s:'\x22]+:\S+",
    r"(?i)\bauthorization:\s*(bearer|basic|token)\s+\S+",
    r"(?i)\b(bearer)\s+[a-z0-9._~+/-]{20,}=*",
    // Credentials inside URLs: scheme://user:pass@host
    r"(?i)\b[a-z][a-z0-9+.-]*://[^/\s:@]+:[^/\s@]+@",
    // Well-known token formats.
    r"\bgh[pousr]_[A-Za-z0-9]{30,}\b",
    r"\bgithub_pat_[A-Za-z0-9_]{20,}\b",
    r"\bglpat-[A-Za-z0-9_-]{20,}\b",
    r"\bsk-(ant-)?[A-Za-z0-9_-]{20,}\b",
    r"\bxox[abposr]-[A-Za-z0-9-]{10,}\b",
    r"\b(AKIA|ASIA)[0-9A-Z]{16}\b",
    r"\bAIza[0-9A-Za-z_-]{35}\b",
    r"\bnpm_[A-Za-z0-9]{36}\b",
    r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    // The whole PEM block, not just its first line (`cat id_ed25519` output); a block cut by
    // the head/tail split is redacted to the end of the head, or from the start of the tail.
    r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?s:.*?)(-----END [A-Z ]*PRIVATE KEY-----|\z)",
    r"(?s)\A.*?-----END [A-Z ]*PRIVATE KEY-----",
    r"\b[sr]k_(live|test)_[A-Za-z0-9]{16,}\b",
    r"\bhf_[A-Za-z0-9]{30,}\b",
];

/// The PEM private-key patterns of [`DEFAULT_EXCLUDES`] (applied in order, see `Cfg::redact`).
fn is_pem(r: &Regex) -> bool {
    r.as_str().contains("PRIVATE KEY-----")
}

/// Settings that the parse thread needs (cheap, no regexes).
#[derive(Clone, Debug, PartialEq)]
struct Quick {
    enabled: bool,
    private: bool,
    output_lines: usize,
}

fn quick(v: &Value) -> Quick {
    Quick {
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        private: v.get("private").and_then(Value::as_bool).unwrap_or(false),
        output_lines: v
            .get("output_lines")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .min(500) as usize,
    }
}

/// Writer-side settings.
struct Cfg {
    raw: Value,
    retention_days: u64,
    max_bytes: u64,
    exclude: Vec<Regex>,
}

impl Cfg {
    fn from(v: &Value) -> Cfg {
        let mut exclude = Vec::new();
        if v.get("default_excludes").and_then(Value::as_bool) != Some(false) {
            exclude.extend(DEFAULT_EXCLUDES.iter().filter_map(|p| Regex::new(p).ok()));
        }
        let extra: Vec<&str> = match v.get("exclude") {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            Some(Value::String(s)) => vec![s.as_str()],
            Some(Value::Object(o)) => o.values().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        for p in extra {
            match regex::RegexBuilder::new(p).size_limit(1 << 20).build() {
                Ok(r) => exclude.push(r),
                Err(e) => crate::log(&format!("history.exclude: bad pattern {p:?}: {e}")),
            }
        }
        Cfg {
            raw: v.clone(),
            retention_days: v
                .get("retention_days")
                .and_then(Value::as_u64)
                .unwrap_or(365),
            max_bytes: v
                .get("max_mb")
                .and_then(Value::as_f64)
                .map(|m| (m.max(1.0) * 1024.0 * 1024.0) as u64)
                .unwrap_or(256 * 1024 * 1024),
            exclude,
        }
    }

    fn excluded(&self, command: &str) -> bool {
        self.exclude.iter().any(|r| r.is_match(command))
    }

    /// Replace every match of every pattern, all found in the original text and merged. Applying
    /// the patterns one after another let an earlier match swallow the key of a later one:
    /// `token= --password hunter2` became `[redacted] hunter2` (found by the history_secrets
    /// fuzz target).
    ///
    /// Matches are also searched from inside earlier matches of the same pattern, so a quote
    /// opened by one value (`token=" … KEY="secret"`) can't hide the next assignment. The PEM
    /// patterns go first, one after the other: the "up to an END line" one is only meant for a
    /// block whose BEGIN was cut off.
    fn redact(&self, text: &mut String) {
        for r in self.exclude.iter().filter(|r| is_pem(r)) {
            if r.is_match(text) {
                *text = r.replace_all(text, "[redacted]").into_owned();
            }
        }
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for r in self.exclude.iter().filter(|r| !is_pem(r)) {
            let mut pos = 0;
            while let Some(m) = r.find_at(text, pos) {
                spans.push((m.start(), m.end()));
                pos = m.start() + text[m.start()..].chars().next().map_or(1, char::len_utf8);
                if pos > text.len() {
                    break;
                }
            }
        }
        if spans.is_empty() {
            return;
        }
        spans.sort_unstable();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        let mut i = 0;
        while i < spans.len() {
            let (start, mut end) = spans[i];
            i += 1;
            while i < spans.len() && spans[i].0 <= end {
                end = end.max(spans[i].1);
                i += 1;
            }
            if start > at {
                out.push_str(&text[at..start]);
            }
            if end > at {
                out.push_str("[redacted]");
                at = end;
            }
        }
        out.push_str(&text[at..]);
        *text = out;
    }
}

/// `settings.history` (also accepts flat `history.<key>` settings, as `config.set` may write).
pub fn settings_of(settings: &Value) -> Value {
    let mut v = settings.get("history").cloned().unwrap_or(Value::Null);
    if !v.is_object() {
        v = json!({});
    }
    if let (Some(o), Some(all)) = (v.as_object_mut(), settings.as_object()) {
        for (k, val) in all {
            if let Some(key) = k.strip_prefix("history.") {
                o.insert(key.to_owned(), val.clone());
            }
        }
    }
    v
}

/// One finished command, as captured on the parse thread.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub command: String,
    pub cwd: Option<String>,
    pub exit: Option<i32>,
    pub start_ms: i64,
    /// The same moment as time since the computer started ([`dates`]).
    pub up_ms: Option<i64>,
    pub dur_ms: Option<i64>,
    pub pane: String,
    pub session: Option<String>,
    pub host: String,
    pub branch: Option<String>,
    pub head: String,
    pub tail: String,
    pub out_lines: i64,
}

/// Search filters (`history.search` params).
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub query: Option<String>,
    pub regex: bool,
    pub output: bool,
    pub cwd: Option<String>,
    pub under: bool,
    pub exit: Option<i64>,
    pub failed: bool,
    pub host: Option<String>,
    pub pane: Option<String>,
    pub session: Option<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub before_id: Option<i64>,
    pub limit: usize,
    pub unique: bool,
}

impl Query {
    pub fn from_params(p: &Value) -> ApiResult<Query> {
        let st = |k: &str| {
            p.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let b = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
        // Times: unix seconds (or ms when > 1e11).
        let t = |k: &str| {
            p.get(k).and_then(Value::as_f64).map(|x| {
                if x > 1e11 {
                    x as i64
                } else {
                    (x * 1000.0) as i64
                }
            })
        };
        let q = Query {
            query: st("query"),
            regex: b("regex"),
            output: b("output"),
            cwd: st("cwd"),
            under: b("under"),
            exit: p.get("exit").and_then(Value::as_i64),
            failed: b("failed"),
            host: st("host"),
            pane: st("pane"),
            session: st("session"),
            since_ms: t("since"),
            until_ms: t("until"),
            before_id: p.get("before_id").and_then(Value::as_i64),
            limit: p
                .get("limit")
                .and_then(Value::as_u64)
                .map(|l| l as usize)
                .unwrap_or(100)
                .clamp(1, MAX_LIMIT),
            unique: b("unique"),
        };
        if q.regex
            && let Some(r) = &q.query
        {
            build_regex(r)?;
        }
        Ok(q)
    }
}

fn build_regex(r: &str) -> ApiResult<Regex> {
    regex::RegexBuilder::new(r)
        .size_limit(1 << 22)
        .build()
        .map_err(|e| ApiErr::bad(format!("bad regex: {e}")))
}

type Reply = mpsc::Sender<Result<Value, String>>;

enum Job {
    Insert(Box<Record>, Arc<Value>),
    Search(Box<Query>, Reply),
    Get(i64, Reply),
    Delete(Box<Query>, Option<i64>, Reply),
    Prune(Reply),
    Stats(Reply),
    /// Once everything before it is done: what could not be written.
    Unwritten(mpsc::Sender<Vec<Record>>),
}

/// A command that runs.
#[derive(Clone, Serialize, Deserialize)]
struct Start {
    clocks: crate::shareclock::Reading,
    #[serde(with = "lb_common::mono")]
    at: Instant,
    cwd: Option<String>,
    branch: Option<String>,
}

/// [`History::hand_over`]
#[cfg(unix)]
#[derive(Serialize, Deserialize)]
struct Given {
    starts: Vec<(u32, Start)>,
    unwritten: Vec<Record>,
}

/// What the history thread tells the server.
pub enum Event {
    /// A batch was written, or could not be (it is kept and tried again).
    Written(std::io::Result<()>),
    /// The database was damaged; the text says where it is kept.
    Damaged(String),
}
pub type Report = Box<dyn Fn(Event) + Send + Sync>;

pub struct History {
    tx: Mutex<Option<SyncSender<Job>>>,
    pub path: PathBuf,
    starts: Mutex<HashMap<u32, Start>>,
    private: Mutex<HashSet<String>>,
    private_path: PathBuf,
    pub dropped: AtomicU64,
    pub recorded: AtomicU64,
    /// Last `settings.history` seen by the parse thread, shared with the writer.
    settings: Mutex<(Arc<Value>, Quick)>,
    thread: OnceLock<std::thread::JoinHandle<()>>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl History {
    /// [`History::open_with`] without a listener (tests, the benchmark).
    pub fn open(home: &Path, settings: &Value) -> Arc<History> {
        Self::open_with(home, settings, Box::new(|_| {}))
    }

    /// Start the writer thread, which opens (or creates) `home/history.db`: nobody waits for the disk, and
    /// commands wait in memory until then. A database that cannot be opened (full disk, no permission) is tried
    /// again until it works; the server runs without it and queries say what is wrong. A damaged database is
    /// moved aside and a new one is started. `report` hears about every write and about a damaged database.
    pub fn open_with(home: &Path, settings: &Value, report: Report) -> Arc<History> {
        let v = settings_of(settings);
        let h = Arc::new(History {
            tx: Mutex::new(None),
            path: home.join("history.db"),
            starts: Mutex::new(HashMap::new()),
            private: Mutex::new(load_private(&home.join("history-private.json"))),
            private_path: home.join("history-private.json"),
            dropped: AtomicU64::new(0),
            recorded: AtomicU64::new(0),
            settings: Mutex::new((Arc::new(v.clone()), quick(&v))),
            thread: OnceLock::new(),
        });
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        *h.tx.lock() = Some(tx);
        let path = h.path.clone();
        match std::thread::Builder::new()
            .name("lb-history".into())
            // Full-text search nests SQLite deeply: an unoptimized Linux build needs more than
            // 512 KiB, and an overflow ends the whole server. Only what is used takes memory.
            .stack_size(2 << 20)
            .spawn(move || {
                let mut early = VecDeque::new();
                let opened = open_db(&path).or_else(|e| {
                    if !is_damaged(&e) {
                        return Err(e);
                    }
                    replace_damaged(&path, &e.to_string(), &report)
                });
                let db = match opened {
                    Ok(db) => Some(db),
                    Err(e) => {
                        crate::log(&format!("history: {}: {e:#}", path.display()));
                        wait_for_db(&path, &rx, e, &report, &mut early)
                    }
                };
                if let Some(db) = db {
                    writer(db, rx, early, Cfg::from(&v), path, report);
                }
            }) {
            Ok(j) => {
                let _ = h.thread.set(j);
            }
            Err(e) => {
                crate::log(&format!("history: writer thread: {e}"));
                *h.tx.lock() = None;
            }
        }
        h
    }

    /// What is not in the database, for another server that goes on from here: the commands that run, and
    /// those that could not be written. `None` when the writer is busy for longer than until `until`.
    #[cfg(unix)]
    pub(crate) fn hand_over(&self, until: Instant) -> Option<Value> {
        let tx = self.tx.lock().clone();
        let mut unwritten = Vec::new();
        if let Some(tx) = tx {
            let (reply, answer) = mpsc::channel();
            // Not `send`, which waits for as long as the queue is full.
            let mut job = Job::Unwritten(reply);
            loop {
                match tx.try_send(job) {
                    Err(TrySendError::Full(j)) if Instant::now() < until => job = j,
                    Err(TrySendError::Full(_)) => return None,
                    // Without a writer there is no answer either.
                    Ok(()) | Err(TrySendError::Disconnected(_)) => break,
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            match answer.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(v) => unwritten = v,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => {}
            }
        }
        let starts = self.starts.lock();
        Some(crate::handover::soft::give(&Given {
            starts: starts.iter().map(|(n, s)| (*n, s.clone())).collect(),
            unwritten,
        }))
    }

    /// Go on with what another server had.
    #[cfg(unix)]
    pub(crate) fn take_over(&self, given: &Value) {
        let Some(given) = crate::handover::soft::take::<Given>("history", given) else {
            return;
        };
        self.starts.lock().extend(given.starts);
        let settings = self.settings.lock().0.clone();
        if let Some(tx) = &*self.tx.lock() {
            for r in given.unwritten {
                // The queue is empty, and has room for as many as were kept.
                let _ = tx.try_send(Job::Insert(Box::new(r), settings.clone()));
            }
        }
    }

    /// Stop the writer after it drains the queue (shutdown).
    pub fn close(&self) {
        self.tx.lock().take();
    }

    fn quick(&self, srv: &Server) -> (Arc<Value>, Quick) {
        let v = {
            let cfg = srv.config.read();
            settings_of(&cfg.result.settings)
        };
        let mut s = self.settings.lock();
        if *s.0 != v {
            let q = quick(&v);
            *s = (Arc::new(v), q);
        }
        (s.0.clone(), s.1.clone())
    }

    pub fn is_private(&self, pane: &str) -> bool {
        self.private.lock().contains(pane)
    }

    /// [localai] The pane is marked private, or `history.private` is on for every pane.
    pub fn private_for(&self, srv: &Server, pane: &str) -> bool {
        self.quick(srv).1.private || self.is_private(pane)
    }

    pub fn set_private(&self, pane: &str, on: bool) {
        let list: Vec<String> = {
            let mut p = self.private.lock();
            if on {
                p.insert(pane.to_owned());
            } else {
                p.remove(pane);
            }
            p.iter().cloned().collect()
        };
        let body = serde_json::to_vec(&json!({ "panes": list })).unwrap_or_default();
        if let Err(e) = crate::server::write_atomic(&self.private_path, &body, 0o600) {
            crate::log(&format!("history: save private panes: {e}"));
        }
    }

    /// A closed pane's private flag and pending start go with it.
    pub fn forget_pane(&self, num: u32) {
        self.starts.lock().remove(&num);
        let id = format!("p{num}");
        if self.is_private(&id) {
            self.set_private(&id, false);
        }
    }

    /// OSC 133 C (parse thread).
    pub fn on_command_start(&self, srv: &Server, rt: &PaneRt) {
        let (cwd, branch) = {
            let m = srv.model.lock();
            match m.panes.get(&rt.num) {
                Some(p) => (
                    Some(p.cwd.clone()).filter(|c| !c.is_empty()),
                    p.git.as_ref().and_then(|g| g.branch.clone()),
                ),
                None => (None, None),
            }
        };
        self.starts.lock().insert(
            rt.num,
            Start {
                clocks: crate::shareclock::now(),
                at: Instant::now(),
                cwd,
                branch,
            },
        );
    }

    /// OSC 133 D (parse thread): capture the block and queue it. Bounded work, never blocks.
    pub fn on_command_end(&self, srv: &Server, rt: &PaneRt, block: u64, exit: Option<i32>) {
        let start = self.starts.lock().remove(&rt.num);
        let (raw, q) = self.quick(srv);
        if !q.enabled || self.tx.lock().is_none() {
            return;
        }
        let private = q.private || self.is_private(&rt.id);
        let n = q.output_lines as i64;
        let captured = {
            let g = rt.inner.lock();
            let t = &g.term;
            t.block(block).and_then(|b| {
                if b.space_prefixed {
                    return None;
                }
                let command = b.command.clone()?;
                let first = t.first_abs_line();
                let end = b.output_end.unwrap_or(b.output_start - 1);
                let out_lines = (end - b.output_start + 1).max(0);
                let (mut head, mut tail) = (String::new(), String::new());
                if !private && n > 0 && out_lines > 0 {
                    let s = b.output_start.max(first);
                    if s <= end {
                        let head_end = end.min(s + n - 1);
                        head = t.text_abs(s, head_end);
                        if end > head_end {
                            tail = t.text_abs((end - n + 1).max(head_end + 1), end);
                        }
                    }
                }
                Some((command, head, tail, out_lines))
            })
        };
        let Some((command, head, tail, out_lines)) = captured else {
            return;
        };
        let (session, cwd_now) = {
            let m = srv.model.lock();
            let session = m.locate(&rt.id).map(|(si, _)| m.sessions[si].name.clone());
            let cwd = m.panes.get(&rt.num).map(|p| p.cwd.clone());
            (session, cwd)
        };
        let (clocks, dur_ms, cwd, branch) = match start {
            Some(s) => (
                s.clocks,
                Some(s.at.elapsed().as_millis() as i64),
                s.cwd,
                s.branch,
            ),
            None => (
                crate::shareclock::now(),
                None,
                cwd_now.filter(|c| !c.is_empty()),
                None,
            ),
        };
        let rec = Record {
            command,
            cwd,
            exit,
            start_ms: i64::try_from(clocks.wall_ms).unwrap_or(i64::MAX),
            up_ms: i64::try_from(clocks.up_ms).ok(),
            dur_ms,
            pane: rt.id.clone(),
            session,
            host: srv.hostname.clone(),
            branch,
            head,
            tail,
            out_lines,
        };
        self.submit(rec, raw);
    }

    /// Queue a record (tests and the benchmark use this directly).
    pub fn submit(&self, rec: Record, settings: Arc<Value>) {
        let tx = self.tx.lock().clone();
        let Some(tx) = tx else { return };
        match tx.try_send(Job::Insert(Box::new(rec), settings)) {
            Ok(()) => {
                self.recorded.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn current_settings(&self) -> Arc<Value> {
        self.settings.lock().0.clone()
    }

    fn ask(&self, job: impl FnOnce(Reply) -> Job) -> ApiResult<Value> {
        let tx = self
            .tx
            .lock()
            .clone()
            .ok_or_else(|| ApiErr::internal("history is unavailable (see server log)"))?;
        let (rtx, rrx) = mpsc::channel();
        // Blocking send: queries wait behind queued inserts (read-your-writes), on a blocking
        // thread, never on the I/O loop.
        tx.send(job(rtx))
            .map_err(|_| ApiErr::internal("history writer stopped"))?;
        match rrx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(ApiErr::internal(e)),
            Err(_) => Err(ApiErr::internal("history query timed out")),
        }
    }

    pub fn search(&self, q: Query) -> ApiResult<Value> {
        let mut v = self.ask(|r| Job::Search(Box::new(q), r))?;
        v["dropped"] = json!(self.dropped.load(Ordering::Relaxed));
        // The clock that `start` is on: the one of this computer, not of whoever reads it.
        v["now"] = json!(now_ms());
        Ok(v)
    }
    pub fn get(&self, id: i64) -> ApiResult<Value> {
        let mut v = self.ask(|r| Job::Get(id, r))?;
        v["now"] = json!(now_ms());
        Ok(v)
    }
    pub fn delete(&self, q: Query, id: Option<i64>) -> ApiResult<Value> {
        self.ask(|r| Job::Delete(Box::new(q), id, r))
    }
    pub fn prune(&self) -> ApiResult<Value> {
        self.ask(Job::Prune)
    }
    pub fn stats(&self) -> ApiResult<Value> {
        let mut v = self.ask(Job::Stats)?;
        v["dropped"] = json!(self.dropped.load(Ordering::Relaxed));
        v["queued_total"] = json!(self.recorded.load(Ordering::Relaxed));
        v["path"] = json!(self.path.to_string_lossy());
        v["enabled"] = json!(self.settings.lock().1.enabled);
        Ok(v)
    }
}

fn load_private(path: &Path) -> HashSet<String> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| {
            v.get("panes").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
        })
        .unwrap_or_default()
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS cmd(
    id INTEGER PRIMARY KEY,
    command TEXT NOT NULL,
    cwd TEXT,
    exit INTEGER,
    start_ms INTEGER NOT NULL,
    dur_ms INTEGER,
    pane TEXT,
    session TEXT,
    host TEXT,
    branch TEXT,
    out_head TEXT NOT NULL DEFAULT '',
    out_tail TEXT NOT NULL DEFAULT '',
    out_lines INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS cmd_start ON cmd(start_ms);
CREATE INDEX IF NOT EXISTS cmd_cwd ON cmd(cwd);
CREATE VIRTUAL TABLE IF NOT EXISTS cmd_fts USING fts5(command, content='cmd', content_rowid='id', tokenize='trigram');
CREATE VIRTUAL TABLE IF NOT EXISTS out_fts USING fts5(out_head, out_tail, content='cmd', content_rowid='id');
CREATE TRIGGER IF NOT EXISTS cmd_ai AFTER INSERT ON cmd BEGIN
    INSERT INTO cmd_fts(rowid, command) VALUES (new.id, new.command);
    INSERT INTO out_fts(rowid, out_head, out_tail) VALUES (new.id, new.out_head, new.out_tail);
END;
CREATE TRIGGER IF NOT EXISTS cmd_ad AFTER DELETE ON cmd BEGIN
    INSERT INTO cmd_fts(cmd_fts, rowid, command) VALUES ('delete', old.id, old.command);
    INSERT INTO out_fts(out_fts, rowid, out_head, out_tail) VALUES ('delete', old.id, old.out_head, old.out_tail);
END;
PRAGMA user_version = 1;
";

/// Open the database, created 0600 (its -wal/-shm files inherit the mode).
pub fn open_db(path: &Path) -> anyhow::Result<Connection> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    // auto_vacuum only takes effect before the first table exists.
    db.execute_batch(
        "PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY;",
    )?;
    db.execute_batch(SCHEMA)?;
    dates::upgrade(&db)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for ext in ["-wal", "-shm"] {
            let p = PathBuf::from(format!("{}{ext}", path.display()));
            if p.exists() {
                let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    Ok(db)
}

fn is_damage(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

fn is_damaged(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>().is_some_and(is_damage)
}

/// Move a damaged database (and its write-ahead log, which belongs to it) aside and start a new
/// one, so one bad page does not turn history off for good.
fn replace_damaged(path: &Path, why: &str, report: &Report) -> anyhow::Result<Connection> {
    let home = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kept = crate::journal::set_aside(home, &name)
        .ok_or_else(|| anyhow::anyhow!("damaged ({why}) and cannot be moved aside"))?;
    let _ = std::fs::rename(
        home.join(format!("{name}-wal")),
        home.join(format!("{kept}-wal")),
    );
    let _ = std::fs::remove_file(home.join(format!("{name}-shm")));
    let text = format!(
        "{name} was damaged ({why}). It is kept as {kept} and a new, empty history was started."
    );
    crate::log(&text);
    report(Event::Damaged(text));
    open_db(path)
}

/// The database cannot be opened: try again every [`crate::journal::RETRY`]. Records that arrive
/// meanwhile are kept in `early` (at most [`QUEUE`]), queries get the reason at once. `None` when
/// the server stops first.
fn wait_for_db(
    path: &Path,
    rx: &Receiver<Job>,
    first: anyhow::Error,
    report: &Report,
    early: &mut VecDeque<Job>,
) -> Option<Connection> {
    let mut why = first;
    loop {
        report(Event::Written(Err(std::io::Error::other(format!(
            "{why:#}"
        )))));
        let again = Instant::now() + crate::journal::RETRY;
        loop {
            match rx.recv_timeout(again.saturating_duration_since(Instant::now())) {
                Ok(job) => {
                    let reply = match job {
                        Job::Insert(..) => {
                            if early.len() == QUEUE {
                                early.pop_front();
                            }
                            early.push_back(job);
                            continue;
                        }
                        Job::Unwritten(reply) => {
                            let kept = early.iter().filter_map(|j| match j {
                                Job::Insert(r, _) => Some((**r).clone()),
                                _ => None,
                            });
                            let _ = reply.send(kept.collect());
                            continue;
                        }
                        Job::Search(_, r)
                        | Job::Get(_, r)
                        | Job::Delete(_, _, r)
                        | Job::Prune(r)
                        | Job::Stats(r) => r,
                    };
                    let _ = reply.send(Err(format!("history is unavailable: {why:#}")));
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        match open_db(path) {
            Ok(db) => {
                report(Event::Written(Ok(())));
                return Some(db);
            }
            Err(e) => why = e,
        }
    }
}

fn writer(
    mut db: Connection,
    rx: Receiver<Job>,
    mut deferred: VecDeque<Job>,
    mut cfg: Cfg,
    path: PathBuf,
    report: Report,
) {
    // The last write failed: `batch` still holds its records.
    let mut failing = false;
    let mut since_prune = 0u64;
    // Inserts since the last prune (the hourly one included).
    let mut dirty_since_prune = 0u64;
    if let Err(e) = prune(&db, &cfg) {
        crate::log(&format!("history: prune: {e}"));
    }
    let mut last_prune = Instant::now();
    let mut dates: Option<Dates> = None;
    let mut batch: Vec<Record> = Vec::with_capacity(BATCH);
    loop {
        let job = match deferred.pop_front() {
            Some(j) => j,
            // Idle: block until the next job, or until the hourly prune is due when there
            // were inserts since the last one (no periodic wakeups otherwise; footprint).
            None => match if failing {
                rx.recv_timeout(crate::journal::RETRY)
            } else if dirty_since_prune == 0 {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(
                    Duration::from_secs(3600)
                        .saturating_sub(last_prune.elapsed())
                        .max(Duration::from_secs(1)),
                )
            } {
                Ok(j) => j,
                Err(RecvTimeoutError::Timeout) => {
                    if failing {
                        failing = !write_batch(&mut db, &mut batch, &path, &report);
                        continue;
                    }
                    if last_prune.elapsed() >= Duration::from_secs(3600) {
                        let _ = prune(&db, &cfg);
                        last_prune = Instant::now();
                        dirty_since_prune = 0;
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
        };
        match job {
            Job::Insert(r, s) => {
                if *s != cfg.raw {
                    cfg = Cfg::from(&s);
                }
                push_filtered(&cfg, *r, &mut batch);
                // Drain what's already queued into the same transaction.
                while batch.len() < BATCH {
                    match rx.try_recv() {
                        Ok(Job::Insert(r, s)) => {
                            if *s != cfg.raw {
                                cfg = Cfg::from(&s);
                            }
                            push_filtered(&cfg, *r, &mut batch);
                        }
                        Ok(other) => {
                            deferred.push_front(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                let n = batch.len() as u64;
                failing = !write_batch(&mut db, &mut batch, &path, &report);
                since_prune += n;
                dirty_since_prune += n;
                if since_prune >= PRUNE_EVERY {
                    since_prune = 0;
                    let _ = prune(&db, &cfg);
                    last_prune = Instant::now();
                }
            }
            Job::Search(q, reply) => {
                let r = look(&mut dates, &db).and_then(|d| search(&db, &q, d));
                let _ = reply.send(r.map_err(|e| e.to_string()));
            }
            Job::Get(id, reply) => {
                let r = look(&mut dates, &db).and_then(|d| get(&db, id, d));
                let _ = reply.send(r.map_err(|e| e.to_string()));
            }
            Job::Delete(q, id, reply) => {
                let r = look(&mut dates, &db).and_then(|d| delete(&db, &q, id, d));
                let _ = reply.send(r.map_err(|e| e.to_string()));
            }
            Job::Prune(reply) => {
                let _ = reply.send(
                    prune(&db, &cfg)
                        .map(|n| json!({ "deleted": n }))
                        .map_err(|e| e.to_string()),
                );
            }
            Job::Stats(reply) => {
                let r = look(&mut dates, &db).and_then(|d| stats(&db, &path, d));
                let _ = reply.send(r.map_err(|e| e.to_string()));
            }
            Job::Unwritten(reply) => {
                let _ = reply.send(batch.clone());
            }
        }
    }
    if failing {
        write_batch(&mut db, &mut batch, &path, &report);
    }
    let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
}

/// The start of entries on the clock as it is now, for one query.
fn look<'a>(dates: &'a mut Option<Dates>, db: &Connection) -> anyhow::Result<&'a Dates> {
    let now = crate::shareclock::now();
    if let Some(d) = dates {
        d.update(db, &now)?;
    }
    Ok(match dates {
        Some(d) => d,
        None => dates.insert(Dates::new(db, &now)?),
    })
}

/// Write `batch` and empty it. On an error the records stay for the next try (at most
/// [`QUEUE`], the oldest go first); a damaged database is replaced at once. True when written.
fn write_batch(db: &mut Connection, batch: &mut Vec<Record>, path: &Path, report: &Report) -> bool {
    let mut r = insert(db, batch);
    if let Err(e) = &r
        && is_damage(e)
    {
        // Close the damaged file before it is renamed (Windows needs that).
        if let Ok(tmp) = Connection::open_in_memory() {
            *db = tmp;
        }
        match replace_damaged(path, &e.to_string(), report) {
            Ok(new) => {
                *db = new;
                r = insert(db, batch);
            }
            Err(e) => crate::log(&format!("history: {e:#}")),
        }
    }
    match r {
        Ok(()) => {
            batch.clear();
            report(Event::Written(Ok(())));
            true
        }
        Err(e) => {
            let extra = batch.len().saturating_sub(QUEUE);
            batch.drain(..extra);
            report(Event::Written(Err(std::io::Error::other(e.to_string()))));
            false
        }
    }
}

fn clip(s: &mut String, max: usize) {
    if s.len() > max {
        let mut i = max;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
    }
}

/// [localai] Redact `text` with the history exclude patterns of `settings` (the whole settings
/// object), the same ones the history store applies. Returns how many secrets were replaced.
pub fn redact_with(settings: &Value, text: &mut String) -> usize {
    let before = text.matches("[redacted]").count();
    Cfg::from(&settings_of(settings)).redact(text);
    text.matches("[redacted]").count().saturating_sub(before)
}

/// Exclusions and redaction (writer thread, off the PTY path).
fn push_filtered(cfg: &Cfg, mut r: Record, out: &mut Vec<Record>) {
    if r.command.trim().is_empty() || cfg.excluded(&r.command) {
        return;
    }
    clip(&mut r.command, MAX_COMMAND_BYTES);
    // Redact before clipping: cutting the tail's front could part a secret from its key.
    cfg.redact(&mut r.head);
    cfg.redact(&mut r.tail);
    clip(&mut r.head, MAX_SIDE_BYTES);
    // The tail keeps its end.
    if r.tail.len() > MAX_SIDE_BYTES {
        let mut i = r.tail.len() - MAX_SIDE_BYTES;
        while !r.tail.is_char_boundary(i) {
            i += 1;
        }
        r.tail.replace_range(..i, "");
    }
    out.push(r);
}

/// What the store would keep for `command` with `output` as its output head, under the default
/// settings: None when the command is excluded. Pure; for the fuzz target and tests.
pub fn scrub_for_fuzz(command: &str, output: &str) -> Option<(String, String)> {
    static CFG: OnceLock<Cfg> = OnceLock::new();
    let cfg = CFG.get_or_init(|| Cfg::from(&json!({})));
    let rec = Record {
        command: command.to_owned(),
        head: output.to_owned(),
        ..Default::default()
    };
    let mut out = Vec::new();
    push_filtered(cfg, rec, &mut out);
    out.pop().map(|r| (r.command, r.head))
}

fn insert(db: &Connection, batch: &mut [Record]) -> rusqlite::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    // The database may be a new one since the last batch (`replace_damaged`).
    let now = crate::shareclock::now();
    let boot = Dates::boot_of(db, &now)?;
    let tx = db.unchecked_transaction()?;
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO cmd(command, cwd, exit, start_ms, dur_ms, pane, session, host, branch, out_head, out_tail, out_lines, up_ms, boot)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?;
        for r in batch.iter() {
            st.execute(rusqlite::params![
                r.command,
                r.cwd,
                r.exit,
                dates::started(r.start_ms, r.up_ms, &now),
                r.dur_ms,
                r.pane,
                r.session,
                r.host,
                r.branch,
                r.head,
                r.tail,
                r.out_lines,
                r.up_ms,
                r.up_ms.map(|_| boot)
            ])?;
        }
    }
    tx.commit()
}

/// FTS5 phrase: `"..."` with quotes doubled.
fn phrase(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn like(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('%');
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            o.push('\\');
        }
        o.push(c);
    }
    o.push('%');
    o
}

/// WHERE clause and params for the filters (not the text query when it's a regex).
fn filters(q: &Query, start: &str) -> (String, Vec<Sql>) {
    let mut w: Vec<String> = Vec::new();
    let mut a: Vec<Sql> = Vec::new();
    if let Some(text) = q.query.as_deref().filter(|_| !q.regex) {
        // Every whitespace-separated term must appear (substring, case-insensitive). Terms of 3+
        // characters go to the trigram index in one MATCH (FTS intersects them); shorter ones
        // are LIKE filters on the rows that remain.
        let terms: Vec<&str> = text.split_whitespace().collect();
        let (long, short): (Vec<&str>, Vec<&str>) =
            terms.iter().partition(|t| t.chars().count() >= 3);
        if q.output {
            for term in &terms {
                let cmd = if term.chars().count() >= 3 {
                    a.push(Sql::Text(phrase(term)));
                    "id IN (SELECT rowid FROM cmd_fts WHERE cmd_fts MATCH ?)"
                } else {
                    a.push(Sql::Text(like(term)));
                    "command LIKE ? ESCAPE '\\'"
                };
                a.push(Sql::Text(phrase(term)));
                w.push(format!(
                    "({cmd} OR id IN (SELECT rowid FROM out_fts WHERE out_fts MATCH ?))"
                ));
            }
        } else {
            if !long.is_empty() {
                let m: Vec<String> = long.iter().map(|t| phrase(t)).collect();
                w.push("id IN (SELECT rowid FROM cmd_fts WHERE cmd_fts MATCH ?)".into());
                a.push(Sql::Text(m.join(" ")));
            }
            for term in short {
                w.push("command LIKE ? ESCAPE '\\'".into());
                a.push(Sql::Text(like(term)));
            }
        }
    }
    if let Some(c) = &q.cwd {
        // The same directory may be recorded by its logical ($PWD) or real path (/tmp vs
        // /private/tmp on macOS): match both.
        let mut forms = vec![c.trim_end_matches('/').to_owned()];
        if let Ok(real) = std::fs::canonicalize(c) {
            let r = real.to_string_lossy().into_owned();
            if !forms.contains(&r) {
                forms.push(r);
            }
        }
        if forms[0].is_empty() {
            forms[0] = "/".into();
        }
        let mut alts = Vec::new();
        for f in forms {
            alts.push("cwd = ?".to_owned());
            a.push(Sql::Text(f.clone()));
            if q.under {
                let mut l = like(f.trim_end_matches('/'));
                l.remove(0); // prefix match only
                l.pop();
                alts.push("cwd LIKE ? ESCAPE '\\'".to_owned());
                a.push(Sql::Text(format!("{l}/%")));
            }
        }
        w.push(format!("({})", alts.join(" OR ")));
    }
    if let Some(e) = q.exit {
        w.push("exit = ?".into());
        a.push(Sql::Integer(e));
    }
    if q.failed {
        w.push("(exit IS NOT NULL AND exit != 0)".into());
    }
    for (col, v) in [
        ("host", &q.host),
        ("pane", &q.pane),
        ("session", &q.session),
    ] {
        if let Some(v) = v {
            w.push(format!("{col} = ?"));
            a.push(Sql::Text(v.clone()));
        }
    }
    if let Some(t) = q.since_ms {
        w.push(format!("{start} >= ?"));
        a.push(Sql::Integer(t));
    }
    if let Some(t) = q.until_ms {
        w.push(format!("{start} < ?"));
        a.push(Sql::Integer(t));
    }
    if let Some(id) = q.before_id {
        w.push("id < ?".into());
        a.push(Sql::Integer(id));
    }
    let clause = if w.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", w.join(" AND "))
    };
    (clause, a)
}

/// The columns of [`row_json`]; `start` is [`Dates::start`].
fn cols(start: &str) -> String {
    format!("id, command, cwd, exit, {start}, dur_ms, pane, session, host, branch, out_lines")
}

fn row_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, i64>(0)?,
        "command": r.get::<_, String>(1)?,
        "cwd": r.get::<_, Option<String>>(2)?,
        "exit": r.get::<_, Option<i64>>(3)?,
        "start": r.get::<_, i64>(4)?,
        "duration_ms": r.get::<_, Option<i64>>(5)?,
        "pane": r.get::<_, Option<String>>(6)?,
        "session": r.get::<_, Option<String>>(7)?,
        "host": r.get::<_, Option<String>>(8)?,
        "branch": r.get::<_, Option<String>>(9)?,
        "output_lines": r.get::<_, i64>(10)?,
    }))
}

fn search(db: &Connection, q: &Query, dates: &Dates) -> anyhow::Result<Value> {
    let t = Instant::now();
    let (clause, args) = filters(q, dates.start());
    let re = match (&q.query, q.regex) {
        (Some(r), true) => Some(build_regex(r).map_err(|e| anyhow::anyhow!(e.message))?),
        _ => None,
    };
    let outcols = if q.output || re.is_some() {
        ", out_head, out_tail"
    } else {
        ", '', ''"
    };
    // Regex and unique: stream newest first through the SQL-filtered rows (regex test and
    // dedupe in Rust), stop at `limit` results.
    let stream = re.is_some() || q.unique;
    let sql_limit = if stream { i64::MAX } else { q.limit as i64 };
    let sql = format!(
        "SELECT {}{outcols} FROM cmd {clause} ORDER BY id DESC LIMIT {sql_limit}",
        cols(dates.start())
    );
    let mut st = db.prepare_cached(&sql)?;
    let mut rows = st.query(params_from_iter(args.iter()))?;
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut scanned = 0u64;
    while let Some(r) = rows.next()? {
        scanned += 1;
        if scanned > 5_000_000 {
            break;
        }
        if stream {
            let cmd = r.get_ref(1)?.as_str()?;
            if q.unique && seen.contains(cmd) {
                continue;
            }
            if let Some(re) = &re {
                let hit = re.is_match(cmd)
                    || (q.output
                        && (re.is_match(r.get_ref(11)?.as_str()?)
                            || re.is_match(r.get_ref(12)?.as_str()?)));
                if !hit {
                    continue;
                }
            }
            if q.unique {
                seen.insert(cmd.to_owned());
            }
        }
        let mut e = row_json(r)?;
        if q.output {
            e["output_head"] = json!(r.get::<_, String>(11)?);
            e["output_tail"] = json!(r.get::<_, String>(12)?);
        }
        out.push(e);
        if out.len() >= q.limit {
            break;
        }
    }
    Ok(json!({ "entries": out, "scanned": scanned, "ms": t.elapsed().as_secs_f64() * 1000.0 }))
}

fn get(db: &Connection, id: i64, dates: &Dates) -> anyhow::Result<Value> {
    let mut st = db.prepare_cached(&format!(
        "SELECT {}, out_head, out_tail FROM cmd WHERE id = ?",
        cols(dates.start())
    ))?;
    let mut rows = st.query([id])?;
    let Some(r) = rows.next()? else {
        anyhow::bail!("no history entry {id}");
    };
    let mut e = row_json(r)?;
    e["output_head"] = json!(r.get::<_, String>(11)?);
    e["output_tail"] = json!(r.get::<_, String>(12)?);
    Ok(json!({ "entry": e }))
}

fn delete(db: &Connection, q: &Query, id: Option<i64>, dates: &Dates) -> anyhow::Result<Value> {
    let n = match id {
        Some(id) => db.execute("DELETE FROM cmd WHERE id = ?", [id])?,
        None => {
            if q.regex {
                anyhow::bail!("delete takes plain queries only");
            }
            let (clause, args) = filters(q, dates.start());
            if clause.is_empty() {
                anyhow::bail!("refusing to delete everything without a filter (use all=true)");
            }
            db.execute(
                &format!("DELETE FROM cmd {clause}"),
                params_from_iter(args.iter()),
            )?
        }
    };
    let _ = db.execute_batch("PRAGMA incremental_vacuum;");
    Ok(json!({ "deleted": n }))
}

fn db_bytes(db: &Connection) -> rusqlite::Result<u64> {
    let pages: i64 = db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let free: i64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let size: i64 = db.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    Ok(((pages - free).max(0) * size) as u64)
}

/// Drop entries past the retention age, then the oldest until the database fits `max_bytes`.
fn prune(db: &Connection, cfg: &Cfg) -> rusqlite::Result<u64> {
    let now = crate::shareclock::now();
    prune_at(db, cfg, now_ms(), &Dates::new(db, &now)?)
}

#[cfg(test)]
mod clock_tests;

const DAY_MS: i64 = 86_400_000;
/// More time than this between two looks at the clock is a wrong clock (an empty battery, a test
/// with another date) or a very long break.
const LEAP_MS: i64 = 180 * DAY_MS;
/// A clock that keeps running this long after a leap is right.
const LEAP_PROOF_MS: i64 = 7 * DAY_MS;

/// May entries be dropped by age? One start with a clock that is years ahead would otherwise
/// delete the whole history. After a leap nothing expires for a week; then the clock is believed.
fn clock_is_plausible(db: &Connection, now: i64) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    db.execute_batch("CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value INTEGER)")?;
    let get = |key: &str| -> rusqlite::Result<Option<i64>> {
        db.query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0))
            .optional()
    };
    let set = |key: &str, v: i64| {
        db.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?, ?)",
            rusqlite::params![key, v],
        )
    };
    let seen = match get("clock_ms")? {
        Some(t) => t,
        // A history from before this check: its newest entry.
        None => db
            .query_row("SELECT MAX(start_ms) FROM cmd", [], |r| {
                r.get::<_, Option<i64>>(0)
            })?
            .unwrap_or(now),
    };
    if now - seen > LEAP_MS {
        match get("leap_ms")? {
            Some(leap) if now - leap >= LEAP_PROOF_MS => {}
            Some(leap) if now >= leap => return Ok(false),
            _ => {
                set("leap_ms", now)?;
                crate::log("history: the clock jumped far ahead; nothing expires for a week");
                return Ok(false);
            }
        }
    }
    db.execute("DELETE FROM meta WHERE key = 'leap_ms'", [])?;
    set("clock_ms", now)?;
    Ok(true)
}

fn prune_at(db: &Connection, cfg: &Cfg, now: i64, dates: &Dates) -> rusqlite::Result<u64> {
    let mut n = 0u64;
    if cfg.retention_days > 0 && clock_is_plausible(db, now)? {
        let cut = now - (cfg.retention_days as i64) * DAY_MS;
        n += db.execute(
            &format!("DELETE FROM cmd WHERE {} < ?", dates.start()),
            [cut],
        )? as u64;
    }
    for _ in 0..64 {
        if db_bytes(db)? <= cfg.max_bytes {
            break;
        }
        let count: i64 = db.query_row("SELECT COUNT(*) FROM cmd", [], |r| r.get(0))?;
        if count == 0 {
            break;
        }
        let k = (count / 10).max(1);
        n += db.execute(
            "DELETE FROM cmd WHERE id IN (SELECT id FROM cmd ORDER BY id LIMIT ?)",
            [k],
        )? as u64;
    }
    if n > 0 {
        db.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);")?;
    }
    Ok(n)
}

fn stats(db: &Connection, path: &Path, dates: &Dates) -> anyhow::Result<Value> {
    let (count, oldest, newest): (i64, Option<i64>, Option<i64>) = db.query_row(
        &format!(
            "SELECT COUNT(*), MIN({0}), MAX({0}) FROM cmd",
            dates.start()
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let file = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
        + std::fs::metadata(format!("{}-wal", path.display()))
            .map(|m| m.len())
            .unwrap_or(0);
    Ok(json!({
        "count": count,
        "bytes": db_bytes(db)?,
        "file_bytes": file,
        "oldest": oldest,
        "newest": newest,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> lb_common::testdir::TestDir {
        lb_common::testdir::TestDir::new(&format!("h-{name}"))
    }

    fn rec(cmd: &str, cwd: &str, exit: i32, start_ms: i64) -> Record {
        Record {
            command: cmd.into(),
            cwd: Some(cwd.into()),
            exit: Some(exit),
            start_ms,
            up_ms: None,
            dur_ms: Some(5),
            pane: "p1".into(),
            session: Some("main".into()),
            host: "h".into(),
            branch: Some("main".into()),
            head: format!("output of {cmd}"),
            tail: String::new(),
            out_lines: 1,
        }
    }

    fn entries(v: &Value) -> Vec<String> {
        v["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["command"].as_str().unwrap().to_string())
            .collect()
    }

    fn wait_count(h: &History, n: i64) {
        let t = Instant::now();
        while h.stats().unwrap()["count"].as_i64().unwrap() < n {
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn db_is_private_and_fts_queries_work() {
        let d = tmp("fts");
        let h = History::open(&d, &json!({}));
        let s = h.current_settings();
        let now = now_ms();
        h.submit(
            rec("cargo build --release", "/w/a", 0, now - 3000),
            s.clone(),
        );
        h.submit(rec("git status", "/w/a/sub", 0, now - 2000), s.clone());
        h.submit(
            rec("cargo test -p lb_server", "/w/b", 101, now - 1000),
            s.clone(),
        );
        h.submit(rec("ls", "/w/b", 0, now), s.clone());
        h.submit(rec("cargo build --release", "/w/a", 0, now), s.clone());
        let all = h
            .search(Query {
                limit: 100,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&all).len(), 5);
        assert_eq!(entries(&all)[0], "cargo build --release");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["history.db", "history.db-wal"] {
                let m = std::fs::metadata(d.join(f)).unwrap().permissions().mode();
                assert_eq!(m & 0o777, 0o600, "{f}");
            }
        }
        let q = |query: &str| Query {
            query: Some(query.into()),
            limit: 100,
            ..Default::default()
        };
        // Substring (trigram), case-insensitive, all terms.
        assert_eq!(entries(&h.search(q("BUILD")).unwrap()).len(), 2);
        assert_eq!(
            entries(&h.search(q("cargo lb_ser")).unwrap()),
            ["cargo test -p lb_server"]
        );
        // Short terms use LIKE.
        assert_eq!(entries(&h.search(q("ls")).unwrap()), ["ls"]);
        // Odd FTS syntax is just text.
        assert!(entries(&h.search(q("\"a OR b* NEAR(")).unwrap()).is_empty());
        // Filters.
        let f = h
            .search(Query {
                failed: true,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&f), ["cargo test -p lb_server"]);
        let c = h
            .search(Query {
                cwd: Some("/w/a".into()),
                under: true,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&c).len(), 3);
        let c = h
            .search(Query {
                cwd: Some("/w/a".into()),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&c).len(), 2);
        let since = h
            .search(Query {
                since_ms: Some(now - 1500),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&since).len(), 3);
        // Unique: newest first, counted.
        let u = h
            .search(Query {
                unique: true,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&u).len(), 4);
        assert_eq!(u["entries"][0]["command"], "cargo build --release");
        assert_eq!(u["entries"][0]["start"], json!(now));
        // Regex and output search.
        let r = h
            .search(Query {
                query: Some(r"^cargo (build|test)".into()),
                regex: true,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&r).len(), 3);
        let o = h
            .search(Query {
                query: Some("output of git".into()),
                output: true,
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(entries(&o), ["git status"]);
        assert_eq!(o["entries"][0]["output_head"], "output of git status");
        // Get / delete.
        let id = o["entries"][0]["id"].as_i64().unwrap();
        assert_eq!(h.get(id).unwrap()["entry"]["command"], "git status");
        assert_eq!(h.delete(Query::default(), Some(id)).unwrap()["deleted"], 1);
        assert!(h.get(id).is_err());
        assert!(entries(&h.search(q("status")).unwrap()).is_empty());
        h.close();
    }

    #[test]
    fn excludes_redaction_and_retention() {
        let d = tmp("excl");
        let h = History::open(
            &d,
            &json!({ "history": { "exclude": ["^deploy-prod"], "retention_days": 30 } }),
        );
        let s = h.current_settings();
        let now = now_ms();
        for c in [
            "export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "curl -H 'Authorization: Bearer abc.def.ghi'",
            "mysql --password=hunter2 db",
            "git clone https://user:pw@example.com/r.git",
            "deploy-prod now",
            "aws s3 ls # AKIAABCDEFGHIJKLMNOP",
        ] {
            h.submit(rec(c, "/", 0, now), s.clone());
        }
        let mut leak = rec("cat .env", "/", 0, now);
        leak.head = "API_KEY=sk-ant-0123456789abcdefghijklmn\nok line".into();
        h.submit(leak, s.clone());
        h.submit(rec("echo fine", "/", 0, now), s.clone());
        // Too old for 30 days.
        h.submit(rec("old command", "/", 0, now - 40 * 86_400_000), s.clone());
        let all = h
            .search(Query {
                limit: 100,
                output: true,
                ..Default::default()
            })
            .unwrap();
        let cmds = entries(&all);
        assert!(cmds.contains(&"cat .env".to_string()), "{cmds:?}");
        assert!(cmds.contains(&"echo fine".to_string()));
        assert_eq!(cmds.len(), 3, "{cmds:?}");
        let env = all["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["command"] == "cat .env")
            .unwrap();
        let out = env["output_head"].as_str().unwrap();
        assert!(!out.contains("sk-ant"), "{out}");
        assert!(
            out.contains("[redacted]") && out.contains("ok line"),
            "{out}"
        );
        // Retention: pruning removes the old entry.
        assert_eq!(h.prune().unwrap()["deleted"], 1);
        assert_eq!(
            entries(
                &h.search(Query {
                    limit: 100,
                    ..Default::default()
                })
                .unwrap()
            )
            .len(),
            2
        );
        h.close();
    }

    /// redteam: FTS5 query syntax in user queries is matched literally, never parsed.
    #[test]
    fn fts_syntax_in_queries_is_literal() {
        let d = tmp("ftsinj");
        let h = History::open(&d, &json!({}));
        let s = h.current_settings();
        h.submit(rec("echo plain", "/", 0, now_ms()), s.clone());
        h.submit(rec("echo a\"b NEAR(x y) command:z", "/", 0, now_ms()), s);
        wait_count(&h, 2);
        for q in [
            "\"",
            "\"\"\"",
            "NEAR(",
            "command:",
            "*",
            "^ech",
            "a\"b",
            "x) OR (y",
            "'; DROP TABLE cmd; --",
            "%",
            "_",
            "\\",
        ] {
            for output in [false, true] {
                let r = h.search(Query {
                    query: Some(q.into()),
                    output,
                    limit: 10,
                    ..Default::default()
                });
                let r = r.unwrap_or_else(|e| panic!("{q:?}: {}", e.message));
                let n = entries(&r).len();
                let want = usize::from(matches!(q, "\"" | "NEAR(" | "command:" | "a\"b"));
                assert_eq!(n, want, "{q:?} output={output}: {r}");
            }
        }
        assert_eq!(h.stats().unwrap()["count"], 2);
        h.close();
    }

    /// redteam: commonly typed secret forms the default patterns used to miss.
    #[test]
    fn default_excludes_cover_common_secret_forms() {
        let cfg = Cfg::from(&json!({}));
        for c in [
            "export AWS_SECRET_ACCESS_KEY=abc",
            "FOO_TOKEN=x make deploy",
            "env GITHUB_TOKEN=x gh pr list",
            "$env:API_KEY=\"x\"",
            "vault write auth --client-secret s3cr3t",
            "npm publish --auth-token abcdef",
            "set -gx OPENAI_API_KEY abc",
            "set -x DB_PASSWORD hunter2",
            "curl -u admin:hunter2 https://example.com",
            "curl --user=admin:hunter2 https://example.com",
            "curl -s -uadmin:hunter2 https://example.com",
            "stripe login --api-key sk_live_0123456789abcdefABCD",
            "huggingface-cli login hf_abcdefghijklmnopqrstuvwxyz012345",
        ] {
            assert!(cfg.excluded(c), "not excluded: {c}");
        }
        // No false positives on everyday commands.
        for c in [
            "docker run -u 1000:1000 alpine",
            "curl -u admin https://example.com",
            "set -x",
            "git log --oneline",
            "export PATH=$PATH:/opt/bin",
            "grep -r token src/",
        ] {
            assert!(!cfg.excluded(c), "excluded: {c}");
        }
        // One match never swallows the key of another (history_secrets fuzz target).
        for (inp, gone) in [
            ("token= --password hunter2 ok", "hunter2"),
            ("secret: --api-key=sk9x9x9 ok", "sk9x9x9"),
            ("password= AWS_SECRET_ACCESS_KEY=\"q1w2e3\" ok", "q1w2e3"),
            (
                "?token=\" export AWS_SECRET_ACCESS_KEY=\"q1w2e3\" ok",
                "q1w2e3",
            ),
        ] {
            let mut t = inp.to_string();
            cfg.redact(&mut t);
            assert!(!t.contains(gone) && t.ends_with(" ok"), "{inp:?} -> {t:?}");
        }
        // Searching inside earlier matches stays fast on hostile output (8 KiB, many matches).
        for unit in ["token=x ", "curl -u a:b ", "\"token=\" ", "password: "] {
            let mut t = unit.repeat(8192 / unit.len());
            let t0 = std::time::Instant::now();
            cfg.redact(&mut t);
            assert!(
                t0.elapsed() < std::time::Duration::from_secs(2),
                "{unit:?} took {:?}",
                t0.elapsed()
            );
        }
        // Quoted values go whole; PEM bodies go whole, even split by head/tail.
        let mut t = "TOKEN=\"two words\" done".to_string();
        cfg.redact(&mut t);
        assert!(!t.contains("words"), "{t}");
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\nQUJDREVGR0g=\n-----END OPENSSH PRIVATE KEY-----\nafter";
        let mut t = format!("before\n{key}");
        cfg.redact(&mut t);
        assert!(!t.contains("b3BlbnNz") && !t.contains("QUJD"), "{t}");
        assert!(t.contains("before") && t.contains("after"), "{t}");
        let mut head = "x\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA".to_string();
        let mut tail = "c2VjcmV0Ym9keQ==\n-----END RSA PRIVATE KEY-----\n$ ".to_string();
        cfg.redact(&mut head);
        cfg.redact(&mut tail);
        assert!(
            !head.contains("MIIE") && !tail.contains("c2Vj"),
            "{head} / {tail}"
        );
        assert!(tail.ends_with("$ "), "{tail}");
        // A secret near the front of an over-long tail is redacted before the tail is clipped.
        let mut r = rec("make", "/", 0, 1);
        r.tail = format!("API_KEY={}\n{}", "Z".repeat(64), "y".repeat(MAX_SIDE_BYTES));
        let mut out = Vec::new();
        push_filtered(&cfg, r, &mut out);
        assert!(!out[0].tail.contains("ZZZZ"), "secret survived the clip");
        assert_eq!(scrub_for_fuzz("export TOKEN=x", ""), None);
        let (c, o) = scrub_for_fuzz("cat .env", "API_KEY=abc\nok").unwrap();
        assert_eq!((c.as_str(), o.as_str()), ("cat .env", "[redacted]\nok"));
    }

    #[test]
    fn size_cap_prunes_oldest() {
        let d = tmp("size");
        let h = History::open(&d, &json!({ "history": { "max_mb": 1 } }));
        let s = h.current_settings();
        let now = now_ms();
        for i in 0..3000 {
            let mut r = rec(&format!("cmd number {i}"), "/", 0, now + i);
            r.head = format!("{i} ").repeat(200);
            h.submit(r, s.clone());
            if i % 500 == 499 {
                // Let the writer keep up (the queue is bounded; drops are counted, not here).
                wait_count(&h, 1);
                let _ = h.stats();
            }
        }
        h.prune().unwrap();
        let st = h.stats().unwrap();
        assert!(st["bytes"].as_u64().unwrap() <= 1024 * 1024, "{st}");
        let newest = h
            .search(Query {
                limit: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(newest["entries"][0]["command"], "cmd number 2999");
        assert!(st["count"].as_i64().unwrap() < 3000);
        h.close();
    }

    /// Insert and search cost; the module documentation has a result.
    /// `cargo test -p lb_server --release --lib history::tests::bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench() {
        let d = tmp("bench");
        let h = History::open(&d, &json!({}));
        let s = h.current_settings();
        let n = 100_000;
        let now = now_ms();
        let t = Instant::now();
        let mut submit_max = Duration::ZERO;
        for i in 0..n {
            let mut r = rec(
                &format!("cargo build -p crate{} --release", i % 977),
                "/w",
                (i % 9 == 0) as i32,
                now + i,
            );
            r.head = format!("Compiling crate{i} v0.1.0\nwarning: unused {i}\n").repeat(5);
            r.tail = "Finished release in 3.2s".into();
            let t1 = Instant::now();
            h.submit(r, s.clone());
            submit_max = submit_max.max(t1.elapsed());
            if i % 2000 == 1999 {
                let _ = h.stats(); // pace: stay under the queue bound
            }
        }
        let st = h.stats().unwrap();
        let ins = t.elapsed();
        println!(
            "insert {n}: {:?} total, {:.1} us/record end to end, submit() max {:?}, dropped {}, db {:.1} MB",
            ins,
            ins.as_secs_f64() * 1e6 / n as f64,
            submit_max,
            st["dropped"],
            st["file_bytes"].as_f64().unwrap() / 1e6
        );
        for (label, q) in [
            (
                "substring 'crate97 '",
                Query {
                    query: Some("crate97 ".into()),
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "term in every row 'cargo'",
                Query {
                    query: Some("cargo".into()),
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "2 terms",
                Query {
                    query: Some("build crate12".into()),
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "unique 1000 (977 distinct: full scan)",
                Query {
                    unique: true,
                    limit: 1000,
                    ..Default::default()
                },
            ),
            (
                "unique 100",
                Query {
                    unique: true,
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "failed + cwd",
                Query {
                    failed: true,
                    cwd: Some("/w".into()),
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "output words",
                Query {
                    query: Some("unused 99999".into()),
                    output: true,
                    limit: 100,
                    ..Default::default()
                },
            ),
            (
                "regex",
                Query {
                    query: Some(r"crate9\d\d ".into()),
                    regex: true,
                    limit: 100,
                    ..Default::default()
                },
            ),
        ] {
            let t = Instant::now();
            let v = h.search(q).unwrap();
            println!(
                "search {label}: {} hits in {:?}",
                v["entries"].as_array().unwrap().len(),
                t.elapsed()
            );
        }
        h.close();
    }
}
