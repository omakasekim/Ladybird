use super::*;

use alacritty_terminal::grid::{Charsets, Grid};
use alacritty_terminal::vte::ansi::{CharsetIndex, Color as VColor};

const MODE_MASK: TermMode = TermMode::SHOW_CURSOR
    .union(TermMode::APP_CURSOR)
    .union(TermMode::APP_KEYPAD)
    .union(TermMode::MOUSE_REPORT_CLICK)
    .union(TermMode::MOUSE_DRAG)
    .union(TermMode::MOUSE_MOTION)
    .union(TermMode::MOUSE_MODE)
    .union(TermMode::BRACKETED_PASTE)
    .union(TermMode::SGR_MOUSE)
    .union(TermMode::FOCUS_IN_OUT)
    .union(TermMode::ALT_SCREEN)
    .union(TermMode::LINE_WRAP)
    .union(TermMode::ALTERNATE_SCROLL)
    .union(TermMode::ORIGIN)
    .union(TermMode::DISAMBIGUATE_ESC_CODES)
    .union(TermMode::REPORT_EVENT_TYPES)
    .union(TermMode::REPORT_ALTERNATE_KEYS)
    .union(TermMode::REPORT_ALL_KEYS_AS_ESC)
    .union(TermMode::REPORT_ASSOCIATED_TEXT);

