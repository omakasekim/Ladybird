//! SSH domains in the GUI: the "New tab on host…" picker (`domain.pick`) and the questions a
//! native SSH server raises (net/ssh.rs): an unknown host key, a host without `ladybirdd`.
//! All of them use the finder's `ui.pick` surface with request ids under [`REQ`], answered here.
//!
//! The picker lists the connected remote servers, the Host aliases of `~/.ssh/config` not yet
//! registered (as a new native SSH server, or a plain shell), and "Other host…" (typed).
//! A plain shell is a local tab running `lb ssh --plain HOST`: no remote server, so it ends
//! when the connection drops, and its label says so.

use std::collections::HashSet;

use serde_json::{Value, json};

use super::{App, Pending};
use crate::i18n::{self, K};
use crate::model::{ActivityItem, UiRequest};
use crate::net::ServerId;

/// Request-id prefix of the domain surfaces (answered locally).
pub const REQ: &str = "lb.domain.";

#[derive(Default)]
pub(crate) struct State {
    choices: Vec<(String, Choice)>,
    /// The unknown host key being asked about.
    key: Option<(ServerId, Box<lb_remote::native::HostKeyQuestion>)>,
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
    Trust(bool),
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
    pub(crate) fn domain_action(&mut self, name: &str, _args: &Value) -> bool {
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
            if request_id == format!("{REQ}key") {
                self.domains.key = None;
            }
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
            Choice::Trust(yes) => {
                let Some((server, q)) = self.domains.key.take() else {
                    return;
                };
                if yes {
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
                }
                self.net.ssh_forget_questions(&server);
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
            let id = self.net.call(server, "run", json!({ "split": "tab" }));
            self.calls.insert(id, Pending::Domain);
        } else {
            self.domains.open_on_connect.insert(server.to_string());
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

    /// NetEvent::HostKey: ask whether to trust the key (never for a changed key: that is an error).
    pub(crate) fn domain_host_key(
        &mut self,
        server: ServerId,
        question: Box<lb_remote::native::HostKeyQuestion>,
    ) {
        let title = format!("{} · {}", self.server_name(&server), question.text());
        self.domains.choices = vec![
            (i18n::t(K::DmTrust).to_owned(), Choice::Trust(true)),
            (i18n::t(K::Cancel).to_owned(), Choice::Trust(false)),
        ];
        self.domains.key = Some((server, question));
        self.open_domain_choices(title, "key");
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
            let id = self.net.call(server, "run", json!({ "split": "tab" }));
            self.calls.insert(id, Pending::Domain);
        }
    }

    /// `run` answered for a picker tab: focus that pane once the model has it.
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
            self.intent(crate::model::Intent::Focus(f));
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
