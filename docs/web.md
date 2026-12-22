# Web client

Open a Ladybird session from any browser, a phone included. `ladybirdd` serves a small client at
`/app`. It has no dependencies and loads nothing from other sites. It holds no secret: the
token comes from the link you open.

```sh
lb share create --pane agent --expires 1h --web        # a controller link
lb share create --session main --read-only --web       # a viewer link
```

```
share 3fa2c1d0: controller, pane p3, expires in 1h
token lbs_…
connect: lb --server wss://my-mac.local:7711 --fingerprint sha256:… --token lbs_… attach <pane>
browser: https://my-mac.local:7711/app#token=lbs_…
```

Send the `browser:` link. To open your own sessions with the owner token, use
`http://127.0.0.1:<port>/app#token=<token from server.json>`, or paste that token into the
form `/app` shows when the link has none.

## What it does

- **Panes.** It shows the tab's split layout as the desktop app has it, read-only. On a
  screen narrower than 640 px it shows one pane at a time and adds chips to switch panes. A
  zoomed pane fills the view.
- **Tabs and sessions.** Tab pills carry the same status dots as the desktop app (working,
  waiting, done, failed). When more than one session is shared, a session picker appears.
  Switching tabs here is local: it never moves the owner's GUI.
- **Typing** (owner and controller). The keyboard, Korean and other IME composition, paste and
  copy all work:
  - Pastes are bracketed when the program asked for it, with ESC stripped so pasted text can't
    end the bracket early.
  - Copy is cmd+c on macOS or ctrl+shift+c elsewhere, or the Copy button. With no selection it
    copies the visible screen.
  - On touch screens a key row adds esc, tab, a sticky ctrl, arrows, `|`, `~` and `/`.
- **Scrolling.** The wheel or a touch drag scrolls 5,000 lines of local history. On the
  alternate screen (vim, less) it sends arrow keys instead, as terminals do.
- **Size.** A pane is drawn at the server's columns and rows, in a font scaled to fit (8–13 px).
  Below 8 px the pane scrolls. Guests never resize: the owner's layout wins. The owner gets a
  **Fit** button that resizes the visible panes to the browser window. The desktop app resizes
  them back when it next lays them out.
- **Theme.** The owner sees the configured theme (`config.get` + `themes.list`). Guests see
  Ladybird Night or Day, following the browser's light or dark setting.
- **Presence.** The client reports the name `web` (`localStorage["lb.name"]` overrides it).
  The desktop app shows it like any other client.
- **Reconnecting.** A dropped connection retries with backoff (0.5 s to 10 s) and re-attaches
  from fresh snapshots. Three failed connects in a row show the token form: the token is
  wrong, expired or revoked.

## Roles

| | owner token | controller share | viewer share |
|---|---|---|---|
| see panes in scope | all | yes | yes |
| type, paste | yes | into shared panes | no (no input box, no key row) |
| resize panes (Fit) | yes | no | no |
| theme from config | yes | built-in | built-in |

The server enforces these rules (`share.rs`). The UI only hides what a role can't do.

## Security

- **The token never reaches a URL.** It travels in the link's fragment (`#token=…`), and
  browsers don't send fragments to servers. The client reads it, moves it to
  `sessionStorage` for reloads in that tab, and removes it from the address bar with
  `history.replaceState`. A browser can't set headers on a WebSocket, so the token goes in
  the `Sec-WebSocket-Protocol` header: `ladybird, lb.token.<token>`. The server answers
  `Sec-WebSocket-Protocol: ladybird` and never echoes the token. Nothing logs request heads.
- **Same origin only.** `/ws` still refuses every `Origin` except one: the listener's own,
  built as exactly `http(s)://<Host>`, with the scheme matching the connection (TLS or
  not). A page on another site sends its own origin and gets 403 before the token is
  checked. DNS rebinding is stopped before that: on a loopback listener a `Host` other than
  localhost or 127.0.0.1 gets 403 on every path, `/app` included (`net::host_allowed`,
  unchanged). `LADYBIRD_WS_ORIGINS` still adds exact extra origins.
- **CSP.** Every `/app` response sends:
  `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self';
  manifest-src 'self'; connect-src 'self' ws(s)://<host>; base-uri 'none'; form-action 'none';
  frame-ancestors 'none'`.
  - It also sends `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
    `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy: same-origin`,
    `Cross-Origin-Resource-Policy: same-origin` and a restrictive `Permissions-Policy`.
  - The page has no inline script or style. Theme colours are set through the CSSOM, which CSP
    allows.
  - The `Host` value echoed into the CSP is checked first (letters, digits, `.-:[]` only).
- **TLS.** When TLS is on, a plain-HTTP request for `/app` from the network gets a 308 to
  `https://`, and only for the fixed asset paths. The server's certificate is self-signed, so
  the browser warns once. Before you accept, compare its SHA-256 fingerprint with
  `lb server status`. Browsers can't pin a fingerprint the way `lb --fingerprint` does.
- **Served files.** The server serves a fixed list of seven embedded files. It never opens a
  file from disk for `/app`, so no path can traverse anywhere.
- **Turning it off.** `LADYBIRD_WEB=0` makes `/app` a 404 and drops the same-origin exception.
  Building with `--no-default-features` (no `web` feature) leaves the client out entirely.

## How it is built

