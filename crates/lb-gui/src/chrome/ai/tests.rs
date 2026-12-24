//! Offscreen tests of the "Explain last failure" overlay (recording painter, no window).

use super::*;
use crate::chrome::Chrome;
use crate::chrome::testing::*;
use crate::ui::Input;
use serde_json::json;

fn frame(c: &mut Chrome, st: &AppState, input: &Input) -> (Recorder, Vec<Intent>) {
    let l = c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), st);
    let mut p = Recorder::default();
    let out = c.draw(&mut p, input, st, &l);
    assert_eq!(p.clip_depth, 0);
    (p, out)
}

fn with_ai(on: bool) -> AppState {
    let mut st = fixture();
    if let Some(c) = &mut st.config {
        c.settings = json!({ "ai": { "enabled": on } });
        // The server lists every built-in action, ai.explain included.
        c.actions.push(lb_proto::ActionInfo {
            name: ACTION.into(),
            description: "Explain the last failed command with a local model".into(),
        });
    }
    st
}

fn palette_rows(mut st: AppState, query: &str) -> Vec<String> {
    st.overlays.palette = true;
    let mut c = Chrome::default();
    frame(&mut c, &st, &Input::default());
    let typed = Input {
        text: query.into(),
        ..Default::default()
    };
    frame(&mut c, &st, &typed);
    c.finder.shown().map(str::to_owned).collect()
}

fn view(text: &str) -> AiView {
    AiView {
        generation: 7,
        pane: Some(("local".into(), "p1".into())),
        command: Some("cargo biuld".into()),
        text: text.into(),
        busy: true,
        ..Default::default()
    }
}

#[test]
fn palette_row_only_when_ai_is_enabled() {
    for q in ["last failure", "explain", "ai.explain", "local model"] {
        let rows = palette_rows(with_ai(false), q);
        assert!(
            !rows
                .iter()
                .any(|r| r == "Explain last failure" || r.contains("local model")),
            "disabled, {q:?}: {rows:?}"
        );
    }
    // A missing or non-boolean `enabled` is off too.
    let mut st = with_ai(false);
    if let Some(c) = &mut st.config {
        c.settings = json!({ "ai": { "enabled": "yes" } });
    }
    assert!(!enabled(&st));
    assert!(!enabled(&fixture()));

    let st = with_ai(true);
    assert!(enabled(&st));
    let rows = palette_rows(with_ai(true), "last failure");
    assert_eq!(
        rows.first().map(String::as_str),
        Some("Explain last failure")
    );
    assert_eq!(
        rows.iter().filter(|r| r.contains("last fail")).count(),
        1,
        "one row, not the server's copy too: {rows:?}"
    );
    // Enter runs the action.
    let mut st = st;
    st.overlays.palette = true;
    let mut c = Chrome::default();
    frame(&mut c, &st, &Input::default());
    let typed = Input {
        text: "last failure".into(),
        ..Default::default()
    };
    frame(&mut c, &st, &typed);
    let enter = Input {
        keys: vec![Key::Enter],
        ..Default::default()
    };
    let (_, out) = frame(&mut c, &st, &enter);
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Action { name, .. } if name == ACTION)),
        "{out:?}"
    );
}

#[test]
fn korean_palette_title() {
    let prev = i18n::current();
    i18n::set(i18n::Locale::Ko);
    let rows = palette_rows(with_ai(true), "실패");
    i18n::set(prev);
    assert!(rows.iter().any(|r| r == "마지막 실패 설명"), "{rows:?}");
}

