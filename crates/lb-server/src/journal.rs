//! Crash-only persistence: a write-ahead journal of model mutations plus periodic snapshots.
//!
//! Files in `$LADYBIRD_HOME`:
//! - `state.json`: the snapshot. The [`Model`] as JSON plus `"journal_gen": G` (older files have
//!   no `journal_gen` and read as generation 0, so pre-journal homes load unchanged), and
//!   `"saved_by"`: the version of the server.
//! - `state.journal`: header `b"LBJRNL01"` + `u64 LE` generation, then records:
//!   `u32 LE len`, `u32 LE crc32(payload)`, `payload` (one JSON [`Batch`] of [`Op`]s).
//!
//! Recovery: read the snapshot; if the journal's generation equals the snapshot's, replay its
//! records in order and stop at the first torn or bad-CRC record. One record is one commit, so
//! the result is always a prefix of the committed history.
//!
//! Compaction: write a snapshot with generation G+1 (atomic rename), then a fresh, empty journal
//! with generation G+1 (atomic rename). A crash between the two leaves a journal of generation G,
//! which is ignored: its records are already in the snapshot. The first commit of every run is a
//! compaction, so an old journal (possibly with a torn tail) is never appended to.
//!
//! Durability of replies: a request that changed the model is answered only after the commit that
//! contains its change is fsynced ([`Journal::reply`]). Commits are batched: background changes
//! (titles, statuses) wait at most [`BATCH`] for company; a waiting reply makes the writer commit
//! at once, and replies queued behind one fsync all go out together.

use crate::conn::ConnQueue;
use crate::server::{Model, Server, write_atomic};
use lb_proto::model::{Pane, Session};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};

pub const SNAPSHOT: &str = "state.json";
pub const JOURNAL: &str = "state.journal";
/// Longest a background change waits to be batched with others before its fsync.
pub const BATCH: Duration = Duration::from_millis(50);
/// Compact once the journal is this big (`LADYBIRD_JOURNAL_COMPACT_BYTES` overrides, for tests).
const COMPACT_BYTES: u64 = 1 << 20;
/// ... or this old and non-empty.
const COMPACT_AGE: Duration = Duration::from_secs(600);

/// Model fields that are not sessions or panes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub version: u32,
    pub shells: BTreeSet<u32>,
    pub next_session: u64,
    pub next_tab: u64,
    pub next_pane: u32,
    pub active_session: Option<String>,
    /// Per-pane restore behaviour (v0.6, workspace.rs). Older servers ignore the field. Pairs,
    /// not a map: `Op` is internally tagged, and serde cannot read integer map keys there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub restore: Vec<(u32, crate::workspace::PaneRestore)>,
    /// Agents that run in shells (typed.rs), in pairs for the same reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typed: Vec<(u32, crate::resume::Typed)>,
}

impl Meta {
    fn of(m: &Model) -> Meta {
        Meta {
            version: m.version,
            shells: m.shells.clone(),
            next_session: m.next_session,
            next_tab: m.next_tab,
            next_pane: m.next_pane,
            active_session: m.active_session.clone(),
            restore: crate::workspace::live_restore(m),
            typed: m.typed.clone().into_iter().collect(),
        }
    }
}

/// One model mutation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Insert or replace (by id).
    Session {
        session: Box<Session>,
    },
    SessionDel {
        id: String,
    },
    /// Session order after this batch.
    Order {
        ids: Vec<String>,
    },
    Pane {
        num: u32,
        pane: Box<Pane>,
    },
    PaneDel {
        num: u32,
    },
    Meta {
        meta: Meta,
    },
}

/// One journal record: everything committed by one fsync.
#[derive(Debug, Serialize, Deserialize)]
pub struct Batch {
    pub seq: u64,
    pub ops: Vec<Op>,
}

/// Apply one op to a model.
pub fn apply(m: &mut Model, op: Op) {
    match op {
        Op::Session { session } => match m.sessions.iter_mut().find(|s| s.id == session.id) {
            Some(s) => *s = *session,
            None => m.sessions.push(*session),
        },
        Op::SessionDel { id } => m.sessions.retain(|s| s.id != id),
        Op::Order { ids } => {
            let pos = |id: &str| ids.iter().position(|x| x == id).unwrap_or(usize::MAX);
            m.sessions.sort_by_key(|s| pos(&s.id));
        }
        Op::Pane { num, pane } => {
            m.panes.insert(num, *pane);
        }
        Op::PaneDel { num } => {
            m.panes.remove(&num);
        }
        Op::Meta { meta } => {
            m.version = meta.version;
            m.shells = meta.shells;
            m.next_session = meta.next_session;
            m.next_tab = meta.next_tab;
            m.next_pane = meta.next_pane;
            m.active_session = meta.active_session;
            m.restore = meta.restore.into_iter().collect();
            m.typed = meta.typed.into_iter().collect();
        }
    }
}

