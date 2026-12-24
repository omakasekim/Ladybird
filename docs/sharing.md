# Sharing, presence and recording

## Share a session or a pane

```sh
lb share create --session main --read-only --expires 2h --label alice   # a viewer
lb share create --pane agent --expires 30m --label bob                  # a controller
lb share ls
lb share revoke alice        # by id or label; disconnects them at once
```

The token (`lbs_…`) is printed once. The server keeps only its SHA-256, in
`$LADYBIRD_HOME/shares.json`.

- A **viewer** can attach, read the screen and scrollback, see which of the shared panes wait for an
  answer, and wait on a pane.
- A **controller** can also type into the shared panes, and so answer their questions.
- Neither can see agent fleets, run commands, open or close panes, change the layout, or touch the clipboard, the
  config or uploads. Typing into a shell is still running commands, so share shells read-only.

Add `--web` to also print a browser link (`https://host:port/app/#token=…`, see docs/web.md): a
guest needs nothing installed, a phone works too.

To hand out links under a name with a real certificate, put a reverse proxy such as
`tailscale serve` in front and allow its name (docs/web.md, "Behind a reverse proxy"):

```sh
lb share host add mac.tail1234.ts.net
lb share create --session main --read-only --web   # https://mac.tail1234.ts.net/app/#token=…
lb share host rm mac.tail1234.ts.net               # closes it and disconnects who came in by it
```

Guests connect with the normal `lb` remote flags:

```sh
lb --server wss://my-mac.tailnet.ts.net:7711 --fingerprint sha256:… --token lbs_… attach p3
```

For guests on other machines, start the server on the network with
`lb server start --listen 0.0.0.0`. That turns TLS on, and the guest pins the printed
fingerprint. Share tokens are never accepted in clear text from the network.

## Presence

Each client can report a display name (`presence.set {name, focus?, cursor?}`). The server
broadcasts a `presence` event listing who is attached to which pane. The GUI sets the name from
`LADYBIRD_NAME`, else `$USER`. A browser that vanished (a phone that sleeps or lost its network) leaves
the list after 40 s. It shows small initials in the top-right corner of each pane that
someone else has open.

## Record and replay

```sh
lb record agent -o run.cast              # until the pane exits, ctrl+c, --duration or --max-size
lb record agent -o run.cast --input      # also what is typed (off by default: passwords)
lb replay run.cast --speed 2             # into a new tab
lb replay run.cast --check               # validate only
```

Files are asciicast v2, so `asciinema play run.cast` works too. Recording starts from the pane's
current screen (`--no-snapshot` starts blank), is written as it happens, and stops at
`--max-size` (default 100M).

Replay runs the file through the same sanitizer as session import. Clipboard writes, status,
resume and label sequences, titles, notifications and terminal queries are dropped, so a cast
from someone else can't act on your machine.
