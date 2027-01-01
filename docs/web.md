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
browser: https://my-mac.local:7711/app/#token=lbs_…
```

Send the `browser:` link. To open your own sessions with the owner token, use
`http://127.0.0.1:<port>/app/#token=<token from server.json>`, or paste that token into the
form `/app` shows when the link has none.

On a phone the certificate warning of `--tls` is a nuisance, and some features (the clipboard,
installing the app) need https. A reverse proxy with a real certificate solves both.

## Behind a reverse proxy

The server listens on this computer only and refuses every `Host` that is not this computer, so
nothing in front of it works until you allow its name:

```sh
lb share host add mac.tail1234.ts.net     # exactly this https name
lb share host ls
lb share host rm mac.tail1234.ts.net      # and disconnect whoever came in by it
```

Then let the proxy forward that name to `http://127.0.0.1:7711`, for example with
`tailscale serve --bg 7711`, or in Caddy `reverse_proxy 127.0.0.1:7711`. From then on
`lb share create --web` prints links with the proxied name.

What the proxy has to do:

- **Serve https.** The client is only accepted from `https://<name>`.
- **Keep `Host`.** `tailscale serve` and Caddy do. nginx needs `proxy_set_header Host $host;` (and
  `$http_host` when the port is not 443), and for WebSockets `proxy_http_version 1.1;` with the
  `Upgrade` and `Connection` headers.
- **A path is fine**, when it is on the list: `lb share host add mac.tail1234.ts.net/ladybird` for
  `tailscale serve --bg --set-path /ladybird 7711`. It does not matter whether the proxy takes the path
  off (`tailscale serve`, Caddy `handle_path`) or leaves it on. One path for each name.
- Give the port too when it is not 443: `lb share host add mac.tail1234.ts.net:8443`.

How it stays safe:

- **Closed by default.** The list is empty, at most 16 names long, and only the owner can change
  it. Names are exact: no wildcards, no `http`, no addresses of this computer. It is kept in
  `$LADYBIRD_HOME/web-hosts.json` (0600); a damaged file means an empty list.
- **Forwarding headers are never trusted.** `X-Forwarded-*`, `Forwarded` and the like can only make
  the server refuse: a proxied request that arrives under a local name is one whose proxy hides the
  real name, and gets 403. They never set an address, a scheme or an identity. The
  `Tailscale-User-*` headers are ignored: whoever comes in needs a token as anywhere else.
- **A path protects nothing.** The path comes from your list, never from the request, and only decides
  where links and redirects point. For a browser every app under `https://<name>` is the same site:
  a script in another app there can read a token that this client remembers. Put Ladybird next to
  apps you trust, or give it a name of its own.
- **DNS rebinding and `Origin`** are checked as without a proxy: a name that is not on the list gets
  403 on every path, and `/ws` takes only the origin `https://<name>` that belongs to the request's
  own `Host`.
- **No token in a proxy's log.** The client sends it in a header, and `?token=` is refused on a
  proxied name. There are no cookies, so there is nothing another site could use.
- The proxy itself sees everything in clear text, tokens included. `tailscale serve` runs on this
  computer; do not put a proxy of somebody else in front. `tailscale funnel` would put the server on
  the public internet: a share token is then all that protects it.

The desktop app and `lb --server` can use the proxied name as well, with the port written out
(`wss://mac.tail1234.ts.net:443`). They pin the certificate they saw first, so they ask again
when the proxy renews it. For them ssh or `--listen` with TLS is the better way.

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
  - What you type while there is no connection is dropped, and the page says so once. Sending it
    later could answer a question that is no longer on the screen.
- **Selecting and links.** Drag; double-click takes a word, a path or an address, triple-click a
  line. A selection stays on its text while output scrolls. Cmd+click (macOS) or ctrl+click opens
  an http(s) address in a new tab (ctrl+shift+click while a program tracks the mouse).
- **Who waits.** When a pane waits for an answer, the bar shows how many do. The button opens a list:
  each pane, what it asks, and buttons for the choices it offers, or a field for a line of text
  (docs/attention.md, "Answering"). The card has the whole screen of the pane, the question in view and
  the rest above it. When the question may begin above the screen, a warning at the buttons says so and
  leads to the pane. While a pane is too low for its question and the program leaves out a part of it, the
  card says so and its buttons are off. An empty answer is not sent; **Press Enter** is a button of its own.
  An answer goes to the question you saw or nowhere: if the pane has
  moved on, the page says so. Taps within half a second of a change in the list are not sent, because
  they were meant for what was there before; the page says that too. A card stays, with what you have typed, the
  cursor and the focus, as long as its pane asks the same: other text on that screen, another size of the pane,
  other panes that come and go, or the same question asked once more leave it alone. When the pane asks something
  else, the card goes and what you typed with it. Nothing is ever sent without a tap or Enter. With a view-only
  link the list has no buttons.
