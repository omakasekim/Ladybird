//! Windows pieces of ladybirdd (type-checked only; see docs/platforms.md): the named-pipe
//! local transport that replaces `ladybird.sock`, a CSPRNG for the token, and console
//! control events in place of SIGTERM/SIGINT.

use crate::server::Server;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

/// Pipe name for `home` (also written to server.json `socket`).
pub fn pipe_name(home: &std::path::Path) -> String {
    lb_proto::local_pipe_name(&home.to_string_lossy())
}

fn create(name: &str, first: bool) -> std::io::Result<NamedPipeServer> {
    // Local clients only. The default DACL grants the creating user (plus SYSTEM and
    // administrators) access, which plays the role of the Unix socket's 0600 mode.
    ServerOptions::new()
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .create(name)
}

/// Create the first pipe instance now, so a second server for the same home fails fast.
pub fn bind(name: &str) -> std::io::Result<NamedPipeServer> {
    create(name, true)
}

/// Accept loop: each connected instance is served with the J/B framing of the Unix socket,
/// and a fresh instance is created before serving so the next client can connect.
pub async fn pipe_accept(srv: Arc<Server>, name: String, mut server: NamedPipeServer) {
    loop {
        if let Err(e) = server.connect().await {
            crate::log(&format!("pipe accept: {e}"));
            tokio::time::sleep(Duration::from_millis(100)).await;
            match create(&name, false) {
                Ok(s) => server = s,
                Err(e) => crate::log(&format!("pipe create: {e}")),
            }
            continue;
        }
        let next = match create(&name, false) {
            Ok(s) => s,
            Err(e) => {
                crate::log(&format!("pipe create: {e}"));
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let connected = std::mem::replace(&mut server, next);
        let (rd, wr) = tokio::io::split(connected);
        let conn = srv.new_conn();
        let task = srv.tasks.join();
        tokio::spawn(crate::net::stream_conn(srv.clone(), conn, task, rd, wr));
    }
}

/// Fill `buf` from the system CSPRNG (BCryptGenRandom, system-preferred RNG).
pub fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    let len = u32::try_from(buf.len()).map_err(std::io::Error::other)?;
    // SAFETY: `buf` is valid and writable for `len` bytes; a null algorithm handle is allowed
    // with BCRYPT_USE_SYSTEM_PREFERRED_RNG.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(std::io::Error::other(format!(
            "BCryptGenRandom failed: {status:#x}"
        )));
    }
    Ok(())
}

/// Resolves on Ctrl+C, Ctrl+Break, console close, logoff or shutdown.
pub async fn stop_signal() -> std::io::Result<()> {
    use tokio::signal::windows;
    let mut c = windows::ctrl_c()?;
    let mut brk = windows::ctrl_break()?;
    let mut close = windows::ctrl_close()?;
    let mut logoff = windows::ctrl_logoff()?;
    let mut shut = windows::ctrl_shutdown()?;
    tokio::select! {
        _ = c.recv() => {}
        _ = brk.recv() => {}
        _ = close.recv() => {}
        _ = logoff.recv() => {}
        _ = shut.recv() => {}
    }
    Ok(())
}