#[derive(Clone, Debug, PartialEq, Eq)]
struct CellDump {
    c: char,
    fg: VColor,
    bg: VColor,
    flags: CellFlags,
    underline: Option<VColor>,
    zerowidth: Vec<char>,
    hyperlink: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CursorDump {
    point: (i32, usize),
    input_needs_wrap: bool,
    fg: VColor,
    bg: VColor,
    flags: CellFlags,
    underline: Option<VColor>,
    hyperlink: Option<(String, String)>,
    charsets: Charsets,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GridDump {
    cols: usize,
    rows: usize,
    history_size: usize,
    cursor: (i32, usize),
    input_needs_wrap: bool,
    charsets: Charsets,
    saved_cursor: CursorDump,
    /// Lines in order from `-(history_size as i32)` to `rows as i32 - 1`.
    lines: Vec<Vec<CellDump>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TermDump {
    primary: GridDump,
    alt: Option<GridDump>,
    modes: TermMode,
    title: String,
    scroll_region: std::ops::Range<usize>,
    tabs: Vec<bool>,
    active_charset: CharsetIndex,
}

/// States that no byte stream can recreate (left behind by ICH/DCH cutting through wide chars
/// or wrapped lines). The snapshot keeps their content; only these flags are ignored.
fn normalize_unrepresentable(lines: &mut [Vec<CellDump>]) {
    let n = lines.len();
    for li in 0..n {
        let next_starts_wide = li + 1 < n
            && lines[li + 1]
                .first()
                .is_some_and(|c| c.flags.contains(CellFlags::WIDE_CHAR));
        let row = &mut lines[li];
        let cols = row.len();
        for i in 0..cols {
            let prev_wide = i > 0 && row[i - 1].flags.contains(CellFlags::WIDE_CHAR);
            let c = &mut row[i];
            if c.flags.contains(CellFlags::WIDE_CHAR) && i + 1 == cols {
                // A wide char in the last column (pushed there by ICH) cannot be written back.
                c.flags.remove(CellFlags::WIDE_CHAR);
                c.c = ' ';
                c.zerowidth.clear();
            }
            if c.flags.contains(CellFlags::WIDE_CHAR_SPACER) && !prev_wide {
                c.flags.remove(CellFlags::WIDE_CHAR_SPACER);
            }
            // WRAPLINE mid-row (DCH) or on the very last row (nothing to wrap into).
            if c.flags.contains(CellFlags::WRAPLINE) && (i + 1 != cols || li + 1 == n) {
                c.flags.remove(CellFlags::WRAPLINE);
            }
            if c.flags.contains(CellFlags::LEADING_WIDE_CHAR_SPACER)
                && (i + 1 != cols || !next_starts_wide)
            {
                c.flags.remove(CellFlags::LEADING_WIDE_CHAR_SPACER);
            }
            if c.flags.contains(CellFlags::LEADING_WIDE_CHAR_SPACER) {
                // The placeholder takes the pen of the wide char replayed after it; its own
                // (invisible) attributes cannot be reproduced separately.
                c.fg = VColor::Named(alacritty_terminal::vte::ansi::NamedColor::Foreground);
                c.bg = VColor::Named(alacritty_terminal::vte::ansi::NamedColor::Background);
                c.flags &= CellFlags::LEADING_WIDE_CHAR_SPACER | CellFlags::WRAPLINE;
                c.hyperlink = None;
                c.underline = None;
            }
        }
    }
}

fn dump_grid(grid: &Grid<Cell>) -> GridDump {
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let history_size = grid.history_size();
    let top = -(history_size as i32);
    let bottom = rows as i32;
    let mut lines = Vec::with_capacity(history_size + rows);
    for l in top..bottom {
        let row = &grid[Line(l)][..];
        let mut cells = Vec::with_capacity(cols);
        for c in row {
            let (underline, zerowidth, hyperlink) = if c.extra.is_some() {
                (
                    c.underline_color(),
                    c.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
                    c.hyperlink().map(|h| h.uri().to_owned()),
                )
            } else {
                (None, Vec::new(), None)
            };
            cells.push(CellDump {
                c: c.c,
                fg: c.fg,
                bg: c.bg,
                flags: c.flags,
                underline,
                zerowidth,
                hyperlink,
            });
        }
        lines.push(cells);
    }
    normalize_unrepresentable(&mut lines);
    let dump_cursor = |c: &alacritty_terminal::grid::Cursor<Cell>| {
        let (underline, hyperlink) = if c.template.extra.is_some() {
            (
                c.template.underline_color(),
                c.template
                    .hyperlink()
                    .map(|h| (h.id().to_owned(), h.uri().to_owned())),
            )
        } else {
            (None, None)
        };
        CursorDump {
            point: (c.point.line.0, c.point.column.0),
            input_needs_wrap: c.input_needs_wrap,
            fg: c.template.fg,
            bg: c.template.bg,
            flags: c.template.flags,
            underline,
            hyperlink,
            charsets: c.charsets,
        }
    };
    let p = grid.cursor.point;
    GridDump {
        cols,
        rows,
        history_size,
        cursor: (p.line.0, p.column.0),
        input_needs_wrap: grid.cursor.input_needs_wrap,
        charsets: grid.cursor.charsets,
        saved_cursor: dump_cursor(&grid.saved_cursor),
        lines,
    }
}

fn grid_dump(t: &mut Terminal) -> TermDump {
    let modes = t.mode() & MODE_MASK;
    let title = t.title().to_owned();
    let scroll_region = t.mode_state.scroll_region.clone();
    let tabs = t.mode_state.tabs.clone();
    let active_charset = t.mode_state.active_charset;
    let alt_active = modes.contains(TermMode::ALT_SCREEN);
    if alt_active {
        let term = t.term_mut();
        let alt_grid = term.grid().clone();
        let selection = term.selection.take();
        let alt = dump_grid(&alt_grid);
        term.swap_alt();
        let primary = dump_grid(term.grid());
        term.swap_alt();
        *term.grid_mut() = alt_grid;
        term.selection = selection;
        TermDump {
            primary,
            alt: Some(alt),
            modes,
            title,
            scroll_region,
            tabs,
            active_charset,
        }
    } else {
        let primary = dump_grid(t.term().grid());
        TermDump {
            primary,
            alt: None,
            modes,
            title,
            scroll_region,
            tabs,
            active_charset,
        }
    }
}

fn first_grid_diff(label: &str, a: &GridDump, b: &GridDump) -> Option<String> {
    if a.cols != b.cols || a.rows != b.rows {
        return Some(format!(
            "{label}: size mismatch: ({}x{}) vs ({}x{})",
            a.cols, a.rows, b.cols, b.rows
        ));
    }
    if a.history_size != b.history_size {
        return Some(format!(
            "{label}: history_size mismatch: {} vs {}",
            a.history_size, b.history_size
        ));
    }
    if a.cursor != b.cursor {
        return Some(format!(
            "{label}: cursor mismatch: {:?} vs {:?}",
            a.cursor, b.cursor
        ));
    }
    if a.input_needs_wrap != b.input_needs_wrap {
        return Some(format!(
            "{label}: input_needs_wrap mismatch: {} vs {}",
            a.input_needs_wrap, b.input_needs_wrap
        ));
    }
    if a.charsets != b.charsets {
        return Some(format!(
            "{label}: charsets mismatch: {:?} vs {:?}",
            a.charsets, b.charsets
        ));
    }
    if a.saved_cursor != b.saved_cursor {
        return Some(format!(
            "{label}: saved_cursor mismatch:\n  expected: {:?}\n  got:      {:?}",
            a.saved_cursor, b.saved_cursor
        ));
    }
    let hist = a.history_size as i32;
    for (idx, (ra, rb)) in a.lines.iter().zip(b.lines.iter()).enumerate() {
        let line_no = idx as i32 - hist;
        for (col, (ca, cb)) in ra.iter().zip(rb.iter()).enumerate() {
            if ca != cb {
                return Some(format!(
                    "{label}: first differing cell at line={line_no} col={col}:\n  expected: {ca:?}\n  got:      {cb:?}"
                ));
            }
        }
    }
    None
}

fn first_diff(a: &TermDump, b: &TermDump) -> Option<String> {
    if a.modes != b.modes {
        return Some(format!("modes mismatch: {:?} vs {:?}", a.modes, b.modes));
    }
    if a.title != b.title {
        return Some(format!("title mismatch: {:?} vs {:?}", a.title, b.title));
    }
    if a.scroll_region != b.scroll_region {
        return Some(format!(
            "scroll_region mismatch: {:?} vs {:?}",
            a.scroll_region, b.scroll_region
        ));
    }
    if a.tabs != b.tabs {
        return Some(format!("tabs mismatch: {:?} vs {:?}", a.tabs, b.tabs));
    }
    if a.active_charset != b.active_charset {
        return Some(format!(
            "active_charset mismatch: {:?} vs {:?}",
            a.active_charset, b.active_charset
        ));
    }
    if let Some(d) = first_grid_diff("primary", &a.primary, &b.primary) {
        return Some(d);
    }
    match (&a.alt, &b.alt) {
        (Some(aa), Some(ab)) => first_grid_diff("alt", aa, ab),
        (None, None) => None,
        _ => Some(format!(
            "alt presence mismatch: {} vs {}",
            a.alt.is_some(),
            b.alt.is_some()
        )),
    }
}

fn escape_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        match b {
            b'\x1b' => s.push_str("\\x1b"),
            b'\r' => s.push_str("\\r"),
            b'\n' => s.push_str("\\n"),
            b'\t' => s.push_str("\\t"),
            b'\\' => s.push_str("\\\\"),
            0x20..=0x7e => s.push(b as char),
            _ => s.push_str(&format!("\\x{b:02x}")),
        }
    }
    s
}

fn assert_round_trip(cols: u16, rows: u16, scrollback: usize, input: &[u8], ctx: &str) {
    let mut a = Terminal::new(cols, rows, scrollback);
    a.feed(input);
    let dump_before = grid_dump(&mut a);
    let snap = a.snapshot();
    let dump_after = grid_dump(&mut a);
    if let Some(diff) = first_diff(&dump_before, &dump_after) {
        panic!(
            "{ctx}: snapshot() mutated terminal!\n{diff}\nsize: {cols}x{rows} sb={scrollback}\ninput: {}\nsnap:  {}",
            escape_bytes(input),
            escape_bytes(&snap)
        );
    }

    let mut b = Terminal::new(cols, rows, scrollback);
    b.feed(&snap);
    let dump_b = grid_dump(&mut b);
    if let Some(diff) = first_diff(&dump_before, &dump_b) {
        panic!(
            "{ctx}: round-trip mismatch!\n{diff}\nsize: {cols}x{rows} sb={scrollback}\ninput: {}\nsnap:  {}",
            escape_bytes(input),
            escape_bytes(&snap)
        );
    }

    let snap_b = b.snapshot();
    // Byte-identical re-snapshots are expected, except where unrepresentable leftovers (see
    // normalize_unrepresentable) were already normalised away in `b`: then the grid of a third
    // terminal fed from `b`'s snapshot must still match.
    let mut c = Terminal::new(cols, rows, scrollback);
    c.feed(&snap_b);
    if snap != snap_b && first_diff(&dump_b, &grid_dump(&mut c)).is_some() {
        let at = snap
            .iter()
            .zip(snap_b.iter())
            .position(|(x, y)| x != y)
            .unwrap_or(snap.len().min(snap_b.len()));
        let from = at.saturating_sub(80);
        panic!(
            "{ctx}: snapshot not idempotent at byte {at}!\n  a: {}\n  b: {}\nsize: {cols}x{rows} sb={scrollback}\ninput:  {}\nsnap_a: {}\nsnap_b: {}",
            escape_bytes(&snap[from..(at + 80).min(snap.len())]),
            escape_bytes(&snap_b[from..(at + 80).min(snap_b.len())]),
            escape_bytes(input),
            escape_bytes(&snap),
            escape_bytes(&snap_b)
        );
    }

    // Read as a snapshot it is exact: no tolerance.
    let mut d = Terminal::new(cols, rows, scrollback);
    d.feed_snapshot(&snap);
    if let Some(diff) = a.difference(&mut d, false) {
        panic!(
            "{ctx}: not exact!\n{diff}\nsize: {cols}x{rows} sb={scrollback}\ninput: {}\nsnap:  {}",
            escape_bytes(input),
            escape_bytes(&snap)
        );
    }
    assert_eq!(
        escape_bytes(&d.snapshot()),
        escape_bytes(&snap),
        "{ctx}: the snapshot of the rebuilt terminal differs\nsize: {cols}x{rows} sb={scrollback}\ninput: {}",
        escape_bytes(input)
    );
}

// ---- deterministic tests ----------------------------------------------------------------

#[test]
fn plain_text() {
    assert_round_trip(
        80,
        24,
        100,
        b"Hello, world!\r\nSecond line\r\nThird",
        "plain_text",
    );
}

#[test]
fn wrapped_long_lines() {
    let mut input = Vec::new();
    input.extend_from_slice(&b"a".repeat(25));
    input.extend_from_slice(b"\r\n");
    input.extend_from_slice(&b"0123456789".repeat(4));
    assert_round_trip(10, 8, 100, &input, "wrapped_long_lines");
}

#[test]
fn cjk_wide_chars_and_overflow_at_last_col() {
    // cols = 7 (odd): after 3 CJK chars (6 cols), the 4th does not fit at col 6 and wraps,
    // leaving a LEADING_WIDE_CHAR_SPACER at col 6.
    let input = "中文한국語\r\nA中文B\r\n123456中";
    assert_round_trip(
        7,
        8,
        50,
        input.as_bytes(),
        "cjk_wide_chars_and_overflow_at_last_col",
    );
}

#[test]
fn combining_marks() {
    let input = "e\u{0301} a\u{0300}\u{0308} cafe\u{0301}\r\n\u{006f}\u{0302}\u{0323}";
    assert_round_trip(20, 6, 50, input.as_bytes(), "combining_marks");
}

#[test]
fn emoji() {
    let input = "Hi \u{1F600} \u{1F680} \u{2728} end\r\n\u{1F389}\u{1F525}";
    assert_round_trip(20, 6, 50, input.as_bytes(), "emoji");
}

#[test]
fn sgr_attributes() {
    let input = concat!(
        "\x1b[1mbold\x1b[0m ",
        "\x1b[2mdim\x1b[0m ",
        "\x1b[3mitalic\x1b[0m ",
        "\x1b[4munderline\x1b[0m ",
        "\x1b[4:3mundercurl\x1b[0m ",
        "\x1b[7minverse\x1b[0m ",
        "\x1b[8mhidden\x1b[0m ",
        "\x1b[9mstrike\x1b[0m ",
        "\x1b[1;3;4:3;7;9mall\x1b[0m",
    );
    assert_round_trip(80, 6, 50, input.as_bytes(), "sgr_attributes");
}

#[test]
fn sgr_colors_16_256_truecolor() {
    let mut s = String::new();
    for i in 0..8 {
        s.push_str(&format!(
            "\x1b[{};{}m{}\x1b[0m",
            30 + i,
            40 + ((i + 1) % 8),
            i
        ));
    }
    for i in 0..8 {
        s.push_str(&format!(
            "\x1b[{};{}m{}\x1b[0m",
            90 + i,
            100 + ((i + 1) % 8),
            i
        ));
    }
    s.push_str("\r\n");
    for i in (0..256).step_by(17) {
        s.push_str(&format!("\x1b[38;5;{i};48;5;{}mX\x1b[0m", 255 - i));
    }
    s.push_str("\r\n\x1b[38;2;12;134;255;48;2;200;50;10mRGB\x1b[0m");
    assert_round_trip(40, 6, 50, s.as_bytes(), "sgr_colors_16_256_truecolor");
}

#[test]
fn sgr_underline_color() {
    let input = concat!(
        "\x1b[4:3;58;2;255;64;32mred curl\x1b[0m ",
        "\x1b[4;58;5;208morange ul\x1b[59m default ul\x1b[0m",
    );
    assert_round_trip(40, 6, 50, input.as_bytes(), "sgr_underline_color");
}

#[test]
fn bce_erase_with_bg_color() {
    let input = "hello world\x1b[5G\x1b[41m\x1b[K\r\nsecond\x1b[44m\x1b[K";
    assert_round_trip(20, 6, 50, input.as_bytes(), "bce_erase_with_bg_color");
}

#[test]
fn tabs() {
    let input = "a\tb\tc\r\n\tindented\r\n1234567\t8\t9";
    assert_round_trip(40, 6, 50, input.as_bytes(), "tabs");
}

#[test]
fn osc8_hyperlinks() {
    let input = concat!(
        "see \x1b]8;id=link1;https://example.com\x1b\\Example\x1b]8;;\x1b\\ and ",
        "\x1b]8;;https://ladybird.org\x1b\\Ladybird\x1b]8;;\x1b\\.",
    );
    assert_round_trip(40, 6, 50, input.as_bytes(), "osc8_hyperlinks");
}

#[test]
fn cursor_positions_and_pending_wrap() {
    assert_round_trip(10, 6, 50, b"hi\x1b[3;7H", "cursor_mid");
    assert_round_trip(10, 6, 50, b"0123456789", "cursor_pending_wrap");
    assert_round_trip(
        10,
        6,
        50,
        b"line1\r\n\x1b[6;10HX",
        "cursor_pending_wrap_bottom_right",
    );
    assert_round_trip(10, 6, 50, b"\x1b[31;1m\x1b[4;5H", "cursor_with_pen");
}

#[test]
fn cursor_hidden() {
    assert_round_trip(20, 6, 50, b"hidden\x1b[?25l", "cursor_hidden");
}

#[test]
fn alt_screen_vim_like() {
    let input = concat!(
        "primary line 1\r\nprimary line 2\r\nprimary line 3",
        "\x1b[?1049h",
        "\x1b[2J",
        "\x1b[1;1H\x1b[7m HEADER \x1b[0m",
        "\x1b[3;5Hvim buffer text",
        "\x1b[6;1H~",
        "\x1b[3;10H",
    );
    assert_round_trip(30, 8, 100, input.as_bytes(), "alt_screen_vim_like");

    // Independently verify primary screen restoration after leaving alt screen.
    let mut a = Terminal::new(30, 8, 100);
    a.feed(input.as_bytes());
    let snap = a.snapshot();
    let mut b = Terminal::new(30, 8, 100);
    b.feed(&snap);
    a.feed(b"\x1b[?1049l");
    b.feed(b"\x1b[?1049l");
    let da = grid_dump(&mut a);
    let db = grid_dump(&mut b);
    if let Some(diff) = first_diff(&da, &db) {
        panic!("alt_screen_vim_like after exit:\n{diff}");
    }
}

#[test]
fn bracketed_paste_and_mouse_modes() {
    let input =
        b"modes\x1b[?2004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?1h\x1b=";
    assert_round_trip(30, 6, 50, input, "bracketed_paste_and_mouse_modes");
}

#[test]
fn kitty_keyboard_push() {
    assert_round_trip(30, 6, 50, b"kitty\x1b[>1u", "kitty_keyboard_push_1");
    assert_round_trip(30, 6, 50, b"kitty\x1b[>15u", "kitty_keyboard_push_15");
}

#[test]
fn title_osc2() {
    assert_round_trip(
        30,
        6,
        50,
        b"\x1b]2;Ladybird Term Title\x07hello",
        "title_osc2_bel",
    );
    assert_round_trip(30, 6, 50, b"\x1b]2;ST Title\x1b\\world", "title_osc2_st");
}

#[test]
fn scrollback_full_1000_limit_200() {
    let mut input = Vec::new();
    for i in 0..1000 {
        input.extend_from_slice(format!("scrollback line {i:04}\r\n").as_bytes());
    }
    let mut a = Terminal::new(40, 10, 200);
    a.feed(&input);
    assert_eq!(a.history_size(), 200);
    assert_round_trip(40, 10, 200, &input, "scrollback_full_1000_limit_200");
}

#[test]
fn dec_2026_sync_output_left_open() {
    let input = b"before\r\n\x1b[?2026hbuffered";
    let mut a = Terminal::new(30, 6, 50);
    a.feed(input);
    assert!(a.in_sync_update());
    let snap = a.snapshot();
    let mut b = Terminal::new(30, 6, 50);
    b.feed(&snap);
    assert!(b.in_sync_update());
    assert_round_trip(30, 6, 50, input, "dec_2026_sync_output_left_open");
}

// ---- known snapshot.rs bugs (ignored until snapshot.rs is fixed) ------------------------

#[test]
fn bug_tab_with_bg_color() {
    assert_round_trip(
        20,
        4,
        10,
        b"\x1b[41m\x1b[K\r\x1b[0m\t",
        "bug_tab_with_bg_color",
    );
}

#[test]
fn bug_tab_with_combining_mark_desyncs_col() {
    // Attaching a combining mark to a `\t` cell (via CUP to col 2) makes cell_is_blank_attrs
    // false, so snapshot.rs emits literal `\t\u{0301}` via put_cell and increments col by 1
    // instead of invalidating it; the following text wraps past col 4.
    assert_round_trip(
        5,
        4,
        10,
        "\x1b[104m\x1b[K\x1b[1G\t\x1b[2G\u{0301}   x".as_bytes(),
        "bug_tab_with_combining_mark",
    );
}

#[test]
fn bug_orphan_wide_char_ich() {
    assert_round_trip(
        6,
        2,
        10,
        "a中b\x1b[3G\x1b[1@x".as_bytes(),
        "bug_orphan_wide_char_ich",
    );
}

#[test]
fn bug_orphan_wide_char_dch() {
    assert_round_trip(
        6,
        2,
        10,
        "a中b\x1b[3G\x1b[1P".as_bytes(),
        "bug_orphan_wide_char_dch",
    );
}

#[test]
fn bug_bce_bg_leaks_across_soft_wrap() {
    // Starting on the bottom row (via leading \r\n), wrapping 'a' with bg=104 scrolls in a
    // new row BCE-painted BrightBlue; the 4-cell default-bg gap before 'x' is skipped with
    // CSI 4 C, leaving BrightBlue instead of default bg.
    assert_round_trip(
        8,
        2,
        10,
        b"\r\n\x1b[104m12345678a\x1b[0m\x1b[2;2H\x1b[K\x1b[2;6Hx",
        "bug_bce_bg_leaks_across_soft_wrap",
    );
}

#[test]
fn bug_pending_wrap_on_wide_char() {
    assert_round_trip(2, 1, 10, "글".as_bytes(), "bug_pending_wrap_on_wide_char");
}

#[test]
fn bug_alt_screen_primary_template_not_idempotent() {
    assert_round_trip(
        10,
        4,
        10,
        b"\x1b[43m\x1b[?1049halt\x1b[1;1H",
        "bug_alt_screen_primary_template_not_idempotent",
    );
}

#[test]
fn bug_dch_shifted_wrapline() {
    assert_round_trip(
        6,
        2,
        10,
        b"1234567\x1b[1;3H\x1b[1P",
        "bug_dch_shifted_wrapline",
    );
}

#[test]
fn bug_leading_wide_spacer_swallows_row() {
    // Reproduced deterministically in no-tab fuzz case 141 (49x18, sb=293):
    // a[30] ends with LEADING_WIDE_CHAR_SPACER|WRAPLINE and a[31] is blank;
    // snapshot writes a space at col 48 instead of wrapping, dropping a[31] (hist 61 vs 60).
    let mut rng = Rng(0x5EED_CAFE_BABE_1234u64);
    let mut stream = Vec::new();
    let (mut cols, mut rows, mut scrollback) = (0u16, 0u16, 0usize);
    for case in 0..=141usize {
        cols = rng.range_inclusive(2, 100) as u16;
        rows = rng.range_inclusive(1, 40) as u16;
        scrollback = rng.range_inclusive(0, 300);
        let n_tokens = rng.range(0, 3000);
        let s: Vec<u8> = generate_stream(&mut rng, cols, rows, n_tokens)
            .into_iter()
            .filter(|&b| b != b'\t')
            .collect();
        if case == 141 {
            stream = s;
        }
    }
    assert_round_trip(
        cols,
        rows,
        scrollback,
        &stream,
        "bug_leading_wide_spacer_swallows_row",
    );
}

// ---- seeded random fuzz test ------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, lo: usize, hi_excl: usize) -> usize {
        if hi_excl <= lo {
            return lo;
        }
        lo + (self.next_u64() as usize) % (hi_excl - lo)
    }

    fn range_inclusive(&mut self, lo: usize, hi: usize) -> usize {
        self.range(lo, hi + 1)
    }
}