/// Ops that turn `base` into `cur`; `base` is updated to equal `cur` (cloning only what changed).
pub fn diff(base: &mut Model, cur: &Model) -> Vec<Op> {
    let mut ops = Vec::new();
    for s in &cur.sessions {
        if base.sessions.iter().find(|b| b.id == s.id) != Some(s) {
            ops.push(Op::Session {
                session: Box::new(s.clone()),
            });
        }
    }
    for b in &base.sessions {
        if !cur.sessions.iter().any(|s| s.id == b.id) {
            ops.push(Op::SessionDel { id: b.id.clone() });
        }
    }
    let same_order = base.sessions.len() == cur.sessions.len()
        && base
            .sessions
            .iter()
            .zip(&cur.sessions)
            .all(|(a, b)| a.id == b.id);
    if !same_order {
        ops.push(Op::Order {
            ids: cur.sessions.iter().map(|s| s.id.clone()).collect(),
        });
    }
    for (&num, p) in &cur.panes {
        if base.panes.get(&num) != Some(p) {
            ops.push(Op::Pane {
                num,
                pane: Box::new(p.clone()),
            });
        }
    }
    for &num in base.panes.keys() {
        if !cur.panes.contains_key(&num) {
            ops.push(Op::PaneDel { num });
        }
    }
    let meta = Meta::of(cur);
    if meta != Meta::of(base) {
        ops.push(Op::Meta { meta });
    }
    for op in &ops {
        apply(base, op.clone());
    }
    ops
}

pub use lb_proto::wal::{HEADER_LEN, Stop, crc32, encode_record};

/// Batches of a journal body (after the header), in order, up to the first torn or bad record
/// (an undecodable payload counts as bad).
pub fn records(body: &[u8]) -> (Vec<Batch>, Stop) {
    let (payloads, mut stop, _) = lb_proto::wal::split_records(body);
    let mut out = Vec::with_capacity(payloads.len());
    for p in payloads {
        match serde_json::from_slice::<Batch>(p) {
            Ok(b) => out.push(b),
            Err(_) => {
                stop = Stop::Bad;
                break;
            }
        }
    }
    (out, stop)
}

/// A copy of `state.json`, written after every compaction: what [`load`] falls back to when
/// `state.json` cannot be read. The journal continues it just as well.
pub const PREVIOUS: &str = "state.json.prev";

/// What [`load`] found.
#[derive(Debug)]
pub struct Loaded {
    pub model: Model,
    pub generation: u64,
    pub replayed: usize,
    pub stop: Stop,
    /// A state file was damaged. What happened and what may be missing, for the user.
    pub recovered: Option<String>,
}

/// Generation recorded in a snapshot (0 for pre-journal `state.json`).
fn snapshot_gen(v: &Value) -> u64 {
    v.get("journal_gen").and_then(Value::as_u64).unwrap_or(0)
}

/// A snapshot file: the model and its generation.
fn read_snapshot(path: &Path) -> std::io::Result<(Model, u64)> {
    parse(&std::fs::read(path)?)
}

fn parse(raw: &[u8]) -> std::io::Result<(Model, u64)> {
    let v: Value = serde_json::from_slice(raw)?;
    let generation = snapshot_gen(&v);
    Ok((serde_json::from_value::<Model>(v)?, generation))
}

/// Rename `home/name` to `name.bad` (or `.bad.1` ... `.bad.9`, so an earlier one is not lost
/// while there is a free name). Returns the new name.
pub fn set_aside(home: &Path, name: &str) -> Option<String> {
    let from = home.join(name);
    std::fs::symlink_metadata(&from).ok()?;
    let to = bad_name(home, name);
    std::fs::rename(from, home.join(&to)).ok().map(|_| to)
}

fn bad_name(home: &Path, name: &str) -> String {
    std::iter::once(format!("{name}.bad"))
        .chain((1..9).map(|i| format!("{name}.bad.{i}")))
        .find(|n| std::fs::symlink_metadata(home.join(n)).is_err())
        .unwrap_or_else(|| format!("{name}.bad.9"))
}

/// A new 0600 file, without the fsync of `write_atomic` (nothing depends on it after a crash).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)?.write_all(bytes)
}

/// Like [`set_aside`], but the file itself stays in use.
fn keep_damaged(home: &Path, name: &str, bytes: &[u8]) -> Option<String> {
    let to = bad_name(home, name);
    write_private(&home.join(&to), bytes).ok().map(|()| to)
}

