//! What a waiting pane asks, and answering it (docs/attention.md "Answering").
//!
//! `attention.list` puts an `ask` on every pane that waits for an answer: the lines of the question,
//! the choices it offers, and an id. `attention.answer` names that id. Whoever answers looks at a
//! list that may be seconds old, on a phone, and the next question may be about something else:
//! the answer is written only while the pane still asks what the id stands for, checked under the
//! lock of the pane, and one id answers once.
//!
//! Nobody approves what they were not shown: `lines` is the whole screen, and when that is not the
//! whole question, `cut` says so ([`begins`] tells the cases apart).
//!
//! The lines and the choices come from the program and are only text. What is written into the pane
//! is a digit, `y`, `n`, `yes` or `no` from the table below, or the one line the user typed.

use crate::attention::line_asks;
use crate::pty::PaneInner;
use crate::server::{ApiErr, ApiResult, Server};
use lb_proto::model::Need;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Text of one screen passed on at most, in bytes. A full screen of 200 columns and 60 rows has 12 KB.
const MAX_BYTES: usize = 64 * 1024;
/// So many free rows below the text, and it did not push anything off the top of the screen.
const FREE_ROWS: usize = 4;
/// So many rows with text between a rule or the top of a box and the menu, and they are what the
/// question is about. Fewer are the question alone, below the end of a diff or a command.
const ABOUT: usize = 3;
/// Rows of hints below a menu at most. With more, it is an old one that the program left behind.
const HINTS: usize = 6;
/// Longest typed answer, in chars.
const MAX_TEXT: usize = 4000;
/// Between a typed answer and its Enter: agents take a burst that ends in one for a paste, and
/// put it into their input box as a line break.
const ENTER_AFTER: Duration = Duration::from_millis(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// What `attention.answer` takes, and what is typed: `1`, `y`, `yes`.
    pub key: String,
    pub text: String,
    /// Enter after it. A menu takes the digit alone.
    enter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub id: String,
    pub lines: Vec<String>,
    pub choices: Vec<Choice>,
    /// A typed line is an answer. Not in a menu, where its first digit would choose.
    pub text: bool,
    /// The Enter key alone is an answer, `enter: true`: it takes what is marked or the default.
    pub enter: bool,
    /// It asks for a password: do not show what is typed.
    pub secret: bool,
    /// Not all of the question may be in `lines`.
    pub cut: Option<Cut>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cut {
    /// The text goes on above the top of the screen, and the question may begin there.
    Above,
    /// More text than [`MAX_BYTES`].
    Size,
}

/// The screen of a pane, as far as a question is concerned.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    /// Every row from the top to the last one with text.
    pub rows: Vec<String>,
    pub cols: usize,
    /// There is text above the top, and the screen is full: something may have been pushed off.
    pub above: bool,
    /// The row where the output of the running command begins, if the shell says so (OSC 133)
    /// and it is on the screen.
    pub command: Option<usize>,
}

impl Ask {
    fn json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "lines": self.lines,
            "choices": self.choices.iter()
                .map(|c| json!({ "key": c.key, "text": c.text }))
                .collect::<Vec<_>>(),
            "text": self.text,
            "enter": self.enter,
            "secret": self.secret,
        });
        if let Some(c) = self.cut {
            v["cut"] = json!(match c {
                Cut::Above => "above",
                Cut::Size => "size",
            });
        }
        v
    }
}

/// The question a pane waits with, if it does.
pub fn current(inner: &PaneInner) -> Option<Ask> {
    let need = inner.attn.current().need?;
    if !matches!(need, Need::Approval | Need::Input) {
        return None;
    }
    let term = &inner.term;
    let height = usize::from(term.rows());
    let mut rows = Vec::new();
    term.screen_tail(height, &mut rows);
    let history = term.history_size();
    let top = term.first_abs_line() + history as i64;
    let on_screen = |abs: i64| usize::try_from(abs - top).ok();
    // Text that was erased below still counts as far as the cursor.
    let used = rows
        .len()
        .max(on_screen(term.cursor_abs_line()).map_or(0, |r| r + 1));
    let screen = Screen {
        above: history > 0 && used + FREE_ROWS > height,
        command: term
            .blocks_iter()
            .next_back()
            .filter(|b| b.output_end.is_none())
            .and_then(|b| on_screen(b.output_start)),
        cols: usize::from(term.cols()),
        rows,
    };
    Some(read(&screen, inner.attn.asked()))
}