fn push_random_sgr(out: &mut Vec<u8>, rng: &mut Rng) {
    let n = rng.range_inclusive(1, 3);
    out.extend_from_slice(b"\x1b[");
    for i in 0..n {
        if i > 0 {
            out.push(b';');
        }
        let s = match rng.range(0, 19) {
            0 => "0".to_owned(),
            1 => "1".to_owned(),
            2 => "2".to_owned(),
            3 => "3".to_owned(),
            4 => "4".to_owned(),
            5 => "4:3".to_owned(),
            6 => "21".to_owned(),
            7 => "4:4".to_owned(),
            8 => "4:5".to_owned(),
            9 => "7".to_owned(),
            10 => "8".to_owned(),
            11 => "9".to_owned(),
            12 => format!("{}", rng.range_inclusive(30, 37)),
            13 => format!("{}", rng.range_inclusive(40, 47)),
            14 => format!("{}", rng.range_inclusive(90, 97)),
            15 => format!("{}", rng.range_inclusive(100, 107)),
            16 => {
                let kind = if rng.range(0, 2) == 0 { 38 } else { 48 };
                format!("{kind};5;{}", rng.range(0, 256))
            }
            17 => {
                let kind = if rng.range(0, 2) == 0 { 38 } else { 48 };
                format!(
                    "{kind};2;{};{};{}",
                    rng.range(0, 256),
                    rng.range(0, 256),
                    rng.range(0, 256)
                )
            }
            _ => match rng.range(0, 3) {
                0 => format!(
                    "58;2;{};{};{}",
                    rng.range(0, 256),
                    rng.range(0, 256),
                    rng.range(0, 256)
                ),
                1 => format!("58;5;{}", rng.range(0, 256)),
                _ => "59".to_owned(),
            },
        };
        out.extend_from_slice(s.as_bytes());
    }
    out.push(b'm');
}

