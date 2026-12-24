//! Copy mode on real `lb_term::Terminal` content: wide characters, soft wraps, scrollback
//! beyond the screen, OSC 133 prompts, output arriving meanwhile, and the overlay drawing.

use super::*;
use crate::chrome::testing::{Op, Recorder};

fn term(cols: u16, rows: u16, bytes: &str) -> Terminal {
    let mut t = Terminal::new(cols, rows, 1000);
    t.set_replies(false);
    t.feed(bytes.as_bytes());
    t
}

fn vi(t: &mut Terminal) -> CopyMode {
    CopyMode::new(t, KeySet::Vi)
}

/// Feed a vi key string: plain characters, plus `<esc>`, `<cr>`, `<bs>`, `<c-x>`.
fn keys(cm: &mut CopyMode, t: &mut Terminal, s: &str) -> Outcome {
    let mut out = Outcome::Ignored;
    let mut rest = s;
    while !rest.is_empty() {
        let (inp, n) = if let Some(r) = rest.strip_prefix("<esc>") {
            (Input::key(Key::Escape), rest.len() - r.len())
        } else if let Some(r) = rest.strip_prefix("<cr>") {
            (Input::key(Key::Enter), rest.len() - r.len())
        } else if let Some(r) = rest.strip_prefix("<bs>") {
            (Input::key(Key::Backspace), rest.len() - r.len())
        } else if rest.starts_with("<c-") && rest.len() >= 5 && &rest[4..5] == ">" {
            let c = rest[3..4].chars().next().unwrap_or(' ');
            (Input::ctrl(c), 5)
        } else if rest.starts_with("<m-") && rest.len() >= 5 && &rest[4..5] == ">" {
            let c = rest[3..4].chars().next().unwrap_or(' ');
            (Input::alt(c), 5)
        } else {
            let c = rest.chars().next().unwrap_or(' ');
            (Input::ch(c), c.len_utf8())
        };
        out = cm.key(t, inp);
        rest = &rest[n..];
    }
    out
}

/// Viewport row of the screen's first line, for tests without scrollback.
fn at(t: &Terminal, row: usize, col: usize) -> Pos {
    Pos::new(t.viewport_to_abs(row), col)
}

fn ch_at(t: &Terminal, p: Pos) -> char {
    Grid::new(t).ch(p)
}

#[test]
fn hangul_cells_are_one_step_and_never_a_spacer() {
    let mut t = term(20, 3, "ab한글cd");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "0");
    assert_eq!(cm.cursor, at(&t, 0, 0));
    let mut cols = Vec::new();
    for _ in 0..5 {
        keys(&mut cm, &mut t, "l");
        cols.push(cm.cursor.col);
    }
    // a b 한(2,3) 글(4,5) c d
    assert_eq!(cols, [1, 2, 4, 6, 7]);
    assert_eq!(ch_at(&t, at(&t, 0, 2)), '한');
    let mut back = Vec::new();
    for _ in 0..4 {
        keys(&mut cm, &mut t, "h");
        back.push(cm.cursor.col);
    }
    assert_eq!(back, [6, 4, 2, 1]);
    // A count, and `$` lands on the last char.
    keys(&mut cm, &mut t, "03l");
    assert_eq!(cm.cursor.col, 4);
    keys(&mut cm, &mut t, "$");
    assert_eq!(cm.cursor.col, 7);
    // j/k keep a column that falls on a spacer off it.
    let mut t = term(20, 3, "abcdef\r\n한글한글");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "gg03l");
    assert_eq!(cm.cursor.col, 3);
    keys(&mut cm, &mut t, "j");
    assert_eq!(cm.cursor, at(&t, 1, 2), "col 3 is 글's spacer: snap to 2");
    assert_eq!(ch_at(&t, cm.cursor), '글');
}

