# Benchmark results: Ladybird vs Ghostty, Rex and Pi

Everything here was measured on one machine on 2026-12-22. The tools are the same for every
product: the scripts in [`baselines/`](baselines/) take a product adapter, and Ladybird
runs through [`adapters/ladybird.sh`](adapters/ladybird.sh). Nothing is estimated. Every cell
comes from a result file listed under "Raw data".

## Summary

Times are median (min). Lower is better everywhere. **Bold** marks the best product in each row.

| Metric | Ladybird 0.1.0 | Ghostty 1.4.0 | Rex 1.0.1 |
|---|---|---|---|
| Launch → window on screen (n=10) | **0.216 s (0.189)** | 0.323 s (0.293) | 0.314 s (0.277) cold |
| Launch → shell live in the pane (n=10) | **0.248 s (0.226)** | 0.275 s (0.249) | 0.662 s (0.533) cold |
| `cat` 100 MiB mixed text, inside the terminal (n=5) | 0.986 s (0.936), 106 MB/s | 0.718 s (0.683), 146 MB/s | **0.658 s (0.652)**, 159 MB/s |
| `yes \| head -c 500M \| cat` (n=5) | 11.30 s (**7.60**) | **10.21 s** (9.98) | 13.31 s (11.12) |
| `phys_footprint`, 1 pane, all product processes | **56.4 MiB** | 156 MiB | 135–142 MiB |
| `phys_footprint`, 10 panes | **153.1 MiB** | 246–258 MiB | 169–174 MiB |
| Idle CPU over 30 s, 1 pane | **0.03 %** | 0.47 % / 0.37 % | 1.00 % / 0.87 % |
| Idle CPU over 30 s, 10 panes | 1.00 % | **0.20 % / 0.27 %** | 1.00 % / 0.97 % |
| Key → composited frame (n=60, 60 Hz display) | 13.6 ms, p90 **16.7** | **12.9 ms**, p90 31.2 | 13.4 ms, p90 14.4 |

Where a cell has two values separated by "/", they are two separate runs. The Ghostty and Rex
numbers are from [`baselines/BASELINES.md`](baselines/BASELINES.md).

**Pi 1.11.0** is a TUI agent (a single Node.js process) rather than a terminal, so only its own
start-up and memory were measured: 0.199 s to draw its prompt, 80–130 MiB RSS. See BASELINES.md.

### What this says, plainly

- **Ladybird is faster where it starts:** the window appears about 100 ms sooner than in Ghostty
  or Rex, and a live shell is ready sooner than in either.
- **It uses less memory:** about a third of Ghostty's footprint with one pane, and less than either
  with ten. The server alone has a `phys_footprint` of 21 MB with 10 idle shells (`server.sh` below).
- **It is slower at raw throughput.** `cat` of 100 MiB takes about 37 % longer than in Ghostty
  and 50 % longer than in Rex. The `yes` test is close to Ghostty, with a better best run and a
  worse median, but those runs were noisy (load went from 4.2 to 6.2 during them).
  The server is not the limit. With no GUI attached it drains the same `cat` in 0.635 s and the
  `yes` test in 5.6 s, both faster than Ghostty (see the table below). The cost is in the
  server → GUI path: the GUI parses every byte again for the visible pane, and back-pressure from
  the client slows the pty drain. This is the main open performance item.
- **Idle CPU with 10 panes is 1 %, the same as Rex and above Ghostty's 0.2 %.** With one pane it
  is 0.03 %. Something in the GUI wakes up for each visible pane. This is the second open item.
- **Key latency** has a median within one 60 Hz frame of Ghostty's and Rex's. Its p90 of 16.7 ms
  is the most consistent of the three.

The goal of beating Ghostty on every row is **not met yet**. Throughput and 10-pane idle CPU
are still behind.

### Since then

The table has not been measured again as a whole. What changed after 0.1.0, each measured on its own:

- **Parsing** (0.1): 2.2 times as fast as the build in the table on mixed output, 2.4 to 3.3 times on ASCII.
- **Server** (0.2, 0.4): 50 panes need 11 threads instead of 206, and an idle server without panes does
  not wake up at all.
- **Typing while another pane floods** (0.3): the slowest 1 % of keys took 17 to 176 ms to a finished frame and take
  1.3 to 5.2 ms, in three of five runs on a busy computer; about 20 ms in the other two.