fn generate_stream(rng: &mut Rng, cols: u16, rows: u16, n_tokens: usize) -> Vec<u8> {
    const CJK: &[&str] = &["中", "文", "日", "本", "한", "글", "字", "あ"];
    const COMBINING: &[&str] = &["\u{0301}", "\u{0300}", "\u{0308}", "\u{0327}"];
    const URIS: &[&str] = &[
        "https://example.com",
        "https://ladybird.org/docs",
        "file:///tmp/test",
    ];
    let mut out = Vec::with_capacity(n_tokens * 3);
    let mut in_link = false;
    let mut in_alt = false;
    let mut primary_decstbm_dirty = false;
    let mut alt_decstbm_dirty = false;

    for _ in 0..n_tokens {
        match rng.range(0, 100) {
            0..=32 => {
                // Printable ASCII run
                let len = rng.range_inclusive(1, 5);
                for _ in 0..len {
                    out.push(rng.range_inclusive(0x20, 0x7e) as u8);
                }
            }
            33..=40 => {
                // CJK wide char
                let ch = CJK[rng.range(0, CJK.len())];
                out.extend_from_slice(ch.as_bytes());
            }
            41..=45 => {
                // Combining mark
                let m = COMBINING[rng.range(0, COMBINING.len())];
                out.extend_from_slice(m.as_bytes());
            }
            46..=48 => out.push(b'\r'),
            49..=52 => out.push(b'\n'),
            53..=56 => out.extend_from_slice(b"\r\n"),
            57..=59 => out.push(0x08), // BS
            60..=62 => out.push(b'\t'),
            63..=71 => push_random_sgr(&mut out, rng),
            72..=75 => {
                // CUP
                let r = rng.range_inclusive(1, usize::from(rows) + 1);
                let c = rng.range_inclusive(1, usize::from(cols) + 1);
                out.extend_from_slice(format!("\x1b[{r};{c}H").as_bytes());
            }
            76..=79 => {
                // CUU / CUD / CUF / CUB
                let n = rng.range_inclusive(1, 10);
                let cmd = b"ABCD"[rng.range(0, 4)];
                out.extend_from_slice(format!("\x1b[{n}{}", cmd as char).as_bytes());
            }
            80..=82 => {
                // ED (0/1/2)
                let p = rng.range(0, 3);
                out.extend_from_slice(format!("\x1b[{p}J").as_bytes());
            }
            83..=85 => {
                // EL (0/1/2)
                let p = rng.range(0, 3);
                out.extend_from_slice(format!("\x1b[{p}K").as_bytes());
            }
            86..=87 => {
                // IL / DL
                let n = rng.range_inclusive(1, 5);
                let cmd = if rng.range(0, 2) == 0 { 'L' } else { 'M' };
                out.extend_from_slice(format!("\x1b[{n}{cmd}").as_bytes());
            }
            88..=89 => {
                // ICH / DCH
                let n = rng.range_inclusive(1, 5);
                let cmd = if rng.range(0, 2) == 0 { '@' } else { 'P' };
                out.extend_from_slice(format!("\x1b[{n}{cmd}").as_bytes());
            }
            90..=91 => {
                // DECSTBM scroll region (always reset before end)
                if rows >= 2 && rng.range(0, 2) == 0 {
                    let top = rng.range_inclusive(1, usize::from(rows) - 1);
                    let bot = rng.range_inclusive(top + 1, usize::from(rows));
                    out.extend_from_slice(format!("\x1b[{top};{bot}r").as_bytes());
                    if in_alt {
                        alt_decstbm_dirty = true;
                    } else {
                        primary_decstbm_dirty = true;
                    }
                } else {
                    out.extend_from_slice(b"\x1b[r");
                    if in_alt {
                        alt_decstbm_dirty = false;
                    } else {
                        primary_decstbm_dirty = false;
                    }
                }
            }
            92..=93 => {
                // RI
                out.extend_from_slice(b"\x1bM");
            }
            94..=95 => {
                // Alt screen on/off
                if !in_alt {
                    out.extend_from_slice(b"\x1b[?1049h");
                    in_alt = true;
                } else {
                    out.extend_from_slice(b"\x1b[?1049l");
                    in_alt = false;
                }
            }
            96..=97 => {
                // OSC 8 hyperlink
                if !in_link {
                    let uri = URIS[rng.range(0, URIS.len())];
                    if rng.range(0, 2) == 0 {
                        let id = rng.range(0, 5);
                        out.extend_from_slice(format!("\x1b]8;id=k{id};{uri}\x1b\\").as_bytes());
                    } else {
                        out.extend_from_slice(format!("\x1b]8;;{uri}\x1b\\").as_bytes());
                    }
                    in_link = true;
                } else {
                    out.extend_from_slice(b"\x1b]8;;\x1b\\");
                    in_link = false;
                }
            }
            _ => {
                // Cursor show/hide
                if rng.range(0, 2) == 0 {
                    out.extend_from_slice(b"\x1b[?25l");
                } else {
                    out.extend_from_slice(b"\x1b[?25h");
                }
            }
        }
    }

    // Always reset DECSTBM on any screen where it was left dirty.
    if alt_decstbm_dirty && in_alt {
        out.extend_from_slice(b"\x1b[r");
    }
    if primary_decstbm_dirty {
        if in_alt {
            out.extend_from_slice(b"\x1b[?1049l\x1b[r\x1b[?1049h");
        } else {
            out.extend_from_slice(b"\x1b[r");
        }
    }

    out
}

