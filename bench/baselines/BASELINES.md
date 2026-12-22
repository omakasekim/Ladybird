# Baselines: Ghostty, Rex and Pi

Agent F measured these on the machine below with the scripts in this folder. Each script takes
a product adapter, so Ladybird runs through exactly the same code:
`./run_all.sh bench/adapters/ladybird.sh`.

Measured 2026-12-22, 20:37–21:20 KST. Raw per-run data is in `results/run1/` and
`results/run2/`. The two runs interleave Ghostty and Rex, and each file records the load
average at every run. The machine was loaded by other agents' builds throughout
(1-minute load 2.5–12 on 10 cores), so the run with lower load is the headline number.

## Results

Times are median (min). n = runs.

| Metric | Ghostty 1.4.0 | Rex 1.0.1 | Ladybird target |
|---|---|---|---|
| `cat` 100 MiB mixed (n=5) | **0.718 s (0.683)**, 146 MB/s; run 2: 0.770 (0.745) | **0.658 s (0.652)**, 159 MB/s (run 2, load 4.5); run 1 at load 7: 1.653 (1.523) | ≤ Ghostty |
| `yes \| head -c 500M \| cat` (n=5) | **10.21 s (9.98)**, 49 MB/s; run 2: 11.31 (10.83), n=4 | **13.31 s (11.12)** (run 2, load 4.5–6); run 1 at load 7: 19.21 (15.47); smoke run at load 3.7: 9.00 | ≤ Ghostty |
| Startup, launch → window on screen (n=10) | **0.323 s (0.293)** | cold (app + server): **0.314 s (0.277)**; app only, server running: **0.335 s (0.275)** | < 0.150 s |
| Startup, launch → shell live in pane (n=10) | **0.275 s (0.249)** | cold: **0.662 s (0.533)**; app only: shell already running in server | < 0.150 s |
| RSS, 1 pane (all product processes) | 103.5 / 117.9 MiB | 235.7 / 252.2 MiB (4 processes) | |
| `phys_footprint`, 1 pane | **156 MiB** | **135–142 MiB** | |
| RSS, 10 panes | 184.3 / 111.8 MiB (\*) | 273.4 / 266.1 MiB | < 60 MiB |
| `phys_footprint`, 10 panes | **246–258 MiB** | **169–174 MiB** | |
| Idle CPU over 30 s, 1 pane | 0.47 % / 0.37 % | 1.00 % / 0.87 % | 0 % |
| Idle CPU over 30 s, 10 panes | 0.20 % / 0.27 % | 1.00 % / 0.97 % | 0 % |
| Key → composited frame (n=60, 60 Hz, 16.7 ms resolution) | **median 12.9 ms**, p90 31.2, min 10.3, max 74.2 | **median 13.4 ms**, p90 14.4, min 9.5, max 45.1 | < Ghostty |

Where a cell has two values separated by "/", they are run 1 and run 2.

(\*) RSS varied widely between runs while the machine was under memory pressure. In run 2,
Ghostty's 10-pane RSS came out lower than its 1-pane RSS, so pages were being compressed.
`phys_footprint` is stable to within 5 % between runs, so compare memory with it. RSS also
counts shared framework pages, which explains why Rex's RSS is far above its footprint.

The same 10 panes also had shell processes, which are excluded from the product totals
above: Ghostty 100–129 MiB, Rex 43–46 MiB. Both products start each pane through
`/usr/bin/login`. The difference between them was not investigated.

Rex's throughput depends strongly on load. At load 7 it was 2.5× slower on `cat` than at
load 4.5. Ghostty's numbers hardly moved between those loads. Rex's work spans three
processes (shell → server → app over a Unix socket) instead of one, which probably explains
this, but it was not verified. One Ghostty `yes` run in run 2 recorded no end timestamp and
is excluded (n=4).

**Pi 1.11.0** (TUI, offline, no account; n=10 per variant, warm disk cache):

| Metric | default | minimal (`--no-skills --no-extensions --no-context-files --no-mcp`) |
|---|---|---|
| spawn → first byte | 0.186 s (0.181) | 0.189 s (0.176) |
| spawn → prompt box drawn | **0.199 s (0.191)** | **0.202 s (0.190)** |
| spawn → settled (1 s quiet) | 0.215 s (0.211) | 0.217 s (0.205) |
| RSS 1 s after start | 130 MiB | 125 MiB |
| RSS after 30 s idle (n=1) | 79.9 MiB | 108.6 MiB |
| Idle CPU over 30 s (n=1) | 0.47 % | 0.33 % |

Pi is one Node.js process (procs=1). The very first, cache-cold launch took 1.24 s to its
first byte. All Pi numbers exclude the terminal Pi runs in.

