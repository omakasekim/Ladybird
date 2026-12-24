# core, campaign 9 (v0.9.0)

- Modes of a dead program: `pty/sane.rs`. Restart, restore and import put back every mode through output, so attached
  clients follow; the cursor goes below the old text. The restore reads all old text first and starts the programs after
  it. Output of a killed process can no longer arrive after `kill` (it was checked and queued without a lock).
  Tests: `sane::tests`, `tests/modes.rs` (both fail without the fix).
- A string cut off by CAN is run by lb_term as if it had ended (xterm drops it): seen with a half title. Left to lb-term.
- Fleets: files whose conflicts were left count as merged once committed (`Attempt::left`, `wt::left_outcome`). Git keeps the
  author and author date of a picked commit; the picked one is dated a second back, so no other commit can look the same (the
  test caught exactly that with a commit in the same second). Test `files_resolved_by_hand_count_as_merged`.
- `clean` removes an attempt whose files were all taken one by one; before it always said "only X was taken".
- `a_server_killed_while_starting_makes_no_doubles` failed once: killed between running the agent and saving its pane, the
  attempt "could not start: … has changes already". `Attempt::began` is saved before the agent runs. Test
  `an_agent_whose_pane_was_never_saved_starts_again` fails without it.
- `an_orphan_is_stopped_only_while_it_holds_the_log`: reproduced (1 of 300 runs under load, `!locked(&log)`). The probe for "does a check still
  hold the log" took the lock exclusively; a program another thread was starting at that moment had a copy of it until exec. So a
  probe counted as a running check, in the server too. Probes are shared locks now. Test `a_probe_is_not_taken_for_a_check` fails
  without it; 350 runs under the same load without a failure.
- `a_git_that_outlived_lb_is_waited_for`: a killed `lb` or server leaves its `git worktree add` running, and the lock on the repository went
  with the killed process. The next one looked at a half-made worktree, removed it, and could end up with the name `-2`. The git
  commands hold the lock now (it is their stdin). Fails without it.
- Wrong home: `state.json` says who saved it (`saved_by`); `backup.rs` keeps `backups/<version>/` when a server stops and when one of another
  version starts; `lb` does not auto-start on the home of a newer 0.X (`lb server start` does). A server from before 0.9 cannot be stopped
  from starting, but the copy from the last stop of the new one is there, and the new one says so afterwards.
- `a_runner_killed_while_starting_makes_no_doubles`: 3 of 160 (v0.8.0) failed under load. Three causes: the agents worked a fixed 6 s, too short
  when busy (now they wait for a file); `lb plan resume` looked once at the lock, of which a program the killed runner was just starting
  still had a copy (it looks for 2 s when the runner is gone; test `a_lock_that_outlives_the_runner_…` fails without it); and macOS
  cannot make a pipe that is closed for new programs from the start, so the detached runner kept a pipe of another thread open
  (`child::only_stdio` for runner, server and checks; its test fails without it). After all three: 240 of 240 pass under the same load.
- Clock: plans and tasks save a `Stamp` (time since the start of the computer); the server moves `since` when the clock is set (`redate`)
  and says its own time in `state.get`. Tests `ages_stay_when_the_clock_is_set`, `render_has_every_task`.
- Errors: `advice.rs`; tests/errors.rs runs the common ones. The command names in it are checked against the real command line.
- Two versions: `lb-cli/tests/two_versions.rs`. 0.6.0, 0.7.1 and 0.8.0 answered random requests; this server gives their clients the same.
  Found by damaging the answers: escape sequences of a server reached the terminal in five commands. `Ctx::out` lets only
  line ends, tabs and colours through.
- Backups, tried with the real 0.8.0 (0.8.0, this, 0.8.0, this): the copy of the newer state was written over at the next stop. It is moved to
  `<version>-earlier` when an older server is noticed; the test covers it and fails without it.
- Two real versions: 18,000 random requests to 0.6.0, 0.7.1 and 0.8.0 (20 sequences each), the same outcome and arrangement here; 32 everyday
  commands with old `lb` and new server and the reverse. To repeat: build old versions with `git archive`, put `lb` and `ladybirdd` into
  `DIR/VERSION/`, then `LB_OLD_BINS=DIR cargo test -p lb_cli --test two_versions -- --ignored real_`.
- Tidied, same behaviour: `Server::restore` (repair, next program, newer state on their own), `runbook::run_file` (first step, earlier
  results, verdict), `Server::terminal` for a check written twelve times, one `answer` for responses.
- lb_server, lb_cli, lb_common, lb_remote: 687 passed, 0 failed. Clippy clean for these four; lb_term had one warning (speed's edit).
- Review, fleets: `left_outcome` returns the files of the pick that the finishing commit contains (a rename needs both names), and only those
  count. `files_left_out_of_a_resolved_pick_are_not_taken`: before the fix all three files counted. `clean` names the branch's commit; the test
  brings the branch back with it.
- Review, backups: closing for good and clearing delete the pane's text from all copies; copies of other versions go after 14 days; modes
  0700/0600 whatever the original had; doctor covers them. tests/backups.rs: the first four failed on the code before. The start's
  clean-up, the newer-format guard, the 14 days, linked files and doctor each have a test that fails when that part is taken out.
- Decided: an older server's closes are not followed in earlier copies, since they look the same as losses, which the copies are for.
- After the review: lb_server, lb_cli, lb_common, lb_remote in one run: 707 passed 0 failed 23 ignored. lb_term: 394 passed 0 failed 1 ignored. Clippy clean for the four.
