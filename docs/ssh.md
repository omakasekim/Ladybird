# SSH domains

Open a pane on any SSH host in one step. You need sshd there, and nothing else installed first.

```sh
lb ssh devbox                     # new tab on devbox's ladybirdd, attached here
lb ssh me@10.0.0.5:2222 -- htop   # run a command in the new pane
lb ssh devbox --attach p7         # attach to a pane that is already there
lb ssh devbox --plain             # just a remote shell, no Ladybird server
lb ssh devbox -L 8080:localhost:80 -R 9000:localhost:3000   # with port forwards
lb ssh devbox -A                  # forward your ssh-agent (opt-in)
lb ssh devbox -J bastion,inner    # through two jump hosts
lb ssh devbox -N -L 5432:db:5432  # forwards only, no pane (like ssh -N)
lb connect ssh devbox             # register it for the GUI and `lb --server devbox ...`
```

In the GUI, open the palette and choose **New tab on host…**. It lists your registered
servers, the `Host` entries of `~/.ssh/config`, and **Other host…**.

## Two modes

**Bootstrap** (the default). `lb` finds `ladybirdd` on the host (on `PATH`, or in
`~/.local/bin` and the other usual places) and starts it if it isn't running. It then opens a
`direct-streamlocal` channel to the server's socket. Panes live on the host: if the connection
drops, `lb ssh` reconnects with backoff (0.25 s doubling to 8 s per try) for up to
`--reconnect-for` seconds (default 600) and attaches the same pane again. Meanwhile the pane stays on the
screen, and the last line says what is going on:
`Connection lost, trying again (ctrl+c: do not wait): host, in 2.0 s (attempt 3)`.
What you type then goes nowhere, except ctrl+c, which ends the waiting. A changed host key or a refused login ends it at once. If it
gives up, the pane keeps running: `lb ssh HOST --attach PANE`. If the program in the pane has ended meanwhile, you see
its last words, and `lb ssh` ends as well.
`lb --server NAME attach PANE` comes back in the same way, for ten minutes, unless the server was connected with
`--openssh`.
The GUI reconnects by itself, keeps the tab, and attaches its panes again.

If the host has no `ladybirdd`, `lb ssh` offers to upload this version's Linux tarball and
install it. The GUI does the same in a confirm. The tarball comes from `$LADYBIRD_DIST`, a
`dist/` next to `lb`, `./dist`, `$LADYBIRD_HOME/dist` or `~/.cache/ladybird/dist`. Nothing is
downloaded. The tarball's `.sha256` must match here, and the upload is checked again on the
host. `ladybirdd` and `lb` go into `~/.local/bin`. Use `--install --yes` to skip the question in
scripts.

**Plain** (`--plain`, or the choice at the install question). This gives a remote login shell
on a PTY, with no server on the host. It does not survive a disconnect, and it says so: in a
banner in the CLI, and as a `plain-ssh:HOST` tab label in the GUI.

## What is read from `~/.ssh/config`

`Host` (with wildcards and `!`), `Match host`/`originalhost`/`all`, `Include`, `HostName`,
`User`, `Port`, `IdentityFile`, `IdentitiesOnly`, `ProxyJump`, `UserKnownHostsFile`,
`ConnectTimeout` (15 seconds without it), `ServerAliveInterval` (15 without it, `0` turns it off;
three missed answers end the connection), `LocalForward`, `RemoteForward` and `ForwardAgent` (see
"Agent forwarding"). `ProxyCommand` is refused, not ignored. `ForwardX11` is never honoured.

`ProxyJump` works as in OpenSSH: `ProxyJump a,b` dials `a`, then `b` through `a`, then the
target through `b`. Each hop is resolved through the config too (its own `HostName`, `User`,
`Port`, `IdentityFile`), and the first hop's own `ProxyJump` applies before it (so a bastion
behind another bastion works); later hops' own `ProxyJump` is overridden, as with `ssh -J`.
`ProxyJump none` turns it off. `-J a,b` (or `-J none`) on the command line replaces the
config's value. Chains of more than 8 hops and loops are refused.

