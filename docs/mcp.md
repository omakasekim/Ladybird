# Driving Ladybird from coding agents

Ladybird gives agents three interfaces, all without a plugin runtime:

1. **`lb mcp`**: a Model Context Protocol server on stdio. Any MCP client (Claude Code, Codex,
   Gemini CLI, Antigravity) gets tools to list panes, run commands, wait, read output, type, report
   status, notify and fork.
2. **The session tree**: every forked pane remembers its parent pane, the fork point (a command
   block) and a branch label. `lb tree` shows it, `lb branch` adds to it, and `lb session export` /
   `lb session import` save and restore a whole session as one file.
3. **The agent supervisor**: `lb agent spawn|ls|watch|pending|answer|wait` starts agents with the
   right resume rule, follows their state, runs shell hooks, and routes permission prompts.

## 1. MCP server

```
lb mcp [--read-only] [--server URL --token TOKEN] [--home DIR]
```

It speaks JSON-RPC 2.0, one message per line on stdin/stdout. Logs go to stderr, and the server
exits when stdin closes. It supports both protocol eras:

- **2026-07-28 (modern):** every request carries `_meta["io.modelcontextprotocol/protocolVersion"]`
  and `clientCapabilities`. `server/discover` returns `supportedVersions`, `capabilities` and
  `instructions`. Results carry `resultType: "complete"` and `_meta[...serverInfo]`. An unknown
  version gets error `-32022` with `data.supported`.
- **Legacy (2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05):** an `initialize` handshake. The
  server echoes the requested version, or offers 2025-11-25 if it doesn't support that one.

Each `tools/call` runs on its own thread with its own server connection, so a long `wait` never
blocks other calls. `notifications/cancelled` suppresses the cancelled call's response. Batches are
rejected with `-32600`.

The server is built into `lb` (one module, no extra dependencies). The official Rust SDK
(`rmcp` 3.x) also supports 2026-07-28, but it would add tokio and schemars to the otherwise
synchronous, single-binary CLI.

### Tools