#[test]
fn overlay_draws_streamed_text_then_the_error_line() {
    let mut st = fixture();
    st.ai = Some(view(""));
    let mut c = Chrome::default();
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(p.has_text("Explain last failure"), "{:?}", p.texts());
    assert!(p.has_text("$ cargo biuld"));
    assert!(p.has_text("Asking the local model…"));
    assert_eq!(p.count_shadows(), 1, "one panel");
    assert!(c.wants_keyboard(&st));

    // First chunk.
    st.ai
        .as_mut()
        .unwrap()
        .text
        .push_str("The subcommand is misspelled");
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(p.has_text("The subcommand is misspelled"));
    assert!(!p.has_text("Asking the local model"));
    // Second chunk continues the same line, then a new paragraph.
    st.ai
        .as_mut()
        .unwrap()
        .text
        .push_str(": use build.\n**not bold** <b>x</b>");
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(
        p.has_text("The subcommand is misspelled: use build."),
        "{:?}",
        p.texts()
    );
    assert!(
        p.has_text("**not bold** <b>x</b>"),
        "drawn verbatim, no markup"
    );

    // The request fails: one line, under the answer.
    let v = st.ai.as_mut().unwrap();
    v.busy = false;
    v.error = Some("cannot reach the model server: connection refused\nsecond line".into());
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(
        p.has_text("cannot reach the model server: connection refused second line"),
        "{:?}",
        p.texts()
    );
    assert!(p.has_text("The subcommand is misspelled"), "answer kept");
    assert!(!p.has_text("Paste command"), "no command, no button");
    assert!(p.has_text("Close"));
}

/// Only an error: no empty box above it, no edge of one, and nothing to scroll.
#[test]
fn an_error_alone_has_no_box() {
    let mut st = fixture();
    let mut v = view("");
    v.busy = false;
    let said = "no model server at 127.0.0.1:11434";
    v.error = Some(said.into());
    st.ai = Some(v);
    let mut c = Chrome::default();
    let (p, _) = frame(&mut c, &st, &Input::default());
    let (left, command) = p.text_pos("$ cargo biuld").expect("the command");
    let (_, error) = p.text_pos(said).expect("the error");
    assert!(command < error);
    let between: Vec<_> = p
        .ops
        .iter()
        .filter(|o| match o {
            Op::Rect(r, ..) | Op::Border(r, ..) => {
                r.x >= left && r.y > command && r.y <= error && r.right() <= left + W
            }
            _ => false,
        })
        .collect();
    assert!(between.is_empty(), "{between:?}");
    let down = Input {
        keys: vec![Key::Down, Key::End],
        ..Default::default()
    };
    let (p, _) = frame(&mut c, &st, &down);
    assert_eq!(p.text_pos(said).map(|at| at.1), Some(error));
    assert_eq!(c.ai.scroll, 0.0);
}

#[test]
fn long_answers_wrap_and_scroll() {
    let mut st = fixture();
    let long: String = (0..200)
        .map(|i| format!("word{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    st.ai = Some(view(&format!(
        "{long}\n  indented line\n\n{}",
        "x".repeat(300)
    )));
    let mut c = Chrome::default();
    let (p, _) = frame(&mut c, &st, &Input::default());
    let lines = c.ai.lines();
    assert!(lines.len() > MAX_LINES, "{}", lines.len());
    let max_w = W - PAD * 2.0 - BOX_PAD * 2.0;
    for l in &lines {
        assert!(text_w(l, FONT) <= max_w + 0.01, "{l:?} too wide");
    }
    assert!(lines.contains(&"  indented line"), "indentation kept");
    assert!(lines.contains(&""), "blank line kept");
    // It is read from its top, whatever arrives below.
    let last = lines.last().unwrap().to_string();
    let top = |p: &Recorder| p.texts().iter().any(|t| t.starts_with("word0 word1"));
    assert!(top(&p) && !p.has_text(&last), "{:?}", p.texts());
    let more = |st: &mut AppState, s: &str| st.ai.as_mut().unwrap().text.push_str(s);
    more(&mut st, "\nfirst more");
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(top(&p) && !p.has_text("first more"));
    // At its end it follows what arrives.
    let key = |k| Input {
        keys: vec![k],
        ..Default::default()
    };
    let (p, _) = frame(&mut c, &st, &key(Key::End));
    assert!(!top(&p) && p.has_text("first more"));
    more(&mut st, &"\nand more".repeat(40));
    more(&mut st, "\nthe end");
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(p.has_text("the end"));
    let (p, _) = frame(&mut c, &st, &key(Key::Home));
    assert!(top(&p) && !p.has_text("the end"));
}

