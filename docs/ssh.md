# SSH domains

Open a pane on any SSH host in one step. You need sshd there, and nothing else installed first.

```sh
lb ssh devbox                     # new tab on devbox's ladybirdd, attached here
lb ssh me@10.0.0.5:2222 -- htop   # run a command in the new pane
lb ssh devbox --attach p7         # attach to a pane that is already there
lb ssh devbox --plain             # just a remote shell, no Ladybird server
lb connect ssh devbox             # register it for the GUI and `lb --server devbox ...`
```

In the GUI, open the palette and choose **New tab on host…**. It lists your registered
servers, the `Host` entries of `~/.ssh/config`, and **Other host…**.

## Two modes

**Bootstrap** (the default). `lb` finds `ladybirdd` on the host (on `PATH`, or in
`~/.local/bin` and the other usual places) and starts it if it isn't running. It then opens a
`direct-streamlocal` channel to the server's socket. Panes live on the host: if the connection
drops, `lb ssh` reconnects with backoff and attaches the same pane again, and the GUI
reconnects by itself.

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
`User`, `Port`, `IdentityFile`, `IdentitiesOnly`, `ProxyJump` (one hop) and
`UserKnownHostsFile`. `ProxyCommand` and multi-hop `ProxyJump` are refused, not ignored.
`ForwardAgent` and `ForwardX11` are never honoured.

Auth uses ssh-agent keys first, then your identity files. An encrypted key that is not in the
agent is asked for on the terminal (CLI only).

## Host keys

Host keys are checked strictly against known_hosts. A changed key is refused, with no override.
An unknown key shows its `SHA256:` fingerprint and needs `yes` typed (CLI) or **Trust this key
and connect** (GUI). Details are in docs/SECURITY.md, "Native SSH".

`lb connect ssh --openssh` (or `$LADYBIRD_SSH=/path/to/ssh`) still uses the OpenSSH binary
with a control master.