#[test]
fn words_split_ascii_punctuation_and_hangul() {
    let mut t = term(40, 3, "foo.bar 한글abc  x");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "0");
    let mut stops = Vec::new();
    for _ in 0..5 {
        keys(&mut cm, &mut t, "w");
        stops.push(cm.cursor.col);
    }
    // foo . bar 한글 abc x
    assert_eq!(stops, [3, 4, 8, 12, 17]);
    keys(&mut cm, &mut t, "b");
    assert_eq!(cm.cursor.col, 12);
    keys(&mut cm, &mut t, "b");
    assert_eq!(cm.cursor.col, 8, "b onto 한");
    keys(&mut cm, &mut t, "e");
    assert_eq!(cm.cursor.col, 10, "e onto 글 (its first cell)");
    // WORDs: runs of non-blanks.
    keys(&mut cm, &mut t, "0W");
    assert_eq!(cm.cursor.col, 8);
    keys(&mut cm, &mut t, "E");
    assert_eq!(cm.cursor.col, 14);
}

#[test]
fn soft_wrapped_line_is_one_line() {
    // 10 columns: "0123456789" + "abcdef" wraps; then a hard newline.
    let mut t = term(10, 4, "0123456789abcdef\r\nnext line");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "gg");
    assert_eq!(cm.cursor, at(&t, 0, 0));
    keys(&mut cm, &mut t, "$");
    assert_eq!(
        cm.cursor,
        at(&t, 1, 5),
        "$ goes to the end of the wrapped line"
    );
    keys(&mut cm, &mut t, "0");
    assert_eq!(cm.cursor, at(&t, 0, 0), "0 back to its start");
    // One word across the wrap: e ends on its far side, w goes to the next line.
    keys(&mut cm, &mut t, "e");
    assert_eq!(cm.cursor, at(&t, 1, 5));
    keys(&mut cm, &mut t, "0w");
    assert_eq!(cm.cursor, at(&t, 2, 0), "w skips the whole wrapped word");
    // j moves by screen row.
    keys(&mut cm, &mut t, "ggj");
    assert_eq!(cm.cursor, at(&t, 1, 0));
    // V selects whole logical lines; y copies them joined.
    let out = keys(&mut cm, &mut t, "Vy");
    assert_eq!(out, Outcome::Copy("0123456789abcdef".into()));
}

#[test]
fn wide_char_pushed_to_next_row_keeps_the_word() {
    // 5 columns: "abcd" + leading spacer, then 한 starts the next row.
    let mut t = term(5, 3, "abcd한x");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "gg03l");
    assert_eq!(cm.cursor.col, 3);
    keys(&mut cm, &mut t, "l");
    assert_eq!(cm.cursor.col, 3, "the leading spacer is not a stop");
    keys(&mut cm, &mut t, "w");
    assert_eq!(cm.cursor, at(&t, 1, 0), "w onto 한 across the soft wrap");
    assert_eq!(ch_at(&t, cm.cursor), '한');
    keys(&mut cm, &mut t, "$");
    assert_eq!(cm.cursor, at(&t, 1, 2));
    keys(&mut cm, &mut t, "0");
    assert_eq!(cm.cursor, at(&t, 0, 0));
}

fn numbered(n: usize) -> String {
    (0..n).map(|i| format!("line {i}\r\n")).collect()
}

