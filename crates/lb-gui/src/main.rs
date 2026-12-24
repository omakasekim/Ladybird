//! `ladybird`: the native GUI.
//! Core: app.rs, model.rs, ui.rs, render/, term/, layout/, net/, input/.
//! Chrome (tab bar, sidebar, palette, panels, settings): chrome/, theme/.
mod a11y;
mod app;
mod chrome;
mod crash;
#[cfg(test)]
mod goldens;
mod i18n;
mod input;
#[cfg(test)]
mod latbench;
mod layout;
mod model;
mod net;
#[cfg(test)]
mod perfbench;
mod render;
mod review;
mod term;
mod theme;
mod timing;
mod ui;

const HELP: &str = "ladybird - GPU terminal multiplexer for agents and shells

Usage: ladybird [--help] [--version]

Opens the window and connects to the local server ($LADYBIRD_HOME, default ~/.ladybird),
starting `ladybirdd` if none is running. Remote servers are added in Settings > Servers.

Environment:
  LADYBIRD_HOME      data directory (server.json, socket, config)
  LADYBIRD_NO_SPAWN  never start ladybirdd; only connect to a running one
  LADYBIRD_TRACE     print frame / latency / startup timings to stderr
  LADYBIRD_X11       1: use X11 where Wayland runs (Linux)
  LB_TIMING          print startup phase timings (`timing: <phase> <ms>`) to stderr
";

/// macOS reads `MallocSpaceEfficient` when a program starts: malloc then gives the pages of freed
/// scrollback back, which it otherwise keeps for good. Info.plist sets it for the window. What the
/// window starts (`ladybirdd`, an editor) must not inherit it.
#[cfg(target_os = "macos")]
fn forget_malloc_setting() {
    const OURS: &str = "LADYBIRD_MALLOC_SET";
    if std::env::var_os(OURS).is_some() {
        // SAFETY: called first in `main`, with one thread: nothing reads the environment now.
        unsafe {
            std::env::remove_var(OURS);
            std::env::remove_var("MallocSpaceEfficient");
        }
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    forget_malloc_setting();
    #[cfg(all(unix, not(target_os = "macos")))]
    app::linux::read_x11_wish();
    timing::init();
    let mut args = std::env::args().skip(1);
    if let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" | "help" => {
                print!("{HELP}");
                return;
            }
            "-V" | "--version" | "version" => {
                println!("ladybird {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            // macOS passes -psn_* when launched from Finder on old systems; ignore it.
            s if s.starts_with("-psn_") => {}
            other => {
                eprintln!("ladybird: unknown argument {other:?} (try --help)");
                std::process::exit(2);
            }
        }
    }
    crash::install(app::ladybird_home());
    if let Err(e) = app::run() {
        eprintln!("ladybird: {e:#}");
        std::process::exit(1);
    }
}
