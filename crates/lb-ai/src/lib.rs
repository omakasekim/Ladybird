//! Opt-in help from a local language model (v0.5, docs/SECURITY.md "Local AI").
//!
//! Everything here is off unless the user sets `ladybird.set { ai = { enabled = true } }`:
//! `enabled` (false), `endpoint` ("http://127.0.0.1:11434"), `model` ("qwen2.5:1.5b"),
//! `max_context_lines` (200), `allow_remote` (false), `api` ("auto" | "ollama" | "openai"),
//! `timeout_s` (60: the longest wait for the next byte of the answer).
//!
//! The endpoint must be a loopback address (`127.0.0.0/8`, `::1`, or `localhost` resolving
//! only to loopback) unless `allow_remote = true`. The client is plain HTTP/1.1 over
//! `std::net`: no TLS, no proxies, no redirects, no SDK. It speaks the Ollama chat API
//! (`POST /api/chat`, NDJSON stream) and the OpenAI-compatible one
//! (`POST /v1/chat/completions`, SSE stream).
//!
//! The model's answer is untrusted text: [`clean`] strips control characters (and bidi
//! overrides) from every chunk before it reaches the caller, and nothing is ever run.

mod http;
mod prompt;

pub use prompt::{
    BlockContext, EXPLAIN_QUESTION, Message, SYSTEM, messages, render_prompt, suggested_command,
};

use serde_json::{Value, json};
use std::fmt;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:11434";
pub const DEFAULT_MODEL: &str = "qwen2.5:1.5b";
pub const DEFAULT_CONTEXT_LINES: usize = 200;
pub const DEFAULT_TIMEOUT_S: f64 = 60.0;
/// Hard cap on `max_context_lines`.
pub const MAX_CONTEXT_LINES: usize = 2000;
/// The answer is cut off past this many bytes.
pub const MAX_ANSWER_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// `POST <endpoint>/api/chat`, NDJSON stream.
    Ollama,
    /// `POST <endpoint>[/v1]/chat/completions`, SSE stream.
    OpenAi,
}

/// `settings.ai`.
#[derive(Clone, Debug, PartialEq)]
pub struct AiConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub model: String,
    pub max_context_lines: usize,
    pub allow_remote: bool,
    /// None = guess from the endpoint path (`/v1` = OpenAI, else Ollama).
    pub api: Option<Api>,
    pub timeout_s: f64,
}

impl Default for AiConfig {
    fn default() -> Self {
        AiConfig {
            enabled: false,
            endpoint: DEFAULT_ENDPOINT.into(),
            model: DEFAULT_MODEL.into(),
            max_context_lines: DEFAULT_CONTEXT_LINES,
            allow_remote: false,
            api: None,
            timeout_s: DEFAULT_TIMEOUT_S,
        }
    }
}

impl AiConfig {
    /// From a whole `settings` object (reads its `ai` table). Missing or odd values fall back
    /// to the defaults; `enabled` is true only for a literal `true`.
    pub fn from_settings(settings: &Value) -> AiConfig {
        AiConfig::from_ai(settings.get("ai").unwrap_or(&Value::Null))
    }

    /// From the `ai` table itself.
    pub fn from_ai(v: &Value) -> AiConfig {
        let d = AiConfig::default();
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        AiConfig {
            enabled: v.get("enabled").and_then(Value::as_bool) == Some(true),
            endpoint: text("endpoint").unwrap_or(d.endpoint),
            model: text("model").unwrap_or(d.model),
            max_context_lines: v
                .get("max_context_lines")
                .and_then(Value::as_f64)
                .map(|n| n.clamp(0.0, MAX_CONTEXT_LINES as f64) as usize)
                .unwrap_or(d.max_context_lines),
            allow_remote: v.get("allow_remote").and_then(Value::as_bool) == Some(true),
            api: match text("api")
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("ollama") => Some(Api::Ollama),
                Some("openai") => Some(Api::OpenAi),
                _ => None,
            },
            timeout_s: v
                .get("timeout_s")
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite() && *t > 0.0)
                .map(|t| t.clamp(0.05, 3600.0))
                .unwrap_or(d.timeout_s),
        }
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs_f64(self.timeout_s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// `ai.enabled` is not true.
    Disabled,
    /// The endpoint URL is malformed or unsupported (https, user info).
    Endpoint(String),
    /// A non-loopback endpoint without `ai.allow_remote = true`.
    NotLoopback(String),
    Connect(String),
    /// No byte for `timeout_s`.
    Timeout,
    /// Non-2xx answer: status and the server's message.
    Http(u16, String),
    /// The model server reported an error inside the stream, or sent something unreadable.
    Model(String),
    Io(String),
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Disabled => write!(
                f,
                "local AI is off: set `ai = {{ enabled = true }}` in init.lua (ladybird.set)"
            ),
            Error::Endpoint(m) => write!(f, "ai.endpoint: {m}"),
            Error::NotLoopback(h) => write!(
                f,
                "ai.endpoint {h} is not a loopback address; set ai.allow_remote = true to send \
                 terminal output to another machine"
            ),
            Error::Connect(m) => write!(f, "cannot reach the model server: {m}"),
            Error::Timeout => write!(f, "the model server stopped answering (ai.timeout_s)"),
            Error::Http(code, m) => write!(f, "model server answered HTTP {code}: {m}"),
            Error::Model(m) => write!(f, "model server: {m}"),
            Error::Io(m) => write!(f, "model server connection: {m}"),
            Error::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for Error {}

/// A checked endpoint, ready to connect.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Host as written (for the Host header).
    pub host: String,
    pub port: u16,
    /// The addresses to try (all loopback unless `allow_remote`).
    pub addrs: Vec<SocketAddr>,
    pub api: Api,
    /// Request path: `/api/chat` or `/v1/chat/completions` under the endpoint's path.
    pub path: String,
}