- **Agent fleets** (owner only), in the ⋯ menu: every fleet with its attempts, their state, check, time
  and what was chosen or merged. It only shows; choosing and merging stay in the desktop app and `lb fleet`.
- **Mouse.** Programs that turn on mouse reporting (htop, vim with `mouse=a`, tmux) get clicks,
  drags, motion and the wheel, encoded exactly as `lb_term::input` does it: X10/normal
  (1000/1002/1003), SGR (1006) and SGR-pixels (1016, pixel positions in the server's cell
  size). Shift+click and shift+drag stay local (selection), as in xterm. Right-click goes to
  the program while it tracks the mouse. On a touch screen a tap is a click and a drag sends
  wheel events.
- **Scrolling.** The wheel or a touch drag scrolls 5,000 lines of local history; a round button leads
  back to the live end. A program that
  tracks the mouse gets wheel events (buttons 64/65, 66/67 for horizontal) instead. On the
  alternate screen without mouse reporting (vim, less) it sends arrow keys, as terminals do
  (DEC 1007).
- **Images.** Kitty graphics, sixel and iTerm2 inline images are drawn on the canvas, scaled to
  the cells the server's terminal gave them, under the text for `z < 0`. See "Images" below.
- **Phones and tablets.**
  - A compact key row above the soft keyboard: esc, tab, sticky ctrl and alt, arrows, `|`,
    `/` and ⋯. Held arrows repeat. ⋯ opens a second row: Paste, `~`, home, end, page up and down,
    ins, del and F1 to F12. The eleven keys shrink to fit a 360 px wide phone. The tab bar scrolls
    sideways and keeps the current tab in view. Sticky alt sends ESC first (xterm's metaSendsEscape); ctrl and alt combine.
  - Press and hold selects the word or address under the finger; drag on to extend. A bar offers
    Copy, Open link and Paste. Scrolling never brings up the keyboard, only a tap does.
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
- **Alerts on the phone** (owner only, off until you turn them on): a notification when a pane waits for an
  answer, also with the page closed. See the next section.
- **Size.** A pane is drawn at the server's columns and rows, in a font scaled to fit (8–13 px).
  Below 8 px the pane scrolls. Guests never resize: the owner's layout wins. The owner gets a
  **Fit** button that resizes the visible panes to the browser window. The desktop app resizes
  them back when it next lays them out.
- **Theme.** The owner sees the configured theme (`config.get` + `themes.list`). Guests see
  Ladybird Night or Day, following the browser's light or dark setting.
- **Presence.** The client reports the name `web` (`localStorage["lb.name"]` overrides it).
  The desktop app shows it like any other client. The server asks every page for a sign of life each
  15 s: one that is silent for 40 s leaves the presence list, and after 5 minutes its connection is closed.
- **Reconnecting.** A dropped connection retries with exponential backoff (0.5 s doubling to
  15 s, with jitter; a minute while the page is hidden) and shows a **Reconnecting in N s** pill; a
  click on it, the browser coming back online, or the tab becoming visible again retries at once.
  Old content is dimmed meanwhile. Every pane re-attaches from a fresh snapshot.
  - **After sleep** a connection can look open and be dead. The client asks the server for a sign of
    life when the page is shown again, when the clock has jumped, and after 25 quiet seconds, and
    replaces a connection that does not answer (4 s after waking, 12 s otherwise, longer on a link
    that proved slow).
  - **Why it failed.** After a failed connect it asks `/ws` over plain HTTP. Only the server's own
    words count: "unauthorized" shows the token form at once and forgets the token; "forbidden
    host" says which `lb share host add` is missing; a proxy that lets HTTP through but not
    WebSockets is named. Anything else, a proxy's 502 too, means "not there yet": the client keeps
    trying and keeps the token.
- **Slow links.** Snapshots come compressed (raw deflate). A pane has at most 128 KiB of output on
  the way, and on a slow link about what that takes in a second (v1.0): when a program prints faster, the
  page gets the screen as it is now twice a second instead of all that was printed, and shows the prompt
  about a second after ctrl+c at 100 KB/s. Such a snapshot, and the first one of a pane, may leave out old
  lines; they come when you scroll up to them. When the page itself does not load within 4 s, the
  cached app starts.
- **Screen readers.** The canvas is hidden from them. Instead every pane is a region with its
  screen as text, and new output is announced politely, without the echo of what you type; long
  output is summed up. Turn that off in the ⋯ menu. Tabs and chips say their state, and messages
  about the connection are announced.
- **Keyboard only.** Every key goes to the terminal, Tab included; **Ctrl+Shift+F6** leaves it for
  the tab bar. The first Tab stop of the page leads back.
- **Language.** English or Korean: the owner's `locale` setting, else the browser's language.
- **Program clipboard writes (OSC 52).** Owner only, and only by the user's choice: see
  Security.

## Alerts on the phone

An agent asks something while you are away from the computer: the phone can say so. Tick **Alert this device when a pane waits** in
the ⋯ menu of the page, on every device that should get them. The browser asks for its own permission then, and **Send a test alert**
shows at once whether they arrive.

- **What you need.** The page over https, for example with `tailscale serve` ("Behind a reverse proxy"), and a browser with Web Push:
  Chrome, Edge, Firefox or Safari. On an iPhone or iPad the page has to be on the Home Screen first (Share, Add to Home
  Screen), and is then opened from there. Tick **Remember this link on this device** too: a tap on an alert opens the page, which
  otherwise asks for the link. The computer has to be awake and on the network.
- **When one comes.** A pane `needs approval` or `asks for input` (docs/attention.md) for 8 seconds, and nobody has typed at the computer
  or in the page for 30. There is one alert for a question, and at most one in a minute: it names all panes that wait, and
  replaces the one before. What you answer at the computer in time leads to none.
- **A tap** opens the page at the pane, with its question and the buttons to answer.
- **What leaves the computer.** Nothing at all while no device is ticked. After that your own server sends each alert
  straight to the service of that browser's maker, as Web Push works: Apple for Safari, Google for Chrome and most others, Mozilla for
  Firefox, Microsoft for Edge on Windows. There is no server of Ladybird in between, and no account.
  - The text is encrypted for that one browser (RFC 8291) and always has the same length. The service cannot read it. It sees that your
    computer's address sent something to that browser, and when.
  - The text says which pane waits: its number, the name you gave it, and which agent runs there. **Show the question in the alert** adds
    up to 120 characters of what it asks. That may hold a command, a path or a file name, and a locked screen shows it too, so it
    is off at first.
- **Which devices.** `lb alerts` lists them, where their alerts go and how the last one went. `lb alerts test d1` sends one, and
  `lb alerts rm d1` takes a device off the list, for example a phone that is lost. Its page does not put itself back. A browser that has
  ended its subscription goes off the list by itself.
- **When an alert cannot go out** it is tried twice more, 10 and 60 seconds later, while the pane still waits. The menu and `lb alerts`
  say what was wrong. The server connects by itself and uses no `HTTPS_PROXY`. It trusts the certificates of the system;
  where it finds no list of them (Windows, some small Linux systems), name one with `SSL_CERT_FILE` in the environment of
  `ladybirdd`.
- The devices and the key of the server are in `$LADYBIRD_HOME/push.json` (0600).

## Roles

| | owner token | controller share | viewer share |
|---|---|---|---|
| see panes in scope | all | yes | yes |
| type, paste | yes | into shared panes | no (no input box, no key row) |
| list of waiting panes | all | of the shared panes | of the shared panes |
| answer them | yes | yes | no |
| fleets | yes | no | no |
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
  localhost/127.0.0.1). `/app` redirects to `/app/`, which is the worker's scope. Under a path the
  worker, its cache and the stored settings belong to that path only, and it deletes no other cache.
