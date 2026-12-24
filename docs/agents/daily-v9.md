# daily, campaign 9 (v0.9.0)

How: `app/drive.rs` runs the real `App` against a real server in a folder of its own, without a window. Keys, IME, mouse and
wheel go in where winit's events do, frames are drawn into an image. The walk below was done by keyboard in English and Korean at
1100x700 and once at 440x300, and every picture was looked at. What stayed is `app/drive_tests.rs` (8 tests).

## 25 tasks

| # | Task | Before | Now |
|---|---|---|---|
| 1 | First start | first card, prompt; good | same |
| 2 | Split | cmd+d; same folder; good | same |
| 3 | Move focus | cmd+alt+arrow; good | same |
| 4 | Find in the pane | cmd+f, type; Enter jumped from the newest match to the oldest | Enter goes up from the newest; ↑/↓ too |
| 5 | Find, then change panes | count of the other pane, Enter did nothing | the pane in focus is searched |
| 6 | Find again | the old text was there, nothing was searched until it was typed again | searched at once |
| 7 | Find where something was printed | not in the window; `lb search`, then look for the pane by hand | cmd+f twice, type, Enter |
| 8 | Copy with the mouse, paste | good | same |
| 9 | Copy with the keyboard | cmd+shift+x, `kVy`; good | same |
| 10 | Paste several lines | asked when the program has no bracketed paste; good | same |
| 11 | Rename a tab | cmd+p, "rename", Enter, name, Enter; Korean good | same |
| 12 | Move a pane | impossible; the palette found nothing for "move" | cmd+alt+shift+arrow, or "move" / "이동" in the palette |
| 13 | New tab | opened in the home folder; cd again | opens where you are |
| 14 | New session | made, but the old one stayed on the screen | shown at once |
| 15 | Close and bring back | cmd+w, cmd+shift+t; good, but Activity said "Request failed: no pane p3" | nothing in Activity |
| 16 | Zoom a pane | cmd+shift+enter; good | same |
| 17 | Change the font size | cmd+= and cmd+0; good | same |
| 18 | Change the theme | cmd+p, "theme nord", Enter; good | same |
| 19 | Change a setting | cmd+, or type its name in the palette; good | same |
| 20 | Go to a pane | cmd+o; panes all called "zsh" looked the same | the folder is next to the name |
| 21 | See what runs | cmd+b; every shell was there twice and pushed the tree down | groups list agents, the tree lists everything |
| 22 | Start an agent | type it, or `lb agent spawn`; good | same |
| 23 | Go to the agent that waits | badge, cmd+j, Enter; or a click in the sidebar | cmd+shift+j |
| 24 | Run an old command again | cmd+y, type, Enter; good | same |
| 25 | Server gone and back | notice, comes back alone; good | same |

At 440x300 the find field drew its text, count and buttons over each other. Now ↑/↓, *All*, the toggles and then the count go,
in that order, and the text keeps its room.

## Bugs, and the test that fails without the fix

I took each fix out, ran the test, saw it fail, and put the fix back:

- Find kept the count of another pane and searched nothing when opened again: `find_in_the_pane`.
- Enter went to the oldest match: `find_in_the_pane`, and `enter_and_shift_enter_emit_search_step`.
- `pane.reveal` / `lb search --jump` used the server's line numbers as the window's (they differ after a reconnect or a clear), and
  did nothing for a pane of a tab not shown yet: `reveal_a_line_of_another_tab` (seen failing for the line numbers).
- "Request failed" after a close: `panes_and_tabs`.
- New tab in the home folder, new session not shown: `panes_and_tabs`.
- The find field in a small pane: `a_small_pane_drops_buttons_before_text`.
- The focus could jump back for a moment: a state sent before the server heard of the change was taken as newer. Keys typed
  then would go to the pane before, and on a slow connection the moment is a round trip. Seen when `find_in_the_pane` failed in a full
  run under load. `an_old_state_does_not_take_the_focus_back`.
- Panes of one name: `panes_of_one_name_are_told_apart`.

## Find in all panes

- `search.all`, or `search.open` twice. `app/find_all.rs` (what to ask, the jump), `chrome/find_all.rs` (the list).
- Asks every connected server 120 ms after the last key, one request at a time per server; a late answer to an old text is dropped.
- Server: `per_pane` and `span`. Before, `limit` took the oldest lines of the first panes, so one noisy pane hid the others.
- The jump waits until the pane is attached and has its size, maps the server's line to the window's, puts it in the middle and opens
  the find field on the same text.
- Time in the server, release build, 8 panes with 10,000 lines each, 50 newest per pane, machine busy with builds, 3 runs each:
  no match 135 to 197 ms, 80 matches 92 to 134 ms, 80,184 matches 138 to 204 ms (55 KB answer).
- Korean: searched when the syllable is committed, not while it is composed. Lines are cut by cells, so wide characters stay whole.

## Removed or simplified

- Shells in the sidebar's *Working* and *Done* groups: each had a second row in the tree. *Needs you* still lists every pane.
- `lb.bind` names on every palette row: only the chosen row has one. What tells rows apart (*Setting · Appearance*, *Layout*, places)
  stays on all of them.
- The second highlight under a pointer that only rests where a list opens.

No option, action or key was removed; old config files load as they did (new actions only).

## Changed expectations

- `enter_and_shift_enter_emit_search_step`: Enter is -1 (older). The first match shown is the newest, so forward wrapped to the top.
- `groups_then_tree`: a shell that is done is not listed; an agent that is done is.
- `korean_surfaces_show_korean`: the sidebar's fixture has no agent that is done, so *완료* is not on it.

## Goldens

All were opened and looked at.

- `chrome-*` (4), `attention-*`, `agents-*`, `ui-contrast-*`: the sidebar lists `cargo run` and `deploy` once.
- `palette-dark|light|ko`, `ui-palette-search-dark`: names on the chosen row only.
- `ui-picker-light`: folder in the grey text.
- `search-dark|light`: *All*; the field is 360 wide (was 340) to keep the room for text.
- New: `ui-find-all-dark`, `-ko-light`, `-ko-narrow-dark`, `-narrow-light`, `-older-light`, `-none-ko-dark`, `ui-search-ko-narrow-dark`,
  `ui-search-narrow-light`.

## Contrast, keyboard, Korean

- `a_marked_match_reads`: text on a marked match is at least 4.5:1 in every built-in theme, on a plain and on the chosen row.
- Find in all panes, by keyboard: arrows, PageUp/PageDown, Enter, Escape; the list is in the accessibility tree. `.*` and `Aa` are
  buttons for the pointer, as in the find field.
- Every new label is in both languages (`i18n/fit_tests.rs`).

## Open

- Korean text stored decomposed (NFD: file names made by some Mac programs, in `ls`) is not found by typing it. Checked: `가` finds
  U+AC00, not U+1100 U+1161, both in the pane (lb-term's search looks at the first character of a cell) and in `search.scrollback`.
- The count of the find field does not grow with new output until the text changes.
- The palette finds nothing for "claude" and "keys".
- The status rules call a fresh, idle shell "working".
- The notice for a lost connection shows the path of the socket.
- docs/screenshots of the sidebar, palette and find field show v0.8.
