# access (v0.3.0): accessibility + localization

Owns: `crates/lb-gui/src/a11y/`, `crates/lb-gui/src/i18n/`. Small edits elsewhere are logged in docs/CONTRACT-CHANGES.md.

## Log
- 2026-12-23: read CAMPAIGN-3, ARCHITECTURE, DESIGN. Plan: accesskit 0.25 + accesskit_winit 0.34 (winit 0.30); i18n as a compile-time table checked by a const fn.
- i18n: `crates/lb-gui/src/i18n/` (mod.rs keys + const-fn table builder, en.rs, ko.rs, menu.rs for the macOS menu bar, tests.rs, fit_tests.rs). ~170 keys. Missing/duplicate/empty key = compile error. Locale is thread-local (parallel tests stay independent), set each frame from settings.locale; "auto" = AppleLanguages (NSUserDefaults), then LC_ALL/LC_MESSAGES/LANG (LANGUAGE list off macOS).
- Chrome converted: finder (palette titles via action name, keeps English in the fuzzy haystack), settings (+ Language row: Automatic | English | 한국어), sidebar, tabbar, toast, dialogs, activity, search, data::ago, events.rs activity titles; also orchestrate's "Agents" header and history's strings.
- Recorder measures wide chars as two cells; fit_tests draw 9 surfaces at 960x620 in Korean and English and fail on any chrome string cut with "…". PNGs (LB_PNG_DIR) inspected: palette, settings, sidebar, paste all fit.
- a11y: `crates/lb-gui/src/a11y/` (mod.rs adapter + action effects, tree.rs builder/diff, live.rs announcer, glue.rs App side, tests.rs). Tree validated with accesskit_consumer in tests (no window, no VoiceOver).
- Numbers (debug build): full tree of 4 panes x 50 rows = 211 nodes, 5.2 ms; a one-row change sends 1 node. Pane text re-read at most every 100 ms while active. Inactive: one `update_if_active` branch per frame.
- Lead request: history finder exposed (FinderKind::History, "Command history" / "명령 기록"; `history.open` palette title in both tables), tests `history_finder_is_a_list_with_a_focused_item`, `history_view_comes_from_the_real_finder`. Also paste confirmation (AlertDialog, Cancel/Paste buttons) and activity popover (list, click focuses the pane) in the tree.
- Release numbers: full 211-node tree 1.0 ms, one-row update 0.83 ms (sends 1 node).
- Final: lb_gui 347/348 (only latbench::echo_frame_stays_fast_under_flood, a timing test owned by latency, fails under machine load); lb_config green; clippy -D warnings clean for lb_gui + lb_config; my files fmt-clean.