- **Same origin only.** `/ws` still refuses every `Origin` except one: the listener's own,
  built as exactly `http(s)://<Host>`, with the scheme matching the connection (TLS or
  not). A page on another site sends its own origin and gets 403 before the token is
  checked. DNS rebinding is stopped before that: on a loopback listener a `Host` other than
  localhost or 127.0.0.1 gets 403 on every path, `/app` included (`net::host_allowed`),
  unless the owner allowed that name (see "Behind a reverse proxy"). `LADYBIRD_WS_ORIGINS` still adds exact extra origins.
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
- **What `vte` leaves out** (`src/ext.rs`) is drawn here too: margins, protected cells, rectangles (v0.9), and since v1.0
  national character sets, SS2/SS3 and LS2/LS3, saved modes (XTSAVE/XTRESTORE), soft reset (DECSTR), LNM and reverse
  wraparound between margins. A string cancelled with CAN or SUB is not carried out.
- **What it still leaves to the server.** The client finds these in the stream and re-attaches for a snapshot, at most
  every 0.6 s:
  - Colours as `rgbi:` or with a length or sign that `vte` and lb_term read differently (`#12345`). No program is known to
    send them, and a second colour parser would only be there for that.
  - State that a snapshot cannot say, when a program makes use of it: modes and character sets saved before the client
    came, rows that wrapped at a margin, the kept alternate screen of `CSI ? 47 l`, the other screen's cursor.
    The snapshot names what it left out (`OSC 7711 ; has=<letters>`, written in lb-term `exact.rs`; other terminals ignore it).
    `h` stands for lines older than the ones it has: `WebTerm::lacks_older` is true until the history is full.
  - The images named below.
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
  - Sixel images are decoded in WASM by lb_term's own decoder (`lb-term/src/graphics/sixel.rs`, included by path).
    lb_term stops by the clock; there is none here, so an image over 8 million pixels, or one that repeats
    itself for more than 2^28, is left to the server.
  - iTerm2 images (`File=` and `MultipartFile=`): PNG and JPEG files go to JavaScript as they are, a JPEG without its EXIF and
    colour profile, because a browser would turn and recolour it and lb_term does not. GIF, animated PNG and
    unusual JPEGs (CMYK, 12 bit) go through a snapshot: their frames, or how they are read, are the server's.
  - Also through a snapshot: the kitty frame edits above and zlib'd PNG. It carries every image as a kitty transmission
    (PNG, or the server's decoded RGBA zlib'd) with `C=1` placements at their rows.
  - The caps are lb_term's (10,000 px a side, 64 MiB decoded per image, 160 MiB per pane,
    1,000 images, 4,096 placements, 96 MiB transmitted, 64 MiB per APC). Decoded bitmaps are
    shared across panes by content hash and capped at 96 MiB on touch devices and 256 MiB
    elsewhere, least recently drawn first; an evicted one is decoded again when it comes back
    into view.
