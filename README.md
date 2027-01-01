<p align="center">
  <img src="assets/png/icon-256.png" width="96" height="96" alt="">
</p>

<h1 align="center">Ladybird</h1>

<p align="center">A terminal for people who run several coding agents at once. For macOS and Linux.</p>

<p align="center">
  <img src="docs/screenshots/night-sidebar.png" width="860" alt="The window of Ladybird. On the left a list: two panes need you, one works, and all sessions. Beside it a failed test run, an agent that asks whether it may edit a file, and the log of a server.">
</p>

Claude Code works in one pane, Codex in another, the tests run in a third, and there are two shells beside them.
Ladybird

- **keeps all of it running.** A server in the background owns the panes. Close the window, lose the connection or
  restart the computer: tabs, splits and text are there again, and the agents go on with their conversations.
- **tells you who needs you.** Each pane is working, done, failed, or waits for you, and you see for what: an approval,
  an answer, a password. One key goes to the next one.
- **does the same from the command line.** Whatever the window can do, the command `lb` can do as well. Scripts use it,
  and so do the agents themselves: they open panes, wait for each other and read the results.

It is a complete, fast terminal without any agent, too. There is no account, no telemetry and no update check.

[Install](#install) · [The first five minutes](#the-first-five-minutes) · [What else it can do](#what-else-it-can-do) ·
[Documents](#documents) · [Help and changes](#help-and-changes) · [License](#license)

## Install

The [latest release](https://github.com/omakasekim/Ladybird/releases/latest) has everything ready to use.

### Mac

For Macs with Apple silicon and macOS 13 or newer.

1. Unpack `Ladybird-…-macos-arm64.zip` and move Ladybird into *Applications*.
2. Open it. The first time macOS refuses: *“Ladybird” Not Opened. Apple could not verify “Ladybird” is free of malware…*
   It says this about every app that Apple has not been asked, and paid, to check. Choose *Done*, not the blue
   *Move to Trash*.
3. Open *System Settings*, *Privacy & Security*, and scroll down to *“Ladybird” was blocked to protect your Mac*. Choose
   *Open Anyway* and confirm. You do this once for every version you download.
4. Set up the command `lb`, its completion and a starter configuration. It shows what it would change and asks first:

   ```sh
   /Applications/Ladybird.app/Contents/MacOS/lb init
   ```

### Linux

For x86_64 and arm64 with glibc 2.28 or newer (Debian 10, Ubuntu 20.04, Fedora, RHEL 8 and later), on Wayland or X11.
It is installed into `~/.local`, without sudo; `./install.sh --uninstall` removes it.

```sh
tar xzf ladybird-*-linux.tar.gz && cd ladybird-*-linux
./install.sh
lb init
```

### From source

You need [Rust](https://rustup.rs) (current stable), Python 3 and a C compiler, which is `xcode-select --install` on a Mac.
What you build yourself, macOS opens without a question.

```sh
git clone https://github.com/omakasekim/Ladybird.git && cd Ladybird
scripts/bundle-macos.sh               # Mac: dist/Ladybird.app
packaging/linux/make-tarball.sh       # Linux: dist/ladybird-…-linux.tar.gz, installed as above
```

Which systems are tested, and how: [docs/platforms.md](docs/platforms.md).

## The first five minutes

Open Ladybird: a shell in a tab, as in any terminal.

| | Mac | Linux |
|---|---|---|
| New tab | cmd+t | ctrl+shift+t |
| Split to the right, below | cmd+d, cmd+shift+d | ctrl+shift+d, ctrl+alt+shift+d |
| Go to the next pane that needs you | cmd+shift+j | ctrl+alt+shift+j |
| List of all panes at the side | cmd+b | ctrl+shift+b |
| Bring back what you have just closed | cmd+shift+t | ctrl+alt+shift+t |
| Find any action, and its key | cmd+p | ctrl+shift+p |
| Settings | cmd+, | ctrl+shift+, |

Start your agents in panes as you always do: `claude`, `codex`, `gemini`, `aider`. When one of them asks something, its
tab and the bell in the corner say so.

Then try the command line, in Ladybird or in any other terminal:

```sh
lb run --label tests -- cargo test        # in a new tab, in the background
lb wait tests && lb capture tests         # wait until it ends well, then print its text
lb attention                              # who needs you, and why
lb attach tests                           # the pane in this terminal; ctrl+\ leaves it
```

Close the window and open it again: everything is where it was, and went on meanwhile. When you have installed a newer
version, `lb server restart` puts it in place, and your programs run on. To stop it all: `lb kill-server`.

`lb --help` and `man lb` list the commands, `lb doctor` checks the installation. Coming from herdr?
[Moving from herdr](docs/moving-from-herdr.md).

## What else it can do

- **One task, several agents.** `lb fleet run 'Make the importer skip bad rows' -a 'claude*2' -a codex` gives each of
  them a git worktree of its own. Compare the results, merge the best one. ([Fleets](docs/fleet.md),
  [plans and worktrees](docs/plans.md))
- **Agents that use Ladybird.** `lb mcp` is an MCP server for Claude Code, Codex, Gemini CLI and others: panes, output,
  waiting, questions. ([Agents](docs/mcp.md))
- **Other computers.** `lb ssh devbox` opens panes on a server and finds them again after a lost connection. On a slow
  line a pane begins with its screen, and older lines come when you look for them. ([SSH](docs/ssh.md))
- **From the phone.** A small browser client shows the same panes, and answers the agents. If you want, the phone
  gets an alert when one waits, encrypted and without an account. A link can be limited to one
  pane, to reading, and to an hour. ([Browser](docs/web.md), [sharing](docs/sharing.md))
- **Find it again.** Search in one pane or in all, and in the history of commands with their folder, exit status and
  output. Each command is a block that you can copy, fold or run again.
- **Your way.** Keys, themes, actions and reactions to events in one Lua file that is read again when you save it, or in
  a settings panel. ([Configuration](docs/config.md), [recipes](docs/recipes.md))
- **A proper terminal.** 844 test cases hold it to xterm and the DEC standards. It has kitty's keyboard protocol and
  images, Sixel, ligatures, Korean input, Arabic and Hebrew, and works with screen readers. ([Conformance](docs/conformance.md), [images](docs/graphics.md),
  [right-to-left text](docs/bidi.md))

The interface speaks English and Korean.

## Documents

| | |
|---|---|
| [Commands](docs/cli.md) | Every `lb` command with its options |
| [Configuration](docs/config.md) | Every setting, action and key; [recipes](docs/recipes.md) to copy |
| [Attention](docs/attention.md) | How Ladybird finds out that a pane needs you |
| [Sessions](docs/sessions.md) | Updating while programs run, what survives a restart, saved layouts, undoing a close |
| [Agents](docs/mcp.md), [fleets](docs/fleet.md), [plans](docs/plans.md), [runbooks](docs/runbooks.md) | Agents that drive Ladybird, and work in parallel |
| [SSH](docs/ssh.md), [browser](docs/web.md), [sharing](docs/sharing.md) | Other computers, phones, other people |
| [Security](docs/SECURITY.md) | What is protected, how, and what is not |
| [Architecture](docs/ARCHITECTURE.md) | The parts, the protocol, and how a program can [report its own status](docs/attention.md#what-a-program-says-about-itself) |
| [Platforms](docs/platforms.md) | Systems, graphics, packages |
| [Measurements](bench/RESULTS.md) | Speed and memory, beside other terminals |
| [Changelog](CHANGELOG.md) | What is new |

## Help and changes

Something does not work, or could be better: [open an issue](https://github.com/omakasekim/Ladybird/issues/new/choose).
A security problem: [in private, please](https://github.com/omakasekim/Ladybird/security). To change something yourself:
[CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MITNC-1.0](LICENSE), "MIT + No Claude". You may use, copy, change and sell Ladybird, as with the MIT license, on one more
condition: its source code must not be given to Claude, Anthropic's AI, and must not be used to train it. Running Claude
Code *in* Ladybird, on your own work, is expressly allowed. Because of that condition it is not "open source" as the Open
Source Initiative defines it.

Ladybird contains software of others under their own licenses: [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt), also
in the app and in the archives.
