# macOS Packaging

Scripts and templates for bundling and installing Ladybird on macOS.

## `packaging/Info.plist.in`

`Info.plist` template with `@VERSION@` placeholders filled from the root
`Cargo.toml` `[workspace.package] version`. Configures bundle ID
`dev.ladybird.app`, minimum macOS `13.0`, high-DPI, automatic graphics
switching, and icon `Ladybird`.

## `scripts/bundle-macos.sh`

Builds `lb_gui` (`ladybird`), `lb_server` (`ladybirdd`), and `lb_cli` (`lb`),
creates `Ladybird.app`, writes `Info.plist` and `PkgInfo`, copies
`assets/Ladybird.icns` if present (warns if missing), ad-hoc codesigns and
verifies the bundle, and prints its path and size. Works from any directory.
Man pages go into `Contents/Resources/man/man1` and shell completion scripts into
`Contents/Resources/completions` (both from `scripts/gen-man.sh`).

- `--skip-build`: reuse existing binaries in `TARGET_DIR`.
- `OUT_DIR`: output directory (default: `<repo>/dist`).
- `TARGET_DIR`: release binary directory (default: `release` in `CARGO_TARGET_DIR`, or else in `<repo>/target`).

## `scripts/install.sh`

Symlinks `lb` (and optionally `ladybirdd`) onto `PATH`. Searches
`dist/Ladybird.app`, `/Applications/Ladybird.app`, then `target/release`.
Prints its plan and prompts for consent unless `--yes` is given. Never runs
`sudo`; prints manual commands if the target directory is not writable.

- `--prefix DIR`: target directory (default: `~/.local/bin`).
- `--from DIR`: explicit source directory or `Ladybird.app` path.
- `--with-server`: also symlink `ladybirdd`.
- `--dry-run`: print planned actions and exit.
- `--yes`, `-y`: skip confirmation prompt.
- `--uninstall`: remove symlinks pointing into a Ladybird location.

## `scripts/gate.sh`

Everything that has to be right before a release, in one run: format, stubs and placeholders in the changes since the
last tag, home paths and computer names in the sources and programs, files among the sources that git ignores (they would
be missing from the release), notices, the web client that is built in, clippy, all tests, the speed limits and the
browser suite. With `--packages` it also makes `Ladybird.app` and both Linux archives and uses each in a throwaway home.
It stops at the first failure and says why. `--only` and `--skip` choose parts, `--help` lists them. It commits, installs
and opens nothing.

- Everything is built anew in `target/gate`: 7 GB, with `--packages` up to 11. That folder and the one for temporary files
  in `/tmp` are deleted at the end, also when the gate fails or is stopped; after a `kill -9` the next run does it. What
  stays is the logs in `.scratch/gate/`, and the packages in `.scratch/gate/dist` (or `--out DIR`) once all of them are good.
- A test that skips itself has failed, but for three reasons: fish or a programming font with ligatures is not installed,
  or sshd would write into the real `~/.ssh`. The summary names those tests, the log says why.
- One test draws with the fonts of a Linux desktop. The gate copies them into `.scratch/bidi/dejavu`, once, out of the
  image that `packaging/linux/live/run.sh` makes; without the image that test skips itself, and the gate fails.
- Tests cannot reach the real `~/.ladybird`: they run in a sandbox. What sshd starts and the browser suite are outside of
  it, so names, sizes and times in that folder are compared before and after. While a server of yours is at work there, a
  change proves nothing, and the summary says `NOT CHECKED`.

`scripts/gate-selftest.sh` puts one fault after the other into a copy of the repository and checks that the gate
finds it, and that nothing but logs is left after each run. Run it after changing the gate (`--all` includes the parts
that compile).

## `scripts/sweep-builds.sh`

`sweep-builds.sh [HOURS]` removes the builds of Ladybird's own crates from `target/debug` and `target/release` that are
older than that (default 3). Cargo keeps every one of them, which can come to more than 10 GB on a busy day. Other libraries
stay. It holds cargo's locks meanwhile. While somebody builds, or runs tests out of these folders, it waits up to 45
seconds and then gives up without removing anything. `gate.sh` runs it before it builds.

## `packaging/smoke.sh`

`smoke.sh VERSION` uses the `lb` and `ladybirdd` on `PATH`: run, wait, capture, an interactive shell, the API, a stop and a
restart that brings everything back. It needs a `LADYBIRD_HOME` of its own.

## `scripts/gen-man.sh`

Generates the man pages (`lb.1`, `lb-<command>.1`, `ladybirdd.1`, `ladybird.1`, with
clap_mangen) and the zsh, bash, fish and PowerShell completion scripts from `lb` itself:
`scripts/gen-man.sh [OUT_DIR] [path-to-lb]` (default `target/man`). The bundle and the Linux
tarball both use it.

## `packaging/homebrew/`

A local cask and formula, not published. See [`homebrew/README.md`](homebrew/README.md).