## Machine

- MacBook Air, model Mac16,12, Apple M4 (10 cores: 4 performance + 6 efficiency), 16 GiB RAM.
- macOS 27.2 (build 26B123), built-in display at 60 Hz.
- The machine was shared with five other agents compiling Rust during the runs. Every result
  file records the 1-minute load average per run (column `load1`), and the first line records
  the 1/5/15-minute load at the start. `run_all.sh` waits up to 10 minutes for the 1-minute load
  to drop below `MAX_LOAD`, then runs anyway.

## Products

| Product | Version | Source |
|---|---|---|
| Ghostty | 1.4.0 (stable, Zig 0.17.0, ReleaseFast, Metal renderer) | /Applications/Ghostty.app, already installed |
| Rex | 1.0.1 (build 2429; CLI `rex 1.0.1`, commit fd6318a, API revision 31) | Official `latest.dmg` from superlogical.com/rex/download |
| Pi | 1.11.0 | ~/.local/bin/pi (Node.js-based), already installed |

Rex install check: the disk image (sha256 `e565863659465119fcdc2e21950b0a252445d8897adab23e090ad527d1c80ca3`)
is signed by "Developer ID Application: Superlogical, Inc. (AG92C3PT77)". `spctl` reports it
as accepted, source "Notarized Developer ID", and Rex.app in /Applications passes the same
check. Nothing was signed in to. Tailscale, remote hosts and the optional Rex microphone
driver were left off. Rex's onboarding page was not completed; its placeholder session was
closed with `rex kill`.

## Methods

All scripts are bash (macOS /bin/bash 3.2 compatible) plus small Swift and Python helpers.
The Swift helpers are compiled once into `.scratch/bench-baselines/bin`.

### Isolation and clean-up

- **Ghostty:** every measurement starts a separate Ghostty process with `open -n` and a temporary
  config (`--config-default-files=false --config-file=…`), so the user's own Ghostty and its
  config are never touched. The config sets: quit after the last window closes, no wait after
  the command, no close confirmation, no window state restore, no auto-update,
  `command = /bin/zsh -f` and cursor blink off. Only the PID we started is ever signalled.
- **Rex:** Rex is a GUI client (Rex.app) plus a per-user server ("Rex Server") that owns the
  ptys. Both count as the product. It is driven with Rex's own CLI (`rex new/run/split/kill`)
  and its AppleScript `show` command, using sessions named `lb*` that are killed afterwards.
  Cursor blink is off (Rex preference: custom blink interval 0), so the latency probe sees
  only key-driven pixel changes.
- **Pane shells** are always `/bin/zsh -f` (no rc files), so every product runs the same shell.
- **Silence:** no audio anywhere. Keys are posted only to the product's PID (`CGEvent.postToPid`).

### Throughput (`throughput.sh ADAPTER [RUNS=5]`)

The product runs a script in a visible window. The script times itself from inside, using
`perl -MTime::HiRes` before and after, so terminal startup is excluded:

- `cat100m`: `cat` of a 100 MiB (104,857,600 B) mixed corpus from `gen_mixed.py`
  (seed 1337, sha256 `d9bb6a1d…fa25323`). It is about 70 % ASCII words, 15 % SGR sequences
  (16-colour, 256-colour, truecolour, bold/italic/underline, background) and 15 % CJK
  (Hangul, Han, Kana), with lines of about 100 to 120 columns.
- `yes500m`: `yes | head -c 500000000 | cat`. The trailing `cat` is needed on macOS. BSD
  `head` writes through line-buffered stdio when stdout is a tty, so it makes one `write(2)`
  per 2-byte line, and `head` itself becomes the bottleneck. In one Ghostty smoke run, the
  literal `yes | head -c 500000000` took **472 s**, with `head` busy on the CPU the whole time.
  `cat` writes in pipe-sized blocks, the same way GNU `head` does.

`cat` returns only once the pty is drained, so the number is the rate at which the terminal
consumes (reads and parses) output. Frame rendering is decoupled from this in all of these
products. Runs: 5 per test; reported as median and min.

Window sizes differ by product default: Ghostty 1470×863 pt, Rex 1072×690 pt.

### Startup (`startup.sh ADAPTER [RUNS=10]`)

Each run:

1. Make the product cold: no process running. Disk caches stay warm, so these are "warm-cache
   cold starts", the normal case for a user re-opening an app.
2. Start `helpers/winwait` and give it 0.3 s to snapshot the windows that already exist.
3. Take t0 and launch the product the way a user would (`open`).

