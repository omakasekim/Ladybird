# web (v0.4.0)
- 01:46 gate open (v0.3.0 tag on origin, clean tree, no bundle script). Copied CAMPAIGN-4.md. Planning lb-web.
- 02:04 lb-web crate (emu.rs vte::ansi grid, keys.rs, grapheme.rs), web/ client, build.sh: 73 KB gzipped total. lb-server web.rs + net.rs /app route and same-origin ws, subprotocol token.
- 02:14 oracle test vs lb_term (direct + snapshot replay, 20000-case fuzz) green after matching xterm.rs fixes (vertical moves, DECOM save, 47/1047/1048, SGR21), alacritty insert swap, clear_wide, history leading spacer.
- 02:26 docs/web.md written; e2e headless (chrome-headless-shell) 30/30; size 74,571 B gz.
- 02:55 lead asked to mirror the conformance changes: ported HT/CBT/DECST8C, EL/ED1/DCH clamp, split_at+repair_wide, IL/DL col 1, DECOM/DECAWM reset, DECALN margins; also alacritty clear_viewport count and WRAPLINE moves (STRAY_WRAP). Fuzz token set extended; 200k cases green. lb_term→WASM not feasible (alacritty_terminal needs polling, no tty for wasm32). Box drawing drawn procedurally. e2e 30/30 x4 after fixing two waits. Size 75,071 B gz.
