# Web client

Open a Ladybird session from any browser, a phone included. `ladybirdd` serves a small client at
`/app`. It has no dependencies and loads nothing from other sites. It holds no secret: the
token comes from the link you open.

```sh
lb share create --pane agent --expires 1h --web        # a controller link
lb share create --session main --read-only --web       # a viewer link
```

```
share 3fa2c1d0: controller, pane p3, expires in 60m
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
- **Mouse.** Programs that turn on mouse reporting (htop, vim with `mouse=a`, tmux) get clicks,
  drags, motion and the wheel, encoded exactly as `lb_term::input` does it: X10/normal
  (1000/1002/1003), SGR (1006) and SGR-pixels (1016, pixel positions in the server's cell
  size). Shift+click and shift+drag stay local (selection), as in xterm. Right-click goes to
  the program while it tracks the mouse. On a touch screen a tap is a click and a drag sends
  wheel events.
- **Scrolling.** The wheel or a touch drag scrolls 5,000 lines of local history. A program that
  tracks the mouse gets wheel events (buttons 64/65, 66/67 for horizontal) instead. On the
  alternate screen without mouse reporting (vim, less) it sends arrow keys, as terminals do
  (DEC 1007).
- **Images.** Kitty graphics, sixel and iTerm2 inline images are drawn on the canvas, scaled to
  the cells the server's terminal gave them, under the text for `z < 0`. See "Images" below.
- **Phones and tablets.**
  - A compact key row above the soft keyboard: esc, tab, sticky ctrl and alt, arrows, `|`,
    `~` and `/`. The eleven keys shrink to fit a 360 px wide phone. The tab bar scrolls
    sideways and keeps the current tab in view. Sticky alt sends ESC first (xterm's metaSendsEscape); ctrl and alt combine.
  - IME: Hangul, kana and Han compose in an overlay at the cursor and are sent once committed
    (a Korean IME's Enter commits the syllable and is sent too). Latin words that a touch
    keyboard composes (Gboard, SwiftKey) are sent as they are typed: when the keyboard corrects
    a word, the changed tail is erased with DEL and typed again.
  - Pinch to zoom the font (also ctrl+wheel, which is a trackpad pinch, and A-/A+ in the ⋯
    menu). The zoom is remembered on the device. When the owner has Fit on, the zoom sets
    how many columns fit.
  - The page follows the visual viewport, so the key row sits right on top of the keyboard on
    iOS too, and keeps clear of the notch and the home indicator (safe-area insets).
- **Install (PWA).** The client is an installable app: a manifest (PNG and SVG icons,
  standalone display) and a service worker that keeps an offline app shell. Chrome and Edge
  offer Install (also in the ⋯ menu); on iOS use Share, Add to Home Screen. A home-screen app
  starts without a link, so the token form and the ⋯ menu offer **Remember on this device**
  (off by default; see Security).
- **Size.** A pane is drawn at the server's columns and rows, in a font scaled to fit (8–13 px).
  Below 8 px the pane scrolls. Guests never resize: the owner's layout wins. The owner gets a
  **Fit** button that resizes the visible panes to the browser window. The desktop app resizes
  them back when it next lays them out.
- **Theme.** The owner sees the configured theme (`config.get` + `themes.list`). Guests see
  Ladybird Night or Day, following the browser's light or dark setting.
- **Presence.** The client reports the name `web` (`localStorage["lb.name"]` overrides it).
  The desktop app shows it like any other client.
- **Reconnecting.** A dropped connection retries with exponential backoff (0.5 s doubling to
  15 s, with jitter) and shows a **Reconnecting in N s** pill; a click on it, the browser coming
  back online, or the tab becoming visible again retries at once. Every pane re-attaches from
  a fresh snapshot. The client tells an unreachable server (it keeps retrying for good) from a
  refused token: after a failed connect it requests `/app/ping`; only when the server answers
  do three failures in a row show the token form (wrong, expired or revoked token).
- **Program clipboard writes (OSC 52).** Owner only, and only by the user's choice: see
  Security.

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
- **Program clipboard writes (OSC 52).** A program in a pane can ask to set the clipboard. The
  server sends that `clipboard` event to owner connections only; share guests (controllers
  and viewers) never receive it (`share::scoped_event`), and the client does not even
  subscribe to it unless it is the owner. In the owner's browser it reaches the system
  clipboard only:
  - after a prompt ("A program wants to copy N characters", a text-only preview, **Copy**,
    **Always this session**, **Ignore**), which is the default; or
  - without a prompt when the owner chose **Allow** in the ⋯ menu (stored on that device) or
    **Always this session** (that tab only, `sessionStorage`).
  **Block** drops them. Writes over 1 MiB were already dropped by the server.
- **Remembered tokens.** **Remember on this device** stores the token in `localStorage` for the
  installed app. It is off by default, can be turned off in the ⋯ menu, and is forgotten
  when the server refuses the token. A share token still expires and can be revoked as usual;
  anyone with the device's browser profile can use it until then.
- **Service worker.** It caches exactly the static shell files (`index.html`, `app.js`,
  `app.css`, `lb_web.js`, the wasm, the icons and the manifest), network first, so a new
  `ladybirdd` is picked up at once. Terminal data never touches it: the WebSocket is not a
  fetch, and every other request passes through uncached. Request URLs never carry the token
  (it lives in the fragment), so nothing secret is stored. It needs a secure context (https, or
  localhost/127.0.0.1). A `/app#token=` link loads `/app`, just outside the worker's `/app/`
  scope; the client moves the address to `/app/`, so the worker controls the page from the
  next load on (an installed app starts at `/app/` and is controlled at once).
