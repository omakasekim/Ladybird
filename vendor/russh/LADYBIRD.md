# Why russh is vendored

This is russh 0.66.2 from crates.io (Apache-2.0, https://github.com/warp-tech/russh), without
its tests, examples and benches, plus one change for clients. The published crate has no licence
file, so `LICENSE-APACHE` is the text its `license` field names. The change is marked
`(ladybird)` in the source, and `ladybird.patch` is the exact difference: applied to the published
0.66.2 it gives this `src/` (checked for v0.7.0). `Cargo.toml` at the workspace root selects this
copy with `[patch.crates-io]`.

## The problem

Upstream gives a channel's receive window back to the peer as soon as data arrives, and then
waits, inside the session's only event loop, until the channel's reader has room (100 messages).
Against a real `sshd` that has two effects:

- a reader that pauses (a browser download through `-L`) stops the whole session, panes included;
- a peer that reads and writes at the same time (`rsync`, HTTP/2, an echo) deadlocks it: the loop
  waits for the reader, the reader waits for its peer, and the peer waits for data that only the
  loop can send.

`lb_remote`'s `openssh_tests::local_and_remote_forwards` and
`a_stalled_forward_does_not_stall_the_session` fail without the change.

## The change

The window is given back when the reader takes the data out of its queue, in steps of a quarter
window (RFC 4254 section 5.2; OpenSSH does the same). So a slow reader holds back its own channel
only, and what a channel can queue is bounded by its window. `ladybird`'s client also sets
`channel_buffer_size` high enough that the window is the limit that counts.

- `channels/mod.rs`: `ReceiveCredit` counts what the reader took (or dropped unread);
- `client/mod.rs`: `deliver` charges arriving data to the window, `return_consumed_windows` gives
  it back, woken by `window_wake`;
- `session.rs`: `use_window` and `return_window`;
- `client/encrypted.rs`: `CHANNEL_DATA` and `CHANNEL_EXTENDED_DATA` go through `deliver`.
  `Handler::adjust_window` is no longer called (it could not change the window before either).

Reading goes through `Channel`'s own `poll_wait` and `close`, which is why `channels/io/rx.rs` and
the way `server/session.rs` makes one differ too. Servers behave as before (ours exists only in tests).

## Updating

Copy the new release's `src/` and `Cargo.toml` (drop `[[example]]`, `[[test]]`, `[[bench]]` and
`dev-dependencies`), apply `ladybird.patch`, and run `cargo test -p lb_remote --all-features`. If
upstream returns windows on consumption by then, delete this directory and the `[patch]` entry
instead.

`cargo audit` and `cargo deny` match advisories to crates.io packages, so they may not report one
for this copy: check https://rustsec.org/packages/russh.html, or `crates/russh` in a local copy of the
advisory database, by hand at every release.

| Checked for | Database of | Result |
|---|---|---|
| v0.7.0 | 2026-12-22 (29d9e4e8) | 0.66.2 is not affected: all seven `russh` advisories are fixed in 0.65.0 or earlier (RUSTSEC-2024-0450, RUSTSEC-2026-0154, -0492, -0493, -0494, -0495, -0496) |
