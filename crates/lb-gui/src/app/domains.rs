//! SSH domains in the GUI: the "New tab on host…" picker (`domain.pick`) and the questions a
//! native SSH server raises (net/ssh.rs).
//!
//! - The picker and "no `ladybirdd` here" use the finder's `ui.pick` surface with request ids
//!   under [`REQ`], answered here.
//! - (v0.6) A passphrase, an unknown host key and a changed host key use the SSH prompt overlay
//!   (chrome/ssh_prompt.rs), one at a time, in arrival order. A changed key is refused unless
//!   the user explicitly replaces it there (typing the host entry); refusing is the default.
//!
//! The picker lists the connected remote servers, the Host aliases of `~/.ssh/config` not yet
//! registered (as a new native SSH server, or a plain shell), and "Other host…" (typed).
//! A plain shell is a local tab running `lb ssh --plain HOST`: no remote server, so it ends
//! when the connection drops, and its label says so.

use std::collections::{HashSet, VecDeque};

use serde_json::{Value, json};

use super::{App, Pending};
use crate::i18n::{self, K};
use crate::model::{ActivityItem, UiRequest};
use crate::net::ServerId;

/// Request-id prefix of the domain surfaces (answered locally).
pub const REQ: &str = "lb.domain.";

/// A question for the SSH prompt overlay.
#[derive(Debug)]
enum Ask {
    Unknown(ServerId, Box<lb_remote::native::HostKeyQuestion>),
    Changed(
        ServerId,
        Box<lb_remote::native::HostKeyQuestion>,
        std::path::PathBuf,
        usize,
    ),
    Pass(ServerId, u64, std::path::PathBuf),
}

#[derive(Default)]
pub(crate) struct State {
    choices: Vec<(String, Choice)>,
    /// The question on screen (its overlay id) and the ones waiting behind it.
    asking: Option<(u64, Ask)>,
    queue: VecDeque<Ask>,
    next_prompt: u64,
    /// Servers to open a tab on once they connect.
    open_on_connect: HashSet<ServerId>,
    /// A pane just created by the picker: focus it once the model shows it.
    focus_new: Option<(ServerId, String)>,
}

#[derive(Clone, Debug)]
enum Choice {
    Server(ServerId),
    NewHost(String),
    Plain(String),
    Other,
    Install(ServerId),
    PlainFor(ServerId),
    Cancel,
}

/// Unique label among `taken`: `base`, then `base-2`, `base-3`, ...
fn unique_label<'a>(base: &str, taken: impl Iterator<Item = &'a str>) -> String {
    let taken: HashSet<&str> = taken.collect();
    if !taken.contains(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|l| !taken.contains(l.as_str()))
        .unwrap_or_else(|| base.to_string())
}

impl App {
    /// `domain.*` actions. Returns false for names it does not know.
    pub(crate) fn domain_action(&mut self, name: &str, args: &Value) -> bool {
        // From the palette: a tab on this server, or on this host of ~/.ssh/config.
        if name == "domain.open" {
            let arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
            if let Some(server) = arg("server") {
                self.domain_open_tab(&server);
            } else if let Some(host) = arg("host") {
                self.domain_new_host(&host);
            }
            return true;
        }
        if name != "domain.pick" {
            return false;
        }
        let mut choices: Vec<(String, Choice)> = Vec::new();
        let mut names: HashSet<String> = HashSet::new();
        for (id, sv) in &self.state.servers {
            if id == super::LOCAL {
                continue;
            }
            names.insert(sv.name.clone());
            choices.push((
                format!("{} · {}", sv.name, sv.url),
                Choice::Server(id.clone()),
            ));
        }
        if let Ok(cfg) = lb_remote::ssh_config::SshConfig::load_user() {
            for alias in cfg.aliases() {
                if names.contains(&alias) {
                    continue;
                }
                choices.push((
                    i18n::f(K::DmNewHost, &[&alias]),
                    Choice::NewHost(alias.clone()),
                ));
                choices.push((i18n::f(K::DmPlain, &[&alias]), Choice::Plain(alias)));
            }
        }
        choices.push((i18n::t(K::DmOther).to_owned(), Choice::Other));
        self.domains.choices = choices;
        self.open_domain_choices(i18n::t(K::DmPick).to_owned(), "pick");
        true
    }

