# web2 (v0.5.0)
- 00:00 read CAMPAIGN-5/3, web.md, SECURITY.md, lb-web. Baseline: `cargo test -p lb_web` green, 75 KB gz.
- Plan: mouse (port lb_term::input::encode_mouse{,_px} to keys.rs, DEC 1016 in emu), images in-band
  (kitty APC tap in WebTerm::feed mirroring lb-term graphics/kitty.rs; sixel/iTerm2 -> re-attach, whose
  snapshot carries them as kitty transmissions; pixels decoded by the browser, not WASM), OSC 52 owner-only
  prompt, mobile toolbar/IME/pinch/safe-area, service worker + reconnect pill.
- Blocker noted: chrome-headless-shell from v4 is gone (scratch cleaned) and CAMPAIGN-5 forbids
  downloads/npm installs; Google Chrome.app is a browser (CAMPAIGN-3 hard rule). e2e written, not run.

## Progress (2026-12-23)

- Done: mouse (src/mouse.rs, X10/SGR/SGR-pixels, wheel, alternate scroll), kitty mirror (src/gfx.rs)
  plus sixel/iTerm2 through re-attach snapshot, OSC 52 owner-only prompt/Allow/Block, touch key row
  with sticky alt, live Latin IME + Hangul at commit, pinch/ctrl+wheel zoom, visualViewport and
  safe-area, PWA (manifest PNG icons, sw.js static shell, network first), reconnect pill with
  exponential backoff and an unreachable-vs-refused check.
- Shared edits logged in docs/CONTRACT-CHANGES.md [web2]: attach `cell_px`, web.rs assets + CSP
  worker-src, lb-term snapshot emits 1016, build.sh rustc.
- Size: 109,979 B gzipped (budget 256,000).
- Tests: lb_web native (lib 6, oracle 7, oracle_gfx 5; fuzz with kitty/mouse tokens), wasm node 11,
  lb_server web/server, lb_term green. e2e/smoke.mjs (jsdom, no browser) 37/37.
- Not run: e2e.mjs (chrome-headless-shell is not on disk; downloads are not allowed this campaign).
- Workspace gate: blocked by other agents' in-progress files (lb_config `runbook` module, lb-gui
  review dead code, fuzz/src/targets.rs fmt).

## Lead follow-up (graphics2 gap)

- Relative placements (P=/Q=/H=/V=) and lb_term's current animation frame are now mirrored in
  src/gfx.rs; 3 new oracle_gfx tests (pixels compared to lb_term), sabotage-checked. Smoke 39/39.
  Size 112,627 B gzipped.
