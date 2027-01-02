# Changelog

All notable changes to Ladybird. Since 1.0.0 the first number stands for a big update, the middle one for fixes
and improvements, and the last one for small changes. Before, it was 0.X.0 for features and 0.0.X for fixes.

## 2.5.5 (2027-01-02)

### Window
- Fixed: a search in a pane of another computer could leave out lines while the pane printed. Its older lines come as they are needed, and when
  they came twice before the newest ones were searched, those in between were never searched: fewer matches than there are, with no sign of it.

### New since 2.2.1
- 2.5.4: `lb ssh` says all the time that ctrl+c ends the waiting for a broken connection.
- 2.5.3: `lb agent wait --timeout` goes on after ctrl+z and `fg` on Linux.
- 2.5.2: a connection that breaks leaves no message behind in the terminal's history.
- 2.5.1: the first command of a pane with a bare zsh is in the history.
- 2.5.0: any agent can be a kind of its own, OpenCode for example ([docs/mcp.md](docs/mcp.md#3-agent-supervisor)).
- 2.4.1: many panes that print at once take 0.6 GB at the peak, not 3.8 GB.
- 2.4.0: the phone says when an agent waits, also with the page closed. It is off until you tick it
  ([docs/web.md](docs/web.md#alerts-on-the-phone)).
- 2.3.0: Claude Code, the Antigravity CLI and others say themselves whether they work, wait or are done, and Ladybird believes them
  ([docs/attention.md](docs/attention.md#what-a-program-says-about-itself)).
- 2.2.2: the review counts the lines of new files.

### Not tried yet
- Nobody has sat at its window on a Mac since 2.2.1, so the number at the Dock and the notifications are untried. Alerts have not been to
  a real phone.

## 2.5.4 (2027-01-02)

### Remote
- Fixed: when the connection of `lb ssh` broke, "Connection lost, trying again (ctrl+c: do not wait)" was there for a moment only. A count of
  the tries came in its place and said nothing about ctrl+c. Now the line stays until the pane is back, and the count stands behind it.

## 2.5.3 (2027-01-02)

### Commands
- Fixed: `lb agent wait --timeout` said "server closed the connection" after ctrl+z and `fg` on Linux, also in a script that was suspended.
  It goes on waiting now, and no longer than it was told to.

## 2.5.2 (2027-01-02)

### Remote
- Fixed: when the connection of `lb attach` or `lb ssh` broke right after the first screen had come, "Connection lost, trying again" and the
  old screen stayed in the terminal's history after it was back. Terminals that keep a cleared screen showed it, such as
  Ladybird itself.

## 2.5.1 (2027-01-02)

### Terminal
- Fixed: in a zsh whose configuration sets no key and no completion, the first command of every new pane was missing in the history and in
  `lb blocks`. zsh loads its line editor late then, and Ladybird's mark came too late for the first line. The zshrc that macOS and Ubuntu have
  for everybody sets keys, so there it did not happen; a system without one, or `zsh -d`, had it.

## 2.5.0 (2027-01-02)

### Agents
- **Any agent can be a kind of its own.** `agents = { opencode = { prompt = "--prompt", resume = { "--continue" } } }` in `init.lua`, and
  `lb agent spawn opencode`, fleets, plans and the MCP tools start it with a prompt, and it goes on with its conversation after a
  restart. Until now that was only for Claude Code, Codex, Gemini CLI and the Antigravity CLI
  ([docs/mcp.md](docs/mcp.md#3-agent-supervisor)).
- A plan with an agent that nobody knows is refused before its first task starts.

## 2.4.1 (2027-01-02)

### Speed
- Many panes that print a lot at once need far less memory for that moment. 200 panes with 10,000 lines each took 3.8 GB for about 10 seconds
  before the server had compressed them; now they take 0.6 GB at most, and 254 MB after that, as before. Measured on a small Linux computer
  with 4 cores. The output is read as fast as before.

## 2.4.0 (2027-01-02)

### Browser and phone
- **The phone says when an agent waits, also with the page closed.** Tick **Alert this device when a pane waits** in the ⋯ menu of the page.
  An alert comes when a pane has waited for 8 seconds and nobody types at the computer, at most once a minute, and a tap
  on it opens the question with its buttons. It is off until you tick it.
- Your own server sends the alerts, encrypted for that one browser, through the service of its maker (Apple, Google, Mozilla or Microsoft).
  The service cannot read them. They say which pane waits; what it asks only if you tick that too. There is no account and no server
  of Ladybird in between ([docs/web.md](docs/web.md#alerts-on-the-phone)).
- `lb alerts` lists the devices and how their last alert went, `lb alerts test` sends one, and `lb alerts rm` takes a lost phone off the list.
- It needs the page over https, and on an iPhone the page on the Home Screen. Not tried yet: a real iPhone or Android phone, and the
  services of the four makers themselves. The encryption is checked against the example in its standard, and the page in a headless Chrome.

## 2.3.0 (2027-01-02)

### Agents
- **An agent that thinks is at work, however quiet it is.** Claude Code (since 2.1.295), the Antigravity CLI (since 1.4.0) and others say
  themselves whether they work, wait or are done, in every terminal that answers their question for it: OSC 7501, the Program Status
  Protocol. Ladybird answers now, and believes them. Until now an agent that printed nothing for 4 seconds was taken to be
  done, so `lb agent wait`, plans and the number at the Dock could be too early. There is nothing to set up, and an agent that says
  nothing is watched as before.
- A pane tells a question from a permission when the agent does: it *asks for input* or *needs approval*. The reason is what the agent
  says, and a helper of the agent that waits makes the pane wait, with its name.
- Any program can report its state that way, a build for example ([docs/attention.md](docs/attention.md#what-a-program-says-about-itself)).

## 2.2.2 (2027-01-02)

### Agents
- Fixed: `lb review` and the review in the window counted the files that an agent had made, but not their lines. A
  worktree with one changed line and a new file of 300 lines said `+1 -1  2 files`. Now it says `+301 -1`, as fleets always did.

## 2.2.1 (2026-12-28)

### Security
- Fixed: Ladybird could start a `git` that a project brings along instead of yours. That took an entry in `PATH` that is another folder
  everywhere (`.`, an empty one, `node_modules/.bin`), and a server or an `lb` started in that project. The server asks git about the
  folder of every pane by itself, so nobody had to type anything. Now `git`, `gh`, `ssh`, the opener and everything else that Ladybird starts by
  name are looked for only in entries of `PATH` that are the same folder from everywhere.
- Fixed: a file made for that purpose could keep a pane busy for minutes when it was shown, because a few bytes can ask the terminal to repeat
  a character 65,535 times. That now stops after a screenful.

### Agents
- Fixed: an agent in a shell that finds no conversation to go on with is typed once more without that, after a restart or an update of the
  server. That was left out when it took a moment to start and then ended at once, so that nobody had seen it running.

### Systems
- Fixed: the server type-checks for FreeBSD again, which it had not since 2.0.0. Nobody has run it there yet.

## 2.2.0 (2026-12-27)

### Keys and Korean
- Fixed: with Apple's Korean input source a space could still come twice. 2.1.0 looked for one order of events, and the input method
  has several. Now one press of the space bar gives one space, however it is reported.

## 2.1.0 (2026-12-27)

### Keys and Korean
- Fixed: on a Mac with Apple's Korean input source every space came twice. Where nothing is being composed, the input method
  inserts a space twice, and the window library hands both over.
- Fixed: the last letter of a word came once more after the space (`한글 ㄹ`) when it was let go after the space bar was pressed, as
  quick hands do.

## 2.0.0 (2026-12-25)

### Updating while programs run
- **`lb server restart` puts a new server in the place of the running one, and nothing in the panes ends** (macOS and Linux). After an
  update of Ladybird the server went on as the old version until everything in it had been stopped. Now the installed one takes over while
  the programs run on: agents in the middle of a turn, editors, builds, shells. They keep their process ids, their terminals and their exit codes. Windows
  on this computer, `lb attach`, `lb wait`, plans, fleets and MCP keep their connection and notice nothing; not a line of output is lost
  or comes twice, nor does a key.
- **It is tried before anything is at stake.** The new program first builds all your panes from a copy of the state, in a process
  of its own, while the running server works on. If it crashes, hangs or is older, nothing changes. If it fails later, in the tenth of a second
  in which the panes stand still, the old version starts again and goes on, and all programs with it. A full or a very slow disk is
  no obstacle: everything goes over in memory, and what could not be saved is saved once there is room.
- What cannot go over: browsers and windows on other computers lose their connection and are back by themselves after about a second;
  forwarded ports close; `init.lua` is read again. On Windows, and with a running server from before this version,
  `lb server restart` says that it is not possible, and what is: `lb kill-server`, then any `lb` command.
- `lb server restart --program FILE` takes another `ladybirdd`, `lb --server NAME server restart` updates a server on another computer.
- The window and `lb doctor` no longer send you to `lb kill-server` when the server is older and can be replaced.
- docs/sessions.md, "Updating while programs run"; how it works and which ways were rejected: docs/ARCHITECTURE.md.

### Agents
- **After a restart every agent is back in its own conversation.** Two Claude Code or two Codex panes in one folder both went on
  with the newest conversation of the folder, and wrote into the same one. Now each goes on with its own, told apart by the title
  that Claude Code shows. Where it is not known which one a pane had, the agent shows its list and the pane waits for you, with the
  reason *which conversation?*. No conversation is opened twice ([`docs/sessions.md`](docs/sessions.md)).
- They come back with the program and the options they were started with, such as `--mcp-config`, `--add-dir` or `--sandbox`;
  before, it was a bare `claude --continue`.
- Fixed: an agent to which nothing had been said yet left a dead pane after a restart. It starts a new conversation.
- Fixed: forking or restarting a pane, `lb layout load` and `lb session import --run` could open a conversation that another pane was
  working in. Codex is forked too now (`codex fork`), and so is an agent that was started by hand in a shell.
- **An agent that you typed into a shell is back after a restart too, in its own conversation.** Until now only the shell came back.
  At the first prompt of the shell Ladybird types the agent again, in the folder it ran in, with the options that you, an alias or a
  function gave it and the variables in front of it (`CLAUDE_CONFIG_DIR=~/work claude`). You see the line, and it is in the history of the
  shell like any other. When you type something yourself first, that comes first and the agent stays away.
- What looks like a key is not kept (`OPENAI_API_KEY=sk-… codex`), nor is a value that only the shell knew (`NAME=$OTHER claude`). Then the
  pane shows the line for you to type, and says what is missing. The same without shell integration
  ([`docs/sessions.md`](docs/sessions.md), "Agents and their conversations").
- It is not typed again when it had ended, was put aside with ctrl+z, or gives only one answer (`claude -p`, `codex exec`).
  A shutdown of the computer that ends the agent a moment before the server does not count as its end.
- A fork of an agent in a shell has the variables that were in front of it, so it copies the conversation of the same account.
- This version has to have seen the agent start: when the update itself restarts the server, the shells come back empty once more.
- **A question in a pane that is too low for it is told from the next one.** Its first rows go off the top there, and the rest is the
  same for every command, so an answer could reach a command that nobody had seen. What went off the top is compared now, to the
  letter. If nobody can know, it counts as another question.
- Many programs leave out the rows for which they have no room, and do not say so. While that is so, the question is not offered: the
  browser page and `lb agent` say that the pane is too low, and an answer is refused. Make the pane higher, or answer there
  ([`docs/attention.md`](docs/attention.md)).
- Fixed: an answer could reach the next question when the agent had printed that already and a busy computer had not looked at it
  yet. The key waits for everything that is printed now, and is not sent when the question has changed.
- **"Needs you" means one thing everywhere.** The number at the bell and on the Dock icon, the sidebar, the activity list, the
  overview and *Go to waiting agent* (⇧⌘J) now follow one rule: a pane asks you something, or something failed where you were not
  looking. A command that fails in the pane you are in is no longer news, and a failure counts until you have looked at it once.
- The overview of the agents begins with those that wait for you, and shows what each one asks. Without an agent it says how to start one.
- **Nothing flashes.** A tab has a dot for work after half a second, not for every `ls`, and titles do not move when a dot comes or goes.
- With `confirm_close_running`, closing a tab or a session asks first whenever a pane in it is still working. A failed pane beside it
  used to hide that.
- Fixed: with fish 4 a command that was put aside with ctrl+z still counted as finished. fish 4 writes marks of its own for
  commands, and they say 0 of one that was only stopped. (Other shells and fish 3 have been right since 1.1.0.)

### Window
- **Everything can be read, in every theme.** The small text of the window has at least the contrast that WCAG AA asks for, also on a
  chosen row and on a tinted badge, whatever the theme's own quiet colours are. The terminal's colours stay as the theme has them.
- **One accent, for few things**: the caret, what is selected in a field, the number of what needs you, the one main button of a
  dialog and the labels of quick select. Switches, progress, focus rings, marks and the signs of key modes are neutral, and red is
  left for what is wrong.
- **Lists open at one place.** The palette, the picker, the history, the agents, layouts, fleets and *Find in all panes* begin at the
  same height, so nothing jumps when one gives way to another. Buttons have one height too, and so has a list with nothing in it.
- **The review asks as everything else does.** *Discard* starts on *Cancel*: Enter alone used to throw the work away. The chosen
  worktree is always in the row of worktrees, which says how many more there are, and a key shows its effect at once.
- Korean text in the window has its regular, medium and bold weight, where all of it used to be regular.
- The reasons why a pane waits or has failed, and the errors of the local AI, are in the window's language.
- The button below an answer of the local AI is called *Paste command*, which is what it does.
- Folders are written as `~/code/ladybird` everywhere, and the history finds a command by its folder either way; uncommitted changes
  are `main*`. A failed command in the history shows its exit code first, where a narrow window used to cut it off.
- Where a pane is, is said in the same words in the sidebar, the palette, the activity list and *Find in all panes*: folder, tab,
  session, server. A word that they share stands there once.
- Durations are written the same way everywhere: `2.4s`, `3m 05s`, `1h 02m`.
- A lost connection says why, and nothing that is out of date a second later.
- Fixed: `theme = "nord"` is the theme *Nord*. The check of the config accepted it, and the window kept its default without a word.
- Fixed: a sentence no longer ends with one word on a line of its own; the hint under an empty list of fleets showed its command as
  ordinary text; an error of the local AI had an empty box below it; the text of rows, buttons and the sign beside it stood up to
  9 pixels apart in several lists.
- The screenshots in the documentation show the window as it looks now.

### Keys and Korean
- **Key sequences work whatever input source is selected.** With Korean switched on, `ctrl+b c` does what it says, and so do chords
  with ctrl, alt and cmd, and the single letters of copy mode, labels, key modes, the review and runbooks: the letter printed on the
  key counts. Other scripts (Cyrillic, Greek, Hebrew) gain the same.
- **No syllable is lost, and none comes twice.** The key that ends a syllable (space, Enter, an arrow, ctrl+b) acts at once and once.
  Before, it acted when it was let go, and was lost when the next key was quicker. A syllable is typed where it is shown, also when
  the focus moves on meanwhile.
- Under X11 as well, where the window library cannot switch an input method off for a moment: it stays on, and what it composes
  with letters that were commands is taken apart again. This is made for Hangul.
- The search of copy mode takes Hangul.
- Symbols can be bound as they are typed: `ctrl+b %`, `ctrl+b "`. They were refused.
- Fixed: `ctrl+b %`, `ctrl+b ctrl+b` and every other sequence with a modifier in its second chord did nothing in the window, because
  shift or ctrl itself counted as the second key.
- Fixed: on a Mac alt+b sent `ESC ∫` instead of `ESC b`, and alt+e, i, n and u sent nothing.
- Fixed: a name lost its last syllable when Enter ended both.
- Fixed: with something open over copy mode, such as the palette, keys still went to copy mode.
- Fixed: on Linux a window without a server on its own computer had the shortcuts of a Mac, so none of them did anything.
- Fixed: a key that is bound to a Lua function (`ladybird.bind("cmd+e", function(ctx) ... end)`) runs it. It did nothing, in every
  version so far: the server knew only the actions of the palette by name. The one trace of it was "no action lua.bind.1".

### Text and browser
- **Korean text survives a change of width.** When a pane got narrower while a line with Hangul (or any other wide characters) was
  being typed, the cursor ended up in the middle of the last syllable, or further left with every syllable that had moved to the next
  row, and what was typed next went over the text. The cursor now stays behind the character it was behind.
- Fixed: when a line of Korean text that goes over two rows was written again, as a shell does while you edit a command, a blank turned
  up inside it: in what you copied, and on the screen as soon as the pane got wider.
- Fixed: `lb` shortened a folder whose name only begins like that of the home folder: with `/home/ann`, `/home/ann2` was shown as `~2`.
- Fixed: a picture sent with the kitty graphics protocol was now and then not shown, the larger the more often. It was lost
  when a read from the program ended right behind the two characters that announce a piece of it.

### Slow connections
- **A pane on another computer starts with its screen**, which is a few KB. The window used to wait for the whole scrollback of
  every pane it showed. The lines above the screen follow when the connection is quiet, and at once when you scroll up, search,
  use copy mode or copy the output of a long command. At 100 KB a second, with two panes of 10,000 lines side by side, the first
  one is there after 0.4 s instead of 7.9 s.
- **What you have seen stays.** A tab that was shown before is there at once, where it used to take 12.8 s in the same example.
- **After a broken connection only the lines that are new are sent**, even if the server was restarted meanwhile. The panes stay
  readable until then, and if you are reading further up, the text stays where it is. In the example: 0.3 s and 15 KB instead of 9
  s and 870 KB.
- **Ctrl+C is quick in the window too.** When a program prints faster than the connection takes, the window skips ahead. The
  prompt is there after 0.7 to 0.8 s instead of 3.4 to 5.5 s.
- This needs the new version on both computers. An older one at the other end sends whole scrollbacks as before.
- Fixed: a pane with more scrollback than fits a message (16 MiB, some 160,000 lines of a build) broke the connection of every
  window and `lb attach` that wanted to show it, again and again. It starts with its newest lines now. Any other answer that is
  too large, such as that of `lb capture --scrollback`, is an error that says so.
- Fixed: with a server on another computer connected, the list of themes could be that computer's.
- **`lb ssh` and `lb --server NAME attach` begin with the screen**, and behind it comes as much of the history as the connection takes in
  about half a second. They used to print the whole scrollback first.
- **They come back by themselves and get only what is new.** `lb ssh` printed the whole scrollback again after each break, and
  `lb --server NAME attach` ended with it. It now tries again for up to ten minutes too (not with a server connected with
  `--openssh`). The pane stays on the screen meanwhile, the last line says what is going on, and ctrl+c ends the waiting. A program
  that ended in the meantime shows its last words, and `lb` ends with its exit code.
- **`lb attach` inside an `ssh`** does the same for a terminal that is far away. An `ssh` holds up to megabytes on the way, and the prompt
  after ctrl+c came behind all of them. Now `lb` asks the terminal how far it is, and sends about a second ahead.
- docs/ssh.md, "Slow connections".

### Reliability
- Fixed: a program that was ended by a signal always had the exit code 129, whichever signal it was. It is 128 and the number of the signal
  now, as in a shell: 137 after `kill -9`, 143 after `kill`.
- Fixed: on macOS a program that the server started in its first moments could be killed at once, by the system's own libraries.
- The server no longer waits for the command history when it starts. `history.db` is opened beside everything else, and commands that
  end before that are in it as well.

### Checked and made by GitHub
- A security problem can be reported without GitHub's private form too: .github/SECURITY.md says how.
- Every night GitHub looks whether Ladybird still type-checks for Windows and FreeBSD; `scripts/check-systems.sh` does it anywhere
  (needs rustup and zig). It no longer did for either of them, and does again.

## 1.1.0 (2026-12-25)

### Agents
- **An agent that you type into a shell is recognised within a second**, with the right state from then on: at work, asking, done
  after every turn, and a shell again when it has ended. It does not matter how it is started: by name or path, behind an alias or a
  function, with `npx`, a version manager, or a script that starts it. Until now such a pane stayed *working* until the agent had
  asked something and had its answer, its turns never ended, and it still counted as an agent after it was gone; started by a
  script or `npx` it was not recognised at all. This was so in every version.
- An agent that only gives one answer (`claude -p`, `codex exec`) works until it ends, however long it is quiet.
- An agent that was only started and has nothing to do yet is no longer reported as something new to look at.
- Fixed: a command that was put aside with ctrl+z counted as failed. It is idle now, and `fg` brings an agent back.
- Fixed: when an agent took a moment to end, its pane was *working* for four more seconds and then *idle*, not *done*.
- Fixed: after a restart of the server a shell in which an agent had been typed still counted as that agent.
- Fixed: `lb agent watch` did not say when an agent that was typed into a shell began to work, or when one that gives a single
  answer was done.
- Fixed: `npm install @anthropic-ai/claude-code`, or a tool in a folder whose name contains `claude-code` or `gemini-cli`, counted as
  the agent.

### Window
- **A first start without a manual.** The card in the very first window loses a row with every step you take, never covers
  text, and comes back only when you ask for it (*Getting started* in the palette and in the Help menu). The palette begins
  with what most people need, and the macOS menu bar has *Agents*, the keyboard shortcuts, the command history and new tabs
  on other machines.
- **Buttons with only a sign say what they do**, and their key, when the pointer rests on them. A tab says its whole title when
  that is cut, what its dot stands for, and its uncommitted changes.
- **Light and dark with the system**, until you choose a theme; a theme you have chosen stays. The window has its colours from
  the first frame, where a light one used to start dark. `follow_system_appearance` is therefore true by default and turns
  itself off once `theme` is set.
- New actions for `lb.bind`: `palette.keys` (the list of all shortcuts) and `welcome.open`.
- Fixed: Korean sentences with a name in them showed two particles to choose from ("api을(를)"). They read as Korean now,
  whatever the name is.
- Fixed: an answer of the local model opened at its end, in a low window with an empty first line. It opens at its start,
  has more room in low windows, and fades where there is more to scroll to.
- Fixed: in Settings the labels stood beside the edge of the search field, and in a fleet the row of an attempt that waits
  had an empty line. The row now says what it waits for.
- The question before closing says what closes: a pane, a tab or a session.
- Fixed: "undo" right after a close found nothing to bring back when the server's disk or the connection was slow, and there
  the answer to a new tab took the focus back from whoever had gone on meanwhile.
- Fixed: on Linux no window opened under Wayland without a Vulkan driver. It starts under X11 then, which `LADYBIRD_X11=1`
  also asks for; without that either it says which package is missing.
- Fixed: under X11 the window asked for attention for ever. Now it does so until somebody looks.

### Text and browser
- Fixed: on Linux the second accent of a letter (`ạ̈`) stood in the next cell with DejaVu Sans Mono, the font of many desktops.

### Reliability
- Fixed: a server that was killed while a fleet started could come back without the pane of an attempt ("its pane is gone").
- Fixed: `lb run -- bash --norc`, `--noprofile --norc` or `--posix` ended at once with bash's usage message. The same was true of
  a `shell` setting with such an option.

### Checked and made by GitHub
- **Every change is tested in the open**, on macOS, on Linux x86_64 and arm64, and in a browser:
  [Actions](https://github.com/omakasekim/Ladybird/actions). At night come the fuzz targets, programs of older versions, and the
  real window on Linux.
- **The packages are built by GitHub from the tagged source** and tried on computers that never had Ladybird. They are published only
  when that has worked.
- `scripts/gate.sh` runs on Linux too, and with `--keep-going` it shows all failing tests at once.
- Fixed: the check of the real window on Linux (`packaging/linux/live/run.sh`) passed when there was no window.

## 1.0.0 (2026-12-25)

The first version with a public repository.

### Moving from herdr
- **`lb import herdr`** makes herdr's workspaces, tabs, splits, folders, names and agents here. It shows what it would make and asks
  first; herdr is only read. An agent waits at the prompt of its pane with the command that goes on with its own conversation, because it
  may still be at work in herdr; `--run` starts those that have ended there. Run it again at any time: only what is new is added.
- **herdr's keys** are a recipe: `require("recipes.herdr-keys").setup {}` in init.lua, then ctrl+b and c, v, h j k l and so on.
  `{ prefix = "ctrl+a" }` changes the first key of all of them.
- docs/moving-from-herdr.md: what is called what, what works differently, and what herdr does better.
- Fixed: importing a session file with damaged scrollback could leave panes behind that belonged to no session.

### Agents
- **`lb agent`** shows what every agent is doing, what it waits for and since when, who waits for you first (`--json` too).
  It is `lb agent ls` with more in it; an agent whose turn ended with a question shows as *asks back*.
- **Questions are recognised by how they look**, not by their words: menus with and without numbers, plans, diffs, buttons,
  several questions in a row, English and Korean. On 44 screens from the agents' documentation and our tests,
  0.9 missed 14 of 34 questions and took 5 of 10 other screens for one; now none.
- **Nothing hidden goes unsaid**: a question of which the agent folded a part has a warning, and a command that prints a box
  can no longer make a cut question look whole.
- Fixed: `lb agent pending` and the MCP tool `pending_prompts` showed only the last lines of a long command, without
  a word about it. They show all of it, or say what is missing.
- Fixed: a question could be noticed up to three seconds late when the server had another pane to look at first
  (30 with a silent command somewhere).
- Fixed: a new shell counted as *working* until its prompt had been quiet for a while, and then as *done*.
- Fixed: when an agent asked again at once, the time since it waits was that of the first question.
- Fixed: a question that went away by itself left its pane *waiting*.
- **A question stays the same question.** What you are typing on the phone is still there when the agent's screen
  moves, rings, changes its size or asks the same again; before, the field was emptied a moment after it appeared.
  When the agent asks something else, the field is emptied for certain.
- Fixed: a second tap on an answer could go to the next question, which nobody had seen yet. A question that has its
  answer is not offered again, unless the agent asks it once more.
- Fixed: a tap right after a question appeared was sometimes dropped without a word. The page now says so when it does
  not send one.
- Ages and `--since` in `lb history` stay right when the computer's clock is set.
- Fixed: a shell that opened after a restart in the place of an agent that is no longer installed still counted as one.

### Reliability
- Fixed: answering a `[y/n]` from the phone, the window or `lb` could also answer the next question. The Enter that follows the
  answer is sent only while the question is still there.
- Fixed: `lb agent watch` never noticed an agent started by hand in a shell it already knew, and kept old labels.
- Fixed: a server that ended while it replaced the state backup of the last version could leave none that anyone would find.
- Fixed: a damaged `state.json` was announced, and backed up, as that of an older Ladybird.
- Fixed: Aider and other agents run by the Python of python.org or Homebrew on macOS were not recognised as agents.
- Fixed: on a Mac a new pane now and then failed with "failed to openpty" when several programs opened terminals at the same
  moment. macOS refuses one at times although hundreds are free. It is asked again now, for a third of a second.
- The Linux archives no longer contain the user name of whoever packed them, or macOS metadata files.

### Text and browser
- **Korean file names are found by typing them.** macOS writes names decomposed (`ㅎ ㅏ ㄴ`); find, in a pane and in all panes,
  now takes both ways of writing for the same, for accented letters too. Copying gives the text as it was printed.
- Fixed: the app drew decomposed Korean with its letters squeezed side by side.
- **Images appear at once in the browser**: sixel, and PNG and JPEG sent the iTerm2 way. They took up to 0.6 s.
  National character sets, saved modes and soft resets are drawn there directly too.
- Fixed: the browser carried out titles, colours and images that the program had cancelled.
- Tab stops survive a narrower window, and the old way to the alternate screen (`CSI ? 47 h`) keeps its text, as in xterm.
- Fixed: a program that used that old way could crash its pane when the window got smaller.
- **Ctrl+C is quick on a slow link.** When a program prints without end, the server now keeps no more on the way to a phone than
  its link carries in about a second. At 100 KB/s the prompt is there about half a second after ctrl+c, and a second and a half at
  most with text that compresses badly; it took up to half a minute, and up to a minute. Older lines come when you scroll up to them.
- **`lb attach` and `lb ssh` do the same.** After a flood that your terminal could not keep up with they went on showing old lines
  and no prompt. Now they show the pane as it is.
- Fixed: while a pane printed without end, what other panes and clients typed could wait for seconds.
- Fixed: after detaching, an open link, application keys, insert mode or the cursor's shape could stay in your own terminal.

### Window
- **Popups have a soft shadow**, in light and dark, instead of a grey band with an edge.
- **The find count follows new output.** Matches appear and go as the pane prints; the match you are at and the view stay.
- **The palette finds more.** An agent by its name in English or Korean ("claude", "클로드"), every pane, "keys" or "단축키"
  for a list of all shortcuts, and a chord such as `cmd+d` for what it does.
- **A lost connection says what happened and what to do**, without a socket path. A changed certificate has its own words.
  The technical reason is in Settings, under Servers.
- **Less memory when quiet**: macOS gets the memory of compressed scrollback back when the app is started from Finder, the
  Dock or Spotlight. Measured without a screen, 20 quiet panes needed 144 MiB before and need 47 with it.
- A window that nobody sees draws at most once a second, and at once when it is seen again.
- Fixed: the text cursor of an empty field stood in the first letter of its hint.
- Fixed: tabs that do not fit showed a sliver of the next one; now enough of it to read.
- Fixed: in small lists the fade at the edge covered the text of the last row.
- Fixed: a switch that is off could hardly be seen in light themes.
- Fixed: in a review, a line that was cut by just its last character did not have the mark that says so.
- Fixed: "1 need you", "1 uncommitted files are"; a half-cut hint in the AI panel; dots, marks and grey text out of line.

### Building it yourself
- Fixed: `scripts/bundle-macos.sh` and `packaging/linux/make-tarball.sh` stopped with an error at the very end on a computer
  that had never built Ladybird, because the check of the licence notices needs crates that only other systems use. They are
  fetched now.
- Fixed: on an arm64 Linux computer `make-tarball.sh` tried to build for x86_64. It builds for the computer it runs on, and the
  archive names the glibc its programs really need.
- The documents are written for readers from outside. New: a history of the protocol for authors of other clients
  (`docs/contract-history.md`).

## 0.9.0 (2026-12-24)

### Everyday work
- **Find in all panes.** cmd+f finds in the pane, cmd+f again (or *All* in the find field) in every pane of every
  connected server. The newest matches come first, grouped by pane; Enter or a click goes to the line.
- **Move a pane** with cmd+alt+shift+arrows: it trades places with its neighbour. On Linux it is in the palette.
- **Go to the agent that waits** with cmd+shift+j (Linux: ctrl+alt+shift+j), from tab to tab and server to server.
- The find field searches the pane you go to, and the text it still has when you open it again. Enter goes up
  from the newest match; before, it jumped to the oldest. Up and down arrows work too.
- A new tab opens in the folder you are in, like a split. A new session is shown at once.
- The picker shows the folder, so panes with the same name can be told apart.
- Quieter: the sidebar's *Working* and *Done* list agents only (every shell is in the tree below), and the palette
  shows the `lb.bind` name only on the chosen row.
- Fixed: `lb search --jump` showed the wrong line after a reconnect, and nothing for a pane in another tab.
- Fixed: on a slow connection the focus could jump back for a moment, and typed keys went to the pane before.
- Fixed: closing a pane left "Request failed" in Activity.
- Fixed: in a small pane the find field's text and buttons were drawn over each other.
- Fixed: a list opened under the pointer had two highlighted rows.

### Browser and sharing
- **Answer a waiting agent from the phone.** The browser shows how many panes wait, what each one asks, and
  buttons for its choices or a field to type in. An answer goes to the question you saw or nowhere.
  The whole screen is there to read, and a warning when the question may begin above it.
  View-only links see the questions and cannot answer.
- **Agent fleets** in the browser's ⋯ menu, for the owner: attempts, states, checks and what was merged.
- **Below a path**: `lb share host add mac.tail1234.ts.net/ladybird` for a proxy that serves several apps.
- Programs that use left and right margins, protected cells or rectangles (tmux splits, some editors) are drawn
  at once in the browser. Before, each change asked the server for a new picture, at most every 0.6 s.
- A phone that vanished leaves the presence list after 40 seconds.
- Fixed: a pane could still say *waiting* after its question was answered.
- Fixed: selective erase removed half of a protected flag or emoji.
- Fixed in the browser: images inside synchronized updates landed in the wrong place, combining marks were lost
  after 65,535 of them on one line, and a copied line could miss its line break.

### Server and command line
- **Errors say what to do next.** Under an error `lb` prints the command or setting that helps; MCP clients get it too.
- **A new program starts clean.** After a restart of the pane or the server, the mouse mode, scroll region, margins, colours
  or alternate screen of the program that ended no longer disturb the next one. Text and scrollback stay.
- **Fleets**: files whose conflicts you resolved by hand count as merged if they are in your commit, and
  `lb fleet clean` removes an attempt whose files were all taken one by one. It names the commit to bring it back.
- **Several versions on one home**: the state is copied to `backups/` before another version changes it, and an old
  `lb` no longer starts its server on a newer version's sessions by accident (docs/sessions.md). The copies are private,
  are deleted after 14 days, and lose the text of a pane when you close or clear it (docs/SECURITY.md).
- Ages in `lb agent ls` and the times of `lb plan status` stay right when the computer's clock is set, and
  with a server whose clock differs.
- Fixed: `lb plan resume` right after a crash could say the plan was still running.
- Fixed: after a crash while an agent's worktree was being made, the agent could get a second one, or its
  attempt failed with "has changes already".
- Fixed: a check that had ended was sometimes taken for one that still runs.
- Fixed: the last output of a program that was being restarted could appear after the restart.
- Fixed: `lb server status`, `lb tree`, `lb attention`, `lb agent ls` and `lb api` passed control characters from another
  computer's server on to the terminal.

### Speed
- **Attaching and reconnecting**: a pane's picture with 10,000 lines of plain text is made in 3.0 ms instead of 15,
  coloured text in 9.2 instead of 23.6. 0.8.0 had made this slower than 0.7.1.
- **Search in the scrollback** is about 7 times faster for ordinary words (10.4 to 1.3 ms for 10,000 lines).
- **Browser**: plain output is drawn into the terminal more than 3 times as fast, coloured output about a third faster.
- New check for developers: `cargo run --release -p lb_limits` fails when the terminal needs more instructions or
  memory than stored (docs/speed.md).
- Fixed: a search within one command block could hang when the block ended next to a wide character that had
  moved to the next row.
- Fixed: a search with `^` found nothing below the first line.
- Fixed: a control string cut off by CAN or SUB (a title, colour, link, sixel image or DECRQSS) is dropped, as in
  xterm. Before, it was carried out.

## 0.8.0 (2026-12-24)

### Browser and sharing
- **Behind a reverse proxy.** `lb share host add mac.tail1234.ts.net` lets a proxy with a real certificate,
  such as `tailscale serve`, stand in front of the server. Closed by default, exact https names only.
  `lb share create --web` then prints links with that name.
- **On a phone**: press and hold to select, with Copy, Open link and Paste; a second key row with Paste, home,
  end, page keys and F1 to F12; repeating arrows; a button back to the live end; scrolling no longer brings up
  the keyboard.
- **For screen readers and the keyboard**: the screen as text, new output announced, tabs that say their state,
  and Ctrl+Shift+F6 to leave the terminal.
- **After sleep and on bad links**: a connection that died silently is replaced within seconds, snapshots are
  compressed, a flood no longer delays ctrl+c by megabytes, and the cached app starts when the page does not load.
- Double-click selects a word, triple-click a line, and cmd or ctrl+click opens a link. A selection stays on its
  text while output scrolls. The page is in Korean or English.
- `lb`, the window and the browser no longer put tokens in URLs, where a proxy would log them.
- Fixed: a server restarting behind a proxy (502) made the browser forget a remembered link.
- Fixed: a connection closed by the server, after a share was revoked, was still read if the client ignored it.
- Fixed: soft reset, LNM and shifts of G2 and G3 looked wrong in the browser until the next snapshot.

### Fleets
- **Pick single files in the window.** *Pick files…* in the fleet panel lists what an attempt changed, says
  which files other attempts changed too, and merges the ones you mark as one commit. It was only
  `lb fleet pick --file`.
- **Leave conflicts in the window.** When a merge conflicts, the panel offers to start it and leave the
  conflicts to you, and says where it waits and how to undo it.
- **Review attempts on a remote server.** The review overlay reads, merges and discards them there, over the
  open connection. Needs 0.8 on the server. New method `fleet.diff`; `lb --server … fleet pick` prints the
  diff too.
- Fixed: git settings such as `diff.noprefix` or `diff.mnemonicPrefix` broke the paths in reviews.
- Fixed: picking a file whose name is not UTF-8 said that there was nothing to merge. It is refused with the
  reason now.
- Fixed: a diff with absurd line numbers could overflow the line counters of the review.

### Terminal
- **Left and right margins** (DECLRMM/DECSLRM). Everything that scrolls, wraps, edits or moves the cursor
  respects them, so a program can scroll one of two side-by-side windows without redrawing it.
- **Protected cells and rectangles**: DECSCA, SPA/EPA, selective erase, and erase, fill and copy of a
  rectangle; insert and delete column, back and forward index.
- Reverse wraparound (modes 45 and 1045), saving and restoring private modes, the UK and eleven national
  character sets. All of it survives detaching, restarts and compressed scrollback.
- `lb attach` puts margins, protection and character sets of the outer terminal back when it ends.
- Fixed: clearing the screen with a full scrollback left images on its first rows.
- Fixed: a flag or keycap without room for two columns could overwrite its neighbour when a pane was attached.
- Fixed: a cursor saved in origin mode at the end of a wrapped line could leave a stray character at the top left
  of an attached terminal.
- Fixed: `#` colours of a wrong length were accepted, an OSC 4 with eight or more colours was dropped, and
  `rgbi:` colours were ignored.

### Reliability
- `lb ssh` reads encrypted ECDSA and RSA keys in the older PEM and PKCS#8 formats, as written by macOS's
  `ssh-keygen -m PEM` and `-m PKCS8`. They had to be converted first.
- Fixed: when the computer's clock was changed, a running plan task could fail with "timed out" or lose its
  time limit, and fleets showed a wrong working time.
- Fixed: `lb history --here` found nothing in a directory reached through a symlink, such as `/tmp` on a
  Mac, and `--cwd .` looked in the server's directory instead of yours.
- Fixed: with a git older than 2.40, as on Debian 12, taking a file of an attempt that was there already said
  that the cherry-pick failed.
- Fixed: the saved text of a pane that was closed while it was being saved could stay on the disk until the
  next start of the server.
- Tested with homes written by the real 0.6.0, 0.7.0 and 0.7.1, with 1000 simulated days on one server and
  with 300 panes.

## 0.7.1 (2026-12-23)

- Fixed: a share with an end could last longer when the computer's clock was set back while no server
  ran. The time it has left is now saved on a clock nobody can set, which also goes on in sleep, so it
  holds across server restarts. After the computer restarts with its clock behind, such shares are
  refused until the clock is right. docs/SECURITY.md says what cannot be noticed offline.
- Ladybird has a license: MITNC-1.0 (MIT + No Claude), see `LICENSE`. It was all rights reserved.
- The app and the Linux tarballs now contain the license and the notices of the third-party software in
  them (`THIRD-PARTY-NOTICES.txt`, written by `scripts/gen-notices.py`).

## 0.7.0 (2026-12-23)

Undo for closed panes, fleets of agents on one task, a rewritten review, predictive echo on slow
connections, SSH tested against the real OpenSSH, and long histories in a tenth of the memory.

### Interface
- **Undo a close.** ⇧⌘T, or *Undo* in the notice, brings back a closed tab, pane or session with its
  programs still running, its output and its splits. Setting `undo_close_s` (8 seconds, 0 turns it off).
  docs/sessions.md "Undoing a close".
- **Layouts have a window.** *Layouts…* lists them with a drawing of the tabs and splits and says before
  you open one whether commands will run. Save, rename and delete are there too. Also
  `lb layout rename NAME TO`.
- **The palette finds everything.** Typing searches actions, sessions, tabs, panes, layouts, SSH hosts,
  servers and settings, in English and Korean. A theme chosen there is kept.
- **Settings covers every option,** in eight sections with a search field. Each has one line of
  explanation, is checked before it is saved, applies at once and can be reset. The options that were
  documented but did nothing now work: `padding`, `line_height`, `copy_on_select`, `option_as_alt`,
  `confirm_close_running`, `scrollback_lines`.
- **A broken init.lua** no longer loses your settings: the last version that worked stays in effect, and
  Settings says what is wrong and opens the file.
- An empty window offers what to do next, a missing server says why and opens its log, a lost
  connection is said until it is back, and the very first window shows four keys worth knowing.
- Quitting asks when a paste or an upload is not finished.
- **Accessibility.** Every overlay, the sidebar and the notices give screen readers their roles, names,
  focus and buttons. Settings `reduce_motion` and `increase_contrast` follow macOS by default. Faint text
  and focus rings stand out more in both built-in themes.
- Korean: complete, with one word for panes throughout and a test that fails on untranslated text.
- New actions: `close.undo`, `session.close`, `session.rename`, `tab.rename`, `layouts.open`,
  `layouts.save`, `config.edit`, `server.log`, `app.quit`.
- Fixed: ⌘9 went to the first tab, not the last.
- Fixed: `ladybird.unbind` of a default key had no effect in the macOS app.
- Fixed: a server added with `lb connect` and removed in Settings was back after a restart.
- Fixed: *Reload config* reloaded the config of the server in view, not the one the window uses.
- Fixed: the input method's window opened at the terminal's cursor while you typed in a search field.
- Fixed: gui-servers.json, which holds tokens, was readable by others for a moment while it was written.
- Fixed: a slow image read in one pane could hold up another pane's.
- Fixed: `lb open --browser` could fail when it had to start the server first.
- The cursor does not blink unless `cursor_blink` is on, as documented.

### Text and code
- **Review diff rewritten.** Code is drawn in the terminal's font with syntax colours for 33 languages,
  taken from the theme and checked for contrast. Changed words are highlighted inside
  changed lines. The diff is side by side when the window is wide enough and unified otherwise, long
  lines scroll sideways, and `x` or a click on a hunk header shows more of the file around it.
  Only the lines on screen are coloured, so it takes diffs of up to 200 000 lines (was 50 000).
  docs/plans.md "Review".
- `lb review --context N` and `--file PATH` (repeatable).
- Commands, code, paths, hashes and SSH fingerprints are monospace everywhere in the GUI: AI answers,
  runbook steps (which now show their command), command history, previews and the paste dialog.
- **Smooth scrolling.** A trackpad moves the scrollback by pixels and a wheel notch glides, always
  coming to rest on a whole line. Programs still get whole lines. Setting `smooth_scroll` (on by
  default); off with `reduce_motion`.
- Sextants, octants, wedges, diagonals and the rest of the legacy computing symbols are drawn to the
  cell, like box drawing already was, so pictures made of them have no seams at any size or scale.
- Curly, dotted and dashed underlines run through from cell to cell without a break, and a double
  underline keeps its gap at small sizes.
- Korean, Chinese and Japanese characters fill their two cells better, and symbols from other fonts
  no longer run into the next cell.
- Fixed: the block cursor hid the accent, skin tone or flag of the character under it.
- Fixed: a second accent on a letter (ạ̈) was drawn in the next cell when the font had no place for it.
- Fixed: reloading a review (`R`), or opening it again, showed the old diff.

### Remote (SSH, slow connections)
- Tested against real OpenSSH for the first time: the test suite starts the machine's own `sshd`
  on loopback with a throwaway config and covers key types, encrypted keys, changed host keys,
  exec, PTYs, signals, large transfers, rekeying, forwards, ProxyJump, ssh-agent and reconnects.
  What it found is fixed below.
- **Predictive echo.** On a slow remote pane, typed characters show at once, fainter and
  underlined, until the server confirms or replaces them. Never at password prompts, and nothing
  of it reaches the terminal's text. Setting `predictive_echo`: `auto` (default), `always`,
  `never`. docs/ssh.md "Slow connections".
- The sidebar, the status bar and Settings show a remote server's round-trip time, and say when it
  is reconnecting or not answering.
- Agent forwarding reaches every pane on the host: new tabs, splits, restarted and restored panes,
  not only tabs opened from the host picker (needs v0.7 on the host).
- Fixed: `lb ssh HOST` without a command, and "New tab on host…" in the GUI, failed with
  "missing `command`", and on a host without a session there was nowhere to put the tab.
- Fixed: a port forward that sent and received a lot at once could freeze the whole connection,
  and a paused download through `-L` froze the panes next to it (russh; vendored with a fix, see
  `vendor/russh/LADYBIRD.md`).
- Fixed: a host known only by its ECDSA or RSA key was treated as unknown, which also hid that the
  key had changed.
- Fixed: with many keys in the agent the login failed before the right one was tried, without
  saying why. Keys named by `IdentityFile` go first now.
- Fixed: `-R` after a reconnect, while the server still holds the port for the dead connection, is
  retried until it works.
- Fixed: a remote command killed by a signal, a refused terminal (`PermitTTY no`) and a refused
  command were not reported; private key files in formats Ladybird cannot read were reported as a
  wrong passphrase.
- Fixed: the GUI repeated a refused login every 5 seconds, which gets the address locked out by
  OpenSSH 9.8 and later, and asked again for a passphrase you had skipped.
- Erasing Korean and other multi-byte text in a remote shell works in `--plain` mode (IUTF8), and
  `LANG`/`LC_*` are passed on. Servers that allow only NIST curves and AES-GCM can be reached.
- Fixed: `ConnectTimeout` and `ServerAliveInterval` in `~/.ssh/config` were read and ignored. A
  host that accepts the connection and then says nothing is given up after the timeout (15 s
  without a setting); with the host key question enabled that took ten minutes.

### Fleets, plans and worktrees
- **Fleets: one task, several agents, keep the best.** `lb fleet run 'TASK' -a 'claude*2' -a codex --check 'cargo test'`
  starts each agent in its own worktree from the same commit, with a check command, a time limit and a
  limit on how many run at once. `compare` puts commits, changed files and lines, check results and files that several
  attempts touched side by side; `pick` reviews one and merges it, or only some of its files; `clean` removes the
  rest and refuses unmerged work. Conflicts change nothing unless you ask for them. The server owns the
  fleet, so it survives closing the window, restarts and crashes. docs/fleet.md.
- A **fleet panel** in the window (*Fleets* in the palette, and in the agents overview, once there is one), and MCP
  tools `fleet_run`, `fleet_list`, `fleet_show`, `fleet_compare`, `fleet_pick`, `fleet_stop`, `fleet_clean`.
- Plan tasks open in the background and no longer take the focus. A plan has one runner at a time.
- Fixed: `lb agent finish --discard` deleted commits made on a detached HEAD without `--force`.
- Fixed: inside a git hook or `git rebase --exec`, `lb agent spawn` and `finish` worked on the wrong repository.
- Fixed: with a worktree whose `.git` file was gone, `finish --merge --commit` would have committed the main checkout.
- Fixed: `lb agent finish --merge` aborted a merge of your own that was under way in the main checkout.
- Fixed: a relative `--worktree-root src/wt` hid all new files in `src/` from `git status`, and an exclude file that was
  not UTF-8 was overwritten.
- Fixed: agents started at the same moment could be given the same worktree name, and a failed start left the
  branch behind.
- Fixed: worktrees with submodules could not be removed after merging; a worktree made inside a submodule went to
  the wrong place; `finish` was refused altogether while the main checkout was on a detached HEAD.
- Fixed: after a server restart, an agent whose worktree was deleted was resumed in your home directory, and a plan
  counted an agent that was cut off at work as succeeded.
- Fixed: a plan runner that was killed while it started a task made a second worktree and agent when resumed.
- Fixed: a server could refuse to start right after the last one was killed ("another ladybirdd is already running").

### Reliability and security
- **A full disk no longer loses anything silently.** The server starts and keeps running, retries
  every 5 seconds, and says so in the activity list, `lb server status` and `lb doctor`.
  `lb kill-server` refuses while something is unsaved (`--force` overrides). Before, the server did
  not start, or accepted changes it then lost.
- **Damaged files are kept and recovered.** `state.json` has a copy that the journal continues, so a
  damaged one costs nothing. A damaged journal, history database, share list or TLS certificate is set
  aside as `*.bad` instead of being overwritten, and you are told.
- Fixed: on a busy Mac the end of a command was now and then never noticed (2 of 1,200 in a test). The pane looked
  as if it still ran, and `lb wait`, plans and agents waiting for it hung (since 0.3.0).
- Fixed: on a busy machine `lb wait` and the MCP tools could answer with the exit code but a status of "working", or
  without the attention state.
- Fixed: a pane brought back with *Undo* shows what happened to it while it was closed, such as a command that failed.
- A pane whose program is gone after a restart opens your shell instead of disappearing.
- A client that stops reading no longer grows the server without limit.
- The server raises its limit of open files (macOS starts apps with 256), and says when it runs out.
- Upgrades: the window, `lb doctor` and any `lb` command the running server is too old for say that it is another
  version, and what to do. Homes written by 0.5.0 and 0.6.0 are part of the test suite.
- Security: the trust prompt of a runbook could be forged by escape sequences in the file. Control
  characters are now shown, also in reviews, together with bidi overrides.
- Security: a guest with a share for one pane could type into it for up to a minute after it was closed.
- `lb open --browser` works again, and the token no longer appears in the part of the link that is sent
  to a server.
- `lb send` followed by `lb wait --fresh` no longer misses a command that ends at once.
- `lb config check` reports settings and event names that do nothing, `lb config get` reads every
  documented key, and `lb config set` leaves a broken `settings.lua` alone.
- `lb runbook --from` keeps the variables of the earlier run.
- The review of a runbook before it runs also shows each step's timeout, expected exit code and confirmation.
- The project recipe shows the commands it would run before you trust a `.ladybird.lua` file.
- `lb share --web` says so when the server only listens on this computer, and uses the right address with TLS.
- A share ends on time even when the computer's clock is set back while the server runs.
- Fixed: restored panes with old output were marked as having news.
- `lb agent watch` and `lb plan run` show local time (was UTC).
- Fixed: one start with the computer's clock years ahead deleted the whole command history.
- `server.log` and the lock file are readable by you only.

### Memory and snapshots
- **Long histories cost little memory.** Once a pane is quiet its older scrollback is compressed, in the
  server and in the app. 20 panes with 10,000 lines each take 36 MiB instead of 410 at 80x24, 100 take
  168 MiB instead of 2018 (`ladybirdd` on macOS, physical footprint; Activity Monitor's "real memory" hardly
  changes, because macOS leaves freed pages in it). On Linux 20 such panes take 38 MiB instead of 390. Printing is as fast as before; the
  first output after a pause costs 7 to 14 ms once. Setting `scrollback_compress`, on by default.
  It replaces the `LB_COLD` variable. docs/ARCHITECTURE.md "Memory".
- **Closed panes give their memory back:** `ladybirdd` on macOS is at 6 MiB after opening and closing 100
  full panes, where 0.6.0 stayed at 75.
- Fixed: panes closed while every pane was idle stayed in memory with their whole history until another
  pane printed something.
- **A reattached pane is exactly the pane you left:** every cell, colour, cursor, mode, image and line of
  history, also in the middle of an escape sequence or a synchronized update. The states that could not
  be sent as terminal output now travel in a part that older clients ignore. Image numbers, title and
  keyboard mode stacks and charset shifts come back too. docs/ARCHITECTURE.md "Snapshots".
- Fixed: scrolled back while a program with a fixed header kept printing, the view drifted away and could
  crash the pane.
- Fixed: a block selection dragged up and to the right within one column crashed.
- Fixed: after a pane changed its width, new blank cells could show the colours of old lines.
- Fixed: a selection that ends where a wide character wrapped copied a character of the line above it.
- Fixed: after a pane got wider, one line could be missed in the count that places command blocks, folds
  and images.
- Fixed: a synchronized update that began right behind another one could swallow an unfinished sequence.
- Fixed: images printed before the app attached did not show in it.
- Fixed: a pane whose program ended right after printing could show "working" until it was closed.

## 0.6.0 (2026-12-23)

### Agent awareness
- Panes now carry `attention` (docs/attention.md). `need` says why a pane waits: approval (an
  agent CLI asks), input (a quiet OSC 133 command shows a `Password:` or `[y/N]` style prompt),
  stalled (a running command is quiet for `attention.stall_after`), bell, or prompt (a shell is
  idle). It also carries `unread`, `bell` and `finished` (exit code) until someone looks. New
  API `attention.list` and `attention.ack`, and a `pane.attention` event. Extra "asks you"
  patterns go in `attention.patterns`.
- `wait` gains `until: exit | idle | prompt` and `fresh` (only a command that ends after the
  call counts), and returns `attention`. `lb wait --pane X --until prompt --fresh` exits with
  that command's code. New `lb attention [ack]`. MCP gains `attention` and `ack_attention`,
  and `wait` takes `until`/`fresh`.
- GUI: attention badges on sidebar pane rows (*needs approval*, *asks for input*, *quiet*,
  *exit N*, *new output*…) and an accent mark on background tabs with news. A new **agents
  overview** (`agents.overview`, or the *Overview* chip in the sidebar) lists every agent pane
  with its state, badge, last line and time in that state. It is keyboard navigable, has
  AccessKit labels, and has English and Korean strings. The focused pane is acked
  automatically.
- Desktop notifications are now opt-in: `notifications` defaults to `false` and gates both the
  GUI's native notifications and the server's no-GUI `osascript` fallback. In-app activity and
  badges are unchanged.
- Cost: detection runs on transitions, never per byte. The feed path pays one store per chunk,
  0.03 % of a 64 KiB-chunk parse turn as measured.

### Workspaces and resurrection
- `ladybird.layout(name, spec)` in init.lua declares a workspace: tabs, row/column splits with
  ratios, cwd (`~` and relative paths), commands, env (layout, tab, pane), labels, pinned pane
  titles and the focused tab and pane. Mistakes are reported at load with their path.
- `lb layout list|show|load|save|rm` (API `layout.list/get/load/save/delete`). `load` opens the
  layout as a session, or makes the open one of that name active; `--run`/`--no-run` override
  each pane's `run`. `save` writes a session to `layouts/NAME.json` (0600, atomic). Saved
  files hold no env values or scrollback, and commands with secrets are redacted and never run.
- Restore: a pane with `restore = "rerun"` runs its command again after ladybirdd restarts or
  the Mac reboots, with its env looked up again in init.lua and never written to disk. Other
  plain commands still come back as shells with a hint. Pinned titles survive restarts.
- State format: `state.json` gains `"schema": 2` and a per-pane `restore` map, and the journal's
  meta op gains `restore` pairs. Both are additive, so older servers ignore them.
- Tests: a `kill -9` storm during layout saves and loads loses no acknowledged load and never
  leaves a torn layout file. Rerun after `kill -9` and after a graceful stop is covered too.
  docs/sessions.md.

### SSH
- The GUI asks SSH questions in its own overlay, never in an OS dialog: a masked passphrase
  field for encrypted keys (unlocked keys stay in memory, so reconnects don't ask again), the
  fingerprint of an unknown host key with Cancel focused, and a changed host key with Refuse as
  the default. Replacing a changed key needs the host name typed, and keeps `known_hosts.old`.
- Port forwarding: `lb ssh -L` and `-R` (repeatable), `LocalForward`/`RemoteForward` from
  `~/.ssh/config`, and `-N` for forwards only. Forwards come back after a reconnect, `-R` on
  the same port. `lb connect ssh -L/-R` saves them for the GUI.
- Agent forwarding, opt-in with `-A` (never to jump hosts). New panes on a bootstrapped host get
  `SSH_AUTH_SOCK` pointing at a link that survives reconnects.
- `ProxyJump` with any number of hops, as OpenSSH resolves it (the first hop's own ProxyJump
  included, `none`, loops refused), and `-J` on the command line.
- `lb ssh` keeps reconnecting a dropped connection for up to `--reconnect-for` seconds (default
  600) and says so while it waits; the GUI reconnects SSH domains and keeps their tabs and
  forwards. docs/ssh.md.
- The SSH prompt overlay is in the accessibility tree: a modal dialog (an alert dialog for a
  changed key) with the title and fingerprint text, a password field for a passphrase (its
  value is never exposed), and buttons for the answers that need no typing (Cancel, Trust,
  Skip, Refuse). Focus starts on the field or the safe button.

### Golden-image tests
- `cargo test -p lb_gui goldens::` renders whole windows offscreen through the real wgpu
  renderer (no window): chrome, splits, every overlay (palette, review, runbook, AI, domain
  picker, settings, activity, search, copy mode, hints), bidi/emoji/CJK text and kitty images,
  in the dark and light themes and at 1x/2x, plus a narrow window and the Korean UI. Frames are
  compared with PNGs in `tests/goldens/macos/` (per-pixel tolerance); `LB_GOLDENS=update`
  regenerates them. docs/goldens.md. 42 goldens, including the attention badges, the agents
  overview and the three SSH prompts (unknown key, passphrase, changed key).
- Fixed: terminal images were stretched over their whole cell box (a 64 px tall image in 15 px
  cells drew 75 px tall, a circle became an ellipse). They now draw at their natural size, keep
  their aspect when the program gave only a width or a height in cells, and stretch only when it
  gave both, as in kitty.
- Fixed: in-cell image offsets (`X=`/`Y=`) assumed 8x16 px cells; they now scale by the real
  cell size (they were twice as far at 2x).
- Fixed: in a narrow window the review overlay drew its buttons over its title. Buttons that do
  not fit are left out, least important first (their keys still work), and nothing overlaps.
- Fixed: runbook panel step names no longer shift by the width of their number ("1." is
  narrower than "2."); the numbers are right-aligned in one column.

### Hardening (follow-ups)
- One open policy: the GUI and `lb open` share `lb_common::open` (`handler_template`,
  `file_argv`, `url_action`). `lb open` now gets the GUI's guard against running code (apps,
  `.command` scripts and +x files open as text or are revealed), the same editor list and
  `$VISUAL`/`$EDITOR` order, and `lb open URL` opens only http, https, mailto and `file://`.
- Agent prompts that start with `-` work: claude and codex get `--` before such a prompt, gemini
  and agy get `--prompt-interactive=PROMPT`; `lb agent spawn --prompt "-v fails"` parses.
- lb-server `api.rs` `call` is split into seven method groups, and lb-cli `real_main` into named
  command functions (no behaviour change; a test checks every listed method is routed).
- lb-web no longer carries its own copy of the emoji grapheme tables: it includes lb-term's
  `emoji.rs`, and both grids use the same `join_rule`.
- Fixes found by a panic sweep and the fuzzers, each with a regression test:
  - `~/.ssh/config` and known_hosts host patterns: the recursive glob could overflow the stack
    (a long `***…` line) or take exponential time; it is iterative now. `Include` reads at most
    256 files in total (`Include self self` used to mean 2^16 reads).
  - `ladybird.after(1e20, f)` / `every` panicked in the Lua timer code; huge delays now mean the
    maximum.
  - Re-attach snapshots: lone regional indicators side by side (autowrap off, or across a soft
    wrap) replayed as a flag or with an extra half, and on a one-row screen a tab in the last cell
    of a wrapped row cancelled the wrap. Two cosmetic replay gaps stay open (`fuzz/known/`).
- New fuzz targets `bidi_rows`, `runbook` and `ssh_config`.
- Test reliability: the lb-server graphics-read test that closes a pane with a read still
  queued failed about one run in three (the test itself treated the dropped read as an error);
  the lb-gui key-echo latency tests now warn instead of failing when the machine is loaded
  (`LB_LAT_STRICT=1` restores the hard bounds).

### Web client, tested in a real browser
- `scripts/web-e2e.sh` runs the web client end to end in headless Chrome against a private
  ladybirdd: 90 checks covering connect and auth, typing, Korean and Japanese IME composition,
  paste, mouse reporting, scrollback, resize, kitty/sixel/iTerm2 images (pixel readback),
  OSC 52, share tokens (read-only, revoked), reconnect after a server restart, the PWA and the
  phone layout through device emulation. It needs no npm packages (a small DevTools-protocol
  driver on Node's built-in WebSocket), never opens a window, sends nothing off the machine,
  and prints SKIP when no Chrome or Node 22 is present. docs/web.md.
- Fixed: a Korean IME's Enter could type the syllable twice (the browser's follow-up `input`
  event arrived after the guard against it had already been cleared).
- Fixed: on a phone the key row pushed its last key (`/`) off screen; the eleven keys now
  shrink to fit a 360 px screen.
- Fixed: on a phone the current tab could sit scrolled out of the tab bar. Switching tab or
  pane brings it into view, and a re-render no longer resets where the bar was scrolled.

## 0.5.0 (2026-12-23)

### Native SSH
- `lb ssh HOST` opens a tab on any SSH host in one step, with only sshd needed there. It uses a
  built-in client (russh), not the `ssh` binary. `lb connect ssh` is native too; `--openssh` or
  `$LADYBIRD_SSH` keeps the old control-master path.
- Bootstrap mode (the default) finds or starts `ladybirdd` on the host and talks to its socket over
  a `direct-streamlocal` channel, so panes live on the host and reconnect after a drop. With no
  `ladybirdd` there, it offers to upload this version's local Linux tarball (sha256 checked here
  and on the host; nothing is downloaded). `--plain` gives a plain remote shell instead, labelled
  as such.
- Host keys are checked strictly against `known_hosts`, and a new key is asked about, never
  accepted silently. `~/.ssh/config` is read (`Host`, `Match`, `Include`, `IdentityFile`,
  one-hop `ProxyJump`, ...); `ProxyCommand` and multi-hop jumps are refused, and agent and X11
  forwarding are never honoured. Server-initiated channels are rejected.
- GUI: **New tab on host…** in the palette lists registered servers and `~/.ssh/config` hosts,
  with the host-key confirm and the install offer. See `docs/ssh.md` and `docs/SECURITY.md`.

### Web client v2
- Mouse reporting (X10, SGR, SGR-pixels, wheel, alternate scroll).
- Images: kitty graphics mirrored in the client, including relative placements and the current
  frame of an animation; Sixel and iTerm2 images arrive through a re-attach snapshot.
- OSC 52 clipboard writes are owner-only and ask first (Allow or Block).
- Phones: a touch key row with sticky Alt, live IME (Hangul at commit), pinch zoom and safe-area
  insets. It installs as a PWA, and a reconnect pill retries with backoff.
- 112,627 B gzipped in total (was 75,071 B; the budget is now 256,000 B).

### Review
- `lb review` lists this repo's agent worktrees with `+ins -del`, files, commits ahead and dirty
  state; `lb review NAME` shows the diff in a pager pane, or on stdout with `--print`. `--json`
  for scripts.
- GUI review overlay (`review.open`, and a Review chip on the sidebar's Agents row): unified and
  split diffs with syntax colours, keyboard navigation and screen-reader nodes. See
  `docs/plans.md` "Review".

### Local AI (opt-in)
- `lb ask` and `lb explain` send one command block, secret-redacted, to a model you already run
  locally (Ollama or an OpenAI-compatible server). Off by default; the endpoint must be loopback
  unless `ai.allow_remote` is set. Private panes and space-prefixed commands are refused, and the
  answer has its control characters stripped before it is shown. `--dry-run` shows exactly what
  would be sent.
- GUI: **Explain last failure** (`ai.explain`) in the palette when `ai.enabled` is on. A
  suggested command can be pasted, never run.
- New server method `ai.context`. The server never talks to a model itself. See `docs/SECURITY.md`
  "Local AI".

### Bidirectional and complex scripts
- Hebrew and Arabic are shown in display order (implicit UAX #9 at render time) while the grid,
  cursor and selection stay logical. BDSM (`CSI 8 h/l`), SCP and DEC modes 2500/2501 are
  supported, and `text.bidi = "off"` turns it off.
- Arabic joining, Indic and Thai are shaped as runs across cells, with SF Arabic, Geeza Pro,
  Kohinoor, Thonburi UI and the Noto fonts as fallbacks.
- On a screen of Latin text the cost is 0.003 ms per screen (0.147 vs 0.144 ms for a full
  120x40 build). See `docs/bidi.md`.

### Graphics
- Kitty animation (`a=f`, `a=a`, `a=c`, gaps, loops), relative placements (`P=`, `Q=`, `H=`,
  `V=`), DECSDM (`CSI ? 80 h/l`) and animated GIFs through iTerm2 images.
- Animations play only in the focused pane by default (`graphics.animation`), and a still or
  hidden image causes no wakeups.
- One image memory budget across all panes (`graphics.max_mb`, default 512 MB, LRU).
- kitty file reads (`t=f`, `t=t`, `t=s`, with POSIX shared memory on macOS) run off the server's
  I/O loop, in order per pane.
- A new `graphics` fuzz target (1.84M executions, 0 crashes after one oracle fix) and an `images`
  scenario in the Linux live harness (4/4).

### Runbooks
- `lb runbook FILE.md` runs the `sh`/`bash`/`zsh`/`console` blocks of a Markdown file one step at a
  time in a pane, stops at the first failure and records each step's exit code and duration in
  a sidecar file, so `--resume` continues where it stopped. Also `--from`, `--step`,
  `--keep-going`, `--dry-run` and `{{variables}}` (secrets masked).
- A runbook runs only after you trust its exact bytes, and an edit asks again.
- Plan tasks can be runbooks (`runbook = "x.md"`), and the GUI has a runbook side panel
  (`runbook.open`). See `docs/runbooks.md` and `examples/runbooks/`.

### Code health
- New `lb-common` crate for code that was copied between binaries (contrast, crash reports,
  atomic writes, timestamps, SHA-256, the runbook parser). The GUI no longer builds Lua.
- Long functions in the settings panel and tab bar were split, and byte-identical draw traces
  confirmed no change in behaviour. Dead code was removed and doc tests were added.
- Docs drift fixed: ARCHITECTURE lists every server method and part, and `docs/config.md` now
  covers the `history` settings.

### Other
- The conformance suite has 837 cases (9 new for bidi).
- The test harness bounds each `lb` call in the orchestration tests (120 s), so a stuck call
  fails with its output instead of hanging the run.

### Limits
- The web client's browser end-to-end suite was not run in a real browser for this release; the
  jsdom smoke test passes 39/39 and the oracle tests compare against `lb_term`.
- Local AI answers with the 1.5b model (`qwen2.5:1.5b`, the default) are hint-level only: in a
  live check it named a type error correctly but also invented a problem and gave no concrete
  fix. Larger models were not tested.
- Not visually verified on a screen: the GUI's SSH, review, runbook and AI overlays (checked by
  draw traces and offscreen renders only).

## 0.4.0 (2026-12-23)

### Web client
- `ladybirdd` serves a browser client at `/app` (crate `lb-web`, WASM): the tab's split layout,
  tab and session pickers with status dots, and input for controller links. It is 75 KB
  gzipped, has no dependencies, loads nothing from other sites and runs under a strict CSP. The
  token travels in the URL fragment and the WebSocket subprotocol, never in a request line.
  `lb share create --web` prints a browser link. See `docs/web.md`.
- Its emulator is checked against `lb_term` by an oracle test (200k fuzz cases) and the client
  by a headless end-to-end suite (30/30). Not yet supported: mouse reporting, images, OSC 52
  and proxies.

### Command blocks
- OSC 133 commands are blocks in the GUI: gutter marks (failed only by default), a header with
  the command, exit status and run time, and a tooltip on the mark.
- New actions: `block.select`, `block.menu` (cmd+shift+b, ctrl+alt+shift+b off macOS),
  `block.fold` (view-only folding), `block.unfold_all`, `block.copy_command`,
  `block.copy_block`, `block.copy_last_output`, `block.rerun`, `block.search` (search inside
  one block), `block.pager` and `block.send` (send a command to an agent pane).
- Settings `block_marks` and `block_header`. Blocks carry start and end times over the
  protocol and come back on attach.

### Copy mode and quick select
- `copy_mode.open` (cmd+shift+x, ctrl+shift+x off macOS): a keyboard cursor in the scrollback
  with vi or emacs keys (`copy_mode_keys`), character, line and block selection, search and
  jumps between prompts.
- `hints.select` (cmd+shift+a, ctrl+shift+space off macOS): labels URLs, paths, UUIDs, IPs,
  hashes and numbers on every visible pane. A label copies, Shift plus a label opens. Kinds and
  extra regexes come from `hint_kinds` and `hint_patterns`.
- `lb config check` reports binding clashes (a chord that hides a sequence, a printable key
  with no modifier) and bad hint regexes.

### Linux
- A live GUI harness (`packaging/linux/live/`) runs the real app under Xvfb with llvmpipe and
  lavapipe in a container: 15/15 checks pass (smoke, 9 backend runs, clipboard, IME). 18
  frames are in `docs/screenshots/linux/`.
- Bugs it found, now fixed: lone emoji drawn in monochrome before the colour font; keycap emoji
  (1️⃣) falling back to plain digits; a kitty `a=T` image with no id answered with an internal
  id that landed in the shell as typed text; the palette showing macOS key glyphs on Linux;
  the sidebar calling the local server "this Mac".

### Flow control, startup and size
- Per-pane flow control: the GUI acknowledges what it has drawn (`conn.flow`, a new ACK frame)
  and the server holds back a flooding pane instead of the whole connection. In the latency
  bench, key-to-frame p99 with an unpaced flood is 7.8-37 ms (was 172-549 ms). With a real
  `ladybirdd` end to end there is no measurable change (p50 0.4 ms both).
- GPU and font setup start on a thread before the window exists: fonts and GPU after the window
  take 0.6 ms median instead of 19.4 ms with a simulated 20 ms window.
- Idle wakeups: a server with no panes wakes 0 times in 4 s (was 2-4), with one pane once (was
  5-6).
- `lb` is built with opt-level "s": 7.0 MB to 6.2 MB.
- Cold scrollback (LZ4-compressed history rows) is in the tree but **off by default**. It cuts
  memory per pane, but it still slows feeding by 17-30%, which is over the budget. Turn it on
  with `LB_COLD=1`.

### Conformance
- A headless suite of 828 cases (`tests/conformance/`, `docs/conformance.md`): 704 pass, 28
  differ on purpose (policy), 81 are not supported and 15 are known failures, with 0
  unexpected results. A real-PTY loop covers replies.
- The suite led to 32 fixes in the escape-sequence handler. Among them: cursor moves now honour margins and origin mode, CPR is
  relative in DECOM, DECRC restores DECOM, LF honours LNM, wide characters split by an edit
  are repaired, and XTVERSION, DECRQSS and the DEC DSRs answer.
- Fixed a pane crash: a program pushing the kitty keyboard stack 4096 deep made the emulator
  panic. The depth is now bounded.

### Setup
- `lb completions bash|zsh|fish|powershell`, including live pane and session names.
- Man pages for `lb`, every subcommand, `ladybirdd` and `ladybird` (`scripts/gen-man.sh`), shipped
  in the app bundle and the Linux tarball.
- `lb init`: shell completion, a commented starter `init.lua`, theme and a health check. It
  shows each change and asks first, and running it again changes nothing.
- `lb theme import` reads iTerm2, Ghostty, kitty and Alacritty themes; `lb theme list`.
- A local Homebrew cask and formula in `packaging/homebrew/` (not published).

### Security
- A red-team pass over everything added in 0.3.0 and 0.4.0 made 13 fixes, 6 of them Medium:
  `lb attach` passed C1 controls encoded in UTF-8; share tokens followed reused pane and
  session ids after a reset; `lb agent finish` trusted a forged worktree lineage; a symlinked
  worktree root was followed; `lb doctor --fix` wrote through symlinks; and history missed some
  secrets. The 7 Low fixes include clamping crafted pane sizes on restore and creating
  recordings with mode 0600. Six new fuzz targets ran about 150M executions. See
  `docs/SECURITY.md`.

### Other
- SGR-pixel mouse reports (mode 1016) from the GUI.
- The local server's name and the quick-select footer are translated, and the footer names
  the Shift key the platform's way.

## 0.3.0 (2026-12-23)

### Sharing and recording
- `lb share create|ls|revoke`: scoped share tokens (`lbs_...`) for one session or pane, viewer
  (read-only) or controller (can type), with an expiry. The server stores only their SHA-256, in
  `shares.json` (0600). A scoped connection is limited to an allowlist of methods and events, and
  revoking a token disconnects its guests at once. See `docs/sharing.md`.
- Presence: clients report a display name and focus. The GUI shows the initials of everyone
  else who has a pane open in that pane's corner.
- `lb record` / `lb replay`: asciicast v2 recordings of a pane (input only with `--input`).
  Replay runs through the session-import sanitizer, and `--check` only validates the file.

### Parallel agents
- `lb agent spawn --worktree [NAME]` gives each agent its own git worktree and branch, so
  agents never share a checkout and resume rules resume each agent's own conversation.
  `lb agent worktrees` lists them, and `lb agent finish` reports, merges, opens a PR (`gh`) or
  discards, checking every precondition first.
- `lb plan run|status|ls|cancel|resume`: a TOML DAG of shell and agent tasks with timeouts,
  retries and success criteria. Tasks start in panes as their dependencies succeed, and a plan
  survives a server restart. See `docs/plans.md`.
- New MCP tools: `spawn_agent`, `finish_agent`, `plan_run`, `plan_status`, `plan_cancel`,
  `search_history`, `search_scrollback`.
- The sidebar shows an agents overview with counts and the next agent waiting on you.

### History and search
- A server-side command history built from OSC 133 blocks (SQLite with FTS5): command, cwd,
  exit code, duration and output. `lb history` filters by text or regex, directory, exit code,
  host, pane, session and time, and re-runs an entry. `lb search` runs a regex over the live
  scrollback of every pane on every connected server.
- A History finder in the GUI (cmd+y, ctrl+shift+y off macOS): Enter pastes the command and
  Shift/Cmd+Enter runs it.
- Measured on 100k records (release): 30.7 us per record on the writer thread, which never
  blocks the parser (max 75 us per submit, 0 dropped). Queries take 0.16-2.7 ms for selective
  searches, 11 ms for a term found in every row and 18-19 ms for a full scan of command or
  output text.

### Accessibility and languages
- A screen reader tree through AccessKit (VoiceOver, Narrator, Orca): tabs, pane text, the
  palette and pickers, settings, the paste confirmation and the activity list, with live
  announcements. It stays dormant
  until assistive technology asks for it. A full tree of 211 nodes builds in 1.0 ms, and a
  one-row change sends one node. The tree is validated with accesskit_consumer in tests; it has
  not yet been tried with a running screen reader.
- A Korean UI next to English, including the macOS menu bar. Settings has a Language row
  (Automatic, English, 한국어), reachable with Tab, and Automatic follows the system language. A missing or empty
  string is a compile error, and a test fails on any chrome string cut off in either language.

### Durability
- Crash-only persistence: a write-ahead journal of model mutations (`state.journal`, CRC-framed
  and fsynced) with periodic snapshots. A request that changes the model is answered only after
  its change is on disk. In a kill -9 test, 540 rounds over two seeds acknowledged 219,049
  mutations, and every one was still there after restart.
- `lb doctor` checks the install and `$LADYBIRD_HOME`: server, versions, permissions, TLS,
  shells, fonts, GPU (through the separate `lb-probe` binary), disk, locks, logs and crash
  reports. It is headless and never starts the server. `--fix` applies the safe fixes.
- The server log is JSON lines in `logs/ladybirdd.log`, size-capped and rotated.
- Local crash reports: a panic in `ladybirdd` or the GUI writes a report to
  `$LADYBIRD_HOME/crashes/` (0600) with the version, OS, thread, a scrubbed message and a
  backtrace. Reports never contain environment variables or terminal text, and nothing is sent
  anywhere.

### Rendering
- Text is blended in linear light with a per-luminance contrast boost. Measured against a 4x
  linear-light reference (SSIM, Menlo 13 px): 0.966 to 0.997 for dark text on a light theme and
  0.966 to 0.999 for light on dark at 1x, and 0.986 to 0.9996 at 2x. Dark text was over-inked by
  32 % and light text starved by 18 %; both are now within 8 %.
- UI text uses subpixel pen positions (4 bins): SSIM 0.914 to 0.991 at 1x.
- `font.features` (ss/cv/calt/liga, including contextual alternates) and `font.weight` for
  variable fonts. Display P3 output on P3 displays.
- Images use the real cell size in pixels, and the PTY reports a pixel window size.
- Selected text keeps WCAG contrast (4.5:1 for theme colours, 3:1 for ANSI). This fixes
  Catppuccin Latte and both Solarized themes. Optional `cursor_smooth` (off by default).

### Latency
- Each pane parses on its own thread, and a frame never waits more than 2 ms for a busy pane.
  A keystroke echo in one pane is no longer stuck behind a flood in another. Offscreen, with one
  pane flooded at 90 MB/s and keys every 30 ms (release, 60 Hz frames), key-to-frame p99 went
  from 17.4-176 ms to 1.28-5.16 ms in three of five runs. The other two runs (19.6 and 21.7 ms)
  hit load spikes: the machine was at load 5-8 on 10 cores, so expect higher tails on a loaded
  machine. Throughput did not regress (paced feed 248-273 MiB/s, 164 for 0.2.0).
- Linux: the server waits for child exits with pidfd.

### Terminal fidelity
- Session snapshots now replay exactly for all 37 fuzz repros left open in 0.2.0 and 119 more
  found this round (pending wrap on wrapped rows, wide chars at the last column, tab marks,
  DECAWM-off clusters, regional indicators). The corpus of 194 cases replays in a test. Seven
  cosmetic cases are still open (`fuzz/known/snapshot`).

### Security
- Fixed every open item from `docs/SECURITY.md`:
  - `lb attach` filters what the pane prints through a streaming allowlist (also the initial
    snapshot) and resets the terminal on detach. `--raw` turns it off.
  - Clipboard sync is a per-server policy, `clipboard_sync = off|receive|both` (default
    receive), set with `lb connect --clipboard-sync`.
  - Reading a process's command line on macOS no longer reads its environment.
  - `bash` scripts are no longer made interactive (`bash -i`).
- RUSTSEC-2026-0459: the bundled SQLite (before 3.54.0) came in with the history store. `rusqlite`
  is now 0.41 (SQLite 3.54.1). `cargo audit` reports 0 vulnerabilities.
- `cargo deny`: CC0-1.0 is allowed for `notify`.

### Packaging
- `lb-probe` ships in the macOS app and the Linux tarball.

## 0.2.0 (2026-12-22)

### Agents
- `lb mcp`: a Model Context Protocol server on stdio, supporting both the 2026-07-28 and the
  legacy `initialize` protocol eras, with an optional `--read-only` mode. See `docs/mcp.md`.
- Session tree: forked panes record their parent, fork point and branch label (`lb tree`,
  `lb branch`). `lb session export` / `lb session import` save and restore a whole session.
- Agent supervisor: `lb agent spawn|ls|watch|pending|answer|wait`, with permission prompts
  routed to whoever answers them.

### Terminal graphics
- Kitty graphics protocol (transmit, place, delete, query, chunking, zlib, unicode placeholders,
  z-index), Sixel and iTerm2 inline images, drawn from a GPU atlas. See `docs/graphics.md`.

### Remote
- New `lb-remote` crate: `wss://` with trust-on-first-use certificate pins (`lb known` to list
  or forget them), a `servers.json` registry, and `lb connect ssh <host>`, which reaches a remote
  server through an SSH tunnel. Also `lb connect`, `lb servers`, `lb disconnect`, and
  `lb forward` for TCP port forwarding over the server connection.
- The server sniffs TLS on its TCP listener and refuses plain `/ws` from the network when TLS is
  on. The GUI pins `wss` endpoints and re-tunnels SSH endpoints. It uploads dropped files in
  chunks, shown with a progress bar in the Activity list. Clipboard sync tags each change with its
  source, so two servers no longer echo a copy back and forth.
- Settings: adding a `wss://` server takes an optional certificate fingerprint. A pin mismatch is
  shown inline with the `lb known forget HOST:PORT` command.

### Workflows
- Nine built-in Lua recipes (`agent-grid`, `review-loop`, `dev-stack`, `project`, `git-flow`,
  `notify-on-wait`, `ssh-hosts`, `theme-schedule`, `scratchpad`), loaded with
  `require("recipes.<name>")`. A copy in `~/.ladybird/recipes/` overrides the built-in one.
- Per-project `.ladybird.lua` / `ladybird.toml`, trusted on first use (by sha256). Lua timers
  (`after`, `every`, `cancel`). An annotated `examples/init.lua`. See `docs/recipes.md`.

### Configuration
- Hot reload: `ladybirdd` watches `init.lua`, `settings.lua`, `themes/*.json` and `lua/**` and
  reloads 200 ms after the last save. A save measured 213 ms from write to `config.changed`
  in the integration test. Errors show in a small toast with the file and line, and the last
  good config stays active.
- Settings changed in the GUI are written to `settings.lua`, which loads after `init.lua`.
  Ladybird never writes `init.lua`. A broken `settings.lua` does not discard `init.lua`.
- `lb config check|get|set|unset|path|docs`. `check`, `path` and `docs` work offline, and `check`
  exits 1 on errors, with "did you mean" hints for unknown settings.
- New settings: `follow_system_appearance` with `theme_light` / `theme_dark`, `font.fallback`
  and `font.ligatures`.
- `docs/config.md`: a settings, actions and keymap reference generated from `lb-config`. A test
  keeps it in sync.

### GUI
- A complete macOS menu (Ladybird, Shell, Edit, View, Window, Help). Every item runs a Ladybird
  action, and key equivalents come from your bindings.
- Hangul input: a key that ends a composition (space, enter, escape, backspace) is no longer
  lost after the commit.
- Settings panel: every control is reachable from the keyboard and every change persists. Adds
  switches for system appearance, ligatures and the status bar.
- Light and dark themes switch with the macOS appearance when `follow_system_appearance` is on.
- Optional programming ligatures (off by default; never across the cursor), and font fallback
  families.
- The tab bar scrolls when tabs overflow, with fades at the edges, and never wraps.
- The command palette shows recent commands first, ranked by frequency and recency.
- The session picker previews the last 3 lines of each pane, as text.
- Keyboard pane resize starts in 2 % steps and speeds up to 6 % while the key is held. In
  resize mode, alt+arrow moves in 0.5 % steps.

### Performance
- Server: per-pane reader, writer, parser and waiter threads replaced by sharded kqueue I/O loops
  and an on-demand parse pool. 50 idle panes use 11 threads instead of 206. Six flooding panes
  use 13.4-13.9 s of CPU instead of 16.3-17.2 s, at the same throughput.
- GUI: an offscreen renderer and `perfbench` (feed, startup, frame allocations). Warm GPU init
  dropped from 8-9 ms to 1.3-2.3 ms on Metal. `PaneView::build` no longer allocates per frame,
  the frame scheduler was extracted with idle-wakeup tests, and a double font reload was removed.
- The end-to-end benchmark table was not re-run for 0.2.0.

### Security
- 0.2.0 fixes two high-severity issues present in 0.1.0: git `core.fsmonitor` / filter programs
  could run from a repository reached through an OSC 7 cwd, and an OSC 7711 resume rule could be
  hijacked. Details: `docs/SECURITY.md`.
- DNS-rebinding and Origin checks on the WebSocket listener, and a peer-uid check on the Unix
  socket.
- OSC 8 and URL opening are restricted to a scheme
  allowlist, and files that launch code are refused. Program text is sanitised, OSC 52 is capped,
  and files are written atomically. Lua bytecode is no longer loaded.
- Added a `fuzz/` crate with 9 targets and `deny.toml`. Details: `docs/SECURITY.md`.

### Platforms
- Linux (Wayland and X11) and FreeBSD and Windows ports behind `cfg`. On Linux, the server and
  CLI were built and run in a container and the GUI was built and linked. FreeBSD and Windows
  (gnu) were only type-checked. Linux packaging is in `packaging/linux`. Full matrix:
  `docs/platforms.md`.

### CLI
- `lb ... | grep -q` and `| head` no longer print "Broken pipe" or exit non-zero.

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
