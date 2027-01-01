//! `ladybirdd`: the Ladybird server. Owns every terminal; clients attach over a Unix socket or
//! WebSocket. See docs/ARCHITECTURE.md.

pub mod ai;
pub mod api;
pub mod ask;
pub mod attention;
mod backup;
pub mod closed;
pub mod conn;
pub mod crash;
pub mod fleet;
pub mod git;
pub mod handover;
pub mod history;
pub mod hosts;
pub mod journal;
pub mod layout;
mod limits;
pub mod logfile;
pub mod luahost;
pub mod net;
pub mod procinfo;
pub mod pty;
mod push;
pub mod resume;
pub mod search;
pub mod server;
pub mod share;
mod shareclock;
pub mod shellint;
pub mod tcpfwd;
pub mod term;
pub mod tls;
pub mod tree;
pub mod typed;
pub mod upload;
pub mod watch;
pub mod web;
#[cfg(windows)]
pub mod windows;
pub mod workspace;

#[cfg(target_os = "macos")]
pub use limits::use_lean_malloc;

use anyhow::Context as _;
use lb_proto::ServerFile;
use server::{Options, Server};
#[cfg(unix)]
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Log to stderr and to the rotating `logs/ladybirdd.log` (JSON lines, see logfile.rs).
pub fn log(msg: &str) {
    lb_common::errln!("[ladybirdd {}] {msg}", server::now_s());
    logfile::write("info", msg);
}

/// `$LADYBIRD_HOME` or `~/.ladybird`.
pub fn default_home() -> PathBuf {
    match std::env::var_os("LADYBIRD_HOME") {
        Some(h) if !h.is_empty() => PathBuf::from(h),
        _ => PathBuf::from(pty::home_dir()).join(".ladybird"),
    }
}

