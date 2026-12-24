//! The side of the server that is replaced.

use super::doc::{Blobs, Doc, PanePart};
use super::guard::{self, Guard, Start, Strings};
use super::program::{Candidate, c_path};
use super::{Own, fault, fds, soft};
use crate::conn::ConnQueue;
use crate::pty::{Hold, PaneRt, Program};
use crate::server::{ApiErr, Server};
use parking_lot::Mutex;
use std::convert::Infallible;
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The variable that tells the program that it goes on from here ([`super::adopt::incoming`]).
pub(super) const VARIABLE: &str = "LADYBIRDD_HANDOVER";

/// How long to look for a moment in which nothing is going on.
const PATIENCE: Duration = Duration::from_secs(20);
/// What takes longer than this is waited for before anybody is stopped.
const SLOW: Duration = Duration::from_millis(250);
/// How long one attempt to come to rest may take. Clients wait meanwhile.
const REST: Duration = Duration::from_millis(500);
/// Until the next attempt. Whoever waited has some time in between.
const PAUSE: Duration = Duration::from_millis(100);
const HISTORY: &str = "saving the command history";

/// Why this server goes on.
enum Not {
    /// Something is going on. Another moment may do.
    Now(String),
    /// Another try would not change anything.
    Ever(ApiErr),
}

impl From<ApiErr> for Not {
    fn from(e: ApiErr) -> Not {
        Not::Ever(e)
    }
}

/// Let `program` take over, or the file that this server was started from. It only returns when nothing came
/// of it, and then everything goes on as before.
pub(super) fn change(srv: &Arc<Server>, program: Option<PathBuf>) -> ApiErr {
    match try_to(srv, program) {
        Err(e) => e,
        Ok(never) => match never {},
    }
}

fn try_to(srv: &Arc<Server>, program: Option<PathBuf>) -> Result<Infallible, ApiErr> {
    let missing = || ApiErr::internal("this server does not know what it was started with");
    let own = srv.own.get().ok_or_else(missing)?;
    let path = program.unwrap_or_else(|| own.program.path().to_path_buf());
    let new = Candidate::find(&path)?;
    let failed = |e: io::Error| ApiErr::internal(format!("nothing has changed: {e}"));
    let args = arguments().map_err(failed)?;
    let t = Instant::now();
    let (doc, blobs) = document(srv, own, None);
    let tried = new.rehearse(&args, doc.write(blobs).map_err(failed)?)?;
    drop(doc);
    crate::log(&format!(
        "ladybirdd {} can take over ({} panes, tried for {} ms)",
        new.version,
        tried.panes,
        t.elapsed().as_millis()
    ));
    save(srv);
    let again = own.program.again(&srv.home);
    let until = Instant::now() + fault::patience(PATIENCE);
    let e = loop {
        match now(srv, own, &new, &args, again.as_ref(), until) {
            Err(Not::Ever(e)) => break e,
            Err(Not::Now(what)) if Instant::now() > until => {
                break ApiErr::conflict(format!(
                    "the server is busy: {what}. Nothing has changed; try again when that is over"
                ));
            }
            Err(Not::Now(_)) => std::thread::sleep(PAUSE),
            Ok(never) => match never {},
        }
    };
    super::program::forget_copy(&srv.home);
    Err(e)
}

/// What this server was started with, without its own name.
fn arguments() -> io::Result<Vec<CString>> {
    let args = std::env::args_os().skip(1);
    args.map(|a| CString::new(a.into_vec()).map_err(io::Error::other))
        .collect()
}

/// Everything that can be saved, before anything is at stake.
fn save(srv: &Arc<Server>) {
    let pass = srv.gate.enter_blocking("saving");
    let r = srv.journal.commit(&srv.model);
    srv.note_save(crate::journal::Saved::Layout, r);
    srv.flush_scrollback(false);
    srv.shares.checkpoint();
    drop(pass);
}

/// This server at rest. Dropped, it goes on.
struct Rest<'a> {
    srv: &'a Arc<Server>,
    since: Instant,
    lua: Option<lb_config::Paused>,
    hold: Option<Arc<Hold>>,
    tasks: bool,
}

impl Drop for Rest<'_> {
    fn drop(&mut self) {
        if let Some(h) = self.hold.take() {
            h.release();
        }
        if self.tasks {
            self.srv.tasks.go_on();
        }
        drop(self.lua.take());
        self.srv.release_events();
        self.srv.gate.open();
    }
}

fn busy(what: &str) -> Not {
    Not::Now(what.to_string())
}

/// The names of what is going on, each once.
fn names(mut v: Vec<String>) -> Not {
    v.sort_unstable();
    v.dedup();
    Not::Now(v.join(", "))
}

