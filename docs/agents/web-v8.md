# web, campaign 8

- Proxy names: `lb-server/src/hosts.rs`, `share.hosts/host_add/host_remove`, `lb share host`. Closed by default, exact https names, forwarding headers only ever close. Tests: `lb-server/tests/proxy.rs` (a small real proxy), `lb-cli/tests/record.rs::share_host_add_ls_rm`.
- Clients (lb, GUI, lb-remote) send the token as `Authorization: Bearer`, not in the URL.
- Found and fixed: a WebSocket the server had closed (revoked share) was still read from when the client ignored the close frame. `proxy.rs::removing_a_name_…` failed without the fix.
- Snapshots deflated on request (kind 6), 128 KiB flow window in the browser: ctrl+c out of `yes` at 100 KB/s shows in about 2 s.
- Client rewritten around failure: `/app/ping` ("any answer will do") took a proxy's 502 for "token refused"; now only the server's own words count. Probe after wake, clock jump and silence.
- Found by the new checks: on a touch screen the browser's `mousedown` after a tap took the focus away again.
- vt's new functions: not re-implemented (1,000 lines); `lb-web/src/ext.rs` detects them and asks for a snapshot when the picture could differ. Fuzzed against lb_term.
- Feed speed, WASM under Node, before / after ext.rs, means of 4 interleaved runs: plain 59 / 58, colour 84 / 78, tui 70 / 68 MB/s: colour-heavy output is about 7 % slower, the price of looking at every CSI.
- Not checked: Safari, a real phone, real screen readers, the real `tailscale serve`.
