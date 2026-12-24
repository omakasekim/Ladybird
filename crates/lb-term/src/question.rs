//! Is there a question on the screen, and what does it look like?
//!
//! Coding agents ask in a few forms: a numbered menu, a list with a pointer, buttons in a row, a field
//! to type in, or a line that ends in `[y/n]`. What tells a question from talk about one is where it
//! is and what is around it, not its words: it is the last thing on the screen except for hints, a
//! menu has a marked row, and an input box below it means that the agent waits for its next task.
//!
//! The status tracker asks [`find`] once output has settled. The server reads the choices off the same
//! [`Menu`] when somebody answers from elsewhere, so both mean the same thing by a menu.

use crate::Terminal;
use unicode_width::UnicodeWidthStr;

/// Rows of hints below a menu at most. With more, it is an old one that the program left behind.
const HINTS: usize = 6;
/// Rows below a question that are no hints: a status line, or a clock.
const STRAY: usize = 2;
/// So many rows with text above the choices are looked through for the question itself.
const LOOK_UP: usize = 14;
/// Longest question passed on, in chars.
const MAX_QUESTION: usize = 120;

/// Hints of a dialog that takes an answer (lowercase).
const ANSWER_HINTS: &[&str] = &[
    "enter to select",
    "enter to submit",
    "enter to confirm",
    "enter to choose",
    "enter to accept",
    "enter to approve",
    "enter confirm",
    "enter select",
    "enter: select",
    "enter: confirm",
    "tab to amend",
    "enter로 선택",
    "enter로 확인",
    "enter: 선택",
    "enter: 확인",
    "enter 키로 선택",
    "enter를 눌러 확인",
    "엔터로 선택",
    "엔터로 확인",
];

/// Hints of any kind: a row with one says how to use the program, nothing else (lowercase).
const KEY_HINTS: &[&str] = &[
    "enter to ",
    "esc to ",
    "escape to ",
    "tab to ",
    "space to ",
    "press enter",
    "↑/↓",
    "↑↓",
    "←/→",
    "⇆",
    "ctrl+",
    "ctrl-",
    "shift+",
    "for shortcuts",
    "방향키",
    "enter로",
    "esc로",
    "엔터로",
    "enter:",
    "esc:",
];

/// Rows that only an idle input box has below it (lowercase).
const COMPOSER_HINTS: &[&str] = &["for shortcuts", "context left", "shift+tab to cycle"];

/// Rows that say the agent is busy (lowercase).
const BUSY: &[&str] = &["esc to interrupt", "esc to cancel", "ctrl+c to interrupt"];

/// Status lines that an agent prints after its answer (lowercase): Aider.
const AFTER_ANSWER: &[&str] = &["tokens: "];

/// How the questions of agents and tools begin that ask for leave to do something (lowercase).
const LEAVE: &[&str] = &[
    "do you want to ",
    "would you like to ",
    "allow command?",
    "allow execution",
    "apply this change",
    "실행할까요",
    "진행할까요",
    "계속할까요",
    "허용할까요",
    "적용할까요",
    "삭제할까요",
    "하시겠습니까",
    "하겠습니까",
];

const YES: &[&str] = &[
    "yes", "allow", "approve", "accept", "proceed", "예", "네", "허용", "승인", "수락",
];
const NO: &[&str] = &[
    "no", "reject", "deny", "decline", "cancel", "don't", "아니", "거부", "거절", "취소",
];

/// Marks of the chosen row in a menu.
pub const MARKS: [char; 9] = ['❯', '›', '>', '●', '○', '◉', '•', '▸', '▶'];
/// Marks that nobody uses in prose.
const POINTERS: [char; 5] = ['❯', '›', '▸', '▶', '◉'];

/// `❯ 2. No`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub marked: bool,
    pub number: u32,
    /// All of its rows, joined.
    pub text: String,
}