impl Rest<'_> {
    /// Nobody is let in any more, but not everybody is out yet.
    fn begin(srv: &Arc<Server>) -> Rest<'_> {
        srv.hold_events();
        srv.gate.close();
        for rt in panes(srv) {
            rt.take_all_input();
        }
        Rest {
            srv,
            since: Instant::now(),
            lua: None,
            hold: None,
            tasks: false,
        }
    }

    /// Wait until everybody and everything has stopped. Returns the programs, and what the command history
    /// has not saved.
    fn complete(&mut self) -> Result<(Vec<Program>, serde_json::Value), Not> {
        let srv = self.srv;
        let until = self.since + REST;
        let out = || srv.gate.wait_empty(until).map_err(names);
        out()?;
        if let Some(l) = srv.lua.get() {
            let left = until.saturating_duration_since(Instant::now());
            self.lua = Some(l.pause(left).ok_or_else(|| busy("a script of init.lua"))?);
        }
        fault::at("paused");
        let hold = Hold::new(until).ok_or_else(|| busy("reading output"))?;
        let programs = hold.programs();
        self.hold = Some(hold);
        for rt in panes(srv) {
            if !rt.settle(until) {
                return Err(busy("reading output"));
            }
        }
        // Programs that have just ended.
        out()?;
        let history = match srv.history.get() {
            None => serde_json::Value::Null,
            Some(h) => {
                let v = h.hand_over(until);
                v.ok_or_else(|| busy(HISTORY))?
            }
        };
        self.tasks = true;
        srv.tasks.stop();
        let rested = srv.tasks.wait_rest(until);
        rested.map_err(|n| Not::Now(format!("writing to {n} clients")))?;
        // Snapshots that a client has asked for last.
        out()?;
        Ok((programs, history))
    }
}

fn panes(srv: &Server) -> Vec<Arc<PaneRt>> {
    srv.panes.lock().values().cloned().collect()
}

/// Come to rest, and let the new program go on from there. `again`: the file of this one. `until`: how long to
/// wait for the disk.
fn now(
    srv: &Arc<Server>,
    own: &Own,
    new: &Candidate,
    args: &[CString],
    again: Option<&CString>,
    until: Instant,
) -> Result<Infallible, Not> {
    // What saves something finishes that and begins nothing new. Everybody else still goes on.
    let _wanted = srv.gate.want();
    srv.gate.wait_quiet(SLOW, until).map_err(names)?;
    if let Some(h) = srv.history.get()
        && h.hand_over(until).is_none()
    {
        return Err(busy(HISTORY));
    }
    let failed = |e: io::Error| Not::Ever(ApiErr::internal(format!("nothing has changed: {e}")));
    let _rest = own.rest.lock();
    if own.stopping.load(Ordering::SeqCst) {
        return Err(ApiErr::conflict("the server is about to stop").into());
    }
    let mut rest = Rest::begin(srv);
    let (programs, history) = rest.complete()?;
    fault::at("rest");
    let conns: Vec<Arc<ConnQueue>> = srv.conns.lock().clone();
    let known = Known {
        programs: &programs,
        conns: &conns,
        history,
        since: rest.since,
    };
    let (doc, blobs) = document(srv, own, Some(known));
    let keep = descriptors(&doc);
    let memory = doc.write(blobs).map_err(failed)?;
    drop(doc);
    let start = |program: CString, name: &Path, guard: Option<&Guard>| -> io::Result<Start> {
        let mut all = vec![c_path(name)?];
        all.extend(args.iter().cloned());
        Ok(Start {
            program,
            args: Strings::new(all),
            env: Strings::new(environment(&memory, guard)?),
        })
    };
    // The new program is the second choice of the guard: better than nothing, if there is no old one.
    let path = c_path(&new.path).map_err(failed)?;
    let old = again.map(|p| (p.clone(), own.program.path()));
    let choices = old.into_iter().chain([(path.clone(), &*new.path)]);
    let choices: io::Result<Vec<Start>> = choices.map(|(p, name)| start(p, name, None)).collect();
    let mut keep: Vec<RawFd> = keep.into_iter().chain([memory.as_raw_fd()]).collect();
    let guard = Guard::new(&choices.map_err(failed)?, &keep, patience()).map_err(failed)?;
    let start = start(path, &new.path, Some(&guard)).map_err(failed)?;
    fault::at("guarded");
    keep.push(guard.line());
    Err(execute(new, own, &start, &keep))
}

/// How long the guard waits, in milliseconds.
fn patience() -> libc::c_int {
    let usual = Duration::from_millis(guard::PATIENCE.unsigned_abs().into());
    libc::c_int::try_from(fault::patience(usual).as_millis()).unwrap_or(guard::PATIENCE)
}