#[test]
fn fuzz_snapshot_round_trip() {
    let seed = 0x5EED_CAFE_BABE_1234u64;
    let mut rng = Rng(seed);
    let cases = 500;
    for case in 0..cases {
        let cols = rng.range_inclusive(2, 100) as u16;
        let rows = rng.range_inclusive(1, 40) as u16;
        let scrollback = rng.range_inclusive(0, 300);
        let n_tokens = rng.range(0, 3000);
        let stream = generate_stream(&mut rng, cols, rows, n_tokens);
        let ctx = format!("fuzz seed=0x{seed:016x} case={case}");
        assert_round_trip(cols, rows, scrollback, &stream, &ctx);
    }
}

fn generate_stream_extended(rng: &mut Rng, cols: u16, rows: u16, n_tokens: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n_tokens * 3);
    let mut in_alt = false;
    for _ in 0..n_tokens {
        match rng.range(0, 100) {
            0..=26 => {
                let len = rng.range_inclusive(1, 5);
                for _ in 0..len {
                    out.push(rng.range_inclusive(0x20, 0x7e) as u8);
                }
            }
            27..=31 => {
                const CJK: &[&str] = &["中", "文", "한", "글"];
                out.extend_from_slice(CJK[rng.range(0, CJK.len())].as_bytes());
            }
            32..=36 => out.extend_from_slice(b"\r\n"),
            37..=39 => out.push(b'\n'),
            40..=42 => out.push(b'\r'),
            43..=45 => out.push(b'\t'),
            46..=53 => push_random_sgr(&mut out, rng),
            54..=59 => {
                let r = rng.range_inclusive(1, usize::from(rows) + 1);
                let c = rng.range_inclusive(1, usize::from(cols) + 1);
                out.extend_from_slice(format!("\x1b[{r};{c}H").as_bytes());
            }
            60..=64 => {
                // DECSC / DECRC / CSI s / CSI u
                match rng.range(0, 4) {
                    0 => out.extend_from_slice(b"\x1b7"),
                    1 => out.extend_from_slice(b"\x1b8"),
                    2 => out.extend_from_slice(b"\x1b[s"),
                    _ => out.extend_from_slice(b"\x1b[u"),
                }
            }
            65..=70 => {
                // DECSTBM (left dirty to exercise snapshot round-trip)
                if rows >= 2 && rng.range(0, 3) != 0 {
                    let top = rng.range_inclusive(1, usize::from(rows) - 1);
                    let bot = rng.range_inclusive(top + 1, usize::from(rows));
                    out.extend_from_slice(format!("\x1b[{top};{bot}r").as_bytes());
                } else {
                    out.extend_from_slice(b"\x1b[r");
                }
            }
            71..=76 => {
                // HTS / TBC (current or all)
                match rng.range(0, 3) {
                    0 => out.extend_from_slice(b"\x1bH"),
                    1 => out.extend_from_slice(b"\x1b[0g"),
                    _ => out.extend_from_slice(b"\x1b[3g"),
                }
            }
            77..=83 => {
                // Charsets: G0/G1 designation and SI/SO
                match rng.range(0, 6) {
                    0 => out.extend_from_slice(b"\x1b(0"),
                    1 => out.extend_from_slice(b"\x1b(B"),
                    2 => out.extend_from_slice(b"\x1b)0"),
                    3 => out.extend_from_slice(b"\x1b)B"),
                    4 => out.push(0x0e), // SO (G1)
                    _ => out.push(0x0f), // SI (G0)
                }
            }
            84..=87 => {
                // Alt screen on/off
                if !in_alt {
                    out.extend_from_slice(b"\x1b[?1049h");
                    in_alt = true;
                } else {
                    out.extend_from_slice(b"\x1b[?1049l");
                    in_alt = false;
                }
            }
            88..=90 => {
                // ED / EL
                let p = rng.range(0, 3);
                let cmd = if rng.range(0, 2) == 0 { 'J' } else { 'K' };
                out.extend_from_slice(format!("\x1b[{p}{cmd}").as_bytes());
            }
            91..=93 => out.extend_from_slice(b"\x1bM"), // RI
            94..=96 => {
                // Origin mode (occasionally)
                if rng.range(0, 2) == 0 {
                    out.extend_from_slice(b"\x1b[?6h");
                } else {
                    out.extend_from_slice(b"\x1b[?6l");
                }
            }
            _ => {
                // Reset charsets or cursor visibility
                if rng.range(0, 2) == 0 {
                    out.extend_from_slice(b"\x1b[?25l");
                } else {
                    out.extend_from_slice(b"\x1b[?25h");
                }
            }
        }
    }
    out
}