/// Before a start that ignores the saved state (`--no-restore`): keep it as `state.json.old`
/// and `state.journal.old` instead of overwriting it with the empty one.
pub fn keep_old(home: &Path) {
    if std::fs::symlink_metadata(home.join(SNAPSHOT)).is_err() {
        return;
    }
    match std::fs::rename(home.join(SNAPSHOT), home.join("state.json.old")) {
        Ok(()) => {
            let _ = std::fs::remove_file(home.join("state.journal.old"));
            let _ = std::fs::rename(home.join(JOURNAL), home.join("state.journal.old"));
            crate::log("starting empty; the saved sessions are kept in state.json.old");
        }
        Err(e) => crate::log(&format!("{SNAPSHOT}: {e}")),
    }
}

/// Last good snapshot plus the journal replayed onto it. `None`: nothing to restore. A snapshot
/// that cannot be read (damaged, or an I/O error: the next save would replace it either way) is
/// moved aside, never overwritten, and its copy [`PREVIOUS`] takes its place.
pub fn load(home: &Path) -> Option<Loaded> {
    let mut trouble: Vec<String> = Vec::new();
    let (mut model, generation) = match read_snapshot(&home.join(SNAPSHOT)) {
        Ok(x) => x,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            let kept = set_aside(home, SNAPSHOT).unwrap_or_else(|| SNAPSHOT.into());
            let copy = std::fs::read(home.join(PREVIOUS)).and_then(|raw| Ok((parse(&raw)?, raw)));
            let text = format!("{SNAPSHOT} could not be read ({e}) and is kept as {kept}.");
            match copy {
                Ok((snapshot, raw)) => {
                    // Back in place at once, so a crash before the next save changes nothing.
                    if let Err(e) = write_atomic(&home.join(SNAPSHOT), &raw, 0o600) {
                        crate::log(&format!("{SNAPSHOT}: {e}"));
                    }
                    // The journal continues the copy, unless a crash came between the two.
                    let complete = std::fs::read(home.join(JOURNAL))
                        .is_ok_and(|j| lb_proto::wal::parse_header(&j) == Some(snapshot.1));
                    trouble.push(format!(
                        "{text} Your sessions come from its copy{}",
                        if complete {
                            "."
                        } else {
                            ", so the latest changes may be missing."
                        }
                    ));
                    snapshot
                }
                Err(_) => {
                    set_aside(home, JOURNAL);
                    trouble.push(format!(
                        "{text} There is no copy of it, so Ladybird started empty."
                    ));
                    Default::default()
                }
            }
        }
    };
    let mut replayed = 0;
    let mut stop = Stop::End;
    if let Ok(j) = std::fs::read(home.join(JOURNAL)) {
        let header = lb_proto::wal::parse_header(&j);
        if header == Some(generation) {
            let (batches, s) = records(&j[HEADER_LEN..]);
            stop = s;
            replayed = batches.len();
            for b in batches {
                for op in b.ops {
                    apply(&mut model, op);
                }
            }
            if stop != Stop::End {
                crate::log(&format!(
                    "journal: replayed {replayed} records, stopped at a {} record",
                    if stop == Stop::Torn { "torn" } else { "bad" }
                ));
            }
        } else if header.is_none() {
            // It is created together with its header, so even an empty one is damage.
            stop = Stop::Bad;
        }
        // A torn last record is what a crash leaves. Anything else is damage: the next save
        // starts a new journal, so keep this one.
        if stop == Stop::Bad {
            let kept = if j.is_empty() {
                None
            } else {
                keep_damaged(home, JOURNAL, &j)
            };
            trouble.push(format!(
                "{JOURNAL} is damaged after {replayed} good changes, so later ones may be \
                 missing.{}",
                kept.map(|k| format!(" It is kept as {k}."))
                    .unwrap_or_default()
            ));
        }
    }
    let recovered = (!trouble.is_empty()).then(|| trouble.join(" "));
    if let Some(t) = &recovered {
        crate::log(t);
    }
    Some(Loaded {
        model,
        generation,
        replayed,
        stop,
        recovered,
    })
}

/// Copy the snapshot just written to [`PREVIOUS`]: a file of its own, so damage to one does not
/// reach the other. Only a snapshot that reads back replaces the last copy. Best effort: without
/// it a damaged `state.json` has no fallback, nothing else changes.
fn keep_copy(home: &Path) {
    let tmp = home.join(format!(".{PREVIOUS}.tmp{}.0", std::process::id()));
    let copied = std::fs::read(home.join(SNAPSHOT))
        .and_then(|raw| {
            parse(&raw)?;
            write_private(&tmp, &raw)
        })
        .and_then(|()| std::fs::rename(&tmp, home.join(PREVIOUS)));
    if copied.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// fsync. On macOS, plain `fsync` (survives a process crash and an OS crash); the snapshot,
/// written rarely, still gets F_FULLFSYNC through `write_atomic`.
fn sync(f: &File) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: fsync on a file descriptor we own for the duration of the call.
        if unsafe { libc::fsync(f.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        f.sync_data()
    }
}

/// Make renames in `dir` durable.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

struct Inner {
    /// Open journal (appending); `None` until the first commit of the run, which compacts.
    file: Option<File>,
    generation: u64,
    len: u64,
    /// The model as of the last commit.
    base: Model,
    seq: u64,
    compacted_at: Instant,
    gen_loaded: bool,
}

/// Counters for `lb doctor` / tests.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Stats {
    pub commits: u64,
    pub fsyncs: u64,
    pub compactions: u64,
    pub journal_bytes: u64,
    pub generation: u64,
}