/// `current` for `attention.list`.
pub fn list_entry(inner: &PaneInner) -> Option<Value> {
    current(inner).map(|a| a.json())
}

fn frame(c: char) -> bool {
    ('\u{2500}'..='\u{257f}').contains(&c)
}

/// The line without the border of a box around it. Its indentation stays.
fn unframed(line: &str) -> &str {
    let line = line.trim_end_matches(|c: char| c.is_whitespace() || frame(c));
    let inner = line.trim_start_matches(|c: char| c.is_whitespace() || frame(c));
    match line[..line.len() - inner.len()].rfind(frame) {
        Some(i) => line[i..].trim_start_matches(frame),
        None => line,
    }
}

/// [`lb_term::clean_text`] for a line of any length: that one stops after 1024 characters.
fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        let end = rest.char_indices().nth(1024).map_or(rest.len(), |(i, _)| i);
        out.push_str(&lb_term::clean_text(&rest[..end]));
        rest = &rest[end..];
    }
    out
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}

/// Read the question off a screen. `asked` tells two questions with the same words apart.
pub fn read(screen: &Screen, asked: u64) -> Ask {
    let rows = &screen.rows;
    let mut text: Vec<String> = rows.iter().map(|l| clean(unframed(l))).collect();
    let last = text.iter().rposition(|l| !l.is_empty()).unwrap_or(0);
    let menu = menu(&text);
    // Below a menu there are hints and status lines, which may change while it waits.
    let (first, end) = menu.as_ref().map_or((last, last), |m| (m.first, m.last));
    let start = begins(screen, &text, first, end, menu.is_some());
    let choices = match &menu {
        Some(m) => m.choices.clone(),
        None => text.get(last).map_or_else(Vec::new, |l| yes_no(l)),
    };
    let line = text.get(last).is_some_and(|l| line_asks(l));
    let can_type = menu.is_none() && (line || !choices.is_empty() || !pointer_menu(&text));
    let secret = can_type
        && text.get(last).is_some_and(|l| {
            let l = l.to_lowercase();
            ["password", "passphrase", "passcode", "비밀번호", "암호"]
                .iter()
                .any(|w| l.contains(w))
        });
    let id = question_id(rows, &text, &start, end, asked);

    // What all lines are indented by is the padding of the box.
    let pad = text
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| indent(l))
        .min()
        .unwrap_or(0);
    for l in &mut text {
        l.drain(..pad.min(l.len()));
    }
    // From the end, where the question is.
    let mut bytes = 0;
    let from = text
        .iter()
        .rposition(|l| {
            bytes += l.len() + 1;
            bytes > MAX_BYTES
        })
        .map_or(0, |i| i + 1);
    let cut = match start {
        _ if from > start.row() => Some(Cut::Size),
        Start::Cut => Some(Cut::Above),
        Start::Unknown if screen.above => Some(Cut::Above),
        _ => None,
    };
    let mut lines = text.split_off(from);
    // One blank line between two parts is enough.
    lines.dedup_by(|b, a| a.is_empty() && b.is_empty());
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    Ask {
        id,
        lines,
        text: can_type,
        enter: menu.is_none(),
        choices,
        secret,
        cut,
    }
}

/// Where a question begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    /// In this row: the top of its box, the rule above it, or the command that asks.
    At(usize),
    /// Above the screen: the sides of its box reach the first row, and its top is not there.
    Cut,
    /// Nothing on the screen says so.
    Unknown,
}

impl Start {
    fn row(self) -> usize {
        match self {
            Start::At(r) => r,
            Start::Cut | Start::Unknown => 0,
        }
    }
}

