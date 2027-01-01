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
| `approval` | An agent CLI asks something: there is a question on the screen (see "What counts as a question"), or one of your own `attention.patterns`; it reports `blocked` (OSC 7501) or `status=waiting` (OSC 7711), or sends an OSC 9 / OSC 777 notification |
| `input` | A running shell command (OSC 133 C, no D yet) has been quiet for `attention.input_after` and the text left of the cursor looks like a question: `Password:`, `Continue?`, `[y/N]`, `(yes/no)`. Or a program reports that it needs an answer or a login (OSC 7501 `blocked` with `kind=question` or `kind=auth`) |
| `stalled` | A running shell command has printed nothing for `attention.stall_after` |
| `bell` | The program rang the bell and is still waiting |
| `prompt` | A shell sits idle at its OSC 133 prompt. This has the lowest priority and never gets a badge |

Agents are never `stalled` or `prompt`: a quiet agent is `done`, as before.

`since` is about the question on the screen: when one follows another at once, it counts from the second.
A question that goes away without an answer here (answered elsewhere, or withdrawn) ends the waiting too.

A shell that was only opened is `idle` from the start: its greeting and its prompt are no work, and
nothing new to look at.

`unread`, `bell` and `finished` stay set until someone looks. These clear them:
- `attention.ack { target }`, which the GUI sends when the pane is focused in a focused window,
  and `lb attention ack`;
- typing into the pane (it clears `unread` and `bell`);
- the next command starting (it clears `finished`).

## Which panes have an agent

An agent is recognised by its command line, as the program in the foreground of the pane's terminal. It does not
matter how it got there: as the pane's own program, or typed into a shell by its name or path, behind an alias, a
function, `npx`, a version manager, or a script that starts it. When it ends, the pane is a shell again.

| Moment | State |
|---|---|
| Started, and quiet for 4 s | `done`, but not `unread`: nobody has given it anything to do. With a task in its command line (`claude "Fix the tests"`) it is `unread` like after any other turn |
| You gave it something | `working` while it prints, `done` and `unread` once it is quiet for 4 s, `waiting` when it asks |
| It only gives one answer (`claude -p`, `codex exec`, `gemini -p`, `aider --message`, `opencode run`) | `working` until it ends, however quiet it is |
| Put aside with ctrl+z | `idle`, and the pane is a shell; `fg` brings the agent back |
| It ended | what the shell says about any command: `done`, or `failed` with its exit code |

The server looks 60 ms, 200 ms, 500 ms and 1 s after the shell has reported the start of a command (OSC 133 C),
then after new output, twice a second at most. While the same command goes on without an agent it looks less
often: every 2 s after 5 s, every 5 s after 30 s. A quiet pane costs nothing. Without shell integration there is only
the output to go by, so the end of an agent is noticed with the shell's next prompt.

The table is what Ladybird finds out by looking. An agent that says itself what it does is believed instead: see the
next chapter.

An agent is not seen when it has another terminal in between or runs somewhere else: in `tmux`, behind `ssh`, in a
container, as another user. There only the program itself can report its state (OSC 7501 or OSC 7711). On FreeBSD a script has
to become the agent (`exec claude`); one that has it as a child is not recognised.

## What a program says about itself

Silence can mean that an agent has finished, or that it thinks. Only the agent knows, and some say so, with OSC 7501, the
*Program Status Protocol* (revision 0.4). Nothing has to be set up for that: a program asks the terminal whether it knows
the protocol, Ladybird answers, and from then on the program reports. Claude Code asks since 2.1.295 and the Antigravity CLI
since 1.4.0. Any other program can do it too:

```sh
printf '\033]7501;state=working\033\\'
printf '\033]7501;state=blocked:kind=question:msg=%s\033\\' "$(printf 'Overwrite config.toml?' | base64)"
printf '\033]7501;state=clear\033\\'       # from now on it is guessed again
```

