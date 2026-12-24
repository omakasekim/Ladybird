//! Another server program goes on from here, while the programs in the panes run on (docs/ARCHITECTURE.md,
//! "Replacing the server while programs run").
//!
//! The process stays: the new program is executed in place of this one. So the programs stay its children,
//! their terminals and the connections of the clients stay open, and nobody can take the home in between.
//! What the kernel does not have goes over in a document ([`doc`]), in memory without a name ([`mem`]).
//!
//! 1. [`program`]: is it the right file, is it not older, and could it take over? It builds everything from a
//!    document about the live state ([`rehearse`]), in a process of its own, while this server goes on.
//! 2. [`change`]: this server comes to rest ([`gate`]), writes the document and starts the guard
//!    ([`guard`]), a copy of this process that can start the old program again.
//! 3. [`adopt`]: the new program reads the document, tries itself out, tells the guard, and goes on.
//!    A signal to stop that comes in between reaches whoever goes on ([`signals`]).
//!
//! When something fails before the last step, this server goes on, or the old program does, started by the
//! guard.

pub mod gate;

#[cfg(unix)]
pub mod adopt;
#[cfg(unix)]
mod change;
#[cfg(unix)]
pub mod doc;
#[cfg(unix)]
mod fault;
#[cfg(unix)]
pub mod fds;
#[cfg(unix)]
mod guard;
#[cfg(unix)]
pub mod mem;
#[cfg(unix)]
pub mod program;
#[cfg(unix)]
mod rehearse;
#[cfg(unix)]
pub mod signals;
#[cfg(unix)]
pub mod soft;

#[cfg(unix)]
pub use rehearse::rehearse;
#[cfg(unix)]
pub use unix::*;

/// Held for writing in the moment in which another program is to get the terminals and connections: a program
/// that is started then would get them too.
static STARTING: parking_lot::RwLock<()> = parking_lot::RwLock::new(());

/// Start a program that is not a pane's.
pub(crate) fn spawn(c: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    let _with_others = STARTING.read();
    lb_common::child::spawn(c)
}

/// Whether this server can be replaced while programs run.
pub const POSSIBLE: bool = cfg!(any(target_os = "macos", target_os = "linux"));

#[cfg(unix)]
mod unix {
    use super::{change, doc, program, signals};
    use crate::api::respond;
    use crate::conn::{ConnQueue, Open};
    use crate::server::{ApiErr, Server};
    use parking_lot::Mutex;
    use serde_json::Value;
    use std::panic::AssertUnwindSafe;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// What the next server needs of this one, and only `run` knows.
    pub struct Own {
        pub fds: doc::Fds,
        pub tls: Option<Arc<crate::tls::Tls>>,
        pub program: program::Running,
        pub ears: signals::Ears,
        /// One change at a time.
        pub busy: AtomicBool,
        /// Held while this server is at rest, so that it does not stop in the middle of that.
        pub rest: Mutex<()>,
        /// Somebody wants it to stop.
        pub stopping: AtomicBool,
    }

    impl Own {
        pub fn new(fds: doc::Fds, tls: Option<Arc<crate::tls::Tls>>) -> Own {
            Own {
                fds,
                tls,
                program: program::Running::now(),
                ears: signals::Ears::default(),
                busy: AtomicBool::new(false),
                rest: Mutex::new(()),
                stopping: AtomicBool::new(false),
            }
        }
    }

    /// `server.restart`: the answer comes from the server that takes over, or from this one if none does.
    pub(crate) fn request(srv: &Arc<Server>, conn: &Arc<ConnQueue>, id: u64, params: &Value) {
        let refuse = |e| respond(conn, id, Err(e));
        let program = match params.get("program") {
            None | Some(Value::Null) => None,
            Some(Value::String(p)) if !p.is_empty() => Some(PathBuf::from(p)),
            Some(_) => return refuse(ApiErr::bad("program must be the path of a ladybirdd")),
        };
        let Some(own) = srv.own.get().filter(|_| super::POSSIBLE) else {
            return refuse(ApiErr::bad("this server cannot be replaced while it runs"));
        };
        if own.busy.swap(true, Ordering::SeqCst) {
            return refuse(ApiErr::conflict("the server is being replaced already"));
        }
        conn.open.lock().insert(id, Open::Restart);
        let (s, c) = (srv.clone(), conn.clone());
        let work = move || {
            // It only returns when nothing came of it.
            let e = std::panic::catch_unwind(AssertUnwindSafe(|| change::change(&s, program)));
            let e = e.unwrap_or_else(|_| {
                ApiErr::internal(
                    "the server made a mistake while it prepared the change (see its crash report). \
                     Nothing has changed",
                )
            });
            crate::log(&format!("not replaced: {}", e.message));
            if let Some(own) = s.own.get() {
                own.busy.store(false, Ordering::SeqCst);
            }
            c.open.lock().remove(&id);
            respond(&c, id, Err(e));
        };
        let thread = std::thread::Builder::new().name("hand-over".into());
        if let Err(e) = thread.stack_size(2 << 20).spawn(work) {
            own.busy.store(false, Ordering::SeqCst);
            conn.open.lock().remove(&id);
            refuse(ApiErr::internal(format!("no thread for it: {e}")));
        }
    }

    /// Before this server stops: wait until it is not at rest any more, and let nobody replace it.
    pub(crate) fn no_more(srv: &Server) {
        if let Some(own) = srv.own.get() {
            own.stopping.store(true, Ordering::SeqCst);
            // Whoever rests sees it, and goes on.
            drop(own.rest.lock());
        }
    }
}
