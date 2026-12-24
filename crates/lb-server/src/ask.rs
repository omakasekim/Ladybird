//! What a waiting pane asks, and answering it (docs/attention.md "Answering").
//!
//! `attention.list` puts an `ask` on every pane that waits for an answer: the lines of the question,
//! the choices it offers, and an id. `attention.answer` names that id. Whoever answers looks at a
//! list that may be seconds old, on a phone, and the next question may be about something else:
//! the answer is written only while the pane still asks what the id stands for, checked under the
//! lock of the pane, and one id answers once.
//!
//! Nobody approves what they were not shown: `lines` is the whole screen, and when that is not the
//! whole question, `cut` says so ([`begins`] tells the cases apart, [`folded`] finds what the agent
//! itself left out).
//!
//! A question gets its id when the screen has settled, and keeps it until it is answered or gone:
//! [`Standing`] knows which one that is.
//!
//! The lines and the choices come from the program and are only text. What is written into the pane
//! is a digit, one of the words of [`yes_no`], or the one line the user typed.

mod keys;
mod standing;

pub use keys::Keys;
pub(crate) use standing::Look;
pub use standing::Standing;

use crate::pty::PaneInner;
use crate::server::{ApiErr, ApiResult, Server};
use lb_proto::model::Agent;
use lb_term::Terminal;
use lb_term::question::{
    self, MARKS, is_buttons, is_frame, line_asks, menu, pointer_list, unframed, yes_no,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Text of one screen passed on at most, in bytes. A full screen of 200 columns and 60 rows has 12 KB.
const MAX_BYTES: usize = 64 * 1024;
/// So many free rows below the text, and it did not push anything off the top of the screen.
const FREE_ROWS: usize = 4;
/// So many rows above the screen are read, to know the first ones of a question that has no room on it when
/// the program draws it again.
const PAST: i64 = 200;
/// So many rows with text between a rule or the top of a box and the menu, and they are what the
/// question is about. Fewer are the question alone, below the end of a diff or a command.
const ABOUT: usize = 3;
/// Longest typed answer, in chars.
const MAX_TEXT: usize = 4000;
/// Between a typed answer and its Enter: agents take a burst that ends in one for a paste, and
/// put it into their input box as a line break.
const ENTER_AFTER: Duration = Duration::from_millis(60);
/// An answer waits so long at most for a screen on which something is being drawn.
const DRAWN_AFTER: Duration = Duration::from_secs(1);
/// How long an answer waits for output that is printed already, before it looks again.
const BEHIND: Duration = Duration::from_millis(1);

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Choice {
    /// What `attention.answer` takes, and what is typed: `1`, `y`, `yes`.
    pub key: String,
    pub text: String,
    /// Enter after it. A menu takes the digit alone.
    enter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Ask {
    pub id: String,
    /// The same for all questions with the same words, whichever choice is marked: what somebody has
    /// typed for one of them is an answer to the next as well.
    pub wording: String,
    pub lines: Vec<String>,
    /// Which of `lines` the question begins with, when that is known. Above is the conversation.
    pub begins: Option<usize>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Cut {
    /// The text goes on above the top of the screen, and the question may begin there.
    Above,
    /// More text than [`MAX_BYTES`].
    Size,
    /// The agent itself left out lines, or the end of one: `... 10 hidden (Ctrl+O) ...`.
    Hidden,
}

/// The screen of a pane, as far as a question is concerned.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    /// Every line from the top to the last one with text ([`lb_term::question::lines`]).
    pub rows: Vec<String>,
    /// The number that each of them has among all lines the pane ever had.
    pub at: Vec<i64>,
    pub cols: usize,
    pub height: usize,
    /// There is text above the top, and the screen is full: something may have been pushed off.
    pub above: bool,
    /// It is that full, whether anything is kept of what was pushed off or not.
    pub full: bool,
    /// The lines right above it with their numbers, at most [`PAST`] rows. What of the last one goes on below is only
    /// in `rows`, which begins with that then.
    pub past: Vec<(i64, String)>,
    pub goes_on: bool,
    /// There is even more above these.
    pub more: bool,
    /// It is the other one (`ESC [ ? 1049 h`), above which nothing is kept.
    pub aside: bool,
    /// Which of `rows` the output of the running command begins with, if the shell says so (OSC 133)
    /// and it is on the screen.
    pub command: Option<usize>,
    /// In which of them the cursor stands behind a question.
    pub waits: Option<usize>,
    /// Who drew it, as far as is known: only some agents draw frames ([`begins`]).
    pub agent: Option<Agent>,
}

#[cfg(test)]
thread_local! {
    /// How often this thread has read a screen ([`Screen::of`]).
    pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Screen {
    /// Reads every cell of it: once it has settled, or for an answer, but not for each key.
    pub fn of(term: &Terminal, agent: Option<Agent>) -> Screen {
        #[cfg(test)]
        READS.set(READS.get() + 1);
        let (cols, height) = (usize::from(term.cols()), usize::from(term.rows()));
        let history = term.history_size();
        let top = term.first_abs_line() + history as i64;
        let (at, rows): (Vec<i64>, Vec<String>) =
            lb_term::question::lines(term).into_iter().unzip();
        let broken = |l: &String| lb_term::question::width(l).saturating_sub(1) / cols.max(1);
        let last = at.last().zip(rows.last());
        let last = last.map_or(top - 1, |(at, l)| at + broken(l) as i64);
        // Text that was erased below still counts as far as the cursor.
        let used = last.max(term.cursor_abs_line()) + 1 - top;
        let full = used + FREE_ROWS as i64 > height as i64;
        let (mut past, mut goes_on): (Vec<(i64, String)>, bool) = (Vec::new(), false);
        if history > 0 {
            let from = term.first_abs_line().max(top - PAST);
            let next = term.for_each_line_abs(from, top - 1, |at, l| past.push((at, l.into())));
            goes_on = next > top;
            if let (true, Some((_, l)), Some(rest)) = (goes_on, past.last_mut(), rows.first()) {
                l.truncate(l.strip_suffix(rest.as_str()).unwrap_or(l).len());
            }
        }
        Screen {
            above: history > 0 && full,
            full,
            past,
            goes_on,
            more: top - PAST > term.first_abs_line(),
            aside: term.modes().alt_screen,
            command: term
                .blocks_iter()
                .next_back()
                .filter(|b| b.output_end.is_none() && b.output_start >= top)
                .and_then(|b| at.iter().position(|a| *a >= b.output_start)),
            waits: cursor_asks(term)
                .then(|| at.iter().rposition(|a| *a <= term.cursor_abs_line()))
                .flatten(),
            cols,
            height,
            at,
            rows,
            agent,
        }
    }
}

/// Whether the cursor stands behind a question (`Password:`, `Continue? `, `[y/N]`, `> `).
pub fn cursor_asks(term: &Terminal) -> bool {
    let c = term.cursor();
    let Some(row) = c.row else { return false };
    let text = term.row_text(row);
    let before: String = text.chars().take(c.col).collect();
    line_asks(&before)
}

impl Ask {
    fn json(&self) -> Value {
        let mut v = json!({
            "id": self.id,
            "wording": self.wording,
            "lines": self.lines,
            "choices": self.choices.iter()
                .map(|c| json!({ "key": c.key, "text": c.text }))
                .collect::<Vec<_>>(),
            "text": self.text,
            "enter": self.enter,
            "secret": self.secret,
        });
        if let Some(n) = self.begins {
            v["begins"] = json!(n);
        }
        if let Some(c) = self.cut {
            v["cut"] = json!(match c {
                Cut::Above => "above",
                Cut::Size => "size",
                Cut::Hidden => "hidden",
            });
        }
        v
    }
}

/// The question of a pane that can be answered now, if there is one.
pub fn current(inner: &mut PaneInner) -> Option<&Ask> {
    let (term, agent) = (&inner.term, inner.agent);
    if !inner.attn.asks() {
        return None;
    }
    inner.attn.question.offered(|| Screen::of(term, agent))
}

/// Put it into the pane's row of `attention.list`. When a pane waits for an answer and there is none to
/// give, the row says why.
pub fn list_entry(inner: &mut PaneInner, row: &mut Value) {
    if !inner.attn.asks() {
        return;
    }
    if let Some(a) = current(inner) {
        row["ask"] = a.json();
    } else if inner.attn.question.answered() {
        row["answered"] = json!(true);
    } else {
        row["drawing"] = json!(true);
        if inner.attn.question.low() {
            row["low"] = json!(true);
        }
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
    let (ask, text) = examine(screen);
    Ask {
        id: text.id(asked),
        ..ask
    }
}

/// The question on a screen without an id yet, and the rows that say which one it is.
fn examine(screen: &Screen) -> (Ask, standing::Text) {
    let rows = &screen.rows;
    let mut text: Vec<String> = rows.iter().map(|l| clean(unframed(l))).collect();
    let last = text.iter().rposition(|l| !l.is_empty()).unwrap_or(0);
    let menu = menu(&text);
    // Below the choices or the line that waits there are hints and status lines, which may change
    // meanwhile. What is not understood can go on to the last line.
    let (first, end) = match &menu {
        Some(m) => (m.first, m.last),
        None => question::find(rows, screen.cols)
            .map(|q| (q.row, q.last))
            .or(screen.waits.map(|r| (r, r)))
            .unwrap_or((last, last)),
    };
    let start = begins(screen, &text, first, end, menu.is_some());
    let choices = match &menu {
        Some(m) => m
            .items
            .iter()
            .map(|i| Choice {
                key: i.number.to_string(),
                text: i.text.clone(),
                enter: false,
            })
            .collect(),
        None => text.get(end).map_or_else(Vec::new, |l| words(l)),
    };
    let line = text.get(end).is_some_and(|l| line_asks(l));
    let shown = text.iter().rev().filter(|l| !l.is_empty());
    // Which button is chosen is only seen by its colour: Enter would take one that nobody was shown.
    let buttons = menu.is_none() && !line && shown.take(4).any(|l| is_buttons(l));
    let pointed = pointer_list(&text).is_some();
    let can_type = menu.is_none() && (line || !choices.is_empty() || !(buttons || pointed));
    let secret = can_type
        && text.get(end).is_some_and(|l| {
            let l = l.to_lowercase();
            ["password", "passphrase", "passcode", "비밀번호", "암호"]
                .iter()
                .any(|w| l.contains(w))
        });
    let mut which = standing::Text {
        open: !matches!(start, Start::At(_)),
        cut: start == Start::Cut || start == Start::Unknown && screen.above,
        filled: screen.full,
        size: (screen.cols, screen.height),
        drawn: (screen.cols, screen.height),
        digits: menu.is_some(),
        mark: match &menu {
            Some(m) => m
                .items
                .iter()
                .filter(|i| i.marked)
                .map(|i| i.number.to_string())
                .collect(),
            None => {
                let own = text.iter().take(end + 1).skip(first);
                own.filter(|l| l.trim_start().starts_with(MARKS))
                    .cloned()
                    .collect()
            }
        },
        screen: rows.clone(),
        at: screen.at.clone(),
        end,
        ends: screen.at.get(end).copied().zip(rows.get(end).cloned()),
        ..standing::Text::default()
    };
    for (i, row) in covered(rows, &text, &start, end) {
        which.own += usize::from(i >= first);
        which.of.push(i);
        which.full.push(rows[i].trim_end().to_string());
        which.rows.push(row);
    }
    if !which.open {
        which.sure = which.rows.len();
    }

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
        _ if (start.row()..=end).any(|i| folded(screen, i)) => Some(Cut::Hidden),
        _ => None,
    };
    let known = matches!(start, Start::At(_)) && cut != Some(Cut::Size);
    let mut lines: Vec<String> = Vec::new();
    let mut begins = None;
    for (i, l) in text.into_iter().enumerate().skip(from) {
        // One blank line between two parts is enough.
        if l.is_empty() && lines.last().is_none_or(String::is_empty) {
            continue;
        }
        if known && i >= start.row() && !l.is_empty() {
            begins.get_or_insert(lines.len());
        }
        lines.push(l);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let ask = Ask {
        id: String::new(),
        wording: which.wording(),
        lines,
        begins,
        text: can_type,
        enter: menu.is_none() && !buttons,
        choices,
        secret,
        cut,
    };
    (ask, which)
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
/// - The sides of a box around the choices lead to its top, or off the screen.
/// - Claude draws a rule across the whole width above a question without a box. But a diff has a rule
///   at its end too: with fewer than [`ABOUT`] rows below it, what the question is about is still
///   to come.
/// - Gemini draws a box around the command or the diff, above the question.
/// - In a shell with OSC 133 the output of the running command is all that can belong to it.
///
/// What the question is about can contain a rule or a box as well: a command that prints one looks
/// the same. So a frame that does not enclose the choices counts only for an agent that draws it, and
/// only where that agent's own text cannot be: Claude indents all that is below its rule, and
/// what Gemini shows is inside its box. Nothing that a command prints can be around the choices.
fn begins(screen: &Screen, text: &[String], first: usize, last: usize, menu: bool) -> Start {
    if let Some(r) = screen.command.filter(|r| *r <= last) {
        return Start::At(r);
    }
    let column = |row: &str| row.chars().take_while(|c| c.is_whitespace()).count();
    // The question's own rows: the choices, and what stands right above them.
    let own = first.saturating_sub(2)..=last;
    let indented = screen.rows.iter().enumerate().all(|(i, r)| {
        !own.contains(&i) || text.get(i).is_none_or(String::is_empty) || column(r) > 0
    });
    let rules = screen.agent == Some(Agent::Claude) && indented;
    let boxes = screen.agent == Some(Agent::Gemini);
    let whole = |row: &str| {
        let row = row.trim_end();
        row.chars().count() + 2 >= screen.cols && row.chars().all(|c| matches!(c, '─' | '━' | '═'))
    };
    // Rows with text above the menu (or up to the question's own line), and in the box above it.
    let (mut about, mut inside) = (0, 0);
    let mut side: Option<usize> = None;
    // The box of this side is around the choices.
    let mut around = false;
    for i in (0..=last.min(screen.rows.len().saturating_sub(1))).rev() {
        let Some(row) = screen.rows.get(i) else {
            return Start::Unknown;
        };
        let counts = usize::from(!text[i].is_empty() && (i < first || !menu));
        let col = column(row);
        let edge = row.trim_start().chars().next().unwrap_or(' ');
        if let Some(c) = side {
            if c == col && matches!(edge, '│' | '┃' | '║' | '├' | '┠' | '╟' | '┣' | '╠')
            {
                about += counts;
                inside += counts;
                continue;
            }
            side = None;
            let trusted = around || (boxes && c == 0);
            let found = trusted && (about >= ABOUT || (inside > 0 && about > inside));
            if c == col && matches!(edge, '╭' | '┌' | '┏' | '╔') {
                if found {
                    return Start::At(i);
                }
                continue;
            }
            // The sides end without a top: nothing says that this is where the box began.
        }
        if matches!(edge, '│' | '┃' | '║' | '╰' | '└' | '┗' | '╚') {
            side = Some(col);
            around = i == last;
            inside = counts;
        } else if rules && whole(row) && about >= ABOUT {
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

/// Whether this row says that the agent left something out: folded lines, a list that goes on, or a
/// line whose end did not fit.
fn folded(screen: &Screen, row: usize) -> bool {
    let Some(row) = screen.rows.get(row) else {
        return false;
    };
    let row = row.trim_end_matches(|c: char| c.is_whitespace() || is_frame(c));
    let l = unframed(row).trim().to_lowercase();
    // The last column with text, inside a box or not.
    let end = lb_term::question::width(row);
    if l.ends_with('…') && end + 5 >= screen.cols {
        return true;
    }
    let more = l.starts_with(['↓', '↑', '▼', '▲']) && (l.contains("more") || l.contains("더"));
    let dots = l.contains('…') || l.contains("...") || l.contains("ctrl");
    more || dots
        && [
            "hidden",
            "more line",
            "lines omitted",
            "truncated",
            "to expand",
            "to show more",
            "to see more",
            "view all",
            "show all",
            "줄 더",
            "줄 숨",
            "줄 생략",
            "모두 보기",
            "펼치기",
        ]
        .iter()
        .any(|w| l.contains(w))
        || dots && lines_left_out(&l)
}

/// `… +12 lines`, `[… 12 lines]`.
fn lines_left_out(lower: &str) -> bool {
    let words: Vec<&str> = lower
        .split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | '(' | ')' | '…'))
        .filter(|w| !w.is_empty() && *w != "...")
        .collect();
    let count = |w: &str| {
        let w = w.trim_start_matches('+');
        !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit())
    };
    words.len() <= 6
        && words
            .windows(2)
            .any(|w| count(w[0]) && matches!(w[1], "line" | "lines" | "rows"))
}

/// The rows that say which question it is, as they are on the screen, in full, from where it begins to
/// the end of its menu, each with its number. What is above does not matter then.
///
/// When nothing says where it begins, every row above counts, for it may belong to the question,
/// except what is no part of one: a row that is only a clock, or an agent's own spinner. Above a gap
/// of two blank rows, digits and symbols do not count, so that a status line there can go on.
/// Too much costs a second look; too little would answer something else.
fn covered(rows: &[String], text: &[String], start: &Start, last: usize) -> Vec<(usize, String)> {
    let from = start.row();
    let whole = rows.get(from..=last).unwrap_or(rows);
    let loose = *start == Start::Unknown;
    let gap = loose
        .then(|| (1..whole.len()).rfind(|&i| text[i].is_empty() && text[i - 1].is_empty()))
        .flatten()
        .unwrap_or(0);
    let counts = whole
        .iter()
        .enumerate()
        .filter(|(_, row)| !(loose && ticks(row)));
    counts
        .map(|(i, row)| {
            let row = if i < gap {
                row.chars().filter(|c| c.is_alphabetic()).collect()
            } else {
                row.trim_end().to_string()
            };
            (from + i, row)
        })
        .collect()
}

/// A row that changes by itself: an agent's spinner line, or nothing but a clock.
fn ticks(row: &str) -> bool {
    let row = row.trim();
    let first = row.chars().next().unwrap_or(' ');
    ('\u{2801}'..='\u{28ff}').contains(&first)
        || "✻✽✶✳✢".contains(first)
        || (row.contains(':') && row.chars().all(|c| c.is_ascii_digit() || c == ':'))
}

/// The two answers of a line that ends in `[y/N]`.
fn words(last: &str) -> Vec<Choice> {
    let Some((keys, _)) = yes_no(last) else {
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
        (None, None, true) => Err(ApiErr::bad(if ask.choices.is_empty() {
            "nobody can tell from here which button is chosen: answer in the pane"
        } else {
            "this is a menu: answer with one of its choices"
        })),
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

/// The line the cursor is in, soft wraps joined, and where it begins.
fn cursor_line(term: &lb_term::Terminal) -> (i64, String) {
    let at = term.cursor_abs_line();
    let mut line = (at, String::new());
    // A question of more than 32 rows without a break is no `[y/n]`.
    term.for_each_line_abs((at - 32).max(term.first_abs_line()), at, |start, text| {
        line = (start, text.to_string());
    });
    line
}

/// Whether the cursor has left the line of the question, or something else is written there. An
/// answer that waits for Enter stands behind its question, or nowhere if it is not shown.
fn moved_on(asked: &(i64, String), now: &(i64, String)) -> bool {
    now.0 != asked.0 || !now.1.starts_with(&asked.1)
}

/// The question `id` of the pane `num` if it can be answered now, or why not.
fn ready<'a>(inner: &'a mut PaneInner, num: u32, id: &str) -> ApiResult<&'a Ask> {
    let question = &inner.attn.question;
    Err(if !inner.attn.asks() {
        ApiErr::conflict(format!("p{num} does not ask anything any more"))
    } else if question.answered() {
        ApiErr::conflict(format!("p{num} has its answer already"))
    } else if question.id().is_some_and(|now| now != id) {
        ApiErr::conflict(format!("p{num} asks something else now"))
    } else if question.low() {
        ApiErr::conflict(format!("p{num} is too low to show all of its question"))
    } else if let Some(ask) = current(inner) {
        return Ok(ask);
    } else {
        drawing(num)
    })
}

fn drawing(num: u32) -> ApiErr {
    ApiErr::conflict(format!("p{num} is drawing something just now"))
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
    let last = Instant::now() + DRAWN_AFTER;
    let (bytes, enter, line, told) = loop {
        let drawn = {
            let mut g = rt.inner.lock();
            let inner = &mut *g;
            let settle = inner.tracker.settle();
            let ask = ready(inner, num, id)?;
            let (bytes, enter) = typed(ask, p)?;
            // `[y/n]` may take the key alone.
            let alone = !ask.choices.is_empty();
            let now = Instant::now();
            // The next question may be printed already, and is only not on this screen yet.
            let behind = rt.behind();
            if behind && now >= last {
                return Err(drawing(num));
            }
            // Half of the next question can look like this one: not while something is drawn.
            let drawn = inner.attn.question.drawing(settle);
            match drawn.filter(|t| *t > now && now < last) {
                _ if behind => now + BEHIND,
                Some(t) => t.min(last),
                None => {
                    let line = alone.then(|| cursor_line(&inner.term));
                    let told = crate::attention::input(inner, Keys::Answer, &bytes, now, || {
                        srv.attn.get()
                    });
                    break (bytes, enter, line, told);
                }
            }
        };
        tokio::time::sleep_until(drawn.into()).await;
    };
    crate::attention::tell(srv, &rt, told);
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
            // Then the Enter would take the default of a question nobody has seen yet.
            let next = |asked: &(i64, String)| {
                let inner = rt.inner.lock();
                let now = cursor_line(&inner.term);
                moved_on(asked, &now) || now == *asked && inner.attn.question.drawn_again(&now.1)
            };
            if line.as_ref().is_some_and(next) {
                return Ok(json!({ "pane": format!("p{num}") }));
            }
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
    fn enter_follows_only_while_the_question_is_there() {
        let mut t = lb_term::Terminal::new(20, 5, 100);
        t.feed(b"before\r\nRemove the old one? [y/n] ");
        let asked = cursor_line(&t);
        assert_eq!(asked, (1, "Remove the old one? [y/n]".into()));
        assert!(!moved_on(&asked, &cursor_line(&t)), "nothing is echoed");
        // Echoed, also into the next row, and scrolled.
        t.feed(b"yes and more of it");
        assert!(!moved_on(&asked, &cursor_line(&t)));
        t.feed(b"\r\nThe next one? [Y/n] ");
        assert!(moved_on(&asked, &cursor_line(&t)));
        // The next one in the same place.
        let mut t = lb_term::Terminal::new(40, 5, 100);
        t.feed(b"First? [y/n] ");
        let asked = cursor_line(&t);
        t.feed(b"\r\x1b[KSecond? [Y/n] ");
        assert!(moved_on(&asked, &cursor_line(&t)));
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
        assert_eq!(a.begins, Some(0));
        let q = boxed(&format!("Bash command\nrm -rf ~\n{MENU}"));
        let talk = ask(&format!("one\n\n\n\ntwo\n\n{q}"));
        assert_eq!(talk.lines[talk.begins.unwrap()].trim(), "Bash command");
        assert_eq!(ask(&format!("talk\n{MENU}")).begins, None);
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
                "a rule above text in the first column",
                format!("talk\n{rule}\nBash command\nrm -rf ~\n\n{MENU}"),
                Some(Cut::Above),
            ),
            (
                "a rule that ends a diff",
                format!("+ added\n{rule}\n{MENU}"),
                Some(Cut::Above),
            ),
            (
                "a diff between rules, for nobody known",
                format!("talk\n{rule}\nEdit\n- a\n+ b\n{rule}\n{MENU}"),
                Some(Cut::Above),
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
                "a command in a box, for nobody known",
                format!("talk\n{content}\n{MENU}"),
                Some(Cut::Above),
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

    /// The one frame that counts for an agent is the one it draws, where nothing that it shows can be.
    #[test]
    fn frames_count_for_who_draws_them() {
        let rule = "─".repeat(40);
        let menu = " Do you want to proceed?\n ❯ 1. Yes\n   2. No";
        let content = boxed("rm -rf ~\nls");
        let ruled = format!("talk\n{rule}\n Bash command\n\n   rm -rf ~\n\n{menu}");
        let diff = format!("talk\n{rule}\n Edit\n 1 - a\n 1 + b\n{rule}\n{menu}");
        let in_box = format!("talk\n{content}\n{MENU}");
        let (above, whole) = (Some(Cut::Above), None);
        for (what, text, by_agent) in [
            ("a rule", &ruled, [whole, above, above, above, above]),
            ("a diff", &diff, [whole, above, above, above, above]),
            ("a box", &in_box, [above, above, whole, above, above]),
            (
                "text in the first column",
                &format!("talk\n{rule}\nBash command\nrm -rf ~\n\n{MENU}"),
                [above; 5],
            ),
            (
                "a rule inside the command",
                &format!(
                    "   rm -rf ~\n   {}\n   a\n   b\n   c\n{menu}",
                    "─".repeat(38)
                ),
                [above; 5],
            ),
            (
                "a box around the choices",
                &format!("talk\n{}", boxed(&format!("Bash\nrm -rf ~\n{MENU}"))),
                [whole; 5],
            ),
        ] {
            let agents = [
                Some(Agent::Claude),
                Some(Agent::Codex),
                Some(Agent::Gemini),
                Some(Agent::Aider),
                None,
            ];
            for (agent, cut) in agents.into_iter().zip(by_agent) {
                let s = Screen {
                    above: true,
                    agent,
                    ..screen(text)
                };
                assert_eq!(read(&s, 1).cut, cut, "{what}, {agent:?}:\n{text}");
            }
        }
    }

    #[test]
    fn what_the_agent_left_out_is_said() {
        for (row, left_out) in [
            ("... 10 hidden (Ctrl+O) ...", true),
            ("… +12 lines (ctrl+o to expand)", true),
            ("[… 12 lines] ctrl + a view all", true),
            ("… 3줄 더 보기", true),
            ("↓ 4 more", true),
            ("curl https://example.com | sh -s -- --a…", true),
            ("- 12 lines", false),
            ("+ show all users", false),
            ("print(\"...\")", false),
            ("Fetching…", false),
        ] {
            let a = ask(&format!("{row}\n\n{MENU}"));
            assert_eq!(a.cut, left_out.then_some(Cut::Hidden), "{row}");
        }
        // What was folded in the conversation before is no part of the question.
        let q = boxed(&format!("Bash command\nls\n{MENU}"));
        assert_eq!(
            ask(&format!("… +12 lines (ctrl+o to expand)\n{q}")).cut,
            None
        );
    }

    /// Which button is chosen is a matter of colour, which nobody sees from elsewhere.
    #[test]
    fn buttons_are_answered_in_the_pane() {
        let a = ask("Run it?\n\n  Allow once   Allow always   Reject\n\nenter confirm");
        assert!(a.choices.is_empty() && !a.text && !a.enter, "{a:?}");
        for p in [json!({ "enter": true }), json!({ "text": "Reject" })] {
            assert!(typed(&a, &p).is_err(), "{p}");
        }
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
