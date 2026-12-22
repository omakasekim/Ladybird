# Bidirectional and complex-script text

Ladybird shows Hebrew, Arabic and other right-to-left text in the right order, and joins and
shapes Arabic, Devanagari and Thai across cells. Few terminals get this right because the grid
model fights it: a program puts characters in cells, one per wcwidth column, in the order it
writes them (logical order). This page describes what Ladybird does with that grid and where
it stops.

The design follows the Terminal WG recommendation
[BiDi in Terminal Emulators](https://terminal-wg.pages.freedesktop.org/bidi/) by Egmont
Koblinger, as far as a cell grid shared with a multiplexer server allows.

## Display order (implicit mode)

- The grid stays logical. Cursor movement, the cursor position reports, selection, copied
  text, search and the server's snapshot all work in logical columns, as before.
- At render time only, each row with right-to-left content is reordered with the Unicode
  Bidirectional Algorithm (UAX #9, crate `unicode-bidi`), using the paragraph direction
  below. Characters with the Bidi_Mirrored property (`(`, `[`, `<`, `«`, ...) are drawn
  mirrored in right-to-left runs.
- A wide character (CJK, emoji) moves as one unit of two cells.
- The cursor is drawn on the visual position of its logical cell. A mouse click or drag is
  mapped from the visual column back to the logical cell under it, and in a right-to-left cell
  the visual right half is the logical start of the cell. So dragging across a Hebrew word
  selects that word, and the copied text is in logical order. A selection that crosses a
  direction change is a logical range, so it can look non-contiguous on screen; this is the
  behaviour the recommendation asks for.
- Mouse reports to programs use logical columns.

Rows with no right-to-left character are never analysed: the check is one comparison per cell
(`lb_term::bidi::row_needs_bidi`), so Latin output pays nothing measurable (see "Throughput"
below).

## Settings

```lua
ladybird.set { text = { bidi = "implicit" } }   -- default
ladybird.set { text = { bidi = "off" } }        -- never reorder
```

`lb config set text.bidi off` writes the same thing to settings.lua. Shaping (below) stays on
with `off`.

## Control sequences

| Sequence | Meaning | Status |
|---|---|---|
| `CSI 8 h` (BDSM set) | implicit mode: the terminal reorders (default) | supported |
| `CSI 8 l` (BDSM reset) | explicit mode: the program has already put the text in visual order; no reordering | supported |
| `CSI 8 $ p` | DECRQM for BDSM: `CSI 8 ; 1 $ y` implicit, `2` explicit | supported |
| `CSI 0 SP k`, `CSI 1 SP k` (SCP) | paragraph direction left-to-right (0 = default = LTR) | supported |
| `CSI 2 SP k` (SCP) | paragraph direction right-to-left: rows are right-aligned | supported |
| `CSI ? 2501 h/l` | autodetect the paragraph direction from the first strong character, falling back to the SCP direction | supported |
| `CSI ? 2500 h/l` | mirror box-drawing characters (`┌` ↔ `┐`, `├` ↔ `┤`, `▌` ↔ `▐`, ...) in right-to-left runs | supported, common box characters only |
| `CSI ? 2500 $ p`, `CSI ? 2501 $ p` | DECRQM | supported |
| SCP's second parameter (update mode) | | ignored |
| SPD, SRS, SDS, SIMD and the other ECMA-48 presentation controls | | not supported (consumed) |

RIS (`ESC c`) resets all of these. The modes are part of the snapshot a client receives on
attach, so a pane in explicit or RTL mode looks the same after reattaching.

## Shaping

Arabic letters take a different form depending on their neighbours, Devanagari combines
consonants into conjuncts and draws the vowel sign I before its consonant, and Thai stacks
marks. A grid with one glyph per cell gets all of these wrong.

So a run of cells in one of these scripts (same font, style and colour, and neighbours in both
visual and logical order) is shaped as one string with swash, and each shaped cluster is drawn
over the cells its characters occupy:

- Arabic, Syriac, N'Ko, Mongolian (joining scripts) and Devanagari, Bengali, Gurmukhi (scripts
  with a headline): each cluster is scaled horizontally to fill exactly its cells, so the
  joining strokes and the headline meet at the cell edges. Lam + alef becomes one ligature
  over its two cells.
- Gujarati, Oriya, Tamil, Telugu, Kannada, Malayalam, Sinhala, Thai, Lao, Tibetan, Myanmar,
  Khmer: a cluster is shrunk only when wider than its cells, otherwise centred.
- Hebrew needs no cross-cell shaping: its points are zero-width and drawn with their letter.

The run is fed to the shaper in reading order: right to left on screen for Arabic, so in
explicit mode (text already in visual order) the joining is still correct.

macOS fonts used by the fallback, before Arial Unicode (which has the letters but not the
joining and conjunct forms): SF Arabic, Geeza Pro, Arial Hebrew, Kohinoor Devanagari, Thonburi UI. On Linux
DejaVu Sans and the Noto families found by fontconfig.

## Widths and graphemes

Cell widths stay wcwidth (`unicode-width` 0.2, Unicode 16), the widths readline, zsh, vim and
the kernel line discipline also use, so cursor positions agree with the program:

- zero-width marks (Hebrew points, Arabic harakat, Devanagari virama and vowel signs above or
  below, Thai tone marks, ZWJ/ZWNJ, the bidi controls) join the previous cell;
- spacing marks such as Devanagari vowel signs I and AA (`ि`, `ा`) and Thai SARA AM (`ำ`) take a
  cell of their own, and shaping draws the whole syllable over its cells.

No width or grapheme table needed a change for these scripts. `lb_term` tests
(`bidi_tests::rtl_and_indic_marks_follow_wcwidth`) pin the cell layout.

## Limits

- Each row is its own paragraph. The recommendation joins soft-wrapped lines into one
  paragraph; here a long RTL line that wraps is reordered row by row, and autodetection looks
  at each row on its own.
- The modes are terminal-wide, not stored per paragraph as the recommendation suggests, so
  changing SCP also changes the direction of rows already on screen.
- Programming ligatures (`font.ligatures`) are not drawn on rows that are reordered.
- The block cursor redraws its cell's character on its own, so on an Arabic letter it shows
  the isolated form while the rest of the word stays joined.
- Quick-select hint labels and the copy-mode cursor are placed by logical column, which on
  reordered rows can be away from the text they label.
- Scaling a cluster to its cells changes the letter widths: Arabic in a monospace grid looks
  more even (and less calligraphic) than in proportional text. Very wide Arabic glyphs are
  compressed. Nastaliq fonts are not handled.
- Hebrew points go through the per-cell cluster path. With fonts that position them by GPOS
  (Arial Hebrew, SF Hebrew) they sit right; DejaVu Sans (the Linux image's only Hebrew font)
  draws holam on vav away from its letter (seen in the Linux container frames).
- The web client (lb-web) does not reorder yet.

## Throughput

Release build, offscreen, 120x40 grid filled from the perfbench corpus (Latin, SGR colours,
CJK; no right-to-left text), `render/bidi_tests.rs perf_bidi_row_overhead`:

| Full-screen rebuild | ms |
|---|---|
| Latin/CJK, `text.bidi = "implicit"` | 0.147 |
| Latin/CJK, `text.bidi = "off"` | 0.144 |
| the two per-row checks alone (bidi + complex script) | 0.011 |
| every row Hebrew + Arabic + numbers, implicit | 0.694 |
| the same rows, off (shaping only) | 0.185 |

No Latin row is reordered or shaped; the difference between implicit and off is within
noise. Rows are only rebuilt when they change, so these costs are per changed row, not per
frame.
