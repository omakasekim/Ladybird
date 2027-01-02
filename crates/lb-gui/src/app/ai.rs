//! `ai.explain` ("Explain last failure"): the GUI half of the opt-in local model help
//! (crates/lb-ai, docs/SECURITY.md "Local AI").
//!
//! 1. `ai.context { target, block: "last_failed", lines }` on the focused pane's server
//!    (that server redacts the block and refuses private panes).
//! 2. A plain std thread runs the BLOCKING `lb_ai::chat` and sends every cleaned chunk back as
//!    `UserEvent::Ai`, which wakes the event loop. Never on the UI thread or a tokio worker.
//! 3. Esc / close sets the request's cancel flag; `lb_ai::chat` stops within ~100 ms.
//!
//! Which config: the `ai` settings always come from `AppState::config`, which only ever holds
//! the LOCAL (unix socket) server's config: `apply_config` drops every remote server's config
//! (app/events.rs). So a remote server can supply the failed block, but never chooses where
//! this machine sends text. Until the local config arrives (or with no local server at all)
//! `config.settings` is empty and ai counts as disabled.

use super::{App, Pending, UserEvent};
use crate::i18n::{self, K};
use crate::model::AiView;
use lb_proto::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Request numbers (answers for an older request are dropped).
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// What the worker thread reports.
#[derive(Debug, Clone, PartialEq)]
pub enum AiMsg {
    /// A cleaned chunk of the answer.
    Text(String),
    /// The answer is complete.
    Done {
        /// The first command of the answer's shell code block, one line.
        suggested: Option<String>,
        /// The model sent nothing.
        empty: bool,
    },
    /// The request failed.
    Error(lb_ai::Error),
}

/// What went wrong in the user's language, for what users meet; the technical part stays as it is.
/// Only on the thread that draws: a language belongs to a thread.
fn error_text(e: &lb_ai::Error) -> String {
    match e {
        lb_ai::Error::Disabled => i18n::t(K::AiOff).to_owned(),
        lb_ai::Error::Connect(m) => i18n::f(K::AiConnect, &[m]),
        lb_ai::Error::Timeout => i18n::t(K::AiTimeout).to_owned(),
        e => e.to_string(),
    }
}

/// The worker: ask the model about `ctx` and stream the answer through `send`. Blocks until
/// the answer is complete, fails, or `cancel` is set (a cancelled request sends nothing more).
pub(crate) fn run(
    cfg: &lb_ai::AiConfig,
    ctx: &lb_ai::BlockContext,
    cancel: &AtomicBool,
    send: &mut dyn FnMut(AiMsg),
) {
    let msgs = lb_ai::messages(lb_ai::EXPLAIN_QUESTION, Some(ctx));
    let r = {
        let mut on_text = |t: &str| {
            if !t.is_empty() && !cancel.load(Ordering::Relaxed) {
                send(AiMsg::Text(t.to_owned()));
            }
        };
        lb_ai::chat(cfg, &msgs, Some(cancel), &mut on_text)
    };
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    match r {
        Ok(answer) => send(AiMsg::Done {
            suggested: lb_ai::suggested_command(&answer),
            empty: answer.trim().is_empty(),
        }),
        Err(lb_ai::Error::Cancelled) => {}
        Err(e) => send(AiMsg::Error(e)),
    }
}

/// The message for a failed `ai.context`.
pub(crate) fn context_error(e: &RpcError) -> String {
    let unknown = e.message.starts_with("unknown method");
    match e.code {
        ErrorCode::Conflict => i18n::t(K::AiPrivatePane).to_owned(),
        ErrorCode::NotFound if !unknown => i18n::t(K::AiNoFailure).to_owned(),
        _ => crate::chrome::ai::one_line(&e.message),
    }
}

impl App {
    /// The `ai` settings, from the local server's config only (see the module docs).
    fn ai_config(&self) -> lb_ai::AiConfig {
        self.state
            .config
            .as_ref()
            .map(|c| lb_ai::AiConfig::from_settings(&c.settings))
            .unwrap_or_default()
    }

    /// `ai.explain`: open the overlay and ask the focused pane's server for its last failed
    /// block. Disabled or refused endpoints show their error without asking anything.
    pub(crate) fn ai_explain(&mut self) {
        self.ai_close();
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let mut view = AiView {
            generation,
            busy: true,
            ..Default::default()
        };
        let cfg = self.ai_config();
        let refused = if !cfg.enabled {
            Some(error_text(&lb_ai::Error::Disabled))
        } else {
            lb_ai::resolve(&cfg).err().map(|e| error_text(&e))
        };
        if let Some(e) = refused {
            view.busy = false;
            view.error = Some(crate::chrome::ai::one_line(&e));
        } else if let Some(f) = self.state.focus.clone() {
            let id = self.net.call(
                &f.server,
                "ai.context",
                json!({
                    "target": f.pane,
                    "block": "last_failed",
                    "lines": cfg.max_context_lines,
                }),
            );
            self.calls.insert(id, Pending::AiContext(generation));
            view.pane = Some((f.server, f.pane));
        } else {
            view.busy = false;
            view.error = Some(i18n::t(K::AiNoPane).to_owned());
        }
        // The overlay replaces any finder that was open (the palette closes itself).
        self.state.overlays.palette = false;
        self.state.ai = Some(view);
        self.redraw();
    }

