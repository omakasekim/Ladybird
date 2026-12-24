//! What coding agents show, and what Ladybird makes of it: the screens of `fixtures/screens` go
//! through the real terminal, status tracker and question reader (docs/attention.md).
//!
//! `cargo test -p lb_server --test screens -- --nocapture` prints how many were missed or taken for
//! questions by mistake.

use lb_proto::model::{Agent, StatusState};
use lb_server::ask::{self, Cut, Screen};
use lb_server::attention;
use lb_server::term::{StatusTracker, Terminal};
use std::time::{Duration, Instant};

const KNOWN: &str = include_str!("fixtures/screens/known.txt");
const FRESH: &str = include_str!("fixtures/screens/fresh.txt");

struct Case {
    name: String,
    head: Vec<(String, String)>,
    text: String,
}

impl Case {
    fn get(&self, key: &str) -> Option<&str> {
        self.head
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn need(&self, key: &str) -> &str {
        self.get(key)
            .unwrap_or_else(|| panic!("{}: no `{key}`", self.name))
    }

    fn size(&self) -> (u16, u16) {
        let (c, r) = self.need("size").split_once('x').expect("COLSxROWS");
        (c.parse().unwrap(), r.parse().unwrap())
    }
}

fn cases(file: &str) -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    let mut in_head = false;
    for line in file.lines() {
        if let Some(name) = line.strip_prefix("=== ") {
            out.push(Case {
                name: name.into(),
                head: Vec::new(),
                text: String::new(),
            });
            in_head = true;
            continue;
        }
        let Some(c) = out.last_mut() else { continue };
        if in_head {
            if line == "---" {
                in_head = false;
            } else {
                let (k, v) = line.split_once(':').expect("key: value");
                c.head.push((k.trim().into(), v.trim().into()));
            }
        } else {
            c.text += line;
            c.text.push('\n');
        }
    }
    for c in &mut out {
        // The blank line before the next screen.
        c.text.truncate(c.text.trim_end_matches('\n').len());
        const KEYS: [&str; 10] = [
            "from", "source", "agent", "size", "scrolled", "state", "question", "keys", "type",
            "cut",
        ];
        for (k, _) in &c.head {
            assert!(KEYS.contains(&k.as_str()), "{}: `{k}`?", c.name);
        }
        assert!(matches!(c.need("from"), "docs" | "words" | "repo" | "ours"));
        assert!(!c.need("source").is_empty());
    }
    out
}

/// What is wrong with how a screen was read.
#[derive(Default, Debug)]
struct Wrong {
    missed: bool,
    false_alarm: bool,
    /// The question shown, the choices, the way to answer, or the warning.
    details: Vec<String>,
}

fn check(c: &Case) -> Wrong {
    let (cols, rows) = c.size();
    let mut term = Terminal::new(cols, rows, 500);
    if c.get("scrolled") == Some("yes") {
        for i in 0..rows + 5 {
            term.feed(format!("said {i}\r\n").as_bytes());
        }
    }
    term.feed(c.text.replace('\n', "\r\n").as_bytes());
    let t0 = Instant::now();
    let mut tracker = StatusTracker::new(true);
    tracker.on_output(t0, b"x");
    tracker.tick_with_screen(t0 + Duration::from_millis(400), &term);
    let waits = tracker.state() == StatusState::Waiting;
    let mut w = Wrong::default();
    let asks = match c.need("state") {
        "asks" => true,
        "busy" | "quiet" => false,
        s => panic!("{}: state {s}?", c.name),
    };
    w.missed = asks && !waits;
    w.false_alarm = !asks && waits;
    if !asks {
        tracker.tick_with_screen(t0 + Duration::from_secs(5), &term);
    }
    let shown = attention::last_line(&term, &tracker).unwrap_or_default();
    if let Some(q) = c.get("question")
        && !shown.contains(q)
    {
        w.details.push(format!("shows {shown:?} for {q:?}"));
    }
    if asks {
        let a = ask::read(&Screen::of(&term, agent(c.need("agent"))), 1);
        let keys: Vec<&str> = a.choices.iter().map(|c| c.key.as_str()).collect();
        let want: Vec<&str> = c.get("keys").unwrap_or("").split_whitespace().collect();
        if keys != want {
            w.details.push(format!("keys {keys:?} for {want:?}"));
        }
        if c.get("type") == Some("no") && a.text {
            w.details.push("takes a typed line for keys".into());
        }
        let cut = match a.cut {
            None => None,
            Some(Cut::Above) => Some("above"),
            Some(_) => Some("hidden"),
        };
        if cut != c.get("cut") {
            w.details
                .push(format!("cut {cut:?} for {:?}", c.get("cut")));
        }
    }
    w
}

fn agent(name: &str) -> Option<Agent> {
    Some(match name {
        "claude" => Agent::Claude,
        "codex" => Agent::Codex,
        "gemini" => Agent::Gemini,
        "aider" => Agent::Aider,
        "other" => Agent::Other,
        a => panic!("agent {a}?"),
    })
}

fn measure(what: &str, file: &str) -> usize {
    let cases = cases(file);
    let asks = cases.iter().filter(|c| c.need("state") == "asks").count();
    let (mut missed, mut alarms, mut wrong) = (0, 0, 0);
    let mut bad = 0;
    for c in &cases {
        let w = check(c);
        missed += usize::from(w.missed);
        alarms += usize::from(w.false_alarm);
        wrong += usize::from(!w.details.is_empty());
        if w.missed || w.false_alarm || !w.details.is_empty() {
            bad += 1;
            println!("  {}: {w:?}", c.name);
        }
    }
    println!(
        "{what}: {missed} of {asks} questions missed, {alarms} of {} others taken for one, \
         {wrong} of {} with a wrong detail",
        cases.len() - asks,
        cases.len()
    );
    bad
}

#[test]
fn known_screens_are_read_right() {
    assert_eq!(measure("known", KNOWN), 0);
}

#[test]
fn fresh_screens_are_read_right() {
    assert_eq!(measure("fresh", FRESH), 0);
}