- **Same origin only.** `/ws` still refuses every `Origin` except one: the listener's own,
  built as exactly `http(s)://<Host>`, with the scheme matching the connection (TLS or
  not). A page on another site sends its own origin and gets 403 before the token is
  checked. DNS rebinding is stopped before that: on a loopback listener a `Host` other than
  localhost or 127.0.0.1 gets 403 on every path, `/app` included (`net::host_allowed`,
  unchanged). `LADYBIRD_WS_ORIGINS` still adds exact extra origins.
- **CSP.** Every `/app` response sends:
  `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self';
  manifest-src 'self'; worker-src 'self'; connect-src 'self' ws(s)://<host>; base-uri 'none';
  form-action 'none'; frame-ancestors 'none'`. Images from programs are decoded from bytes
  (`createImageBitmap` on a Blob), never loaded from a URL.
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
- **Served files.** The server serves a fixed list of ten embedded files. It never opens a
  file from disk for `/app`, so no path can traverse anywhere.
- **Turning it off.** `LADYBIRD_WEB=0` makes `/app` a 404 and drops the same-origin exception.
  Building with `--no-default-features` (no `web` feature) leaves the client out entirely.

## How it is built

- `crates/lb-web` is Rust compiled to WebAssembly with wasm-bindgen. It is the terminal core:
  - The parser is `vte::ansi`, the same one lb_term uses.
  - A grid with scrollback, the emoji grapheme rules of `lb-term/src/emoji.rs` (the same file, included with `#[path]`), row damage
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
- **Images** (`src/gfx.rs`). The WASM grid runs the kitty graphics protocol itself, mirrored
  from `lb-term/src/graphics/{mod,kitty}.rs`: transmit, place, delete (every `d=` kind),
  placement ids, image numbers, chunking, `C=1`, the cursor after a placement, scrolling into
  history, ED 2, the alternate screen and RIS, relative placements (`P=`/`Q=`/`H=`/`V=`: depth
  and cycle checks, children moving with a replaced parent and going with a deleted one). So
  an image lands where lb_term puts it, and the text after it too. `vte` ignores APC strings, so a small tap in `WebTerm::feed` finds them
  and runs each command when the parser has caught up to its end.
  - Images are measured in the server terminal's cell size (`cell_px` in the `pane.attach`
    result; 8x16 until a desktop app has set its own).
  - The pixels are never decoded in WASM (its memory only grows). The transmitted bytes go to
    JavaScript once: PNG through `createImageBitmap`, raw RGB/RGBA through `ImageData`, zlib
    (`o=z`) through `DecompressionStream`, stopped at the image's own size (no deflate bomb).
    Only the PNG header is read in Rust, for the size and the caps.
  - Animations (kitty `a=f`/`a=a`) are not played in the browser: it shows the frame lb_term
    says is current. Whole replacing frames (`a=f,X=1` at full size, or opaque RGB), which is
    how lb_term's snapshot sends every frame, are kept in WASM, and `a=a,c=` switches between
    them. Any other frame edit (partial, blended, `r=` edits, `a=c` composition), or a frame
    that comes after the root frame's bytes already went to the browser, asks for a snapshot.
  - Sixel and iTerm2 images are not decoded in the browser. The tap flags them (and the kitty
    frame edits above and zlib'd PNG), and the client re-attaches the pane at most every 0.6 s. lb_term's snapshot carries every
    image as a kitty transmission (PNG, or the server's decoded RGBA zlib'd) with `C=1`
    placements at their rows. So the server decodes, and the browser only ever sees kitty.
  - The caps are lb_term's (10,000 px a side, 64 MiB decoded per image, 160 MiB per pane,
    1,000 images, 4,096 placements, 96 MiB transmitted, 64 MiB per APC). Decoded bitmaps are
    shared across panes by content hash and capped at 96 MiB on touch devices and 256 MiB
    elsewhere, least recently drawn first; an evicted one is decoded again when it comes back
    into view.