    /// `ai.context` answered: start the model request on its own thread.
    pub(crate) fn ai_context(&mut self, generation: u64, result: Result<Value, RpcError>) {
        let cfg = self.ai_config();
        let proxy = self.proxy.clone();
        let Some(v) = self
            .state
            .ai
            .as_mut()
            .filter(|v| v.generation == generation)
        else {
            return;
        };
        match result {
            Err(e) => {
                v.busy = false;
                v.error = Some(context_error(&e));
            }
            Ok(val) => {
                let ctx = lb_ai::BlockContext::from_value(&val);
                v.command = ctx.command.clone();
                let cancel = Arc::clone(&v.cancel);
                let spawned = std::thread::Builder::new()
                    .name("lb-ai".into())
                    .spawn(move || {
                        run(&cfg, &ctx, &cancel, &mut |m| {
                            let _ = proxy.send_event(UserEvent::Ai(generation, m));
                        });
                    });
                if let Err(e) = spawned {
                    v.busy = false;
                    v.error = Some(crate::chrome::ai::one_line(&e.to_string()));
                }
            }
        }
        self.redraw();
    }

    /// A chunk, the end, or an error from the worker.
    pub(crate) fn ai_event(&mut self, generation: u64, m: AiMsg) {
        let Some(v) = self
            .state
            .ai
            .as_mut()
            .filter(|v| v.generation == generation)
        else {
            return;
        };
        apply(v, m);
        self.redraw();
    }