| `state=` | The pane is |
|---|---|
| `working` | `working`, however long it prints nothing |
| `blocked` | `waiting`, and needs `approval`; with `kind=question` or `kind=auth` it needs `input` |
| `done` | `done` at once, without 4 s of silence |
| `error` | `failed` |
| `idle` | `done` if it is an agent, whose turn is over then, else `idle` |

- While there is a report, nothing is guessed. The screen is read only for the question and its choices, which a report does not
  have, so a pane is answered as described below.
- `msg=` is shown as the reason, or `title=` where there is none. Both are base64 of UTF-8.
- A program can report for its parts: `id=build/test`. A part that is blocked makes the pane wait, also when the program works
  on or is done; its reason begins with the name of the part. Otherwise the program itself counts, and only when it says
  nothing of itself, its parts do. `state=clear:id=build` takes away `build` and all below it.
- The reports of a program end with it: with its command (OSC 133 D), the next prompt (OSC 133 A), its pane, or a reset of the terminal.
  The result stays: after `done` or `error` and exit code 0 the pane is `done` or `failed` with that message until the next
  command starts. Any other exit code counts for more than what was said before.
- OSC 7711 and `lb status` do the same in Ladybird only. Of both, the last one counts.
- `progress=` and `app=` are read over: no part of Ladybird shows them.