fn random_token() -> std::io::Result<String> {
    let mut b = [0u8; 32];
    #[cfg(unix)]
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    #[cfg(windows)]
    windows::random_bytes(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// A 0700 directory (Windows: the profile directory's ACL already limits access).
pub(crate) use lb_common::fs::make_private_dir;

/// Build the runtime and run until stopped.
pub fn run_blocking(opts: Options) -> anyhow::Result<()> {
    block_on(run(opts))
}

/// The same, going on where another server has stopped ([`handover::adopt::incoming`]).
#[cfg(unix)]
pub fn go_on_blocking(opts: Options, from: handover::adopt::Incoming) -> anyhow::Result<()> {
    block_on(async move {
        // The log is good to have, but not worth more than the programs.
        if let Err(e) = logfile::init(&opts.home) {
            lb_common::errln!("ladybirdd: log file: {e}");
        }
        let parts = handover::adopt::take(&opts, from).await;
        serve(parts.inspect_err(|e| log(&format!("cannot take over: {e:#}")))?).await
    })
}

fn block_on(f: impl Future<Output = anyhow::Result<()>>) -> anyhow::Result<()> {
    limits::raise_open_files();
    #[cfg(unix)]
    handover::signals::block();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(1 << 20)
        .enable_all()
        .build()?;
    rt.block_on(f)
}

/// Lock the home. A server that was killed while it started a program leaves a copy of its lock in
/// that child for the moment until the child executes the program, so one refusal proves nothing.
async fn take_lock(lock: &std::fs::File) -> bool {
    for _ in 0..50 {
        if lock.try_lock().is_ok() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

/// A server that is ready to be asked.
struct Parts {
    srv: Arc<Server>,
    /// Locked for as long as this server has the home.
    lock: std::fs::File,
    #[cfg(unix)]
    unix: tokio::net::UnixListener,
    #[cfg(windows)]
    pipe: tokio::net::windows::named_pipe::NamedPipeServer,
    tcp: tokio::net::TcpListener,
    tls: Option<Arc<tls::Tls>>,
    listen: String,
    /// Start the saved panes again. `None`: they are here.
    restore: Option<bool>,
}

pub async fn run(opts: Options) -> anyhow::Result<()> {
    serve(start(opts).await?).await
}

/// A server that nobody was before.
async fn start(opts: Options) -> anyhow::Result<Parts> {
    let home = opts.home.clone();
    make_private_dir(&home).with_context(|| format!("cannot use {}", home.display()))?;
    if let Err(e) = logfile::init(&home) {
        lb_common::errln!("ladybirdd: log file: {e}");
    }
    // Single instance per home.
    let mut lock_opts = std::fs::OpenOptions::new();
    lock_opts.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut lock_opts, 0o600);
    let lock = lock_opts
        .open(home.join("ladybirdd.lock"))
        .with_context(|| format!("cannot write in {}", home.display()))?;
    if !take_lock(&lock).await {
        anyhow::bail!(
            "another ladybirdd is already running for {}",
            home.display()
        );
    }

    let srv = Arc::new(Server::new(
        home.clone(),
        random_token()?,
        tokio::runtime::Handle::current(),
    ));
    if let Err(e) = shellint::install(&home) {
        log(&format!("shell integration files: {e}"));
    }
    server::spawn_lua(&srv);
    open_history(&srv, &serde_json::Value::Null);
    watch::spawn(&srv);
    spawn_git(&srv);

    // Unix socket, created 0600.
    #[cfg(unix)]
    let unix = {
        let _ = std::fs::remove_file(&srv.socket);
        let old = procinfo::umask(0o077);
        let unix = tokio::net::UnixListener::bind(&srv.socket);
        procinfo::umask(old);
        unix.with_context(|| format!("cannot listen on {}", srv.socket.display()))?
    };
    // Windows: a named pipe (first instance, so a second server for this home fails here).
    #[cfg(windows)]
    let pipe = windows::bind(&srv.socket.to_string_lossy())?;

    let tcp = match opts.port {
        Some(p) => tokio::net::TcpListener::bind((opts.listen.as_str(), p))
            .await
            .with_context(|| format!("cannot listen on {}:{p}", opts.listen))?,
        None => match tokio::net::TcpListener::bind((opts.listen.as_str(), lb_proto::DEFAULT_PORT))
            .await
        {
            Ok(l) => l,
            Err(_) => tokio::net::TcpListener::bind((opts.listen.as_str(), 0)).await?,
        },
    };
    let port = tcp.local_addr()?.port();
    srv.port.store(port as u32, Ordering::Relaxed);
    // TLS whenever the port is reachable from the network (or on request).
    let tls = if opts.tls || !lb_remote::url::is_loopback_host(&opts.listen) {
        let t = tls::load_or_create(&home, &opts.listen)?;
        log(&format!("TLS on; certificate {}", t.fingerprint));
        Some(Arc::new(t))
    } else {
        None
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd as _;
        // What the next server gets.
        let fds = handover::doc::Fds {
            lock: lock.as_raw_fd(),
            unix: unix.as_raw_fd(),
            tcp: tcp.as_raw_fd(),
        };
        let _ = srv.own.set(handover::Own::new(fds, tls.clone()));
        // A server that was killed in the middle of a change cannot delete it.
        handover::program::forget_copy(&home);
    }
    Ok(Parts {
        srv,
        lock,
        #[cfg(unix)]
        unix,
        #[cfg(windows)]
        pipe,
        tcp,
        tls,
        listen: opts.listen,
        restore: Some(!opts.no_restore),
    })
}

/// Start the command history. `given`: what the server before this one had not saved.
fn open_history(srv: &Arc<Server>, given: &serde_json::Value) {
    let settings = srv.config.read().result.settings.clone();
    let weak = Arc::downgrade(srv);
    let report = Box::new(move |ev| {
        let Some(s) = weak.upgrade() else { return };
        match ev {
            history::Event::Written(r) => s.note_save(journal::Saved::History, r),
            history::Event::Damaged(text) => s.tell("Command history was damaged", &text),
        }
    });
    let h = history::History::open_with(&srv.home, &settings, report);
    #[cfg(unix)]
    h.take_over(given);
    #[cfg(not(unix))]
    let _ = given;
    let _ = srv.history.set(h);
}

fn spawn_git(srv: &Arc<Server>) {
    let weak = Arc::downgrade(srv);
    let worker = git::GitWorker::spawn(Box::new(move |pane, info| {
        if let Some(s) = weak.upgrade() {
            s.on_git(&pane, info);
        }
    }));
    let _ = srv.git.set(worker);
}

/// Tell `lb` and the window where this server is.
fn write_server_file(srv: &Arc<Server>, sf: &ServerFile) -> anyhow::Result<()> {
    // A full disk must not keep the user out of their sessions: `lb` and the GUI find the socket
    // by its default path too, so start anyway, say so, and write the file when there is room.
    // A dead server's pid, port and token must not stay behind. After a change of the program they are
    // still right, and only the version is not.
    let path = srv.home.join("server.json");
    let data = serde_json::to_vec_pretty(sf)?;
    let old = std::fs::read(&path).unwrap_or_default();
    if old == data {
        return Ok(());
    }
    let old: Option<ServerFile> = serde_json::from_slice(&old).ok();
    if !old.is_some_and(|o| o.pid == sf.pid && o.token == sf.token) {
        let _ = std::fs::remove_file(&path);
    }
    let first = server::write_atomic(&path, &data, 0o600);
    let failed = first.is_err();
    srv.note_save(journal::Saved::ServerFile, first);
    if failed {
        let weak = Arc::downgrade(srv);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(journal::RETRY).await;
                let Some(s) = weak
                    .upgrade()
                    .filter(|s| !s.shutting.load(Ordering::SeqCst))
                else {
                    return;
                };
                let _pass = s.gate.enter_unhurried("saving").await;
                let r = server::write_atomic(&path, &data, 0o600);
                let done = r.is_ok();
                s.note_save(journal::Saved::ServerFile, r);
                if done {
                    return;
                }
            }
        });
    }
    Ok(())
}