- `crates/lb-web/web/` holds the client by hand: `app.js` (about 2,400 lines, no framework),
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
  - After changing `crates/lb-web`, re-run `build.sh` and commit `dist/`. `dist/SOURCES` lists what it was made of, and
    `build.sh --check` (a part of `scripts/gate.sh`) says whether that is still so. It builds nothing.
  - Needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` 0.2.129, the version
    pinned in `Cargo.toml`.

### Size

Measured from `build.sh`, gzip -9. The budget is 250 KB (256,000 B) gzipped for every file
`/app` serves; `build.sh` fails above it.

| file | raw | gzipped |
|---|---:|---:|
| lb_web_bg.wasm | 312,169 B | 106,573 B |
| lb_web.js (wasm-bindgen glue) | 23,032 B | 5,334 B |
| app.js | 107,993 B | 36,265 B |
| app.css + index.html | 20,073 B | 5,447 B |
| sw.js + manifest.json + icon.svg | 3,857 B | 1,868 B |
| icon-192.png + icon-512.png | 7,389 B | 6,196 B |
| **total** | 474,513 B | **161,683 B** |

That is 63 % of the budget (v0.9: 146,035 B). wasm-opt was not available, so it was not run; `build.sh` runs it when it is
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
LB_E2E_ONLY=v9:answer,stays scripts/web-e2e.sh  # only these two sections of the v0.9 ones
LB_E2E_ONLY=v8:flood LB_E2E_TIMES=10 scripts/web-e2e.sh  # ctrl+c out of a flood on a slow link, ten times

# Browserless smoke test: the real client on jsdom (27 or newer) in Node against a private ladybirdd.
JSDOM=<some node_modules>/jsdom/lib/api.js node crates/lb-web/e2e/smoke.mjs <repo>
```