/// Go up from the last row of a question to where it begins. An agent's conversation has nearly
/// always scrolled, so text above the screen alone means nothing; what the question is drawn in does:
///
/// - The sides of a box lead to its top, or off the screen.
/// - A rule across the whole width is where a question without a box begins, and so is the top of a
///   box that lies above the question. But a diff has a rule at its end too: with fewer than
///   [`ABOUT`] rows below it, what the question is about is still to come.
/// - In a shell with OSC 133 the output of the running command is all that can belong to it.
fn begins(screen: &Screen, text: &[String], first: usize, last: usize, menu: bool) -> Start {
    if let Some(r) = screen.command.filter(|r| *r <= last) {
        return Start::At(r);
    }
    let whole = |row: &str| {
        let row = row.trim_end();
        row.chars().count() + 2 >= screen.cols && row.chars().all(|c| matches!(c, '─' | '━' | '═'))
    };
    // Rows with text above the menu (or up to the question's own line), and in the box above it.
    let (mut about, mut inside) = (0, 0);
    let mut side: Option<usize> = None;
    for i in (0..=last.min(screen.rows.len().saturating_sub(1))).rev() {
        let Some(row) = screen.rows.get(i) else {
            return Start::Unknown;
        };
        let counts = usize::from(!text[i].is_empty() && (i < first || !menu));
        let col = row.chars().take_while(|c| c.is_whitespace()).count();
        let edge = row.trim_start().chars().next().unwrap_or(' ');
        if let Some(c) = side {
            if c == col && matches!(edge, '│' | '┃' | '║' | '├' | '┠' | '╟' | '┣' | '╠')
            {
                about += counts;
                inside += counts;
                continue;
            }
            side = None;
            let found = about >= ABOUT || (inside > 0 && about > inside);
            if c == col && matches!(edge, '╭' | '┌' | '┏' | '╔') {
                if found {
                    return Start::At(i);
                }
                continue;
            }
            if found {
                return Start::At(i + 1);
            }
        }
        if matches!(edge, '│' | '┃' | '║' | '╰' | '└' | '┗' | '╚') {
            side = Some(col);
            inside = counts;
        } else if whole(row) && about >= ABOUT {
            return Start::At(i);
        }
        about += counts;
    }
    if side.is_some() {
        Start::Cut
    } else {
        Start::Unknown
    }
}

/// The id of a question: a hash of its rows as they are on the screen, in full, from where it
/// begins to the end of its menu. What is above does not matter then.
///
/// When nothing says where it begins, every row above counts, for it may belong to the question,
/// except what is no part of one: a row that is only a clock, or an agent's own spinner. Above a gap
/// of two blank rows, digits and symbols do not count, so that a status line there can go on.
/// Too much in the id costs a second look; too little would answer something else.
fn question_id(rows: &[String], text: &[String], start: &Start, last: usize, asked: u64) -> String {
    let mut hashed = asked.to_le_bytes().to_vec();
    let from = start.row();
    let whole = rows.get(from..=last).unwrap_or(rows);
    let loose = !matches!(start, Start::At(_) | Start::Cut);
    let gap = (loose)
        .then(|| (1..whole.len()).rfind(|&i| text[i].is_empty() && text[i - 1].is_empty()))
        .flatten()
        .unwrap_or(0);
    for (i, row) in whole.iter().enumerate() {
        if loose && ticks(row) {
            continue;
        }
        if i < gap {
            hashed.extend(
                row.chars()
                    .filter(|c| c.is_alphabetic())
                    .collect::<String>()
                    .as_bytes(),
            );
        } else {
            hashed.extend_from_slice(row.trim_end().as_bytes());
        }
        hashed.push(b'\n');
    }
    let mut id = crate::share::sha256_hex(&hashed);
    id.truncate(24);
    id
}

/// A row that changes by itself: an agent's spinner line, or nothing but a clock.
fn ticks(row: &str) -> bool {
    let row = row.trim();
    let first = row.chars().next().unwrap_or(' ');
    ('\u{2801}'..='\u{28ff}').contains(&first)
        || "✻✽✶✳✢".contains(first)
        || (row.contains(':') && row.chars().all(|c| c.is_ascii_digit() || c == ':'))
}

/// `❯ 2. No`.
struct Item<'a> {
    marked: bool,
    number: u32,
    text: &'a str,
    /// Where the number is. What the item says goes on in rows that are indented further.
    col: usize,
}

