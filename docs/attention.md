# Attention: which panes need you

Ladybird runs many agents and shells at once. Attention answers two questions about every pane:
is it waiting for you, and has something happened there that you have not seen? The server
works this out from the pane's output (v0.6). The GUI, `lb`, the MCP server and Lua all read
the same state.

## States

Each pane has `attention` next to its `status` (`state.get`, `state.changed`, and the
`pane.attention` event). The field is left out when nothing is set:

```jsonc
"attention": {
  "need": "approval" | "input" | "stalled" | "bell" | "prompt",  // why it waits, if it does
  "since": 1798014116,   // unix seconds when `need` was set
  "unread": true,        // it went quiet after work, or a command ended, and nobody looked
  "bell": true,          // a bell rang since you last looked
  "finished": 0          // exit code of the last command (OSC 133 D) or of the process
}
```

| need | When |
|---|---|
| `approval` | An agent CLI asks something. This uses the status tracker's screen patterns (Claude Code, Codex, Gemini, Aider and generic `[y/n]` prompts, plus your own `attention.patterns`), OSC 7711 `status=waiting`, or OSC 9 / OSC 777 notifications |
| `input` | A running shell command (OSC 133 C, no D yet) has been quiet for `attention.input_after` and the text left of the cursor looks like a question: `Password:`, `Continue?`, `[y/N]`, `(yes/no)` |
| `stalled` | A running shell command has printed nothing for `attention.stall_after` |
| `bell` | The program rang the bell and is still waiting |
| `prompt` | A shell sits idle at its OSC 133 prompt. This has the lowest priority and never gets a badge |

Agents are never `stalled` or `prompt`: a quiet agent is `done`, as before.

`unread`, `bell` and `finished` stay set until someone looks. These clear them:
- `attention.ack { target }`, which the GUI sends when the pane is focused in a focused window,
  and `lb attention ack`;
- typing into the pane (it clears `unread` and `bell`);
- the next command starting (it clears `finished`).

## Where it shows

- **Sidebar**: each pane row has a small badge on its right: *needs approval*, *asks for input*,
  *bell*, *quiet* (stalled), *exit N*, *finished* or *new output*. The pane you are looking at
  shows none.
- **Tab bar**: background tabs with any badge get a small accent mark in the corner.
- **Agents overview** (`agents.overview` in the palette, or the *Overview* chip on the
  sidebar's Agents row): every agent pane on every server. Panes asking for you come first,
  then other badges, then working agents. Each row shows the state, the badge, the last line
  (the question when it is waiting) and how long the pane has been in that state. Up and Down
  move the selection, Enter focuses the pane and Escape closes. Each row has an AccessKit label:
  "claude, waiting, needs approval, Do you want to proceed?, 5m". The strings exist in English
  and Korean. The overview asks the servers for last lines (`attention.list`) at most once a
  second, and only while it is open.
- **Screen readers**: a pane's description starts with its badge.

## Desktop notifications are opt-in

`notifications = false` is the default (it was `true` before 0.6). With it off, neither the GUI
nor the server ever posts an OS notification: the activity list, badges, dock count and overview
still work. Turn it on in `init.lua`:

```lua
ladybird.set { notifications = true }
```

Tests and headless runs never post one either way: `LADYBIRD_NO_OSASCRIPT=1` and
`LADYBIRD_NO_NOTIFY=1` still switch it off, and so does `cfg(test)` on Linux.

## Settings

```lua
ladybird.set { attention = {
  input_after = 2,     -- seconds of quiet before a running command's cursor line is checked
  stall_after = 30,    -- seconds of quiet before a running command counts as stalled
  patterns = { "type the name to confirm", "approve this plan?" },  -- extra "asks you" text
} }
```

Patterns are case-insensitive substrings of the last 12 screen lines. Ladybird keeps at most 64
of them, up to 200 bytes each. Like the built-in ones, they are only checked once output has
settled (350 ms of quiet), never per byte.

## API

| Method | Result |
|---|---|
| `attention.list { agents?, needs? }` | `{ panes: [{ pane, label, title, agent, state, reason, since, elapsed_s, attention, exit_code, last_line, cwd, session, tab }] }`. With `agents`, only agent panes. With `needs`, only panes with a badge (an idle `prompt` does not count) |
| `attention.ack { target }` | `{}`. Clears unread, bell and finished |
| `wait { target, until?, fresh?, timeout_s? }` | `{ exit_code, status, attention }`. `until`: `done` (default: exit, or done/failed), `exit`, `idle` (not working), `prompt` (approval, input, bell or a shell prompt). With `fresh`, only a command end or exit after the last `pane.input` to the pane (within a minute, used once) or after the call counts |

Event: `pane.attention { pane, attention }`. It is sent on every change and is not coalesced,
but changes only happen on transitions.
Lua handlers see it too:

```lua
ladybird.on("pane.attention", function(ev)
  if ev.attention.need == "approval" then ladybird.notify { title = "Approve?", body = ev.pane } end
end)
```

## CLI and MCP

```
lb attention                    # panes that need you (approval, input, stalled, bell, finished, unread)
lb attention --all --agents     # every agent pane
lb attention ack p3
lb send p3 'cargo test\n' && lb wait --pane p3 --until prompt --fresh   # exits with the test's code
lb wait p4 --until idle -t 60   # exit 124 on timeout
lb notify "Deploy done" "staging is up"   # activity list; desktop only when notifications = true
```

MCP: `attention { agents?, all? }`, `ack_attention { target }`, and `wait` gains `until` and
`fresh` (docs/mcp.md).

## Cost

Detection never runs per byte, and nothing on the parse path allocates. Per output chunk the
parse turn stores one `Instant` and compares one enum (`Attn::on_output`, about 0.3 ns). OSC 133
C/D, BEL and OSC 7711/9 events set a dirty flag. The state is derived again only when that flag
is set or the status changed. The quiet checks (`input_after`, `stall_after`) run from the
existing deadline ticker, so an idle server still wakes up zero times. The input-prompt check
reads one row, once per quiet period.

Measured with `cargo test -p lb_server --release --lib attention::tests::feed_cost -- --ignored
--nocapture`. It feeds 67 MB of `ls`-like output with an OSC 133 block every 500 lines, and the
loaded machine showed run-to-run noise of ±15 % in total time. To get past that noise, the test
times only the attention calls:

| Chunk size | Feed throughput | Attention share (timer overhead included) |
|---|---|---|
| 64 KiB | 280 MB/s | 0.03 % |
| 4 KiB | 257 MB/s | 0.17 % |
| 256 B | 216 MB/s | 2.1 %, mostly the `Instant::now()` pair around the measured calls |

## Limits

- `input` and `stalled` need shell integration (OSC 133). A program started directly with
  `lb run -- prog` that waits on stdin is only seen through its screen patterns.
- The input-prompt heuristic can misread a progress line that ends in `:` while the command is
  quiet. It clears as soon as the command prints again.
- `last_line` is screen text. Box-drawing frames and padding are trimmed, but a TUI's status bar
  can still be what you see.
