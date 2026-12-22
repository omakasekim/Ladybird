//! Clipboard sync across servers, without echo loops.
//!
//! A `clipboard` event from one server is mirrored to the others with `clipboard.set`; those servers
//! broadcast it back to us. Every set we send carries `source` (this GUI's random id, which servers echo
//! in the event), so our own echoes are recognised and never mirrored again, even when the user has
//! copied something newer in the meantime.

use lb_remote::registry::ClipboardSync;
use serde_json::{Value, json};

/// Servers a clipboard text may be sent to: online ones whose policy `sends()`
/// (docs/SECURITY.md, "Clipboard policy": receive-only unless a server is set to `both`),
/// except `origin`, where the text came from.
pub fn send_targets<'a>(
    servers: impl IntoIterator<Item = (&'a str, ClipboardSync, bool)>,
    origin: Option<&str>,
) -> Vec<String> {
    servers
        .into_iter()
        .filter(|(id, policy, online)| *online && policy.sends() && Some(*id) != origin)
        .map(|(id, _, _)| id.to_string())
        .collect()
}

pub struct ClipSync {
    id: String,
    last: String,
}

impl Default for ClipSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipSync {
    pub fn new() -> ClipSync {
        let mut b = [0u8; 8];
        let ok = std::fs::File::open("/dev/urandom")
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b))
            .is_ok();
        let id = if ok {
            b.iter().map(|x| format!("{x:02x}")).collect()
        } else {
            format!("{}-{:?}", std::process::id(), std::time::Instant::now())
        };
        ClipSync {
            id: format!("gui-{id}"),
            last: String::new(),
        }
    }

    /// `clipboard.set` params for `text`.
    pub fn params(&self, text: &str) -> Value {
        json!({ "text": text, "source": self.id })
    }

    /// The user (or a local terminal via OSC 52) copied `text`. False when it is what we already have.
    pub fn local(&mut self, text: &str) -> bool {
        if text == self.last {
            return false;
        }
        self.last = text.to_string();
        true
    }

    /// A `clipboard` event arrived. Some(text) = new: put it on the system clipboard and mirror it to
    /// the other servers. None = our own echo or a repeat.
    pub fn incoming<'a>(&mut self, data: &'a Value) -> Option<&'a str> {
        let text = data.get("text").and_then(Value::as_str)?;
        if data.get("source").and_then(Value::as_str) == Some(self.id.as_str()) {
            return None;
        }
        if text == self.last {
            return None;
        }
        self.last = text.to_string();
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Security regression (SECURITY.md, "Clipboard policy"): local copies only go to servers
    /// set to `both`; offline servers and the origin get nothing.
    #[test]
    fn only_both_servers_receive_copies() {
        use ClipboardSync::*;
        let servers = [
            ("r1", Receive, true),
            ("r2", Both, true),
            ("r3", Off, true),
            ("r4", Both, false),
            ("r5", Both, true),
        ];
        assert_eq!(send_targets(servers, None), ["r2", "r5"]);
        assert_eq!(send_targets(servers, Some("r2")), ["r5"]);
        assert!(Receive.receives() && Both.receives() && !Off.receives());
        assert!(ClipboardSync::default() == Receive);
    }

    #[test]
    fn echo_and_repeats_are_dropped() {
        let mut a = ClipSync::new();
        let b = ClipSync::new();
        assert_ne!(a.params("x")["source"], b.params("x")["source"]);
        let ev = json!({ "text": "hi", "origin_host": "box" });
        assert_eq!(a.incoming(&ev), Some("hi"));
        assert_eq!(a.incoming(&ev), None, "repeat");
        // Our own mirror coming back, even after a newer local copy.
        assert!(a.local("newer"));
        let mut echo = a.params("hi");
        echo["origin_host"] = json!("other");
        assert_eq!(a.incoming(&echo), None);
        assert!(!a.local("newer"));
        assert_eq!(a.incoming(&json!({ "nope": 1 })), None);
    }
}
