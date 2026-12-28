//! Windows local transport: the server's named pipe (`lb_proto::local_pipe_name`) and starting
//! `ladybirdd.exe` detached. Type-checked only (see docs/platforms.md).

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

/// `ERROR_PIPE_BUSY`: every instance is taken; the server creates the next one right away.
const ERROR_PIPE_BUSY: i32 = 231;

pub(super) async fn open_pipe(home: &std::path::Path) -> Result<NamedPipeClient, String> {
    let name = lb_proto::local_pipe_name(&home.to_string_lossy());
    for _ in 0..50 {
        match ClientOptions::new().open(&name) {
            Ok(c) => return Ok(c),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(e) => return Err(format!("{name}: {e}")),
        }
    }
    Err(format!("{name}: busy"))
}

pub(super) fn spawn_daemon(home: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    if cfg!(test) {
        return Err(std::io::Error::other(
            "not spawning ladybirdd under cargo test",
        ));
    }
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let beside = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("ladybirdd.exe")))
        .filter(|p| p.is_file());
    let mut cmd = match beside {
        Some(p) => Command::new(p),
        None => lb_common::program::command("ladybirdd"),
    };
    cmd.env("LADYBIRD_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("ladybirdd-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}