#[test]
fn scrollback_beyond_the_screen() {
    let mut t = term(20, 5, &numbered(50));
    let mut cm = vi(&mut t);
    assert_eq!(t.display_offset(), 0);
    keys(&mut cm, &mut t, "gg");
    assert_eq!(cm.cursor.abs, t.first_abs_line());
    assert!(t.display_offset() > 0, "scrolled up to show the top");
    assert_eq!(t.abs_line_to_viewport(cm.cursor.abs), Some(0));
    let v = cm.view(&t);
    assert_eq!(v.cursor, Some((0, 0, false)));
    assert!(v.pill.contains("1/"), "{}", v.pill);
    // 10G: tenth line; V j y copies two lines from the history.
    keys(&mut cm, &mut t, "10G");
    assert_eq!(Grid::new(&t).row(cm.cursor.abs)[5].c, '9');
    let out = keys(&mut cm, &mut t, "Vjy");
    assert_eq!(out, Outcome::Copy("line 9\nline 10".into()));
    assert_eq!(
        t.display_offset(),
        0,
        "leaving goes back to the live screen"
    );
    assert_eq!(t.selection_text(), None);

    // ctrl+u / ctrl+d move half a page and scroll with the cursor.
    let mut cm = vi(&mut t);
    let start = cm.cursor.abs;
    keys(&mut cm, &mut t, "<c-u>");
    assert_eq!(cm.cursor.abs, start - 2);
    keys(&mut cm, &mut t, "<c-u><c-u><c-u>");
    assert_eq!(cm.cursor.abs, start - 8);
    assert!(t.abs_line_to_viewport(cm.cursor.abs).is_some());
    keys(&mut cm, &mut t, "<c-d>");
    assert_eq!(cm.cursor.abs, start - 6);
    // H M L follow the view.
    let top = t.viewport_to_abs(0);
    keys(&mut cm, &mut t, "H");
    assert_eq!(cm.cursor.abs, top);
    keys(&mut cm, &mut t, "L");
    assert_eq!(cm.cursor.abs, top + 4);
    keys(&mut cm, &mut t, "M");
    assert_eq!(cm.cursor.abs, top + 2);
    // G: back to the shell's line.
    keys(&mut cm, &mut t, "G");
    assert_eq!(cm.cursor.abs, t.cursor_abs_line());
}

#[test]
fn search_forward_backward_and_repeat() {
    let mut t = term(20, 5, &numbered(40));
    let mut cm = vi(&mut t);
    let line_of = |t: &Terminal, p: Pos| t.text_abs(p.abs, p.abs);
    keys(&mut cm, &mut t, "gg/line 3<cr>");
    assert_eq!(line_of(&t, cm.cursor), "line 3");
    keys(&mut cm, &mut t, "n");
    assert_eq!(line_of(&t, cm.cursor), "line 30");
    keys(&mut cm, &mut t, "N");
    assert_eq!(line_of(&t, cm.cursor), "line 3");
    assert!(t.abs_line_to_viewport(cm.cursor.abs).is_some());
    // ? searches backwards; n keeps that direction.
    keys(&mut cm, &mut t, "G?line 1<cr>");
    assert_eq!(line_of(&t, cm.cursor), "line 19");
    keys(&mut cm, &mut t, "n");
    assert_eq!(line_of(&t, cm.cursor), "line 18");
    // The prompt shows in the pill while typing; backspace edits it.
    keys(&mut cm, &mut t, "/zz<bs>q");
    assert!(cm.view(&t).pill.contains("/zq"), "{}", cm.view(&t).pill);
    keys(&mut cm, &mut t, "<cr>");
    assert_eq!(cm.note, Some(Note::NotFound("zq".into())));
    // Not a regex: searched literally.
    keys(&mut cm, &mut t, "/(<cr>");
    assert_ne!(cm.note, Some(Note::BadPattern));
    // Escape leaves the prompt, not the mode.
    assert_eq!(keys(&mut cm, &mut t, "/abc<esc>"), Outcome::Redraw);
    assert!(cm.prompt.is_none());
}

#[test]
fn find_char_repeat_and_brackets() {
    let mut t = term(40, 3, "a,b,c,d fn(x[1]{y}) 끝,끝");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "0f,");
    assert_eq!(cm.cursor.col, 1);
    keys(&mut cm, &mut t, ";");
    assert_eq!(cm.cursor.col, 3);
    keys(&mut cm, &mut t, ",");
    assert_eq!(cm.cursor.col, 1);
    keys(&mut cm, &mut t, "0t,");
    assert_eq!(cm.cursor.col, 0);
    keys(&mut cm, &mut t, ";");
    assert_eq!(
        cm.cursor.col, 2,
        "repeated t moves past the char it stopped at"
    );
    keys(&mut cm, &mut t, "$F,");
    assert_eq!(ch_at(&t, cm.cursor), ',');
    assert_eq!(cm.cursor.col, 22, "끝 takes two cells");
    keys(&mut cm, &mut t, "0f끝");
    assert_eq!(cm.cursor.col, 20);
    // %: from before the brackets to the partner of the first one.
    keys(&mut cm, &mut t, "0fn%");
    assert_eq!(ch_at(&t, cm.cursor), ')');
    assert_eq!(cm.cursor.col, 18);
    keys(&mut cm, &mut t, "%");
    assert_eq!(cm.cursor.col, 10);
    keys(&mut cm, &mut t, "f[%");
    assert_eq!(ch_at(&t, cm.cursor), ']');
}

