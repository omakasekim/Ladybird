# Platforms

Ladybird is all Rust. The platform-specific code is small, lives behind `cfg`, and sits in
`*/linux.rs`, `*/windows.rs` and `*/freebsd.rs` modules next to the code it serves.

| System | | What is checked |
|---|---|---|
| macOS 13 or newer, Apple silicon | released | Every push: all tests, on macOS 15. A release: the app is unpacked and used in a new home, and after it is published it is downloaded and used once more. |
| Linux x86_64 and arm64, glibc 2.28 or newer | released | Every push: all tests, on Ubuntu 24.04, with bash, zsh, fish and an SSH server. A release: the archives are built with glibc 2.28, installed and used in Debian 10 and Fedora 43, and after they are published in Ubuntu 22.04. Every night: the window, driven with keys and mouse under X11 and Wayland, with Vulkan and OpenGL. |
| macOS, Intel | from source | Nothing. |
| FreeBSD x86_64, Windows x86_64 | type-checks | Every night: server, commands and window type-check. Nothing has run there. |

GitHub does all of this in the open: [Actions](https://github.com/omakasekim/Ladybird/actions), described in
[packaging/README.md](../packaging/README.md#what-github-does). The same checks run on your own computer:
`scripts/gate.sh`, `packaging/smoke.sh` and [`packaging/linux/live/run.sh`](#the-window-check).

`lb server restart` puts a newer server in place without ending a program
([how](sessions.md#updating-while-programs-run)) on macOS and Linux. On FreeBSD and Windows the server says that it
cannot do it.

**Nobody has tried yet**, or told us: Ladybird on a Linux desktop with a real graphics card, input methods under
Wayland, others than ibus with Hangul under X11, more than one screen, and how it looks beside the frame that GNOME
leaves to its programs. If you do, [say how it went](https://github.com/omakasekim/Ladybird/issues).

## Linux

- **Window:** X11 and Wayland, both compiled in. Wayland is used where it runs. The app id and `WM_CLASS` are
  `dev.ladybird.Ladybird`, the name of the desktop entry.
- **Graphics:** Vulkan, or else OpenGL through EGL: in virtual machines, on old hardware, without a Vulkan driver.
  `WGPU_BACKEND=gl` or `WGPU_BACKEND=vulkan` asks for one of them. Neither they nor the window system are linked in;
  the program looks for them when it starts. Without either, `mesa-vulkan-drivers` (Debian, Ubuntu, Fedora) draws on the
  processor.
- **OpenGL under Wayland** does not work with the graphics library of today
  ([wgpu 11459](https://github.com/gfx-rs/wgpu/issues/11459)). Without a Vulkan driver the window therefore starts again
  under X11, which nearly every Wayland desktop has as well. `LADYBIRD_X11=1` asks for that from the start.
- **Fonts:** the folders come from fontconfig. For a quick start a few well-known files are tried first
  (`crates/lb-gui/src/render/text/linux.rs`): DejaVu Sans Mono or Liberation Mono, then Noto Sans CJK, Noto Color Emoji and
  Noto Sans Symbols 2. Without a font for Korean, Chinese or Japanese their characters are missing:
  `fonts-noto-cjk` has them.
- **Clipboard:** X11, and Wayland's data-control protocol.
- **Input methods:** XIM under X11, and Wayland's text-input protocol. Where letters are commands (the second key of a
  sequence, copy mode, labels, key modes) the input method is switched off under Wayland. Under X11 that is not possible
  for a moment only, so it stays on, and Ladybird takes the letters from what it shows. This is made for Hangul. With other
  input methods, and with those that do not show each letter at once, a command can come late: switch to Latin letters
  before copy mode then. Escape reaches the input method under X11 too, and ibus-hangul goes back to Latin letters with it,
  as in every other program (its setting `off-keys`).
- **Notifications** go to the desktop over D-Bus, if you have switched them on (`notifications = true`). A window that is not
  in front also asks for attention then. `LADYBIRD_NO_NOTIFY=1` silences both.
- **No badge** with the number of waiting panes: desktops have no common way to show one.
- **Links** open with `xdg-open`.
- **Default shell:** `$SHELL`, else the one in the passwd entry, else `/bin/sh`.
- **Processes** are read from `/proc`. Their end is noticed through a pidfd (Linux 5.3 or newer), else by a small thread
  for each.

### Packages (`packaging/linux/`)

| File | What |
|---|---|
| `make-tarball.sh` | Builds and packs `dist/ladybird-<ver>-<arch>-linux.tar.gz` plus a `.sha256`. For the computer it runs on it uses plain cargo, and the programs need that computer's glibc or a newer one; the archive's README names the version. For another one (always on macOS) it cross-links with `cargo zigbuild` or `zig cc` (glibc 2.28). `GLIBC=2.28` makes a newer need an error. Flags: `--target`, `--no-gui`, `--skip-build`. |
| `install.sh` | Shipped inside the archive. Installs into `~/.local`, or `--prefix DIR`: programs, desktop entry, icons, AppStream metadata and a systemd user unit. `--uninstall` removes them. Never uses sudo. |
| `ladybirdd.service` | Optional systemd user unit, so that the server starts with your session. |
| `smoke-container.sh` | Installs an archive in a throwaway container without network and display, and uses server and commands. |
| `live/run.sh` | The check of the window, below. |

### The window check

```sh
packaging/linux/live/run.sh                      # everything; needs Docker, builds first
packaging/linux/live/run.sh chrome --skip-build  # one scenario
```

The real window opens in a container, on a screen that nobody sees: Xvfb, or sway for Wayland, with Mesa's software
renderers for Vulkan (lavapipe) and OpenGL (llvmpipe). Keys and mouse drive it, and what it shows is saved as pictures.
They are in `.scratch/linux-live/<scenario>/`, with the log of the window and `results.txt`; one `FAIL` in there makes the
script fail. Building the image needs the network, the run has none.

| Scenario | What it does and checks |
|---|---|
| `smoke` | The window opens, has the right class, and typing reaches the shell. |
| `backends` | Vulkan, OpenGL, and OpenGL by itself where there is no Vulkan driver. |
| `text` | Box drawing, colours and styles, emoji, Hangul and CJK, a larger size, a kitty image and a sixel image. |
| `chrome` | Splits, tabs, sidebar, palette, settings, history, copy mode and quick select; waiting agents, a second person in the session, a broken `init.lua`. |
| `korean` | Sidebar, palette and settings in Korean. |
| `clipboard` | From another program into the pane, and a selection to another program. |
| `ime` | Hangul through ibus: the syllable in the cell while it is composed, and Return, which keeps it. Key sequences, copy mode and labels with Hangul switched on, a click into the other pane in the middle of a syllable, and Backspace after it. |
| `images` | Moving images of the kitty protocol and a GIF, and an image that belongs to another one. |
| `bidi` | Hebrew and Arabic, a paragraph from right to left. |
| `faults` | The server is killed under the open window, and everything comes back. The disk is full: it says so, refuses to stop, and nothing is lost. |
| `fleet` | One task for three agents, from the panel: merge one, meet a conflict, stop one, clean up; and no room for the worktrees. |
| `notify` | A desktop notification, and the hint that the window wants attention. |
| `wayland` | Typing, a split, the clipboard both ways, the wheel, scale factors 2 and 1.5, the hint for attention; without a Vulkan driver, under X11 and without that either. |

`text`, `chrome`, `korean` and `bidi` are mostly for looking at. Some pictures are in `docs/screenshots/linux/`.

## FreeBSD

- Server, commands and window type-check. Nothing has run there yet.
- Processes are read with `sysctl` (`crates/lb-term/src/process/freebsd.rs`), so procfs is not needed. Their end is noticed
  with kqueue, as on macOS.

## Windows

Nothing has run on Windows. What there is type-checks for `x86_64-pc-windows-gnu`.

- **Server:** ConPTY with a thread for each pane (`crates/lb-server/src/pty/windows.rs`); the named pipe
  `\\.\pipe\ladybird-<hash of home>` in place of the Unix socket, closed to other computers; the token from
  `BCryptGenRandom`; `%COMSPEC%` as the shell, without shell integration.
- **Commands:** over the pipe. `lb attach` uses the local WebSocket, because a pipe cannot be read and written at once from
  two threads. Servers behind SSH need Unix sockets and are not supported; `wss://` is.
- **Window:** DirectX 12 or Vulkan, else OpenGL. The taskbar button flashes; there are no notifications.

## Checking another system

From macOS or Linux, with rustup and [zig](https://ziglang.org), whose C compiler has the headers of both systems:

```sh
scripts/check-systems.sh                            # Windows and FreeBSD
scripts/check-systems.sh x86_64-unknown-freebsd     # one of them
```

- It builds in `target/xc`, because the compilers of Homebrew and rustup cannot share a folder (E0514, "compiled by an
  incompatible version of rustc").
- `x86_64-pc-windows-msvc` needs a Windows SDK for the C code of `ring`; zig has only the headers of MinGW.