/// A finished answer in a low window: its first line is the first thing in the box, and the line
/// under the last whole one shows that it goes on.
#[test]
fn a_long_answer_opens_at_its_first_line() {
    let mut st = fixture();
    let mut v = view(&format!("First line.\n\n{}", "more words ".repeat(60)));
    v.busy = false;
    st.ai = Some(v);
    let mut c = Chrome::default();
    let l = c.layout(Rect::new(0.0, 0.0, 440.0, 300.0), &st);
    let mut p = Recorder::default();
    let _ = c.draw(&mut p, &Input::default(), &st, &l);
    let (_, first) = p.text_pos("First line.").expect("the first line");
    let boxed = p.ops.iter().rev().find_map(|o| match o {
        Op::Border(r, ..) if r.y <= first && r.bottom() > first => Some(*r),
        _ => None,
    });
    let boxed = boxed.expect("the box around it");
    assert_eq!(first - boxed.y, BOX_PAD);
    let lines = p.ops.iter().filter_map(|o| match o {
        Op::Text(_, y, s, ..) if s.starts_with("more words") => Some(*y),
        _ => None,
    });
    let last = lines.fold(0.0, f32::max);
    assert!(last < boxed.bottom() && last + FONT > boxed.bottom() - BOX_PAD);
}

#[test]
fn the_button_pastes_one_line_and_never_a_newline() {
    let mut st = fixture();
    let mut v = view("Run this:\n```sh\ncargo build\n```");
    v.busy = false;
    v.suggested = Some("cargo build\t--release\x1b[2K\r\n\u{202e}".into());
    st.ai = Some(v);
    let mut c = Chrome::default();
    let (p, _) = frame(&mut c, &st, &Input::default());
    assert!(p.has_text("Runs only when you press Enter"));
    assert!(p.has_text("$ cargo build --release[2K"), "{:?}", p.texts());
    let (x, y) = p.text_pos("Paste command").expect("button");
    let click = Input {
        mouse: (x + 4.0, y + 4.0),
        clicked: true,
        released: true,
        ..Default::default()
    };
    let (_, out) = frame(&mut c, &st, &click);
    let pasted: Vec<&String> = out
        .iter()
        .filter_map(|i| match i {
            Intent::AiPasteCommand { text } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(pasted, [&"cargo build --release[2K".to_string()]);
    for t in pasted {
        assert!(!t.contains(['\r', '\n']), "{t:?}");
        assert!(!t.chars().any(char::is_control), "{t:?}");
    }
    // paste_text on its own: every newline form, C1 controls, trailing whitespace.
    for raw in [
        "ls\r",
        "ls\n",
        "ls\r\n",
        "l\ns\r",
        "ls\u{85}",
        "ls\u{2028}",
        "  ls  \n\n",
    ] {
        let t = paste_text(raw);
        assert!(!t.contains(['\r', '\n']), "{raw:?} -> {t:?}");
        assert!(!t.chars().any(char::is_control), "{raw:?} -> {t:?}");
        assert!(t.starts_with('l'), "{raw:?} -> {t:?}");
    }
}

#[test]
fn escape_and_close_emit_the_close_intent() {
    let mut st = fixture();
    st.ai = Some(view("partial answer"));
    let mut c = Chrome::default();
    let esc = Input {
        keys: vec![Key::Escape],
        ..Default::default()
    };
    let (_, out) = frame(&mut c, &st, &esc);
    assert!(out.iter().any(|i| matches!(i, Intent::AiClose)), "{out:?}");
    let (p, _) = frame(&mut c, &st, &Input::default());
    let (x, y) = p.text_pos("Close").expect("close button");
    let click = Input {
        mouse: (x + 2.0, y + 2.0),
        clicked: true,
        ..Default::default()
    };
    let (_, out) = frame(&mut c, &st, &click);
    assert!(out.iter().any(|i| matches!(i, Intent::AiClose)));
    assert!(
        !out.iter()
            .any(|i| matches!(i, Intent::AiPasteCommand { .. }))
    );
}

#[test]
fn small_window_still_fits() {
    let mut st = fixture();
    st.ai = Some(view(&"line\n".repeat(100)));
    let mut c = Chrome::default();
    let win = Rect::new(0.0, 0.0, 420.0, 300.0);
    let l = c.layout(win, &st);
    let mut p = Recorder::default();
    let _ = c.draw(&mut p, &Input::default(), &st, &l);
    for o in &p.ops {
        if let Op::Shadow(r, ..) = o {
            assert!(r.x >= 0.0 && r.right() <= win.w + 0.5, "{r:?}");
        }
    }
}