#[test]
fn visual_char_block_and_swap() {
    let mut t = term(20, 4, "abcdef\r\n한글xy\r\nqrstuv");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "gg0lvll");
    assert_eq!(t.selection_text().as_deref(), Some("bcd"));
    keys(&mut cm, &mut t, "o");
    assert_eq!(cm.cursor.col, 1, "o: the cursor goes to the other end");
    keys(&mut cm, &mut t, "h");
    assert_eq!(t.selection_text().as_deref(), Some("abcd"));
    // Over a wide char the selection covers both its cells.
    keys(&mut cm, &mut t, "<esc>j0vl");
    assert_eq!(t.selection_text().as_deref(), Some("한글"));
    let r = t.selection_rect();
    assert!(r.is_some_and(|r| r.contains(1, 3)), "{r:?}");
    // Block: columns 0..=3 of three rows.
    let out = keys(&mut cm, &mut t, "<esc>gg0<c-v>jjlllly");
    assert_eq!(out, Outcome::Copy("abcde\n한글x\nqrstu".into()));
    // v twice turns the selection off; V then v switches kind and keeps the anchor.
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "gg0vv");
    assert!(cm.visual.is_none());
    keys(&mut cm, &mut t, "Vlv");
    assert_eq!(cm.visual.map(|v| v.0), Some(Visual::Char));
    assert_eq!(t.selection_text().as_deref(), Some("ab"));
    // y with no selection copies the cursor's line.
    keys(&mut cm, &mut t, "<esc>");
    assert_eq!(keys(&mut cm, &mut t, "jy"), Outcome::Copy("한글xy".into()));
}

#[test]
fn escape_and_q_leave() {
    let mut t = term(20, 3, "hello");
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "v");
    assert_eq!(keys(&mut cm, &mut t, "<esc>"), Outcome::Redraw);
    assert!(cm.visual.is_none());
    assert_eq!(keys(&mut cm, &mut t, "<esc>"), Outcome::Exit);
    let mut cm = vi(&mut t);
    assert_eq!(keys(&mut cm, &mut t, "q"), Outcome::Exit);
    let mut cm = vi(&mut t);
    assert_eq!(keys(&mut cm, &mut t, "<c-c>"), Outcome::Exit);
    // Unknown keys change nothing.
    let mut cm = vi(&mut t);
    assert_eq!(keys(&mut cm, &mut t, "Z"), Outcome::Ignored);
    // A pending prefix shows in the pill and an unrelated key cancels it.
    assert_eq!(keys(&mut cm, &mut t, "2g"), Outcome::Redraw);
    assert!(cm.view(&t).pill.contains("2g"), "{}", cm.view(&t).pill);
    keys(&mut cm, &mut t, "x");
    assert!(!cm.view(&t).pill.contains("2g"));
}

fn prompt(cmd: &str, out: &str) -> String {
    format!("\x1b]133;A\x07$ \x1b]133;B\x07{cmd}\r\n\x1b]133;C\x07{out}\r\n\x1b]133;D;0\x07")
}

