# proof, campaign 8 (v0.8.0)

- 2026-12-24 09:40: read the brief, CAMPAIGN-7/8, SECURITY, platforms, ssh, assurance-v7, remote-v7. 0.6.0, 0.7.0 and 0.7.1 built
  from `git archive` in .scratch/proof8 (own target folder).
- Keys: `lb-remote/src/keyfile.rs` reads encrypted EC/RSA PEM (AES-128/192/256-CBC, 3DES), PBES2 PKCS#8 with SHA-1 PRF or
  3DES, and EC PKCS#8 with written-out curve parameters. No new crate in Cargo.lock (only new edges to ones that were there).
- Upgrades: `tests/fixtures/make_home.py` writes a full home with an old build. Fixtures `full-0.6.0`, `full-0.7.0`, `full-0.7.1`.
- Clock: tested with a dylib that moves CLOCK_REALTIME of one process (.scratch/proof8/shim.c). The system clock was not touched.
  Found: a plan task was "timed out" when the clock jumped ahead, and never timed out when it was set back; the time
  a fleet attempt worked was off by the jump, in the record too; `uptime_s` as well.
- Test folders: about 60 were left in the temp folder by every full run (lb-config, runbook panel, epipe test), and any failed test
  left one. `lb_common::testdir::TestDir` deletes itself.
- Scrollback race found by the soak: `close_pane` deleted `scrollback/pN.bin` while `flush_scrollback` held a list with that pane,
  which wrote it again. 6 to 11 such files after 400 days, 2 (the open panes) with the fix. Test
  `a_pane_closed_while_it_is_saved_leaves_no_file` fails without it.
- Soak (`lb-server/tests/soak.rs`): 24 days and 300 panes in the normal suite. By hand 1000 days with the clock really moving on
  (`fixtures/clock.c`): 25 descriptors, 38 to 41 MiB, 29 commands left of 1000 with `retention_days = 30`. Also 4000 days without
  the clock (started through /usr/bin/nice, which drops DYLD variables): 25 descriptors, 40 to 42 MiB.
- Goldens: leaving out every operation of the dark scenes in turn showed what passed unnoticed: the active tab's background, the
  sidebar's, hover fills, hairlines, dots. The goldens are rounded to 16 levels, so no pixel tolerance can see that. `means/`
  (416 KB) has the exact average of each 8 px square. The 92 goldens are byte for byte as they were. Still missed: 1 px borders
  five levels from what is behind them, and the almost transparent rows of scroll fades.
- Changed expectations: `a_missing_control_is_noticed` no longer skips the dots of the status bar and covers rectangles and borders
  (stricter), and leaves out what changes no pixel by more than 2 levels (covered by something else).
  `encrypted_and_older_key_files` expects the older formats to log in; it expected the error before.
- Docs commands in a temp home, under a sandbox profile without `open`, network and the real `~/.ssh` and `~/.ladybird`:
  the README, attention, fleet, mcp, plans, runbooks, sessions, sharing, conformance, e2e and every Lua example. Agents were stand-in
  scripts. Found: `lb history --here` and a relative `--cwd` (fixed). `commands_in_the_docs_parse` keeps the `lb` lines valid.
- Fixtures: the history kept this computer's name. `scrub_host.py` replaces it and writes the log's checksums anew.
- Linux (aarch64, `--network none`, images on this machine): an unoptimized cross build overflowed the 512 KiB stack of the
  history thread in every full-text search, and the server aborted. The optimized build did not. The stack is 2 MiB now.
- Fuzz: `key_file`, 14,581,663 runs in 90 s, no crash.
- Debian 12's git 2.39 cannot try a pick in memory, so taking a file that was there already ended in "the cherry-pick failed".
  Now `Nothing`; test `a_pick_of_what_is_there_already_is_not_a_failure` fails without the fix.
- Changed expectation: `requests_that_make_no_sense_start_nothing` makes its clashing branch in the same case on Linux, where
  `lb/A-B-…` and `lb/a-b-…` are two branches. The Mac case is as it was.
- Linux: git 2.39 and zsh were put together from the two local images. All suites pass but that one, and it passes with the change.
  Live app: `faults` and `smoke` pass.
- Upgrades with the real binaries again on the final code (old, new, old, new; killed and clean; three versions): the same.
- Not run: `bundle-macos.sh`, `homebrew/update.sh` and `make-tarball.sh` (they write dist/, the release does it), `web-e2e.sh` (web),
  `lb open`, `lb ssh` to other hosts, `lb ask`/`explain` (Ollama of the user), FreeBSD and Windows.
- `tcpfwd::tests::refused_and_rejected` failed once in a full run: it freed a port and another program got it. It uses port 1 now, which
  is never handed out. (Keeping the port bound without listening does not work: macOS then does not answer at all.)
- `a_runner_killed_while_starting_makes_no_doubles` failed about 1 time in 7: the agents worked 2 s, and the plan was sometimes done before
  the last kill. They work 6 s now, so every kill hits a running plan. 76 runs in a row passed after that. One of 12 runs before those failed without
  its output being kept; other agents were editing the tree, so it may have been the build. Not explained.
- Mistake, against the rules: at 10:02 an old `lb` (0.6.0) was run by hand without `LADYBIRD_HOME`. `lb api` starts a server when there is none, so
  a 0.6.0 server ran on the user's real `~/.ladybird` until 12:16, with no client. It restored the saved session (one shell) and wrote
  state.json, state.journal, scrollback, the history's log, server.json and server.log between 10:02:40 and 10:02:44. Found by the last
  look for leftover processes. Ended with `kill -9` of that pid, which writes nothing, so `state.json.prev` (Dec 23 22:27) is still the
  state from before. Nothing in the folder was read, changed or deleted afterwards. For next time: `LADYBIRD_NO_AUTOSTART=1` and a temp
  `LADYBIRD_HOME` in the environment before any `lb` by hand.
- Last full run: 2713 passed, 0 failed, nothing left in /tmp or the temp folder; clippy clean.
