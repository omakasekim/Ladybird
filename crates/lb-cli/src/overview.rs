//! `lb agent`: what every agent does, what it waits for and since when (docs/attention.md).
//!
//! The server works all of it out (`attention.list`); this puts it in order. Who waits for the user comes
//! first, the longest wait at the top, then what is new, then who works.

use crate::attention::short_age;
use crate::conn::{Conn, ServerError};
use crate::str_of;
use anyhow::Result;
use serde_json::{Value, json};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Longest name and folder in the table, in columns.
const NAME: usize = 24;
const PLACE: usize = 28;
/// With less room for the text in a terminal, the folders are left out.
const ROOM: usize = 40;
/// Longest text when the output is not a terminal.
const TEXT: usize = 120;

/// One entry per pane of `state` that `wanted` takes, in pane order: what `state.get` says of it, and
/// what it waits for. A server from before 0.6 only knows the state.
pub fn rows(conn: &mut Conn, state: &Value, panes: Vec<(&str, &Value)>) -> Result<Vec<Value>> {
    let list = match conn.call("attention.list", json!({})) {
        Ok(v) => v,
        Err(e)
            if e.downcast_ref::<ServerError>()
                .is_some_and(|e| e.code == "not_found") =>
        {
            json!({})
        }
        Err(e) => return Err(e),
    };
    // The server's clock, which is the one the times are from; before 0.9 it did not say.
    let now = state
        .get("now")
        .and_then(Value::as_u64)
        .unwrap_or_else(crate::agent::now_unix_s);
    let listed = |id: &str| {
        list["panes"]
            .as_array()
            .and_then(|l| l.iter().find(|r| r["pane"] == id))
            .cloned()
            .unwrap_or(Value::Null)
    };
    Ok(panes
        .into_iter()
        .map(|(id, p)| row(id, p, &listed(id), now))
        .collect())
}

fn row(id: &str, pane: &Value, seen: &Value, now: u64) -> Value {
    // What changed between the two calls is in the later one.
    let state = seen["state"]
        .as_str()
        .or_else(|| pane["status"]["state"].as_str())
        .unwrap_or("idle");
    let (reason, since) = if seen.is_null() {
        (&pane["status"]["reason"], &pane["status"]["since"])
    } else {
        (&seen["reason"], &seen["since"])
    };
    let attention = if seen.is_null() {
        &pane["attention"]
    } else {
        &seen["attention"]
    };
    let last = seen["last_line"].as_str().unwrap_or("");
    let waits_for = match attention["need"].as_str() {
        Some(n @ ("approval" | "input" | "bell" | "stalled")) => Some(n),
        _ if state == "waiting" => Some("approval"),
        // Its turn is over, and its last words are a question.
        _ if state == "done" && last.trim_end().ends_with(['?', '？']) => Some("reply"),
        _ => None,
    };
    // A command that asks works since it began, and waits since it asked.
    let from = match waits_for {
        Some("reply") | None => since,
        Some(_) if attention["since"].as_u64().is_some_and(|t| t > 0) => &attention["since"],
        Some(_) => since,
    };
    let age = from
        .as_u64()
        .filter(|t| *t > 0)
        .map(|t| now.saturating_sub(t));
    json!({
        "pane": id,
        "label": pane["label"],
        "agent": pane["agent"],
        "state": state,
        "reason": reason,
        "since": since,
        "cwd": pane.get("cwd").cloned().unwrap_or(json!("")),
        "title": pane.get("title").cloned().unwrap_or(json!("")),
        "lineage": pane["lineage"],
        "git": pane["git"],
        "waits_for": waits_for,
        "elapsed_s": age,
        "attention": attention,
        "last_line": seen["last_line"],
        "choices": seen["ask"]["choices"],
        "answered": seen["answered"],
    })
}

/// 0 for who waits for the user, and up from there.
fn rank(r: &Value) -> u8 {
    let a = &r["attention"];
    match (r["waits_for"].as_str(), str_of(r, "state")) {
        (Some("approval" | "input" | "bell"), _) => 0,
        (Some("reply"), _) => 1,
        (_, "failed") => 2,
        (Some(_), _) => 3,
        (_, "done") if a["unread"] == true => 4,
        (_, "working") => 5,
        _ => 6,
    }
}