fn item(line: &str) -> Option<Item<'_>> {
    let rest = line.trim_start();
    let marks = rest.trim_start_matches(['❯', '›', '>', '●', '○', '◉', '•']);
    let marked = marks.len() != rest.len();
    let body = marks.trim_start();
    let col = line.chars().count() - body.chars().count();
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let (n, rest) = body.split_at(digits);
    let rest = rest.strip_prefix(['.', ')'])?;
    let text = rest.strip_prefix(' ')?.trim();
    (!text.is_empty()).then_some(Item {
        marked,
        number: n.parse().ok()?,
        text,
        col,
    })
}

struct Menu {
    /// Row of the first item, and the last row of the last one.
    first: usize,
    last: usize,
    choices: Vec<Choice>,
}

/// The last numbered menu: items 1, 2, … in order, one of them marked by the menu's cursor (a list in
/// the agent's prose has none). A choice is all of its rows: nothing it says may be missing on a
/// button.
fn menu(lines: &[String]) -> Option<Menu> {
    let mut items: Vec<(usize, Item)> = Vec::new();
    for (i, l) in lines.iter().enumerate().rev() {
        match item(l) {
            Some(it)
                if items
                    .last()
                    .is_none_or(|(_, below)| it.number + 1 == below.number) =>
            {
                let first = it.number == 1;
                items.push((i, it));
                if first {
                    break;
                }
            }
            // Another list below this one, or the end of something else.
            Some(_) => items.clear(),
            None => {}
        }
    }
    items.reverse();
    let whole = items.first().is_some_and(|(_, it)| it.number == 1);
    // One digit is one key press.
    if !whole || !items.iter().any(|(_, it)| it.marked) || !(2..=9).contains(&items.len()) {
        return None;
    }
    let mut choices = Vec::new();
    let mut last = 0;
    for (k, (row, it)) in items.iter().enumerate() {
        let next = items.get(k + 1).map_or(lines.len(), |(r, _)| *r);
        let mut text = it.text.to_string();
        let mut end = row + 1;
        while end < next && !lines[end].is_empty() && indent(&lines[end]) > it.col {
            text.push(' ');
            text.push_str(lines[end].trim());
            end += 1;
        }
        // Something else between two items: they are not one menu.
        if k + 1 < items.len() && lines[end..next].iter().any(|l| !l.is_empty()) {
            return None;
        }
        last = end - 1;
        choices.push(Choice {
            key: it.number.to_string(),
            text,
            enter: false,
        });
    }
    // An answered menu stays on the screen of a program that goes on to its next question.
    let below = || lines[last + 1..].iter().filter(|l| !l.is_empty());
    if below().count() > HINTS || below().next_back().is_some_and(|l| line_asks(l)) {
        return None;
    }
    Some(Menu {
        first: items[0].0,
        last,
        choices,
    })
}

/// A menu without numbers, or one that is not understood: a marked row next to one that begins in the
/// same column. Letters do nothing there, and the Enter after them picks what is marked.
fn pointer_menu(lines: &[String]) -> bool {
    let shown: Vec<&String> = lines.iter().filter(|l| !l.is_empty()).collect();
    let tail = &shown[shown.len().saturating_sub(12)..];
    tail.iter().enumerate().any(|(i, l)| {
        let rest = l.trim_start();
        let body = rest.trim_start_matches(['❯', '›', '▸', '▶', '◉']);
        if body.len() == rest.len() || body.trim().is_empty() {
            return false;
        }
        let col = l.chars().count() - body.trim_start().chars().count();
        let beside = |l: &&&String| indent(l) == col;
        i.checked_sub(1)
            .and_then(|i| tail.get(i))
            .is_some_and(|l| beside(&l))
            || tail.get(i + 1).is_some_and(|l| beside(&l))
    })
}

/// `[y/N]`, `(yes/no)`, `(Y)es/(N)o` in the line the program waits in.
fn yes_no(last: &str) -> Vec<Choice> {
    let last = last.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| last.contains(w));
    let keys = if has(&["[yes/no", "(yes/no"]) {
        ["yes", "no"]
    } else if has(&["[y/n", "(y/n", "(y)es/(n)o"]) {
        ["y", "n"]
    } else {
        return Vec::new();
    };
    ["Yes", "No"]
        .into_iter()
        .zip(keys)
        .map(|(text, key)| Choice {
            key: key.into(),
            text: text.into(),
            enter: true,
        })
        .collect()
}

