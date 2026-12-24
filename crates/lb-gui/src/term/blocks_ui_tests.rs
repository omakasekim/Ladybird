//! Block navigation, folds and decorations on a real terminal fed with OSC 133, drawn with
//! the recording painter and (offscreen) the PNG painter.

use super::*;
use crate::chrome::testing::{Op, Recorder};
use crate::i18n::Locale;
use lb_term::Terminal;

/// One prompt + command + output + end, like zsh/bash integration emits it.
fn run(t: &mut Terminal, cmd: &str, out: &[&str], exit: i32) {
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
    t.feed(cmd.as_bytes());
    t.feed(b"\r\n\x1b]133;C\x07");
    for l in out {
        t.feed(l.as_bytes());
        t.feed(b"\r\n");
    }
    t.feed(format!("\x1b]133;D;{exit}\x07").as_bytes());
}

fn prompt(t: &mut Terminal) {
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
}

/// Three commands: `ls` (2 lines), `false` (exit 1, 1 line), `seq` (30 lines), then a prompt.
fn session(rows: u16) -> Terminal {
    let mut t = Terminal::new(40, rows, 1000);
    t.set_replies(false);
    run(&mut t, "ls", &["a.txt", "b.txt"], 0);
    run(&mut t, "false", &["nope"], 1);
    let seq: Vec<String> = (1..=30).map(|i| i.to_string()).collect();
    let seq: Vec<&str> = seq.iter().map(String::as_str).collect();
    run(&mut t, "seq 30", &seq, 0);
    prompt(&mut t);
    t
}

fn ids(t: &Terminal) -> Vec<(u64, Option<String>)> {
    t.blocks_iter().map(|b| (b.id, b.command.clone())).collect()
}

#[test]
fn jump_walks_commands_from_the_newest_and_back_to_the_bottom() {
    let mut t = session(8);
    let mut pb = PaneBlocks::default();
    assert_eq!(ids(&t).len(), 4, "3 commands + the open prompt");
    // Up from the bottom: the newest command first, its prompt at the top.
    let seq = pb.jump(&mut t, false);
    assert_eq!(seq, Some(2));
    let b = t.block(2).cloned();
    assert_eq!(
        b.as_ref().and_then(|b| b.command.as_deref()),
        Some("seq 30")
    );
    assert_eq!(t.viewport_to_abs(0), b.map(|b| b.prompt_line).unwrap_or(-1));
    assert_eq!(t.row_text(0), "$ seq 30");
    // Up again: `false`, then `ls`, then it stays on the oldest.
    assert_eq!(pb.jump(&mut t, false), Some(1));
    assert_eq!(t.row_text(0), "$ false");
    assert_eq!(pb.jump(&mut t, false), Some(0));
    assert_eq!(t.row_text(0), "$ ls");
    assert_eq!(pb.jump(&mut t, false), Some(0));
    // Down: `false`, `seq 30`, then past the newest: back to following the output.
    assert_eq!(pb.jump(&mut t, true), Some(1));
    assert_eq!(pb.jump(&mut t, true), Some(2));
    assert_eq!(pb.jump(&mut t, true), None);
    assert_eq!(t.display_offset(), 0);
    assert_eq!(pb.selected, None);
    // Down with nothing picked stays at the bottom.
    assert_eq!(pb.jump(&mut t, true), None);
}

#[test]
fn jump_from_a_hand_scrolled_view_starts_at_the_top_line() {
    let mut t = session(6);
    let mut pb = PaneBlocks::default();
    // Scroll by hand so the `false` output is at the top.
    let line = t.block(1).map(|b| b.output_start).unwrap_or(0);
    t.scroll_to_abs_line(line);
    assert_eq!(pb.jump(&mut t, true), Some(2), "next below the top");
    pb.selected = None;
    t.scroll_to_abs_line(line);
    assert_eq!(pb.jump(&mut t, false), Some(1), "previous above the top");
}