/// Held replies of one connection: (change number to wait for, message), in order.
type Lane = VecDeque<(u64, Arc<str>)>;

pub struct Journal {
    home: PathBuf,
    inner: Mutex<Inner>,
    /// Bumped by every model change ([`Server::changed`]).
    changes: AtomicU64,
    /// Highest change number that is durable.
    committed: watch::Sender<u64>,
    /// A change is pending.
    pub wake: Notify,
    /// A reply is waiting for the next commit: don't batch.
    urgent: Notify,
    compact_bytes: u64,
    /// Replies held until their change is durable, per connection, in order.
    lanes: Mutex<HashMap<u64, Lane>>,
    stats: Mutex<Stats>,
}

impl Journal {
    pub fn new(home: &Path) -> Journal {
        let compact_bytes = std::env::var("LADYBIRD_JOURNAL_COMPACT_BYTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(COMPACT_BYTES);
        Journal {
            home: home.to_path_buf(),
            inner: Mutex::new(Inner {
                file: None,
                generation: 0,
                len: 0,
                base: Model::default(),
                seq: 0,
                compacted_at: Instant::now(),
                gen_loaded: false,
            }),
            changes: AtomicU64::new(0),
            committed: watch::Sender::new(0),
            wake: Notify::new(),
            urgent: Notify::new(),
            compact_bytes,
            lanes: Mutex::new(HashMap::new()),
            stats: Mutex::new(Stats::default()),
        }
    }

    /// Record a model change (after the model lock is released).
    pub fn note_change(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        self.wake.notify_one();
    }

    pub fn changes(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }

    pub fn committed(&self) -> u64 {
        *self.committed.borrow()
    }

    pub fn stats(&self) -> Stats {
        *self.stats.lock()
    }

    /// The restored generation (so the next compaction moves past it).
    pub fn set_loaded_gen(&self, generation: u64) {
        let mut i = self.inner.lock();
        i.generation = i.generation.max(generation);
        i.gen_loaded = true;
    }

    /// Make every change noted so far durable. Blocking (file I/O).
    pub fn commit(&self, model: &Mutex<Model>) -> std::io::Result<()> {
        let target = self.changes();
        let mut inner = self.inner.lock();
        if target <= self.committed() && inner.file.is_some() {
            return Ok(());
        }
        let r = self.commit_locked(&mut inner, model, false);
        // Never hold replies forever on an I/O error: it is logged, and the next commit retries
        // with a compaction.
        if r.is_err() {
            inner.file = None;
        }
        self.committed.send_if_modified(|c| {
            let up = target > *c;
            *c = (*c).max(target);
            up
        });
        r
    }

    /// Snapshot now and start a fresh journal (shutdown, `save_state`).
    pub fn compact(&self, model: &Mutex<Model>) -> std::io::Result<()> {
        let target = self.changes();
        let mut inner = self.inner.lock();
        let r = self.commit_locked(&mut inner, model, true);
        if r.is_err() {
            inner.file = None;
        }
        self.committed.send_if_modified(|c| {
            let up = target > *c;
            *c = (*c).max(target);
            up
        });
        r
    }

    fn commit_locked(
        &self,
        inner: &mut Inner,
        model: &Mutex<Model>,
        force_compact: bool,
    ) -> std::io::Result<()> {
        if !inner.gen_loaded {
            // Never restored (--no-restore, tests): continue after whatever is on disk.
            if let Ok(raw) = std::fs::read(self.home.join(SNAPSHOT))
                && let Ok(v) = serde_json::from_slice::<Value>(&raw)
            {
                inner.generation = inner.generation.max(snapshot_gen(&v));
            }
            inner.gen_loaded = true;
        }
        let due = inner.file.is_none()
            || force_compact
            || inner.len >= self.compact_bytes
            || (inner.len > HEADER_LEN as u64 && inner.compacted_at.elapsed() >= COMPACT_AGE);
        if due {
            return self.compact_locked(inner, model);
        }
        let ops = {
            let m = model.lock();
            diff(&mut inner.base, &m)
        };
        if ops.is_empty() {
            return Ok(());
        }
        inner.seq += 1;
        let payload = serde_json::to_vec(&Batch {
            seq: inner.seq,
            ops,
        })
        .map_err(std::io::Error::other)?;
        let mut rec = Vec::with_capacity(payload.len() + 8);
        encode_record(&payload, &mut rec);
        let f = inner
            .file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("journal closed"))?;
        f.write_all(&rec)?;
        sync(f)?;
        inner.len += rec.len() as u64;
        let mut st = self.stats.lock();
        st.commits += 1;
        st.fsyncs += 1;
        st.journal_bytes = inner.len;
        Ok(())
    }

