# render v3 log

- 00:24 start: read CAMPAIGN-3, graphics-v2, perf-v2, DESIGN. Plan: me = text blending/contrast (shader), subpixel UI glyphs, font features + weight, P3; subagent img = real cell px (lb-term/lb-server/gui resize); subagent cur = smooth cursor + selection WCAG.
- 00:40 text: linear-light glyph alpha in shader (per-cell bg packed in Inst.p[3], default = clear colour), contrast k per fg luminance (1x: dark .30 / light .15; 2x: .15 / 0). Subpixel UI pens (4 bins, GlyphCache::ui_at, painter). font.features (ss/cv via single-char shaping in resolve; calt/liga via run shaping incl. 1-cell contextual alternates for Fira/JetBrains-style fonts; blank spacer rasters) and font.weight (variable wght, bold +300 real instance). P3: NSScreen canRepresentDisplayGamut(P3) + surface support -> DisplayP3 colour space, every colour converted in shader (vertex colours, textures, clear colour on CPU).
- Metrics (render/quality_tests.rs, Menlo, SSIM vs 4x linear-light reference; sharp/ink relative to reference):
  - day 1x 13px: legacy ssim .9663 sharp 1.222 ink 1.317 -> new .9968 / 1.055 / 1.082
  - night 1x: legacy .9658 / .931 / .822 -> new .9992 / 1.011 / 1.023
  - day 2x 26px: legacy .9856 / 1.008 / 1.141 -> new .9996 / 1.001 / 1.018
  - night 2x: legacy .9844 / .993 / .898 -> new .9998 / 1.000 / 1.001
  - UI proportional text: whole-pixel pens .9139 -> 4 subpixel bins .9907 (1x); .9699 -> .9967 (2x)
  - legacy over-inked dark text (+32 %) and starved light text (-18 %); new is within +8 %/+2 %.
- PNG strips (legacy / new / reference, 4x zoom): .scratch/render/mono-{day,night}-{1,2}x.png, ui-{1,2}x.png
- images (subagent render-img): pane.resize cell_w/cell_h, lb-term gfx.cell_px follows set_cell_pixels, PTY pixel winsize; tests lb-term real_cell_pixels_size_images, lb-server tests/cell_px.rs.
- cursor/selection (subagent render-cur): theme/contrast.rs WCAG maths + SelText (selected text swapped only when < 4.5:1 for theme fg, < 3:1 for ANSI fg; fixes Catppuccin Latte 3.69 -> 4.76, Solarized Dark 4.11 -> 4.72, Solarized Light 3.64 -> 4.72); term/cursor_anim.rs `cursor_smooth` (default off, 90 ms cubic ease-out, >8-row jumps snap).
- Cursor block glyph also carries the cursor colour as its bg (term/mod.rs build_overlay).
- perfbench feed_render_mixed (release, load 5-8, noisy), LADYBIRD_TEXT_BLEND linear vs srgb, 2 rounds each: unpaced 187.9 / 300.0 MiB/s vs 200.3 / 297.9; paced frame mean 2.60 / 2.39 ms vs 2.15 / 2.33 ms; p99 3.87 / 3.98 vs 5.51 / 3.24 ms. Within noise: no throughput regression.
- 00:58 DONE. cargo test --workspace green; clippy -p lb_gui -p lb_config --all-targets -D warnings clean; fmt clean on my files.
- Not visually verified (needs a window): P3 surface on a real display (selection logic + offscreen P3 fill test only), smooth cursor motion, chrome text on accent buttons (uses the frame's default bg for its alpha), ligature fonts (none installed; test skips with a note).
