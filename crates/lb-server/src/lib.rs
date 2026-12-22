//! `ladybirdd`: the Ladybird server. Owns every terminal; clients attach over a Unix socket or
//! WebSocket. See docs/ARCHITECTURE.md.

pub mod api;
pub mod conn;
pub mod git;
pub mod layout;
pub mod luahost;
pub mod net;
pub mod procinfo;
pub mod pty;
pub mod server;
pub mod shellint;
pub mod term;
pub mod upload;

use lb_proto::ServerFile;
use server::{Options, Server};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};

pub fn log(msg: &str) {
    eprintln!("[ladybirdd {}] {msg}", server::now_s());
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
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn make_private_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
}

/// Build the runtime and run until stopped.
pub fn run_blocking(opts: Options) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(1 << 20)
        .enable_all()
        .build()?;
    rt.block_on(run(opts))
}

pub async fn run(opts: Options) -> anyhow::Result<()> {
    let home = opts.home.clone();
    make_private_dir(&home)?;
    // Single instance per home.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("ladybirdd.lock"))?;
    if lock.try_lock().is_err() {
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
    {
        let weak = Arc::downgrade(&srv);
        let worker = git::GitWorker::spawn(Box::new(move |pane, info| {
            if let Some(s) = weak.upgrade() {
                s.on_git(&pane, info);
            }
        }));
        let _ = srv.git.set(worker);
    }

    // Unix socket, created 0600.
    let _ = std::fs::remove_file(&srv.socket);
    let old = procinfo::umask(0o077);
    let unix = tokio::net::UnixListener::bind(&srv.socket);
    procinfo::umask(old);
    let unix = unix?;

    let tcp = match opts.port {
        Some(p) => tokio::net::TcpListener::bind((opts.listen.as_str(), p)).await?,
        None => match tokio::net::TcpListener::bind((opts.listen.as_str(), lb_proto::DEFAULT_PORT))
            .await
        {
            Ok(l) => l,
            Err(_) => tokio::net::TcpListener::bind((opts.listen.as_str(), 0)).await?,
        },
    };
    let port = tcp.local_addr()?.port();
    srv.port.store(port as u32, Ordering::Relaxed);

    let sf = ServerFile {
        pid: std::process::id(),
        port,
        token: srv.token.clone(),
        socket: srv.socket.to_string_lossy().into_owned(),
        version: lb_proto::VERSION.into(),
    };
    server::write_atomic(
        &home.join("server.json"),
        &serde_json::to_vec_pretty(&sf)?,
        0o600,
    )?;

    if !opts.no_restore {
        let s = srv.clone();
        tokio::task::spawn_blocking(move || s.restore()).await?;
    }

    tokio::spawn(net::unix_accept(srv.clone(), unix));
    tokio::spawn(net::tcp_accept(srv.clone(), tcp));
    tokio::spawn(server::state_broadcaster(srv.clone()));
    tokio::spawn(server::persister(srv.clone()));
    tokio::spawn(server::scroll_flusher(srv.clone()));
    tokio::spawn(server::ticker(srv.clone()));
    {
        let s = srv.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                s.uploads.reap(Duration::from_secs(600));
            }
        });
    }
    log(&format!(
        "listening on {} and {}:{port}",
        srv.socket.display(),
        opts.listen
    ));

    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    let mut hup = signal(SignalKind::hangup())?;
    loop {
        tokio::select! {
            _ = srv.shutdown.notified() => break,
            _ = term.recv() => break,
            _ = int.recv() => break,
            _ = hup.recv() => continue,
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
    if let Err(e) = srv.save_state() {
        log(&format!("save state: {e}"));
    }
    srv.flush_scrollback(true);
    let rts: Vec<_> = srv.panes.lock().values().cloned().collect();
    for rt in rts {
        rt.kill();
    }
    for c in srv.conns.lock().iter() {
        c.close();
    }
    let _ = std::fs::remove_file(&srv.socket);
    let _ = std::fs::remove_file(srv.home.join("server.json"));
    log("stopped");
}