/// A numbered menu: items 1, 2, … in order, one of them marked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    /// Row of the first item, and the last row of the last one.
    pub first: usize,
    pub last: usize,
    pub items: Vec<Item>,
}

/// A question that waits for an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// What it asks, in one line; `None` when only its choices are on the screen.
    pub text: Option<String>,
    /// Rows where the choices, the field or the waiting line are, from the first to the last.
    pub row: usize,
    pub last: usize,
}

/// The lines on the screen from its top to the last one with text, as the program printed them, each
/// with the number of its first row ([`Terminal::cursor_abs_line`] counts the same way). Rows that are only
/// broken because the screen is too narrow are one line: nothing it says changes with the size.
///
/// ```
/// let mut t = lb_term::Terminal::new(10, 5, 100);
/// t.feed(b"Delete it?\r\n> 1. Yes, all of it\r\n");
/// let lines = lb_term::question::lines(&t);
/// assert_eq!(lines, [(0, "Delete it?".into()), (1, "> 1. Yes, all of it".into())]);
/// ```
pub fn lines(term: &Terminal) -> Vec<(i64, String)> {
    let top = term.first_abs_line() + term.history_size() as i64;
    let mut out = Vec::new();
    let end = top + i64::from(term.rows()) - 1;
    term.for_each_line_abs(top, end, |at, text| out.push((at, text.to_string())));
    let last = out.iter().rposition(|(_, l)| !l.trim().is_empty());
    out.truncate(last.map_or(0, |i| i + 1));
    out
}

pub fn is_frame(c: char) -> bool {
    ('\u{2500}'..='\u{257f}').contains(&c)
}

/// The line without the border of a box around it. Its indentation stays.
pub fn unframed(line: &str) -> &str {
    let line = line.trim_end_matches(|c: char| c.is_whitespace() || is_frame(c));
    let inner = line.trim_start_matches(|c: char| c.is_whitespace() || is_frame(c));
    match line[..line.len() - inner.len()].rfind(is_frame) {
        Some(i) => line[i..].trim_start_matches(is_frame),
        None => line,
    }
}

/// Columns that a row takes.
pub fn width(row: &str) -> usize {
    row.width()
}

/// A row that only separates: a rule, or the edge of a box.
fn is_rule(row: &str) -> bool {
    let row = row.trim();
    !row.is_empty() && row.chars().all(|c| is_frame(c) || c.is_whitespace()) && {
        // The sides of a box around an empty row are no separation.
        row.chars().any(|c| !matches!(c, '│' | '┃' | '║' | ' '))
    }
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}

fn has(lower: &str, words: &[&str]) -> bool {
    words.iter().any(|w| lower.contains(w))
}

fn starts(lower: &str, words: &[&str]) -> bool {
    words.iter().any(|w| lower.starts_with(w))
}

/// An item of a numbered menu without the rows that follow it, and the column of its number.
fn item(line: &str) -> Option<(Item, usize)> {
    let rest = line.trim_start();
    let marks = rest.trim_start_matches(MARKS);
    let marked = marks.len() != rest.len();
    let body = marks.trim_start();
    let col = line.chars().count() - body.chars().count();
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let (n, rest) = body.split_at(digits);
    let rest = rest.strip_prefix(['.', ')'])?;
    let text = rest.strip_prefix(' ')?.trim();
    if text.is_empty() {
        return None;
    }
    let item = Item {
        marked,
        number: n.parse().ok()?,
        text: text.to_string(),
    };
    Some((item, col))
}