#[test]
fn a_new_prompt_clears_the_pick() {
    let mut t = session(8);
    let mut pb = PaneBlocks::default();
    let s = Settings::default();
    pb.jump(&mut t, false);
    pb.prepare(&mut t, &s, 0);
    assert_eq!(pb.selected, Some(2));
    // The user runs another command: the pick goes, actions fall back to the last block.
    t.scroll_to_bottom();
    t.feed(b"echo x\r\n\x1b]133;C\x07x\r\n\x1b]133;D;0\x07");
    prompt(&mut t);
    pb.prepare(&mut t, &s, 0);
    assert_eq!(pb.selected, None);
    let target = pb.target(&t).and_then(|b| b.command.clone());
    assert_eq!(target.as_deref(), Some("echo x"));
}

#[test]
fn target_prefers_pick_then_selection_then_last() {
    let mut t = session(40);
    let mut pb = PaneBlocks::default();
    assert_eq!(pb.target(&t).map(|b| b.id), Some(2), "last finished");
    // A text selection inside `ls`'s output picks `ls`.
    let a = t.block(0).map(|b| b.output_start).unwrap_or(0);
    let row = t.abs_line_to_viewport(a).unwrap_or(0);
    t.selection_start(lb_term::SelectionKind::Simple, row, 0, false);
    t.selection_update(row, 3, true);
    assert_eq!(pb.target(&t).map(|b| b.id), Some(0));
    // A keyboard pick wins.
    pb.goto(&mut t, 1);
    assert_eq!(pb.target(&t).map(|b| b.id), Some(1));
}

#[test]
fn copy_texts() {
    let t = session(40);
    let ls = t.block(0).cloned().unwrap_or_else(|| panic!("no block"));
    assert_eq!(command_text(&ls).as_deref(), Some("ls"));
    assert_eq!(t.block_output(0).as_deref(), Some("a.txt\nb.txt"));
    assert_eq!(transcript(&t, &ls), "$ ls\na.txt\nb.txt");
    let f = t.block(1).cloned().unwrap_or_else(|| panic!("no block"));
    crate::i18n::set(Locale::En);
    assert_eq!(agent_text(&t, &f), "$ false\nnope\nexit 1");
    assert_eq!(agent_text(&t, &ls), "$ ls\na.txt\nb.txt");
}

#[test]
fn select_output_selects_whole_lines() {
    let mut t = session(40);
    let b = t.block(0).cloned().unwrap_or_else(|| panic!("no block"));
    let end = b.output_end.unwrap_or(0);
    assert!(t.select_abs_lines(b.output_start, end));
    assert_eq!(t.selection_text().as_deref(), Some("a.txt\nb.txt"));
}

#[test]
fn durations_are_recorded() {
    let t = session(40);
    for b in t.blocks_iter().filter(|b| b.output_end.is_some()) {
        let (s, e) = (b.started_ms, b.ended_ms);
        assert!(s.is_some() && e.is_some(), "{b:?}");
        assert!(b.duration_ms(0).is_some());
    }
    // A running block counts up to now.
    let mut t = Terminal::new(40, 10, 100);
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07sleep 9\r\n\x1b]133;C\x07");
    let b = t
        .blocks_iter()
        .next_back()
        .cloned()
        .unwrap_or_else(|| panic!("no block"));
    assert!(b.running());
    let s = b.started_ms.unwrap_or(0);
    assert_eq!(b.duration_ms(s + 2500), Some(2500));
}

#[test]
fn formats_in_english_and_korean() {
    crate::i18n::set(Locale::En);
    assert_eq!(fmt_duration(420), "0.4s");
    assert_eq!(fmt_duration(2_449), "2.4s");
    assert_eq!(fmt_duration(42_000), "42s");
    assert_eq!(fmt_duration(185_000), "3m 05s");
    assert_eq!(fmt_duration(3_725_000), "1h 02m");
    assert_eq!(status_text(Some(1), false, Some(2_400)), "exit 1 · 2.4s");
    assert_eq!(status_text(None, true, Some(12_000)), "running · 12s");
    assert_eq!(status_text(Some(0), false, None), "exit 0");
    assert_eq!(group_thousands(1_204), "1,204");
    assert_eq!(group_thousands(12), "12");
    assert_eq!(group_thousands(1_000_000), "1,000,000");
    crate::i18n::set(Locale::Ko);
    assert_eq!(fmt_duration(2_449), "2.4초");
    assert_eq!(fmt_duration(185_000), "3분 05초");
    assert_eq!(fmt_duration(3_725_000), "1시간 02분");
    assert_eq!(
        status_text(Some(1), false, Some(2_400)),
        "종료 코드 1 · 2.4초"
    );
    assert_eq!(status_text(None, true, None), "실행 중");
    crate::i18n::set(Locale::En);
}