/// What to type for an answer, and whether Enter follows.
fn typed(ask: &Ask, p: &Value) -> ApiResult<(Vec<u8>, bool)> {
    let get = |k: &str| p.get(k).and_then(Value::as_str);
    let enter = p.get("enter").and_then(Value::as_bool).unwrap_or(false);
    match (get("choice"), get("text"), enter) {
        (Some(key), None, false) => {
            let c = ask
                .choices
                .iter()
                .find(|c| c.key == key)
                .ok_or_else(|| ApiErr::bad(format!("there is no choice {key:?}")))?;
            Ok((c.key.clone().into_bytes(), c.enter))
        }
        (None, None, true) if ask.enter => Ok((Vec::new(), true)),
        (None, None, true) => Err(ApiErr::bad(
            "this is a menu: answer with one of its choices",
        )),
        (None, Some(text), false) => {
            if !ask.text {
                return Err(ApiErr::bad(
                    "this is a menu: typed text would pick what is marked",
                ));
            }
            // That would be the Enter key alone, which picks something.
            if text.trim().is_empty() {
                return Err(ApiErr::bad(
                    "empty text: for the Enter key, pass `enter`: true",
                ));
            }
            // An ESC or a line break would be keys of their own.
            if text.chars().any(char::is_control) {
                return Err(ApiErr::bad("one line of text, without control characters"));
            }
            if text.chars().count() > MAX_TEXT {
                return Err(ApiErr::bad(format!("at most {MAX_TEXT} characters")));
            }
            Ok((text.as_bytes().to_vec(), true))
        }
        _ => Err(ApiErr::bad("give one of `choice`, `text` and `enter`")),
    }
}

