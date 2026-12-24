# Platforms

Ladybird is all Rust. The platform-specific code is small, lives behind `cfg`, and sits in
`*/linux.rs`, `*/windows.rs` and `*/freebsd.rs` modules next to the code it serves.

## Support matrix

Status words:
- **built**: compiled and linked for the target.
- **run**: the binary was run on that OS.
- **checked**: `cargo check --target …` passes (type-checked only, not linked).
- **untested**: nobody has run it on real hardware yet.

| Target | `ladybirdd` (server) | `lb` (CLI) | `ladybird` (GUI) |
|---|---|---|---|
| macOS arm64 / x86_64 | built, run, full test suite | built, run | built, run |
| Linux aarch64 (glibc ≥ 2.28) | built, run: container smoke test, plus the server's whole test suite | built, run: smoke test plus the CLI test suite | built, run: real window under Xvfb with Mesa (lavapipe Vulkan, llvmpipe GL) in a container, driven by xdotool ([live harness](#live-gui-harness-packaginglinuxlive)); unit tests run |
| Linux x86_64 (glibc ≥ 2.28) | built, run: the released archive installed, used and removed in a container under Docker's amd64 emulation | built, run: the same | built (release, links); starts and prints its version, no window yet |
| FreeBSD x86_64 | checked | checked | checked |
| Windows x86_64 (gnu) | checked | checked | checked |
| Windows x86_64 (msvc) | not checked (needs an MSVC sysroot such as cargo-xwin) | not checked | not checked |