/// What it does or waits for, in words.
fn what(r: &Value) -> String {
    let last = str_of(r, "last_line");
    let with = |before: &str| match last {
        "" => before.to_string(),
        l => format!("{before}: {l}"),
    };
    let reason = str_of(r, "reason");
    let gone = r["attention"]["unread"] == true;
    match (r["waits_for"].as_str(), str_of(r, "state")) {
        (Some("approval" | "input"), _) if r["answered"] == true => with("has its answer"),
        (Some("approval" | "input"), _) if last.is_empty() => with(match reason {
            "" => "asks",
            why => why,
        }),
        (Some("approval" | "input"), _) => with("asks"),
        (Some("bell"), _) => with("rang the bell"),
        (Some("reply"), _) => with("asks back"),
        (Some("stalled"), _) => with("prints nothing"),
        (_, "done" | "failed") if !reason.is_empty() => with(reason),
        (_, "done") if gone => with("new"),
        _ => last.to_string(),
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    let mut room = max.saturating_sub(1);
    let mut out: String = s
        .chars()
        .take_while(|c| {
            let w = c.width().unwrap_or(0);
            let fits = w <= room;
            room = room.saturating_sub(w);
            fits
        })
        .collect();
    out.push('…');
    out
}

/// The end of a path is what tells one from another.
fn clip_left(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    let back: String = s.chars().rev().collect();
    clip(&back, max).chars().rev().collect()
}

fn count(rows: &[Value]) -> String {
    let n = |f: &dyn Fn(&Value) -> bool| rows.iter().filter(|r| f(r)).count();
    let waits = n(&|r| rank(r) <= 1);
    let failed = n(&|r| rank(r) == 2);
    let works = n(&|r| rank(r) > 2 && str_of(r, "state") == "working");
    let rest = rows.len() - waits - failed - works;
    let mut parts = Vec::new();
    for (n, one, many) in [
        (waits, "waits for you", "wait for you"),
        (failed, "failed", "failed"),
        (works, "works", "work"),
        (rest, "is at rest", "are at rest"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    }
    parts.join(", ")
}

/// The table, `cols` wide at most when it goes to a terminal.
pub fn render(rows: &[Value], all: bool, home: Option<&str>, cols: Option<usize>) -> String {
    if rows.is_empty() {
        return if all { "no panes\n" } else { "no agents\n" }.to_string();
    }
    let mut order: Vec<&Value> = rows.iter().collect();
    // Stable: panes that are alike stay in their order.
    order.sort_by_key(|r| {
        (
            rank(r),
            std::cmp::Reverse(r["elapsed_s"].as_u64().unwrap_or(0)),
        )
    });
    let dash = |s: &str| if s.is_empty() { "-" } else { s }.to_string();
    let mut table =
        vec![["PANE", "LABEL", "AGENT", "STATE", "FOR", "CWD", "WHAT"].map(String::from)];
    for r in order {
        let name = match str_of(r, "label") {
            "" => str_of(r, "title"),
            l => l,
        };
        let cwd = crate::agent::shorten_cwd(str_of(r, "cwd"), home);
        table.push([
            str_of(r, "pane").to_string(),
            dash(&clip(name, NAME)),
            dash(str_of(r, "agent")),
            str_of(r, "state").to_string(),
            r["elapsed_s"]
                .as_u64()
                .map_or_else(|| "-".into(), short_age),
            dash(&clip_left(&cwd, PLACE)),
            what(r),
        ]);
    }
    let mut widths = [0; 6];
    for row in &table {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.width());
        }
    }
    let room = |widths: &[usize]| {
        let used: usize = widths.iter().map(|w| w + 2).sum();
        cols.map_or(TEXT, |c| c.saturating_sub(used))
    };
    // What they ask matters more than where they are.
    let shown = if room(&widths) < ROOM { 5 } else { 6 };
    let widths = &widths[..shown];
    let room = room(widths).max(1);
    let mut out = count(rows);
    out.push('\n');
    for row in &table {
        let mut line = String::new();
        for (cell, &w) in row.iter().zip(widths) {
            line.push_str(cell);
            line.push_str(&" ".repeat(w - cell.width() + 2));
        }
        line.push_str(&clip(&row[6], room));
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(state: &str, since: u64, label: &str) -> Value {
        json!({ "label": label, "agent": "claude", "cwd": "/w/proj", "title": "t",
            "status": { "state": state, "since": since } })
    }

    fn seen(state: &str, since: u64, attention: Value, last: &str) -> Value {
        json!({ "state": state, "since": since, "reason": null, "attention": attention, "last_line": last })
    }

    /// Its program shows the question a little longer, or did not want the key.
    #[test]
    fn who_has_an_answer_does_not_ask() {
        let need = json!({ "need": "approval", "since": 900 });
        let mut seen = seen("waiting", 900, need, "Do you want to proceed?");
        let p = pane("waiting", 900, "build");
        assert_eq!(
            what(&row("p1", &p, &seen, 1000)),
            "asks: Do you want to proceed?"
        );
        seen["answered"] = json!(true);
        let r = row("p1", &p, &seen, 1000);
        assert_eq!(what(&r), "has its answer: Do you want to proceed?");
        assert_eq!(r["answered"], true);
    }

    #[test]
    fn who_waits_comes_first_and_says_for_what() {
        let need = |n: &str, since: u64| json!({ "need": n, "since": since });
        let list = [
            ("p1", "working", 900, json!({}), "Running the tests"),
            (
                "p2",
                "waiting",
                940,
                need("approval", 940),
                "Do you want to proceed?",
            ),
            (
                "p3",
                "done",
                700,
                json!({ "unread": true }),
                "All tests pass",
            ),
            (
                "p4",
                "done",
                600,
                json!({}),
                "Should I also update the documentation?",
            ),
            (
                "p5",
                "waiting",
                400,
                need("approval", 400),
                "이 명령을 실행할까요?",
            ),
            ("p6", "working", 100, need("input", 990), "Password:"),
            ("p7", "idle", 0, json!({}), ""),
        ];
        let rows: Vec<Value> = list
            .iter()
            .map(|(id, state, since, a, last)| {
                let p = pane(state, *since, &format!("작업-{id}"));
                row(id, &p, &seen(state, *since, a.clone(), last), 1000)
            })
            .collect();
        let text = render(&rows, false, None, Some(100));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "4 wait for you, 1 works, 2 are at rest", "{text}");
        let order: Vec<&str> = lines[2..].iter().map(|l| &l[..2]).collect();
        assert_eq!(order, ["p5", "p2", "p6", "p4", "p3", "p1", "p7"], "{text}");
        assert!(
            lines[2].ends_with("10m  /w/proj  asks: 이 명령을 실행할까요?"),
            "{text}"
        );
        assert!(
            lines[4].contains(" 10s ") && lines[4].ends_with("asks: Password:"),
            "{text}"
        );
        assert!(lines[5].ends_with("asks back: Should I also update the documentation?"));
        assert!(lines[6].ends_with("new: All tests pass"));
        // Every column begins in the same place, also after wide letters.
        let at = |l: &str| l.split("/w/proj").next().unwrap().width();
        assert!(lines[2..].iter().all(|l| at(l) == at(lines[2])), "{text}");
        assert_eq!(rows[5]["waits_for"], "input");
        assert_eq!(
            (&rows[5]["elapsed_s"], &rows[5]["since"]),
            (&json!(10), &json!(100))
        );
        assert_eq!(rows[3]["waits_for"], "reply");
        assert_eq!(rows[6]["elapsed_s"], Value::Null);
    }

    #[test]
    fn it_fits_the_terminal() {
        let last = "아주 긴 문장입니다 ".repeat(20);
        let r = row(
            "p1",
            &pane("working", 1, "x"),
            &seen("working", 1, json!({}), &last),
            5,
        );
        for cols in [60, 80, 133] {
            let t = render(std::slice::from_ref(&r), false, None, Some(cols));
            assert!(t.lines().all(|l| l.width() <= cols), "{cols}:\n{t}");
        }
        assert_eq!(clip_left("/a/b/c/d", 5), "…/c/d");
        assert_eq!(clip("가나다", 5), "가나…");
        assert_eq!(render(&[], false, None, None), "no agents\n");
        assert_eq!(render(&[], true, None, None), "no panes\n");
    }

    /// A server that does not know `attention.list` still says who waits.
    #[test]
    fn a_state_alone_is_enough() {
        let r = row("p1", &pane("waiting", 990, "x"), &Value::Null, 1000);
        assert_eq!(
            (&r["waits_for"], &r["elapsed_s"]),
            (&json!("approval"), &json!(10))
        );
        assert!(render(&[r], false, None, None).contains("asks"));
    }
}