    /// Close the overlay and cancel its request.
    pub(crate) fn ai_close(&mut self) {
        if let Some(v) = self.state.ai.take() {
            v.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// "Paste command": type it into the focused pane WITHOUT running it (no CR/LF,
    /// no control characters; bracketed when the pane asks for it).
    pub(crate) fn ai_paste(&mut self, text: &str) {
        self.ai_close();
        let body = crate::chrome::ai::paste_text(text);
        if let Some(k) = self.focused_key()
            && !body.is_empty()
        {
            self.paste_to(&k, body.as_bytes(), false);
        }
    }
}

/// Fold one worker message into the view.
pub(crate) fn apply(v: &mut AiView, m: AiMsg) {
    match m {
        AiMsg::Text(t) => {
            if v.text.len() < lb_ai::MAX_ANSWER_BYTES {
                v.text.push_str(&lb_ai::clean(&t));
            }
        }
        AiMsg::Done { suggested, empty } => {
            v.busy = false;
            v.suggested = suggested
                .map(|s| crate::chrome::ai::paste_text(&s))
                .filter(|s| !s.is_empty());
            if empty && v.error.is_none() {
                v.error = Some(i18n::t(K::AiNoAnswer).to_owned());
            }
        }
        AiMsg::Error(e) => {
            v.busy = false;
            v.error = Some(crate::chrome::ai::one_line(&error_text(&e)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    /// A fake Ollama server: one request, an NDJSON chunked stream (as crates/lb-ai tests).
    fn serve(parts: &'static [&'static str]) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = l.accept() else { return };
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut req = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = match s.read(&mut tmp) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    read => read.unwrap_or(0),
                };
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&tmp[..n]);
                if let Some(i) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&req[..i]).to_ascii_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if req.len() >= i + 4 + len {
                        break;
                    }
                }
            }
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\
                  Transfer-Encoding: chunked\r\n\r\n",
            );
            for p in parts {
                let _ = s.write_all(format!("{:x}\r\n{p}\r\n", p.len()).as_bytes());
                let _ = s.flush();
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = s.write_all(b"0\r\n\r\n");
        });
        format!("http://127.0.0.1:{port}")
    }

    fn cfg(endpoint: &str) -> lb_ai::AiConfig {
        lb_ai::AiConfig {
            enabled: true,
            endpoint: endpoint.into(),
            timeout_s: 5.0,
            ..Default::default()
        }
    }

    fn ctx() -> lb_ai::BlockContext {
        lb_ai::BlockContext::from_value(&json!({
            "pane": "p1",
            "block": 3,
            "command": "cargo biuld",
            "exit_code": 101,
            "cwd": "/repo",
            "output": "error: no such command: `biuld`",
        }))
    }

    #[test]
    fn worker_streams_chunks_and_the_suggested_command() {
        let base = serve(&[
            "{\"message\":{\"content\":\"Typo in the \\u001b[31mcommand.\\n\"},\"done\":false}\n",
            "{\"message\":{\"content\":\"```sh\\ncargo build\\n```\\n\"},\"done\":false}\n",
            "{\"message\":{\"content\":\"\"},\"done\":true}\n",
        ]);
        let cancel = AtomicBool::new(false);
        let mut got = Vec::new();
        run(&cfg(&base), &ctx(), &cancel, &mut |m| got.push(m));
        assert_eq!(
            got,
            [
                AiMsg::Text("Typo in the [31mcommand.\n".into()),
                AiMsg::Text("```sh\ncargo build\n```\n".into()),
                AiMsg::Done {
                    suggested: Some("cargo build".into()),
                    empty: false
                },
            ],
            "chunks arrive one by one, control characters stripped"
        );
        // Folded into the view the way the event loop does it.
        let mut v = AiView {
            busy: true,
            ..Default::default()
        };
        for m in got {
            apply(&mut v, m);
        }
        assert!(!v.busy);
        assert!(v.text.starts_with("Typo in the"));
        assert_eq!(v.suggested.as_deref(), Some("cargo build"));
        assert!(v.error.is_none());
    }

    #[test]
    fn worker_reports_errors_and_stays_quiet_when_cancelled() {
        // Nothing listens on this port: a connect error, one line.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cancel = AtomicBool::new(false);
        let mut got = Vec::new();
        run(
            &cfg(&format!("http://127.0.0.1:{port}")),
            &ctx(),
            &cancel,
            &mut |m| got.push(m),
        );
        assert!(
            matches!(got.as_slice(), [AiMsg::Error(lb_ai::Error::Connect(_))]),
            "{got:?}"
        );
        // Disabled never connects.
        let mut got = Vec::new();
        let off = lb_ai::AiConfig::default();
        run(&off, &ctx(), &cancel, &mut |m| got.push(m));
        assert_eq!(got, [AiMsg::Error(lb_ai::Error::Disabled)]);
        // Cancelled before it starts: nothing at all.
        let cancel = AtomicBool::new(true);
        let mut got = Vec::new();
        let base = serve(&["{\"message\":{\"content\":\"x\"},\"done\":true}\n"]);
        run(&cfg(&base), &ctx(), &cancel, &mut |m| got.push(m));
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn view_folding_and_context_errors() {
        let mut v = AiView::default();
        apply(&mut v, AiMsg::Text("a\x07b\u{202e}c".into()));
        assert_eq!(v.text, "abc");
        apply(
            &mut v,
            AiMsg::Done {
                suggested: Some("rm -rf build\r\n".into()),
                empty: false,
            },
        );
        assert_eq!(v.suggested.as_deref(), Some("rm -rf build"));
        let mut v = AiView::default();
        apply(
            &mut v,
            AiMsg::Done {
                suggested: None,
                empty: true,
            },
        );
        assert_eq!(v.error.as_deref(), Some("The model gave no answer"));
        let said = |v: &mut AiView, e| {
            apply(v, AiMsg::Error(e));
            v.error.clone().unwrap_or_default()
        };
        let e = lb_ai::Error::Model("line one\nline two\x1b".into());
        assert_eq!(said(&mut v, e), "model server: line one line two");
        // What users meet is said in their language.
        let refused = || lb_ai::Error::Connect("connection refused".into());
        assert_eq!(
            said(&mut v, refused()),
            "Cannot reach the model server: connection refused"
        );
        let before = i18n::current();
        i18n::set(i18n::Locale::Ko);
        assert_eq!(
            said(&mut v, refused()),
            "모델 서버에 연결할 수 없음: connection refused"
        );
        for e in [lb_ai::Error::Disabled, lb_ai::Error::Timeout] {
            let s = said(&mut v, e);
            assert!(!s.contains("server") && !s.contains("off"), "{s}");
        }
        i18n::set(before);

        let err = |code, m: &str| RpcError {
            code,
            message: m.into(),
        };
        assert_eq!(
            context_error(&err(ErrorCode::Conflict, "pane is private")),
            "This pane is private: its output is never sent to a model"
        );
        assert_eq!(
            context_error(&err(ErrorCode::NotFound, "no failed block")),
            "No failed command in this pane"
        );
        assert_eq!(
            context_error(&err(ErrorCode::NotFound, "unknown method ai.context")),
            "unknown method ai.context"
        );
        assert_eq!(
            context_error(&err(ErrorCode::Internal, "boom\n\x1b[1m")),
            "boom [1m"
        );
    }
}
