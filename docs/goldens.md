# Golden-image tests

`cargo test -p lb_gui goldens::` renders whole GUI frames offscreen and compares them with PNGs
in `tests/goldens/<os>/`. No window is opened: the real wgpu renderer draws into an offscreen
texture (`Renderer::new_offscreen`), and the pixels are read back.

## What a frame contains

`crates/lb-gui/src/goldens/mod.rs` composes a frame the way `App::frame` does:

1. the workspace background and split dividers (core layer);
2. each pane's terminal, fed with escape sequences and built by `PaneView` (text, colours,
   bidi, shaping, cursor, kitty images);
3. the overlay layer: dimming of unfocused panes, quick-select hints, the copy-mode cursor and
   pill;
4. the chrome (`Chrome::draw`): tab bar, sidebar, status bar, search field, runbook panel and
   whichever modal is up.

The scenes are in `goldens/scenes.rs`:

| Scene | Covers |
|---|---|
| `chrome` | tab bar, sidebar, status bar, a three-pane split (row + column), ANSI styles |
| `text` | Arabic and Hebrew (bidi), mixed direction, ligature candidates, emoji, CJK, combining marks, box drawing, truecolor/256 colours |
| `images` | kitty images: an opaque gradient and a translucent disc (natural size, aspect) |
| `palette`, `domains`, `settings`, `activity`, `search` | command palette, "New tab on host" picker, settings, activity popover, find field |
| `review`, `runbook`, `ai` | review overlay with a diff, runbook panel with step states, "Explain last failure" |
| `copymode`, `hints` | copy mode with a visual selection, quick-select labels |
| `attention`, `agents` | attention badges in the sidebar and on background tabs, the agents overview |
| `ssh`, `ssh-changed` | SSH prompt overlay: unknown host key (dark), masked passphrase (light), changed host key |
| `narrow-*` | a 440x300 window: overflowing tabs, the AI and review overlays squeezed |
| `*-ko` | Korean UI strings |

Every scene except `narrow-*`, `*-ko` and `ssh-changed` comes in `-dark` (Ladybird Night) and `-light`
(Ladybird Day). `chrome` and `text` also come at 2x (`@2x`), cropped to their top-left corner
to keep the PNGs small.

## Running

```sh
cargo test -p lb_gui goldens::                       # compare
LB_GOLDENS=update cargo test -p lb_gui goldens::     # regenerate tests/goldens/<os>/
LB_GOLDENS_ONLY=review-dark,text-dark@2x ...         # only these scenes
LB_GOLDENS_OUT=/some/dir ...                         # also write every full frame there
LB_GOLDENS_EXTRA=1 ...                               # more 2x scenes (not stored; use with OUT)
```

A mismatch fails the test with one line per scene and writes `<scene>.actual.png` and
`<scene>.diff.png` (differing pixels in magenta over the faded frame) to `.scratch/goldens/`.
Look at them before regenerating: a golden should change only when the change is intended.

## Tolerance

- A pixel differs when one of its channels is more than 24 levels off (`CHANNEL_TOL`).
- A scene fails when more than 0.2 % of its pixels differ (`MAX_DIFF_FRACTION`).
- Stored goldens are quantized to 17 levels per channel (error at most 8, `QUANT_ERR`) and saved
  as indexed PNGs when they have at most 256 colours, so the 42 goldens take about 550 KB.

`rendering_is_deterministic` renders the same scene twice and requires identical pixels.

## Platforms

Goldens depend on the system fonts and the GPU's rasteriser, so they are per platform: only
`tests/goldens/macos/` exists. Elsewhere (and without a GPU adapter) the test prints `SKIP` and
passes. Another Mac with different system font versions may differ; regenerate there if so.
What these tests do not cover: presenting to a real window (the Metal surface, its colour
space and the compositor), animations over time, and the mouse hover states.
