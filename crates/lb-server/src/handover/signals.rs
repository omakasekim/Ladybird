//! The signals that stop a server, and the moment in which one program takes over from another.
//!
//! A signal that a program has taken and not acted on yet would be lost with it. So all threads but one block
//! them, and before another program is executed that one does too ([`Ears::shut`]). From then on a signal
//! stays with the process, and reaches the next program as soon as that one can hear it.

use crate::server::Server;
use parking_lot::Mutex;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const STOP: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// Block them in this thread and in all that it starts. Before the first one is started. Programs have to be started
/// with `lb_common::child`, or they would not hear them either.
pub(crate) fn block() {
    if let Err(e) = mask(libc::SIG_BLOCK) {
        crate::log(&format!("signals: {e}"));
    }
}

fn mask(how: libc::c_int) -> io::Result<()> {
    // SAFETY: a plain C struct that the first call fills in.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in STOP {
            libc::sigaddset(&mut set, s);
        }
        match libc::pthread_sigmask(how, &set, std::ptr::null_mut()) {
            0 => Ok(()),
            e => Err(io::Error::from_raw_os_error(e)),
        }
    }
}

/// Block them, or not any more, and say when it is done.
struct Ask {
    block: bool,
    done: SyncSender<()>,
}

/// The one thread that hears them, seen from the others.
pub struct Ears {
    asks: UnboundedSender<Ask>,
    asked: Mutex<Option<UnboundedReceiver<Ask>>>,
    /// One has come that stops the server.
    heard: Arc<AtomicBool>,
}

impl Default for Ears {
    fn default() -> Ears {
        let (asks, asked) = unbounded_channel();
        Ears {
            asks,
            asked: Mutex::new(Some(asked)),
            heard: Arc::default(),
        }
    }
}

/// While this lives, a signal waits.
pub(super) struct Shut<'a>(&'a Ears);

impl Drop for Shut<'_> {
    fn drop(&mut self) {
        self.0.ask(false);
    }
}

impl Ears {
    fn ask(&self, block: bool) -> bool {
        let (done, wait) = sync_channel(1);
        let sent = self.asks.send(Ask { block, done });
        // When that thread is about to stop the server, `done` is dropped and there is no answer.
        sent.is_ok() && wait.recv_timeout(Duration::from_secs(1)).is_ok()
    }

    /// `None` when the server is to stop.
    pub(super) fn shut(&self) -> Option<Shut<'_>> {
        let shut = Shut(self);
        (self.ask(true) && !self.heard()).then_some(shut)
    }

    /// Also by a thread that was just starting a program (`lb_common::child::Hears`).
    pub(super) fn heard(&self) -> bool {
        self.heard.load(Ordering::SeqCst)
    }
}

/// Hear them in this thread, until one of them or a client stops the server.
pub(crate) async fn until_stopped(srv: &Server, ears: &Ears) -> io::Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut hup = signal(SignalKind::hangup())?;
    for s in [libc::SIGTERM, libc::SIGINT] {
        signal_hook::flag::register(s, ears.heard.clone())?;
    }
    let asked = ears.asked.lock().take();
    let mut asked = asked.ok_or_else(|| io::Error::other("somebody listens already"))?;
    // One that came while another program took over comes now.
    mask(libc::SIG_UNBLOCK)?;
    loop {
        tokio::select! {
            _ = srv.shutdown.notified() => return Ok(()),
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = hup.recv() => {}
            Some(ask) = asked.recv() => {
                mask(if ask.block { libc::SIG_BLOCK } else { libc::SIG_UNBLOCK })?;
                let _ = ask.done.send(());
            }
        }
    }
    srv.signal_ends_all();
    Ok(())
}
