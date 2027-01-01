# Fleets: one task, several agents

A fleet gives the same prompt to several coding agents, each in its own git worktree and branch
from the same commit. When they are done you compare what they did, merge one of them (or some
files of one) and clean up the rest.

```bash
lb fleet run 'Make the importer skip bad rows' -a 'claude*2' -a codex --check 'cargo test'
lb fleet show                  # who is running, done, failed; why a check failed
lb fleet compare               # commits, files, lines, check, files that several changed
lb fleet pick claude-2         # look at one: its diff, as lb review shows it
lb fleet pick claude-2 --merge
lb fleet clean                 # removes what is merged; keeps the rest and says why
```

The fleet belongs to the server, not to the command that started it: close the terminal, quit the
GUI, or restart the server and it is still there. `FLEET` may be left out everywhere; it then means
the newest fleet that was not cleaned up. An attempt is named by its id (`claude-2`), its number in
the list, its pane or its worktree.

## Starting one

`-a KIND[*N] [ARGS]` adds agents: `-a claude`, `-a 'claude*3'`, `-a 'codex --model X'`. Kinds are
those of `lb agent spawn` (claude, codex, gemini, agy, and [your own](mcp.md#3-agent-supervisor)). At most 16 attempts.

| Option | |
|---|---|
| `--check CMD` | Shell command run in each worktree when its agent is done. Exit 0 passes |
| `--check-timeout T` | Default 30 minutes |
| `-t, --timeout T` | Stop an agent that is not done after this long. Default: no limit |
| `-j, --max-parallel N` | At most N at once; the others are queued. Default: all |
| `--base REF` | Where they start. Default: `HEAD` of the main checkout |
| `-n, --name NAME` | Also names the worktrees and branches: `lb/NAME-claude-1`. Default `fleet`, `fleet-2`, … |
| `--prompt-file F`, `--prompt P` | For long prompts, and for ones that begin with a dash |
| `--bin KIND=PATH` | Another executable for a kind |
| `--cwd`, `--session`, `--worktree-root` | As for `lb agent spawn --worktree` (docs/plans.md) |
| `-w, --wait` | Wait for all of them |

Uncommitted changes in your checkout are not part of any attempt; `run` says so when there are some.
Everything is checked before the first worktree is made, and a fleet that cannot be written to disk
does not start.

The check runs what the agents wrote, as you, outside of any sandbox their programs have. Use one you
would also start by hand in that worktree.

Each agent runs in a new tab labelled `FLEET.ATTEMPT`, in the background: your focus does not move.
Its environment has `LB_FLEET`, `LB_ATTEMPT` and `LB_BASE` (the commit it started from). The check
has the same variables.

Fleets run on the server's machine. With `--server`, `--cwd` is a directory there.

## States

| State | |
|---|---|
| `queued`, `starting`, `running` | |
| `checking` | The agent is done and the check runs |
| `done` | The agent reported `done`, went quiet, or its process exited 0. The check's result is separate |
| `failed` | It reported `failed`, exited with another code, or could not start (the reason says why) |
| `timed_out` | Stopped after `--timeout`. Its worktree stays |
| `stopped` | By `lb fleet stop`, or its pane was closed |
| `interrupted` | The server went away while it worked |

`done` means that the agent stopped working, not that the work is good: that is what the check and
the diff are for. How a status is found out is in docs/attention.md.
The browser client shows the owner an overview of the fleets, in its ⋯ menu (docs/web.md).

If you type into an agent that was done, it is `running` again, and it is checked again when it
stops if its files changed. The time limit counts only the first run.

## Comparing

`lb fleet compare` reads git at that moment. Per attempt: state, time, the check's result with its
last lines, commits, files, lines added and removed since the base (uncommitted and untracked files
included) and the number of uncommitted files. Below: every file that more than one attempt changed.
`--files` lists each attempt's files. The whole output of a check is in
`$LADYBIRD_HOME/fleets/FLEET/ATTEMPT.log`.

There are no token or cost figures. A fleet runs the agents' interactive programs, Ladybird has no
dependable way to read such figures from their screens, and it does not estimate.

## Picking

`lb fleet pick ATTEMPT` opens its diff in the review pager; with `--server` it prints it. The window
picks, merges and reviews too, see below.

- `--merge` merges its branch into the branch your main checkout was on when the fleet started
  (`--into` for another one), with a merge commit.
- `--file PATH` (repeatable; a directory takes everything under it) takes only the changes to those
  paths, as one commit. Files the attempt deleted are deleted. You can take files from several attempts.
- `--commit [MSG]` first commits what the agent left uncommitted, on its own branch. Without it,
  uncommitted files are a refusal, never a silent loss.

It refuses, and changes nothing, when the main checkout has uncommitted changes to tracked files, is
in the middle of a merge, or is on another branch (it is never switched); when the attempt is still
running; when the worktree is not on its own branch any more; and when the repository's git config was
changed since the fleet started in a way that runs programs.

**Conflicts.** By default nothing is merged: the conflicting files are listed and the exit code is 1.
Take other files with `--file`, or use `--conflicts leave` to start the merge and resolve it in your
checkout; the answer says how to go back. The fleet notices when you have committed the result, and counts the files that are really in that
commit: one you left out, or resolved to your own version, was not taken. Nothing is ever force-pushed, or pushed at all.

`lb agent finish` works on an attempt too, for instance for a pull request; the fleet notices.

## Cleaning up

Attempts you did not pick stay until you say so. `lb fleet clean [FLEET] [ATTEMPT…]` closes the pane
and removes the worktree and branch of every attempt that is merged or changed nothing. An attempt
that is running, has commits that are not merged, or has uncommitted files is kept, with the reason,
and the exit code is 1. Files taken one by one count too: once they are all there is, and no commit came
after them, the attempt can go. Its commits are on no other branch then, so the answer says how to get them
back.

`--force` removes those too. Uncommitted files are saved in a commit first, and the answer names a
command such as `git branch NAME 1a2b3c4` that brings the work back until git collects it.

`lb fleet stop [FLEET] [ATTEMPT…]` ends the agent's process (SIGTERM, then SIGKILL after 3 seconds) or
the check. Pane, output and worktree stay.

## Restarts

An update with `lb server restart` changes nothing for a fleet: agents and checks run on, with their time limits.

Every change is on disk before it is answered. When the server was stopped, crashed or was killed, then at its next
start:

- queued attempts start, and one that was just starting goes on with the worktree it had;
- a check that was running is stopped, if it survived the server, and runs again;
- an agent that was working is `interrupted`. Its pane comes back with its conversation, but resuming
  does not go on with a task: tell it to, and the attempt is `running` again.

A worktree that was deleted by hand is shown as such. Its commits are still on its branch, and can be
picked.

## In the window

*Fleets* in the command palette, and the button in the agents overview, open the panel. Both are only
there while a fleet exists.

| Key | |
|---|---|
| ↑ ↓ | Attempt |
| ← → | Newer or older fleet |
| Enter | Review the attempt, or go to its pane while it runs |
| Tab | The buttons: Clean up, Stop, Pick files, Merge, Go to pane, Review |
| Esc | Close |

Merge, stop and clean up ask first. When cleaning up kept something, a second question says what would
be lost; afterwards the activity list has the command that brings it back.

**Pick files…** lists what a finished attempt changed. A file that other attempts changed too says so, and
so does one that is merged already.

| Key | |
|---|---|
| ↑ ↓ | File |
| Space, or a click | Pick it, or not |
| Enter | Merge the picked files, after a question |
| Tab | The buttons: Pick all, Back, Merge picked |
| Esc | Back to the attempts |

They become one commit, as with `--file`. A renamed file counts as one: the old name goes and the new one
comes. The server names at most 500 files of an attempt; with more, the panel says how many are missing
and which command takes them.

**Conflicts.** When files conflict nothing is merged, and the panel asks whether to start the merge and
leave the conflicts to you, as `--conflicts leave` does. The keyboard starts on *Cancel*. If you start it,
the panel and the activity list say where the merge waits, which files to resolve and how to undo it. Once
you have committed the result (`git cherry-pick --continue`, or `git commit`), those files count as merged.

**Fleets on another server** are reviewed like those on this machine: the overlay says which server it is,
and approving, asking for changes and discarding happen there. It uses the connection that is open and
needs no `lb` or git here. The server needs Ladybird 0.8; an older one is named as too old. A diff is cut
after 2 MiB, and says so. Only attempts of the fleet are listed, not other worktrees of that machine.
Conflicts can be left from the panel, not from the review.

## Exit codes

| Command | 0 | 1 |
|---|---|---|
| `run` | started | nothing was started |
| `run --wait`, `show --wait` | at least one attempt is done, and passed the check if there is one | none did |
| `pick --merge`, `--file` | merged, or there was nothing to merge | refused, or conflicts |
| `clean` | everything asked for is gone | something was kept |

All of them take `--json`.

## For agents and scripts

MCP tools: `fleet_run`, `fleet_list`, `fleet_show`, `fleet_compare`, `fleet_pick`, `fleet_stop`,
`fleet_clean` (docs/mcp.md). Server methods: `fleet.run|list|get|compare|diff|pick|stop|clean`, and the event
`fleet.changed {fleet}`. All of them need full access; guests and read-only clients cannot use them.

Tested with real git and small scripts in place of the agent programs, not with the programs
themselves.