`winwait` polls `CGWindowListCopyWindowInfo` every 1 ms for a *new* on-screen, layer-0
window of at least 100×100 pt owned by the product. That API needs no Screen Recording
permission. Two times are reported:

- `window_s`: t0 until the WindowServer lists the window on screen.
- `cmd_s`: t0 until a shell is live in the first pane. For Ghostty this is the first
  instruction of the command it was launched with, which writes a timestamp. For Rex, which
  restores its last session instead of taking a command, a 5 ms poller records when the
  server's first pane process (`/usr/bin/login` → shell) exists.

Rex is measured twice: fully cold (`rex server stop` too, the default) and app-only with the
server left running (`REX_KEEP_SERVER=1`).

### Memory and idle CPU (`memory_idle.sh ADAPTER ["1 10"] [IDLE=30]`)

The script opens one window with N panes (N = 1 and 10), each running an idle `/bin/zsh -f`.
Ghostty gets alternating Cmd+D / Cmd+Shift+D splits, posted to its PID. Rex gets
`rex split --split=right|below`. After 5 s to settle, it records:

- `rss_mib`: the sum of `ps` RSS over **all** product processes, excluding pane shells.
  Ghostty is one process. Rex is Rex.app + `rex server run` + `rex server logs --follow` +
  its parent-exit watchdog `sh`.
- `footprint_mib`: the sum of `phys_footprint` (`footprint -p`), which is what Activity
  Monitor's "Memory" column shows. It counts GPU/IOSurface memory that RSS can miss.
- `shells_rss_mib`: the `login`+`zsh` processes in the panes, reported separately and
  excluded from the product total.
- `idle_cpu_pct`: CPU seconds the product's PIDs used over 30 s (from the cumulative `ps`
  TIME, 10 ms resolution) divided by the wall time. The window is visible, nothing is typed,
  and the product is not frontmost.

### Keystroke latency (`latency.sh ADAPTER [N=60]`, `helpers/latency.swift`)

One pane runs `/bin/zsh -f`, and the product is brought to the front. For each sample:

1. Wait until the window's pixels have been unchanged for 300 ms.
2. Post a key to the product's PID with `CGEvent.postToPid`, alternating `x` and Backspace.
3. Capture the window with ScreenCaptureKit (SCStream at up to 120 fps, BGRA, an FNV hash of
   every 4th pixel per row).
4. Latency = the `displayTime` (mach time) of the first complete frame whose hash differs,
   minus the send time.

The number covers the product's input handling, the echo through the pty by the shell, the
render and the WindowServer composite. It does not cover keyboard hardware or panel scan-out.
**Resolution is one display refresh: 16.7 ms on this 60 Hz panel.** Median frame intervals
were 16.6 ms in every run. Compare the products against each other, not against absolute
photon numbers. A posted event also skips the HID stack, which is identical for every product.

### Pi (`pi.sh [RUNS=10] [IDLE=30]`, `helpers/pty_tui.py`)

Pi is a coding-agent TUI that runs inside a terminal, not a terminal emulator. Only TUI-level
numbers compare. Every run:

- uses `--offline` (no startup network calls);
- uses a temporary `--agent-dir` (no credentials, no model configured) and a temporary
  `--session-dir`;
- spends no tokens.

`pty_tui.py` spawns Pi on a 120×40 pty and answers cursor-position queries like a terminal.
It reports three times:

- `first_byte_s`: spawn until the first byte of output;
- `prompt_s`: spawn until the input box (two horizontal rules) has been drawn;
- `settled_s`: spawn until the last output before 1 s of silence.

It then leaves Pi idle and reports the summed RSS of the process tree and the CPU over
`IDLE` seconds. There are two variants:

- `default`: Pi's own discovery of skills, extensions and context files, as a user run does;
- `minimal`: `--no-skills --no-extensions --no-context-files --no-mcp`.

## Not measured, and why

- **Pi session and fork operations**: `--fork`, `--resume` and `--session` need an existing
  session file. Pi writes one only after a model turn, which needs an API key or a paid model
  call. They were skipped rather than faked with a hand-written session file.
- **Pi throughput, latency and window metrics**: these do not apply, because Pi renders inside
  whichever terminal hosts it.
- **Physical photon latency**: this needs a camera or photodiode, which this setup does not
  have. The latency above is key event to composited frame, at 16.7 ms resolution.
- **Ghostty memory with tabs**: not measured. Splits were used to match Rex panes.

## Reproduce

```
cd bench/baselines
./run_all.sh ghostty rex pi            # everything; results/*.tsv
./throughput.sh ghostty 5              # or any single test
./throughput.sh ../adapters/ladybird.sh 5   # Ladybird via E's adapter
```

The adapter contract is documented above `load_adapter` in `lib.sh`.