#[test]
fn marks_follow_the_setting() {
    let mut t = session(40);
    let mut pb = PaneBlocks::default();
    let failed_only = Settings::default();
    pb.prepare(&mut t, &failed_only, 0);
    let kinds: Vec<MarkKind> = pb.deco.marks.iter().map(|m| m.kind).collect();
    assert_eq!(kinds, vec![MarkKind::Failed]);
    // The `false` block: prompt row through its output row.
    let f = t.block(1).cloned().unwrap_or_else(|| panic!("no block"));
    let m = pb.deco.marks[0];
    assert_eq!(Some(m.row0), t.abs_line_to_viewport(f.prompt_line));
    assert_eq!(
        Some(m.row1),
        t.abs_line_to_viewport(f.output_end.unwrap_or(0))
    );
    let all = Settings {
        marks: Marks::All,
        ..Settings::default()
    };
    pb.prepare(&mut t, &all, 0);
    let kinds: Vec<MarkKind> = pb.deco.marks.iter().map(|m| m.kind).collect();
    assert_eq!(kinds, vec![MarkKind::Ok, MarkKind::Failed, MarkKind::Ok]);
    // Off: only the keyboard pick.
    let off = Settings {
        marks: Marks::Off,
        ..Settings::default()
    };
    pb.prepare(&mut t, &off, 0);
    assert!(pb.deco.marks.is_empty());
    pb.goto(&mut t, 0);
    pb.prepare(&mut t, &off, 0);
    let kinds: Vec<MarkKind> = pb.deco.marks.iter().map(|m| m.kind).collect();
    assert_eq!(kinds, vec![MarkKind::Selected]);
    // No shell integration, no marks.
    let mut plain = Terminal::new(40, 5, 100);
    plain.feed(b"hello\r\n");
    pb.prepare(&mut plain, &all, 0);
    assert!(pb.deco.is_empty());
}

#[test]
fn settings_parse() {
    let s = serde_json::json!({ "block_marks": "all", "block_header": "off" });
    assert_eq!(
        Settings::from_settings(Some(&s)),
        Settings {
            marks: Marks::All,
            header: Header::Off
        }
    );
    let s = serde_json::json!({ "block_marks": 3, "block_header": "always" });
    assert_eq!(Settings::from_settings(Some(&s)).marks, Marks::Failed);
    assert_eq!(Settings::from_settings(Some(&s)).header, Header::Always);
    assert_eq!(Settings::from_settings(None), Settings::default());
}

#[test]
fn sticky_header_when_scrolled_back_or_running() {
    let mut t = session(6);
    let mut pb = PaneBlocks::default();
    let s = Settings::default();
    // At the bottom the `seq` prompt is off screen, but it finished: no header in auto.
    pb.prepare(&mut t, &s, 0);
    assert!(pb.deco.header.is_none());
    // Scroll into the middle of `seq 30`'s output: header with its command.
    let seq = t.block(2).cloned().unwrap_or_else(|| panic!("no block"));
    t.scroll_to_abs_line(seq.output_start + 10);
    pb.prepare(&mut t, &s, 0);
    let h = pb.deco.header.clone().unwrap_or_default();
    assert_eq!(h.command, "seq 30");
    assert_eq!(h.exit, Some(0));
    assert!(!h.running && !pb.deco.ticking);
    // With the prompt itself at the top there is nothing to repeat.
    t.scroll_to_abs_line(seq.prompt_line);
    pb.prepare(&mut t, &s, 0);
    assert!(pb.deco.header.is_none());
    // A running command whose prompt scrolled away: header at the bottom too, ticking.
    let mut t = Terminal::new(40, 4, 100);
    t.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07make\r\n\x1b]133;C\x07");
    for i in 0..10 {
        t.feed(format!("cc {i}\r\n").as_bytes());
    }
    pb.prepare(&mut t, &s, 0);
    let h = pb.deco.header.clone().unwrap_or_default();
    assert_eq!(h.command, "make");
    assert!(h.running && pb.deco.ticking);
    // Off.
    let off = Settings {
        header: Header::Off,
        ..Settings::default()
    };
    pb.prepare(&mut t, &off, 0);
    assert!(pb.deco.header.is_none());
}

