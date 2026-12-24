# Speed check

`bench/limits` runs the terminal's main jobs and compares what they cost with stored figures:

```sh
cargo run --release -p lb_limits             # 0: fine, 1: over a limit, 2: not checked
cargo run --release -p lb_limits -- search   # only the cases with "search" in the name, no check
LB_LIMITS=update cargo run --release -p lb_limits   # store the new figures
```

It counts instructions and heap bytes, not time. A busy machine changes the time a job takes by half
and more, but not the number of its instructions: five runs in a row stay within 0.1%. A case fails when it
needs 5% more instructions or 3% more memory than stored in `bench/limits/limits.json`.

- **Cases**: feeding plain, coloured, Unicode, TUI, link and image output, and small pieces; taking and
  restoring snapshots; reading all text; searching; compressing scrollback; resizing; the browser
  client's terminal, compiled natively; the heap of an empty, a full and a compressed pane.
- **When a case fails**: make it cheaper, or store the new figures and say in the change why the cost is
  worth it. Store them too after an improvement, or the check allows it to be lost again.
- **Another compiler** gives other figures. After an update of Rust, store them first, without
  other changes.
- **macOS only.** Linux and Windows do not let an ordinary program count its instructions. There the
  check says so and ends with 2, never with 0. Figures are kept for each system and processor.
- **What it does not see**: waiting, the GPU, and anything outside `lb_term` and `lb-web`. For those
  there are time measurements that check nothing: `cargo test --release -p lb_gui perfbench --
  --ignored --nocapture --test-threads=1` (start-up, frames, memory of a window with `LB_PANES`
  panes) and `cargo bench -p lb_term`.

With the figures of 0.7.1 stored, 0.8.0 fails in five cases: four snapshots (8% to 17%) and TUI output
in the browser (5%). That loss was found by hand at the time.

## v1.0: decomposed text

Find takes composed and decomposed text for the same. Rows without such marks cost what they did (`search`: 3,142 to 3,169
instructions per row). On a screen where nearly every row has marks or emoji (`search unicode`, new) a row takes 9,341
instructions, 6,090 in 0.9.0, where the text was not found.
