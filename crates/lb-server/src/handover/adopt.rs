//! The side of the program that takes over.

use super::doc::{ConnPart, Read};
use super::gate::Pass;
use super::{Own, change, fault, fds, guard, program};
use crate::conn::{ConnQueue, Open};
use crate::pty::PaneRt;
use crate::pty::over::own;
use crate::server::{ApiErr, Options, Server};
use crate::{Parts, api, closed, fleet, net};
use anyhow::Context as _;
use lb_proto::Restarted;
use lb_proto::frame::{self, FRAME_JSON};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::os::fd::{OwnedFd, RawFd};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::signal::unix::{SignalKind, signal};

/// How long this program may take to answer its own first questions.
const TRY: Duration = Duration::from_secs(10);

/// What this program was started with, when it goes on from another one.
pub struct Incoming {
    read: Read,
    guard: Option<(RawFd, libc::pid_t)>,
}

/// Whether this program goes on from another one. To be called first of all, while there is one thread.
pub fn incoming() -> Option<Result<Incoming, String>> {
    let v = std::env::var_os(change::VARIABLE)?;
    // SAFETY: there is no other thread that could read the environment now.
    unsafe { std::env::remove_var(change::VARIABLE) };
    Some(read(&v.to_string_lossy()))
}

fn read(v: &str) -> Result<Incoming, String> {
    let mut numbers = v.split(' ').map(str::parse::<i32>);
    let mut next = || match numbers.next() {
        Some(Ok(n)) => Ok(n),
        _ => Err(format!("{} is not understood", change::VARIABLE)),
    };
    let (memory, line, pid) = (next()?, next()?, next()?);
    let guard = (line >= 0 && pid > 0).then_some((line, pid));
    // Only the new program has a guard.
    fault::at(if guard.is_some() {
        "start"
    } else {
        "again-start"
    });
    let read = Read::new(memory)?;
    // The document stays readable without it.
    if let Ok(fd) = own(memory) {
        drop(fd);
    }
    Ok(Incoming { read, guard })
}

/// Everything about `doc.panes`, without their programs.
pub(super) fn panes(srv: &Arc<Server>, read: &Read) {
    let all = parking_lot::Mutex::new(Vec::with_capacity(read.doc.panes.len()));
    change::each(&read.doc.panes, |p| {
        let rt = PaneRt::take_over(srv, p, read.data());
        all.lock().push((p.num, rt));
    });
    srv.panes.lock().extend(all.into_inner());
}

/// Go on where the other server has stopped. An error, or anything worse, before the guard is sent away, and
/// the guard starts the old program again.
pub(crate) async fn take(opts: &Options, from: Incoming) -> anyhow::Result<Parts> {
    let t = Instant::now();
    let Incoming { read, guard } = from;
    let doc = &read.doc;
    // Otherwise the server that wrote it has ended, and this is the old program in another process.
    let same = doc.pid == std::process::id();
    let stage = |name: &str| fault::at(&format!("{}{name}", if same { "" } else { "again-" }));
    for fd in change::descriptors(doc) {
        // Nobody that is started from here on gets one by accident.
        fds::close_on_exec(fd, true).with_context(|| format!("descriptor {fd}"))?;
    }
    let line = guard.map(|(line, pid)| own(line).map(|l| (l, pid)));
    let line = line.transpose().context("the line to the guard")?;
    // Before this program starts any.
    let started_before = children();
    stage("read");

    let lock = std::fs::File::from(own(doc.fds.lock).context("the lock")?);
    let unix = std::os::unix::net::UnixListener::from(own(doc.fds.unix).context("the socket")?);
    let unix = tokio::net::UnixListener::from_std(unix)?;
    let tcp = std::net::TcpListener::from(own(doc.fds.tcp).context("the port")?);
    let tcp = tokio::net::TcpListener::from_std(tcp)?;
    let tls = doc.tls.as_ref();
    let tls = tls.map(|t| crate::tls::Tls::take_over(t, read.data()));
    let tls = tls.transpose()?.map(Arc::new);

    let rt = tokio::runtime::Handle::current();
    let srv = Arc::new(Server::go_on_from(opts.home.clone(), doc, rt));
    let port = tcp.local_addr()?.port();
    srv.port
        .store(port.into(), std::sync::atomic::Ordering::Relaxed);
    let _ = srv.own.set(Own::new(doc.fds, tls.clone()));
    panes(&srv, &read);
    crate::pty::prepare().context("reading terminals")?;
    let conns = doc.conns.iter();
    let conns = conns.map(|c| net::take_over(&srv, c, read.data()));
    let conns: Vec<Arc<ConnQueue>> = conns.collect();
    srv.shares.take_over(&doc.shares, &conns);
    let fleets = srv.fleets.take_over(&doc.fleets);
    stage("panes");
    tokio::time::timeout(TRY, try_out(&srv))
        .await
        .context("it does not answer itself")??;
    stage("ready");
    if let Some((line, _)) = &line {
        guard::send_away(line);
    }
    stage("up");

    // From here on there is no way back: what fails is said, and the rest goes on. Nothing was written so far.
    // The next change has to wait until this one is over.
    let starting = srv.gate.join("starting");
    crate::open_history(&srv, &doc.history);
    srv.uploads.take_over(&doc.uploads);
    closed::take_over(&srv, doc.closes.clone());
    let mut programs: HashSet<u32> = HashSet::new();
    for p in &doc.panes {
        let (Some(program), Some(rt)) = (&p.program, srv.pane_rt(p.num)) else {
            continue;
        };
        programs.extend(program.pid);
        if let Err(e) = rt.go_on(&srv, program, same && program.ours) {
            crate::log(&format!("pane {}: {e}", rt.id));
            srv.on_exit(&rt, rt.generation(), -1);
        }
    }
    srv.types_on();
    srv.changed();
    let paused = Instant::now().saturating_duration_since(doc.since);
    let outcome = Restarted {
        number: doc.restarts + 1,
        version: lb_proto::VERSION.into(),
        before: doc.version.clone(),
        panes: doc.panes.len(),
        paused_ms: u64::try_from(paused.as_millis()).unwrap_or(u64::MAX),
        error: (!same).then(|| {
            format!(
                "the new server ended while it took over, so version {} goes on. All programs are still running",
                lb_proto::VERSION
            )
        }),
    };
    let _ = srv.last_restart.set(outcome.clone());
    for (part, conn) in doc.conns.iter().zip(&conns) {
        client(&srv, part, conn, &outcome);
    }
    if fleets {
        fleet::Fleets::go_on(&srv, same);
    } else {
        fleet::start(&srv);
    }
    crate::log(&format!(
        "{} for ladybirdd {} (pid {}): {} panes, {} clients; nothing moved for {} ms, {} of them here",
        if same { "took over" } else { "went on again" },
        doc.version,
        doc.pid,
        doc.panes.len(),
        doc.conns.len(),
        outcome.paused_ms,
        t.elapsed().as_millis(),
    ));
    if !same {
        srv.tell(
            "The new Ladybird server could not take over",
            &format!(
                "It ended while it did, so version {} goes on. All programs are still running.",
                lb_proto::VERSION
            ),
        );
    }
    programs.extend(srv.fleets.running_checks());
    let others = started_before.into_iter().filter(|p| !programs.contains(p));
    settle_down(&srv, others.collect(), starting);
    Ok(Parts {
        srv,
        lock,
        unix,
        tcp,
        tls,
        listen: opts.listen.clone(),
        restore: None,
    })
}

