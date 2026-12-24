# Ladybird design

Ladybird should look calm. The terminal is the product, and the chrome exists only to get you to the right pane.

## Principles

- **Quiet by default.** You see a slim tab bar and your panes. The sidebar, status bar, picker, palette, activity and settings stay hidden until you ask for them.
- **One accent.** Ladybird red is used only for:
  - the caret, and what is selected in a field,
  - the number of what needs you,
  - the one button of a surface that goes on,
  - hint labels, and the cursor of copy mode.

  Everything else is neutral: the chosen row, hover, the focus ring, a switch that is on, progress. Red says that
  something is wrong or wants an answer. A test (`the_accent_stays_rare`) draws every surface and looks for it.
- **A sign has something to tell.** A pane where nothing happens has none, in no list.
- **Hairlines, not boxes.** Separators and outlines are 1 px. Fills are shades of the theme background.
- **Shadows only on things that float.** Overlays, tips and the find field get a shadow; nothing else does.
- **No decoration.** No gradients, no emoji, no icons where a word is clearer.
- **4 px grid.** All sizes and gaps are multiples of 4 (hairlines excepted). Geometry is snapped to whole pixels.
- **System UI font** for the chrome. The terminal uses the configured monospace font, and so does
  everything in the chrome that a program reads: code, commands, paths, branches, hashes and
  fingerprints (see [Monospace text](#monospace-text)). Shortcuts in menus and lists stay in the UI
  font, as the platform draws them.

## Tokens

The tokens live in `crates/lb-gui/src/chrome/style.rs`. All values are in logical px.

| Token | Value |
|---|---|
| Tab bar height | 36 (tabs 28, radius 6, gap 4, max width 220) |
| Traffic-light inset (macOS) | 78 |
| Sidebar width | 248 |
| Status bar height | 24 |
| List rows | 36 (palette and picker), 28 / 40 (sidebar, one or two lines), 52 (activity) |
| Radii | 6 (controls), 8 (find field), 12 (overlay panels) |
| Hairline | 1 |
| Overlay shadow blur | 24, falling 6 below the panel; half as strong at the edge, gone after 36 |
| Type sizes | 11 (hints, badges), 12 (tabs, secondary), 13 (body), 15 (titles, palette input) |
| Weights | Regular for most text, Medium for the active tab, titles, and what nobody has seen yet |
| Status dot | 6 |
| Icons | 14 |
| Buttons | 32 at the foot of a panel or a question, 28 in a header |
| A list without rows | 48, the room for the sentence that says so |
| Panels with a list | 600 wide (palette, picker, history, agents), or 720 (layouts, fleets, find in all panes); all begin at 12 % of the window's height, at least 44 and at most 100 |
| Palette | at most 9 rows |
| Activity width | 380 |
| Settings size | 720 x 520 (sections on the left; one column under 560) |
| Layout picker | without the drawing under 520 |
| Find in all panes | 28 a row; find field at most 360 |
| Notices | 480 at most, 12 above the bottom edge |

### Korean text

Letters that the interface font does not have come from the system's Korean font, in the same three weights
(`Fonts::ui_wide` in `render/text.rs`), and not from the terminal's font: a Korean title is as strong beside its text
as an English one.

### Monospace text

`Weight::Mono` and `Weight::MonoBold` draw with the terminal's font, shaping, fallback and glyph atlas
at any size. Every character takes one cell and wide ones two, so columns line up; the cell width at
a size is `measure("0", size, Weight::Mono).0`. The baseline and the line height are those of the UI font
at that size, so code can sit in a sentence. `render/mono.rs` does the column maths for painters, tests
and the review diff. Prose with inline code goes through `chrome/rich.rs`.

## Colour

The colours live in `crates/lb-gui/src/theme/mod.rs` as `Resolved`. Every chrome colour is derived from the theme's own `background`, `foreground` and `ui` fields, so user themes work in both light and dark. Dark or light is decided from the background's luminance, not from the declared `appearance`.

| Role | Dark derivation | Light derivation |
|---|---|---|
| `chrome_bg` (tab bar, status bar) | bg mixed 22 % toward black | bg mixed 3 % toward black |
| `surface` (overlays) | bg mixed 4.5 % toward fg | bg mixed 85 % toward white |
| `surface2` (inputs, buttons) | bg mixed 8.5 % toward fg | white |
| `hover` / `pressed` / `selected` | fg at 6 / 11 / 8.5 % alpha | fg at 5 / 9 / 7 % alpha |
| `scrim` | black at 38 % | black at 14 % |
| `shadow` | black at 50 % | black at 16 % |
| `text_faint` | muted mixed 14 % toward bg | same |
| `focus_ring` | text mixed 30 % toward `surface` | same |
| `accent_text` | white or black, whichever reads on the accent | same |
| `accent_fill` | the accent under `accent_text`, darker or lighter until the words on it have 4.5:1 | same |

Status colours come from `ui`:

| Status | Colour | Notes |
|---|---|---|
| working | neutral grey | pulses slowly (1.6 s period, redrawn at about 10 fps only while visible) |
| waiting | amber | |
| done | green | |
| failed | red | |
| idle | no sign | |

Each has two colours: `status()` for signs (dots, marks, icons) and `ink()` for words, which are also read on a tint of
that sign (`TINT`, 16 %).

### Contrast

A theme is made for a terminal, and what is quiet there is often too quiet for the small text of a window. So the colours
that the window writes with have floors (`Floors`): on every surface, and on a chosen row there. What does not reach its
floor is moved toward the text colour, no further than it takes. WCAG AA asks for 4.5 of text this size, and for 3 of
signs and outlines.

| | Usual | `increase_contrast` |
|---|---|---|
| text | 7 | 12 |
| muted text | 5.5 | 9 |
| faint text, status words | 4.5 | 7 |
| signs | 3 | 4.5 |
| lines on `surface` | 1.1 to 1.6 | at least 3 |

A test holds every built-in theme to it. The terminal's own colours, and the theme files, stay as they are.

Terminal decorations drawn by the core:

| Decoration | Colour |
|---|---|
| failed-block gutter mark (`gutter_failed`) | failed at 90 % |
| search match | waiting at 28 % (dark) / 30 % (light) |
| current search match | waiting at 62 % (dark) / 55 % (light) |
| link hover (`link`) | bright blue ANSI mixed toward fg |
| hint labels (`hint_bg` / `hint_text`) | accent / `accent_text` |
| what a hint label opens | the text at 12 % |

### Diff colours

The review diff derives its colours from the theme (`review/code.rs`, `Palette`):

- A removed or added row is `failed` or `done` at 13 % over the surface, its gutter at 22 %, changed words
  at 38 %.
- Keywords, types, functions, strings, numbers, attributes and keys take ANSI colours; comments are
  muted. Each is mixed toward the text colour until it has 4.5:1 on its row, changed words included.
- The `−` and `+` signs carry the meaning without colour.

### More contrast

With `increase_contrast` (or the macOS setting) `Resolved::with_more_contrast` raises the floors as in the table above,
and makes lines, the scrim and the tints of hover and selection stronger. Everything the terminal draws stays as it is.

### Built-in themes

| | Ladybird Night | Ladybird Day |
|---|---|---|
| background | `#141518` | `#fbfbfa` |
| foreground | `#d8dade` | `#1f2227` |
| cursor | `#e5484d` | `#d6343a` |
| selection | `#2c3039` | `#dde2ea` |
| accent | `#e5484d` | `#d6343a` |
| sidebar | `#111215` | `#f3f3f1` |
| border | `#26282d` | `#e2e2df` |
| muted | `#8b9099` | `#6b7079` |
| working | `#9aa1ad` | `#7b828c` |
| waiting | `#e0a43a` | `#b87809` |
| done | `#4fa864` | `#2f8a45` |
| failed | `#e5484d` | `#d6343a` |

The ANSI palettes are in `theme/presets.rs`. The server's built-in themes (lb-config) use the same values.

Until a theme is chosen the window follows the system: `theme_light` or `theme_dark`. Whoever sets `theme` has that one for
always, unless `follow_system_appearance` is set too. The window keeps both in `gui-theme.json`, so that its first frame
already has the right colours, before a server has answered.

## Surfaces

- **Tab bar.** Sits in the transparent title bar.
  - The active tab is the terminal background with a hairline; inactive tabs are muted text with a hover tint.
  - A status dot shows only when the tab isn't idle. Work has one after half a second, so that a short command does not
    flash, and the title does not move when a dot comes or goes. The close button appears on hover, and `+` follows the
    last tab.
  - Drag a tab to reorder it; double-click to rename it in place.
  - On the right: the key-mode pill (only when the status bar is off) and the needs-you badge, which opens Activity. When nothing needs you, the badge is a faint bell.
  - Its tip says what a tab has no room for: the whole title when it is cut, what its dot stands for
    (`claude · waiting`), and `repo · branch` with *uncommitted changes*. The tab title itself never shows git info.
- **Sidebar** (`sidebar.toggle`).
  - First the groups that have panes: *Needs you* (every pane), *Working* and *Done* (agents only; a shell has its
    sign in the tree below). *Needs you* has as many rows as the badge says.
  - Then *Sessions*, or with several servers the name of each: its sessions, their tabs, and the panes of split tabs.
  - A connected remote server shows its round-trip time in muted text (`42 ms`), or that it is reconnecting or not answering.
  - Agent panes get the agent mark, tinted by status. A row of two lines says below what it is about, or where it is:
    folder, tab, session, server, and a word they share only once.
  - A window of 496 or less has no room for it.
- **Overview of the agents** (`agents.overview`). Every agent of every server: who waits, who failed, who has finished,
  who works, and the rest. At the right what it needs and since when; below its name the question or its last line, else
  its folder. *Fleets* stands at the top right once there is one.
- **Fleets** (`fleet.open`). One task, and what each attempt made of it: its state, commits, files and lines, the verdict
  of the check, and the time. The buttons are about the chosen attempt. While it runs the main one goes to its pane; then
  it opens the review. *Pick files…* turns the page to its files, *Merge…* and *Clean up…* ask first.
- **Review** (`review.open`). The changed files of an agent's worktree on the left, the diff on the right, unified or side
  by side. *Approve*, *Request changes* and *Discard* always ask first, in the window's usual question, which `y` and `n`
  answer too. With several worktrees they stand in a row: the chosen one is always there, and `+3` says how many have no room.
- **History** (`history.open`). The commands of all panes, with what became of them, where and when. Enter pastes, Shift+Enter
  runs.
- **Runbooks** (`runbook.open`). A panel at the right of the panes with the steps of a Markdown file, beside the terminal
  that runs them.
- **Palette** (`palette.open`) and **picker** (`session.picker`). These are one component: a field over a fuzzy-ranked list.
  - The palette lists every built-in and Lua action with its key binding, each key mode, and the
    other themes. What you use often comes first; before that, the first nine rows are what most people need
    (`BUILTINS` in `chrome/finder.rs`). The chosen row also shows the name that `lb.bind` takes.
  - *Keyboard shortcuts* (`palette.keys`; typing "keys" finds it) leaves only the actions that have keys. Typing a
    chord, as in init.lua (`cmd+d`) or as it is shown (`⌘D`), finds what it does.
  - An agent's pane is found by the agent's name in English and Korean, whatever its title says.
  - Typing also finds sessions, tabs, panes, layouts, SSH hosts and servers, and every setting (by its
    label, its key in init.lua, or its English name). These are not in the list before you type, and
    the grey text says what they are.
  - The picker lists every session, tab and pane across all servers. The grey text says where: folder, tab, session,
    and the server when there are several.
  - A list that opens under a resting pointer has one highlighted row, the chosen one.
  - The same component also hosts Lua `ui.pick` / `ui.input`, plus `context.copy` / `context.send` (what to take, then which pane).
- **Activity.** A popover under the badge. First what needs you now, as many rows as the badge says, each with its
  question; below a line what happened before, the newest first. What nobody has seen yet is in Medium weight, the rest
  steps back. Nothing stands there twice: the event of a pane that still waits is the row above.
  A click goes to the pane; *Mark all read* is about what happened before.
- **Settings.** Sections on the left, one option per row: label, one line of explanation, control.
  - Every option of docs/config.md is here (`chrome/settings/rows.rs`; a test compares it with
    `lb_common::settings::OPTIONS`). Changes apply at once and are saved in settings.lua. An option set
    there can be reset to what init.lua or the default says.
  - A value that would not load is refused in place, with the reason under the row.
  - The search field finds options in every section.
  - Servers: connection state, remove, and an add form whose token field is masked.
  - While init.lua is broken, a box at the top says why and opens the file. The last version that
    worked stays in effect.
- **Layouts** (`layouts.open`). Saved layouts and those of init.lua, with a drawing of the selected
  one's tabs and splits. Panes that would start a command show it in the terminal's font.
  The sentence above the buttons says what opening does, and the main button says *Open and run* only
  when commands start. The other choice is always next to it. Save, rename and delete are in the same
  panel; delete asks, starting on *Cancel*.
- **Explain last failure** (`ai.explain`, only with `ai.enabled`). The command, the answer, and the command it suggests.
  A long answer opens at its first line and scrolls. Text that is still arriving is followed only after you
  scrolled to its end. A fade shows where there is more.
- **Notices.** One at a time at the bottom: *Closed … Undo* after a close, a config error, a short
  result, or a lost connection for as long as it lasts. A click hides a notice.
  - A lost connection says what happened and what to do, in plain words. The technical reason is in
    Settings, under Servers.
- **Questions.** Title, one sentence, *Cancel* and one button that names what it does. When going
  ahead loses something, the keyboard starts on *Cancel* and the ring shows it. Every question is drawn by
  `chrome/dialogs.rs`, also the one before a large paste, which has the first three lines below its sentence.
  - The button that goes on stands at the right, in the accent. One question is different: when the key of an SSH
    host has changed, *Refuse* has the accent, and keeps the place at the left where the safe answer always is.
- **Empty window.** Without a pane the window offers what to do next, with keys. When the server is
  missing it shows the reason and opens the log.
- **First run.** The very first window shows one small card at the bottom right: four actions with their keys,
  and two sentences about agents. It gets out of the way by itself.
  - A row leaves when its action was used, by whatever way, and the card with its last row, its cross, or the window.
  - It never covers text: as soon as a line would run below it, or a program takes the whole screen, it is gone.
    A small window does not show it.
  - It comes back only when asked for, whole, and stays until it is closed: *Getting started* (`welcome.open`) in the
    palette and in the Help menu.
- **Tips.** Resting on a button that has only a sign shows what it does and its key, after 0.6 s; the next one along the
  row comes at once. A click ends it. `Ctx::explain` in `chrome/tip.rs` is the only way to make one.
- **Menu bar** (macOS). Everything a newcomer looks for there, with the keys of the keymap: *Agents* has a menu of its
  own, *Help* has the keyboard shortcuts and *Getting Started*.
- **Find field.** Floats at the top right of the focused pane. It shows the match count (`3/41`), *All* (the same text in all panes), toggles for `.*` (regex) and `Aa` (case), ↑/↓ and close.
  - Enter and ↑ go to the match above, Shift+Enter and ↓ to the one below: a search starts at the newest line.
  - It follows the focus: another pane is searched at once, and find opened again searches the text it still has.
  - The count follows new output, at most ten times a second. The current match and the view stay where they are.
  - In a small pane ↑/↓ go first, then *All*, the toggles and the count. The text always has room.
- **Find in all panes** (`search.all`, or `search.open` twice). A field over the matches of every pane of every connected
  server, the focused pane first, the newest match first, at most 50 a pane; the head of a pane has its name, its place and the
  count. Enter or a click goes to the line, with the find field open on the same text. A server that could not be searched is
  named at the end of the list.
- **Pills** (key mode, copy mode, choosing by letters): 11 px on the surface with a hairline, never the accent. A mode is
  no alarm.
- **Status bar** (setting `status_bar`). One line: the mode pill, then `~/cwd · main*` (the star: uncommitted changes). The
  server's name stands before them when there are several, or when it is another machine, whose round-trip time or state
  follows it.

## Alignment

- Lists have three columns: 16 px from the panel's edge begin the title, the sign of the search field and rows without a
  mark; the middle of the marks is at 23; text beside a mark begins at 40. What stands at the right ends 16 px before the
  edge, the words of a button in a header too.
- In the sidebar every level has its text in one column, 16 px after that of the level above, and the sign of a row stands
  under the text of the level above it.
- A title and the smaller grey text after it share one baseline.
- Tabs that do not fit show a good part of the next one, never a sliver.
- A list of whole rows fades only below the text of its last row.
- Text that does not fit is cut with an ellipsis, or left out when half of it would mislead.
- No sentence ends with one lonely word: the lines above give it company, as long as that costs no further line.
- In Settings everything beside the list of sections stands on two edges: the search field, the labels and the
  explanations begin at the left one, the controls and the cross of the close button end at the right one.
- Rows of one list have the same number of lines. A fleet's attempt that has nothing to show yet says what it waits for.

## Interaction

- Every overlay is keyboard first:
  - arrows, Tab, ctrl+n/p, PageUp/PageDown, Enter and Escape;
  - text fields support cmd+a, alt/ctrl word deletion, cmd+backspace, readline ctrl+a/e/k/u/w, and IME preedit (drawn underlined at the caret, never committed early).
- A click on the scrim closes the overlay. A Lua prompt closes as cancelled.
- A new tab opens in the folder of the focused pane, like a split. What you make has the focus.
- `pane.move.*` swaps the pane with its neighbour; sizes stay.
- `agents.next` goes to the next pane that waits, on any server; when none does, to the next failure nobody has seen.
- Closing a tab, pane or session is undone with `close.undo`, for `undo_close_s` seconds. Its programs
  keep running until then, so nothing asks first unless `confirm_close_running` is on.
- Quitting asks only when a paste or an upload is not finished.

## Words

- Every string is in `i18n/en.rs` and `i18n/ko.rs`; a key without both does not compile. A test draws
  every surface in both languages and fails on a label that was written into the code.
- Buttons are verbs that say what happens. Labels and explanations are phrases without a full stop;
  sentences that tell what will happen or went wrong have one. Search fields have no ellipsis; an
  ellipsis on an action means it asks for something first.
- How long something took is written in one way everywhere: `2.4s`, `3m 05s`, `1h 02m` (`2.4초`, `3분 05초`).
- What the server says itself (why a pane waits or failed) is in the user's language too, through `i18n::reason`. A test
  compares its list with the server's source.
- Korean uses 창 for the window and 패널 for a pane, and noun endings for labels and explanations.
- A Korean particle never follows a name that is filled in, because its form depends on how the name ends when
  it is read aloud: a noun stands between (`{0} 패널을`, not `{0}을(를)`). A test refuses anything else.

## Accessibility

- The window is an AccessKit tree (`a11y/`): tabs, the sidebar as a tree, panes as terminals, and the
  open overlay as a modal dialog with the focus on what has the keyboard.
- Notices, questions, agents that need you and command results are announced.
- `chrome/surfaces.rs` lists every surface for the goldens, the fit test and the translation test. A new
  surface goes there.
- Hover tints are subtle, and a press darkens the tint a little more. Nothing animates in the chrome except the working pulse, and with `reduce_motion` not even that.
- Scrolling back moves by pixels (setting `smooth_scroll`): the rows follow a trackpad exactly, a
  wheel notch glides for about 0.15 s, and the rows always come to rest on a whole line. Jumps from
  the keyboard are instant. With `reduce_motion` the scrollback moves by whole lines.
- Programs that read the mouse, and the alternate screen, always get whole lines.

## Performance rules for the chrome

- Draw only when the core asks.
  - Animations request their next frame with `Intent::RedrawIn` (pulse about 10 fps, a tip's delay once). An idle window requests nothing.
  - A window that nobody sees (covered, minimized, on another space) draws at most once a second, and at once when it is seen again.
- New output is searched for the open find field without going through the scrollback again: only the lines that can have changed.
- A pane that scrolls by pixels reuses its rows and moves them, and asks for frames only until it rests.
- Text widths are measured once and cached (FNV-keyed, capped at 8192 entries, cleared when the scale changes).
- Steady-state frames do no per-row heap allocation. Lists are rebuilt only when an overlay opens or the model's signature changes. Fuzzy ranking reruns only when the query changes.

## Screenshots

`docs/screenshots/` is drawn by the real chrome and renderer without a window, at 2x, with invented content
(`goldens/scenes/shots.rs`). The space at the left of the tab bar is where macOS puts the window buttons.
Write them again after a visible change:

```sh
cargo test -p lb_gui screenshots -- --ignored
```

`docs/screenshots/linux/` holds captures of the app on Linux (docs/platforms.md).