/// The point of no return. It returns when the system refuses.
fn execute(new: &Candidate, own: &Own, start: &Start, keep: &[RawFd]) -> Not {
    if own.stopping.load(Ordering::SeqCst) {
        return ApiErr::conflict("the server is about to stop").into();
    }
    if let Err(e) = new.check() {
        return e.into();
    }
    let failed = |e: io::Error| {
        Not::Ever(ApiErr::internal(format!(
            "{} cannot be started: {e}. Nothing has changed",
            new.path.display()
        )))
    };
    if fault::fails("exec") {
        return failed(io::Error::from_raw_os_error(libc::ENOEXEC));
    }
    // Signals to stop wait for the new program.
    let Some(_shut) = own.ears.shut() else {
        return ApiErr::conflict("the server is about to stop").into();
    };
    let _nobody_else = super::STARTING.write();
    if own.ears.heard() {
        return ApiErr::conflict("the server is about to stop").into();
    }
    let e = match fds::keep_only(keep) {
        Err(e) => e,
        Ok(()) => {
            // SAFETY: the program and all strings end with NUL, and both arrays with NULL.
            unsafe {
                libc::execve(
                    start.program.as_ptr(),
                    start.args.as_ptr(),
                    start.env.as_ptr(),
                )
            };
            io::Error::last_os_error()
        }
    };
    let _ = fds::keep_only(&[]);
    failed(e)
}

/// The environment of this process, and what the next program has to know.
fn environment(memory: &OwnedFd, guard: Option<&Guard>) -> io::Result<Vec<CString>> {
    let mut all: Vec<_> = std::env::vars_os().filter(|(k, _)| k != VARIABLE).collect();
    let (line, pid) = guard.map_or((-1, 0), |g| (g.line(), g.pid()));
    all.push((
        VARIABLE.into(),
        format!("{} {line} {pid}", memory.as_raw_fd()).into(),
    ));
    #[cfg(target_os = "macos")]
    all.extend(crate::limits::lean_malloc_set());
    let line = |(k, v): (std::ffi::OsString, std::ffi::OsString)| {
        let mut b = k.into_vec();
        b.push(b'=');
        b.extend(v.into_vec());
        CString::new(b).map_err(io::Error::other)
    };
    all.into_iter().map(line).collect()
}

/// All descriptors that `doc` names.
pub(super) fn descriptors(doc: &Doc) -> Vec<RawFd> {
    let of = doc.fds;
    let panes = doc.panes.iter().filter_map(|p| Some(p.program?.fd));
    let conns = doc.conns.iter().map(|c| c.fd);
    [of.lock, of.unix, of.tcp]
        .into_iter()
        .chain(panes)
        .chain(conns)
        .collect()
}

/// What only a server at rest can say.
struct Known<'a> {
    programs: &'a [Program],
    conns: &'a [Arc<ConnQueue>],
    history: serde_json::Value,
    since: Instant,
}

/// All that another server has to be told. Without `known`, while this one goes on, it is good enough for a
/// rehearsal: no program and no client is in it.
fn document(srv: &Arc<Server>, own: &Own, known: Option<Known<'_>>) -> (Doc, Blobs) {
    let blobs = Blobs::default();
    let (programs, conns, history, since) = match known {
        Some(k) => (k.programs, k.conns, k.history, k.since),
        None => (&[][..], &[][..], serde_json::Value::Null, Instant::now()),
    };
    let rts = panes(srv);
    let model = srv.model.lock().clone();
    let panes = Mutex::new(Vec::with_capacity(rts.len()));
    each(&rts, |rt| {
        let part: PanePart = rt.hand_over(programs, &blobs);
        panes.lock().push(part);
    });
    let mut doc = Doc {
        version: lb_proto::VERSION.into(),
        pid: std::process::id(),
        fds: own.fds,
        token: srv.token.clone(),
        tls: own.tls.as_ref().map(|t| t.hand_over(&blobs)),
        since,
        started_at: 0,
        started_up_ms: 0,
        model,
        panes: panes.into_inner(),
        closes: srv.closed.hand_over(),
        conns: conns
            .iter()
            .filter_map(|c| crate::net::hand_over(srv, c, &blobs))
            .collect(),
        next_conn: 0,
        next_ui: 0,
        restarts: 0,
        notices: Vec::new(),
        config: soft::give(&*srv.config.read()),
        shares: srv.shares.hand_over(),
        uploads: srv.uploads.hand_over(),
        fleets: srv.fleets.hand_over(),
        history,
        agents: serde_json::Value::Null,
        events: Vec::new(),
    };
    srv.describe(&mut doc);
    (doc, blobs)
}

/// Do `f` with every one of them, several at a time.
pub(super) fn each<T: Sync>(all: &[T], f: impl Fn(&T) + Sync) {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        while let Some(x) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
            f(x);
        }
    };
    std::thread::scope(|s| {
        // This thread is one of them, so it works even when none can be started.
        for _ in 1..threads.min(all.len()) {
            let b = std::thread::Builder::new().stack_size(2 << 20);
            if b.spawn_scoped(s, work).is_err() {
                break;
            }
        }
        work();
    });
}