#[test]
fn prompts_with_osc_133() {
    let mut s = String::new();
    for i in 0..3 {
        s.push_str(&prompt(&format!("cmd{i}"), &numbered(6)));
    }
    s.push_str("\x1b]133;A\x07$ ");
    let mut t = term(20, 5, &s);
    let mut cm = vi(&mut t);
    let prompts: Vec<i64> = t.blocks().iter().map(|b| b.prompt_line).collect();
    assert_eq!(prompts.len(), 4);
    keys(&mut cm, &mut t, "[[");
    assert_eq!(cm.cursor.abs, prompts[2]);
    keys(&mut cm, &mut t, "[[");
    assert_eq!(cm.cursor.abs, prompts[1]);
    assert_eq!(t.text_abs(cm.cursor.abs, cm.cursor.abs), "$ cmd1");
    assert!(t.abs_line_to_viewport(cm.cursor.abs).is_some());
    keys(&mut cm, &mut t, "2[[");
    assert_eq!(cm.cursor.abs, prompts[0], "count stops at the first");
    keys(&mut cm, &mut t, "]]");
    assert_eq!(cm.cursor.abs, prompts[1]);
    // Without shell integration: a note, nothing moves.
    let mut t = term(20, 5, "plain");
    let mut cm = vi(&mut t);
    let before = cm.cursor;
    keys(&mut cm, &mut t, "[[");
    assert_eq!(cm.cursor, before);
    assert_eq!(cm.note, Some(Note::NoPrompts));
}

#[test]
fn output_arriving_keeps_the_cursor_on_its_text() {
    let mut t = term(20, 5, &numbered(20));
    let mut cm = vi(&mut t);
    keys(&mut cm, &mut t, "/line 12<cr>v$");
    let p = cm.cursor;
    assert_eq!(t.text_abs(p.abs, p.abs), "line 12");
    t.feed(numbered(30).as_bytes());
    keys(&mut cm, &mut t, "l");
    assert_eq!(t.text_abs(cm.cursor.abs, cm.cursor.abs), "line 12");
    assert_eq!(t.selection_text().as_deref(), Some("line 12"));
}

#[test]
fn emacs_keys() {
    let mut t = term(30, 4, "first line\r\nfoo bar-baz qux");
    let mut cm = CopyMode::new(&mut t, KeySet::Emacs);
    assert_eq!(cm.cursor.abs, t.cursor_abs_line());
    keys(&mut cm, &mut t, "<c-a>");
    assert_eq!(cm.cursor.col, 0);
    keys(&mut cm, &mut t, "<m-f>");
    assert_eq!(cm.cursor.col, 4);
    keys(&mut cm, &mut t, "<c-e>");
    assert_eq!(cm.cursor.col, 14);
    keys(&mut cm, &mut t, "<c-p><c-a>");
    assert_eq!(cm.cursor, at(&t, 0, 0));
    // Mark, move, copy.
    keys(&mut cm, &mut t, "<c- ><c-f><c-f><c-f><c-f>");
    assert_eq!(t.selection_text().as_deref(), Some("first"));
    keys(&mut cm, &mut t, "<c-x><c-x>");
    assert_eq!(cm.cursor.col, 0, "ctrl+x ctrl+x swaps point and mark");
    assert_eq!(
        keys(&mut cm, &mut t, "<m-w>"),
        Outcome::Copy("first".into())
    );
    // Search with ctrl+s, again with ctrl+s.
    let mut cm = CopyMode::new(&mut t, KeySet::Emacs);
    keys(&mut cm, &mut t, "<m-<><c-s>ba<cr>");
    assert_eq!(cm.cursor, at(&t, 1, 4));
    keys(&mut cm, &mut t, "<c-s><c-s>");
    assert_eq!(cm.cursor, at(&t, 1, 8));
    // vi letters are plain keys here: q leaves, j does nothing.
    assert_eq!(keys(&mut cm, &mut t, "j"), Outcome::Ignored);
    assert_eq!(keys(&mut cm, &mut t, "<c-g>"), Outcome::Exit);
}