/// Ask this server what a client asks first, over a connection of its own.
async fn try_out(srv: &Arc<Server>) -> anyhow::Result<()> {
    let (mut here, there) = tokio::net::UnixStream::pair()?;
    net::serve_unix(srv, srv.new_conn(), there);
    let mut buf = Vec::new();
    for (id, method) in ["server.info", "state.get"].into_iter().enumerate() {
        let mut out = Vec::new();
        let ask = json!({ "id": id, "method": method, "params": {} });
        frame::encode_frame(FRAME_JSON, ask.to_string().as_bytes(), &mut out);
        here.write_all(&out).await?;
        let answer: Value = loop {
            let frame = frame::decode_frame(&buf).map_err(anyhow::Error::msg)?;
            if let Some((_, payload, used)) = frame {
                let v = serde_json::from_slice(payload)?;
                buf.drain(..used);
                break v;
            }
            anyhow::ensure!(here.read_buf(&mut buf).await? > 0, "{method}: no answer");
        };
        let result = &answer["result"];
        let good = match method {
            "server.info" => result["version"] == lb_proto::VERSION,
            _ => {
                let n = result["panes"].as_object().map(serde_json::Map::len);
                n == Some(srv.model.lock().panes.len())
            }
        };
        anyhow::ensure!(good, "{method}: {answer}");
    }
    Ok(())
}

/// Go on with a client. `outcome`: the answer to the one who has asked for this.
fn client(srv: &Arc<Server>, part: &ConnPart, conn: &Arc<ConnQueue>, outcome: &Restarted) {
    let stream = own(part.fd).and_then(|fd: OwnedFd| {
        tokio::net::UnixStream::from_std(std::os::unix::net::UnixStream::from(fd))
    });
    let stream = match stream {
        Ok(s) => s,
        Err(e) => {
            crate::log(&format!("client {}: {e}", part.id));
            return srv.drop_conn(conn);
        }
    };
    let _ = conn.fd.set(part.fd);
    for (id, open) in &part.open {
        let r = match open {
            Open::Wait(w) => {
                api::wait_later(srv, conn, *id, w.clone());
                continue;
            }
            Open::Restart => match &outcome.error {
                None => Ok(json!(outcome)),
                Some(e) => Err(ApiErr::conflict(e.clone())),
            },
            Open::Connect => Err(ApiErr::conflict(
                "the server was replaced while it connected: try again",
            )),
        };
        api::respond(conn, *id, r);
    }
    for m in &part.held {
        // They wait for the first save of this server, which has all that they say.
        srv.journal.reply(conn, 1, m.as_str().into());
    }
    net::serve_unix(srv, conn.clone(), stream);
}