Auth uses ssh-agent keys first (those named by an `IdentityFile` before the others), then your
identity files. An encrypted key that is not in the agent is asked for: on the terminal in the
CLI, and in the GUI's SSH prompt (below). Up to three tries. The unlocked key stays in memory
until the process ends, so reconnects don't ask again.

A server allows only so many keys per login (`MaxAuthTries`, 6 by default). With more than that
in your agent the login fails with "too many keys were offered": name the right one with
`IdentityFile` and set `IdentitiesOnly yes` for that host.

Key files: OpenSSH's own format (Ed25519, ECDSA, RSA) and the older PEM and PKCS#8 files for RSA and
ECDSA, encrypted or not, including what macOS's `ssh-keygen -m PEM` and `-m PKCS8` write. Encrypted
PEM files may use AES or triple DES. Files with single DES and other old ciphers are not read: the error
says so, and `ssh-keygen -p -f KEY` converts the file in place.

`LANG`, `LC_ALL` and `LC_CTYPE` are sent, as ssh does with the usual `SendEnv LANG LC_*`; the
server decides whether it takes them.

## Port forwarding

`-L [bind:]port:host:hostport` listens here (on loopback unless you give a bind address; `*`
means all interfaces) and opens each connection to `host:hostport` from the remote host.
`-R [bind:]port:host:hostport` asks the remote host to listen (on its loopback by default; port
`0` lets it pick, and the chosen port is printed) and sends each connection to `host:hostport`
from here. Both repeat, and `LocalForward`/`RemoteForward` from `~/.ssh/config` are added.

Forwards outlive a dropped connection: `-L` keeps listening and the next connection brings the
session back; `-R` is requested again (on the same remote port) after each reconnect. A forward
that cannot be set up is reported and skipped, like ssh without `ExitOnForwardFailure`. After a
network drop sshd may hold a `-R` port for the old connection a while longer; it is asked for
again until it is free (or set `ClientAliveInterval` on the server to shorten that).

A forward whose reader stops (a paused download) holds back only itself, not the panes.
`-N` runs only the forwards, with no pane and nothing started on the host, until Ctrl-C.

For the GUI, save them with the server: `lb connect ssh devbox -L 8080:localhost:80 -R
0:localhost:3000`. They go into the `ssh` entry of `servers.json` (`local_forwards`,
`remote_forwards`, `jump`, `forward_agent`) and start when the GUI connects; disconnecting the
server stops them. `lb ssh` to the same server keeps what `lb connect ssh` saved.

## Agent forwarding

Off unless you ask: `lb ssh -A`, or `lb connect ssh -A` for the GUI. `ForwardAgent yes` in
`~/.ssh/config` alone only prints a note. The agent goes to the target only, never to jump
hosts. Anyone with root on the host can use your keys while you're connected, as with ssh.

In plain mode the remote shell gets the agent the usual way. In bootstrap mode the pane runs
under the remote `ladybirdd`, not under the SSH session, so Ladybird keeps one session channel
open with the agent and points `<remote LADYBIRD_HOME>/ssh-agent.sock` at it. The remote
`ladybirdd` (v0.7 and later) sets `SSH_AUTH_SOCK` to that link in every pane it starts: new tabs,
splits, `run`, restarted panes, and panes restored after it restarts, whichever client asked. The
link is updated on every reconnect. Panes that were already running (`--attach`) keep their
environment; restart them to change it. When nobody forwards an agent any more, new panes get the
one `ladybirdd` was started with, if that still exists. On an older remote server only tabs from
`lb ssh -A` and the GUI's "New tab on host…" get it.

## Slow connections

**Only what you look at.** A pane starts with its screen: a few KB, compressed. The lines above it follow
when the connection is quiet (300 of them), and more come while you scroll up, search, use copy mode or copy the output of a long
command. When a program prints faster than the connection takes, the window skips ahead, so that ctrl+c is
followed by the prompt.

What the window has it keeps. A tab that was shown before is there at once. When the connection breaks, its panes stay
readable, and afterwards only the lines that are new are sent, even if the server was restarted meanwhile. If
you are reading further up, the text stays where it is.

