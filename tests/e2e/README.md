# Ladybird E2E Tests

End-to-end test suite driving `ladybirdd` through `lb` against the contract in
`docs/ARCHITECTURE.md` (including Addendum 1).

## Requirements

- `/bin/bash` (compatible with macOS bash 3.2)
- `jq`
- Rust toolchain (unless running with `--no-build`)

## Usage

```bash
# Build debug binaries (lb_server, lb_cli) and run all tests
./tests/e2e/run.sh

# Build release binaries and run all tests
./tests/e2e/run.sh --release

# Skip cargo build (use already-built binaries)
./tests/e2e/run.sh --no-build

# Run only tests whose name contains a pattern
./tests/e2e/run.sh --no-build -k blocks
```

## Safety

- Creates a short temporary `LADYBIRD_HOME` via `mktemp -d /tmp/lbe2e.XXXXXX` so
  Unix socket paths stay under 100 bytes.
- Never touches `~/.ladybird`.
- Registers an `EXIT` trap that stops any `ladybirdd` pid from `server.json`
  plus any background or agent pids spawned by the script, then removes the
  temporary `LADYBIRD_HOME`.

## Tests

1. `sessions` - `lb new`, `lb ls --json`, `lb rename`, `lb kill-session`.
2. `splits` - `lb split` right and below, verifies 3-pane split layout, `lb close`.
3. `run_wait_capture` - `lb run`, `lb wait` exit code propagation (`exit 3`,
   `--wait` with `true`), `lb capture -b`, and `--timeout 0.5` exiting `124`.
4. `send` - sends `ping\n` to a reader pane and polls capture for `got:ping`.
5. `labels` - sets a pane label, targets by label, clears label, confirms old
   label no longer resolves.
6. `status_protocol` - verifies OSC 7711 `status=waiting;reason=need-input`
   (`source=protocol`) and `lb status` override to `working --reason x`.
7. `notify` - streams `lb events --kind notify --json`, triggers `lb notify T B`,
   confirms event arrives.
8. `upload` - uploads a 1 MB file and a 9 MB file (chunked path), verifies paths
   under `$LADYBIRD_HOME/uploads` and byte equality via `cmp`.
9. `blocks` - tests OSC 133 shell integration in both `zsh -i` and `bash -i`,
   `lb blocks --json`, `lb capture --last-block`, and `lb diff`.
10. `big_paste` - pipes 50 MB of `/dev/urandom` (including NUL bytes) via
    `lb send pane -` into a `stty raw -echo` pane, checks size and byte
    equality, and prints server RSS before/after.
11. `huge_output` - runs `head -c 209715200 /dev/urandom` (200 MB), samples
    server RSS every 0.5 s, asserts max RSS < 512 MiB.
12. `restart_restore` - records state snapshot, `lb kill-server`, restarts,
    verifies matching state and preserved scrollback (`persist-me`).
13. `kill9_restore` - runs two `fixtures/fake-agent.sh` panes in splits, sends
    `kill -9` to `ladybirdd`, restarts, verifies labels, layout, non-null pids,
    and growing output.
14. `lua` - copies `fixtures/init.lua`, runs `lb reload`, invokes
    `action.run` for `e2e.hello`, and runs `lb do fixtures/script.lua` expecting `42`.
15. `attach` - `lb attach` through `script(1)`'s pty: snapshot replay, typed input reaches the
    pane, ctrl+\ detaches.
16. `remote` - the same commands over `--server ws://127.0.0.1:PORT` with the token; a wrong
    token is refused.
17. `kill_server` - runs `lb kill-server` and asserts `lb server status` exits `3`.

The GUI is not driven here; GUI checks (screenshots via `screencapture`) live with the GUI agents.
