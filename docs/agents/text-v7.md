# text (v0.7.0): monospace UI text, review diff, glyph quality, ligatures, smooth scrolling

- Started 2026-12-23: read CAMPAIGN-7/6, AGENT-BRIEF, ARCHITECTURE, DESIGN, goldens docs, render/*, term/mod.rs, review/*.
- Mono UI text: `Weight::Mono` / `MonoBold` in ui.rs (no new trait method, so every helper that takes a weight works), `render/mono.rs` (cell layout shared by painters, recorder and review), `Fonts::{metrics_at, grid_at, raster_mono}`, `GlyphCache::{mono, mono_grid, ligature_at}`. At the panes' own size it returns the panes' atlas entry. It keeps the UI font's baseline and line height, so no layout moved.
- Used in: AI answer (inline code and fences) and commands, SSH fingerprints and paths, history rows and pane previews in the finder, paste preview, runbook step commands (new: the first script line after the step name).
- Fallback fit: a fallback glyph wider than its cell is now reduced to fit and centred; Hangul/Han in two cells grow by up to 12 %. Before, a wide symbol ran into the next cell.
- Changed test expectations: `picker_previews_selected_pane_only_sanitized_and_clipped` now expects `Weight::Mono` (previews are terminal text).
- Review diff rewritten: `lex.rs` (33 languages, 9 token kinds), `intra.rs` (line alignment and
  changed words), `rows.rs` (rows, lazy colouring, place keeping), `code.rs` (drawing, contrast-checked
  colours), `lb review --context N --file PATH` for context expansion. AccessKit: lines in view are a
  text node, new buttons for the layout, context and expand.
- Changed test expectations in review/tests.rs, all from the rewrite: AX node counts (the visible
  lines and three buttons are nodes now); the long-line test derives its length from the limit, which
  went from 1 000 to 10 000 characters; `png_render` sets the layout, which now follows the width.
- Bugs found in the review: `R` and reopening showed the cached diff; the layout button named the
  view you were already in; the changed-words tint was too weak on dark themes (32 % -> 38 %).
- Glyphs: `boxdraw/legacy.rs` (sextants, all 230 octants, wedges, triangles, eighths, quarters, shades,
  fills, diagonals; tables generated from the Unicode names). Neighbouring cells split at the same whole
  pixels, tested at many cell sizes. `term/underline.rs`: dotted, dashed and curly run through cell
  borders; the curl's width no longer changes with its slope.
- Clusters: the block cursor redraws the whole cluster (accents, ZWJ, flags); a mark without an anchor
  in the font is centred over its base (Menlo has none for a second mark).
- Ligatures: no programming font with ligatures is on this machine (system, user and cargo registry
  fonts were searched by GSUB feature). Tested instead: `liga` ffi/fi in Trattatello and the `calt`
  colon in SF (system fonts), and the `calt` arrows `->`, `=>`, `<->` in Inter, a proportional font in
  cosmic-text's sources. Those shape, rasterize over their cells and turn off with `font.features`.
  Unproven: how Fira Code, JetBrains Mono or Cascadia Code look in cells, above all their
  one-glyph-per-cell `calt` ligatures with spacer glyphs.
- Smooth scrolling: `term/scroll.rs` (`Glide`), `PaneView::{glide, shift}`, setting `smooth_scroll`.
  Rows are built once and moved; the line above slides in; everything lands on whole lines. With folded
  blocks in a pane, with copy mode or quick select open, or with `reduce_motion`, it goes by whole
  lines. `render/scroll_tests.rs` compares pixels with a taller pane at ten offsets (image, selection,
  search, wide characters) and checks that a pane at rest uploads 0 bytes and asks for no frame.
  Not tried with a real trackpad: no window may be opened here.
- Shortcut hints (`widgets::key_hint`) stay in the UI font on purpose: `⌘⇧K` is drawn as macOS draws it.
- Goldens regenerated, each opened first: text-* (CJK, Hebrew and symbol fit), review-*, narrow-review,
  ai-*, narrow-ai, runbook-*, ssh-dark, ssh-changed (monospace). New: shapes-*, styles-*, review-split-*,
  review-code-*, scrolled-dark. The settings goldens differ because of the ux work; left to them.
- Final runs (2026-12-23), one package at a time because the shared tree kept changing: 2548 passed, 1
  failed, 26 ignored. The failure, lb_server `slow_read_does_not_block_other_panes`, is a timing test in a
  file unchanged since v0.6.0 (the machine was busy with other builds); it passed 3 of 3 alone. `cargo clippy --workspace --all-targets --
  -D warnings` clean, lb_gui 659 passed with every golden matching.