- **Memory of a full scrollback** (0.7), panes of 80x24 with 10,000 lines: 1 pane 26.5 → 5.2 MiB, 20 panes
  410 → 36 MiB, 100 panes 2018 → 168 MiB ([docs/ARCHITECTURE.md](../docs/ARCHITECTURE.md#memory)).
- **Attaching** to a pane with 10,000 lines (0.9): 15 → 3.0 ms. Searching them: 10.4 → 1.3 ms.
- **A window whose server is behind a slow connection** (2.0), 100 KB/s: its first pane is there after 0.41 s instead of 7.9 s
  ([below](#slow-connections)).

A change that makes the terminal need more instructions or memory than the stored limits fails a check before a release
([docs/speed.md](../docs/speed.md)).

## Slow connections

How long the window waits when its server is on another computer. The connection in between lets 50 or 100 KB through in a
second, and an answer takes at least 150 ms. Medians of three runs each, the two in turns: 1.0.0 → 1.0.0 with the change that
came with 2.0.0. [docs/speed.md](../docs/speed.md#slow-connections) has the command.

Two panes side by side have 10,000 lines of a build log each, and a third one is in another tab. The window is the real one without
a screen, in a build without optimisation.

| Seconds until | 50 KB/s | 100 KB/s |
|---|---|---|
| the first pane is there | 16 → 0.48 | 7.9 → 0.41 |
| both panes are there | 26 → 0.53 | 13 → 0.43 |
| another tab is there, for the first time | 15 → 0.26 | 7.9 → 0.22 |
| the first tab is back | 25 → 0.01 | 13 → 0.02 |
| the prompt, after ctrl+c out of `yes` | 9.3 → 0.55 | 3.4 → 0.78 |
| the prompt, after ctrl+c out of random letters | 8.5 → 1.6 | 5.5 → 0.66 |
| the panes are current after a broken connection | 18 → 0.36 | 9.0 → 0.31 |

`yes` prints one line without end, which compresses well; random letters hardly do.

| KB sent, all in all, | 50 KB/s | 100 KB/s |
|---|---|---|
| to open the window | 1,274 → 26 | 1,276 → 26 |
| after the broken connection | 869 → 7.2 | 870 → 15 |

While the runs at 50 KB/s went on, other programs were being compiled; at 100 KB/s none were. `lb attach` and `lb ssh` were
not compared with the version before.

## Ladybird-only measurements (`bench/server.sh`, no GUI)

These cover the CLI and the server on their own, with the same release build.

| Test | Result |
|---|---|
| `lb version` (process start only), n=200 | 2.1 ms median (1.9 min) |
| `lb ls` against a running server (start, connect, `state.get`, print), n=200 | 2.3 ms median (2.0 min) |
| Server alone: `cat` 100 MiB, no client attached | 0.635 s (0.619), 157 MiB/s, n=5 |
| Server alone: `yes \| head -c 500M \| cat` | 5.62 s (5.59), 85 MiB/s, n=5 |
| Server alone: 10 idle `zsh -f` panes, CPU over 30 s / RSS | 0.03 % CPU; 56.6 MiB RSS, 21 MB `phys_footprint` |

## Method

The scripts are in `baselines/`, and each one documents its method in its header:

- **Startup** (`startup.sh`). Each run starts cold: no product process is running, but the disk
  cache is warm. A 1 ms CGWindowList poller records when a new window of the product appears.
  The product is launched the way a user launches it (`open -n`). "Shell live" is the moment the
  pane's shell process exists under the server, found by a 5 ms poller (the same method used
  for Rex).
- **Throughput** (`throughput.sh`). The command runs inside a visible pane and is timed from
  inside the command, so terminal start-up is excluded. `cat` must drain through the pty before
  it returns.
- **Memory and idle CPU** (`memory_idle.sh`). These sum over every product process, which for
  Ladybird means `ladybird` plus `ladybirdd`; pane shells are reported separately. Memory is
  `phys_footprint` (as in Activity Monitor). CPU is ps CPU time over 30 s of idling.
- **Key latency** (`latency.sh`). A key is posted to the product window, and the time until a
  changed frame is composited is measured with ScreenCaptureKit (60 samples). The display runs
  at 60 Hz, so the resolution is about 16.7 ms.
- **Parity.** Every product runs its panes with `/bin/zsh -f` and the cursor blink off. Ladybird
  runs against a private `LADYBIRD_HOME` (`/tmp/lbbench-home`) with this `init.lua`:
  `ladybird.set { cursor_blink = false }`. A `zsh` wrapper adds `-f`.

## Machine and conditions

- MacBook Air (Mac16,12), Apple M4 (4 performance + 6 efficiency cores), 16 GiB, macOS 27.2,
  built-in display at 60 Hz.
- Other programs were compiling Rust at the same time. Every result file records the
  1-minute load average for each run. Ladybird ran at loads of 3.0–6.2; Ghostty and Rex ran at
  3.6–7 (see BASELINES.md). `run_all.sh` waits for load to fall below `MAX_LOAD` (4 for this run).
- Ladybird: release build (LTO fat, codegen-units 1), `dist/Ladybird.app`, ad-hoc signed.

## Not measured

- Input latency at 120 Hz or on an external display. Only the built-in 60 Hz panel was used.
- Throughput with the window hidden or minimized, and behaviour with 50 panes.
- Energy use.
- Pi as a terminal: it is not one. It runs inside some other terminal.

## Raw data

- Ladybird: `results/startup-ladybird.tsv`, `results/throughput-ladybird.tsv`,
  `results/memory-ladybird.tsv`, `results/latency-ladybird.txt`, `results/server.tsv`.
- Ghostty, Rex and Pi: `baselines/results/run1/`, `baselines/results/run2/`.

Reproduce:

```sh
scripts/bundle-macos.sh
LB_BENCH_RESULTS="$PWD/bench/results" bench/baselines/run_all.sh "$PWD/bench/adapters/ladybird.sh"
bench/server.sh 5
```
