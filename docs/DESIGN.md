# Ladybird design

Ladybird should look calm. The terminal is the product, and the chrome exists only to get you to the right pane.

## Principles

- **Quiet by default.** You see a slim tab bar and your panes. The sidebar, status bar, picker, palette, activity and settings stay hidden until you ask for them.
- **One accent.** Ladybird red is used only for:
  - the caret and the focus ring,
  - the "needs you" badge,
  - the one primary button on a surface,
  - unread markers,
  - hint labels.

  Selection and hover are neutral.
- **Hairlines, not boxes.** Separators and outlines are 1 px. Fills are shades of the theme background.
- **Shadows only on things that float.** Overlays, tooltips and the find field get a shadow; nothing else does.
- **No decoration.** No gradients, no emoji, no icons where a word is clearer.
- **4 px grid.** All sizes and gaps are multiples of 4 (hairlines excepted). Geometry is snapped to whole pixels.
- **System UI font** for the chrome. The terminal uses the configured monospace font.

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
| Overlay shadow blur | 24 |
| Type sizes | 11 (hints, badges), 12 (tabs, secondary), 13 (body), 15 (titles, palette input) |
| Weights | Regular for most text, Medium for the active tab, titles and unread items |
| Status dot | 6 |
| Icons | 14 |
| Palette width | 600 (max 9 rows) |
| Activity width | 380 |
| Settings width | 560 |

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
| `text_faint` | muted mixed 38 % toward bg | same |
| `accent_text` | white or black, whichever reads on the accent | same |

Status colours come from `ui`:

| Status | Colour | Notes |
|---|---|---|
| working | neutral grey | pulses slowly (1.6 s period, redrawn at about 10 fps only while visible) |
| waiting | amber | |
| done | green | |
| failed | red | |
| idle | no dot on tabs; a faint dot in lists | |

Terminal decorations drawn by the core:

| Decoration | Colour |
|---|---|
| failed-block gutter mark (`gutter_failed`) | failed at 90 % |
| search match | waiting at 28 % (dark) / 30 % (light) |
| current search match | waiting at 62 % (dark) / 55 % (light) |
| link hover (`link`) | bright blue ANSI mixed toward fg |
| hint labels (`hint_bg` / `hint_text`) | accent / `accent_text` |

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

## Surfaces

- **Tab bar.** Sits in the transparent title bar.
  - The active tab is the terminal background with a hairline; inactive tabs are muted text with a hover tint.
  - A status dot shows only when the tab isn't idle. The close button appears on hover, and `+` follows the last tab.
  - Drag a tab to reorder it; double-click to rename it in place.
  - On the right: the key-mode pill (only when the status bar is off) and the needs-you badge, which opens Activity. When nothing needs you, the badge is a faint bell.
  - Hovering a tab for 0.6 s shows `repo · branch` with a dirty dot. The tab title itself never shows git info.
- **Sidebar** (`sidebar.toggle`).
  - First the groups that have panes: *Needs you*, *Working*, *Done*.
  - Then *Sessions*: each server (with its connection state), its sessions, their tabs, and the panes of split tabs.
  - Agent panes get the agent mark, tinted by status. Two-line rows show `repo · branch` and a dirty dot.
- **Palette** (`palette.open`) and **picker** (`session.picker`). These are one component: a field over a fuzzy-ranked list.
  - The palette lists every built-in and Lua action with its key binding, each key mode, and the other themes.
  - The picker lists every session, tab and pane across all servers.
  - The same component also hosts Lua `ui.pick` / `ui.input`, plus `context.copy` / `context.send` (what to take, then which pane).
- **Activity.** A popover under the badge, newest first. Unread items are Medium weight with an accent dot. Click an item to jump to it; *Mark all read* clears them.
- **Settings.** Contains:
  - the theme list (applies live),
  - font size,
  - servers: connection state, remove, and an add form whose token field is masked,
  - *Reload config*.
- **Find field.** Floats at the top right of the focused pane. It shows the match count (`3/41`), toggles for `.*` (regex) and `Aa` (case), ↑/↓ and close. Enter and Shift+Enter step through matches.
- **Paste confirmation.** Shows the size, a three-line preview, and *Cancel* / *Paste*.
- **Status bar** (setting `status_bar`). One line: the mode pill, then `server · ~/cwd · branch` and a dirty dot.

## Interaction

- Every overlay is keyboard first:
  - arrows, Tab, ctrl+n/p, PageUp/PageDown, Enter and Escape;
  - text fields support cmd+a, alt/ctrl word deletion, cmd+backspace, readline ctrl+a/e/k/u/w, and IME preedit (drawn underlined at the caret, never committed early).
- A click on the scrim closes the overlay. A Lua prompt closes as cancelled.
- Hover tints are subtle, and a press darkens the tint a little more. Nothing animates except the working pulse.

## Performance rules for the chrome

- Draw only when the core asks.
  - Animations request their next frame with `Intent::RedrawIn` (pulse about 10 fps, tooltip delay once). An idle window requests nothing.
- Text widths are measured once and cached (FNV-keyed, capped at 8192 entries, cleared when the scale changes).
- Steady-state frames do no per-row heap allocation. Lists are rebuilt only when an overlay opens or the model's signature changes. Fuzzy ranking reruns only when the query changes.

## Screenshots

`docs/screenshots/` holds real captures of the running app (`night-*`, `day-*`; the local hostname and socket path are painted out) and offline renders of surfaces that are awkward to trigger by script (`preview-*`, drawn by the same chrome code through a tiny-skia painter).
