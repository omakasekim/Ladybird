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

## Answering

A pane whose `need` is `approval` or `input` has an `ask` in `attention.list`:

```jsonc
"ask": {
  "id": "5b0c…",                       // stands for this question, this time
  "lines": ["Bash command", "  rm -rf build", "Do you want to proceed?", "❯ 1. Yes", "  2. No"],
  "choices": [{ "key": "1", "text": "Yes" }, { "key": "2", "text": "No" }],
  "text": false,                       // a typed line is an answer too
  "enter": false,                      // so is the Enter key alone
  "secret": false,                     // it asks for a password
  "cut": "above"                       // only when something may be missing: "above" or "size"
}
```

`lines` is the whole screen of the pane, every row in full, without the border of a box. Two blank
rows in a row become one. At most 64 KiB, counted from the end, are passed on.

`attention.answer { target, ask, choice | text | enter }` types the answer:

- A **menu** (items 1 to 9, one marked by a cursor) takes the digit, without Enter. It takes no text,
  because the first digit in it would choose. The text of a choice has all of its rows.
- A **menu that is not understood** (a marked row without a number next to others, or more than nine
  items) takes `enter: true` only. Letters do nothing in such a menu, and the Enter after them would
  pick what is marked: "no" could mean yes.
- **`[y/n]`** and **`(yes/no)`** in the last line take `y`, `n`, `yes` or `no` and Enter, or a line of text.
- Anything else takes one line of text, without control characters, at most 4,000 characters. Enter
  follows 60 ms later: agents take a burst that ends in one for a paste. An empty text is refused:
  the Enter key alone picks a default, so it has to be asked for by its name, `enter: true`.

The answer is typed only while the pane still asks what the `id` stands for; otherwise the call fails
with `conflict` and nothing is typed. An id answers once, and typing at the pane uses it up too. A view-only share gets the questions of its
panes and is refused when it answers; a controller may answer in the panes it may type in.

### Is that all of the question?

Nobody should approve what they were not shown. `cut` is `size` when a part of the question did not fit
into the 64 KiB, and `above` when it may begin above the top of the screen. An agent's conversation
has nearly always scrolled, so "there is text above" would warn every time, and nobody would read it.
The server therefore looks for the place where the question begins, going up from its end:

| On the screen | Begins |
|---|---|
| The question is in a box, and the top of the box is there | at the top: complete |
| The sides of the box reach the first row | above: `cut` |
| A rule across the whole width with at least three rows of text below it | at the rule: complete |
| A box above the question (the command, a diff) with its top there | at that top: complete |
| A command that runs in a shell with OSC 133, and its output begins on the screen | there: complete |
| None of these, and the screen is not full, or nothing was above it | all of it is there: complete |
| None of these, and text went off the top of a full screen | unknown: `cut` |

A rule right above the question does not count: a diff ends with one, and the diff may be cut. In
doubt the answer is `cut`. So an agent that draws neither boxes nor rules (Aider, for one) gets the
warning whenever its conversation is longer than the screen. That is meant: there Ladybird cannot
know. The browser shows it next to the buttons, with a button that opens the pane, where one can
scroll up.

The id covers the same rows, in full: from where the question begins to the end of its menu. What is
above, or below the menu, may change. When the beginning is unknown every row above counts, except rows
that tick: a clock alone in its row, and an agent's spinner line. Above two blank rows, digits and
symbols do not count. If something else keeps changing there, answers fail with `conflict`, which is
the safe side; answer in the pane then.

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
| `attention.list { agents?, needs? }` | `{ panes: [{ pane, label, title, agent, state, reason, since, elapsed_s, attention, exit_code, last_line, cwd, session, tab, ask? }] }`. With `agents`, only agent panes. With `needs`, only panes with a badge (an idle `prompt` does not count) |
| `attention.answer { target, ask, choice \| text \| enter }` | `{ pane }`. See "Answering" |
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

- The choices are read off the screen. The menus of Claude Code, Codex and Gemini take digits as far as
  is known; the tests use programs that draw such menus, not the agents themselves.
- What an agent shows can contain a drawn box or a rule. In a box of its own that is harmless; an agent
  that draws no box around a command can be made to look complete by a command that prints one.
- A program on the alternate screen that scrolls inside itself does not say that there is more.
- An agent's question that matches no pattern is not listed. Add its words to `attention.patterns`.
- `input` and `stalled` need shell integration (OSC 133). A program started directly with
  `lb run -- prog` that waits on stdin is only seen through its screen patterns.
- The input-prompt heuristic can misread a progress line that ends in `:` while the command is
  quiet. It clears as soon as the command prints again.
- `last_line` is screen text. Box-drawing frames and padding are trimmed, but a TUI's status bar
  can still be what you see.