#[test]
fn fuzz_snapshot_round_trip_extended() {
    let seed = 0xD00D_F00D_1234_5678u64;
    let mut rng = Rng(seed);
    for case in 0..300 {
        let cols = rng.range_inclusive(2, 60) as u16;
        let rows = rng.range_inclusive(1, 24) as u16;
        let scrollback = rng.range_inclusive(0, 120);
        let n_tokens = rng.range(0, 1000);
        let stream = generate_stream_extended(&mut rng, cols, rows, n_tokens);
        let ctx = format!("fuzz_ext seed=0x{seed:016x} case={case}");
        assert_round_trip(cols, rows, scrollback, &stream, &ctx);
    }
}

/// What a program says of itself (OSC 7501) counts where it stands between the marks of the shell and a reset.
#[test]
fn reports_keep_their_place() {
    let kinds = |bytes: &[u8]| -> Vec<String> {
        let mut t = Terminal::new(40, 5, 100);
        let name = |e: &TermEvent| match e {
            TermEvent::Report(r) => format!("{:?}", r.doing),
            TermEvent::ReportCleared(id) => format!("clear {id:?}"),
            TermEvent::Prompt => "prompt".into(),
            TermEvent::CommandStart { .. } => "start".into(),
            TermEvent::CommandEnd { .. } => "end".into(),
            e => format!("{e:?}"),
        };
        t.feed(bytes).iter().map(name).collect()
    };
    let s = b"\x1b]133;A\x07$ \x1b]133;B\x07x\r\n\x1b]7501;state=idle\x07\x1b]133;C\x07a\x1b]7501;state=working\x1b\\b\
\x1b]7501;state=done\x07\x1b]133;D;0\x07\x1bc\x1b]7501;state=clear:id=a\x07\x1b]7501;state=error\x07";
    let want = [
        "prompt",
        "Idle",
        "start",
        "Working",
        "Done",
        "end",
        "clear \"\"",
        "clear \"a\"",
        "Error",
    ];
    assert_eq!(kinds(s), want);
    assert_eq!(kinds(b"x\x1bcy"), ["clear \"\""]);
    // The text around them is where it belongs.
    let mut t = Terminal::new(40, 5, 100);
    t.feed(s);
    t.feed(b"ab\x1b]7501;state=done\x07cd");
    assert_eq!(t.row_text(0).trim_end(), "abcd");
    // In pieces of any size it is the same.
    for cut in 1..40 {
        let mut t = Terminal::new(40, 5, 100);
        let n = |t: &mut Terminal, b: &[u8]| {
            let report =
                |e: &TermEvent| matches!(e, TermEvent::Report(_) | TermEvent::ReportCleared(_));
            t.feed(b).iter().filter(|e| report(e)).count()
        };
        let all: usize = s.chunks(cut).map(|c| n(&mut t, c)).sum();
        assert_eq!(all, 6, "{cut}");
    }
}

