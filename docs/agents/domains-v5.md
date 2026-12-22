# domains (v0.5.0): native SSH domains

- 2026-12-23: read CAMPAIGN-5/3, ARCHITECTURE, SECURITY, lb-remote. russh not in ~/.cargo/registry: adding it to lb-remote (one fetch).
- lb-remote: ssh_config.rs, known_hosts.rs, release.rs, native.rs (russh client, Domain w/ reconnect), testing.rs (in-process russh server); 49 tests green.
- NOTE: ran 'cargo fmt -p lb_gui' once (formats the whole crate, possibly other agents' in-progress files; formatting only).
- lb ssh / native lb connect ssh / GUI domain picker + host-key confirm wired; SECURITY.md + CONTRACT-CHANGES updated.
- lead deleted target/debug; rebuilding with CARGO_INCREMENTAL=0 from now on.
- final gate: clippy workspace clean; fmt diff only in lb-gui render/text/complex.rs (not mine); lb_remote 49, ssh_native 5, lb_gui net::ssh+app::domains 2 pass; df 100Gi free.