    fn compact_locked(&self, inner: &mut Inner, model: &Mutex<Model>) -> std::io::Result<()> {
        let generation = inner.generation + 1;
        let (snapshot, bytes) = {
            let m = model.lock();
            let mut v = serde_json::to_value(&*m).map_err(std::io::Error::other)?;
            if let Value::Object(o) = &mut v {
                o.insert("journal_gen".into(), Value::from(generation));
                // For `backup` and for an `lb` that would start another server here.
                o.insert("saved_by".into(), Value::from(lb_proto::VERSION));
            }
            (
                m.clone(),
                serde_json::to_vec_pretty(&v).map_err(std::io::Error::other)?,
            )
        };
        inner.file = None;
        write_atomic(&self.home.join(SNAPSHOT), &bytes, 0o600)?;
        sync_dir(&self.home);
        keep_copy(&self.home);
        // The snapshot now covers everything: from here a crash restores it alone.
        inner.generation = generation;
        inner.base = snapshot;
        inner.seq = 0;
        let f = new_journal(&self.home, generation)?;
        inner.file = Some(f);
        inner.len = HEADER_LEN as u64;
        inner.compacted_at = Instant::now();
        let mut st = self.stats.lock();
        st.compactions += 1;
        st.fsyncs += 2;
        st.journal_bytes = inner.len;
        st.generation = generation;
        Ok(())
    }

    /// Wait until change `seq` is durable.
    pub async fn wait(&self, seq: u64) {
        let mut rx = self.committed.subscribe();
        if *rx.borrow() >= seq {
            return;
        }
        self.urgent.notify_one();
        self.wake.notify_one();
        let _ = rx.wait_for(|c| *c >= seq).await;
    }

    /// The replies to connection `id` that wait for a commit. None of them is sent while `f` runs.
    #[cfg(unix)]
    pub(crate) fn held(&self, id: u64, f: impl FnOnce()) -> Vec<Arc<str>> {
        let lanes = self.lanes.lock();
        f();
        let lane = lanes.get(&id).into_iter().flatten();
        lane.map(|(_, m)| m.clone()).collect()
    }

    /// Send a reply once change `seq` (0: none) is durable, in order with this connection's
    /// earlier held replies.
    pub fn reply(self: &Arc<Self>, conn: &Arc<ConnQueue>, seq: u64, msg: Arc<str>) {
        let mut lanes = self.lanes.lock();
        let idle = lanes.get(&conn.id).is_none_or(|q| q.is_empty());
        if idle && seq <= self.committed() {
            conn.push_json(msg);
            return;
        }
        let q = lanes.entry(conn.id).or_default();
        q.push_back((seq, msg));
        if q.len() > 1 {
            return; // a sender is already running for this lane
        }
        drop(lanes);
        let j = self.clone();
        let conn = conn.clone();
        tokio::spawn(async move {
            loop {
                let want = {
                    let lanes = j.lanes.lock();
                    match lanes.get(&conn.id).and_then(|q| q.front()) {
                        Some((s, _)) => *s,
                        None => return,
                    }
                };
                j.wait(want).await;
                let mut lanes = j.lanes.lock();
                let done = j.committed();
                let Some(q) = lanes.get_mut(&conn.id) else {
                    return;
                };
                while q.front().is_some_and(|(s, _)| *s <= done) {
                    if let Some((_, m)) = q.pop_front() {
                        conn.push_json(m);
                    }
                }
                if q.is_empty() {
                    lanes.remove(&conn.id);
                    return;
                }
            }
        });
    }
}

