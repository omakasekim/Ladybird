# Ladybird campaign 6 (v0.6.0)

The rules in docs/AGENT-BRIEF.md, docs/CAMPAIGN-3.md and docs/CAMPAIGN-5.md (Network, Disk) still apply. In short:

- **HARD no-screen rule.** Never open a window, app, screenshot, keystroke or `open` command on the user's Mac. GUI work is offscreen (wgpu headless) or inside the local Linux container (ladybird-live:aarch64, Xvfb).
- nice -n 15, CARGO_BUILD_JOBS=3, CARGO_INCREMENTAL=0, CARGO_NET_OFFLINE=true, LADYBIRD_NO_OSASCRIPT=1. Shared target dir only.
- No commits. Small logged edits to shared files (docs/CONTRACT-CHANGES.md).
- At most 2 agy workers and 2 Claude helpers per agent. No pulls, fetches or installs.
- If `df -h ~` shows less than 25 GB free, stop building and say so in your log.
- Log progress in docs/agents/<name>-v6.md.

Six agents this round.

## Ownership (v0.6.0)
| Agent | Owns |
|---|---|
| hardening | known follow-ups: GUI vs `lb open` handler mismatch, `--` before agent prompts, split the long `api.rs` `call` and `real_main`, the lb-web grapheme duplicate, plus any panic/unwrap on untrusted input found by a sweep and the fuzzers |
| sshux | lb-remote + small lb-gui edits: GUI passphrase/host-key prompt for SSH (in-app overlay, no OS dialogs), ssh-agent and agent forwarding, local/remote port forwarding (`lb ssh -L/-R`), ProxyJump, reconnect of SSH domains |
| goldens | offscreen golden-image tests for the GUI: render chrome, overlays (review, runbook, AI, domains, copy mode, hints), RTL text and images through wgpu headless to PNGs and compare with tolerances; fix the visual bugs this finds |
| webe2e | real-browser end-to-end tests of lb-web: prefer a browser inside a local container; otherwise only Google Chrome's binary with `--headless=new --mute-audio --no-first-run --user-data-dir=.scratch/webe2e/chrome` (never `open`, never a visible window). Cover typing, IME composition events, mouse, images, reconnect, the phone layout via device emulation; fix the bugs found |
| sessions | workspaces and resurrection: declarative layouts in init.lua, `lb layout save/load`, restore panes, cwd and scrollback after ladybirdd restarts or the Mac reboots, from the journal WAL |
| attention | agent-awareness: detect panes waiting for input (prompts, agent CLIs asking for approval), unread/bell/finished badges in the sidebar, `lb wait` and `lb notify` (in-app only, no OS notifications unless the user opts in), an agents overview listing each agent pane's state |
</content>
</invoke>
