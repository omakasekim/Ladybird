# Changelog

All notable changes to Ladybird. Versioning: 0.0.X for fixes, 0.X.0 for features.

## 0.1.0 (2026-12-22)

First release.

### Server (`ladybirdd`)
- Owns every terminal: sessions, tabs and split layouts survive closing the GUI.
- Persistence: state and the last 4 MiB of scrollback per pane are saved and restored on start,
  including after `kill -9`; shells are respawned in their last cwd, agents through resume rules.
- Program Status Protocol (OSC 7711) plus heuristics for Claude Code, Codex, Gemini and aider.
- OSC 133 command blocks with injected zsh/bash/fish integration, OSC 7 cwd, OSC 8 links, OSC 52.
- Read-only git info per pane (repo, branch, dirty).
- Unix socket with binary terminal frames for local clients; token-protected WebSocket for remote ones.
- Lua `init.lua`: keybindings, modes, actions with pickers, event hooks, resume rules.
- Native notification fallback when no GUI is attached.

### GUI (`ladybird`)
- Native wgpu (Metal) renderer, no web view; quiet chrome: tab bar with status dots, toggled
  sidebar, session picker, command palette, activity list, settings.
- Kitty keyboard protocol, synchronized output, regex scrollback search, file:line links,
  hint mode, context copy, IME preedit, CJK and emoji fallback.

### CLI (`lb`)
- `ls run wait capture send blocks diff events status notify open do api call attach server
  kill-server new split tab label close focus zoom restart fork rename kill-session upload reload version`.
- `--json` on every command; `$LADYBIRD_PANE` as the default target inside panes;
  `LADYBIRD_NO_AUTOSTART=1` to never start a server implicitly.
- Synchronous client with no async runtime: about 2 ms to start and answer locally.
- `lb attach`: raw TTY passthrough over binary frames, ctrl+\ detaches.
- Large and binary `lb send` / `lb upload` are chunked under the 16 MiB frame cap.

### Packaging
- `Ladybird.app` bundle script (ad-hoc signed), opt-in `lb` installer, app and menu bar icons.
- Agent skill: `skills/ladybird/SKILL.md`.
