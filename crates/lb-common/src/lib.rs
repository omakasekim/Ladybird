//! Small helpers shared by the Ladybird binaries (ladybirdd, ladybird, lb): WCAG contrast maths,
//! local crash reports, RFC 3339 timestamps, private directories, atomic file writes, SHA-256,
//! the file/URL open policy shared by the GUI and `lb open` (`open`), the Markdown runbook
//! parser (`lb runbook`, the GUI runbook panel, plan runbook tasks), and git worktrees for agents
//! (`worktree`: `lb agent`, plans, review, fleets), moments another program can read (`mono`), and where the
//! programs are that are started by name (`program`).
//! Only serde/serde_json (and libc on Unix) as dependencies (no Lua), no global state beyond the crash hook.

pub mod agents;
pub mod child;
pub mod clock;
pub mod contrast;
pub mod crash;
pub mod fs;
pub mod hash;
pub mod mono;
pub mod open;
pub mod program;
pub mod runbook;
pub mod settings;
#[cfg(unix)]
#[doc(hidden)]
pub mod standins;
#[doc(hidden)]
pub mod testdir;
pub mod time;
pub mod version;
pub mod worktree;

/// `eprintln!` that never panics. The standard macro panics when stderr cannot be written (its log
/// file is on a full disk, its terminal is gone), and a log line must not take a server or a
/// window with it.
#[macro_export]
macro_rules! errln {
    ($($arg:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($arg)*);
    }};
}

/// The workspace version (the same value as `lb_proto::VERSION`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