#[test]
fn fold_hides_output_behind_one_row_and_unfolds() {
    let mut t = session(12);
    let mut pb = PaneBlocks::default();
    let s = Settings::default();
    assert_eq!(pb.toggle_fold(&t, 2), Some(true));
    pb.prepare(&mut t, &s, 0);
    // seq's 30 lines are one row now: everything fits.
    assert_eq!(pb.deco.folds.len(), 1);
    let (row, hidden) = pb.deco.folds[0];
    assert_eq!(hidden, 30);
    assert_eq!(t.row_text(row.saturating_sub(1)), "$ seq 30");
    assert_eq!(t.row_text(row), "");
    assert_eq!(t.row_text(row + 1), "$");
    // The view is folded, the terminal is not: copying the output still gives all of it.
    let out = t.block_output(2).unwrap_or_default();
    assert_eq!(out.lines().count(), 30);
    // The cursor stays on the prompt after the fold.
    assert_eq!(t.cursor().row, Some(row + 1));
    assert_eq!(pb.toggle_fold(&t, 2), Some(false));
    pb.prepare(&mut t, &s, 0);
    assert!(pb.deco.folds.is_empty());
    assert!(t.view_rows().is_none());
    assert_eq!(t.row_text(11), "$");
    // A running block cannot fold.
    let mut r = Terminal::new(40, 4, 100);
    r.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07make\r\n\x1b]133;C\x07cc\r\n");
    assert_eq!(pb.toggle_fold(&r, 0), None);
}

#[test]
fn navigation_with_a_fold_keeps_prompts_reachable() {
    let mut t = session(6);
    let mut pb = PaneBlocks::default();
    let s = Settings::default();
    pb.toggle_fold(&t, 2);
    pb.prepare(&mut t, &s, 0);
    // Bottom anchored: `seq 30`'s prompt, the fold row, the new prompt.
    let rows: Vec<String> = (0..6).map(|r| t.row_text(r)).collect();
    assert_eq!(
        rows[3..],
        ["$ seq 30".to_string(), String::new(), "$".to_string()]
    );
    assert_eq!(pb.jump(&mut t, false), Some(2));
    pb.prepare(&mut t, &s, 0);
    assert_eq!(pb.jump(&mut t, false), Some(1));
    pb.prepare(&mut t, &s, 0);
    // With seq's output folded everything after `false` fits: the view follows the end
    // again (no dead scrolling), `false` one row below the top.
    let rows: Vec<String> = (0..6).map(|r| t.row_text(r)).collect();
    assert_eq!(rows, ["b.txt", "$ false", "nope", "$ seq 30", "", "$"]);
    assert_eq!(t.display_offset(), 0);
    let sel: Vec<MarkKind> = pb.deco.marks.iter().map(|m| m.kind).collect();
    assert!(sel.contains(&MarkKind::Selected));
    // And on to `ls`, which is above: top anchored with its prompt at the top.
    assert_eq!(pb.jump(&mut t, false), Some(0));
    pb.prepare(&mut t, &s, 0);
    assert_eq!(t.row_text(0), "$ ls");
}

// ----- drawing ------------------------------------------------------------------------------

fn geom() -> Geom {
    Geom {
        rect: Rect::new(0.0, 36.0, 480.0, 6.0 * 16.0 + 16.0),
        pad: (8.0, 8.0),
        cell: (8.0, 16.0),
        shift: 0.0,
    }
}

