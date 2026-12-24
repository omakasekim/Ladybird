# Ladybird campaign 8 (v0.8.0): close the documented gaps

Four agents. No new headline features: the gaps that the docs admit are closed, or stay documented with the reason. The completeness contract, the hard rules and the rules for sharing one working tree in docs/CAMPAIGN-7.md apply unchanged. docs/AGENT-BRIEF.md applies where it does not differ. In addition:

- Start state: v0.7.1, `cargo test --workspace` 2630 passed, 0 failed; clippy and fmt clean. Branch `work/v0.8`. The lead commits.
- No agy workers and no helpers this round: do the work yourself.
- Compare with an outside truth wherever there is one (xterm's documented behaviour, real sshd, real git, a real browser), not only with your own expectation.
- Every bug fix gets a test that fails without the fix. Check that it does.
- A performance path you touch is measured before and after, several runs each.
- The license files, headers and fields stay as they are.
- Never use rm on anything you did not create in this round.

| Agent | Owns | Goal |
|---|---|---|
| vt | lb-term, docs/conformance.md | the "Not supported" and "Failed" lists: DECLRMM/DECSLRM with every editing, scrolling, wrapping and cursor function that respects margins; DECSCA with DECSED/DECSEL/DECSERA; ISO SPA/EPA; DECERA/DECFRA/DECCRA; DECIC/DECDC/DECBI/DECFI; reverse wraparound (45); XTSAVE/XTRESTORE; colour specs of bad length; UK and national character sets. Snapshots, cold scrollback, reflow and exact restore must carry the new state. Fuzz the result. Plain-text throughput must not drop |
| fleet | lb-gui chrome/fleet.rs and review/, the fleet parts of lb-server and lb-cli, docs/fleet.md | picking single files and leaving conflicts from the panel (now only `lb fleet pick`); reviewing attempts that live on a remote server; goldens and translations for all of it |
| web | lb-web, the share and gateway parts of lb-server, docs/web.md, docs/sharing.md | access through a reverse proxy such as `tailscale serve`: explicit allowed host names, default closed, with DNS rebinding, Origin, cookies and tokens still safe and tested; then a review of the web client against the desktop one: what is missing or wrong on a phone, for a screen reader, after sleep and on a bad link; real headless Chrome tests |
| proof | tests, fuzz, packaging, lb-remote, docs/platforms.md, docs/ssh.md, docs/SECURITY.md | fault injection and long runs (many panes, days simulated, full disk, killed server, clock changes); upgrade from real 0.6.0, 0.7.0 and 0.7.1 state directories; encrypted ECDSA PEM and PKCS#8 keys if the crates in the local registry allow it; the golden tolerance that hides a small button; leftover test homes in /tmp made by our own tests; every README and docs command run in a temp home. Fix what this finds anywhere, as small logged edits |

Logs: docs/agents/<name>-v8.md. CHANGELOG.md: one "Unreleased" section with a subsection per agent. Report only at the end: what works, how it was verified with a verbatim line of passing output, what is still open.