/// Write `state.journal` (header only) for `generation`, atomically, and return it open for appending.
fn new_journal(home: &Path, generation: u64) -> std::io::Result<File> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = home.join(format!(
        ".{JOURNAL}.tmp{}.{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let r = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(&lb_proto::wal::header(generation))?;
        sync(&f)?;
        std::fs::rename(&tmp, home.join(JOURNAL))?;
        sync_dir(home);
        Ok(f)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// A journal file: `(generation, body after the header)`.
pub fn inspect(path: &Path) -> std::io::Result<(u64, Vec<u8>)> {
    let mut f = File::open(path)?;
    let mut all = Vec::new();
    f.read_to_end(&mut all)?;
    let Some(generation) = lb_proto::wal::parse_header(&all) else {
        return Err(std::io::Error::other("not a ladybird journal"));
    };
    Ok((generation, all.split_off(HEADER_LEN)))
}

/// Requests that never change the model: they never wait for a commit, even when a background
/// change lands while they run.
pub fn read_only(method: &str) -> bool {
    matches!(
        method,
        "api.list"
            | "server.info"
            | "state.get"
            | "events.subscribe"
            | "events.unsubscribe"
            | "pane.capture"
            | "pane.lines"
            | "pane.get"
            | "pane.blocks"
            | "pane.input"
            | "attention.answer"
            | "pane.tap"
            | "pane.feed"
            | "presence.set"
            | "presence.list"
            | "share.create"
            | "push.status"
            | "push.key"
            | "push.subscribe"
            | "push.unsubscribe"
            | "push.test"
            | "share.hosts"
            | "share.host_add"
            | "share.host_remove"
            | "share.ls"
            | "share.revoke"
            | "pane.resize"
            | "conn.binary"
            | "conn.flow"
    ) || method.ends_with(".list")
        || method.ends_with(".get")
}

/// How long a failed save waits before it is tried again on its own (a new change tries at once).
pub const RETRY: Duration = Duration::from_secs(5);

/// The commit task: batches changes for at most [`BATCH`], or commits at once when a reply waits.
/// A failed commit (full disk, read-only home) is retried every [`RETRY`] until it works, so
/// changes made while saving was broken are not lost to a later crash.
pub async fn writer(srv: Arc<Server>) {
    let mut ready = Instant::now();
    let mut failing = false;
    loop {
        if failing {
            tokio::select! {
                _ = srv.journal.wake.notified() => {}
                _ = tokio::time::sleep(RETRY) => {}
            }
        } else {
            srv.journal.wake.notified().await;
        }
        let now = Instant::now();
        if ready > now {
            tokio::select! {
                _ = tokio::time::sleep(ready - now) => {}
                _ = srv.journal.urgent.notified() => {}
            }
        }
        if srv.shutting.load(Ordering::SeqCst) {
            return;
        }
        let s = srv.clone();
        let pass = srv.gate.enter_unhurried("saving").await;
        let ok = tokio::task::spawn_blocking(move || {
            let _pass = pass;
            let r = s.journal.commit(&s.model);
            let ok = r.is_ok();
            s.note_save(Saved::Layout, r);
            ok
        })
        .await
        .unwrap_or(false);
        failing = !ok;
        ready = Instant::now() + BATCH;
    }
}

/// What the server keeps on disk, for [`SaveHealth`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Saved {
    /// `state.json` and its journal.
    Layout,
    Scrollback,
    /// `history.db`.
    History,
    /// `server.json` (written once, at start).
    ServerFile,
    /// `fleets/*.json`.
    Fleets,
}

impl Saved {
    fn as_str(self) -> &'static str {
        match self {
            Saved::Layout => "layout",
            Saved::Scrollback => "scrollback",
            Saved::History => "command history",
            Saved::ServerFile => "server.json",
            Saved::Fleets => "fleets",
        }
    }
}

/// Whether saving works. A full disk must not be a line in a log nobody reads: `server.info` and
/// `lb doctor` show [`SaveHealth::error`], and clients get one notification when saving breaks and
/// one when it works again.
#[derive(Default)]
pub struct SaveHealth(Mutex<std::collections::BTreeMap<Saved, String>>);

/// A change worth telling the user about.
#[derive(Debug, PartialEq, Eq)]
pub enum SaveChange {
    Broke,
    Fixed,
}

