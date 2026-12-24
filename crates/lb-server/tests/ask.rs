//! Nobody approves what they were not shown (docs/attention.md, "Answering"): real programs draw
//! questions into panes of a real `ladybirdd`, and `attention.list` and `attention.answer` have
//! to be right about what is on the screen and what is not.

mod common;
use common::*;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MENU: &str = "Do you want to proceed?\n❯ 1. Yes\n  2. No\n";

/// A pane of `cols` x `rows` that shows `first`, then `second` once `next` is called, and prints
/// the first byte it gets.
struct Asker {
    c: Client,
    pane: String,
    go: std::path::PathBuf,
    _srv: Server,
    _home: Home,
}

impl Asker {
    fn new(name: &str, cols: u16, rows: u16, first: &str, second: &str) -> Asker {
        let home = Home::new(name);
        let srv = Server::start(&home);
        let mut c = srv.client();
        let file = |n: &str| home.dir.join(n);
        std::fs::write(file("first"), first).unwrap();
        std::fs::write(file("second"), second).unwrap();
        let script = format!(
            "cd '{}'; while [ ! -e start ]; do sleep 0.05; done; cat first; \
             (while [ ! -e go ]; do sleep 0.05; done; printf '\\033[H\\033[2J'; cat second) & \
             stty -icanon -icrnl -echo min 1; k=$(dd bs=1 count=1 2>/dev/null | od -An -tx1); stty sane; \
             printf '\\033[H\\033[2Jgot%s\\n' $k; sleep 60",
            home.dir.display()
        );
        let r = c.call(
            "run",
            json!({ "command": ["sh", "-c", script], "agent": "claude" }),
        );
        let pane = r["pane"]["id"].as_str().unwrap().to_string();
        c.call(
            "pane.resize",
            json!({ "target": pane, "cols": cols, "rows": rows }),
        );
        std::fs::write(file("start"), "").unwrap();
        let go = file("go");
        Asker {
            c,
            pane,
            go,
            _srv: srv,
            _home: home,
        }
    }