/// What can wait until the panes and clients go on.
fn settle_down(srv: &Arc<Server>, others: Vec<u32>, starting: Pass) {
    tokio::spawn(reap(others));
    let srv = srv.clone();
    tokio::task::spawn_blocking(move || {
        let _starting = starting;
        program::forget_copy(&srv.home);
        if let Err(e) = crate::shellint::install(&srv.home) {
            crate::log(&format!("shell integration files: {e}"));
        }
        let before = serde_json::to_value(&srv.config.read().result).ok();
        crate::server::spawn_lua(&srv);
        srv.release_events();
        let after = serde_json::to_value(&srv.config.read().result).ok();
        if after != before {
            // This version may read the same files in another way.
            srv.emit("config.changed", json!({ "ok": true }));
        }
        crate::watch::spawn(&srv);
        crate::spawn_git(&srv);
        let all: Vec<u32> = srv.panes.lock().keys().copied().collect();
        for n in all {
            srv.git_refresh(n);
        }
    });
}

/// Wait for the end of children that nobody here knows: the guard, `git` or a notification that the other
/// server had started, or a program whose pane is closed.
async fn reap(mut left: Vec<u32>) {
    // First, so that none ends unnoticed.
    let mut sign = match signal(SignalKind::child()) {
        Ok(s) => s,
        Err(e) => return crate::log(&format!("children: {e}")),
    };
    loop {
        left.retain(|&p| {
            let Ok(p) = libc::pid_t::try_from(p) else {
                return false;
            };
            // SAFETY: waitpid writes one int. The pid is one of ours that nobody else waits for.
            unsafe { libc::waitpid(p, &mut 0, libc::WNOHANG) == 0 }
        });
        if left.is_empty() || sign.recv().await.is_none() {
            return;
        }
    }
}

/// The processes that this one has started and not waited for, those that have ended too.
#[cfg(target_os = "macos")]
fn children() -> Vec<u32> {
    /// `<libproc.h>`: processes by their parent.
    const BY_PARENT: u32 = 6;
    let mut pids: Vec<libc::pid_t> = vec![0; 4096];
    let size = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    let me = std::process::id();
    // SAFETY: the call writes at most `size` bytes to the buffer, which has as many.
    let n = unsafe { libc::proc_listpids(BY_PARENT, me, pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(n).unwrap_or(0) / size_of::<libc::pid_t>());
    let pids = pids.into_iter().filter_map(|p| u32::try_from(p).ok());
    pids.filter(|p| *p > 0).collect()
}

/// As above. Each thread has those that it has started, or that a thread left behind when it ended.
#[cfg(not(target_os = "macos"))]
fn children() -> Vec<u32> {
    let threads = std::fs::read_dir("/proc/self/task").into_iter().flatten();
    let lists: Option<Vec<String>> = threads
        .flatten()
        .map(|t| std::fs::read_to_string(t.path().join("children")).ok())
        .collect();
    let all = lists.filter(|l| !l.is_empty()).map(|l| l.join(" "));
    match all {
        Some(l) => l
            .split_whitespace()
            .filter_map(|p| p.parse().ok())
            .collect(),
        // Some kernels are built without these lists.
        None => children_of_all(),
    }
}

/// From `/proc/<pid>/stat`: the parent is the second field after the name, which is in brackets and may
/// contain anything.
#[cfg(not(target_os = "macos"))]
fn children_of_all() -> Vec<u32> {
    let me = std::process::id();
    let parent = |pid: u32| -> Option<u32> {
        let s = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let after = s.iter().rposition(|b| *b == b')')? + 1;
        let rest = String::from_utf8_lossy(&s[after..]).into_owned();
        rest.split_whitespace().nth(1)?.parse().ok()
    };
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let pids = all.filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok());
    pids.filter(|p| parent(*p) == Some(me)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_variable_is_checked() {
        for bad in ["", "x", "1", "1 2", "1 2 x"] {
            assert!(
                read(bad).is_err_and(|e| e.contains("not understood")),
                "{bad:?}"
            );
        }
        assert!(read("999999 -1 0").is_err_and(|e| e.contains("cannot be read")));
    }

    #[test]
    fn children_are_found() {
        let mut c = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        assert!(children().contains(&c.id()));
        c.kill().unwrap();
        // One that has ended, as long as nobody has waited for it.
        // SAFETY: `info` is a plain C struct that waitid fills in; WNOWAIT leaves the process as it is.
        let r = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let how = libc::WEXITED | libc::WNOWAIT;
            libc::waitid(libc::P_PID, c.id() as libc::id_t, &mut info, how)
        };
        assert_eq!(r, 0);
        assert!(children().contains(&c.id()));
        #[cfg(not(target_os = "macos"))]
        assert!(children_of_all().contains(&c.id()));
        c.wait().unwrap();
        assert!(!children().contains(&c.id()));
    }
}
