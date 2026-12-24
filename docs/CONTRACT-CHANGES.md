# Contract changes

One line per change: `[area] what / why`.

What clients of versions up to 0.7.0 have to know is summed up in docs/contract-history.md.

## v0.8.0
- [web] New owner-only methods `share.hosts`, `share.host_add`, `share.host_remove`; `share.create` also answers `web_hosts`: https names of a reverse proxy the server accepts. lb-cli: `lb share host`.
- [web] lb-proto `KIND_SNAPSHOT_Z = 6`, `conn.binary {"deflate": true}`, `snapshot_z_b64` in `pane.attach`: compressed snapshots for slow links; clients that do not ask see no change.
- [web] lb-remote url.rs/client.rs, lb-cli conn.rs/connect.rs, lb-gui net: the token goes in `Authorization: Bearer` instead of `?token=`, because proxies log URLs. `url::with_token` is gone, `full()` and `bearer()` are new. Servers since 0.4 take both.
- [web] lb-server net.rs: two `Host`, `Origin`, `Authorization` or `Sec-WebSocket-Protocol` headers in one request get 400; a connection the server closed is read no more.
- [web] fuzz: `http_head` also checks `hosts::parse`.
- [fleet] New owner-only method `fleet.diff`: the review overlay needs an attempt's diff from a server on another machine.
- [fleet] `lb_common::worktree::patch` is the one place that makes a diff to show; `lb review` uses it too, so git's prefix settings no longer change it.
- [vt] The parser hook `RunHandler::ext(Ext)` and the state behind it are new in lb_term. Snapshots carry margins, protection, national sets and modes 42/45/69/1045; the exact part has three new fields at its end, so older snapshots still load.
- [vt] `Filter::reset_bytes` (lb-cli `attach/filter.rs`) also undoes margins, protection, reverse wraparound and national sets: `lb attach` passes them to the outer terminal.
- [vt] `fuzz/src/bin/lbfuzz.rs`: the new sequences are in the dictionary.
- [proof] lb-server fleet/mod.rs, fleet/sched.rs, server.rs, api.rs: how long an attempt worked and `uptime_s` are counted on a clock that nobody can set. / they were wrong by every change of the computer's clock.
- [proof] lb-cli plan.rs: a task's time limit counts from `Task.since`, which is not saved. / a clock set ahead "timed out" running tasks.
- [proof] lb-server server.rs: `save_scrollback` deletes the file again when the pane was closed meanwhile. / its text stayed on the disk.
- [proof] lb-common worktree/merge.rs: a pick that turns out empty is `Nothing`, also when git is too old for the trial merge. / Debian 12 has git 2.39.
- [proof] lb-server history.rs: the history thread has a 2 MiB stack. / unoptimized Linux builds overflowed 512 KiB in full-text search and aborted the server.
- [proof] lb-cli history.rs: `--here` and a relative `--cwd` go out as the shell's `$PWD` sees them. / nothing was found through a symlink.
- [proof] `lb_common::testdir::TestDir` (hidden from the docs): a folder for a test that deletes itself, also when the test fails. / every full run left about 60 folders.
- [proof] lb-gui goldens: `tests/goldens/<os>/means/` has the exact average colour of every 8 px square, compared as well; `Scene::omit` also counts rectangles and borders. / a missing faint fill passed. `LB_GOLDENS=update` writes both.
- [proof] lb-cli main.rs test `commands_in_the_docs_parse`: `lb` lines in shell blocks of the README, the skill and docs/ have to be valid. Write syntax with `[--x]`, `a|b` or `...`.
- [vt] docs/SECURITY.md: DECSLRM added to what DECRQSS answers (two numbers).