Not every report is believed. One with a control character in its text, with bad base64, an `id` that is none, or more than 4096
bytes does not count at all, and of a text 200 characters are kept ([SECURITY.md](SECURITY.md#program-controlled-text)).

## What counts as a question

A question is recognised by where it is and what is around it, in any language, once output has been
quiet for 350 ms (`lb_term::question`). It is the last thing on the screen except for hints and at
most two other rows, and it has one of these forms:

| Form | Signs |
|---|---|
| Numbered menu | items 1, 2, … and a mark at one of them; and a question above, a hint such as "enter to select", or a yes and a no among the items |
| List without numbers, radio buttons | a mark at one row, others in the same column; and a question above or such a hint |
| Buttons in a row | a yes and a no next to each other; and a question or "permission" above, or such a hint |
| Field to type in | a marked row, a question above it, and such a hint below |
| Line | `[y/n]`, `(yes/no)`, `(Y)es/(N)o`, `(예/아니요)` at its end; or "Do you want to …?", "실행할까요?" and the like |

An input box below it, a spinner, or a sentence that goes on after `[y/n]` says that it is talk about
a question, or an old one. An agent whose turn is over and whose last words are a question is `done`,
as before: it is not blocked. `lb agent` shows it as "asks back".

`crates/lb-server/tests/screens.rs` reads 65 screens written from public documentation and the
repository's own tests, each with its source, and prints how many are missed or taken for a question
by mistake.

## Where it shows

One rule decides everywhere what needs you: a pane that waits for an answer, and a failure that
nobody has seen. A question stands until it is answered. What has ended is news until somebody has
looked at the pane; after that it is a prompt like any other, whatever its last command returned. A
command that fails while you look at its pane is no news at all.

- **The number** at the right of the tab bar, and at the Dock icon on macOS: how many panes need you.
- **Tabs**: a dot in the colour of the state that matters most in the tab: a question, a failure,
  work, something finished. A tab where nothing happens has none, and work has one only after half a
  second.
- **Sidebar**: *Needs you* lists exactly the panes that the number counts, each with a small badge:
  *needs approval*, *asks for input*, *bell* or *exit N*. *Working* and *Done* list agents, with
  *quiet* (stalled), *finished* or *new output*. The pane you are looking at shows no badge.
- **Activity** (a click on the number): the same panes with their questions, and below them what
  happened before.
- **`agents.next`** (⇧⌘J) goes from one to the next: the questions first, then the failures.
- **Agents overview** (`agents.overview` in the palette, or *Overview* on the sidebar's Agents row):
  every agent pane on every server. Those that wait for you come first, then what failed, what has
  finished, what works, and the rest. Each row shows the state, the badge, the last line (the question
  when it is waiting) and how long the pane has been in that state. Up and Down move the selection,
  Enter focuses the pane and Escape closes. Each row has an AccessKit label: "claude, waiting, needs
  approval, Do you want to proceed?, 5m". The overview asks the servers for last lines
  (`attention.list`) at most once a second, and only while it is open.
- **Screen readers**: a pane's description starts with its badge.
- All of it is in English and Korean, also the reasons that the server gives (*resumed after a
  restart*, *which conversation?*).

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

A pane whose `need` is `approval` or `input` has an `ask` in `attention.list`, once its question is all there:

```jsonc
"ask": {
  "id": "5b0c…",                       // stands for this question, this time
  "wording": "9e41…",                  // the same for every question with the same words
  "lines": ["Bash command", "  rm -rf build", "Do you want to proceed?", "❯ 1. Yes", "  2. No"],
  "begins": 0,                         // which line the question begins with, when that is known
  "choices": [{ "key": "1", "text": "Yes" }, { "key": "2", "text": "No" }],
  "text": false,                       // a typed line is an answer too
  "enter": false,                      // so is the Enter key alone
  "secret": false,                     // it asks for a password
  "cut": "above"                       // only when something may be missing: "above", "size" or "hidden"
}
```

`lines` is the whole screen of the pane, every line in full, also where the pane breaks it into several rows,
and without the border of a box. Two blank rows in a row become one. At most 64 KiB, counted from the end, are
passed on.

`attention.answer { target, ask, choice | text | enter }` types the answer:

- A **menu** (items 1 to 9, one marked by a cursor) takes the digit, without Enter. It takes no text,
  because the first digit in it would choose. The text of a choice has all of its rows.
- A **menu that is not understood** (a marked row without a number next to others, or more than nine
  items) takes `enter: true` only. Letters do nothing in such a menu, and the Enter after them would
  pick what is marked: "no" could mean yes.
- **Buttons in a row** take nothing: which one is chosen is only a colour, and Enter would take it unseen.
  Answer them in the pane.
- **`[y/n]`** and **`(yes/no)`** in the line that waits take `y`, `n`, `yes` or `no` and Enter, or a line of text;
  `(예/아니요)` takes those words. Some programs take the key alone. If the cursor is in another line 60 ms later, or the same
  line was printed once more, there is no Enter: it would pick the default of a question nobody has seen.
- Anything else takes one line of text, without control characters, at most 4,000 characters. Enter
  follows 60 ms later: agents take a burst that ends in one for a paste. An empty text is refused:
  the Enter key alone picks a default, so it has to be asked for by its name, `enter: true`.

The answer is typed only while the pane still asks what the `id` stands for; otherwise the call fails
with `conflict` and nothing is typed. While the program is printing, the call waits until the screen has settled, for a
second at most. A view-only share gets the questions of its panes and is refused when it answers; a controller
may answer in the panes it may type in.

### One question has one id

A question is read off the screen when nothing was printed for 350 ms, so nobody is offered half of one. From then on it
has its `id`, until it is answered or gone. A bell, a title, a notification, a clock or other text beside it, the same
question drawn once more, another size of the pane, a click into its window: none of these changes the `id`.

What stands above a question can change by itself. A higher pane brings back what was cleared, often with older
drawings of the same question, and a narrower one breaks its rows, so that a program that draws again leaves some of the
old ones behind. So where nothing on the screen says where the question begins, it is taken from what the program prints when
it draws all of it again: after it has cleared the screen, or for another size. From then on, what stands above
that counts only if it was printed since the last look: then the question has got longer, and is another one. So is one
that is drawn with less than what stood there, for nobody knows whether only what was said before it is missing.

A pane can be too low for the whole question. Its first rows go off the top then, and another question can end in the very
same rows. So what the program draws there is compared with how it was drawn before, and with up to 200 rows above the
screen. If it is the same to the letter, it is the same question. If it is not, or if nobody can know, it is another
one, with an `id` and a `wording` of its own and `cut: "above"`, and an answer to the last one is refused.

Many programs do not print the rows for which they have no room, so nothing says whether these are still the same. When
the pane gets too low for the question that stands there, the question is not offered until there is room again: the row in
the list has `"low": true`, and an answer is refused with `conflict`. What comes back then is compared with what stood there
before. It has the same `id` if it is the same, and another one if the program has gone on to its next question meanwhile.
Where nothing on the screen says where the question begins, that concerns the rows down from 14 above the choices, and
not what was said further up. Then a question that just fills its pane is not offered either, for the rows that are missing
above it could belong to it.

An answer uses the question up, and so does any key that somebody types at the pane. What still stands there after
that is not offered again until the program asks anew: in other words, in the same words further down, or in the
same words after something else was on the screen. So a second tap finds nothing to answer, and the next question
gets no answer that was not meant for it, whatever its words are: it has another `id`.

Sometimes nobody can tell whether it asks anew. Many programs draw their menu again when a key comes and take it away a
moment later; others ask the very same again in the same place. Or something new stands above the question: what the
program says to the answer, or what it has done before it asked again. The program then has 2 s after the key to go
on. If the question is still there after that, it is offered as a new one, without another word from the program. So
a question can come later, but it is not lost.

Somebody at the pane can be faster than the 350 ms, and answer a question that nobody else has seen yet. Their key
goes to the program at once; the next look finds out what it was for. If nothing but an echo was printed since, the
question was there before the key, and is `answered`. If more was printed, it was drawn once more, or it is the next
one: it is offered 2 s after the key at the earliest, so that the program had the time to go on.

While a pane waits and there is nothing to answer, its row says why, in the place of `ask`:

- `"answered": true`: the question has its answer, and the program has not gone on yet or still has its 2 s.
- `"drawing": true`: the screen has not settled yet. Or the program still has its 2 s, and the key came before anybody
  had seen the question, or the question was gone in the meantime.
- `"drawing": true` with `"low": true`: the pane is too low for its question, and the program leaves out some of it. Make the
  pane higher, or answer there.

The event `pane.attention` comes when a question can be answered and when it has its answer, also when `attention`
itself stays as it was. It does not come each time a screen begins to change.

Arrow keys and the wheel at the pane answer nothing: they move the mark, and the digits of a menu choose the same as
before. Focus reports, mouse movements and what a terminal answers by itself are no keys.

In four cases the same question gets another `id`, and goes on waiting since the same time:

- In a menu without numbers another row is marked, so Enter would take something else.
- A number in the question has changed, which can be what matters.
- It has more rows than its pane, and nobody can know whether what the program draws is what stood there before. That is so
  on the other screen of a terminal, which full-screen programs use, for nothing is kept there of what goes off the top. It
  happens once, for from then on it is known how it is drawn.
- Its pane was too low for it and has room again, but nothing had shown where it begins, for example because what was said
  before stands right above it. A higher pane brings such rows back by itself, whatever is asked now. The `wording` stays, so
  the page keeps the card.

Limits:

- A program that draws all of its question again after the key and then needs more than 2 s to take it away gets it offered
  again, although it has its answer. So does one that shows something new above it, as long as nothing has shown where the
  question begins; without the 2 s if it clears the screen for that.
- A program that prints only what is different prints nothing when it asks the very same thing again in the same place. That
  looks like one that ignored the key, and stays `answered`. So does a menu that comes again with another choice marked than
  the first time, for that is also how a program shows what was chosen. Answer these in the pane.
- A question with a number that changes every second has another `id` every second. The pane is the better place for it too.
- A key that was typed before its question was even printed does not count when the screen had been quiet until then: that
  question is offered although it has its answer.
- When the pane has just got another size and nothing had shown where the question begins, a program may leave out or break
  in other places what it had said before. So what is different more than 14 rows above the choices does not count then.
- A program that asks on a pane which is already too low for that, and prints only the rows for which it has room, does not say
  that others are missing. The question is offered with what the pane shows. The next one keeps the `id` if these rows are the
  same and the program has gone on to it without a word in between and without a key.
  The same goes for one that leaves out rows of its question while four empty ones or more are together on its screen, for
  that looks as if there was room.
- A program can take its question back by itself, without any key, and put another one in its place. If it does that in the
  moment in which an answer is on its way, the key is already past the server's last look, and the new question gets it.
  Nobody can call it back. The agents that Ladybird knows wait for a key before they ask the next thing.
- A program that prints all of its conversation again for each size of its pane can get another `id` for the same question when
  the size changes, if the pane was too low for the question when it was first seen.
- A question that has no room in its pane has another `id` each time that it is drawn if the program prints more than 64 KiB
  for that without clearing the screen.

### Is that all of the question?

Nobody should approve what they were not shown. `cut` is `size` when a part of the question did not fit
into the 64 KiB, `above` when it may begin above the top of the screen, and `hidden` when the agent itself
left something out: folded lines (`... 10 hidden (Ctrl+O) ...`, `… +12 lines`), a list that goes on, or a
row whose end did not fit (`…` in the last columns). An agent's conversation
has nearly always scrolled, so "there is text above" would warn every time, and nobody would read it.
The server therefore looks for the place where the question begins, going up from its end:

| On the screen | Begins |
|---|---|
| The choices are in a box, and the top of the box is there | at the top: complete |
| The sides of the box reach the first row | above: `cut` |
| Claude: a rule across the whole width, at least three rows of text below it, and the question indented | at the rule: complete |
| Gemini: a box above the question (the command, a diff) with its top there | at that top: complete |
| A command that runs in a shell with OSC 133, and its output begins on the screen | there: complete |
| None of these, and the screen is not full, or nothing was above it | all of it is there: complete |
| None of these, and text went off the top of a full screen | unknown: `cut` |

A rule right above the question does not count: a diff ends with one, and the diff may be cut.

What is asked about can contain a box or a rule itself, such as a command that prints one, and then the
part below it would look like a whole question. So a frame that is not around the choices counts only
for an agent known to draw it, and only where text of the command cannot be: Claude indents
all that is below its rule, and what Gemini shows is inside its box. A box around the choices counts
for everybody: nothing that a command prints can be around them. In
doubt the answer is `cut`. So an agent that draws neither boxes nor rules (Codex and Aider, for two), or one
that Ladybird does not know, gets the warning whenever its conversation is longer than the screen. That is meant: there Ladybird cannot
know. The browser shows it next to the buttons, with a button that opens the pane, where one can
scroll up.

The id and the wording cover the same rows, in full: from where the question begins to the end of its menu. What is
above, or below the menu, may change. When the beginning is unknown every row above counts, except rows
that tick: a clock alone in its row, and an agent's spinner line. Above two blank rows, digits and
symbols do not count. If something else keeps changing there, answers fail with `conflict`, which is
the safe side; answer in the pane then.

## Settings

```lua
ladybird.set { attention = {
  input_after = 2,     -- seconds of quiet before a running command's cursor line is checked (at least 0.35)
  stall_after = 30,    -- seconds of quiet before a running command counts as stalled
  patterns = { "type the name to confirm", "approve this plan?" },  -- extra "asks you" text
} }
```

Patterns are only needed for questions in no usual form. They are case-insensitive substrings of the last 12 screen lines. Ladybird keeps at most 64
of them, up to 200 bytes each. Like the built-in ones, they are only checked once output has
settled (350 ms of quiet), never per byte.

## API

| Method | Result |
|---|---|
| `attention.list { agents?, needs? }` | `{ panes: [{ pane, label, title, agent, state, reason, since, elapsed_s, attention, exit_code, last_line, cwd, session, tab, ask? \| answered? \| drawing?, low? }] }`. With `agents`, only agent panes. With `needs`, only panes with a badge (an idle `prompt` does not count) |
| `attention.answer { target, ask, choice \| text \| enter }` | `{ pane }`. See "Answering" |
| `attention.ack { target }` | `{}`. Clears unread, bell and finished |
| `wait { target, until?, fresh?, timeout_s? }` | `{ exit_code, status, attention }`. `until`: `done` (default: exit, or done/failed), `exit`, `idle` (not working), `prompt` (approval, input, bell or a shell prompt). With `fresh`, only a command end or exit after the last `pane.input` to the pane (within a minute, used once) or after the call counts |

Event: `pane.attention { pane, attention }`. It is sent on every change and is not coalesced,
but changes only happen on transitions. It also comes when there is a question to answer now, or none any more.
Lua handlers see it too:

```lua
ladybird.on("pane.attention", function(ev)
  if ev.attention.need == "approval" then ladybird.notify { title = "Approve?", body = ev.pane } end
end)
```

## CLI and MCP

```
lb agent                        # every agent: what it does, what it waits for, since when (--json too)
lb attention                    # panes that need you (approval, input, stalled, bell, finished, unread)
lb attention --all --agents     # every agent pane
lb attention ack p3
lb send p3 'cargo test\n' && lb wait --pane p3 --until prompt --fresh   # exits with the test's code
lb wait p4 --until idle -t 60   # exit 124 on timeout
lb notify "Deploy done" "staging is up"   # activity list; desktop only when notifications = true
```

`lb agent` (`lb agent ls`) puts who waits for you first, the longest wait at the top:

```
2 wait for you, 1 works
PANE  LABEL  AGENT   STATE    FOR  CWD     WHAT
p4    api    claude  waiting  12m  ~/api   asks: Do you want to proceed?
p2    docs   claude  done     3m   ~/docs  asks back: Should I also update the README?
p3    tests  codex   working  40s  ~/api   Running cargo test
```

With `--json`, each entry has `waits_for` (`approval`, `input`, `bell`, `stalled`, `reply` or `null`),
`elapsed_s` (how long it waits, or has been in its state), `last_line`, `choices`, `answered` (true while a question
that has its answer still stands there: *has its answer* instead of *asks*) and `attention` next to what it had
before 1.0.

MCP: `attention { agents?, all? }`, `ack_attention { target }`, and `wait` gains `until` and
`fresh` (docs/mcp.md).

## Cost

Detection never runs per byte, and nothing on the parse path allocates. Per output chunk the
parse turn makes a few stores and compares (`Attn::on_output`, about 1.5 ns); while a question stands, or has just got its
answer, it also keeps a copy of the last 64 to 128 KiB. OSC 133
C/D, BEL and OSC 7711/9 events set a dirty flag. The state is derived again only when that flag
is set or the status changed. The quiet checks (`input_after`, `stall_after`) run from the
existing deadline ticker, so an idle server still wakes up zero times. The input-prompt check
reads one row, once per quiet period.

A key never waits for a look at the screen: `Standing::on_type` only notes that it came, without asking for memory where no
question stands, and the next look finds out what it was for. A test counts that. On the way of a key through the server it is
about 1 µs of 35 to 60 beside a flood, and 1 to 2 of 60 to 140 without one.

A look at a question takes 30 to 80 µs on a screen of 200x60, once per quiet period, and `attention.list` pays the same for a
question whose program has printed something since. If that was more than 64 KiB, for instance a counter that goes on beside the
question, it is 1 to 4 ms (`ask::standing::tests::look_cost`, run like the next one, on a quiet and on a busy computer).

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
- The rules for Claude and Gemini are about how they draw today. If one of them begins to show commands
  without a frame and in the first column, a command could look like a whole question again. A pane counts
  as one of them by the name of its program or by the `agent` of `run`.
- A program on the alternate screen that scrolls inside itself does not say that there is more.
- Text that an agent leaves out without a word about it cannot be noticed.
- An agent's question in none of the forms above is not listed. Add its words to `attention.patterns`.
- `input` and `stalled` need shell integration (OSC 133). A program started directly with
  `lb run -- prog` that waits on stdin is only seen through its screen patterns.
- The input-prompt heuristic can misread a progress line that ends in `:` while the command is
  quiet. It clears as soon as the command prints again.
- `last_line` is screen text. Box-drawing frames and padding are trimmed, but a TUI's status bar
  can still be what you see.
