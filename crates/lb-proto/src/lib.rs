//! Shared Ladybird protocol types. Pure data, no I/O. See docs/ARCHITECTURE.md.

pub mod frame;
pub mod model;
pub mod wal;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 7711;

/// Windows local transport: the named pipe that replaces `<home>/ladybird.sock`.
/// `\\.\pipe\ladybird-<16 hex>`, where the hex is FNV-1a 64 of the home path
/// (ASCII-lowercased, `/` → `\\`, trailing separators dropped) so every client derives the
/// same name. The server also writes it to `server.json` `socket`.
///
/// ```
/// let a = lb_proto::local_pipe_name(r"C:\Users\Me\.ladybird");
/// assert!(a.starts_with(r"\\.\pipe\ladybird-") && a.len() == r"\\.\pipe\ladybird-".len() + 16);
/// // Case, slash direction and trailing separators do not change the name.
/// assert_eq!(a, lb_proto::local_pipe_name("c:/users/me/.ladybird/"));
/// ```
pub fn local_pipe_name(home: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let norm = home.trim_end_matches(['/', '\\']);
    for b in norm.bytes() {
        let b = match b {
            b'/' => b'\\',
            b => b.to_ascii_lowercase(),
        };
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!(r"\\.\pipe\ladybird-{h:016x}")
}

/// Client → server request.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    NotFound,
    Unauthorized,
    Conflict,
    Internal,
}

/// Server → client message: a response (has `id`) or an event (has `event`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ServerMessage {
    Response {
        id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<RpcError>,
    },
    Event {
        event: String,
        #[serde(default)]
        data: Value,
    },
}

/// `$LADYBIRD_HOME/server.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServerFile {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub socket: String,
    pub version: String,
    /// The TCP port speaks TLS (wss://).
    #[serde(default)]
    pub tls: bool,
    /// "sha256:<64 hex>" of the TLS certificate (DER), when `tls`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    /// The address the TCP port listens on, as given with `--listen` (servers before 0.7 do not
    /// write it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServerInfo {
    pub version: String,
    pub pid: u32,
    pub hostname: String,
    pub home: String,
    pub started_at: u64,
    pub uptime_s: u64,
    /// Why the server cannot save right now (disk full, read-only home); absent when saving works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_error: Option<String>,
    /// It knows `server.restart`: another version can go on in its place while programs run. Servers before
    /// that leave it out, and so do those on systems that have no way for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hands_over: bool,
    /// How the last `server.restart` ended, if there was one that got as far as the new program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_restart: Option<Restarted>,
}

/// The answer to `server.restart`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Restarted {
    /// Counts up, so that a client that has lost its connection knows whether this is about its own request.
    pub number: u64,
    /// The version that goes on.
    pub version: String,
    /// The version that has stopped.
    pub before: String,
    /// So many panes went on.
    pub panes: usize,
    /// How long nothing moved.
    pub paused_ms: u64,
    /// The new program ended while it took over, and the old one goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct StateSnapshot {
    pub sessions: Vec<model::Session>,
    pub panes: std::collections::BTreeMap<String, model::Pane>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Binding {
    /// "cmd+d", or a space-separated sequence "ctrl+a d".
    pub keys: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActionInfo {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Font {
    pub family: String,
    pub size: f32,
}

impl Default for Font {
    fn default() -> Self {
        Font {
            family: "Menlo".into(),
            size: 13.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct ConfigResult {
    pub keymap: Vec<Binding>,
    #[serde(default)]
    pub modes: std::collections::BTreeMap<String, Vec<Binding>>,
    #[serde(default)]
    pub actions: Vec<ActionInfo>,
    pub theme: String,
    pub font: Font,
    #[serde(default)]
    pub settings: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ThemeUi {
    pub accent: String,
    pub sidebar: String,
    pub border: String,
    pub muted: String,
    pub working: String,
    pub waiting: String,
    pub done: String,
    pub failed: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Theme {
    pub name: String,
    pub appearance: Appearance,
    pub background: String,
    pub foreground: String,
    pub cursor: String,
    pub selection: String,
    /// 16 colours, `#rrggbb`.
    pub ansi: Vec<String>,
    pub ui: ThemeUi,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    Dark,
    Light,
}

#[cfg(test)]
mod pipe_name_tests {
    use super::local_pipe_name;

    #[test]
    fn stable_and_normalised() {
        let a = local_pipe_name(r"C:\Users\Me\.ladybird");
        assert!(a.starts_with(r"\\.\pipe\ladybird-"));
        assert_eq!(a.len(), r"\\.\pipe\ladybird-".len() + 16);
        assert_eq!(a, local_pipe_name("c:/users/me/.ladybird/"));
        assert_ne!(a, local_pipe_name(r"C:\Users\Me\.ladybird2"));
    }
}
