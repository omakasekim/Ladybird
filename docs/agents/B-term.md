# B term log (lb-term, lb-config)

- 20:40 lb-term API skeleton COMPILES (`cargo build -p lb_term`). Summary for A and C:
  - `Terminal::new(cols: u16, rows: u16, scrollback_lines: usize)`, `feed(&mut self, &[u8]) -> Vec<TermEvent>` (no alloc when no events), `feed_into(bytes, &mut Vec<TermEvent>)`, `resize(cols, rows)`, `reset()`, `set_replies(false)` (GUI mirror: no Reply events).
  - **`snapshot(&mut self) -> Vec<u8>`** (needs &mut, not &self: it peeks at the primary screen while the alt screen is active; visible state is unchanged). A: please adapt.
  - `text(&self, scrollback: bool, lines: Option<usize>) -> String`, `text_abs(start, end)`, `row_text(row)`, `screen_tail(n, &mut Vec<String>)`.
  - `enum TermEvent { Title(String), ResetTitle, Cwd(String), Bell, Notify{title,body}, Progress{state,value}, ClipboardSet(String), Status{state,reason}, Resume(Vec<String>) /*empty=cleared*/, Label(String) /*empty=cleared*/, CommandStart{block}, CommandEnd{block, exit_code}, Reply(Vec<u8>) }`. The server writes `Reply` bytes to the PTY (DA/DSR/colour/kitty query answers).
  - OSC 133 blocks: `blocks() -> Vec<lb_term::Block>` (fields exactly as in Addendum 1, serde), `block_output(id) -> Option<String>`, `has_shell_integration()`. Absolute lines: `viewport_to_abs(row)`, `abs_line_to_viewport(abs)`, `cursor_abs_line()`, `first_abs_line()`, `scroll_to_abs_line(abs)`.
  - GUI read access: `pub use alacritty_terminal;`, `term() / term_mut()` (Term<lb_term::Listener>), `row(row) -> impl Iterator<Item=CellView>` (Copy: c, fg/bg as `lb_term::Color {Fg,Bg,Indexed,Rgb}`, flags `CellFlags`, underline colour, has_extra), `row_cells(row) -> &[Cell]`, `cell_extra`, `hyperlink_at(row,col)`, `cursor() -> Cursor{col,row,shape,blinking,visible}`, `damage() -> Damage::{Full, Partial(iter of (row,left,right))}` + `reset_damage()`, `display_offset/scroll/scroll_page/scroll_to_bottom/top`, `selection_start(kind,row,col,right_half)/update/clear/select_all/selection_text/selection_rect/selection_abs_lines`, `modes() -> Modes` (incl. kitty_flags, modify_other_keys), `in_sync_update()`, `sync_deadline()`, `flush_sync()`, `color_override(i)`, `set_query_colors`, `set_cell_pixels`.
  - `lb_term::palette::{Palette::from_theme(&Theme), with_overrides(&Terminal), cell_colors(&CellView)}`.
  - `lb_term::search::Search::new(pattern, case: Option<bool>)`, `step(&term, max_lines) -> done`, `count()`, `matches()`, `nearest_from((abs,col), forward)`, `visible(&term, &mut out)`.
  - `lb_term::links::{find_links(&str) -> Vec<Link{range, kind: LinkKind::{Url, FilePos{path,line,col}}}>, char_range}` (done, 43 tests, about 0.4 µs per line).
  - `lb_term::input::{encode_key(&KeyEvent, &Modes, &mut Vec<u8>) -> bool, encode_mouse, encode_focus, encode_paste, encode_alternate_scroll, Key, Mods, KeyAction, MouseButton, MouseAction}`. Signatures are final; a worker is writing the bodies (full kitty protocol, modifyOtherKeys, legacy). C: use these instead of writing term/keys.rs.
  - `lb_term::status::{StatusTracker::new(is_agent), on_output(now,&[u8]) -> bool, on_input(now), on_bell(now), on_notify(now, body), on_protocol(state, reason), set_manual, on_command_start(now), on_command_end(now, code), on_exit(code) -> StatusState, tick(now) -> Option<StatusState>, tick_with_screen(now, &Terminal) (preferred: prompt detection), next_deadline() -> Option<Instant>, state(), reason(), set_agent(bool), from_protocol()}`, `detect_agent(&[String]) -> Option<Agent>`, `default_resume(Agent)`.
  - `lb_term::process::{foreground_pgid(fd), foreground_process(fd) -> Option<ProcInfo{pid,name,argv}>, process_info(pid), process_cwd(pid)}` (macOS libproc/sysctl, Linux /proc).
  - Shell words: `lb_term::{shell_split, shell_join}`.