/// `attention.answer { target, ask, choice | text | enter }`. A guest's right to type is checked in share.rs
/// before this runs.
pub async fn answer(srv: &Arc<Server>, p: &Value) -> ApiResult<Value> {
    let get = |k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .ok_or_else(|| ApiErr::bad(format!("missing `{k}`")))
    };
    let num = srv.resolve(get("target")?)?;
    let id = get("ask")?;
    let rt = srv.terminal(num)?;
    let (bytes, enter) = {
        let mut g = rt.inner.lock();
        let ask = current(&g)
            .ok_or_else(|| ApiErr::conflict(format!("p{num} does not ask anything any more")))?;
        if ask.id != id {
            return Err(ApiErr::conflict(format!("p{num} asks something else now")));
        }
        let typed = typed(&ask, p)?;
        g.attn.answered();
        g.tracker.on_input(Instant::now());
        typed
    };
    crate::attention::on_input(srv, &rt);
    rt.note_sent();
    let gone = || ApiErr::conflict("pane process is not running");
    if !bytes.is_empty() {
        srv.shares.tap(num, &bytes);
        if !rt.write_input(&bytes).await {
            return Err(gone());
        }
    }
    if enter {
        if !bytes.is_empty() {
            tokio::time::sleep(ENTER_AFTER).await;
        }
        srv.shares.tap(num, b"\r");
        if !rt.write_input(b"\r").await {
            return Err(gone());
        }
    }
    Ok(json!({ "pane": format!("p{num}") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> Screen {
        Screen {
            rows: text.lines().map(str::to_string).collect(),
            cols: 40,
            ..Screen::default()
        }
    }

    fn ask(text: &str) -> Ask {
        read(&screen(text), 1)
    }

    /// The same on a full screen with text above it.
    fn below(text: &str) -> Ask {
        let s = Screen {
            above: true,
            ..screen(text)
        };
        read(&s, 1)
    }

    fn keys(a: &Ask) -> Vec<(&str, &str)> {
        a.choices
            .iter()
            .map(|c| (c.key.as_str(), c.text.as_str()))
            .collect()
    }

    #[test]
    fn a_menu_in_a_box() {
        let a = ask("╭──────────────────────────────────────╮\n\
             │ Bash command                         │\n\
             │                                      │\n\
             │   rm -rf build                       │\n\
             │   Delete the build folder            │\n\
             │                                      │\n\
             │ Do you want to proceed?              │\n\
             │ ❯ 1. Yes                             │\n\
             │   2. Yes, and don't ask again for rm │\n\
             │      commands in /tmp/x              │\n\
             │   3. No, and tell Claude what to do  │\n\
             ╰──────────────────────────────────────╯\n\
             \n   ? for shortcuts");
        assert_eq!(
            keys(&a),
            [
                ("1", "Yes"),
                ("2", "Yes, and don't ask again for rm commands in /tmp/x"),
                ("3", "No, and tell Claude what to do"),
            ]
        );
        assert!(!a.text && !a.secret);
        assert_eq!(a.lines[..3], ["Bash command", "", "  rm -rf build"]);
        assert!(!a.lines.iter().any(|l| l.contains('│')), "{:?}", a.lines);
        // A digit is chosen by itself; Enter would answer what comes next.
        assert_eq!(
            typed(&a, &json!({ "choice": "1" })).unwrap(),
            (b"1".to_vec(), false)
        );
        for bad in [
            json!({ "choice": "4" }),
            json!({ "choice": "" }),
            json!({ "text": "1 more thing" }),
            json!({ "enter": true }),
            json!({ "choice": "1", "text": "x" }),
            json!({}),
        ] {
            assert!(typed(&a, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_is_not_a_menu() {
        // Prose of an agent: nothing marked.
        assert!(
            ask("I will:\n1. read\n2. write\nContinue?")
                .choices
                .is_empty()
        );
        // Not from 1, holes, one item, more than a digit can choose.
        assert!(ask("❯ 2. b\n  3. c").choices.is_empty());
        assert!(ask("❯ 1. a\n  3. c").choices.is_empty());
        assert!(ask("❯ 1. a").choices.is_empty());
        let ten: Vec<String> = (1..=10).map(|i| format!("❯ {i}. x")).collect();
        assert!(ask(&ten.join("\n")).choices.is_empty());
        assert!(ask("> 1.5 is a number\n> 2.5 too").choices.is_empty());
        assert!(ask("❯ 1. a\n\nx\ny\nz\n  2. b").choices.is_empty());
        assert!(ask("").choices.is_empty());
        // The last of two counts.
        let a = ask("❯ 1. old\n  2. older\n\nThen?\n❯ 1. new\n  2. newer");
        assert_eq!(keys(&a), [("1", "new"), ("2", "newer")]);
        // A list in the text above the menu does not spoil it.
        let a = ask("1. read\n2. write\nProceed?\n› 1. Yes\n  2. No");
        assert_eq!(keys(&a), [("1", "Yes"), ("2", "No")]);
    }

    #[test]
    fn questions_answered_in_a_line() {
        for (screen, want) in [
            ("Overwrite? [y/N] ", ["y", "n"]),
            ("Proceed (Y/n)?", ["y", "n"]),
            (
                "Run shell command? (Y)es/(N)o/(D)on't ask again [Yes]:",
                ["y", "n"],
            ),
            (
                "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
                ["yes", "no"],
            ),
        ] {
            let a = ask(screen);
            assert_eq!(
                a.choices.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
                want
            );
            assert!(a.text);
            let (b, enter) = typed(&a, &json!({ "choice": want[0] })).unwrap();
            assert_eq!((b.as_slice(), enter), (want[0].as_bytes(), true));
        }
        // An answered one higher up is no offer.
        assert!(ask("Overwrite? [y/N] y\nName: ").choices.is_empty());
        let a = ask("Password: ");
        assert!(a.secret && a.text);
        assert_eq!(
            typed(&a, &json!({ "enter": true })).unwrap(),
            (vec![], true)
        );
        for empty in ["", " ", "\u{3000}"] {
            assert!(typed(&a, &json!({ "text": empty })).is_err(), "{empty:?}");
        }
        assert!(typed(&a, &json!({ "text": "x", "enter": true })).is_err());
        for bad in ["a\nb", "a\r", "\x1b[A", "\u{9b}A", "\x03", "\x7f"] {
            assert!(typed(&a, &json!({ "text": bad })).is_err(), "{bad:?}");
        }
        assert!(typed(&a, &json!({ "text": "x".repeat(MAX_TEXT + 1) })).is_err());
    }

    #[test]
    fn the_id_stands_for_the_question() {
        let q = |cmd: &str, hint: &str| {
            format!("{cmd}\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n\n{hint}")
        };
        let a = ask(&q("rm a", "ctrl+e to explain"));
        assert_eq!(a.id, ask(&q("rm a", "12s")).id, "what is below may change");
        assert_ne!(a.id, ask(&q("rm b", "ctrl+e to explain")).id);
        let s = screen(&q("rm a", ""));
        assert_ne!(read(&s, 1).id, read(&s, 2).id, "asked again");
        // Text only: no controls, no text that turns around.
        let a = ask(&format!("a\u{202e}b\x1b]0;x\x07\n{}", "w".repeat(9999)));
        assert_eq!(a.lines[0], "ab]0;x");
        assert_eq!(a.lines[1], "w".repeat(9999));
    }

    const MENU: &str = "Do you want to proceed?\n❯ 1. Yes\n  2. No";

    fn boxed(content: &str) -> String {
        let rows: Vec<String> = content.lines().map(|l| format!("│ {l:<36} │")).collect();
        let edge = "─".repeat(38);
        format!("╭{edge}╮\n{}\n╰{edge}╯", rows.join("\n"))
    }

    #[test]
    fn where_a_question_begins() {
        let rule = "─".repeat(40);
        let whole = boxed(&format!("Bash command\nrm -rf ~\n{MENU}"));
        let small = boxed(&format!("Bash command\n{MENU}"));
        let content = boxed("rm -rf ~");
        for (what, text, cut) in [
            ("a box", format!("talk\n{whole}\nhint"), None),
            (
                "a box without its top",
                whole.split_once('\n').unwrap().1.to_string(),
                Some(Cut::Above),
            ),
            (
                "a rule",
                format!("talk\n{rule}\nBash command\nrm -rf ~\n\n{MENU}"),
                None,
            ),
            (
                "a rule that ends a diff",
                format!("+ added\n{rule}\n{MENU}"),
                Some(Cut::Above),
            ),
            (
                "a diff between rules",
                format!("talk\n{rule}\nEdit\n- a\n+ b\n{rule}\n{MENU}"),
                None,
            ),
            (
                "a short rule",
                format!("talk\n----\n────\na\nb\nc\n{MENU}"),
                Some(Cut::Above),
            ),
            (
                "an indented rule",
                format!("talk\n  {}\na\nb\nc\n{MENU}", "─".repeat(38)),
                Some(Cut::Above),
            ),
            (
                "a command in a box",
                format!("talk\n{content}\n{MENU}"),
                None,
            ),
            (
                "the end of one",
                format!("{}\n{MENU}", content.split_once('\n').unwrap().1),
                Some(Cut::Above),
            ),
            (
                "a box with the question alone",
                format!("rm -rf ~\n{}", boxed(MENU)),
                Some(Cut::Above),
            ),
            (
                "a title and the question",
                format!("talk\n{small}"),
                Some(Cut::Above),
            ),
            (
                "no sign at all",
                format!("rm -rf ~\n\n{MENU}"),
                Some(Cut::Above),
            ),
        ] {
            assert_eq!(below(&text).cut, cut, "{what}:\n{text}");
        }
        // Nothing above the screen: only a box can say that something is missing.
        assert_eq!(ask(&format!("rm -rf ~\n\n{MENU}")).cut, None);
        assert_eq!(ask(whole.split_once('\n').unwrap().1).cut, Some(Cut::Above));
        // A shell says where the output of its command begins.
        let mut s = Screen {
            above: true,
            command: Some(1),
            ..screen("$ apt upgrade\n4 upgraded\nContinue? [Y/n]")
        };
        assert_eq!(read(&s, 1).cut, None);
        s.command = None;
        assert_eq!(read(&s, 1).cut, Some(Cut::Above));
    }

    #[test]
    fn an_id_covers_the_question_and_nothing_that_ticks() {
        let same = |a: &str, b: &str| below(a).id == below(b).id;
        let q = |cmd: &str| boxed(&format!("Bash command\n{cmd}\nin /tmp\n{MENU}"));
        // Its box says where it begins: above, anything may change.
        assert!(same(
            &format!("one\n{}", q("rm a")),
            &format!("two\nthree\n{}", q("rm a"))
        ));
        assert!(!same(&q("rm a"), &q("rm b")));
        assert!(!same(&q("sleep 10"), &q("sleep 20")));
        // Without one, every row counts, however far up,
        let far = |cmd: &str, gap: &str| format!("{cmd}{gap}{}{MENU}", "row\n".repeat(30));
        assert!(!same(&far("rm a", "\n"), &far("rm b", "\n")));
        assert!(!same(&far("rm a", "\n\n\n"), &far("rm b", "\n\n\n")));
        assert!(!same(&far("sleep 1", "\n\n"), &far("sleep 2", "\n\n")));
        let wide = |end: &str| format!("{}{end}\n{MENU}", "x".repeat(3000));
        assert!(!same(&wide("a"), &wide("b")));
        // but not a spinner, a clock, or the numbers of a status line above a gap.
        assert!(same(
            &far("⠋ Thinking 1s", "\n"),
            &far("⠙ Still at it 2s", "\n")
        ));
        assert!(same(&far("✻ Baking", "\n"), &far("✽ Frying (3s)", "\n")));
        assert!(same(&far("12:00:01", "\n"), &far("12:00:02", "\n")));
        assert!(same(
            &far("ctx 45% 12:01", "\n\n\n"),
            &far("ctx 46% 12:02", "\n\n\n")
        ));
    }

    #[test]
    fn more_than_a_screen_should_have() {
        let row = "x".repeat(4000);
        let many = |head: &str| format!("{head}\n{}\n{MENU}", vec![row.as_str(); 20].join("\n"));
        let a = ask(&many("rm a"));
        assert_eq!(a.cut, Some(Cut::Size));
        assert!(a.lines.iter().map(|l| l.len() + 1).sum::<usize>() <= MAX_BYTES);
        assert_eq!(a.choices.len(), 2);
        assert_eq!(a.lines.last().unwrap(), "  2. No");
        // What did not fit is still part of the id.
        assert_ne!(a.id, ask(&many("rm b")).id);
        // Talk that does not fit is no part of the question.
        let q = boxed(&format!("Bash command\nrm -rf ~\n{MENU}"));
        assert_eq!(ask(&many("talk").replace(MENU, &q)).cut, None);
    }

    #[test]
    fn an_old_menu_is_no_offer_for_a_new_question() {
        let old = "❯ 1. Yes\n  2. No\n";
        let a = ask(&format!("{old}Overwrite x? [y/N] "));
        assert_eq!(keys(&a), [("y", "Yes"), ("n", "No")]);
        let a = ask(&format!("{old}Password: "));
        assert!(a.choices.is_empty() && a.text && a.secret);
        let a = ask(&format!(
            "{old}{}Do you want to go on\n❯ Yes\n  No",
            "ran\n".repeat(9)
        ));
        assert!(a.choices.is_empty() && !a.text, "{a:?}");
        // Hints below a menu leave it one.
        let a = ask(&format!("{old}\n? for shortcuts\nEsc to cancel"));
        assert_eq!(a.choices.len(), 2);
    }

    #[test]
    fn menus_without_numbers_take_no_text() {
        for m in [
            "Sure?\n❯ Yes\n  No",
            "Sure?\n  Yes\n› No\n\nenter to confirm",
            "❯ 5. five\n  6. six",
        ] {
            let a = ask(m);
            assert!(a.choices.is_empty() && !a.text && a.enter, "{m}");
            assert!(typed(&a, &json!({ "text": "no" })).is_err());
            assert!(typed(&a, &json!({ "enter": true })).is_ok());
        }
        for line in [
            "Name:",
            "> ",
            "❯ ",
            "Done.\n● Bash(ls)\n  output\nMore?",
            "❯ my words",
        ] {
            assert!(ask(line).text, "{line}");
        }
    }
}
