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
| `shapes` | box, block, shade, braille, sextant, octant, wedge and Powerline characters drawn as figures that show a seam or a gap where cells meet badly |
| `styles` | underline styles and colours, strikethrough, CJK, emoji sequences, symbols and combining marks between `\|` characters that show a wrong cell fit |
| `scrolled` | a pane scrolled by a trackpad to the middle of a line (dark only) |
| `images` | kitty images: an opaque gradient and a translucent disc (natural size, aspect) |
| `palette`, `domains`, `settings`, `activity`, `search` | command palette, "New tab on host" picker, settings, activity popover, find field |
| `review`, `runbook`, `ai` | review overlay with a diff, runbook panel with step states, "Explain last failure" |
| `review-split`, `review-code` | the diff side by side in a wide window; close up at 1.5x (dark) and 2x (light) with changed words, wide characters and long lines |
| `copymode`, `hints` | copy mode with a visual selection, quick-select labels |
| `attention`, `agents` | attention badges in the sidebar and on background tabs, the agents overview |
| `fleet`, `fleet-ko` | the fleet panel: finished, failed and running attempts, buttons (`fleet-ko` light only) |
| `ui-fleet-files*`, `ui-fleet-leave`, `ui-fleet-left`, `ui-fleet-none`, `ui-fleet-narrow` | picking single files, also with files the server did not list; the question after a conflict; a merge that waits; no fleet; a small window |
| `review-remote*` | the review of a fleet on another server, and its question before merging |
| `ssh`, `ssh-changed` | SSH prompt overlay: unknown host key (dark), masked passphrase (light), changed host key |
| `narrow-*` | a 440x300 window: overflowing tabs, the AI and review overlays squeezed |
| `*-ko` | Korean UI strings |
| `ui-*` | surfaces of `chrome/surfaces.rs`: palette while typing, keyboard shortcuts, picker, history, sidebar, activity, settings pages, layouts, questions, notices, an error of the local AI, tips, the sign of a key mode, empty window, first run; each in one theme and one language |
| `ui-find-all*`, `ui-search-*` | find in all panes: matches, matches of an older server, none; the find field in a small pane |
| `ui-contrast` | `increase_contrast` with the sidebar and a list open |

Every scene except `narrow-*`, `*-ko`, `ui-*` and `ssh-changed` comes in `-dark` (Ladybird Night) and `-light`
(Ladybird Day). `chrome` and `text` also come at 2x (`@2x`), cropped to their top-left corner
to keep the PNGs small. `shapes` and `styles` are cropped too and also come at 1.5x, where cells have
odd sizes, and in one theme at 2x.

## Running

```sh
cargo test -p lb_gui goldens::                       # compare
LB_GOLDENS=update cargo test -p lb_gui goldens::     # regenerate tests/goldens/<os>/
LB_GOLDENS_ONLY=review-dark,text-dark@2x ...         # only these scenes
LB_GOLDENS_OUT=/some/dir ...                         # also write every full frame there
LB_GOLDENS_EXTRA=1 ...                               # more 2x scenes, and every surface in both themes,
                                                     # languages and sizes (not stored; use with OUT)
```

A mismatch fails the test with one line per scene and writes `<scene>.actual.png` and
`<scene>.diff.png` (differing pixels in magenta over the faded frame) to `.scratch/goldens/`.
Look at them before regenerating: a golden should change only when the change is intended.

## Tolerance

- A pixel differs when one of its channels is more than 24 levels off (`CHANNEL_TOL`).
- A scene fails when more than 0.2 % of its pixels differ (`MAX_DIFF_FRACTION`).
- It also fails when more than 8 pixels differ within one 16x16 square (`MAX_TILE_DIFF`, squares every
  8 px), because a small control is lost in the share of the whole window. The smallest ones, a
  one-digit badge or an icon, are 19 pixels or more.
- And it fails when the average colour of 8 pixels next to each other in a row or a column is more than one level off
  (`STRIP`, `STRIP_TOL`). The rules above cannot see a faint fill (the active tab's background is five levels from the
  bar's), a one pixel border close to its background, or text that moved by a pixel.
- Goldens are stored exactly as rendered, about 4 MB in all.

`a_fault_in_any_control_is_noticed` takes the rectangles, borders, texts and icons of the `chrome` scene one at a time, leaves
them out, moves them by a pixel, makes them six levels brighter or a quarter paler, and expects the comparison to fail.
What 0.9.0 (averages of 8x8 squares) and this comparison notice, of the faults that change any pixel by more than two levels:

| Fault, in `chrome` and `chrome@2x`, dark | 0.9.0 | now |
|---|---|---|
| missing | 84 of 84 | 84 of 84 |
| one pixel lower | 27 of 30 | 30 of 30 |
| one pixel to the right | 27 of 28 | 28 of 28 |
| six levels brighter | 24 of 29 | 29 of 29 |
| six levels darker | 26 of 30 | 30 of 30 |
| a quarter paler | 25 of 28 | 28 of 28 |

`rendering_is_deterministic` renders the same scene twice and requires identical pixels.

## Platforms

Goldens depend on the system fonts, so they are per platform: only `tests/goldens/macos/` exists.
Elsewhere (and without a GPU adapter) the test prints `SKIP` and passes.

`tests/goldens/macos/SYSTEM` names the version of macOS they were made with; `LB_GOLDENS=update` writes it.
On another version the test says so and allows 16 levels instead of one (`STRIP_TOL_ELSEWHERE`): the
images of macOS 27 and 15 are the same to the pixel, on different graphics chips too, but for a few signs of the
system font such as ⌘. Regenerate only on the version that is named there, or all of them.
What these tests do not cover: presenting to a real window (the Metal surface, its colour
space and the compositor), animations over time, and the mouse hover states.

Scrolling by pixels has its own test, `render::scroll_tests`: at any offset a pane must show exactly
the pixels that a taller pane shows there. `render::boxdraw` tests check joins at many cell sizes.
