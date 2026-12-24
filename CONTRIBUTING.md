# Changing Ladybird

Fixes and improvements are welcome. Before you work on something big,
[open an issue](https://github.com/omakasekim/Ladybird/issues/new/choose) and say what you have in mind, so that you do not
work in vain.

**The license concerns you too.** What you send becomes part of Ladybird under its license, [MITNC-1.0](LICENSE). Its second
condition says that the source code must not be given to Claude. So please do not work on Ladybird with Claude Code, or with
another product that uses Claude.

## Build and try

You need [Rust](https://rustup.rs) (current stable), Python 3 and a C compiler, which is `xcode-select --install` on a Mac.

```sh
cargo build                             # target/debug: ladybird (the window), ladybirdd (the server) and lb
export LADYBIRD_HOME=$(mktemp -d)       # a home of its own: the Ladybird you use, and its sessions, stay as they are
target/debug/ladybird                   # starts the server that lies beside it
target/debug/lb kill-server             # stops it again
```

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) says which part does what, and in which folder it is.

## Test

```sh
cargo test -p lb_server                 # the tests of the part that you changed
scripts/gate.sh --only fmt,stubs,clippy # format, unfinished code, warnings
```

The tests use throwaway homes of their own. Some of them skip themselves when a shell, a font or an SSH server is missing. For
all of them, on Debian and Ubuntu:

```sh
sudo apt-get install zsh fish openssh-server mesa-vulkan-drivers fonts-dejavu-core fonts-firacode \
  fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji
```

You do not have to run everything: GitHub tests each pull request on a Mac and on Linux, x86_64 and arm64.
`scripts/gate.sh --help` tells you how to do the same on your own computer.

## What belongs to a change

- A test that fails without it.
- The document that describes what you changed, and an entry under "Unreleased" in [CHANGELOG.md](CHANGELOG.md).
- Texts of the window in both languages, `crates/lb-gui/src/i18n/en.rs` and `ko.rs`. If you do not know Korean, say so in the
  pull request.
- New reference pictures if the window looks different on purpose: [docs/goldens.md](docs/goldens.md). They are made on a Mac;
  without one, say so.
- After a change in `crates/lb-web`: run `crates/lb-web/build.sh` and commit `dist/`, which is built into the server.
- After a change of the dependencies: run `scripts/gen-notices.py`.
