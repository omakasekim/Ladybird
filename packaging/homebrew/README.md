# Homebrew (local only)

A cask for `Ladybird.app` and a formula for the CLI and server, written against the GitHub release
URL pattern. They are not published and there is no tap.

| File | Installs | From |
|---|---|---|
| `Casks/ladybird-terminal.rb` | `Ladybird.app`, `lb` and `ladybirdd` on PATH, man pages, completions | `Ladybird-<v>-macos-arm64.zip` |
| `Formula/ladybird-cli.rb` | `lb`, `ladybirdd`, `lb-probe`, every man page, completions | the same zip on macOS; `ladybird-<v>-<arch>-linux.tar.gz` on Linux |

The tokens are `ladybird-terminal` and `ladybird-cli` because the Ladybird web browser could also
use a plain `ladybird` token. The two conflict with each other: install one.

## Refreshing for a release

```sh
scripts/bundle-macos.sh                      # dist/Ladybird.app, with man pages and completions
packaging/linux/make-tarball.sh              # and/or --target aarch64-unknown-linux-gnu
packaging/homebrew/update.sh                 # version, sha256 of each asset in dist/, man page list
```

`update.sh` zips `dist/Ladybird.app` with `ditto` when the zip is missing. An asset it cannot find
keeps its placeholder sha256, and the script names it.

## Checks

`brew style Formula/ladybird-cli.rb Casks/ladybird-terminal.rb` passes. The formula and cask have
not been installed or audited: `brew audit` needs a tap. The repository is private, so Homebrew
cannot download the release assets without a token.
