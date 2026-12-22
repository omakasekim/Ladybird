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

- `--skip-build`: reuse existing binaries in `TARGET_DIR`.
- `OUT_DIR`: output directory (default: `<repo>/dist`).
- `TARGET_DIR`: release binary directory (default: `<repo>/target/release`).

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
