# ux (campaign 7, v0.7.0)

Owner of lb-gui `chrome/` (except ssh_prompt.rs and fleet.rs), settings, palette, layout picker,
i18n and a11y. Rule for this round: every surface coherent, reachable and finished, nothing new
visible by default.

## Audit

How: read every chrome, app, i18n and a11y file, then rendered the 42 v0.6 goldens (all pass at
baseline) and looked at them. A second pass rendered every state of
every surface (`chrome/surfaces.rs`, 45 states) in dark/English, light/Korean, and both at 440x300, and
looked at them on contact sheets.

| # | Defect found | What happened |
|---|---|---|
| 1 | `confirm_close_running`, `copy_on_select`, `option_as_alt`, `line_height` are documented settings that no code reads; `padding` is ignored (10x8 hard-coded) | Fixed: all five work, live. `scrollback_lines` was ignored by the server too, fixed for new panes. |
| 2 | Cmd+9 (`tab.goto` index -1, "last tab") goes to the first tab | Fixed (`goto_index`, test). |
| 3 | `cursor_blink` is on in the GUI when unset; the documented default is off | Fixed: off. |
| 4 | Hard-coded English in the GUI: connection banner, upload toasts, multi-line paste toast, history errors, "exit N", "ago" | Fixed; a test now fails on such text. |
| 5 | Korean says 창 for a pane in four strings and 패널 everywhere else; "방금 ago" in history rows | Fixed (five strings). Particles (을/를) follow the word before them. |
| 6 | Settings overlay covers 7 of about 50 options; no light/dark theme choice, no way to edit the rest | Rewritten: every option, checked and explained; a test compares the panel with the option list. |
| 7 | Accessibility tree: settings theme row is not actionable, server list and add form missing, activity and agents always report row 1 selected, sidebar is an empty group | Fixed: a11y/settings.rs, a11y/overlays.rs. |
| 8 | "Reload config" reloads the focused server's config, not the one the GUI uses | Fixed: the local server's. |
| 9 | Paste dialog has no focus ring or Tab order; toasts are not announced | Fixed. |
| 10 | Nothing honours reduced motion or increased contrast | Fixed: settings `reduce_motion`, `increase_contrast`; "auto" reads macOS. On Linux and Windows "auto" means off. |
| 11 | Palette lacks sessions, tabs, panes, layouts, hosts and settings; `config.edit` is not in it | Fixed; a test compares it with the list of actions. |
| 12 | `ladybird --help` says servers are added from the sidebar (it is Settings) | Fixed. |
| 13 | "Close server" in Settings removes at once, no confirmation or undo | Fixed: *Remove* asks in place. |
| 14 | Layouts have no GUI | Added: chrome/layouts.rs, app/layouts.rs. |
| 15 | Closing a tab or pane cannot be undone | Added: `undo_s` and `close.undo` in the server, a notice and a key in the GUI. |
| 16 | Quit drops pastes and uploads that are still being sent | Fixed: quitting asks when something is unfinished. |
| 17 | The input-method window sits at the pane cursor while a chrome text field has focus | Fixed: at the field's caret. Not tried with a real input method (that needs a window). |
| 18 | Settings content is cut at the bottom edge with nothing saying it scrolls | Fixed: faded edge; also in the palette and the layout list. |
| 19 | `ladybird.unbind` of a default key had no effect in the macOS app, whose own defaults differed from lb-config's | Fixed: the config's keymap is the whole keymap. |
| 20 | A server added by `lb connect` and removed in Settings came back at the next start; a new server's id could collide with a live one | Fixed. |
| 21 | The `app.quit` action did nothing outside the macOS menu | Fixed. |
| 22 | gui-servers.json (tokens) was written with default permissions first, then changed; errors were ignored | Fixed: `lb_remote::write_private`, errors shown. |
| 23 | A window without panes was blank, and a missing server looked like a hang | Added: chrome/empty.rs, and a notice while the connection is lost. |
| 24 | A theme picked in the palette was gone after a restart | Fixed: saved like one picked in Settings. |
| 25 | The config error notice covered the settings panel, which shows the same error | Fixed: not shown there. |
| 26 | Edge fades painted over the round corners of the panels | Fixed. |
| 27 | A question that starts on Cancel did not show it, next to a red button | Fixed: ring from the start. |
| 28 | Renaming a session showed a search icon and an empty field | Fixed: the present name, selected. |
| 29 | "Explain last failure" without an answer drew an empty box over the error | Fixed. |
| 30 | Agents overview rows without output had a blank second line | Fixed: the folder. |
| 31 | *Add* in Settings > Servers was the red button while the form was empty | Fixed. |
| 32 | Search fields ended in "…" in one place and not in others; the palette said "Type a command" | Fixed. |
| 33 | Faint text (where a pane is, times, empty lists, placeholders) was 2.2:1 to 2.5:1 and the focus ring 2.0:1 to 2.3:1 | Fixed: at least 3.3:1 and 3:1, with a test over the built-in themes. The faint text is still under the 4.5:1 that WCAG AA asks of small text; `increase_contrast` brings it over 4. |
| 34 | A narrow settings panel named one section above search results from all of them | Fixed. |
| 35 | Eight strings in the tables were used nowhere | Removed. |