/// Parse and check `cfg.endpoint`: `http://host[:port][/path]`.
pub fn resolve(cfg: &AiConfig) -> Result<Target, Error> {
    let url = cfg.endpoint.trim();
    let rest = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some((scheme, _)) => {
            return Err(Error::Endpoint(format!(
                "scheme {scheme}:// is not supported (plain http to a local server only)"
            )));
        }
        None => url,
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err(Error::Endpoint(
            "user info in the URL is not supported".into(),
        ));
    }
    if path.contains(['?', '#', ' ', '\r', '\n']) {
        return Err(Error::Endpoint(
            "no query, fragment or spaces in the path".into(),
        ));
    }
    let (host, port) = split_host_port(authority)?;
    if host.is_empty() {
        return Err(Error::Endpoint(format!("no host in {url:?}")));
    }
    let lit: Option<IpAddr> = host.parse().ok();
    let named_local = host.eq_ignore_ascii_case("localhost");
    if !cfg.allow_remote && !lit.is_some_and(|ip| ip.is_loopback()) && !named_local {
        return Err(Error::NotLoopback(host));
    }
    let addrs: Vec<SocketAddr> = match lit {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| Error::Connect(format!("{host}: {e}")))?
            .collect(),
    };
    // `localhost` must resolve to loopback only: a hosts-file entry pointing it elsewhere
    // would otherwise send the prompt off the machine.
    if !cfg.allow_remote && addrs.iter().any(|a| !a.ip().is_loopback()) {
        return Err(Error::NotLoopback(host));
    }
    if addrs.is_empty() {
        return Err(Error::Connect(format!("{host}: no address")));
    }
    let mut prefix = path.trim_end_matches('/').to_owned();
    if let Some(p) = prefix.strip_suffix("/chat/completions") {
        prefix = p.to_owned();
    } else if let Some(p) = prefix.strip_suffix("/api/chat") {
        prefix = p.to_owned();
    }
    let api = cfg.api.unwrap_or(
        if prefix.ends_with("/v1") || path.contains("/chat/completions") {
            Api::OpenAi
        } else {
            Api::Ollama
        },
    );
    let path = match api {
        Api::Ollama => format!("{prefix}/api/chat"),
        Api::OpenAi if prefix.ends_with("/v1") => format!("{prefix}/chat/completions"),
        Api::OpenAi => format!("{prefix}/v1/chat/completions"),
    };
    Ok(Target {
        host,
        port,
        addrs,
        api,
        path,
    })
}

fn split_host_port(a: &str) -> Result<(String, u16), Error> {
    let bad = |m: &str| Error::Endpoint(format!("{m}: {a:?}"));
    if let Some(r) = a.strip_prefix('[') {
        let (h, tail) = r.split_once(']').ok_or_else(|| bad("unclosed ["))?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| bad("bad port"))?,
            None if tail.is_empty() => 80,
            None => return Err(bad("junk after ]")),
        };
        return Ok((h.to_owned(), port));
    }
    match a.rsplit_once(':') {
        Some((h, p)) => Ok((h.to_owned(), p.parse().map_err(|_| bad("bad port"))?)),
        None => Ok((a.to_owned(), 80)),
    }
}

/// Untrusted text made safe to print or draw: C0 controls (except newline and tab), DEL, C1
/// controls and bidi overrides/isolates are removed. Works per character, so chunks of a
/// stream can be cleaned one by one.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            matches!(c, '\n' | '\t')
                || !(c.is_control()
                    || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
        .collect()
}

/// The request body (the same shape for both APIs).
pub fn request_body(model: &str, msgs: &[Message]) -> Value {
    let m: Vec<Value> = msgs
        .iter()
        .map(|m| json!({ "role": m.role, "content": m.content }))
        .collect();
    json!({ "model": model, "messages": m, "stream": true })
}

/// Send `msgs` and stream the answer: `on_text` gets each cleaned chunk as it arrives.
/// Returns the whole cleaned answer (cut at [`MAX_ANSWER_BYTES`]). `cancel` (set from another
/// thread) stops it within about 100 ms.
pub fn chat(
    cfg: &AiConfig,
    msgs: &[Message],
    cancel: Option<&AtomicBool>,
    on_text: &mut dyn FnMut(&str),
) -> Result<String, Error> {
    if !cfg.enabled {
        return Err(Error::Disabled);
    }
    let t = resolve(cfg)?;
    let body = request_body(&cfg.model, msgs).to_string();
    let mut answer = String::new();
    let mut emit = |raw: &str| -> bool {
        let c = clean(raw);
        if c.is_empty() {
            return true;
        }
        let room = MAX_ANSWER_BYTES.saturating_sub(answer.len());
        let mut cut = c.len().min(room);
        while !c.is_char_boundary(cut) {
            cut -= 1;
        }
        answer.push_str(&c[..cut]);
        on_text(&c[..cut]);
        cut == c.len()
    };
    http::post_stream(&t, &body, cfg.timeout(), cancel, &mut emit)?;
    Ok(answer)
}

#[cfg(test)]
mod tests;
