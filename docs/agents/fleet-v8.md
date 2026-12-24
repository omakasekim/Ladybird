# fleet, campaign 8 (v0.8.0)

- Started: read the campaign, contract, brief, fleet docs and the code of the panel, the review overlay,
  `lb-server/src/fleet`, `lb_common::worktree` and `lb review`.
- Design. Remote review: a new owner-only method `fleet.diff`; the review overlay gets a second source (a
  fleet on a server, through the open connection) next to `lb review` on this machine. Single files: a page
  inside the fleet panel, fed by the file list `fleet.compare` already sends. Conflicts: after a refused
  merge the panel asks whether to start it and leave the conflicts.
- Server and CLI: `fleet.diff` (owner only; paths inside the worktree only; 8 MiB at most, and the JSON always fits
  a frame; works from the branch when the directory is gone). `lb --server … fleet pick ATTEMPT` prints it. The
  diff comes from `lb_common::worktree::patch`, which `lb review` uses too.
- Window: `chrome/fleet/files.rs` (the page with files), `app/fleet.rs` (`Merge`, `Outcome`, the question after a
  conflict), `review/source.rs` (the review over a server connection).
- Bugs found and fixed, each test seen failing without the fix:
  - `diff.noprefix`, `diff.mnemonicPrefix` and `diff.dstPrefix` changed the paths in `lb review`
    (`a_patch_shows_what_changes_counts_whatever_the_config_says`).
  - Taking a file whose name is not UTF-8 said "nothing to merge" (`a_name_that_is_not_utf8_is_refused_when_taken_alone`).
  - Hunk headers with line numbers near 2^32 overflowed the counters (`a_hostile_server_changes_nothing_here`).
  - The recover command contained the server's text as the commit (`commands_hold_nothing_a_server_made_up`; the CLI:
    `commands_to_paste_never_carry_the_servers_words`).
  - "Request changes" looked for the worktree's path on every server and could write to a pane of another machine
    (`a_message_only_goes_to_the_server_the_work_is_on`).
- Changed expectations: `methods_are_listed_and_owner_only` has the new method; `a_remote_fleet_has_no_review` became
  `a_remote_fleet_is_reviewed_on_its_server`; tab order and the button list have *Pick files…*; moving to another
  fleet sends `clear` (what went wrong is about the fleet before), opening the panel does not.
- The window's parsers are tested with answers of a real server over a real repository
  (`review/fixtures/fleet.json`, rewritten with `LB_WRITE_FIXTURES=FILE cargo test -p lb_cli --test fleets a_diff`).
- 11 new goldens, each looked at. After the first look: the server's name moved in front of the branch (it was cut
  in a narrow window), and the status of the files page wraps (the command in it was cut).
- Limits: conflicts can be left from the panel, not from the review; a merge finished by hand with single files is
  not marked as merged; a remote diff is cut after 2 MiB. The connection between the running window and a remote
  server was not tried as a whole: each side is tested against the other's real messages.
- Last checks. lb_gui on its own `677 passed; 0 failed; 7 ignored`, clippy with `-D warnings` clean for the four crates.
  Later full workspace run on the shared tree: 1839 passed, 2 failed, and 22 cases of the conformance suite failed.
  `faults::a_failed_save_…` passed in three runs right after; `lb_web` `fuzz_against_lb_term` and the conformance cases
  fall in the terminal and web code other agents were changing then. A last lb_gui run had 676 passed, 1 failed:
  `a_missing_control_is_noticed`, which `proof` was rewriting. All need a run when the tree is quiet.