/// Whoever asks gets one answer, before that to a question that came after it, and never anything that was reported.
#[test]
fn whether_reports_are_known_is_answered() {
    let replies = |t: &mut Terminal, b: &[u8]| -> Vec<Vec<u8>> {
        let reply = |e| match e {
            TermEvent::Reply(r) => Some(r),
            _ => None,
        };
        t.feed(b).into_iter().filter_map(reply).collect()
    };
    let mut t = Terminal::new(40, 5, 100);
    t.feed(b"\x1b]7501;state=working:title=QnVpbGQ=\x07");
    for ask in [&b"\x1b]7501;?\x1b\\"[..], b"\x1b]7501;?\x07"] {
        let got = replies(&mut t, &[ask, b"\x1b[c"].concat());
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\"
        );
        // The answer, printed by somebody, is no question.
        let echoed = got[0].clone();
        assert!(replies(&mut t, &echoed).is_empty());
    }
    t.set_replies(false);
    assert!(replies(&mut t, b"\x1b]7501;?\x07").is_empty());
}

/// 4096 bytes for all of it, from ESC to the last one.
#[test]
fn a_report_has_its_limit() {
    for (end, room) in [("\x07", 4088), ("\x1b\\", 4087)] {
        for (more, want) in [(0, 1), (1, 0)] {
            let mut t = Terminal::new(40, 5, 100);
            let body = format!("state=done:x={}", "y".repeat(room + more - 13));
            let n = t.feed(format!("\x1b]7501;{body}{end}").as_bytes()).len();
            assert_eq!(n, want, "{} bytes", 7 + body.len() + end.len());
        }
    }
}