| Tool | Arguments | Notes |
|---|---|---|
| `list_panes` | `session?`, `blocks?` (0-10, default 1) | Each pane: id, label, title, cwd, command, agent, status, git, lineage, session, tab, active, `self` (the caller's pane), last blocks |
| `run` | `command` (shell line) or `argv`, `label?`, `split?` (right/left/below/above/tab), `target?` (pane to split), `cwd?` (defaults to the agent's own directory), `session?`, `env?`, `wait?`, `timeout_s?` | Returns the pane. With `wait: true` it also returns `exit_code`, `state` and the last 200 lines of `output`. A pane started from inside a Ladybird pane is recorded as that pane's child in the session tree |
| `wait` | `target`, `until?` (done, exit, idle, prompt), `fresh?`, `states?`, `timeout_s?` (default 600, max 3600) | Without `states` or `until` it returns on exit or done/failed. `until`: `exit` = process exit only, `idle` = not working, `prompt` = ready for input (a shell prompt, or an agent or command asking); `fresh` counts only a command that ends after the last `send` to the pane, or after the call. These wait on the server, no polling, and return `attention` too. With `states` (e.g. `["waiting","done","failed"]`) it returns on any of those. A timeout is a tool error that names the current state |
| `capture` | `target`, `lines?` (default 100), `block?` (`"last"` or an id), `screen?` | Plain text, cut to the last 100 KiB |
| `send` | `target`, `text`, `enter?`, `escapes?` | **Types into the pane**: a shell runs it, an agent takes it as input |
| `set_status` | `state`, `reason?`, `target?` (default `$LADYBIRD_PANE`) | idle, working, waiting, done, failed |
| `notify` | `title`, `body?`, `target?` | Shown in the GUI's activity list. A desktop notification only if the user turned `notifications` on (off by default) |
| `fork_pane` | `target?` (default own pane), `label?`, `direction?`, `block?` | Records the lineage. Claude Code and Codex go on in a copy of the pane's conversation; when it is not known which one that is, the new pane asks |
| `session_tree` | `session?` | The fork forest (same as `lb tree --json`) |
| `attention` | `agents?`, `all?` | Panes that need the user (docs/attention.md): `attention.need` (approval, input, stalled, bell, prompt), `unread`, `bell`, `finished` (exit code), with state, `last_line`, `elapsed_s`, session and tab. `all` includes quiet panes |
| `ack_attention` | `target` | Clears unread, bell and finished on a pane, as if the user looked at it |
| `pending_prompts` | none | Agents in `waiting`, with the question in full as `prompt`; `missing` says why a part of it, or all, is not there (then read the pane first): "it has got an answer, and has not gone on yet" means do not answer it again. Answer one with `send` |
| `spawn_agent` | `kind`, `prompt?`, `label?`, `worktree?` (true or a name), `base?`, `cwd?`, `split?`, `target?`, `session?`, `args?`, `bin?` | Starts an agent with its resume rule. With `worktree`, in a new git worktree on branch `lb/NAME` (docs/plans.md) |
| `finish_agent` | `target`, `mode?` (report, merge, pr, discard), `into?`, `commit?`, `keep?`, `force?` | Finishes an agent's worktree. `discard` refuses unmerged work and `merge` refuses a dirty main checkout unless `force`; `pr` never force-pushes and needs `gh` |
| `plan_run` | `plan` (TOML text) or `path`, `cwd?` | Starts a plan (a DAG of commands and agents) in the background and returns its id |
| `plan_status` | `id?` (default: the newest) | The plan's state and every task's state, pane, attempt and reason |
| `plan_cancel` | `id` | Closes the running task panes, and pending tasks never start |
| `fleet_run` | `prompt`, `agents` (`[{kind, count?, args?, bin?}]`), `check?`, `check_timeout_s?`, `timeout_s?`, `max_parallel?`, `name?`, `base?`, `cwd?`, `session?` | Gives one task to several agents, each in its own worktree and branch from the same commit (docs/fleet.md). Returns at once |
| `fleet_list` | `all?` | The fleets and the state of every attempt |
| `fleet_show` | `fleet?` (default: the newest), `wait?`, `timeout_s?` | One fleet: state, time, pane, worktree and check of every attempt. With `wait` it returns when all are finished |
| `fleet_compare` | `fleet?` | What every attempt changed, and the files that several of them changed |
| `fleet_pick` | `fleet?`, `attempt`, `merge?`, `files?`, `commit?`, `into?`, `message?` | Merges an attempt (`merge: true`), or only `files` of it. Refuses a dirty main checkout, and uncommitted work without `commit`. A conflict merges nothing and is a tool error that lists the files. With neither it only marks the attempt as picked |
| `fleet_stop` | `fleet?`, `attempts?` | Stops the agents or their checks. Panes and worktrees stay |
| `fleet_clean` | `fleet?`, `attempts?`, `force?` | Removes the worktrees and branches of merged attempts. Unmerged work is kept, and named, unless `force` |
| `search_history` | `query?`, `regex?`, `output?`, `cwd?`, `under?`, `failed?`, `exit?`, `since?` (30m, 2h, 7d), `unique?`, `limit?` (20, max 200) | Commands recorded from shell integration, newest first, with cwd, exit, time, pane and (with `output`) the first and last output lines. Secrets are excluded or redacted at record time |
| `search_scrollback` | `pattern`, `case_sensitive?`, `literal?`, `limit?` | Regex over the live scrollback of every pane: pane, absolute line, matching text |

`--read-only` exposes only `list_panes`, `wait`, `capture`, `session_tree`, `attention`, `pending_prompts`,
`plan_status`, `fleet_list`, `fleet_show`, `fleet_compare`, `search_history` and `search_scrollback`.
Calling any other tool is a protocol error (`-32602`). Validation and runtime failures (unknown
pane, timeout) come back as `isError: true` results, so the model can correct itself. Every result
has `structuredContent` plus the same JSON as text.

Security: the tools act on the user's real terminals. `run` and `send` execute input with the
user's privileges, as the agent itself already could. Keep the client's per-tool approval on, or
use `--read-only`, for agents you do not trust with input.

### Client configuration

`lb` must be on `PATH`, or use the absolute path to the binary. The agent's `LADYBIRD_PANE` tells
the server which pane is "self". Claude Code and Gemini CLI pass their environment to stdio
servers. Codex passes only the variables you list in `env_vars`.

**Claude Code**

```bash
claude mcp add --scope user ladybird -- lb mcp
```
or in `.mcp.json` / `~/.claude.json`:
```json
{ "mcpServers": { "ladybird": { "command": "lb", "args": ["mcp"] } } }
```
Long waits: Claude Code applies `MCP_TOOL_TIMEOUT` (ms). Pass `timeout_s` below it.

**Codex** (`~/.codex/config.toml`)

```toml
[mcp_servers.ladybird]
command = "lb"
args = ["mcp"]
env_vars = ["LADYBIRD_PANE", "LADYBIRD_HOME", "LADYBIRD_SERVER", "LADYBIRD_TOKEN"]
tool_timeout_sec = 3600   # default 60 s is shorter than a typical `wait`
```
or `codex mcp add ladybird -- lb mcp`, then add `env_vars` and `tool_timeout_sec`.

**Gemini CLI** (`~/.gemini/settings.json`, or `.gemini/settings.json` per project)

```json
{ "mcpServers": { "ladybird": { "command": "lb", "args": ["mcp"], "timeout": 3600000 } } }
```
or `gemini mcp add --scope user ladybird lb mcp`.

**Antigravity (`agy`)**

```bash
agy mcp add ladybird lb mcp
```

Read-only variant for any client: `"args": ["mcp", "--read-only"]`. Remote server: add `--server`
and `--token`, or set `LADYBIRD_SERVER` / `LADYBIRD_TOKEN` in the client's `env`.

### Wire example

```
→ {"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"run","arguments":{"command":"cargo test","label":"tests","split":"right","wait":true},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}
← {"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"{...}"}],"structuredContent":{"pane":{"id":"p4","label":"tests",...},"exit_code":0,"state":"done","output":"test result: ok. 42 passed..."},"isError":false,"resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"ladybird","version":"0.6.0"}}}}
```

## 2. Session tree

Every pane may carry `lineage` (in `state.get`, `lb ls --json`, `list_panes`):

```json
{ "parent": "p3", "block": 7, "label": "try-cache", "origin": null, "forked_at": 1734850000 }
```

- `parent`: the pane it was forked from. The parent may be closed by now, or live on another
  server, in which case `origin` holds that server's hostname.
- `block`: the parent's last finished command block (OSC 133) when the fork happened, or a block
  you chose.
- `label`: the branch name, which doesn't have to be unique. `lb branch --label` also uses it as
  the new pane's unique label.

```bash
lb branch [PANE] [--label NAME] [--direction right|left|below|above] [--block ID|last]
lb tree [--session S] [--json]
```

```
s1 main
├─ p1 build  claude  working
│  ├─ p4 try-a  claude  waiting  @7
│  └─ p5 try-b  claude  idle
└─ p6 ↖p2  zsh  idle          (parent p2 is closed)
```

A fork runs in the same folder. Claude Code (`claude --continue --fork-session`) and Codex (`codex fork --last`)
get a copy of the parent's conversation instead of sharing it; where other panes of the folder may have the newest
one, the copy is made of the one with the parent's title, or you choose it from the agent's list. An agent that
cannot copy a conversation starts a new one, and any other program runs again. Panes started by `lb agent spawn`, MCP `run` or `run {lineage}` from inside a pane
become children of that pane.

### Session files

```bash
lb session export [SESSION] [-o FILE|-] [--no-scrollback]   # default FILE: <name>.lbsession
lb session import FILE|- [--name NAME] [--run]
```

A session file is JSON compressed with zstd (the pure-Rust `ruzstd` crate), written with mode
0600 because scrollback can contain secrets. It holds the layout of every tab, each pane's
command, resume command, cwd, label, agent, size and lineage, and its scrollback: the snapshot
that reproduces the screen, at most 4 MiB per pane and 10 MiB per session. `import` also accepts
plain JSON.

Imported files are treated as untrusted:
- **Commands do not run unless you pass `--run`.** Each pane starts your shell and prints a dim
  `(imported; was running: ...)` line.
- **Scrollback is sanitized** before replay. Text, colours, cursor movement and erase sequences
  are kept. OSC sequences are dropped: titles, OSC 52 clipboard writes, OSC 7711
  status/resume/label, hyperlinks and notifications. Also dropped: DCS/APC/PM strings, queries the
  terminal would answer into the new shell (DSR, DA, window reports, key-protocol queries), mode
  switches (mouse, bracketed paste, alt screen) and C1/C0 control characters.
- Labels that already exist get a suffix (`build-2`). Missing working directories fall back to
  `$HOME`. Limits: 256 panes, 64 tabs, 64 MiB on disk, 256 MiB decompressed.

Server methods (additive, `lb api` lists them): `pane.fork {target, direction?, label?, block?}`,
`run {..., target?, resume?, agent?, lineage?}`, `session.tree {session?}`,
`session.export {session?, scrollback?}` and `session.import {doc, name?, into?, run?}`. With `into` (id
or name of a session) the tabs are added to that session, and what it shows stays as it is.
`lb import herdr` builds its sessions this way ([moving-from-herdr.md](moving-from-herdr.md)).

## 3. Agent supervisor

```bash
lb agent spawn claude|codex|gemini|agy [--prompt TEXT | --prompt-file F] [--label L]
               [--split right|left|below|above|tab] [--target PANE] [--cwd D] [--session S]
               [--bin PATH] [--no-lineage]
               [--worktree [NAME] [--worktree-root DIR] [--base REF]] [-- EXTRA ARGS]
lb agent finish PANE|NAME [--merge|--pr|--discard] [--into BRANCH] [--commit [MSG]] [--keep] [--force]
lb agent worktrees
lb agent [ls [--all]]    # what each does, what it waits for, since when
lb agent watch [--on-waiting CMD] [--on-failed CMD] [--on-done CMD] [--on-change CMD] [--all] [--count N]
lb agent pending
lb agent answer PANE KEYS [--enter] [--raw] [--force]
lb agent wait PANE [--state waiting,done,failed] [--timeout S]
```

Spawn rules (`EXTRA ARGS` go before the prompt and are kept in the resume command). A prompt
that starts with `-` is passed after `--` (claude, codex) or as `--prompt-interactive=PROMPT`
(gemini, agy), so it is never read as a flag; `lb agent spawn --prompt "-v fails"` works.

| Kind | Command | Resume (after a server restart) |
|---|---|---|
| claude | `claude ARGS [PROMPT]` | `claude ARGS --continue` |
| codex | `codex ARGS [PROMPT]` | `codex ARGS resume --last` |
| gemini | `gemini ARGS [-i PROMPT]` | `gemini ARGS --resume latest` |
| agy | `agy ARGS [-i PROMPT]` | `agy ARGS --continue` |

**Agents of your own.** Any other program becomes a kind with a few words in `init.lua`. Fleets, plans, MCP and the restart after a
reboot then treat it like the four:

```lua
ladybird.set {
  agents = {
    opencode = { prompt = "--prompt", resume = { "--continue" } },
    goose = { command = { "goose", "run", "-s" }, prompt = "-t" },
  },
}
```

```bash
lb agent spawn opencode --prompt "fix the failing test"   # opencode --prompt "fix the failing test"
```

- `command` is the program with what it always gets; left out, it is the name. The name has 1 to 16 small letters and digits.
- `prompt` is the option before the prompt. Left out, the prompt is the last word, after `--` if it starts with `-`. An option
  with two dashes gets such a prompt as `--prompt=-v …`; with a short one it is refused, because the program would read it as an option.
- `resume` is added to the command after a restart, to open the last conversation. Left out, the program starts without the
  prompt, so no task is ever given twice.
- The two lines above are examples: see `--help` of your version for its options. With `--server` the `init.lua` of that server counts.
- Whether it works, waits or is done comes from the program itself when it says so (OSC 7501, docs/attention.md), else from its
  screen.

These commands pick the newest conversation of the folder. Where several agents of one kind share it, each
goes on with its own instead, or asks which one that is (docs/sessions.md, "Agents and their
conversations"). With a folder of its own no agent has to ask, and none edits the files of
another: `lb agent spawn ... --worktree [NAME]` creates a git worktree on a new branch for each,
and `lb agent finish NAME --merge|--pr|--discard` brings it home.
See docs/plans.md for worktrees and for `lb plan`, which runs a DAG of agents and commands.

**Across servers:** `lb --server ws://host:7711 --token T agent spawn ...` starts the agent on
another server. When it runs inside a pane, the new agent's lineage records the local parent pane
and the local hostname as `origin`, so `lb tree` on that server shows where the branch came from.

**watch** prints one line per state change (`12:03:44 p4 worker claude working -> waiting
(permission)`, time in UTC), or JSON lines with `--json`. Hooks run with `/bin/sh -c` and these variables:
`LB_PANE LB_LABEL LB_AGENT LB_STATE LB_PREVIOUS LB_REASON LB_TITLE LB_CWD`. At most 8 hooks run at
once. Example: ring a phone when any agent needs you:

```bash
lb agent watch --on-waiting 'curl -s -d "$LB_LABEL: $LB_REASON" ntfy.sh/my-topic' \
               --on-failed  'lb notify "$LB_LABEL failed" "$LB_REASON"'
```

### Approval routing

When an agent shows a permission prompt, its pane turns `waiting`. This comes from OSC 7711, or
from heuristics on prompts like "Do you want ...", "❯ 1. Yes" or "[y/n]".

```bash
$ lb agent pending
p4 worker claude  (Do you want to make this edit to main.rs?)
  Do you want to make this edit to main.rs?
  ❯ 1. Yes
    2. Yes, and allow all edits
    3. No

$ lb agent answer worker 1
sent 1 bytes to p4
```

**`lb agent answer` sends keystrokes to the agent**, exactly as if you typed them. Whatever you
send is the agent's answer: "1" approves Claude Code's first option, "y" approves a `[y/n]`
prompt. Escapes work (`\r` = enter, `\e` = escape, `\x03` = ctrl+c), `--raw` turns them off and
`--enter` presses enter afterwards. To avoid typing into an agent that has moved on, it refuses
when the pane isn't `waiting`. `--force` overrides that. MCP clients do the same with
`pending_prompts` and `send`. Only answer prompts you've read: approving runs whatever the agent
asked to run.

## Testing

Everything above is tested headlessly against a real `ladybirdd` in temporary homes, with fake
agent scripts and never a real model:
- `cargo test -p lb_cli --test mcp`: a scripted JSON-RPC client covering both eras, the protocol
  errors, every tool, concurrency and cancellation, read-only mode and self-pane defaults.
- `cargo test -p lb_cli --test agents`: spawn rules, ls, watch hooks, pending/answer/wait,
  lineage, tree/branch, export/import and import sanitizing.
- `cargo test -p lb_server --test session_tree` plus the `tree::tests` unit tests: lineage
  persistence, fork blocks, the Claude fork rule, run parameters, tree shape and cycles,
  export/import round trip, bad documents and the sanitizer (including random input).
