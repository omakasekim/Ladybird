# Packages, checks and releases

What makes the packages, what checks them, and how a release comes about. The Linux archives and the window in a
container are described in [docs/platforms.md](../docs/platforms.md), the Homebrew files in [homebrew/](homebrew/README.md).

## What GitHub does

| `.github/workflows/` | When | What |
|---|---|---|
| `ci.yml` | a push to `main`, a pull request | the parts of `scripts/gate.sh`: format and scans, clippy and all tests on macOS and on Linux x86_64 and arm64, the browser tests |
| `release.yml` | a tag `v1.2.3` | makes `Ladybird.app` and both Linux archives, installs and uses each in a new home, keeps them for `publish.sh` |
| `released.yml` | a release is published | downloads it on three systems that have never seen Ladybird, and uses it |
| `nightly.yml` | every night | fuzz targets, programs of older versions with those of today, the real window on Linux, whether Ladybird type-checks for Windows and FreeBSD, the table of docs/conformance.md |
| `again.yml` | one of the first three has ended | starts the jobs again that got no computer: GitHub has few Macs |

`.github/actions/setup` has what they share: the version of Rust that releases are built with, the crates, and the shells,
fonts and SSH server of the tests. A push to a branch `ci/...` runs `ci.yml` as well.

### A release

1. The version in `Cargo.toml`, the head `## 1.2.3 (2027-01-31)` in CHANGELOG.md, and `scripts/gate.sh` without a fault.
2. A tag `v1.2.3` on `main`, pushed.
3. `packaging/publish.sh v1.2.3`

GitHub compares tag, version and changelog, builds, and tries the packages: the app on macOS, the archives in the oldest
Linux they are for and in a new one, and the window on a virtual screen. It publishes nothing.
`publish.sh` waits for it, about a quarter of an hour. Then it makes the release with the login of `gh`: first a draft
with the packages, `SHA256SUMS`, the Homebrew files and the changelog's section as its text; it compares the checksums of
what has arrived, and only then is the release public. If something goes wrong before that, nothing is.

- **A rehearsal** does the same without a tag: `gh workflow run release.yml --ref BRANCH`, then
  `packaging/publish.sh --rehearse ID` with the number of that run. Its draft is deleted again.
- **Without `gh` at hand**, the release is made on GitHub's page: a draft for the tag `v1.2.3` on `main`, then the workflow
  Release with that name as `draft`. Its last job puts the packages on the draft and compares the checksums; it is the
  only one that may write. Then the draft is published there, which makes the tag.
- A job for which GitHub has no Mac waits for a quarter of an hour and ends with "The job was not acquired by Runner".
  `publish.sh` asks for another one after a minute; elsewhere `again.yml` does so when the job has ended.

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
It stops at the first failure and says why; with `--keep-going` all tests run before that. `--only` and `--skip` choose
parts, `--help` lists them. It commits, installs and opens nothing.

- Everything is built anew in `target/gate`: 7 GB, with `--packages` up to 11. That folder and the one for temporary files
  in `/tmp` are deleted at the end, also when the gate fails or is stopped; after a `kill -9` the next run does it. What
  stays is the logs in `.scratch/gate/`, and the packages in `.scratch/gate/dist` (or `--out DIR`) once all of them are good.
- A test that skips itself has failed, but for three reasons: fish or a programming font with ligatures is not installed,
  or sshd would write into the real `~/.ssh`. On Linux also when a test needs the fonts or the stored pictures of macOS.
  The summary names those tests, the log says why.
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
