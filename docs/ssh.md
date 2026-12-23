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
`--reconnect-for` seconds (default 600) and attaches the same pane again, printing
`[host: reconnecting in 2.0 s (attempt 3)]` while it waits. A changed host key or a refused
login ends it at once. If it gives up, the pane keeps running: `lb ssh HOST --attach PANE`.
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
`LocalForward`, `RemoteForward` and `ForwardAgent` (see "Agent forwarding"). `ProxyCommand` is
refused, not ignored. `ForwardX11` is never honoured.

`ProxyJump` works as in OpenSSH: `ProxyJump a,b` dials `a`, then `b` through `a`, then the
target through `b`. Each hop is resolved through the config too (its own `HostName`, `User`,
`Port`, `IdentityFile`), and the first hop's own `ProxyJump` applies before it (so a bastion
behind another bastion works); later hops' own `ProxyJump` is overridden, as with `ssh -J`.
`ProxyJump none` turns it off. `-J a,b` (or `-J none`) on the command line replaces the
config's value. Chains of more than 8 hops and loops are refused.

Auth uses ssh-agent keys first, then your identity files. An encrypted key that is not in the
agent is asked for: on the terminal in the CLI, and in the GUI's SSH prompt (below). Up to three
tries. The unlocked key stays in memory until the process ends, so reconnects don't ask again.

## Port forwarding

`-L [bind:]port:host:hostport` listens here (on loopback unless you give a bind address; `*`
means all interfaces) and opens each connection to `host:hostport` from the remote host.
`-R [bind:]port:host:hostport` asks the remote host to listen (on its loopback by default; port
`0` lets it pick, and the chosen port is printed) and sends each connection to `host:hostport`
from here. Both repeat, and `LocalForward`/`RemoteForward` from `~/.ssh/config` are added.

Forwards outlive a dropped connection: `-L` keeps listening and the next connection brings the
session back; `-R` is requested again (on the same remote port) after each reconnect. A forward
that cannot be set up is reported and skipped, like ssh without `ExitOnForwardFailure`.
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
open with the agent and points `<remote LADYBIRD_HOME>/ssh-agent.sock` at it. New panes (from
`lb ssh -A`, or the GUI's "New tab on host…") get `SSH_AUTH_SOCK` set to that link, which is
updated on every reconnect. Panes that already existed (`--attach`) keep their environment.

## Host keys

Host keys are checked strictly against known_hosts. An unknown key shows its `SHA256:`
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