- `crates/lb-web/web/` holds the client by hand: `app.js` (about 1,600 lines, no framework),
  `app.css`, `index.html`, `sw.js` (the service worker) and the manifest and icons. It draws each pane on a Canvas2D through a monospace **glyph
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

Measured from `build.sh`, gzip -9. The budget is 250 KB (256,000 B) gzipped for every file
`/app` serves; `build.sh` fails above it.

| file | raw | gzipped |
|---|---:|---:|
| lb_web_bg.wasm | 235,158 B | 75,451 B |
| lb_web.js (wasm-bindgen glue) | 19,975 B | 4,803 B |
| app.js | 64,798 B | 21,703 B |
| app.css + index.html | 11,179 B | 3,597 B |
| sw.js + manifest.json + icon.svg | 2,704 B | 1,372 B |
| icon-192.png + icon-512.png | 7,389 B | 6,196 B |
| **total** | 341,203 B | **113,122 B** |

That is 44 % of the budget (v0.4.0: 75,071 B). The wasm grew by the kitty mirror and the mouse
encoder. wasm-opt was not available, so it was not run; `build.sh` runs it when it is
installed. `build.sh` remaps the checkout and home directory out of the wasm's panic strings
(no `/Users/…` path ships).

## Tests

```sh
cargo test -p lb_web                                  # native: unit + oracles vs lb_term
LB_WEB_FUZZ=20000 cargo test --release -p lb_web --test oracle fuzz   # longer fuzz

# WASM under Node (wasm-bindgen-test):
CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner \
  cargo test -p lb_web --target wasm32-unknown-unknown --test node

cargo test -p lb_server --test web                    # /app assets, CSP, origin, subprotocol
cargo test -p lb_server --lib web::                   # web.rs unit tests

# Real-browser end-to-end against a private ladybirdd (headless Chrome, no window, muted):
scripts/web-e2e.sh                 # builds ladybirdd + lb first; --skip-build to reuse them
LB_E2E_ONLY=v6 scripts/web-e2e.sh  # only the v0.6 checks

# Browserless smoke test: the real client on jsdom in Node against a private ladybirdd.
JSDOM=<some node_modules>/jsdom/lib/api.js node crates/lb-web/e2e/smoke.mjs <repo>
```

- `tests/oracle.rs` feeds the same bytes to lb_term and to lb-web's grid and compares every
  viewport cell (character, colours, flags), the cursor and all of history. It also replays
  lb_term's `snapshot()` (what `pane.attach` sends) into a fresh grid. Its fuzz test runs 300
  random cases by default. Its token set includes every sequence the xterm fixes touch;
  200,000 cases passed. v0.5 adds kitty placements (cursor moves, scrolling, deletes) and
  mouse modes to the token set; 100,000 cases passed.
- `tests/oracle_gfx.rs` compares, against lb_term: every mouse report (10 buttons, 3 actions,
  8 modifier sets, 5 positions) after 20 mode-setting sequences, directly and after a snapshot
  (which now carries DEC 1016); the alternate-scroll arrows; and kitty placements (position,
  size, source rectangle, offset, z), the cursor and the text, in many cases (PNG, raw RGB and
  RGBA, chunked, placement ids, numbers, every delete, ED 2/3, alternate screen, RIS, the
  right edge, history and eviction, relative placements and their chains, animation frames),
  directly and through a snapshot. Each image's shown frame is decoded as the browser would
  (zlib, RGB) and compared with lb_term's pixels. Sixel and iTerm2 output
  asks for a resync, and the snapshot then shows what lb_term shows.