## v0.9.0
- [reach] lb-web `emu.rs`, `ext.rs`, `lib.rs`, new `emu/margins.rs` and `emu/rect.rs`: margins, protected cells and rectangles are drawn there. The top bit of `Cell.fg` is protection; `row()` takes it off. `app.js` `drawRow`/`color`/`Atlas` are unchanged.
- [reach] lb-term grapheme.rs, rect.rs: `.difference(..)` instead of `& !..` on cell flags. / bitflags' `!` drops the protection bit, so DECSED erased half of a protected flag or VS16 emoji.
- [reach] lb-term status.rs: a question answered and gone from the screen ends `waiting`, also when everything the agent prints comes within the 300 ms that count as echo. / such a pane said "waiting" with the old question until its next output.
- [reach] lb-cli mcp.rs: the `attention` tool leaves out `ask`. / it is the whole screen of every waiting pane; `capture` reads one.
- [reach] New method `attention.answer { target, ask, choice | text | enter }`; `attention.list` rows have `ask`. Share guests may call `attention.list` (their panes) and, as controllers, `attention.answer`; they get `pane.attention` for their panes.
- [reach] `share.host_add` takes `name[:port][/path]`. `GET /app` answers 307 to `/app/` (was the page), and links are `/app/#token=`: relative addresses in the page need the slash. lb-cli share.rs, open.rs and tests record.rs, remote.rs follow.
- [reach] lb-server conn.rs `Out::Ping`: browser pages are pinged; `presence.list` and `share.list` leave out the silent ones. Test only: `LADYBIRD_PAGE_PING_MS`.
- [daily] lb-server search.rs: `search.scrollback` takes `per_pane` and then also returns `counts`; every match has `span`. / find in all panes shows the newest of each pane, and marks the match. Additive.
- [daily] lb-server layout.rs `swap`, api.rs `pane.swap { target, direction }` → `{ moved, with? }`; tests in tests/server.rs and tests/history.rs. / there was no way to move a pane.
- [daily] lb-config defaults.rs: actions `pane.move.left|right|up|down`, `search.all`, `agents.next`. / mirrored in lb-gui `input/mod.rs`, `chrome/finder.rs`, i18n; docs/config.md generated again.
- [daily] lb-gui Cargo.toml: dev-dependency lb_server. / `app/drive.rs` drives the real `App` against a real server, without a window.
- [speed] New workspace member `bench/limits` (package `lb_limits`): the speed check, `cargo run --release -p lb_limits`. New dependency of lb_term: `regex-syntax`, which alacritty_terminal already links.
- [speed] lb-web: new `runs.rs`, called from `lib.rs` `feed` instead of `parser.advance`; `emu.rs` has `print_ascii_in_row`, `print_common`, `common_width` and `plain_printing`. / runs of ASCII and common wide chars skip the per-char path: WASM under Node, 0.8.0 to now, plain 64 to 243, colour 73 to 99, TUI 91 to 142, Unicode 71 to 77 MB/s. A new state in which printing is more than filling cells has to make `plain_printing` false (`ext.special` already does). @reach: `dist/` needs a rebuild after this; whoever finishes last runs `build.sh`.
- [speed] lb-term `vt/`: CAN and SUB drop an OSC or DCS (`Perform::cancel`, `RunHandler::dcs_cancel`), as xterm does. / it was carried out. The browser client still parses with upstream vte, which carries out a cancelled title or link.
- [core] `state.get` also returns `now`, the server's clock; `state.json` has `saved_by`; new folder `backups/` in the home. `fleet.*`: a merged entry has `tip`. Additive.
- [core] lb_common has `libc` as a dependency on Unix (already linked by all binaries); `clock` (time that nobody can set), `child::only_stdio`, `version`.
- [core] `lb` prints a second line under an error (`lb-cli/src/advice.rs`). A test there fails when a new message in lb-cli, lb-server, lb-remote or lb-common neither names the next step nor has an entry.
- [core] lb-term counting.rs `Extra::clears`, lib.rs `Terminal::times_cleared()`: how often the scrollback was cleared. / the server deletes the text of a cleared pane from `backups/` too. Additive; one addition per clear, nothing per byte.