    fn open_domain_choices(&mut self, title: String, what: &str) {
        let items = self.domains.choices.iter().map(|c| c.0.clone()).collect();
        self.state.ui_request = Some(UiRequest {
            server: String::new(),
            request_id: format!("{REQ}{what}"),
            title,
            items: Some(items),
            placeholder: None,
        });
        self.redraw();
    }

    /// Answer to a domain surface (Escape gives `None`). `request_id` tells typed input apart.
    pub(crate) fn domain_respond(&mut self, request_id: &str, value: Option<String>) {
        let choices = std::mem::take(&mut self.domains.choices);
        if request_id == format!("{REQ}other") {
            let Some(v) = value
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
            else {
                return;
            };
            match lb_remote::ssh_config::Dest::parse(&v) {
                Ok(_) => self.domain_new_host(&v),
                Err(e) => {
                    self.domain_note(String::new(), i18n::t(K::DmBadHost).into(), e.to_string())
                }
            }
            return;
        }
        let Some(choice) = value.and_then(|v| choices.into_iter().find(|c| c.0 == v).map(|c| c.1))
        else {
            return;
        };
        match choice {
            Choice::Server(id) => self.domain_open_tab(&id),
            Choice::NewHost(dest) => self.domain_new_host(&dest),
            Choice::Plain(dest) => self.domain_plain(&dest),
            Choice::Other => {
                self.state.ui_request = Some(UiRequest {
                    server: String::new(),
                    request_id: format!("{REQ}other"),
                    title: i18n::t(K::DmOther).to_owned(),
                    items: None,
                    placeholder: Some(i18n::t(K::DmOtherHint).to_owned()),
                });
            }
            Choice::Install(server) => {
                self.net.ssh_allow_install(&server);
                self.net.ssh_forget_questions(&server);
                let host = self.server_name(&server);
                self.domain_note(server, i18n::f(K::DmInstalling, &[&host]), String::new());
            }
            Choice::PlainFor(server) => {
                self.net.ssh_forget_questions(&server);
                if let Some(dest) = self.domain_dest(&server) {
                    self.domain_plain(&dest);
                }
            }
            Choice::Cancel => {}
        }
        self.redraw();
    }

