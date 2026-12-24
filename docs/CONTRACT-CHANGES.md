# Contract changes

One line per change: `[agent] what / why`.

Entries up to v0.7.0 are merged history, archived in docs/contract-history.md (read it only for background).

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