impl SaveHealth {
    pub fn error(&self) -> Option<String> {
        let g = self.0.lock();
        (!g.is_empty()).then(|| {
            g.iter()
                .map(|(k, e)| format!("{}: {e}", k.as_str()))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    /// Record the result of one save. `Some` only when saving as a whole starts or stops failing.
    pub fn note(&self, what: Saved, r: &std::io::Result<()>) -> Option<SaveChange> {
        let mut g = self.0.lock();
        let was_ok = g.is_empty();
        match r {
            Ok(()) => {
                g.remove(&what);
                (!was_ok && g.is_empty()).then_some(SaveChange::Fixed)
            }
            Err(e) => {
                g.insert(what, e.to_string());
                was_ok.then_some(SaveChange::Broke)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(n: u32, title: &str) -> Pane {
        serde_json::from_value(serde_json::json!({
            "id": format!("p{n}"), "label": null, "title": title, "cwd": "/", "command": ["sh"],
            "pid": null, "cols": 80, "rows": 24, "agent": null, "exit_code": null, "resume": null,
            "status": {"state": "idle", "reason": null, "since": 0, "source": "heuristic"},
            "created_at": 0
        }))
        .unwrap()
    }

    fn session(id: &str, name: &str, pane: u32) -> Session {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "active_tab": null, "created_at": 0,
            "tabs": [{"id": format!("t{id}"), "title": "x", "layout": {"pane": format!("p{pane}")},
                      "active_pane": format!("p{pane}"), "zoomed": null}]
        }))
        .unwrap()
    }

    /// Small deterministic PRNG (xorshift64*).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn mutate(m: &mut Model, r: &mut Rng) {
        match r.below(6) {
            0 => {
                m.next_pane += 1;
                let n = m.next_pane;
                m.panes.insert(n, pane(n, "new"));
                m.next_session += 1;
                let sid = format!("s{}", m.next_session);
                m.sessions.push(session(&sid, "sess", n));
            }
            1 if !m.sessions.is_empty() => {
                let i = r.below(m.sessions.len() as u64) as usize;
                let s = m.sessions.remove(i);
                if let Some(n) = s.tabs[0]
                    .active_pane
                    .as_deref()
                    .and_then(lb_proto::model::pane_number)
                {
                    m.panes.remove(&n);
                }
            }
            2 if !m.sessions.is_empty() => {
                let i = r.below(m.sessions.len() as u64) as usize;
                m.sessions[i].name = format!("n{}", r.next());
            }
            3 if m.sessions.len() > 1 => {
                let s = m.sessions.remove(0);
                m.sessions.push(s);
            }
            4 if !m.panes.is_empty() => {
                let k: Vec<u32> = m.panes.keys().copied().collect();
                let n = k[r.below(k.len() as u64) as usize];
                if let Some(p) = m.panes.get_mut(&n) {
                    p.title = format!("t{}", r.next());
                }
            }
            _ => {
                m.active_session = m.sessions.first().map(|s| s.id.clone());
                m.shells.insert(r.below(9) as u32);
            }
        }
    }

    fn json(m: &Model) -> Value {
        serde_json::to_value(m).unwrap()
    }

    #[test]
    fn crc32_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn diff_then_apply_roundtrips() {
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        let mut cur = Model::default();
        let mut base = Model::default();
        let mut replica = Model::default();
        for _ in 0..2000 {
            for _ in 0..r.below(4) + 1 {
                mutate(&mut cur, &mut r);
            }
            let ops = diff(&mut base, &cur);
            assert_eq!(json(&base), json(&cur));
            for op in ops {
                apply(&mut replica, op);
            }
            assert_eq!(json(&replica), json(&cur));
        }
        assert!(diff(&mut base, &cur).is_empty());
    }

    /// Any truncation or single-byte corruption of a journal replays to exactly a prefix of the
    /// committed states.
    #[test]
    fn torn_and_corrupt_journals_replay_a_prefix() {
        let mut r = Rng(42);
        let mut cur = Model::default();
        let mut base = Model::default();
        let mut states = vec![json(&cur)];
        let mut body = Vec::new();
        let mut ends = vec![0usize];
        for seq in 1..=60 {
            mutate(&mut cur, &mut r);
            let ops = diff(&mut base, &cur);
            let payload = serde_json::to_vec(&Batch { seq, ops }).unwrap();
            encode_record(&payload, &mut body);
            ends.push(body.len());
            states.push(json(&cur));
        }
        let replay = |b: &[u8]| {
            let (batches, stop) = records(b);
            let mut m = Model::default();
            let n = batches.len();
            for b in batches {
                for op in b.ops {
                    apply(&mut m, op);
                }
            }
            (n, json(&m), stop)
        };
        // Every truncation point.
        for cut in 0..=body.len() {
            let (n, m, stop) = replay(&body[..cut]);
            let whole = ends.iter().rposition(|&e| e <= cut).unwrap();
            assert_eq!(n, whole, "cut {cut}");
            assert_eq!(m, states[n], "cut {cut}");
            assert_eq!(stop == Stop::End, ends.contains(&cut));
        }
        // Random single-byte corruption: replay stops at or before the damaged record.
        for _ in 0..3000 {
            let mut b = body.clone();
            let at = r.below(b.len() as u64) as usize;
            b[at] ^= 1 << r.below(8);
            let (n, m, _) = replay(&b);
            let rec = ends.iter().rposition(|&e| e <= at).unwrap();
            assert!(
                n <= rec + 1,
                "corruption at {at} in record {rec} replayed {n}"
            );
            assert_eq!(m, states[n]);
            // A flip in a record's payload or checksum is always caught.
            assert!(n <= rec || at < ends[rec] + 4);
        }
    }

    fn tmp_home(tag: &str) -> lb_common::testdir::TestDir {
        lb_common::testdir::TestDir::new(&format!("journal-{tag}"))
    }

    #[test]
    fn commit_compact_and_load() {
        let home = tmp_home("cycle");
        let j = Journal::new(&home);
        let model = Mutex::new(Model::default());
        let mut r = Rng(7);
        let mut last = json(&model.lock());
        for i in 0..200 {
            mutate(&mut model.lock(), &mut r);
            j.note_change();
            j.commit(&model).unwrap();
            last = json(&model.lock());
            if i == 120 {
                j.compact(&model).unwrap();
            }
            let l = load(&home).unwrap();
            assert_eq!(json(&l.model), last, "after commit {i}");
            assert_eq!(l.stop, Stop::End);
        }
        assert_eq!(j.committed(), j.changes());
        let st = j.stats();
        assert_eq!(st.compactions, 2); // first commit + explicit
        // A torn tail is dropped: the result is the state one commit earlier.
        let jp = home.join(JOURNAL);
        let len = std::fs::metadata(&jp).unwrap().len();
        let f = std::fs::OpenOptions::new().write(true).open(&jp).unwrap();
        f.set_len(len - 3).unwrap();
        let l = load(&home).unwrap();
        assert_eq!(l.stop, Stop::Torn);
        assert_ne!(json(&l.model), last);
        // A journal of an older generation is ignored (crash mid-compaction).
        let (generation, _) = inspect(&jp).unwrap();
        let mut bytes = std::fs::read(&jp).unwrap();
        bytes[8..16].copy_from_slice(&(generation - 1).to_le_bytes());
        std::fs::write(&jp, &bytes).unwrap();
        let l = load(&home).unwrap();
        assert_eq!(l.replayed, 0);
    }

    #[test]
    fn legacy_state_json_loads() {
        let home = tmp_home("legacy");
        let mut m = Model::default();
        let mut r = Rng(3);
        for _ in 0..20 {
            mutate(&mut m, &mut r);
        }
        std::fs::write(home.join(SNAPSHOT), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let l = load(&home).unwrap();
        assert_eq!(l.generation, 0);
        assert_eq!(json(&l.model), json(&m));
        // A new server continues from it: the first commit compacts to generation 1.
        let j = Journal::new(&home);
        j.set_loaded_gen(l.generation);
        let model = Mutex::new(l.model);
        j.note_change();
        j.commit(&model).unwrap();
        let l2 = load(&home).unwrap();
        assert_eq!(l2.generation, 1);
        assert_eq!(json(&l2.model), json(&m));
        // Unreadable snapshot: moved aside, its copy and the journal give back everything.
        for _ in 0..5 {
            mutate(&mut model.lock(), &mut r);
            j.note_change();
            j.commit(&model).unwrap();
        }
        let last = json(&model.lock());
        assert_ne!(last, json(&m));
        std::fs::write(home.join(SNAPSHOT), b"{not json").unwrap();
        let l3 = load(&home).unwrap();
        assert_eq!(json(&l3.model), last);
        let text = l3.recovered.unwrap();
        assert!(text.contains("state.json.bad"), "{text}");
        assert!(!text.contains("missing"), "{text}");
        assert!(home.join("state.json.bad").exists());
        // The recovery is on disk: loading again finds nothing wrong.
        let again = load(&home).unwrap();
        assert_eq!((json(&again.model), again.recovered), (last, None));
        // Damage inside the journal: what comes before it counts, and the file is kept.
        let jp = home.join(JOURNAL);
        let good = std::fs::read(&jp).unwrap();
        let mut bytes = good.clone();
        *bytes.last_mut().unwrap() ^= 0x55;
        std::fs::write(&jp, &bytes).unwrap();
        let l = load(&home).unwrap();
        assert!(l3.replayed > 1);
        assert_eq!((l.stop, l.replayed), (Stop::Bad, l3.replayed - 1));
        assert!(l.recovered.unwrap().contains("state.journal.bad"));
        assert_eq!(
            std::fs::read(home.join("state.journal.bad")).unwrap(),
            bytes
        );
        // No header at all.
        std::fs::write(&jp, vec![b'x'; good.len()]).unwrap();
        let l = load(&home).unwrap();
        assert_eq!(json(&l.model), json(&m));
        assert!(l.recovered.unwrap().contains("state.journal.bad.1"));
        std::fs::write(&jp, b"").unwrap();
        let text = load(&home).unwrap().recovered.unwrap();
        assert!(text.contains("may be missing") && !text.contains("kept as"));
        // Both unreadable: empty, and it says so.
        std::fs::write(home.join(SNAPSHOT), b"").unwrap();
        std::fs::write(home.join(PREVIOUS), b"").unwrap();
        let l4 = load(&home).unwrap();
        assert!(l4.model.sessions.is_empty());
        assert!(l4.recovered.unwrap().contains("started empty"));
        assert!(home.join("state.json.bad.1").exists());
        assert!(!home.join(SNAPSHOT).exists() && !home.join(JOURNAL).exists());
        // No state at all: a first start.
        assert!(load(&home).is_none());
    }
}
