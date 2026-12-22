//! `$LADYBIRD_HOME/servers.json`: remote servers registered by `lb connect`, read by the GUI and `lb --server NAME`.
//!
//! ```json
//! { "version": 1,
//!   "servers": [
//!     { "name": "devbox", "transport": "ssh", "added_at": 1734850000,
//!       "socket": "/Users/me/.ladybird/remote/devbox.sock",
//!       "ssh": { "target": "me@devbox", "port": null, "control_path": "/Users/me/.ladybird/ssh/devbox.ctl",
//!                "remote_socket": "/home/me/.ladybird/ladybird.sock", "options": [] } },
//!     { "name": "lan", "transport": "ws", "added_at": 1734850000,
//!       "url": "wss://10.0.0.2:7711/ws", "token": "…", "fingerprint": "sha256:…" } ] }
//! ```
//! Additive: unknown fields are ignored, every new field must have a default. Mode 0600 (it can hold tokens).

use crate::ssh::SshSpec;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const SERVERS_FILE: &str = "servers.json";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Registry {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub servers: Vec<ServerEntry>,
}

fn one() -> u32 {
    1
}

impl Default for Registry {
    fn default() -> Self {
        Registry {
            version: 1,
            servers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServerEntry {
    pub name: String,
    #[serde(flatten)]
    pub transport: Transport,
    #[serde(default)]
    pub added_at: u64,
    /// Clipboard sharing with this server (docs/SECURITY.md, "Clipboard policy").
    #[serde(default, skip_serializing_if = "ClipboardSync::is_default")]
    pub clipboard_sync: ClipboardSync,
}

/// Which way the GUI shares the clipboard with a remote server. `receive` (the default): copies
/// made on the server (OSC 52 in its panes, `lb copy` there) reach this machine's clipboard, but
/// nothing copied here is ever sent to it. `both`: local copies are mirrored to it too. `off`:
/// neither.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardSync {
    Off,
    #[default]
    Receive,
    Both,
}

impl ClipboardSync {
    fn is_default(&self) -> bool {
        *self == ClipboardSync::Receive
    }

    /// Clipboard events from the server may be put on the local clipboard.
    pub fn receives(self) -> bool {
        self != ClipboardSync::Off
    }

    /// Local copies (and copies from other servers) may be sent to the server.
    pub fn sends(self) -> bool {
        self == ClipboardSync::Both
    }

    pub fn parse(s: &str) -> Option<ClipboardSync> {
        match s {
            "off" => Some(ClipboardSync::Off),
            "receive" => Some(ClipboardSync::Receive),
            "both" => Some(ClipboardSync::Both),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum Transport {
    /// The remote server's Unix socket, forwarded by an ssh control master to `socket` here. No token.
    Ssh { socket: String, ssh: SshSpec },
    /// Direct WebSocket. `wss://` uses `fingerprint` (else known_servers.json) for pinning.
    Ws {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint: Option<String>,
    },
}

/// Names are used in file names: 1-32 of `[A-Za-z0-9._-]`, not starting with '.' or '-'.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 32
        && !n.starts_with(['.', '-'])
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn path(home: &Path) -> PathBuf {
    home.join(SERVERS_FILE)
}

impl Registry {
    pub fn load(home: &Path) -> Result<Registry> {
        let p = path(home);
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .with_context(|| format!("{} is corrupt; fix or remove it", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
        }
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        let p = path(home);
        crate::write_private(&p, &serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("writing {}", p.display()))
    }

    pub fn get(&self, name: &str) -> Option<&ServerEntry> {
        self.servers.iter().find(|s| s.name == name)
    }

    /// Insert or replace by name.
    pub fn upsert(&mut self, e: ServerEntry) -> Result<()> {
        if !valid_name(&e.name) {
            bail!(
                "bad server name {:?}: use 1-32 letters, digits, '.', '_' or '-'",
                e.name
            );
        }
        match self.servers.iter_mut().find(|s| s.name == e.name) {
            Some(s) => *s = e,
            None => self.servers.push(e),
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Option<ServerEntry> {
        let i = self.servers.iter().position(|s| s.name == name)?;
        Some(self.servers.remove(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_format() {
        let d = tempfile::tempdir().unwrap();
        let mut r = Registry::load(d.path()).unwrap();
        assert!(r.servers.is_empty());
        r.upsert(ServerEntry {
            name: "devbox".into(),
            transport: Transport::Ssh {
                socket: "/h/remote/devbox.sock".into(),
                ssh: SshSpec::new("me@devbox", None, Path::new("/h/ssh/devbox.ctl")),
            },
            added_at: 5,
            clipboard_sync: ClipboardSync::Both,
        })
        .unwrap();
        r.upsert(ServerEntry {
            name: "lan".into(),
            transport: Transport::Ws {
                url: "wss://10.0.0.2:7711/ws".into(),
                token: Some("t".into()),
                fingerprint: None,
            },
            added_at: 6,
            clipboard_sync: ClipboardSync::default(),
        })
        .unwrap();
        assert!(
            r.upsert(ServerEntry {
                name: "../x".into(),
                transport: Transport::Ws {
                    url: "ws://x".into(),
                    token: None,
                    fingerprint: None
                },
                added_at: 0,
                clipboard_sync: ClipboardSync::default(),
            })
            .is_err()
        );
        r.save(d.path()).unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path(d.path())).unwrap()).unwrap();
        assert_eq!(v["servers"][0]["transport"], "ssh");
        assert_eq!(v["servers"][0]["ssh"]["target"], "me@devbox");
        assert_eq!(v["servers"][1]["transport"], "ws");
        assert_eq!(v["servers"][1]["token"], "t");
        assert!(v["servers"][1].get("fingerprint").is_none());
        // The clipboard policy is stored only when it is not the default (receive).
        assert_eq!(v["servers"][0]["clipboard_sync"], "both");
        assert!(v["servers"][1].get("clipboard_sync").is_none());
        let back = Registry::load(d.path()).unwrap();
        assert_eq!(back, r);
        // Unknown fields from newer writers are ignored.
        std::fs::write(
            path(d.path()),
            br#"{"version":2,"servers":[{"name":"a","transport":"ws","url":"wss://a","future":1}],"x":[]}"#,
        )
        .unwrap();
        let r = Registry::load(d.path()).unwrap();
        assert_eq!(r.get("a").map(|e| e.added_at), Some(0));
    }

    #[test]
    fn names() {
        assert!(valid_name("dev-box.2"));
        for bad in ["", ".x", "-x", "a/b", "a b", &"x".repeat(33)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