#[test]
fn every_documented_vi_key_does_something() {
    // The docs table (lb_config::keyboard::VI_KEYS) lists these; each must be handled.
    let mut t = term(20, 5, &format!("{}(x) a,b", numbered(30)));
    for k in [
        "h", "j", "k", "l", "w", "b", "e", "W", "B", "E", "0", "^", "$", "gg", "G", "<c-u>",
        "<c-d>", "<c-b>", "<c-f>", "H", "M", "L", "f,", "t,", "F,", "T,", ";", ",", "%", "/x<cr>",
        "?x<cr>", "n", "N", "[[", "]]", "v", "V", "<c-v>", "o",
    ] {
        let mut cm = vi(&mut t);
        assert_ne!(keys(&mut cm, &mut t, k), Outcome::Ignored, "{k}");
    }
    let docs: Vec<&str> = lb_config::keyboard::VI_KEYS.iter().map(|k| k.0).collect();
    assert!(docs.iter().any(|d| d.contains("[[ ]]")));
    assert!(docs.iter().any(|d| d.contains("v V ctrl+v")));
    let mut cm = vi(&mut t);
    assert!(matches!(keys(&mut cm, &mut t, "y"), Outcome::Copy(_)));
}

#[test]
fn key_set_from_setting() {
    assert_eq!(KeySet::from_setting(Some("emacs")), KeySet::Emacs);
    assert_eq!(KeySet::from_setting(Some("Emacs")), KeySet::Emacs);
    assert_eq!(KeySet::from_setting(Some("vi")), KeySet::Vi);
    assert_eq!(KeySet::from_setting(Some("helix")), KeySet::Vi);
    assert_eq!(KeySet::from_setting(None), KeySet::Vi);
}

#[test]
fn pill_reflects_mode_and_is_localized() {
    let mut t = term(20, 3, "hello world");
    let mut cm = vi(&mut t);
    assert!(cm.view(&t).pill.starts_with("COPY"));
    keys(&mut cm, &mut t, "v");
    assert!(cm.view(&t).pill.starts_with("VISUAL"));
    keys(&mut cm, &mut t, "V");
    assert!(cm.view(&t).pill.starts_with("V-LINE"));
    keys(&mut cm, &mut t, "<c-v>");
    assert!(cm.view(&t).pill.starts_with("V-BLOCK"));
    let prev = i18n::current();
    i18n::set(i18n::Locale::Ko);
    assert!(cm.view(&t).pill.starts_with("블록 선택"));
    i18n::set(prev);
}

#[test]
fn overlay_draws_cursor_box_and_pill() {
    let th = Resolved::default();
    let pane = Rect::new(0.0, 0.0, 400.0, 200.0);
    // A wide char: the box spans two cells.
    let v = View {
        cursor: Some((2, 3, true)),
        pill: "COPY  3/10".into(),
    };
    let mut p = Recorder::default();
    let pill = draw(&mut p, pane, (8.0, 8.0), (10.0, 20.0), &v, &th);
    let boxes: Vec<Rect> = p
        .ops
        .iter()
        .filter_map(|o| match o {
            Op::Border(r, _, w, _) if *w > 1.0 => Some(*r),
            _ => None,
        })
        .collect();
    assert_eq!(boxes, vec![Rect::new(38.0, 48.0, 20.0, 20.0)]);
    // The accent is for the cursor alone.
    let red = p.ops.iter().filter_map(|o| match o {
        Op::Border(r, _, _, c) if *c == th.accent => Some(*r),
        _ => None,
    });
    assert_eq!(red.collect::<Vec<_>>(), boxes);
    assert_eq!(p.texts(), vec!["COPY  3/10"]);
    assert!(
        pill.y + pill.h <= pane.h && pill.y > pane.h / 2.0,
        "bottom: {pill:?}"
    );
    assert!(pill.x + pill.w <= pane.w);
    // Cursor under the pill: the pill moves to the top.
    let v = View {
        cursor: Some((9, 36, false)),
        pill: "COPY  3/10".into(),
    };
    let mut p = Recorder::default();
    let pill = draw(&mut p, pane, (8.0, 8.0), (10.0, 20.0), &v, &th);
    assert!(pill.y < pane.h / 2.0, "moved up: {pill:?}");
    // No cursor on screen (scrolled away): only the pill.
    let v = View {
        cursor: None,
        pill: "복사  1/1".into(),
    };
    let mut p = Recorder::default();
    draw(&mut p, pane, (8.0, 8.0), (10.0, 20.0), &v, &th);
    assert_eq!(p.count_shadows(), 1);
    assert_eq!(p.texts(), vec!["복사  1/1"]);
}