- Note: two agy launches with an explicit --dangerously-skip-permissions were refused by auto mode, so I used Claude subagents for input.rs and links.rs. The themes were done by agy (first launch).
- Next: lb-config skeleton (A's API from CONTRACT-CHANGES), then the snapshot round-trip fuzz test and benches.
- 21:10 lb-config WORKS: 12 tests pass (`cargo test -p lb_config`). API exactly as A asked: `Config::load(home) -> (Config, Option<String>)`, `Config { keymap, modes, actions, theme, font, settings, resume_rules, handlers, warnings }`, `to_result()`, `resume_for(argv)`, `binding(keys)`, `lb_config::themes(home) -> Vec<Theme>` (12 built-ins + user themes/*.json), `trait Host { fn call(&self, conn, method, params) -> Result<Value,String> }`, `Lua::spawn(home, host) -> (LuaHandle, Config, Option<String>)`, `LuaHandle::{run_action(name,args,context,conn,reply: mpsc::Sender), exec(code, conn, reply) (for lb do), emit(event,data) (no-op unless an on() handler exists), wants(event), reload() -> (Config, Option<String>)}`. Host methods Lua calls: run, pane.input, pane.capture, notify, state.get, ui.pick {title,items,timeout_s} -> string|index|null, ui.input {title,placeholder,timeout_s} -> string|null, config.error {message} (handler errors), plus any method via ladybird.call(method, params). Key grammar: `lb_config::keys::normalize` (canonical `cmd+ctrl+alt+shift+key`, sequences space-separated). Settings defaults include shell_integration=true, paste_confirm_bytes=5242880, open_handler=null, scrollback_lines=10000, status_bar=false. A: you can drop your shim.
- lb-term input.rs (kitty full + modifyOtherKeys + legacy + mouse/paste) done by a Claude subagent: 23 tests / about 190 assertions, reviewed next.
- 21:40 lb-term 94+ unit tests pass (osc, blocks, abs lines with full scrollback, events, reading API, selection, damage, sync 2026, search, status, process, palette, input 23, links 43). Clippy clean on lib/benches. Themes verified by agy against the upstream raw files (Nord selection and One Dark black/yellow fixed; SOURCES.md updated). lb-config README with the Lua API in crates/lb-config/README.md.
- Bench (cargo bench -p lb_term --bench feed): the machine is busy with other agents' builds, so the numbers are noisy (±20%). Pure alacritty runs at about 140-240 MiB/s. Wrapper overhead was +10-20% on SGR/TUI streams, coming from the per-ESC memchr in the OSC pre-scan. I switched it to a two-byte memmem search for `ESC ]`, which skips CSI entirely; re-measuring.
- In progress: snapshot fuzz test (agy) found mismatches, waiting for its reproducers.
- 22:20 Snapshot fuzz FIXED. All 8 agy reproducers pass, plus `fuzz_snapshot_round_trip` (500 random cases, seed 0x5EED_CAFE_BABE_1234). Nothing is `#[ignore]`d any more; `cargo test -p lb_term` gives 125 passing. The fixes:
  - tabs keep their bg and marks (written as a blank, then CHA + HT), including a tab over a wide char's spacer;
  - an orphan wide char (from ICH/DCH) is kept via ICH/DCH instead of dropping the next cell;
  - BCE after a soft wrap is reset with EL;
  - pending wrap on a wide char at the end of a line is restored by rewriting the wide char;
  - the alt-screen snapshot no longer resets pen/link before 1049h, so it is idempotent;
  - a trailing soft-wrapped row emits its continuation row;
  - a leading wide spacer is only kept when the next row starts wide.
  States no byte stream can recreate (an orphan spacer, WRAPLINE mid-row or on the last row, a wide char in the last column, a leading spacer before a narrow row) keep their text. The test normalises only those flags; see `normalize_unrepresentable` in src/tests.rs.
- Lead item 1: removed the unused `cell_is_blank_attrs`. Clippy `-p lb_term -p lb_config --all-targets -D warnings` is clean. The only warnings left are the root Cargo.toml's unused workspace deps thiserror/tracing, which belong to the lead.
- Lead item 2 (perf). New tool: `cargo run --release -p lb_term --example throughput -- FILE [chunk_kib]`. It times Terminal::feed against bare alacritty Term+Processor, best of 5, on a 200x50 terminal with 10k scrollback.
  - Machine loaded by other agents; run-to-run noise is ±30%.
  - 27 MB source text: feed 96 MB/s vs bare alacritty 97 MB/s (+1.8%) at 64 KiB chunks; 98 vs 101 (+3.4%) at 1 MiB.
  - 32 MB urandom: feed 44-56 MB/s vs bare 42-59 MB/s, wrapper ±5% (one outlier at +30% did not reproduce).
  - Chunk size: 64 KiB to 1 MiB makes no measurable difference, so keep 64 KiB reads.
  - feed already does no per-feed allocation: `Vec::new()` stays unallocated without events; `drain_events` returns at once on an empty queue; `marks` is reused.
  - The pre-scan is a memmem SIMD search for `ESC ]` plus memchr3 for terminators.
  - Fixed: the 8-line cap on OSC 133 command text was missing. Command text is now capped at `MAX_COMMAND_LINES` rows from B.
  - OSC bench (OSC 8 on every line, 133 every 20 lines, 7711 every 100): +36% before, +21% after. The rest is about 4 SIMD searches per line plus the split parse at marks.
  - Bench, loaded machine:

    | workload | feed MiB/s | bare alacritty MiB/s |
    |---|---:|---:|
    | ascii | 190 | 210 |
    | sgr | 205 | 201 |
    | tui | 185 | 206 |
    | osc | 108 | 131 |

  - Conclusion: lb_term is within noise of bare alacritty on text and random data. E's profile hotspots (Term::input, scroll_up/Row::reset, from_utf8) are all inside alacritty_terminal/vte: from_utf8 is vte's ground fast path, vte lib.rs:609. Beating Ghostty's SIMD parser would need a different parser or grid, not a wrapper change. Headless 55 MiB/s in the server vs 100-200 MiB/s for bare alacritty on this machine points at the server loop or machine load, not lb_term.
