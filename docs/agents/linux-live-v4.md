# linux-live (v0.4.0)

Goal: run the real GUI under Xvfb + llvmpipe in a Linux container (packaging/linux/live/).

## Log
- Gate open (v0.3.0 tag on origin, clean tree). i18n menu cfg fix for Linux (lead request).
- Harness packaging/linux/live/ (Dockerfile, run.sh, inside.sh, fixtures/). First real Linux window: smoke PASS (visible, WM_CLASS, viewable), frame looks right.
- Found: lone 😀 (U+1F600..1F64F) drawn monochrome from DejaVu Sans before Noto Color Emoji -> fixed in render/text.rs (default-emoji-presentation chars try colour faces first).
- Found: kitty `a=T` with no i/I replied `ESC_Gi=2147483648;OK` (internal auto id), which lands in the shell as typed text -> fixed in lb-term graphics/kitty.rs + test.
- render/mod.rs: LADYBIRD_TRACE prints `gpu.adapter <backend> <type> <name>` so the harness can check which backend won.
- First chrome run (splits, tabs, sidebar, palette, settings, history, statuses, activity, toasts) all render. Bugs: palette showed macOS glyph hints (⌘D) on Linux, because the GUI's mac DEFAULTS were merged under the server keymap (Super+… bound too); sidebar said "this Mac". Fixed (input/mod.rs, chrome/data.rs, app.rs). History empty because the harness overrode the shell (no OSC 133): harness now uses the login shell.
- Keycaps (1️⃣ #️⃣) fell back to plain digits on Linux: Debian's Noto Color Emoji maps no U+FE0F. raster_cluster drops unmapped VS15/VS16 (render/text.rs). `cluster_skin_tone_and_keycap_shape_to_single_glyph` now passes in the container.
- Final run `packaging/linux/live/run.sh all --skip-build`: 15/15 PASS (smoke 3, backends 9, clipboard 2, ime 1); every frame looked at. Curated 18 frames in docs/screenshots/linux/ (592 KB, metadata stripped, hostname `ladybird`, prompt `demo ~ $`).
- Linux unit tests (cross-built, run in the image): render/chrome/input/i18n 238/238. Whole lb_gui: the other failures are environmental (read-only mount, no ladybirdd for net::real_*, debug-build latbench thresholds). lb_term: 4 failures not mine (files tests need a writable tree; fuzz_snapshot_round_trip / zz_tmp_find_orphan are another agent's work in progress).
- macOS: lb_gui render/chrome/input/i18n 239 pass, lb_term graphics 82 pass, clippy -D warnings clean for lb_gui+lb_term, fmt clean in my files.
- docs/platforms.md: matrix row, live harness section, Not verified rewritten.