All this needs the same or a later version on the other computer. An older one still sends whole scrollbacks.

**In another terminal** (`lb ssh`, `lb --server NAME attach`) the screen comes first as well, and right behind it as much
of the history as arrives in half a second or so. A terminal cannot put lines above those it has, so older ones do not come
later: `lb capture --scrollback` has them, and the window. After a broken connection only the lines that are
new are sent, and they continue the ones in your scrollback. Of many thousands it is the last ones.

**`lb attach` on the other side of an `ssh`** does the same for a terminal that is far away. An `ssh` connection holds megabytes on
the way, and a prompt after ctrl+c would come behind all of them. So `lb attach` asks your terminal now and then how far it is
(`CSI 5 n`; the answer is `CSI 0 n`), and lets the server send no more than about a second ahead. It does so when `SSH_CONNECTION` or
`SSH_TTY` is set, but not with `--raw`. A terminal that does not answer within 3 seconds is not asked again.

**Predictive echo.** On a slow connection the GUI shows what you type at once, fainter and
underlined, until the server's own output confirms or replaces it. It is only drawn over the pane:
the text itself, copying, search and scrollback never contain a guess.

It keeps out of the way:

- `auto` (the default) does nothing on this machine's panes, and starts on remote ones when a
  round trip takes 40 ms (it stops below 25 ms).
- After Enter, or anything else it cannot predict, nothing shows until the server has echoed a
  character. So a password prompt never shows what you type. A line that reads like one
  ("Password:", "암호:") turns it off as well.
- A full-screen program has to echo four characters in a row first, and three wrong guesses end
  it until you leave the program.
- Nothing is guessed at the end of a line, in front of other text (unless the program has been
  seen to overwrite it, like an autosuggestion), for right-to-left or combining scripts, or for
  arrow keys and completion. Korean, Chinese and Japanese text from an input method is.
- A guess that gets no answer disappears after 0.4 to 3 seconds, depending on the connection.

Setting: `predictive_echo = "auto" | "always" | "never"` (Settings, Terminal). `lb ssh` in another
terminal does not have it.

**Connection state.** The sidebar, the status bar and Settings show a remote server's round-trip
time ("42 ms"), "not answering" when a reply is more than 5 seconds late, and "reconnecting" after
a drop. The time is measured with one small request at a time: every 30 seconds, or every 5 while
you type.

The GUI tries again by itself after a drop, at most every 5 seconds. A refused login or an
unanswered host key question is different: more attempts do not help, and OpenSSH 9.8 and later
lock out addresses that keep failing. It then waits until the key is recorded or you choose
**New tab on host…** for that server again, and otherwise tries once a minute.

## Host keys

Host keys are checked strictly against known_hosts. The server is asked for the key types already
on record there first, as OpenSSH does, so a host you know from `ssh` is not new here. An unknown key shows its `SHA256:`
fingerprint and needs `yes` typed (CLI) or **Trust this key and connect** (GUI). A changed key
is refused. The CLI has no override (use `ssh-keygen -R`).

## The GUI's SSH prompt

Questions from an SSH domain appear in an overlay inside the window, never in an OS dialog or a
terminal, one at a time:

- **Passphrase for ~/.ssh/id_ed25519**: a masked field. Enter unlocks, Escape skips the key.
- **Unknown host key**: the fingerprint, with **Cancel** focused. Tab moves to **Trust this
  key and connect**.
- **Host key changed**: a red warning with the recorded file and line and the new fingerprint.
  **Refuse** is the default (Enter and Escape refuse). **Replace the recorded key…** asks you to
  type the host entry (`devbox` or `[devbox]:2222`) before **Replace and connect** does
  anything; the old file is kept as `known_hosts.old`.

Forwards that fail and similar notes go to the activity list. Details are in docs/SECURITY.md,
"Native SSH".

`lb connect ssh --openssh` (or `$LADYBIRD_SSH=/path/to/ssh`) still uses the OpenSSH binary
with a control master.
