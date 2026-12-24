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
