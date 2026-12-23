//! Small helpers shared by the Ladybird binaries (ladybirdd, ladybird, lb): WCAG contrast maths,
//! local crash reports, RFC 3339 timestamps, private directories, atomic file writes, SHA-256,
//! the file/URL open policy shared by the GUI and `lb open` (`open`), and the Markdown runbook
//! parser (`lb runbook`, the GUI runbook panel, plan runbook tasks).
//! Only serde/serde_json as dependencies (no Lua), no global state beyond the crash hook.

pub mod contrast;
pub mod crash;
pub mod fs;
pub mod hash;
pub mod open;
pub mod runbook;
pub mod time;

/// The workspace version (the same value as `lb_proto::VERSION`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