- `crates/lb-web` is Rust compiled to WebAssembly with wasm-bindgen. It is the terminal core:
  - The parser is `vte::ansi`, the same one lb_term uses.
  - A grid with scrollback, the emoji grapheme rules from `lb-term/src/grapheme.rs`, row damage
    tracking, and key and paste encoding.
  - lb_term itself can't be compiled to WASM: alacritty_terminal 0.26 depends on `polling`
    unconditionally and has no `tty` module for `wasm32-unknown-unknown`. Building it would
    mean forking alacritty_terminal. So `src/emu.rs` re-implements the grid with alacritty's
    behaviour, bug for bug where it shows (ED 2's scroll count, WRAPLINE moving with DCH). It
    also carries lb_term's xterm fixes from `lb-term/src/xterm.rs`:
    - CUU/CUD/CNL/CPL stop at the margins, and CHA/HPA move the column only;
    - DECOM is saved and restored with DECSC/DECRC and 1049, and a DECOM reset homes the cursor;
    - 47/1047/1048, DECCOLM ignored, and a DECAWM reset drops a pending wrap;
    - HT with a pending wrap, CBT to column 1, DECST8C;
    - EL drops a pending wrap, ED 1 clears every row above, DCH is clamped to the cursor;
    - wide chars cut by an edit are blanked (split before, repair after);
    - IL/DL move to column 1, DECALN resets the margins, SGR 21 is a double underline.
  - The oracle test (below) keeps the two from drifting: change lb_term's grid and it fails
    with a minimal reproducer. The kitty keyboard stack (`CSI = u`, `>u`, `<u`) changes how
    keys are encoded, not the grid, and the browser sends legacy xterm keys (see Limits).
- `crates/lb-web/web/` holds the client by hand: `app.js` (about 1,050 lines, no framework),
  `app.css` and `index.html`. It draws each pane on a Canvas2D through a monospace **glyph
  atlas**:
  - One 2048² atlas per font size and DPR, keyed by text, style and colour.
  - **Damage-only redraws**: each animation frame redraws only the rows the WASM grid marks
    dirty, plus the old and new cursor rows. A synchronized update (DEC 2026) is held for up to
    150 ms.
  - Box-drawing and block characters are drawn as shapes, so lines join across cells whatever
    the font.
- `crates/lb-web/build.sh` builds the wasm (release, `opt-level = "s"`), runs `wasm-bindgen
  --target web`, and gzips everything into `crates/lb-web/dist/*.gz`. `ladybirdd` embeds that
  output with `include_bytes!` (`lb-server/src/web.rs`, cargo feature `web`, on by default).
  - Responses go out gzipped, and are inflated for the rare client that refuses gzip.
  - After changing `crates/lb-web`, re-run `build.sh` and commit `dist/`.
  - Needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` 0.2.129, the version
    pinned in `Cargo.toml`.

### Size

Measured from `build.sh`, gzip -9 (total budget 1.5 MB):

| file | raw | gzipped |
|---|---:|---:|
| lb_web_bg.wasm | 164,071 B | 54,489 B |
| lb_web.js (wasm-bindgen glue) | 16,399 B | 3,993 B |
| app.js | 40,824 B | 13,723 B |
| app.css + index.html + icon.svg + manifest.json | 8,008 B | 2,866 B |
| **total** | 229,302 B | **75,071 B** |

That is about 5 % of the budget. wasm-opt was not available, so it was not run; `build.sh`
runs it when it is installed.

## Tests

```sh
cargo test -p lb_web                                  # native: unit + oracle vs lb_term
LB_WEB_FUZZ=20000 cargo test --release -p lb_web --test oracle fuzz   # longer fuzz

# WASM under Node (wasm-bindgen-test):
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
  cargo test -p lb_web --target wasm32-unknown-unknown --test node

cargo test -p lb_server --test web                    # /app assets, CSP, origin, subprotocol
cargo test -p lb_server --lib web::                   # web.rs unit tests

# Headless browser end-to-end (chrome-headless-shell: no window, muted):
cd some/scratch/dir && npm i puppeteer-core @puppeteer/browsers
npx @puppeteer/browsers install chrome-headless-shell@stable --path ./browsers
cp <repo>/crates/lb-web/e2e/e2e.mjs . && node e2e.mjs ./browsers/.../chrome-headless-shell <repo> .
```

- `tests/oracle.rs` feeds the same bytes to lb_term and to lb-web's grid and compares every
  viewport cell (character, colours, flags), the cursor and all of history. It also replays
  lb_term's `snapshot()` (what `pane.attach` sends) into a fresh grid. Its fuzz test runs 300
  random cases by default. Its token set includes every sequence the xterm fixes touch;
  200,000 cases passed.
- `e2e.mjs` starts a private `ladybirdd` in a temp `LADYBIRD_HOME` and drives
  `chrome-headless-shell`, the headless-only build, with `--mute-audio`. It checks:
  - the `--web` link, that the token leaves the address bar and never appears in a request URL;
  - rendering, typing, Hangul IME composition (CDP `Input.imeSetComposition`), paste;
  - viewer read-only, tabs and splits, owner Fit plus re-attach;
  - https/wss with `--tls`, no CSP violations, and the token form for a bad token.

## Limits

- Mouse reporting to programs (clicks in htop or vim) is not sent. The wheel scrolls instead.
- Sixel, kitty and iTerm2 images are not drawn. Hyperlinks (OSC 8) are not clickable.
- DECSTR (`CSI ! p`), LNM (`CSI 20 h`) and single shifts (SS2/SS3) differ from lb_term until
  the next snapshot. lb_term uses a forked parser for these; lb-web uses upstream `vte`.
- The kitty keyboard protocol is not encoded. Keys use the legacy xterm encoding.
- OSC 52 clipboard writes from programs are ignored in the browser, on purpose.
- A self-signed certificate means a browser warning. A reverse proxy with a real certificate
  (`tailscale serve`) is not supported yet: the loopback Host check refuses the proxied
  name.
