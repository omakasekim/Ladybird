//! Shared Ladybird protocol types. Pure data, no I/O. See docs/ARCHITECTURE.md.

pub mod frame;
pub mod model;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 7711;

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
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServerInfo {
    pub version: String,
    pub pid: u32,
    pub hostname: String,
    pub home: String,
    pub started_at: u64,
    pub uptime_s: u64,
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