## v1.0.0
- [agents] lb-term: new `question.rs` (what counts as a question; used by status.rs and by lb-server ask.rs). `StatusTracker::set_shell`, `questions()`, `on_prompt()`; `TermEvent::Prompt` (OSC 133 A). / the word lists missed 14 of 34 questions, and a fresh shell counted as working.
- [agents] lb-server ask.rs: `ask.cut` may be `"hidden"`, new `ask.begins` (line). Buttons in a row have no `choices`, `text` or `enter`. A frame that is not around the choices counts per agent. Clients that show `cut` as a warning need no change.
- [agents] `attention.since` and `status.since` count from the question on the screen, not from the first of several.
- [agents] lb-server history: columns `boot`, `up_ms` and table `boots`, added to an old database; an older server can still read and write it. `history.search` and `history.get` answer with `now` (ms). Additive.
- [agents] lb-cli: new `overview.rs`; `lb agent` alone is `lb agent ls`. JSON entries gain `waits_for`, `elapsed_s`, `attention`, `last_line`, `choices`; `lb agent pending` entries gain `missing`, and `prompt` is the whole question. New direct dependency `unicode-width` (already linked).
- [agents] lb-web `web/app.js`: texts for `cut: "hidden"` and for questions that can only be answered in the pane; two cases in `e2e/v9.mjs`. Only `dist/app.js.gz` was made again.
- [text] lb-term: `compose::text` (canonical composition), `Terminal::snapshot` ends with `OSC 7711 ; has=<letters>` when it had to leave state out; the exact part has two more fields at its end (tab stops, kept alternate screen). Older readers ignore both.
- [text] lb-server search.rs, tests/history.rs: `search.scrollback` compares composed text; `span` still points into the line as it was written. / decomposed Korean was not found by typing it.
- [text] bench/limits: new case `search unicode`.
- [text] lb-gui render/text.rs `raster_cluster`: marks that make one char with their base are drawn as that char. / decomposed Hangul was squeezed into jamo side by side.
- [text] lb-web `web/app.js`: image format 101 is a JPEG file; `__lb.cellImage` for the checks. `Cargo.toml`: `memchr` (already in Cargo.lock).
- [text] For @agents, open: `ask.id` changes once while the same question stands (3 of 3 runs, also on a build of 15:25 with `look_by`). ask.rs reads the new screen before the tracker has counted it, so `questions()` in the id is one behind at first. The browser then makes the card again and typed text can be lost.
- [agents] Closes the line above. `ask.id`: one id from the first `ask` until the question is answered or gone; a bell, output beside it, a redraw, another size, focus reports and arrow keys keep it (in a menu without numbers another marked row is another id: Enter would take it; so is another number in the text). After an answer or a key there is no `ask` until the program asks anew. / an id came 160 ms after the question and another one 350 ms later; a second tap under the new id answered the next question.
- [agents] `attention.list` rows: new `ask.wording` (equal for questions with the same words); instead of `ask` a waiting pane has `answered: true` or `drawing: true`. `ask.lines` joins the rows that the pane broke, so a line can be longer than the pane is wide. `pane.attention` also comes when only this has changed. `lb agent --json` entries have `answered` too. Additive.
- [agents] `attention.answer` waits for up to 1 s while the program prints; new `conflict` texts "has its answer already" and "is drawing something just now".
- [agents] Somebody types at the pane before the first look at its question: if only an echo follows, the question is `answered`; if more follows, it is offered 2 s after the key at the earliest, and its row says `drawing` until then.
- [agents] The same question keeps its `id` when older copies of it come back above it (a higher pane), or a redraw leaves rows of the last one there (a narrower one); neither offers an answered question again. If the program has drawn a question that has its answer once more, or something new stands above it, the next `ask` comes 2 s after the key, also when nothing more is printed; its row says `answered` until then, or `drawing` if the question was gone in the meantime. After the key of a `[y/n]` there is no Enter if the same line was printed once more by then. What a program prints while a question stands, or after its answer, is kept (64 to 128 KiB) and says where the question begins. Outside my row, small: lb-server pty.rs: `resize` shows `Attn::on_resize` the screen before it changes; `parse_turn` takes the time once it has the pane's lock, not before. / with a busy lock a half-drawn screen counted as settled up to 0.3 s too early
- [agents] Outside my row, a test only: `pty::tests::output_during_a_snapshot_comes_after_it` counts on until some output has come while a snapshot was made (60 s at most), not to a fixed number. / it failed in up to two of three runs on a busy computer; what it checks is unchanged
- [agents] lb-term: new `question::lines(&Terminal)`, `Question::last`; `MARKS` is public. `StatusTracker`: `questions()` (new in this release, see above) is gone again, `on_screen` is private; new `settle()`, `on_report()`, `on_resize()`. Which question stands is decided in lb-server `ask/standing.rs`, and which keys answer one in `ask/keys.rs`.
- [agents] Outside my row, small: lb-server pty.rs (`PaneInner.agent`, `set_agent`, `look_due`; `resize` tells the tracker), server.rs (`ticker` calls `attention::tick`, `publish` keeps a change that only `ask` has; `start_restored` drops the agent of a pane that gets a shell instead), api.rs and net.rs (input goes through `attention::on_input`).
- [agents] lb-web e2e: `LB_E2E_ONLY=v9:answer,stays` runs only these sections of v9.mjs. `freePort` is in cdp.mjs now, for all of them, and takes ports that the system does not give out by itself; `launch` says why Chrome did not start. / in one run of 7 another program had taken Chrome's port. `smoke.mjs` has its own `freePort` with the same weakness: there is no jsdom here to run it, so it is unchanged.
- [polish] lb-term search.rs: `Search::refresh(&Terminal, from)`: finds again only from a line on and keeps the matches above it. / the find count of the window follows new output. Additive.
- [polish] packaging/Info.plist.in: `LSEnvironment` with `MallocSpaceEfficient` and `LADYBIRD_MALLOC_SET`; lb-gui `main` removes both before anything else, so no child inherits them. / a quiet window with 20 panes needs 47 instead of 144 MiB. docs/ARCHITECTURE.md says so.
- [polish] lb-gui i18n: a text may have `[one|many]` after a `{n}`: the word goes with that count.
- [proof] lb-server ask.rs `answer`: the Enter after a choice is left out when the cursor has left the line of the question, or that line changed. / a program that takes `y` alone had asked the next thing by then, and got its default. The answer is still `{ pane }`. Test: tests/ask_race.rs.
- [proof] lb-cli agent.rs `watch`: `state.get` at every change of status, not once per pane. / agents started by hand in a known shell were never reported.
- [proof] lb-server backup.rs: a copy is made as `backups/.new-…`, the earlier one waits as `.old-…`; a start finishes or undoes what was interrupted. A `state.json` that cannot be read has no version, `state.json.prev` is asked instead.
- [proof] lb-server pty.rs `open`: six tries within 310 ms for a new terminal. / while several programs open terminals, macOS refuses one now and then with error -6, and the pane failed to start.
- [proof] lb-term status.rs `detect_agent`: `Python` counts as an interpreter (macOS framework builds).
- [proof] lb-gui chrome/fuzzy.rs, test `fast_enough` only: one of up to 8 measurements has to be below 500 ms, was the only one. / failed 5 of 16 times on a busy computer. The limit is the same.
- [proof] packaging/linux/make-tarball.sh: files belong to root:root, without macOS metadata. smoke-container.sh takes `--tarball FILE` and never pulls an image.
- [proof] lb-gui goldens: stored exactly, no `means/`; `Scene::omit` is `Scene::fault`; `compare_strips` instead of `compare_means`. / one pixel moves and colours a few levels off went unnoticed. `LB_GOLDENS=update` works as before.
- [proof] lb-server tests: `Server::start_bin` starts the `ladybirdd` of another version; fixture `full-0.9.0`.
- [proof] fuzz/src/redteam.rs `attach_filter`: `TermEvent::Prompt` may pass the filter of an attached terminal, like the other marks of OSC 133. / agents' new event made `corpus_replays_clean` fail.
- [proof] lb-server tests/server.rs `urandom_flood_is_bounded_and_isolated`: fails when the flood stands still for 30 s, not after 180 s in all. / a busy computer needs longer. The limits for memory and for the probe are the same.
- [proof] lb-gui term/predict_ssh_tests.rs: a failed login shows sshd's log. / "Disconnected" alone did not say why.
- [proof] lb-remote testing/openssh.rs: finds what sshd runs with `pgrep` instead of `ps`, and says when it cannot. / macOS starts no setuid program in a sandbox, so in the gate `kill_connections` ended nothing and three tests failed.
- [proof] lb-web build.sh: writes `dist/SOURCES` (hashes of the sources and of what came out, versions of the crates); `--check` compares and builds nothing. / nothing noticed a change in `crates/lb-web` that never got into `ladybirdd`. The ten `.gz` files are the same bytes.
- [proof] packaging/linux/smoke-container.sh: `docker run --init`. / its container went on after the script was stopped.
- [proof] lb-web e2e/e2e.mjs, scripts/web-e2e.sh: homes, Chrome's profiles and its temporary files are in one folder, which goes at the end (in the temp folder, or in `/tmp` if that has a long name); screenshots go to `$LB_E2E_OUT` (default as before). The programs come from `$CARGO_TARGET_DIR`, the second argument of e2e.mjs is their folder. An error that nobody catches stops the suite with a `FAIL` line, and Chrome and the servers with it. / a socket's path has at most 103 characters, so the suite could not start in a longer checkout; every run left 30 MB of profiles.
- [proof] lb-cli tests/agents.rs: the tests of `lb agent watch` wait until it listens, not 300 ms. / macOS takes 0.35 to 0.9 s for the first start of a new `lb`.
- [proof] lb-common testdir.rs: new `short_root()` (`/tmp`, or `$LB_TEST_TMP`) and `remove()` (tries for a second). The test helpers of lb-cli, lb-server, lb-gui and lb-remote use them; lb-remote has lb-common as a dev-dependency. / a shell that was still writing its history made the only try to delete a server's folder fail, and a gate that was stopped left all of them in `/tmp`. Use `short_root()` for new folders with sockets in them.
- [proof] New scripts/gate.sh, the check before a release (packaging/README.md). What it refuses, among other things: a test that skips itself; an existing test with a new `#[ignore]`; a file among the sources that git ignores, as every `*.log`; a `crates/lb-web/dist` that was not made from the sources (run `crates/lb-web/build.sh`); a new version in Cargo.toml without the Cargo.lock for it.
- [proof] New scripts/sweep-builds.sh: removes builds of our own crates from `target/debug` and `target/release` that are older than 3 hours. The gate runs it. It does nothing while somebody builds, or runs tests out of these folders.
- [proof] scripts/gen-man.sh: takes no `lb` that is older than the sources, and looks into `$CARGO_TARGET_DIR` first. make-tarball.sh: new `HOST_LB`. bundle-macos.sh: packs from `$CARGO_TARGET_DIR/release` if that is set. / a cross-built archive could get the man pages and completions of an older `lb`; with `CARGO_TARGET_DIR` the app was packed from another folder than the one built into.
- [text] lb-server conn.rs: with `conn.flow` the server keeps no more in flight, and holds no more, than a client takes in about a second by its acks (64 KiB up to the window granted; 64 KiB to 4 MiB). A resync snapshot waits until at most half the window is in flight. / ctrl+c out of a flood took up to 55 s to be seen at 100 KB/s. A client that acks as before needs no change; one that takes 4 MiB a second keeps window and hold.
- [text] `conn.flow {lines?}`, `pane.attach {lines?, bytes?}`: how much history a snapshot has at most. `has=` in the snapshot gains `h`: older lines were left out. Additive; without them snapshots are complete as before.
- [text] lb-server pty.rs `PaneRt::attach(conn, most, answer)`, `resync`, net.rs `start_resyncs`, api.rs `pane.attach`: snapshots are made on blocking threads and compressed without the `feed` lock. / the I/O loop and the runtime waited for them.
- [text] lb-server server.rs `ticker`: 20 ms between two rounds, and a pane that is locked is looked at on a blocking thread. / a flood kept one of the two runtime threads for up to 10 s; keys, acks and other connections waited for it.
- [text] lb-server tests: `flow_control_bounds_unacked_pane` counts snapshots too: after a second without acks one comes first. New: tests/slow_link.rs.
- [text] lb-term `Terminal::snapshot_last(lines)`, `primary_history()`; lb-web `WebTerm::lacks_older()`. Additive.
- [text] lb-cli attach.rs (`lb attach`, `lb ssh`): flow control, and a resync snapshot replaces the screen. / it ignored them: after a flood the screen was wrong and showed no prompt. New dev-dependency lb_term, tests/attach.rs.
- [text] lb-web e2e: `LB_E2E_ONLY=v8:link`, and `v8:flood` with `LB_E2E_TIMES`.
- [move] `session.import` takes `into` (id or name of a session): the tabs are added to it, and what it shows stays. Additive. / a second import could only make a second session.
- [move] lb-server tree.rs: the scrollback of a session document is decoded before the model is touched. / a document refused halfway left panes without a session.
- [move] lb-cli: new herdr.rs and import.rs (`lb import herdr`). `init::Prompter` and `tree::read_capped` are `pub(crate)` for it.
- [move] A pane made by it has `lineage.origin` `herdr` (`herdr/NAME` for a named session of herdr) and `lineage.parent` `w1:p1 claude 0d6b1c9e2f11`: the pane there, its agent, the end of the conversation's id. A second import recognises it by that.
- [move] lb-config: recipe `herdr-keys`. It is the only recipe that binds keys by itself.

## v1.1.0
- [talk] lb-server server.rs, procinfo.rs, lb-term status.rs: `pane.agent` follows the foreground of a shell from the start of a command on, also when the agent is a child of the foreground's leader, and is null again when it has ended. / it was only looked at when a command started, which is before there is a program.
- [talk] An agent that goes quiet for the first time without having been given anything (no words in its command line, no key since) is `done` without `attention.unread`. / nothing has finished.
- [talk] A command whose exit code says that it was stopped (145 to 150) leaves `idle` without `finished` and `unread`. / ctrl+z is no failure.
- [talk] `lb_common::standins` (hidden from the docs): a home in whose shells `claude` and `codex` are stand-ins, for tests that type these names. / a login shell puts the system's folders first, and the real program would start.