## Decisions

- `confirm_close_running` is off by default, because a close can be undone.
- Deleting a layout asks instead of offering an undo: the server has no call to write a layout back.
- The first-run card shows when the home has no trace of a server or a window. No marker file.
- In the palette, places, layouts, hosts and settings appear only once something is typed.

## Tests whose expectation changed, and why

- `settings_tests.rs`: rewritten with the panel; the 18 old tests described the single-column layout.
- `input` `defaults_and_override`: a config without a key now means the key is unbound (item 19).
- `tabbar` `close_on_hover_only`: the close button sends the action `tab.close`, which can be undone.
- `chrome/ai` `palette_row_only_when_ai_is_enabled`: the query now also finds the setting
  "Explain failures"; the action itself must still be absent.
- `a11y` `paste_and_activity_overlays`: the focus follows the dialog's button instead of always *Paste*.
- lb-config `init_lua_untouched_after_set` (assurance's): the home holds init.lua and settings.lua, so two
  files, not one.

## Log

- Baseline: `cargo test -p lb_gui goldens::` 4 passed, 42 frames identical.
- lb-server: `undo_s` on `pane.close`, `tab.close`, `session.kill` and `close.undo` (src/closed.rs).
  A closed pane keeps its PaneRt and process, only the model forgets it, so nothing can attach or
  type into it. Tests: 6 unit, 3 against a real ladybirdd (tests/close_undo.rs).
- lb-server, lb-cli: `layout.rename`, `lb layout rename`. Test in tests/workspace.rs.
- lb-common `settings::OPTIONS`; lb-config checks with it. lb-gui: settings panel, app/close.rs,
  app/layouts.rs, chrome/{empty,layouts,toast,dialogs}.rs, palette sources, a11y/overlays.rs.
- chrome/surfaces.rs: every surface in one list, for the goldens, the fit test and the translation test.
  Checked that the translation test fails: with one label replaced by a literal it named the three
  scenes that draw it.
- Contrast of the derived colours measured with a temporary test, then `text_faint` and `focus_ring`
  changed. Right before that change all stored scenes matched within the tolerance, so the regenerated
  ones show this change. The stored `chrome-*` also had no "Overview" button in the sidebar, although
  0.6.0 draws one: the difference was under the 0.2 % of pixels that a scene may differ by.
  (For the text agent: that tolerance hides a small button.)
- Regenerated: the scenes with faint text or a focus ring, after looking at them on contact sheets.
  Not touched: text, shapes, styles, images, scrolled, hints, copymode, domains, activity, narrow-chrome,
  review-code, review-split-light, fleet-ko-light.
- First full workspace run: 1759 tests passed, 2 failed (837 table cases of one test binary passed besides), both races in the product rather than in the tests:
  - `pty::gfxread::tests::slow_read_does_not_block_other_panes` (lb-server, code unchanged since 0.6.0):
    one idle worker was counted for two panes. New test `one_idle_worker_is_not_promised_twice` failed
    before the fix and passes after it.
  - `a_started_server_keeps_its_token_and_files_private` (lb-cli, 1 of 6 runs): `lb open` read
    server.json as soon as the socket took a connection, before the file was written. Fixed by asking
    the server something first. Not reproduced on purpose, only reasoned from the code.
- Last run, after those fixes: `cargo clippy --workspace --all-targets -- -D warnings` clean,
  `cargo test --workspace --no-fail-fast` 1763 passed, 0 failed, 26 ignored, and the 837 cases.
- Not verified, because it needs a window or a person: VoiceOver itself, a real input method, and the
  live switch of the macOS motion and contrast settings.
