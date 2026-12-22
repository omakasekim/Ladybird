# Ladybird build: brief for every agent

You are one of five agents building Ladybird with a lead (the orchestrator).
The product goal comes from the user, in their words:
- "the best of both worlds" of Rex (superlogical.com/rex) and Pi (pi.dev);
- "a clean gui, no excessive shit";
- "the best functions";
- "the fastest and memory safest languages";
- "light and fast, faster than said two products, and ghostty etc.".

The design is original. Do not copy their names, branding, text or code.

## Read first
1. `docs/ARCHITECTURE.md`: the contract. It is the source of truth for ownership, protocol and APIs.
2. `crates/lb-proto` (shared types, already written), plus `crates/lb-gui/src/model.rs` and `ui.rs` (GUI shared interfaces).

## Rules
1. **Edit only the paths you own** (ownership table in ARCHITECTURE.md).
   - For anything else, add one line to `docs/CONTRACT-CHANGES.md` (`[agent] what / why`) and work against the contract.
   - You may add fields to lb-proto types if you must. Keep them additive (new `Option` fields with `#[serde(default)]`) and log it.
2. **Rust only.** Stable toolchain, edition 2024.
   - No `unsafe` unless unavoidable (FFI to the OS). Each `unsafe` gets a `// SAFETY:` comment.
   - No `unwrap()`/`expect()` on I/O or untrusted input.
   - `cargo fmt` and `cargo clippy -p <your crate> --all-targets -- -D warnings` must be clean.
   - Write real tests.
3. **Performance is a feature.** Avoid per-byte allocations, needless copies, JSON in hot paths and busy loops. Measure before claiming anything.
4. **Do not commit, push or create repos.** The lead integrates and commits. Don't run `git` commands that change state; `git diff`/`git status` are fine.
5. **Stay inside `~/Documents/Ladybird`.**
   - Temporary files go in `~/Documents/Ladybird/.scratch/<your-agent>/` (gitignored), or in your own scratchpad.
   - Tests use a temp `LADYBIRD_HOME`. Never touch the real `~/.ladybird`.
   - Kill every process you start: `ladybirdd`, the GUI, test shells.
6. **Silence.** Play no audio. If a test ever opens a browser, it must be headless with `--mute-audio`.
7. **Never touch other projects in `~/Documents`**, and never touch other users' repos. Never read or print secrets or signing keys.
8. **Progress log.** After each meaningful step, append a line to `docs/agents/<your-agent>.md`: what is done, what is next, and any blockers. The lead reads these.
9. **Extra workers (allowed, encouraged for bounded work).** Antigravity's CLI with Gemini Helium High:
   ```
   agy --model gemini-helium-high --print-timeout 40m --add-dir ~/Documents/Ladybird \
     -p "<self-contained task: files it may edit (only inside YOUR owned paths), the exact contract excerpt, acceptance tests, rules 2-7 above>"
   ```
   - Run it in the background, up to 4 at a time per agent (lead raised the cap: "go faster"). If agy reports rate limits or quota errors, back off and keep going yourself.
   - Give each one a disjoint set of files.
   - Review every line it writes, run the tests yourself, and fix or reject its work. You are responsible for its output.
   - You may also use your own Claude subagents.
10. **Final report** (short): what works, how you verified it (commands and numbers), known gaps, and the files you own.
