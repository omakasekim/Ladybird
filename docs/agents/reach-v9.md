# reach, v0.9.0: browser, sharing, attention

Log of the work on lb-web, share and attention in campaign 9. The newest step is last.

## 1. Margins, protected cells and rectangles in the browser

- `emu/margins.rs` and `emu/rect.rs` do on lb-web's grid what `lb-term/src/margins.rs` and
  `rect.rs` do on alacritty's, under the same function names. Protection is the top bit of a
  cell's `fg` (all 16 flag bits are taken) and never reaches the page.
- Still a snapshot: national sets, G2/G3 shifts, DECSTR, XTSAVE/XTRESTORE, LNM, mode 45 at a left
  margin (a snapshot does not say which rows wrapped at a margin), sixel, iTerm2, odd colours.
- Synchronized updates (mode 2026) are parsed at once; only the drawing waits. vte held the bytes
  back, but images and the functions above run at their place in the stream.
- Proof: `margins_protection_and_rectangles_are_drawn_here` and `reverse_wraparound_is_drawn_here`
  compare every cell and the cursor with lb_term after every token, packets cut at random places,
  and fail when a snapshot is asked for. 30000 cases each passed (`LB_WEB_FUZZ=30000`).
- Changed expectation: `ordinary_output_asks_for_nothing` said that margins ask for a snapshot.
  They no longer do; that was the task.
- Changed expectation: the Node test for synchronized updates said that the grid stays old while one
  is open. The grid is current now and `in_sync` holds the drawing; the test checks both.

Bugs found on the way, all shown in the v0.8.0 wasm or by a red test before the fix:

| bug | test |
|---|---|
| lb_term: the second half of a protected flag or VS16 emoji was not protected, so DECSED erased it (`!` on bitflags drops unknown bits) | `rect::tests::a_protected_cluster_stays_whole` |
| lb-web: after 65535 combining marks on one line that never scrolls, new marks were lost | `marks_do_not_run_out_on_one_line` |
| lb-web: an image inside a synchronized update was placed at the cursor from before it | `images_in_a_synchronized_update_are_in_order` |
| lb-web: `CSI > Ps s` was taken for DECSLRM while DECLRMM is on | `other_sequences_that_end_in_s_leave_the_margins` |
| lb-web: a row whose last cell was printed again still counted as wrapped, so a copy lost the line break | `a_row_that_no_longer_wraps_is_copied_with_a_break` |

Parser speed, WASM under Node, 8 MB each, median of 7, MB/s (three alternating runs):

| | v0.8.0 | now |
|---|---|---|
| plain | 70.1, 70.5, 70.2 | 70.4, 68.4, 69.3 |
| colour | 90.3, 90.2, 93.6 | 95.6, 91.9, 95.0 |
| cursor-addressed | 68.2, 67.0, 70.3 | 68.1, 66.9, 66.7 |
| synchronized | 83.1, 81.6, 82.2 | 82.4, 81.8, 80.9 |
| inside margins | a snapshot for every burst | 36.5, 35.7, 37.8 |

## 2. A path behind a reverse proxy

- `hosts.rs`: entries are `name[:port][/path]`. The guard compares the name only, as before. The path
  comes from the list, never from the request.
- The page, its manifest and its service worker use relative addresses. Storage keys and the cache
  name carry the path, except at `/app/`, where they are as they were.
- Changed expectations: `/app` was 200 and is 307 to `/app/` (`tests/proxy.rs`, `tests/web.rs`), and links
  are `/app/#token=` (lb-cli tests, e2e). Relative addresses resolve wrongly without the slash.

## 3. Vanished pages

- WebSocket pings from the server, for pages only (they offer the subprotocol `ladybird`). Silent for
  40 s: off the list. 5 minutes: closed. No timer runs while no page is connected.

## 4. Answering

- Changed expectation: `tests/redteam.rs` has a list of what a guest may call at all, and it stopped at
  `attention.list`. A guest may call it now, for the panes of its share; the test still checks that
  nothing of another pane is in the answer, and that `attention.answer` fails there.
- `ask.rs` reads the question, `attention.answer` types the answer; docs/attention.md has the rules.
- Bug found by the browser test: an answered question stayed `waiting` when the agent's next output
  came within the echo window. `status::tests::a_question_that_is_gone_after_the_answer_waits_no_more`
  was red before the fix in lb-term `status.rs` ("left: Waiting, right: Working").

## 5. Fleets in the browser

- Read-only, from `fleet.list`, for the owner. No new right for anybody; two server tests hold that.

## 6. Final checks

- Browser: 197/197 (149 at the start), jsdom smoke 39/39. Page: 143,918 B gzipped (v0.8.0: 136,296 B).
- lb_web, lb_server, lb_term, lb_cli: 941 passed, 1 failed (`tests/redteam.rs`, see section 4). After the
  change to its list the server suites that touch this work were run again and passed; the full set
  of the four crates was not repeated.
- The first page version threw on jsdom, which has no `<dialog>.close()`; it is now called only when open.

## 7. Lead review: nobody approves what they were not shown

- Found by the lead: `ask.lines` was the last 20 rows, cut at 400 columns, without a word about it. Now the
  whole screen, and `cut` when the beginning of the question may be missing. Rules and reasons:
  docs/attention.md, "Is that all of the question?".
- Also found: an id stayed good after somebody had typed at the pane; a choice that goes on in a second row
  lost it on its button; in a menu without numbers, a typed "no" and its Enter took the marked "Yes".
- `tests/ask.rs` was run on the code before: 6 of 6 failed. The page checks in `e2e/v9.mjs` ("whole: ...") failed
  with the old page on the new server where they concern the page.
- Changed on purpose: an empty `text` was the Enter key and is refused now; `enter: true` is the way.
- Reading the whole screen brought one of its own: an answered menu left on the screen would have given its
  digits as the choices of a newer question below it. `ask::tests::an_old_menu_is_no_offer_for_a_new_question`
  was red before the rule that only hints may follow a menu.
- Final runs after this: browser 211/211, jsdom smoke 39/39, lb_server and lb_cli 538 passed, 0 failed. Page:
  146,035 B gzipped.