    fn server_name(&self, server: &str) -> String {
        self.state
            .servers
            .get(server)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| server.to_string())
    }

    /// The ssh destination of a registered server (`ssh://me@box` → `me@box`).
    fn domain_dest(&self, server: &str) -> Option<String> {
        self.state
            .servers
            .get(server)
            .and_then(|s| s.url.strip_prefix("ssh://").map(str::to_owned))
    }

    /// A new tab on a remote server: now when it is online, else once it connects.
    fn domain_open_tab(&mut self, server: &str) {
        let online = self
            .state
            .servers
            .get(server)
            .is_some_and(|s| s.conn == crate::model::Conn::Online);
        if online {
            let id = self
                .net
                .call(server, "tab.create", self.domain_tab_params(server));
            self.calls.insert(id, Pending::Domain);
        } else {
            self.domains.open_on_connect.insert(server.to_string());
            self.net.ssh_retry(server);
        }
    }

    /// Register `dest` as a native SSH server (servers.json, as `lb ssh` does) and open a tab.
    fn domain_new_host(&mut self, dest: &str) {
        let name = match lb_remote::ssh_config::Dest::parse(dest) {
            Ok(d) => d
                .host
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .take(32)
                .collect::<String>(),
            Err(e) => {
                self.domain_note(String::new(), i18n::t(K::DmBadHost).into(), e.to_string());
                return;
            }
        };
        if !lb_remote::registry::valid_name(&name) {
            self.domain_note(
                String::new(),
                i18n::t(K::DmBadHost).into(),
                dest.to_string(),
            );
            return;
        }
        let id = format!("x-{name}");
        if self.state.servers.contains_key(&id) {
            self.domain_open_tab(&id);
            return;
        }
        let (socket, _) = lb_remote::ssh::paths(&self.home, &name);
        let mut spec = lb_remote::ssh::SshSpec::new(dest, None, std::path::Path::new(""));
        spec.native = true;
        let entry = lb_remote::registry::ServerEntry {
            name: name.clone(),
            transport: lb_remote::registry::Transport::Ssh {
                socket: socket.to_string_lossy().into_owned(),
                ssh: spec.clone(),
            },
            added_at: lb_remote::now_s(),
            clipboard_sync: Default::default(),
        };
        let saved = lb_remote::registry::Registry::load(&self.home).and_then(|mut r| {
            r.upsert(entry)?;
            r.save(&self.home)
        });
        if let Err(e) = saved {
            self.domain_note(
                String::new(),
                i18n::t(K::RequestFailed).into(),
                format!("{e:#}"),
            );
            return;
        }
        self.add_registered(crate::net::servers::Registered {
            name,
            display: format!("ssh://{dest}"),
            endpoint: crate::net::Endpoint::Ssh {
                socket,
                spec: Box::new(spec),
            },
            clipboard_sync: Default::default(),
        });
        self.domains.open_on_connect.insert(id);
    }

    /// A local tab running `lb ssh --plain DEST`, labelled as not persistent.
    fn domain_plain(&mut self, dest: &str) {
        let local = super::LOCAL;
        let base = format!("plain-ssh:{dest}");
        let label = match self.state.servers.get(local) {
            Some(sv) => unique_label(&base, sv.panes.values().filter_map(|p| p.label.as_deref())),
            None => base,
        };
        let lb = crate::review::lb_path();
        let id = self.net.call(
            local,
            "run",
            json!({
                "split": "tab",
                "label": label,
                "command": [lb.to_string_lossy(), "ssh", "--plain", dest],
            }),
        );
        self.calls.insert(id, Pending::Domain);
    }

    /// `tab.create` params for a new tab on a native SSH server. With agent forwarding on, the
    /// pane gets `SSH_AUTH_SOCK` pointing at the forwarded agent's stable link; servers from
    /// v0.7 on set it for every pane by themselves (splits, restored panes, other clients).
    fn domain_tab_params(&self, server: &str) -> Value {
        match self.net.ssh_agent_socket(server) {
            Some(sock) => json!({ "env": { "SSH_AUTH_SOCK": sock } }),
            None => json!({}),
        }
    }

    /// NetEvent::HostKey: ask whether to trust the key (overlay; Cancel is the default).
    pub(crate) fn domain_host_key(
        &mut self,
        server: ServerId,
        question: Box<lb_remote::native::HostKeyQuestion>,
    ) {
        self.ssh_ask(Ask::Unknown(server, question));
    }

    /// NetEvent::HostKeyChanged: warn; refusing is the default, replacing needs the host typed.
    pub(crate) fn domain_host_key_changed(
        &mut self,
        server: ServerId,
        question: Box<lb_remote::native::HostKeyQuestion>,
        path: std::path::PathBuf,
        line: usize,
    ) {
        self.ssh_ask(Ask::Changed(server, question, path, line));
    }

    /// NetEvent::Passphrase: ask for an identity file's passphrase (masked field).
    pub(crate) fn domain_passphrase(&mut self, server: ServerId, id: u64, key: std::path::PathBuf) {
        self.ssh_ask(Ask::Pass(server, id, key));
    }

    /// NetEvent::SshNote: a forward failed and the like, to the activity list.
    pub(crate) fn domain_ssh_note(&mut self, server: ServerId, text: String) {
        let host = self.server_name(&server);
        self.domain_note(server, i18n::f(K::SshNote, &[&host]), text);
    }

    fn ssh_ask(&mut self, a: Ask) {
        self.domains.queue.push_back(a);
        self.ssh_next();
    }

    /// Show the next queued question when none is on screen.
    fn ssh_next(&mut self) {
        if self.domains.asking.is_some() {
            return;
        }
        let Some(a) = self.domains.queue.pop_front() else {
            return;
        };
        self.domains.next_prompt += 1;
        let id = self.domains.next_prompt;
        let home = lb_remote::ssh_config::home_dir();
        let tidy = |p: &std::path::Path| match home.as_deref().and_then(|h| p.strip_prefix(h).ok())
        {
            Some(rest) => format!("~/{}", rest.display()),
            None => p.display().to_string(),
        };
        use crate::chrome::ssh_prompt::{Prompt, PromptKind};
        let prompt = match &a {
            Ask::Unknown(server, q) => Prompt {
                id,
                kind: PromptKind::UnknownKey,
                title: i18n::f(K::SshUnknownTitle, &[&self.server_name(server)]),
                lines: q.text().lines().map(str::to_owned).collect(),
            },
            Ask::Changed(_, q, path, line) => {
                let mut lines = vec![
                    i18n::t(K::SshChangedBody).to_owned(),
                    String::new(),
                    i18n::f(K::SshRecorded, &[&format!("{}:{line}", tidy(path))]),
                    i18n::f(
                        K::SshOffered,
                        &[&format!("{} {}", q.algorithm, q.fingerprint)],
                    ),
                ];
                if let Some(v) = &q.via {
                    lines.push(format!("ProxyJump {v}"));
                }
                Prompt {
                    id,
                    kind: PromptKind::ChangedKey { confirm: q.entry() },
                    title: i18n::f(K::SshChangedTitle, &[&q.entry()]),
                    lines,
                }
            }
            Ask::Pass(server, _, key) => Prompt {
                id,
                kind: PromptKind::Passphrase,
                title: i18n::f(K::SshPassTitle, &[&tidy(key)]),
                lines: vec![i18n::f(K::SshPassBody, &[&self.server_name(server)])],
            },
        };
        self.chrome.ssh.prompt = Some(prompt);
        self.domains.asking = Some((id, a));
        self.redraw();
    }

    /// Intent::SshPrompt: the overlay's answer.
    pub(crate) fn ssh_prompt_answer(&mut self, id: u64, accept: bool, text: &crate::model::Secret) {
        // Answered through accessibility: the overlay is still up.
        self.chrome.ssh.answered(id);
        let Some((cur, ask)) = self.domains.asking.take() else {
            return;
        };
        if cur != id {
            // Stale (should not happen): keep the current question.
            self.domains.asking = Some((cur, ask));
            return;
        }
        match ask {
            Ask::Pass(_, nid, _) => {
                let pass = (accept && !text.as_str().is_empty()).then(|| text.as_str().to_owned());
                self.net.ssh_passphrase(nid, pass);
            }
            Ask::Unknown(server, q) => {
                if accept {
                    match q.accept() {
                        Ok(()) => self.domain_note(
                            server.clone(),
                            i18n::f(K::DmTrusted, &[&q.host]),
                            q.fingerprint.clone(),
                        ),
                        Err(e) => self.domain_note(
                            server.clone(),
                            i18n::t(K::RequestFailed).into(),
                            format!("{e:#}"),
                        ),
                    }
                    self.net.ssh_forget_questions(&server);
                }
                // Cancelled: not asked again for this key until the GUI restarts (the
                // connection keeps failing quietly instead of re-opening the prompt).
            }
            Ask::Changed(server, q, _, _) => {
                // Only the exact host entry typed in the overlay replaces the key.
                if accept && text.as_str() == q.entry() {
                    match q.replace() {
                        Ok(_) => self.domain_note(
                            server.clone(),
                            i18n::f(K::SshReplaced, &[&q.entry()]),
                            q.fingerprint.clone(),
                        ),
                        Err(e) => self.domain_note(
                            server.clone(),
                            i18n::t(K::RequestFailed).into(),
                            format!("{e:#}"),
                        ),
                    }
                    self.net.ssh_forget_questions(&server);
                } else {
                    self.domain_note(
                        server.clone(),
                        i18n::f(K::SshRefused, &[&q.entry()]),
                        q.fingerprint.clone(),
                    );
                    // Not forgotten: the refused key is not asked about again until restart.
                }
            }
        }
        self.ssh_next();
        self.redraw();
    }

    /// NetEvent::ServerMissing: offer the upload (Linux only), a plain shell, or nothing.
    pub(crate) fn domain_missing(&mut self, server: ServerId, os: String, arch: String) {
        let host = self.server_name(&server);
        let mut choices = Vec::new();
        if os == "Linux" {
            choices.push((
                i18n::f(K::DmInstall, &[&host]),
                Choice::Install(server.clone()),
            ));
        }
        choices.push((
            i18n::f(K::DmPlain, &[&host]),
            Choice::PlainFor(server.clone()),
        ));
        choices.push((i18n::t(K::Cancel).to_owned(), Choice::Cancel));
        self.domains.choices = choices;
        self.open_domain_choices(
            i18n::f(K::DmMissing, &[&host, &format!("{os} {arch}")]),
            "missing",
        );
    }

    /// A server connected: open the tab the picker asked for.
    pub(crate) fn domain_connected(&mut self, server: &str) {
        if self.domains.open_on_connect.remove(server) {
            let id = self
                .net
                .call(server, "tab.create", self.domain_tab_params(server));
            self.calls.insert(id, Pending::Domain);
        }
    }

    /// `tab.create` failed. A host with no session yet has no place for a tab: open its first
    /// session, with one pane, instead. False when that is not why.
    pub(crate) fn domain_needs_session(&mut self, server: &str, e: &lb_proto::RpcError) -> bool {
        if e.code != lb_proto::ErrorCode::NotFound || !e.message.contains("session") {
            return false;
        }
        let mut params = self.domain_tab_params(server);
        if let Some(m) = params.as_object_mut() {
            m.insert("name".into(), json!("main"));
        }
        let id = self.net.call(server, "session.create", params);
        self.calls.insert(id, Pending::Domain);
        true
    }

    /// The server answered for a picker tab: focus that pane once the model has it.
    pub(crate) fn domain_ran(&mut self, server: &str, v: &Value) {
        if let Some(p) = v.pointer("/pane/id").and_then(Value::as_str) {
            self.domains.focus_new = Some((server.to_string(), p.to_string()));
            self.domain_tick();
        }
    }

    /// After model updates: focus the pending new pane when it shows up.
    pub(crate) fn domain_tick(&mut self) {
        let Some((server, pane)) = self.domains.focus_new.clone() else {
            return;
        };
        let Some(sv) = self.state.servers.get(&server) else {
            return;
        };
        if let Some((sess, tab)) = crate::chrome::data::locate(sv, &pane) {
            let f = crate::model::Focus {
                server: server.clone(),
                session: sess.id.clone(),
                tab: tab.id.clone(),
                pane: pane.clone(),
            };
            self.domains.focus_new = None;
            let moves = self.moves;
            self.intent(crate::model::Intent::Focus(f));
            // Nobody went there: of two new tabs, the second still gets the focus.
            self.moves = moves;
        }
    }

    fn domain_note(&mut self, server: String, title: String, body: String) {
        self.state.activity.insert(
            0,
            ActivityItem {
                at: self.state.now,
                server,
                pane: None,
                title,
                body,
                status: None,
                read: false,
                progress: None,
            },
        );
        self.state.activity.truncate(200);
        self.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::unique_label;

    #[test]
    fn labels_are_unique() {
        let taken = ["plain-ssh:a", "plain-ssh:a-2", "x"];
        assert_eq!(
            unique_label("plain-ssh:b", taken.iter().copied()),
            "plain-ssh:b"
        );
        assert_eq!(
            unique_label("plain-ssh:a", taken.iter().copied()),
            "plain-ssh:a-3"
        );
    }
}
