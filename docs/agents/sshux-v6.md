# sshux (v0.6.0): SSH UX

- 2026-12-23: read AGENT-BRIEF, CAMPAIGN-6/5, ARCHITECTURE, ssh.md, domains-v5 log and lb-remote native/testing, lb-cli ssh.rs, lb-gui net/ssh.rs + app/domains.rs. df 166Gi free.
- Plan: lb-remote (multi-hop ProxyJump, agent forwarding, -L/-R forwards re-applied on reconnect, key cache, changed-key replace), test server (tcpip-forward, agent forwarding), lb-cli flags, GUI prompt overlay (passphrase, unknown + changed key), docs.
- lb-remote: multi-hop ProxyJump (OpenSSH semantics, -J override, loops/8-hop cap), agent forwarding opt-in (target only, bootstrap link ssh-agent.sock), -L/-R forwards re-applied on reconnect, KeyCache + 3 passphrase tries, known_hosts::replace + HostKeyChanged.question, DomainEvent hook, Domain::watch; test server tcpip-forward + agent fwd. lb_remote 59 tests green, clippy clean.
- lb-cli: lb ssh -L/-R/-A/-J/-N/--reconnect-for, config Local/RemoteForward honoured by lb ssh, agent link env for new panes, longer reconnect loop; lb connect ssh -L/-R/-A/-J saved in servers.json (SshSpec additive fields). ssh_native 8 green.
- lb-gui: chrome/ssh_prompt.rs overlay (passphrase masked, unknown key Cancel-default, changed key Refuse-default + typed replace), Chrome::modal Modal::Ssh first; NetEvent HostKeyChanged/Passphrase/SshNote; net/ssh.rs passphrase via oneshot, forwards from servers.json, agent link, stop on disconnect; domains.rs prompt queue + run env SSH_AUTH_SOCK; UiRespond lb.domain.* only for local requests. i18n Ssh* keys en+ko. 22 targeted tests green.
- Docs: docs/ssh.md (forwarding, agent forwarding, ProxyJump semantics, reconnect, GUI prompt), docs/SECURITY.md "Native SSH", CHANGELOG 0.6.0 "SSH", CONTRACT-CHANGES (3 lines).
- Final gate: fmt clean (lb_remote, lb_cli, lb_gui); clippy -D warnings clean for lb_remote/lb_cli/lb_gui --all-targets --all-features; `cargo test --workspace` 2308 passed, 0 failed. No processes left running. df 150Gi free.

## Done
- In-app SSH prompt overlay (chrome/ssh_prompt.rs): passphrase (masked, Secret wiped on drop), unknown key (Cancel focused), changed key (Refuse default; replace needs the host entry typed; known_hosts.old kept).
- ssh-agent auth (existing) + opt-in agent forwarding (-A / servers.json forward_agent; target only; bootstrap link `<remote home>/ssh-agent.sock` → SSH_AUTH_SOCK for new panes).
- -L/-R (CLI flags, ~/.ssh/config Local/RemoteForward, servers.json for the GUI), re-established on reconnect; -N.
- ProxyJump with OpenSSH semantics (multi-hop, first hop's own ProxyJump, none, -J, loop/8-hop guard).
- Reconnect: Domain events + watch; lb ssh retries for --reconnect-for (600 s); GUI keeps domain/forwards/unlocked keys across drops.

## Tests (all loopback, in-process russh server, no real hosts, no real ~/.ssh)
- lb_remote native: two_hop_proxy_jump, route_follows_openssh_proxyjump, agent_forwarding_is_opt_in, agent_is_never_forwarded_to_jump_hosts, local_forward_survives_reconnect, remote_forward_comes_back_after_reconnect, passphrase_is_asked_then_cached, mismatch test extended with explicit replace; known_hosts replace_drops_only_the_changed_lines; ssh_config forward_specs.
- lb_cli ssh_native: forwards_only_and_back_after_a_drop, connect_ssh_saves_forwards_and_lb_ssh_keeps_them, agent_forwarding_reaches_new_panes.
- lb_gui: net::ssh passphrase/changed-key/reconnect+forwards/agent-link tests; chrome::ssh_prompt 5 overlay tests.

## Not verified / gaps
- Not run against the ladybird-live Docker image or a real OpenSSH sshd (in-process russh server only).
- GUI agent env applies to tabs opened via the domain picker; tabs/splits made by other paths on the remote server do not get SSH_AUTH_SOCK.
- The overlay has no a11y tree node yet and no golden image (goldens agent may add one).
- docs/cli.md not regenerated (lead: scripts/gen-cli-doc.sh).
