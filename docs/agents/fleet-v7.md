# fleet, campaign 7 (v0.7.0)

- 19:05 Started: read the campaign, brief, ARCHITECTURE, plans, attention, mcp, SECURITY and the
  code of worktree/agent/plan/review/mcp (lb-cli), server/api/pty/tree/share/journal (lb-server)
  and the agents overview and review overlay (lb-gui). Real git checked in a scratch directory.
- Design: the git plumbing moves to `lb_common::worktree` (used by `lb agent spawn|finish`, plans,
  `lb review` and the server). Fleet state and scheduling live in `lb-server/src/fleet/`
  (`$LADYBIRD_HOME/fleets/<id>.json`, fsynced before an answer). `lb fleet`, the MCP tools and the
  GUI panel are thin clients of the `fleet.*` methods. Fleet worktrees get the same records as
  `lb agent spawn --worktree`, so `lb review` and the review overlay work on them unchanged.
- Bugs confirmed with real git before any change (all in v0.6.0):
  - `finish --discard` without `--force` deletes commits made on a detached HEAD in the worktree.
  - `$GIT_DIR` / `$GIT_INDEX_FILE` in the environment (a git hook, `rebase --exec`) send every
    `lb agent spawn|finish` git call to another repository.
  - A worktree under `<repo>/.ladybird/worktrees` whose `.git` file is gone resolves to the main
    checkout, so `finish --merge --commit` would run `git add -A` and commit there.
  - `--worktree-root src/wt` adds `/src/` to `.git/info/exclude`: new files in `src/` vanish from
    `git status`. An exclude file that is not UTF-8 is overwritten.
  - A worktree with a checked-out submodule: `finish --merge` merges, then fails to remove it.
  - `finish --discard` with a detached main HEAD was refused altogether; `finish --merge` ran
    `git merge --abort` on a merge that the user had under way; a failed `rev-list` counted as "nothing
    ahead"; branch names were passed to git where a tag of the same name wins.
  - Names: two spawns at the same moment could pick one name; a failed start left its branch or an empty
    directory; names that differ only in case collided on macOS; `git worktree add` itself fails now and
    then when two run at once (now under a lock per repository).
  - `resolve()` took any of several records with one label; `git worktree prune` forgot other missing
    worktrees; `--pr` failed when the directory was gone; dirty paths outside ASCII were shown in octal.
  - A worktree made inside a submodule went to `.git/modules/...`; a bare repository gave git's raw error.
  - Server: an agent whose worktree is gone was resumed in `$HOME`. `run` and plan tasks took the focus.
  - Plans: a finished runner stayed a zombie under `lb mcp` and looked alive, a reused pid did too, and two
    `resume` ran the plan twice; a runner killed while starting a task made a second worktree and
    agent; rollback after a lost connection could delete the worktree of an agent that did start; an
    agent cut off by a server restart counted as done.
  - One-word prompts such as `update` could be read as a subcommand by an agent CLI. They get a trailing
    space now. That the real programs accept it was not tried (see below).
  - After `kill -9` a new server refused to start while a child of the old one still held the lock.
- Found by the fleet tests in the new code and fixed before it was done: a follow-up that ended before the
  scheduler looked was missed; restored panes had lost `LB_FLEET` and `LB_ATTEMPT`; an attempt merged as a whole
  after single files were taken was not noticed; a resumed agent drawing its screen counted as work and
  ran the check again.

## Decisions

- Fleets live in the server, not in a runner process as plans do: nothing to resume, and the GUI and MCP see
  the same thing. The server's `run` starts the panes, so their lineage, restore and attention are the usual ones.
- A panel of its own, not a part of the agents overview: the overview is about panes, one row each, and Enter
  goes there; attempts are about work, some have no pane any more, and need buttons. The overview has
  a button that leads to it. Both, and the palette entry, are there only while a fleet exists.
- No token or cost figures: lb would have to read them from the screen of an interactive program, which was
  not tried with the real ones. Nothing is estimated.
- Conflicts: git's `merge-tree` says beforehand whether a merge works, so the default changes nothing.
- `clean --force` saves uncommitted files in a commit first and names it. In the GUI the activity list has it.
- Changed test expectation: a taken worktree name made from `a b/../..` is `a-b-2` (the sanitized name plus a
  number); the old test expected the number before sanitizing.

## Verified

- `tests/fleets.rs` (14 tests), `tests/worktree_edges.rs` (7), `tests/plans.rs` (9), `tests/worktrees.rs` (8),
  `tests/review.rs` (8): real git in temporary repositories, scripts in place of agents, real servers
  that are killed with SIGKILL.
- The panel: 10 unit tests, an AccessKit tree test, English and Korean through the fit and translation tests,
  goldens `fleet-dark`, `fleet-light`, `fleet-ko-light`.
- The real window in the Linux container (`packaging/linux/live/inside.sh fleet`, Xvfb, no network): palette
  without a fleet, panel, merge, conflict, stop (cancelled and done), clean up, second question, and a
  run on a full 6 MiB disk. git was taken from the local `rust:1.91-bookworm` image and mounted, because
  `ladybird-live` has none; the Dockerfile has it now, but the image was not rebuilt (network).
- Real output of `lb fleet list|compare --json` read by the panel's parser (once, by hand).

- 20:22 `cargo test --workspace --exclude lb_term --no-fail-fast` and `cargo test -p lb_term --lib --tests`: 2589
  passed, 1 failed, 25 ignored. The failure was `goldens_match`, while the ux agent was changing the faint text
  colour and regenerating; `cargo test -p lb_gui` right after: 659 passed, 0 failed.
- Not possible at the end: the whole workspace in one command. `lb-term/examples/scrollmem.rs` (light, in progress)
  calls `Terminal::with_cold`, which is gone. For the same reason `cargo clippy --workspace --all-targets -- -D warnings`
  stops at `lb-term/src/exact.rs`. Clippy for everything but lb_term has no finding in fleet's files; what is left
  is in `exact.rs` (light) and `fuzz/src/scrollback.rs`.

## Not done, not verified

- **Real agent programs were not run** (quota). What claude, codex, gemini and agy do with the prompt argument
  and the trailing space, and how long they take to report `done`, is as in v0.6 and was not tried again.
- Picking single files and leaving conflicts are not in the panel, only in `lb fleet pick`.
- The panel does not review attempts on a remote server: the review overlay reads local worktrees.
- Windows: compiled code paths only, nothing run.