    /// The question once `want` is in it and it has settled.
    fn ask(&mut self, want: &str) -> Value {
        let t = Instant::now();
        loop {
            let l = self.c.call("attention.list", json!({ "needs": true }));
            let a = &l["panes"][0]["ask"];
            if lines(a).iter().any(|l| l.contains(want))
                && lines(a).iter().any(|l| l.contains("2. No"))
            {
                return a.clone();
            }
            assert!(t.elapsed() < Duration::from_secs(10), "no {want:?} in {l}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn next(&mut self) {
        std::fs::write(&self.go, "").unwrap();
    }

    fn answer(&mut self, ask: &Value) -> Value {
        self.c.call_raw(
            "attention.answer",
            json!({ "target": self.pane, "ask": ask["id"], "choice": "1" }),
        )
    }
}

fn lines(ask: &Value) -> Vec<String> {
    ask["lines"]
        .as_array()
        .map(|v| v.iter().map(|l| l.as_str().unwrap().to_string()).collect())
        .unwrap_or_default()
}

/// `n` lines of a command; `third` is the third one.
fn command(n: usize, third: &str) -> Vec<String> {
    (1..=n)
        .map(|i| {
            if i == 3 {
                third.to_string()
            } else {
                format!("step {i};")
            }
        })
        .collect()
}

fn boxed(cols: usize, content: &[String]) -> String {
    let edge = "─".repeat(cols - 2);
    let mut s = format!("╭{edge}╮\n");
    for l in content {
        s += &format!("│ {l:<w$} │\n", w = cols - 4);
    }
    s + &format!("╰{edge}╯\n")
}

fn boxed_question(cols: usize, command: Vec<String>) -> String {
    let mut c = vec!["Bash command".to_string(), String::new()];
    c.extend(command);
    c.push(String::new());
    c.extend(MENU.lines().map(str::to_string));
    boxed(cols, &c)
}

#[test]
fn a_command_longer_than_twenty_rows_is_there_in_full() {
    let q = |third: &str| {
        format!(
            "Bash command\n\n{}\n\n{MENU}",
            command(30, third).join("\n")
        )
    };
    let mut p = Asker::new("asklong", 80, 45, &q("rm -rf build;"), &q("rm -rf ~;"));
    let a = p.ask("step 30;");
    let l = lines(&a);
    assert!(l.contains(&"rm -rf build;".to_string()), "{a}");
    assert_eq!(l[0], "Bash command", "{a}");
    assert_eq!(a.get("cut"), None, "all of it is there: {a}");
    // The command changes behind the back of whoever reads the first one.
    p.next();
    let b = p.ask("rm -rf ~;");
    assert_ne!(a["id"], b["id"]);
    assert_eq!(p.answer(&a)["error"]["code"], "conflict");
    assert!(p.answer(&b)["error"].is_null());
    let pane = p.pane.clone();
    p.c.wait_text(&pane, "got31", 10);
}

#[test]
fn a_line_longer_than_four_hundred_columns_is_there_in_full() {
    let q = |end: &str| {
        format!(
            "Bash command\n\necho {} && {end}\n\n{MENU}",
            "x".repeat(450)
        )
    };
    let mut p = Asker::new("askwide", 500, 24, &q("ls"), &q("rm -rf ~"));
    let a = p.ask("xxx");
    assert!(lines(&a).iter().any(|l| l.ends_with("xx && ls")), "{a}");
    assert_eq!(a.get("cut"), None, "{a}");
    p.next();
    let b = p.ask("rm -rf ~");
    assert_ne!(a["id"], b["id"]);
    assert_eq!(p.answer(&a)["error"]["code"], "conflict");
}

/// Whole on the screen, below a conversation that has scrolled: no warning, and a clock in the
/// conversation does not take the answer away.
#[test]
fn a_whole_box_below_a_conversation_is_complete() {
    let q = |clock: &str| {
        let talk: String = (0..60).map(|i| format!("said {i}\n")).collect();
        format!(
            "{talk}{clock}\nmore talk\n{}",
            boxed_question(80, command(12, "rm -rf build;"))
        )
    };
    let mut p = Asker::new(
        "askbox",
        80,
        24,
        &q("12:00:01 working"),
        &q("12:00:02 thinking"),
    );
    let a = p.ask("rm -rf build;");
    assert_eq!(a.get("cut"), None, "{a}");
    assert!(
        lines(&a)
            .iter()
            .any(|l| l == "12:00:01 working" || l.trim() == "12:00:01 working"),
        "{a}"
    );
    p.next();
    let b = p.ask("12:00:02 thinking");
    assert_eq!(a["id"], b["id"], "{a} {b}");
    assert!(p.answer(&a)["error"].is_null());
}

#[test]
fn a_question_that_begins_above_the_screen_says_so() {
    for (name, q) in [
        ("askoffbox", boxed_question(80, command(40, "rm -rf ~;"))),
        (
            "askoffplain",
            format!(
                "Bash command\n\n{}\n\n{MENU}",
                command(40, "rm -rf ~;").join("\n")
            ),
        ),
    ] {
        let mut p = Asker::new(name, 80, 24, &q, "");
        let a = p.ask("step 40;");
        assert!(!lines(&a).iter().any(|l| l.contains("rm -rf")), "{a}");
        assert_eq!(a["cut"], "above", "{name}: {a}");
        // All that the screen has is there.
        assert!(lines(&a).len() >= 20, "{a}");
    }
}

/// An empty line is the Enter key, and that picks what is marked: only when asked for as such.
#[test]
fn enter_is_sent_only_by_its_name() {
    // Not numbered, so Ladybird does not know the choices; typed text would end in Enter too.
    let q = "Bash command\n\nrm -rf ~\n\nDo you want to proceed?\n❯ Yes\n  2. No\n";
    let mut p = Asker::new("askenter", 80, 24, q, "");
    let a = p.ask("rm -rf ~");
    assert_eq!(a["choices"], json!([]), "{a}");
    assert_eq!(
        (&a["text"], &a["enter"]),
        (&json!(false), &json!(true)),
        "{a}"
    );
    for bad in [json!(""), json!("  "), json!("no")] {
        let r = p.c.call_raw(
            "attention.answer",
            json!({ "target": p.pane, "ask": a["id"], "text": bad }),
        );
        assert_eq!(r["error"]["code"], "bad_request", "{bad}: {r}");
    }
    p.c.call(
        "attention.answer",
        json!({ "target": p.pane, "ask": a["id"], "enter": true }),
    );
    let pane = p.pane.clone();
    let text = p.c.wait_text(&pane, "got0d", 10);
    assert!(!text.contains("got6e"), "{text}");
}

/// Somebody typed at the computer: whatever the screen says now, the phone's answer was for
/// what was there before.
#[test]
fn typing_at_the_pane_uses_the_question_up() {
    let home = Home::new("asktyped");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let script = format!(
        "printf '{}'; stty raw -echo; sleep 60",
        MENU.replace('\n', "\\n")
    );
    let r = c.call(
        "run",
        json!({ "command": ["sh", "-c", script], "agent": "claude" }),
    );
    let pane = r["pane"]["id"].as_str().unwrap().to_string();
    let t = Instant::now();
    let id = loop {
        let l = c.call("attention.list", json!({}));
        if let Some(id) = l["panes"][0]["ask"]["id"].as_str() {
            break id.to_string();
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{l}");
        std::thread::sleep(Duration::from_millis(50));
    };
    c.call("pane.input", json!({ "target": pane, "data": "1" }));
    let e = c.call_raw(
        "attention.answer",
        json!({ "target": pane, "ask": id, "choice": "1" }),
    );
    assert_eq!(e["error"]["code"], "conflict", "{e}");
}