- `e2e/smoke.mjs` needs no browser: it runs the served `app.js`, glue and wasm on jsdom in
  Node (one child process per page), with a recording canvas stub, against a private
  `ladybirdd`. 39 checks: attach, mouse (SGR drag, wheel, shift stays local, SGR-pixels any
  motion, X10), images (PNG, zlib RGBA and sixel decoded, placement sizes, draw rectangles,
  the cursor after them, a relative placement, an animation's current frame), OSC 52 (prompt, Copy, Allow, Block, never for a controller or a
  viewer), the touch key row (esc, alt+|, ctrl+up, ctrl+alt+tab, sticky ctrl from the soft
  keyboard), tap-to-click, Hangul and live Latin composition, pinch zoom, and reconnect across
  a server restart (pill, no token form while unreachable, panes back from snapshots).
- `scripts/web-e2e.sh` runs `e2e/e2e.mjs`, which starts a private `ladybirdd` in a temp
  `LADYBIRD_HOME` and drives a real Chrome over the DevTools protocol with `e2e/cdp.mjs`, a
  ~250-line driver on Node's built-in WebSocket (Node 22+; no npm packages, nothing to
  install).
  - The browser is `$LB_E2E_CHROME`, else Google Chrome, Chromium or `chrome-headless-shell`.
    With none (or no Node 22) the script prints `SKIP` and exits 0.
  - Chrome always runs `--headless=new --mute-audio` with a throwaway profile in
    `.scratch/webe2e/out/chrome`, and every non-loopback request goes to a dead proxy, so a run
    opens no window and sends nothing off the machine.
  - A watchdog (8 min), a 20 s limit on every DevTools call and signal handlers kill Chrome and
    every `ladybirdd` the run started, whatever happens.
  - Screenshots land in `.scratch/webe2e/out/*.png` (controller, viewer and owner pages, splits,
    colours, images, iTerm2, scrollback, IME, a resized guest, and phones in portrait, small and
    landscape).
  - 90 checks; a full run takes about 4 minutes. It checks:
  - the `--web` link, that the token leaves the address bar and never appears in a request URL;
  - rendering, typing, Hangul IME composition (CDP `Input.imeSetComposition`), paste;
  - viewer read-only, tabs and splits, owner Fit plus re-attach;
  - https/wss with `--tls`, no CSP violations, and the token form for a bad token;
  - v0.5: mouse modes, images with canvas pixel readback (red PNG, blue zlib RGBA, green
    sixel), OSC 52 by role with the real clipboard, a 390x760 touch viewport (key row,
    tap-to-click, pinch through CDP touch events, Hangul and Latin IME), the service worker
    and its cache contents, an offline reload from the cached shell, and reconnect across a
    server restart.
  - v0.6: scrollback (the wheel scrolls local history to its first line, typing returns to the
    live screen); a guest's window resize and DPR change (the pane follows, the server size
    does not); an iTerm2 inline PNG (pixel readback); bracketed paste with an embedded
    `ESC[201~`; IME edge cases (a Korean IME's Enter commits and sends Enter once, Backspace
    inside a composition sends nothing, a Japanese Enter only confirms, the preedit overlay);
    drag-select plus Copy to the real clipboard; a revoked share ends at the token form; and
    the phone layout in portrait (390x844), small (360x740) and landscape (844x390): all
    eleven keys on screen, the current tab visible, bar, panes and key row without overlap.

## Limits

- Hyperlinks (OSC 8) are not clickable.
- Kitty unicode placeholders (`U=1` virtual placements shown by U+10EEEE cells) are not
  drawn; the cells show as blanks. Animations do not play: the browser shows the current frame
  as of the last frame command or snapshot (lb_term's own clock advancing frames sends no
  bytes).
- Sixel and iTerm2 images appear after a re-attach (about 0.2 to 0.6 s), and until then the
  cursor is where it was before the image. The same holds for a kitty image when the desktop
  app changed the cell size after this client attached.
- Focus reports (DEC 1004) are not sent: several clients share a pane.
- DECSTR (`CSI ! p`), LNM (`CSI 20 h`) and single shifts (SS2/SS3) differ from lb_term until
  the next snapshot. lb_term uses a forked parser for these; lb-web uses upstream `vte`.
- The kitty keyboard protocol is not encoded. Keys use the legacy xterm encoding.
- A self-signed certificate means a browser warning. A reverse proxy with a real certificate
  (`tailscale serve`) is not supported yet: the loopback Host check refuses the proxied
  name.