/// The last numbered menu of `lines` (without frames, see [`unframed`]). A list in the agent's prose
/// has no marked row. A choice is all of its rows: nothing it says may be missing on a button.
pub fn menu(lines: &[String]) -> Option<Menu> {
    let mut items: Vec<(usize, Item, usize)> = Vec::new();
    for (i, l) in lines.iter().enumerate().rev() {
        match item(l) {
            Some((it, col))
                if items
                    .last()
                    .is_none_or(|(_, below, _)| it.number.checked_add(1) == Some(below.number)) =>
            {
                let first = it.number == 1;
                items.push((i, it, col));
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
    let whole = items.first().is_some_and(|(_, it, _)| it.number == 1);
    // One digit is one key press.
    if !whole || !items.iter().any(|(_, it, _)| it.marked) || !(2..=9).contains(&items.len()) {
        return None;
    }
    let first = items[0].0;
    let starts: Vec<usize> = items.iter().map(|(row, ..)| *row).collect();
    let mut last = 0;
    let mut out = Vec::new();
    for (k, (row, mut it, col)) in items.into_iter().enumerate() {
        let next = starts.get(k + 1).copied();
        let limit = next.unwrap_or(lines.len());
        let mut end = row + 1;
        while end < limit && !lines[end].is_empty() && indent(&lines[end]) > col {
            it.text.push(' ');
            it.text.push_str(lines[end].trim());
            end += 1;
        }
        // Something else between two items: they are not one menu.
        if next.is_some() && lines[end..limit].iter().any(|l| !l.is_empty()) {
            return None;
        }
        last = end - 1;
        out.push(it);
    }
    // An answered menu stays on the screen of a program that goes on to its next question.
    let below: Vec<&String> = lines[last + 1..].iter().filter(|l| !l.is_empty()).collect();
    if below.len() > HINTS || below.last().is_some_and(|l| line_asks(l)) {
        return None;
    }
    Some(Menu {
        first,
        last,
        items: out,
    })
}

/// A list without numbers, or one that is not understood: a marked row next to one that begins in the
/// same column, or radio buttons in one row. Letters do nothing there, and the Enter after them picks
/// what is marked. The first such row among the last twelve with text.
pub fn pointer_list(lines: &[String]) -> Option<usize> {
    let shown: Vec<(usize, &String)> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
        .collect();
    let tail = &shown[shown.len().saturating_sub(12)..];
    tail.iter().enumerate().find_map(|(i, (row, l))| {
        if l.contains('○') && (l.contains('●') || l.contains('◉')) {
            return Some(*row);
        }
        let rest = l.trim_start();
        let body = rest.trim_start_matches(POINTERS);
        if body.len() == rest.len() || body.trim().is_empty() {
            return None;
        }
        let col = l.chars().count() - body.trim_start().chars().count();
        let beside = |at: Option<&(usize, &String)>| at.is_some_and(|(_, l)| indent(l) == col);
        let above = i.checked_sub(1).and_then(|i| tail.get(i));
        if beside(above) {
            // The list begins with the first row of that column.
            let first = tail[..i].iter().rev().take_while(|(_, l)| indent(l) == col);
            return first.last().map(|(row, _)| *row);
        }
        beside(tail.get(i + 1)).then_some(*row)
    })
}

/// `Allow once   Allow always   Reject`: which one is chosen is only seen by its colour.
pub fn is_buttons(line: &str) -> bool {
    let lower = line.trim().to_lowercase();
    let parts: Vec<&str> = lower
        .split("  ")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let short = |p: &&&str| p.chars().count() <= 24;
    parts.len() >= 2
        && parts.iter().filter(short).any(|p| starts(p, YES))
        && parts.iter().filter(short).any(|p| starts(p, NO))
}

/// `[y/N]`, `(yes/no)`, `(Y)es/(N)o`, `(예/아니요)` in the line that a program waits in: the two
/// answers, and how long the question is, in bytes, without what was typed after it.
pub fn yes_no(line: &str) -> Option<([&'static str; 2], usize)> {
    const FORMS: &[(&str, [&str; 2])] = &[
        ("[yes/no", ["yes", "no"]),
        ("(yes/no", ["yes", "no"]),
        ("[y/n", ["y", "n"]),
        ("(y/n", ["y", "n"]),
        ("(y)es/(n)o", ["y", "n"]),
        ("[예/아니요", ["예", "아니요"]),
        ("(예/아니요", ["예", "아니요"]),
        ("[예/아니오", ["예", "아니오"]),
        ("(예/아니오", ["예", "아니오"]),
        ("[네/아니요", ["네", "아니요"]),
        ("(네/아니요", ["네", "아니요"]),
        ("[네/아니오", ["네", "아니오"]),
        ("(네/아니오", ["네", "아니오"]),
    ];
    // Only ASCII letters change case, so the places in both are the same.
    let lower = line.to_ascii_lowercase();
    let (at, form, keys) = FORMS
        .iter()
        .filter_map(|(f, k)| lower.rfind(f).map(|at| (at, *f, *k)))
        .max_by_key(|(at, ..)| *at)?;
    let mut end = at + form.len();
    // The rest of the brackets, more answers (`/(D)on't ask again`), and the default.
    let rest = &line[end..];
    let more = rest.trim_start_matches(|c: char| !matches!(c, ']' | ')' | '['));
    let opened = form.starts_with(['[', '(']) && !form.ends_with(")o");
    if opened {
        let close = rest.find([']', ')'])?;
        end += close + 1;
    } else if rest.starts_with('/') && more.starts_with(')') {
        end += rest.find('[').or_else(|| rest.find(':'))?;
    }
    loop {
        let rest = &line[end..];
        let skip = rest.len()
            - rest
                .trim_start_matches([' ', '?', ':', '>', ')', ']', '.'])
                .len();
        end += skip;
        let rest = &line[end..];
        match rest.strip_prefix('[').and_then(|r| r.find(']')) {
            Some(close) => end += close + 2,
            None => break,
        }
    }
    // What follows is an answer of one word at most; more is a sentence about such a question.
    let typed = line[end..].trim();
    let one = !typed.contains(char::is_whitespace) && !typed.contains(['"', '”', '`', '\'', '”']);
    one.then(|| (keys, line[..end].trim_end().len()))
}

/// Whether the text left of the cursor looks like a question waiting for an answer.
///
/// ```
/// use lb_term::question::line_asks;
/// assert!(line_asks("Password: "));
/// assert!(line_asks("Overwrite file? [y/N] "));
/// assert!(line_asks("Enter passphrase for key '/x/id_ed25519':"));
/// assert!(line_asks("계속하시겠습니까 (예/아니요) "));
/// assert!(!line_asks("Compiling foo v0.1.0"));
/// assert!(!line_asks(""));
/// ```
pub fn line_asks(before_cursor: &str) -> bool {
    let t = before_cursor.trim_end();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_lowercase();
    if has(&lower, &["password", "passphrase"]) {
        return true;
    }
    ends_asking(t)
        || t.ends_with([':', '：'])
        || t.ends_with([']', ')']) && (yes_no(t).is_some() || lower.contains("[y]"))
        || t.ends_with('>') && t.chars().count() <= 3
}

/// Whether a line ends like a question: `?`, or a Korean ending that asks, with or without one.
pub fn ends_asking(line: &str) -> bool {
    let line = line.trim_end();
    line.ends_with(['?', '？']) || {
        let bare = line.trim_end_matches(['.', ':', '：', ' ']);
        ["까요", "습니까", "ㅂ니까", "입니까", "십니까", "합니까"]
            .iter()
            .any(|e| bare.ends_with(e))
    }
}

/// The screen, prepared for looking at it.
struct View<'a> {
    rows: &'a [String],
    /// Without frames.
    text: Vec<String>,
    lower: Vec<String>,
    cols: usize,
    /// The last row with text.
    last: usize,
}

impl<'a> View<'a> {
    fn new(rows: &'a [String], cols: usize) -> Option<View<'a>> {
        let text: Vec<String> = rows.iter().map(|r| unframed(r).to_string()).collect();
        let last = text.iter().rposition(|l| !l.trim().is_empty())?;
        let lower = text.iter().map(|l| l.trim().to_lowercase()).collect();
        Some(View {
            rows,
            text,
            lower,
            cols,
            last,
        })
    }

    fn blank(&self, i: usize) -> bool {
        self.lower[i].is_empty()
    }

    /// Below `row` there is nothing but hints and a status line, and the agent does not work.
    fn nothing_below(&self, row: usize) -> bool {
        let mut stray = 0;
        for i in row + 1..=self.last {
            let l = &self.lower[i];
            if l.is_empty() {
                continue;
            }
            if has(l, ANSWER_HINTS) {
                return true;
            }
            if has(l, COMPOSER_HINTS) && !self.framed(row) || has(l, BUSY) && self.spins(i) {
                return false;
            }
            stray += usize::from(!has(l, KEY_HINTS));
        }
        stray <= STRAY
    }

    /// The sides of a box are around this row.
    fn framed(&self, row: usize) -> bool {
        self.rows[row].trim_start().starts_with(['│', '┃', '║'])
    }

    /// The busy line of an agent: more than the hint alone, as in `Working (12s • esc to interrupt)`.
    fn spins(&self, i: usize) -> bool {
        let l = &self.lower[i];
        !starts(l, BUSY) && !l.contains(" · esc to cancel") && !l.contains(" | esc to interrupt")
    }

    fn hint_below(&self, row: usize) -> bool {
        (row..=self.last).any(|i| has(&self.lower[i], ANSWER_HINTS))
    }

    /// The rows with text above `row` that can belong to its question, nearest first. A rule right
    /// above it belongs to what is asked about; the next one ends the search.
    fn above(&self, row: usize) -> impl Iterator<Item = usize> + '_ {
        let mut rules = 0;
        (0..row)
            .rev()
            .take_while(move |&i| {
                rules += usize::from(is_rule(&self.rows[i]));
                rules < 2
            })
            .filter(|&i| !self.blank(i))
            .take(LOOK_UP)
    }

    /// The row directly above, unless a rule is between.
    fn next_above(&self, row: usize) -> Option<usize> {
        (0..row)
            .rev()
            .take_while(|&i| !is_rule(&self.rows[i]))
            .find(|&i| !self.blank(i))
    }

    /// The question that choices in `row` belong to.
    fn asked_above(&self, row: usize) -> Option<String> {
        let near = self.above(row).next()?;
        let leave = || {
            self.above(row)
                .find(|&i| ends_asking(&self.text[i]) && has(&self.lower[i], LEAVE))
        };
        let any = || self.above(row).find(|&i| ends_asking(&self.text[i]));
        // A changed line of a diff can end like a question too.
        let changed =
            self.lower[near].starts_with(|c: char| c.is_ascii_digit() || "+-".contains(c));
        let at = if ends_asking(&self.text[near]) && !changed {
            near
        } else {
            leave().or_else(any).unwrap_or(near)
        };
        Some(self.sentence(at))
    }

    /// The text that ends in this row, with the rows before it that were only broken for lack of
    /// room; its last sentence when there are several.
    fn sentence(&self, row: usize) -> String {
        let mut text = self.text[row].trim().to_string();
        let mut i = row;
        while i > 0 && !self.blank(i - 1) && !is_rule(&self.rows[i - 1]) {
            let above = &self.rows[i - 1];
            let word = text.split_whitespace().next().unwrap_or("");
            // The next word would have fit: the line ended there on purpose.
            if above.trim_end().width() + word.width() + 6 < self.cols || row - i > 4 {
                break;
            }
            let above = self.text[i - 1].trim();
            let gap = if text.starts_with(['?', '.', ',', ':']) {
                ""
            } else {
                " "
            };
            text = format!("{above}{gap}{text}");
            i -= 1;
        }
        let end = text.trim_end_matches(['?', '？', '.', ' ']).len();
        let begin = [". ", "! ", "? ", "。"]
            .iter()
            .filter_map(|p| text[..end].rfind(p).map(|i| i + p.len()))
            .max()
            .filter(|_| ends_asking(&text))
            .unwrap_or(0);
        let text = text[begin..].trim_start_matches(|c: char| {
            c.is_whitespace() || MARKS.contains(&c) || matches!(c, '⏺' | '✦' | '◆' | '*')
        });
        crate::clean_text(text).chars().take(MAX_QUESTION).collect()
    }

    fn numbered(&self) -> Option<Question> {
        let m = menu(&self.text)?;
        if !self.nothing_below(m.last) {
            return None;
        }
        let words = |list| m.items.iter().any(|i| starts(&i.text.to_lowercase(), list));
        // `> 1.` may be a list that somebody types into an input box.
        let quoted = m.items.iter().any(|i| i.marked)
            && self.text[m.first..=m.last]
                .iter()
                .any(|l| l.trim_start().starts_with('>'));
        let asked = || {
            !quoted
                && self
                    .next_above(m.first)
                    .is_some_and(|i| ends_asking(&self.text[i]) || self.text[i].ends_with(':'))
        };
        (self.hint_below(m.last) || words(YES) && words(NO) || asked()).then(|| Question {
            text: self.asked_above(m.first),
            row: m.first,
            last: m.last,
        })
    }

    fn pointed(&self) -> Option<Question> {
        let Some(row) = pointer_list(&self.text) else {
            return self.lone_choice();
        };
        // The rows of the list: up to the next blank one, a rule, or text further left.
        let marks = |l: &String| l.trim_start().starts_with(POINTERS);
        let end = (row..=self.last)
            .take_while(|&i| {
                let l = &self.text[i];
                !self.blank(i)
                    && !is_rule(&self.rows[i])
                    && (i == row || indent(l) >= indent(&self.text[row]).max(1) || marks(l))
            })
            .last()?;
        if !self.nothing_below(end) {
            return None;
        }
        // Two rows of which one is marked are also a draft in an input box.
        let several = end > row || self.text[row].contains('○');
        let asked = self
            .next_above(row)
            .is_some_and(|i| ends_asking(&self.text[i]));
        (self.hint_below(end) || several && asked).then(|| Question {
            text: self.asked_above(row),
            row,
            last: end,
        })
    }

    /// A marked row alone, below a question for leave: the first row of a menu that is still being
    /// drawn, or one choice.
    fn lone_choice(&self) -> Option<Question> {
        let l = self.lower[self.last].trim_start_matches(POINTERS);
        let above = self.next_above(self.last)?;
        (l.len() != self.lower[self.last].len()
            && !l.trim().is_empty()
            && ends_asking(&self.text[above])
            && has(&self.lower[above], LEAVE))
        .then(|| Question {
            text: Some(self.sentence(above)),
            row: self.last,
            last: self.last,
        })
    }

    fn buttons(&self) -> Option<Question> {
        let row = (0..=self.last)
            .rev()
            .filter(|&i| !self.blank(i))
            .take(4)
            .find(|&i| is_buttons(&self.text[i]))?;
        let asked = self
            .above(row)
            .take(6)
            .any(|i| ends_asking(&self.text[i]) || self.lower[i].contains("permission"));
        (self.nothing_below(row) && (asked || self.hint_below(row))).then(|| Question {
            text: self.asked_above(row),
            row,
            last: row,
        })
    }

    /// A field to type in: a marked row with a question above and the hint of a dialog below.
    fn field(&self) -> Option<Question> {
        let row = (0..=self.last)
            .rev()
            .take(12)
            .find(|&i| self.lower[i].starts_with(POINTERS) || self.lower[i].starts_with('>'))?;
        if !self.hint_below(row) {
            return None;
        }
        let near = self.next_above(row)?;
        // `Question 1/3 (3 unanswered)`.
        let counted = |l: &String| {
            l.split_once('/').is_some_and(|(a, b)| {
                a.ends_with(|c: char| c.is_ascii_digit())
                    && b.starts_with(|c: char| c.is_ascii_digit())
                    && starts(l, &["question", "질문"])
            })
        };
        let asked = ends_asking(&self.text[near])
            || self.above(row).take(6).any(|i| counted(&self.lower[i]));
        asked.then(|| Question {
            text: Some(self.sentence(near)),
            row,
            last: row,
        })
    }

    /// The program waits at the end of a line.
    fn line(&self) -> Option<Question> {
        let row = (0..=self.last)
            .rev()
            .filter(|&i| !self.blank(i))
            .take(4)
            .find(|&i| !has(&self.lower[i], KEY_HINTS) || yes_no(&self.text[i]).is_some())
            .unwrap_or(self.last);
        if !self.nothing_below(row) {
            return None;
        }
        let l = &self.text[row];
        if let Some((_, len)) = yes_no(l) {
            let text = crate::clean_text(l[..len].trim());
            // The words may be in the row above when only `[y/n]` did not fit.
            let text = if text.starts_with(['[', '(']) && !text.to_lowercase().starts_with("(y)") {
                match self.next_above(row) {
                    Some(i) => format!("{} {text}", self.sentence(i)),
                    None => text,
                }
            } else {
                text
            };
            return Some(Question {
                text: Some(text.chars().take(MAX_QUESTION).collect()),
                row,
                last: row,
            });
        }
        if ends_asking(l) && has(&self.lower[row], LEAVE) {
            return Some(Question {
                text: Some(self.sentence(row)),
                row,
                last: row,
            });
        }
        // Nothing but a key to press.
        let press = starts(
            &self.lower[self.last],
            &["press enter to", "press any key", "enter를 누르"],
        );
        press.then(|| Question {
            text: self.asked_above(self.last),
            row: self.last,
            last: self.last,
        })
    }

    fn waits_elsewhere(&self) -> Option<Question> {
        let row = (0..=self.last)
            .rev()
            .filter(|&i| !self.blank(i))
            .take(4)
            .find(|&i| self.lower[i].contains("waiting for user confirmation"))?;
        Some(Question {
            text: self.asked_above(row),
            row,
            last: row,
        })
    }
}

/// The question on a screen, when a program waits for its answer. `rows` are the screen from the top,
/// as they are; `cols` is its width.
///
/// ```
/// use lb_term::question::find;
/// let rows = |s: &str| s.lines().map(str::to_string).collect::<Vec<_>>();
/// let q = find(&rows("Delete it?\n❯ 1. Yes\n  2. No\n\nEsc to cancel"), 40).unwrap();
/// assert_eq!((q.text.as_deref(), q.row), (Some("Delete it?"), 1));
/// // The same words in an answer of an agent that waits for its next task.
/// assert!(find(&rows("● It asks \"Overwrite? [y/n]\" first.\n\n❯ \n  ? for shortcuts"), 40).is_none());
/// ```
pub fn find(rows: &[String], cols: usize) -> Option<Question> {
    let v = View::new(rows, cols)?;
    v.numbered()
        .or_else(|| v.pointed())
        .or_else(|| v.buttons())
        .or_else(|| v.field())
        .or_else(|| v.line())
        .or_else(|| v.waits_elsewhere())
}

/// Whether the last rows say that the agent is at work.
pub fn is_busy(rows: &[String]) -> bool {
    rows.iter().any(|r| has(&r.to_lowercase(), BUSY))
}

/// What an agent said last: the last row with words above its input box, hints and status line, with
/// what of its sentence was broken off into the rows above.
pub fn last_words(rows: &[String], cols: usize) -> Option<String> {
    let v = View::new(rows, cols)?;
    // Between two rules at the end is the input box, and below it only hints.
    let rules: Vec<usize> = (0..rows.len()).filter(|&i| is_rule(&rows[i])).collect();
    let boxed = |a: usize, b: usize| {
        (a + 1..b)
            .find(|&i| !v.blank(i))
            .is_some_and(|i| v.lower[i].starts_with(['❯', '›', '>']))
    };
    let end = match rules[..] {
        [.., a, b] if boxed(a, b) => a,
        _ => v.last + 1,
    };
    let row = (0..end).rev().find(|&i| {
        let l = &v.lower[i];
        l.chars().any(char::is_alphanumeric)
            && !has(l, KEY_HINTS)
            && !has(l, COMPOSER_HINTS)
            && !starts(l, AFTER_ANSWER)
            && !l.starts_with(['❯', '›', '>'])
    })?;
    let text = if ends_asking(&v.text[row]) {
        v.sentence(row)
    } else {
        crate::clean_text(v.text[row].trim())
    };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    fn asks(s: &str) -> Option<String> {
        find(&rows(s), 40).map(|q| q.text.unwrap_or_default())
    }

    #[test]
    fn a_line_with_yes_and_no() {
        for (line, keys, len) in [
            ("Overwrite? [y/N] ", ["y", "n"], 16),
            ("Overwrite? [y/N] y", ["y", "n"], 16),
            ("Go on (yes/no/[fingerprint])? ", ["yes", "no"], 29),
            ("Run? (Y)es/(N)o/(D)on't ask again [Yes]: n", ["y", "n"], 40),
            ("Add? (Y)es/(N)o [Yes]:", ["y", "n"], 22),
        ] {
            assert_eq!(yes_no(line), Some((keys, len)), "{line}");
        }
        let line = "계속할까요? [예/아니오]: ";
        assert_eq!(yes_no(line), Some((["예", "아니오"], line.len() - 1)));
        for line in [
            "It prints \"Overwrite? [y/n]\" and reads",
            "It prints Overwrite? [y/n] and then reads",
            "`[y/n]`",
            "[y/n",
            "yes or no",
            "",
        ] {
            assert_eq!(yes_no(line), None, "{line}");
        }
    }

    #[test]
    fn the_largest_number_has_no_next_one() {
        // Counting on from it would end the program, or begin again at 0.
        assert_eq!(menu(&rows("❯ 1. a\n  4294967295. b\n  0. c")), None);
        assert_eq!(
            menu(&rows("❯ 4294967295. a\n  4294967296. b\n  1. c")),
            None
        );
    }

    #[test]
    fn a_question_is_the_last_thing_there_is() {
        let q = "Proceed?\n❯ 1. Yes\n  2. No";
        assert_eq!(asks(q).as_deref(), Some("Proceed?"));
        assert_eq!(
            asks(&format!("{q}\n\nEsc to cancel")).as_deref(),
            Some("Proceed?")
        );
        // Answered, and the agent went on.
        assert_eq!(asks(&format!("{q}\n● one\n● two\n● three")), None);
        assert_eq!(
            asks(&format!("{q}\n✻ Baking… (2s · esc to interrupt)")),
            None
        );
        assert_eq!(asks("Go on? [y/n] y\nwent on"), None);
        assert_eq!(asks(""), None);
        assert_eq!(asks("───\n\n"), None);
    }

    #[test]
    fn a_question_over_several_rows_is_joined() {
        let long = "Claude has a plan and is ready to go now.\nWould you like to\nproceed?";
        let q = find(&rows(&format!("{long}\n❯ 1. Yes\n  2. No")), 24).unwrap();
        assert_eq!(q.text.as_deref(), Some("Would you like to proceed?"));
        // A line that ended on purpose stays on its own.
        let q = find(&rows("Bash\nls\nproceed?\n❯ 1. Yes\n  2. No"), 40).unwrap();
        assert_eq!(q.text.as_deref(), Some("proceed?"));
    }

    #[test]
    fn the_last_words_are_above_the_input_box() {
        let rule = "─".repeat(40);
        let r = rows(&format!(
            "● Done.\n\n{rule}\n❯ my draft\n{rule}\n  ? for shortcuts"
        ));
        assert_eq!(last_words(&r, 40).as_deref(), Some("● Done."));
        assert_eq!(last_words(&rows(&rule), 40), None);
    }
}