- `tests/oracle.rs` feeds the same bytes to lb_term and to lb-web's grid and compares every
  viewport cell (character, colours, flags), the cursor and all of history. A second fuzz test mixes
  in what `ext.rs` names, with a client that comes from a snapshot now and then: after every sequence it
  shows what lb_term shows, or it asks for a snapshot that does. It also replays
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
  (zlib, RGB) and compared with lb_term's pixels. Sixel and iTerm2 images too; for a GIF the client
  asks for a snapshot, and that shows what lb_term shows.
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
  - Chrome always runs `--headless=new --mute-audio` with a throwaway profile, and every
    non-loopback request goes to a dead proxy, so a run opens no window and sends nothing off the
    machine.
  - A watchdog (8 min), a 20 s limit on every DevTools call and signal handlers kill Chrome and
    every `ladybirdd` the run started, whatever happens.
  - Screenshots land in `$LB_E2E_OUT`, default `.scratch/webe2e/out` (controller, viewer and owner
    pages, splits, colours, images, iTerm2, scrollback, IME, a resized guest, and phones in
    portrait, small and landscape). Homes, profiles and Chrome's temporary files are deleted at the
    end, also when the run is stopped. A server that does not end within 10 s of being told to, and a
    folder that cannot be deleted, are failed checks of their own (`e2e/stop.mjs`).
  - 234 checks; a full run takes about 3 minutes. It checks:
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
  - v0.8 (`e2e/v8.mjs`, `LB_E2E_ONLY=v8`), through `e2e/proxy.mjs`, a small https reverse proxy with
    its own certificate and the name `mac.tail1234.ts.net` (no DNS, nothing leaves the machine): closed until
    the name is allowed; the page, typing, CSP and the service worker through it; no token in its
    log and no cookies; a page on another site refused with the right token, under its own name too;
    502 keeps the remembered link; blocked WebSockets; a removed name and a revoked link; a
    connection that silently died, a connection attempt that hangs, ctrl+c out of a flood at
    100 KB/s, of text that compresses badly too, and older lines on scrolling up after it; a reload on a
    dead link; the accessibility tree, announcements, focus and Escape;
    Korean; word, line and link clicks; and on a 360x740 touch screen: scrolling without the
    keyboard, press and hold, the selection bar, the second key row, Paste and repeating arrows.
  - v0.9 (`e2e/v9.mjs`, `LB_E2E_ONLY=v9`): answering on a 390x760 touch screen (menu, `[y/N]`, a line, a
    password, a tap that comes too late, an answer that comes too late); a card that keeps its text, cursor and
    focus while its question stands or is asked again, and is dropped with the next one; questions of 30 rows, of 460 columns, in a
    box and beginning above the screen; no empty answer, and Enter by its name; a viewer that has no buttons and is
    refused when it sends an answer anyway; the fleets of the owner; margins, rectangles and protected
    cells drawn without a new attach and equal to `lb capture`; the client under `/ladybird`, through a
    proxy that takes the path off and one that leaves it on; a page that vanished.
  - v2.0 (`e2e/change.mjs`, `LB_E2E_ONLY=change`): another server program takes over three times
    (`lb server restart`), without and with `--tls`: the page is back by itself and does not ask for the token,
    the program on it has gone on with no line missing, and what is typed then arrives.

## Limits

- Hyperlinks (OSC 8) are not clickable.
- Kitty unicode placeholders (`U=1` virtual placements shown by U+10EEEE cells) are not
  drawn; the cells show as blanks. Animations do not play: the browser shows the current frame
  as of the last frame command or snapshot (lb_term's own clock advancing frames sends no
  bytes).
- Images that go through a snapshot (above) appear about 0.2 to 0.6 s late, and until then the
  cursor is where it was before the image. The same holds for a kitty image when the desktop
  app changed the cell size after this client attached.
- Focus reports (DEC 1004) are not sent: several clients share a pane.
- Output that uses what is still left to the server is right only after the snapshot, 0.2 to 0.6 s later.
- A question that an agent asks in words no pattern knows is not in the list of waiting panes
  (docs/attention.md).
- Checked in headless Chrome, with Chrome's touch emulation and accessibility tree. Not checked: Safari
  and a real iPhone, Firefox, VoiceOver, TalkBack and NVDA themselves, and the real `tailscale serve`.
- The kitty keyboard protocol is not encoded. Keys use the legacy xterm encoding.
- A self-signed certificate means a browser warning, once per browser; a reverse proxy avoids it.
- A proxied name has one path at most, and apps under one name are not protected from each other.