/// Serve clients until the server is to stop.
async fn serve(parts: Parts) -> anyhow::Result<()> {
    let Parts {
        srv,
        lock,
        #[cfg(unix)]
        unix,
        #[cfg(windows)]
        pipe,
        tcp,
        tls,
        listen,
        restore,
    } = parts;
    let home = srv.home.clone();
    let port = tcp.local_addr()?.port();
    let starting = srv.gate.join("starting");
    write_server_file(
        &srv,
        &ServerFile {
            pid: std::process::id(),
            port,
            token: srv.token.clone(),
            socket: srv.socket.to_string_lossy().into_owned(),
            version: lb_proto::VERSION.into(),
            tls: tls.is_some(),
            fingerprint: tls.as_ref().map(|t| t.fingerprint.clone()),
            listen: Some(listen.clone()),
        },
    )?;

    // Before anything is saved: another version may have written what is there.
    let on_start = async {
        let home = home.clone();
        let found = tokio::task::spawn_blocking(move || backup::on_start(&home)).await;
        let found = found.unwrap_or_default();
        if let Some(text) = &found.notice {
            log(text);
            srv.tell("Another Ladybird version used this home", text);
        }
        found
    };
    let on_start = match restore {
        // The panes are here already, and their clients too: later.
        None => Some(on_start),
        Some(again) => {
            let found = on_start.await;
            if again {
                let s = srv.clone();
                tokio::task::spawn_blocking(move || s.restore(found.made.as_deref())).await?;
            } else {
                journal::keep_old(&home);
            }
            fleet::start(&srv);
            None
        }
    };
    // Before any client can connect: shares bound to panes or sessions that did not come back.
    let stale = srv.shares.drop_stale(&srv.model.lock());
    if !stale.is_empty() {
        log(&format!(
            "share: removed {} share(s) whose pane or session is gone: {}",
            stale.len(),
            stale.join(", ")
        ));
    }

    #[cfg(unix)]
    tokio::spawn(net::unix_accept(srv.clone(), unix));
    #[cfg(windows)]
    tokio::spawn(windows::pipe_accept(
        srv.clone(),
        srv.socket.to_string_lossy().into_owned(),
        pipe,
    ));
    tokio::spawn(net::tcp_accept(srv.clone(), tcp, tls));
    tokio::spawn(server::state_broadcaster(srv.clone()));
    if let Some(f) = on_start {
        f.await;
    }
    tokio::spawn(server::persister(srv.clone()));
    tokio::spawn(server::scroll_flusher(srv.clone()));
    tokio::spawn(server::hot_memory_saver(srv.clone()));
    tokio::spawn(server::ticker(srv.clone()));
    tokio::spawn(share::presence_broadcaster(srv.clone()));
    tokio::spawn(share::reaper(srv.clone()));
    tokio::spawn(share::page_beat(srv.clone()));
    tokio::spawn(push::run(srv.clone()));
    // Shares from before 0.7.1 get their second clock now, not when the first five minutes are over.
    srv.shares.checkpoint();
    tokio::spawn(share::keep_time(srv.clone()));
    tokio::spawn(backup::expire(home.clone()));
    {
        let s = srv.clone();
        tokio::spawn(async move {
            loop {
                // Idle with nothing open: no timer (footprint, 0 idle wakeups).
                if s.uploads.open_count() == 0 {
                    s.uploads.kick.notified().await;
                }
                tokio::time::sleep(Duration::from_secs(600)).await;
                let _pass = s.gate.enter_unhurried("deleting old uploads").await;
                s.uploads.reap(Duration::from_secs(600));
            }
        });
    }
    log(&format!(
        "listening on {} and {listen}:{port}",
        srv.socket.display(),
    ));
    drop(starting);

    #[cfg(unix)]
    {
        let own = srv.own.get().context("the server does not know itself")?;
        handover::signals::until_stopped(&srv, &own.ears).await?;
        // Another server must not take over now, nor find this one half stopped.
        let s = srv.clone();
        tokio::task::spawn_blocking(move || handover::no_more(&s)).await?;
    }
    #[cfg(windows)]
    {
        let stop = windows::stop_signal();
        tokio::select! {
            _ = srv.shutdown.notified() => {}
            r = stop => r?,
        }
    }
    let s = srv.clone();
    tokio::task::spawn_blocking(move || shutdown(&s)).await?;
    drop(lock);
    Ok(())
}

/// Save everything, stop panes, remove the runtime files. State and scrollback are kept.
fn shutdown(srv: &Server) {
    srv.shutting.store(true, Ordering::SeqCst);
    srv.fleets.shutdown(srv);
    if let Err(e) = srv.save_state() {
        log(&format!("save state: {e}"));
    }
    srv.shares.checkpoint();
    srv.flush_scrollback(true);
    if let Some(h) = srv.history.get() {
        // Barrier: queued records reach the database, then the writer stops.
        let _ = h.stats();
        h.close();
    }
    let rts: Vec<_> = srv.panes.lock().values().cloned().collect();
    for rt in rts {
        rt.kill();
    }
    // Panes closed a moment ago stay closed.
    for n in srv.closed.numbers() {
        srv.forget_text(n);
    }
    backup::on_stop(&srv.home);
    for c in srv.conns.lock().iter() {
        c.close();
    }
    let _ = std::fs::remove_file(&srv.socket);
    let _ = std::fs::remove_file(srv.home.join("server.json"));
    log("stopped");
}