Every row was re-verified on 2026-12-22 from macOS, using the commands under
[How it was verified](#how-it-was-verified).

Linux release binaries:

| | `ladybird` | `ladybirdd` | `lb` | tarball |
|---|---|---|---|---|
| aarch64 | 13.2 MB | 5.0 MB | 4.5 MB | 11 MB |
| x86_64 | 14.8 MB | 5.6 MB | 5.2 MB | 12 MB |

- The newest glibc symbol any binary needs is `GLIBC_2.28`.
- `DT_NEEDED` lists only libc, libm, libpthread and libdl (plus libutil for `ladybirdd`).
  The GUI loads Vulkan, EGL, Wayland and X11 at run time.

Linux test suite (aarch64, Debian bookworm with zsh installed): 20 test binaries from lb_proto,
lb_term, lb_config, lb_server, lb_cli and lb_gui. Result: 747 passed, 0 failed, 4 ignored.

- lb_gui: 263 unit tests passed and 2 were ignored, in a container with no GPU.
- Without zsh, 12 server and CLI integration tests fail. They spawn `zsh` explicitly; that is a
  test assumption, not a product bug.

## Linux

- **Windowing:** winit with both Wayland and X11 compiled in (winit's defaults). Wayland is
  loaded with dlopen, and client-side decorations come from adwaita.
  - The window sets app id / `WM_CLASS` to `dev.ladybird.Ladybird` (`crates/lb-gui/src/app/linux.rs`),
    so compositors match the desktop entry, its icon and pinning.
- **GPU:** wgpu tries Vulkan first, then falls back to OpenGL/GLES through EGL. That covers VMs,
  old GPUs and machines without a Vulkan driver (`render/mod.rs::surface_adapter`).
  - `WGPU_BACKEND=gl` or `WGPU_BACKEND=vulkan` forces one backend.
  - The binary links no GPU or windowing libraries. libvulkan, libEGL, libwayland-client and
    libX11/xcb are opened at run time.
- **Fonts:** the system scan is fontdb's, with the `fontconfig` feature, so the font directories
  come from `/etc/fonts/fonts.conf`.
  - The fast startup path tries well-known files first (`render/text/linux.rs`):
    - monospace: DejaVu Sans Mono, then Liberation Mono;
    - fallbacks: Noto Sans CJK, Noto Color Emoji and Noto Sans Symbols 2.
  - The default family list is JetBrains Mono, SF Mono, Menlo, DejaVu Sans Mono, Noto Sans Mono,
    Liberation Mono, Cascadia Mono, Consolas, monospace.
- **Clipboard:** arboard with X11 and Wayland data-control.
- **Notifications:** freedesktop `org.freedesktop.Notifications` over D-Bus (notify-rust on zbus,
  pure Rust, no libdbus). They are rate-limited and sent off the UI thread.
  - Set `LADYBIRD_NO_NOTIFY=1` or `LADYBIRD_NO_OSASCRIPT=1` to disable them.
  - When the window is unfocused it also raises the urgency hint
    (X11 `_NET_WM_STATE_DEMANDS_ATTENTION`, Wayland xdg-activation).
- **No dock badge:** freedesktop has no portable badge API. The waiting count shows in the app.
- **Links** open with `xdg-open`.
- **No macOS chrome:** there are no traffic lights and no global menu bar. The window manager
  draws the title bar, and the tab bar starts at x = 0.
- **Default shell:** `$SHELL`, else the passwd entry's shell, else `/bin/sh`. macOS falls back to
  `/bin/zsh`.
- **Process info:** `/proc` (cwd, argv, foreground process).
- **PTY exits:** a pidfd per child (`pidfd_open`, Linux 5.3+) sits in the I/O loop's epoll set, so
  there is no waiter thread per pane. Older kernels or a seccomp filter that refuses the call fall
  back to one small waiter thread per child.

### Packaging (`packaging/linux/`)

| File | What |
|---|---|
| `make-tarball.sh` | Builds and packs `dist/ladybird-<ver>-<arch>-linux.tar.gz` plus a `.sha256`. For the computer it runs on it uses plain cargo, and the programs need that computer's glibc or a newer one; the archive's README names the version. For another one (always on macOS) it cross-links with `cargo zigbuild` or `zig cc` (glibc floor 2.28). Flags: `--target`, `--no-gui`, `--skip-build`. |
| `install.sh` | Shipped inside the tarball. Installs into `~/.local`, or `--prefix DIR`: binaries, desktop entry, hicolor icons (16 to 512 px plus SVG), AppStream metainfo and a systemd user unit. Supports `--uninstall`. Never uses sudo. |
| `dev.ladybird.Ladybird.desktop` | Desktop entry (TerminalEmulator, StartupWMClass matches the app id). |
| `dev.ladybird.Ladybird.metainfo.xml` | AppStream metadata. |
| `ladybirdd.service` | Optional systemd user unit, so the server outlives GUI restarts. |
| `smoke-container.sh` | Headless e2e test: `ladybirdd` and `lb` in a throwaway container with no network and no display. Exits 77 if Docker isn't running. |
| `live/run.sh [scenario]` | Runs the real GUI in a container on a virtual display (Xvfb, Mesa llvmpipe/lavapipe), drives it with xdotool and saves PNG frames. See [Live GUI harness](#live-gui-harness-packaginglinuxlive). |

### Live GUI harness (`packaging/linux/live/`)

The real `ladybird` binary runs inside a Debian trixie container on its own X server, so
nothing appears on the host's screen.

```sh
packaging/linux/live/run.sh            # all scenarios; cross-builds first
packaging/linux/live/run.sh chrome --skip-build
```

- **Image** (`Dockerfile`, built once and needs the network): Xvfb, Mesa llvmpipe (GL) and
  lavapipe (Vulkan), DejaVu, Noto CJK and Noto Color Emoji, xdotool, xclip, imagemagick,
  D-Bus, at-spi2-core, ibus-hangul and libsixel.
- **Run:** `--network none`, `--hostname ladybird`. The binaries are mounted read-only.
  `inside.sh` starts Xvfb :99 at 1280x800, a session bus and the AT-SPI bus, then launches
  `ladybird` in a fresh `LADYBIRD_HOME`. The prompt is `demo ~ $`.
- **Output:** frames go to `.scratch/linux-live/<scenario>/<scenario>-NN-<name>.png` plus the
  GUI log. `results.txt` has PASS/FAIL lines, and the script exits non-zero on a FAIL.

| Scenario | What it does and checks |
|---|---|
| `smoke` | The window maps and is viewable after the AccessKit hidden-then-shown start; WM_CLASS is `dev.ladybird.Ladybird`; typing reaches the shell. |
| `backends` | `WGPU_BACKEND=vulkan` (lavapipe), `=gl` (llvmpipe through EGL), and no Vulkan ICD at all (the default order has to fall back to GL). With `LADYBIRD_TRACE` set, the log shows `gpu.adapter <backend> ...`, and the check is on that line. |
| `text` | ASCII, box drawing, ANSI colours and styles, colour emoji (lone, ZWJ, skin tone, flag), Hangul, CJK, full-width text, the same at a larger size, then a kitty-protocol PNG and a sixel image. |
| `chrome` | Splits, tabs, sidebar, palette, settings, history picker, copy mode and quick select, then pane statuses from `lb status` (agents overview, tab dots, activity), a presence badge from a second client on the socket (`fixtures/presence.py`), and the config error and reloaded toasts. |
| `korean` | `locale = "ko"`: sidebar, palette and settings in Korean. |
| `clipboard` | xclip to the GUI (Ctrl+Shift+V), and a mouse selection back to xclip (Ctrl+Shift+C). |
| `ime` | ibus over XIM with the Hangul engine: preedit shown in the cell, then Return with a syllable still composing commits it first. |
| `images` | A kitty animation, a relative placement and an iTerm2 GIF: the frames change between shots and the child placement is drawn. |
| `bidi` | Hebrew and Arabic text in implicit mode, a right-to-left paragraph with mirrored box drawing, and explicit mode. Checks only that the GUI log has no panic; the frames are for viewing. |
| `faults` | `kill -9` of the server under the open window (it starts a new one, panes and typing come back) and a full disk (a 6 MiB tmpfs): the error is shown, stopping is refused, and nothing is lost once there is room. |

Curated frames are in `docs/screenshots/linux/`.

## FreeBSD

- The server and CLI type-check. The GUI type-checks too: winit's X11 and Wayland backends cover
  the BSDs.
- Process info comes from `sysctl` `KERN_PROC_PID`, `KERN_PROC_ARGS` and `KERN_PROC_CWD`
  (`crates/lb-term/src/process/freebsd.rs`), so procfs isn't needed.
- PTY exits are watched with kqueue `EVFILT_PROC`, as on macOS.
- Nothing has run on FreeBSD yet.

## Windows (stretch: type-checks only)

Nothing has been built or run on Windows. What exists compiles for `x86_64-pc-windows-gnu`.

- **Server:**
  - ConPTY through portable-pty, with a thread-per-pane I/O backend (`crates/lb-server/src/pty/windows.rs`)
    that mirrors the Unix event loop's semantics (backpressure, EOF grace, exit reporting).
  - The local transport is a named pipe, `\\.\pipe\ladybird-<hash of home>` (`lb_proto::local_pipe_name`),
    with the same J/B framing as the Unix socket. It rejects remote clients and keeps the default
    per-user DACL.
  - The token comes from `BCryptGenRandom`. Ctrl+C, close, logoff and shutdown stop the server
    cleanly.
  - The default shell is `%COMSPEC%`.
  - No shell integration (OSC 133 injection) yet.
- **CLI:**
  - Talks to the named pipe.
  - `lb attach` uses the localhost WebSocket with the `server.json` token, because a synchronous
    pipe handle can't read and write from two threads at once. Console raw mode uses
    `SetConsoleMode` with virtual-terminal input and output. Resizes are polled every 250 ms.
  - Not supported: ssh-forwarded servers (they need Unix sockets; use `wss://`).
- **GUI:** wgpu tries DX12 and Vulkan first, then GL. It connects over the named pipe and starts
  `ladybirdd.exe` detached. Windows toast notifications aren't wired yet (they need an
  AppUserModelID from an installer); the taskbar button flashes instead.

## How it was verified

From macOS (Apple silicon) with rustup's stable std for each target and `zig` 0.17 as C compiler
and linker. `xc` stands for rustup's `cargo` with `CARGO_TARGET_DIR=target/xc` and, for the target,
`CC_*`, `AR_*` and `CARGO_TARGET_*_LINKER` set to `zig cc` / `zig ar` wrappers, as
`packaging/linux/make-tarball.sh` writes them. They are not in the repository.

```sh
xc check -p lb_server -p lb_cli -p lb_gui --target x86_64-unknown-linux-gnu
xc check -p lb_server -p lb_cli -p lb_gui --target aarch64-unknown-linux-gnu
xc check -p lb_server -p lb_cli -p lb_gui --target x86_64-unknown-freebsd
xc check -p lb_server -p lb_cli -p lb_gui --target x86_64-pc-windows-gnu
packaging/linux/make-tarball.sh --target aarch64-unknown-linux-gnu   # real link, release
packaging/linux/smoke-container.sh --skip-build                      # headless e2e in Docker
packaging/linux/smoke-container.sh --skip-build --target x86_64-unknown-linux-gnu
# Linux unit and integration tests: cross-build the test binaries here, run them in a container.
xc test --no-run --target aarch64-unknown-linux-gnu -p lb_proto -p lb_term -p lb_config \
  -p lb_server -p lb_cli -p lb_gui     # then run each binary from its crate dir (git and zsh installed)
```

For v0.8, on aarch64 with git 2.39 and zsh 5.9: the unit tests of lb-common, lb-server, lb-cli and
lb-remote, and the suites for faults, crashes, upgrades, the long run, history, sharing, fleets and plans.
The live scenarios `faults` and `smoke` passed with the release build.

The smoke test does the following in a fresh home:
1. Starts `ladybirdd --port 0`.
2. `lb run` with an exit code of 7, then `lb wait` (expects 7) and `lb capture`.
3. An interactive bash pane fed through `lb send`.
4. `lb ls`, `lb call state.get` and `GET /health`.
5. `lb kill-server`, then checks that the runtime files are gone.

It passed on aarch64 (native) and on x86_64 (emulated), in `python:3.12-slim` (Debian trixie,
glibc 2.41).

- Cross builds use their own target dir (`target/xc`). Homebrew's rustc and rustup's rustc can't
  share one: you get E0514, "compiled by an incompatible version of rustc".
- MSVC needs a Windows SDK and CRT. zig ships only the MinGW headers, so `ring`'s C code doesn't
  compile for `*-windows-msvc` here.

## Not verified

- The Linux GUI has run only on X11 (Xvfb) with Mesa's software drivers, in a container on
  aarch64. The live harness checked window creation, the Vulkan and GL backends and the
  Vulkan-to-GL fallback, text, emoji, CJK, images, the chrome, the Korean locale, the clipboard
  (xclip) and Hangul input through ibus (XIM).
  - Not seen yet: Wayland (no compositor in the container), a real GPU, HiDPI scale factors
    other than 1, desktop notifications (no notification daemon), the urgency hint under a
    real window manager, and x86_64.
- No BSD or Windows GUI has run.
- On Windows nothing has run: ConPTY output and input, pipe accept, console raw mode.
- FreeBSD binaries have not run.
- The x86_64 Linux window: it needs a display server and a graphics driver, and there is no amd64 image with Xvfb
  and Mesa here. `packaging/linux/live/` builds one, which needs the network.
- The x86_64 Linux test suite was not run (only the smoke test, on emulated hardware). The glibc 2.28 floor was checked
  from symbol versions, not by running on an old distribution.