/// While the rows scroll by pixels the marks move with them, one for the line sliding in too.
#[test]
fn marks_follow_the_rows_while_scrolling() {
    let theme = Resolved::from_theme(&crate::theme::presets::night());
    let mark = |row0, row1| Mark {
        row0,
        row1,
        kind: MarkKind::Failed,
    };
    let bars = |above, shift| {
        let d = Deco {
            marks: vec![mark(0, 1), mark(3, 3)],
            above,
            ..Default::default()
        };
        let mut p = Recorder::default();
        draw(&mut p, &theme, &Geom { shift, ..geom() }, &d, true);
        p.ops
            .iter()
            .filter_map(|o| match o {
                Op::Rect(r, ..) => Some((r.y, r.y + r.h)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Rows of 16 px from y = 44, a px of air at both ends of a mark.
    let rest = vec![(45.0, 75.0), (93.0, 107.0)];
    let above = Some((MarkKind::Failed, true));
    assert_eq!(bars(None, 0.0), rest);
    assert_eq!(bars(above, 0.0), rest, "nothing above shows at rest");
    assert_eq!(bars(None, 5.0), [(50.0, 80.0), (98.0, 112.0)]);
    // The block goes on above the first row, or another one ends there.
    assert_eq!(bars(above, 5.0), [(34.0, 80.0), (98.0, 112.0)]);
    assert_eq!(
        bars(Some((MarkKind::Failed, false)), 5.0),
        [(34.0, 48.0), (50.0, 80.0), (98.0, 112.0)]
    );
    // Hit testing follows.
    let g = Geom {
        shift: 5.0,
        ..geom()
    };
    assert_eq!(row_at(&g, 44.0 + 16.0 + 4.0, 6), Some(0));
    assert_eq!(row_at(&g, 44.0 + 16.0 + 5.0, 6), Some(1));
}

#[test]
fn draws_marks_fold_rows_and_header() {
    crate::i18n::set(Locale::En);
    let theme = Resolved::from_theme(&crate::theme::presets::night());
    let d = Deco {
        marks: vec![
            Mark {
                row0: 0,
                row1: 2,
                kind: MarkKind::Failed,
            },
            Mark {
                row0: 3,
                row1: 3,
                kind: MarkKind::Selected,
            },
        ],
        above: None,
        header: Some(HeaderInfo {
            id: 1,
            command: "cargo test --workspace".into(),
            exit: Some(101),
            running: false,
            duration_ms: Some(3_200),
        }),
        folds: vec![(4, 1204)],
        ticking: false,
    };
    let g = geom();
    let mut p = Recorder::default();
    draw(&mut p, &theme, &g, &d, true);
    assert!(p.has_text("1,204 lines hidden"));
    assert!(p.has_text("cargo test --workspace"));
    assert!(p.has_text("exit 101 · 3.2s"));
    // Marks: thin, in the left padding, spanning their rows with a 1 px gap.
    let marks: Vec<Rect> = p
        .ops
        .iter()
        .filter_map(|o| match o {
            Op::Rect(r, _, c) if r.x < 8.0 && (*c == theme.gutter_failed || *c == theme.text) => {
                Some(*r)
            }
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 2, "{}", p.dump());
    let w = mark_width(8.0);
    assert_eq!(
        marks[0],
        Rect::new(3.0, 36.0 + 8.0 + 1.0, w, 3.0 * 16.0 - 2.0)
    );
    assert_eq!(marks[1].y, 36.0 + 8.0 + 3.0 * 16.0 + 1.0);
    assert!(marks.iter().all(|r| r.x + r.w <= 8.0));
    // The header covers the top padding and the first row, with a hairline under it.
    let hh = header_height(&g);
    assert_eq!(hh, 24.0);
    assert!(p.ops.iter().any(|o| matches!(o,
        Op::Rect(r, _, c) if *c == theme.hairline && r.y == 36.0 + hh - 1.0 && r.h == 1.0)));
    // Nothing at all for empty decorations.
    let mut q = Recorder::default();
    draw(&mut q, &theme, &g, &Deco::default(), true);
    assert!(q.ops.is_empty());
}

#[test]
fn header_cuts_long_commands_and_keeps_the_status() {
    crate::i18n::set(Locale::En);
    let theme = Resolved::default();
    let g = Geom {
        rect: Rect::new(0.0, 0.0, 240.0, 120.0),
        ..geom()
    };
    let d = Deco {
        header: Some(HeaderInfo {
            id: 1,
            command: "rsync -avz --progress ./very/long/source/path user@host:/very/long/dest"
                .into(),
            exit: None,
            running: true,
            duration_ms: Some(65_000),
        }),
        ticking: true,
        ..Deco::default()
    };
    let mut p = Recorder::default();
    draw(&mut p, &theme, &g, &d, false);
    assert!(p.has_text("running · 1m 05s"));
    let cmd = p
        .texts()
        .into_iter()
        .find(|s| s.starts_with("rsync"))
        .unwrap_or_default()
        .to_owned();
    assert!(cmd.ends_with('…'), "{cmd}");
    // Command and status do not overlap.
    let (cx, _) = p.text_pos(&cmd).unwrap_or_default();
    let (sx, _) = p.text_pos("running · 1m 05s").unwrap_or_default();
    assert!(
        cx + crate::chrome::testing::text_w(&cmd, 12.0) <= sx,
        "{}",
        p.dump()
    );
}

#[test]
fn korean_labels() {
    crate::i18n::set(Locale::Ko);
    let theme = Resolved::default();
    let d = Deco {
        folds: vec![(2, 30)],
        header: Some(HeaderInfo {
            id: 1,
            command: "make".into(),
            exit: Some(2),
            running: false,
            duration_ms: Some(1_000),
        }),
        ..Deco::default()
    };
    let mut p = Recorder::default();
    draw(&mut p, &theme, &geom(), &d, true);
    assert!(p.has_text("30줄 숨김"), "{:?}", p.texts());
    assert!(p.has_text("종료 코드 2 · 1.0초"), "{:?}", p.texts());
    crate::i18n::set(Locale::En);
}

#[test]
fn hit_tests() {
    let g = geom();
    assert!(in_gutter(&g, (2.0, 50.0)));
    assert!(!in_gutter(&g, (9.0, 50.0)));
    assert!(!in_gutter(&g, (2.0, 10.0)));
    assert_eq!(row_at(&g, 36.0 + 8.0 + 16.0 * 2.5, 6), Some(2));
    assert_eq!(row_at(&g, 36.0 + 2.0, 6), None);
    assert_eq!(row_at(&g, 36.0 + 8.0 + 16.0 * 7.0, 6), None);
}

/// A pane drawn offscreen with the real fonts: terminal rows as text plus the block
/// decorations from a real terminal. Writes `blocks-*.png` to `LB_PNG_DIR` when set and
/// checks a few pixels either way.
#[test]
fn png_render_of_a_folded_session() {
    use crate::chrome::png::PngPainter;
    crate::i18n::set(Locale::En);
    let theme = Resolved::from_theme(&crate::theme::presets::night());
    let rows = 12u16;
    let mut t = session(rows);
    let mut pb = PaneBlocks::default();
    let s = Settings {
        marks: Marks::All,
        ..Settings::default()
    };
    // Fold `seq 30`, pick `false`, then scroll so `ls` is cut off at the top.
    pb.toggle_fold(&t, 2);
    pb.prepare(&mut t, &s, 0);
    pb.goto(&mut t, 1);
    pb.prepare(&mut t, &s, 0);
    let g = Geom {
        rect: Rect::new(0.0, 0.0, 420.0, 8.0 * 2.0 + 18.0 * f32::from(rows)),
        pad: (8.0, 8.0),
        cell: (8.0, 18.0),
        shift: 0.0,
    };
    let render = |t: &Terminal, d: &Deco| {
        let mut p = PngPainter::new(g.rect.w, g.rect.h, 2.0);
        p.rect(g.rect, 0.0, theme.bg);
        for r in 0..usize::from(rows) {
            let text = t.row_text(r);
            p.text(
                g.pad.0,
                g.pad.1 + r as f32 * g.cell.1 + 2.0,
                &text,
                13.0,
                Weight::Regular,
                theme.fg,
            );
        }
        draw(&mut p, &theme, &g, d, true);
        p
    };
    let p = render(&t, &pb.deco);
    // The selected block's mark is the (neutral) foreground, in the gutter.
    let sel = pb
        .deco
        .marks
        .iter()
        .find(|m| m.kind == MarkKind::Selected)
        .copied()
        .unwrap_or_else(|| panic!("no selected mark: {:?}", pb.deco));
    let x = ((g.rect.x + (g.pad.0 - mark_width(g.pad.0)) / 2.0 + 0.5) * 2.0) as u32;
    let y = ((g.row_y(sel.row0) + g.cell.1 / 2.0) * 2.0) as u32;
    let px = p.pixmap().pixel(x, y).unwrap_or_else(|| panic!("pixel"));
    let acc = theme.text.0;
    let close = |a: u8, b: f32| (f32::from(a) - b * 255.0).abs() < 24.0;
    assert!(
        close(px.red(), acc[0]) && close(px.green(), acc[1]) && close(px.blue(), acc[2]),
        "{px:?} vs {acc:?}"
    );
    if let Ok(dir) = std::env::var("LB_PNG_DIR") {
        let dir = std::path::PathBuf::from(dir);
        let _ = p.save(&dir.join("blocks-folded.png"));
        // Scrolled back into seq's output (unfolded) with the sticky header.
        let mut t2 = session(rows);
        let mut pb2 = PaneBlocks::default();
        let seq = t2.block(2).map(|b| b.output_start).unwrap_or(0);
        t2.scroll_to_abs_line(seq + 8);
        pb2.prepare(&mut t2, &s, 0);
        let _ = render(&t2, &pb2.deco).save(&dir.join("blocks-header.png"));
        crate::i18n::set(Locale::Ko);
        pb2.prepare(&mut t2, &s, 0);
        let _ = render(&t2, &pb2.deco).save(&dir.join("blocks-header-ko.png"));
        crate::i18n::set(Locale::En);
    }
}

#[test]
fn status_bar_shows_the_latest_block() {
    use crate::chrome::Ctx;
    use crate::chrome::text::Measurer;
    use crate::model::BlockInfo;
    crate::i18n::set(Locale::En);
    let mut st = crate::chrome::testing::fixture();
    st.block_info = Some(BlockInfo {
        exit: Some(2),
        running: false,
        duration_ms: Some(65_000),
    });
    let t = Resolved::from_theme(&crate::theme::presets::night());
    let draw = |st: &crate::model::AppState| {
        let mut m = Measurer::default();
        let mut p = Recorder::default();
        let mut out = Vec::new();
        let input = crate::ui::Input::default();
        let mut cx = Ctx {
            p: &mut p,
            m: &mut m,
            input: &input,
            state: st,
            t: &t,
            out: &mut out,
            keys: true,
            window: Rect::new(0.0, 0.0, 1000.0, 700.0),
            redraw_in: None,
            tip: None,
        };
        crate::chrome::statusbar::draw(&mut cx, Rect::new(0.0, 676.0, 1000.0, 24.0));
        let redraw = cx.redraw_in;
        (p, redraw)
    };
    let (p, redraw) = draw(&st);
    assert!(p.has_text("exit 2 · 1m 05s"), "{:?}", p.texts());
    assert!(p.has_text("this Mac"), "the rest still fits");
    assert_eq!(redraw, None);
    // Failed: the status colour.
    assert!(p.ops.iter().any(|o| matches!(o, Op::Text(_, _, s, _, _, c)
        if s.starts_with("exit 2") && *c == t.ink(lb_proto::model::StatusState::Failed))));
    // Running: ticks once a second.
    st.block_info = Some(BlockInfo {
        exit: None,
        running: true,
        duration_ms: Some(3_000),
    });
    let (p, redraw) = draw(&st);
    assert!(p.has_text("running · 3.0s"));
    assert_eq!(redraw, Some(1.0));
    // None: nothing extra.
    st.block_info = None;
    let (p, _) = draw(&st);
    assert!(
        !p.texts()
            .iter()
            .any(|s| s.contains("exit") || s.contains("running"))
    );
}
