//! Answers from several phones at once, and questions that change at the moment of the answer
//! (docs/attention.md, "Answering"). Real programs ask in panes of a real `ladybirdd` and write down every
//! key they get: one question takes one answer, and no key goes to a question nobody saw.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant, SystemTime};

struct Pane {
    c: Client,
    id: String,
    log: PathBuf,
}

/// Runs `script` as an agent. `$LOG` is the file it writes to.
fn agent(home: &Home, srv: &Server, script: &str) -> Pane {
    let log = home.dir.join("keys");
    std::fs::write(&log, "").unwrap();
    let mut c = srv.client();
    let r = c.call(
        "run",
        json!({
            "command": ["/bin/bash", "-c", script],
            "env": { "LOG": log.to_str().unwrap() },
            "agent": "claude",
        }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    Pane { c, id, log }
}

/// The question of the only pane, once `want` is in it.
fn asked(c: &mut Client, want: &str) -> Value {
    let t = Instant::now();
    loop {
        let l = c.call("attention.list", json!({ "needs": true }));
        let a = &l["panes"][0]["ask"];
        if a["lines"].to_string().contains(want) && a["choices"] != json!([]) {
            return a.clone();
        }
        assert!(t.elapsed() < Duration::from_secs(20), "no {want:?} in {l}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn keys(p: &Pane, lines: usize) -> Vec<String> {
    let t = Instant::now();
    loop {
        let s = std::fs::read_to_string(&p.log).unwrap();
        if s.lines().count() >= lines {
            return s.lines().map(String::from).collect();
        }
        assert!(t.elapsed() < Duration::from_secs(20), "only {s:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Twelve phones look at the same question and answer in the same moment, one question after the other.
/// Exactly one of them gets through each time, and the program sees exactly its key.
#[test]
fn of_many_answers_to_one_question_one_counts() {
    const PHONES: usize = 12;
    const ROUNDS: usize = 15;
    let home = Home::new("askmany");
    let srv = Server::start(&home);
    let mut p = agent(
        &home,
        &srv,
        &format!(
            "stty -icanon -echo min 1; for i in {{1..{ROUNDS}}}; do \
             printf '\\033[H\\033[2JDo you want to run step %s?\\n❯ 1. Yes\\n  2. No\\n' $i; \
             k=$(dd bs=1 count=1 2>/dev/null); echo \"$i $k\" >>\"$LOG\"; done; sleep 60"
        ),
    );
    let mut phones: Vec<Client> = (0..PHONES).map(|_| srv.client()).collect();
    for round in 1..=ROUNDS {
        let ask = asked(&mut p.c, &format!("step {round}?"));
        let start = Arc::new(Barrier::new(PHONES));
        let threads: Vec<_> = phones
            .drain(..)
            .enumerate()
            .map(|(i, mut c)| {
                let (start, id, pane) = (start.clone(), ask["id"].clone(), p.id.clone());
                std::thread::spawn(move || {
                    let choice = ["1", "2"][i % 2];
                    start.wait();
                    let r = c.call_raw(
                        "attention.answer",
                        json!({ "target": pane, "ask": id, "choice": choice }),
                    );
                    (c, choice, r)
                })
            })
            .collect();
        let mut through = Vec::new();
        for t in threads {
            let (c, choice, r) = t.join().unwrap();
            phones.push(c);
            if r["error"].is_null() {
                through.push(choice);
            } else {
                assert_eq!(r["error"]["code"], "conflict", "{r}");
            }
        }
        assert_eq!(through.len(), 1, "round {round}: {through:?}");
        let got = keys(&p, round);
        assert_eq!(got.len(), round, "{got:?}");
        assert_eq!(got[round - 1], format!("{round} {}", through[0]));
    }
}

/// The number of the question `Do you want to run step N?` with its two choices.
fn step(ask: &Value) -> Option<u32> {
    let n = ask["lines"].as_array()?.iter().find_map(|l| {
        let l = l.as_str()?.strip_prefix("Do you want to run step ")?;
        l.strip_suffix('?')?.parse().ok()
    });
    n.filter(|_| ask["choices"].as_array().is_some_and(|c| c.len() == 2))
}

/// The program puts another question in place of the first one by itself, again and again, while
/// answers come in. An answer that is sent when the server can know of the next question never gets to
/// it. One that is on its way at that moment does: nobody can call it back.
#[test]
fn a_question_that_changes_by_itself_gets_no_answer_of_another() {
    let home = Home::new("askflip");
    let srv = Server::start(&home);
    // Odd questions are harmless and are answered with 1, even ones with 2. It waits
    // 0.6 s for a key and then asks the next one. The time of the file `keys.N` says when question N was
    // on the screen.
    let mut p = agent(
        &home,
        &srv,
        "stty -icanon -echo min 0 time 6; i=0; while [ ! -e \"$LOG.stop\" ]; do i=$((i+1)); \
         printf '\\033[H\\033[2JDo you want to run step %s?\\n❯ 1. Yes\\n  2. No\\n' $i; : >\"$LOG.$i\"; \
         k=$(dd bs=1 count=1 2>/dev/null); [ -z \"$k\" ] || echo \"$i $k\" >>\"$LOG\"; \
         done; echo \"end $i\" >>\"$LOG\"; sleep 60",
    );
    let log = p.log.clone();
    let printed = move |n: u32| -> SystemTime {
        let file = log.with_extension(n.to_string());
        std::fs::metadata(file).unwrap().modified().unwrap()
    };
    // Somebody else looks all the time and notes when each question was there to be seen.
    let watching = Arc::new(AtomicBool::new(true));
    let watcher = {
        let (mut c, watching) = (srv.client(), watching.clone());
        std::thread::spawn(move || {
            let mut shown = HashMap::new();
            while watching.load(Ordering::Relaxed) {
                let l = c.call("attention.list", json!({ "needs": true }));
                if let Some(n) = step(&l["panes"][0]["ask"]) {
                    shown.entry(n).or_insert_with(SystemTime::now);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            shown
        })
    };
    // The question, the key and when it was sent, of each answer that got through.
    let mut sent: Vec<(u32, u32, SystemTime)> = Vec::new();
    let mut late = 0;
    let t = Instant::now();
    // On a slow computer hardly one of them is in time: it goes on until there are some of both.
    while t.elapsed() < Duration::from_secs(if sent.is_empty() || late == 0 { 60 } else { 10 }) {
        let l = p.c.call("attention.list", json!({ "needs": true }));
        let a = l["panes"][0]["ask"].clone();
        let Some(n) = step(&a) else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        // Some at once, some when the question has been replaced.
        std::thread::sleep(Duration::from_millis(u64::from(n * 170 % 700)));
        let key = if n % 2 == 1 { 1 } else { 2 };
        let at = SystemTime::now();
        let r = p.c.call_raw(
            "attention.answer",
            json!({ "target": p.id, "ask": a["id"], "choice": key.to_string() }),
        );
        if r["error"].is_null() {
            sent.push((n, key, at));
        } else {
            assert_eq!(r["error"]["code"], "conflict", "{r}");
            late += 1;
        }
    }
    watching.store(false, Ordering::Relaxed);
    let shown = watcher.join().unwrap();
    std::fs::write(p.log.with_extension("stop"), "").unwrap();
    let t = Instant::now();
    let got = loop {
        let s = std::fs::read_to_string(&p.log).unwrap();
        if s.contains("end ") {
            break s;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{s}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let got: Vec<(u32, u32)> = got
        .lines()
        .filter(|l| !l.starts_with("end"))
        .map(|l| l.split_once(' ').unwrap())
        .map(|(i, k)| (i.parse().unwrap(), k.parse().unwrap()))
        .collect();
    // How long this computer needs to show a question that has been printed.
    let took = |n: &u32| shown[n].duration_since(printed(*n)).unwrap_or_default();
    let slowest = shown.keys().map(took).max().unwrap_or_default();
    println!(
        "{} sent, {late} too late, {} arrived; it took {} ms at most to show a printed question",
        sent.len(),
        got.len(),
        slowest.as_millis()
    );
    // They arrive in the order in which they were sent. The program may have ended before the last one.
    assert!(
        (got.len()..=got.len() + 1).contains(&sent.len()),
        "{got:?} of {sent:?}"
    );
    for (&(at, key), &(asked, choice, when)) in got.iter().zip(&sent) {
        assert_eq!(key, choice, "{got:?} of {sent:?}");
        if at == asked {
            continue;
        }
        // From `known` on the server knew better.
        let next = printed(asked + 1);
        let known = shown.get(&(asked + 1)).copied().unwrap_or(next + slowest);
        let after = |t: SystemTime| match t.duration_since(next) {
            Ok(d) => format!("{} ms after", d.as_millis()),
            Err(e) => format!("{} ms before", e.duration().as_millis()),
        };
        let what = format!(
            "the answer to question {asked} got to question {at}: sent {} the next one was printed, which \
             was there to be seen {} it was printed",
            after(when),
            after(known)
        );
        println!("{what}");
        assert!(when <= known, "{what}");
    }
    assert!(
        !sent.is_empty() && late > 0,
        "{} sent, {late} too late",
        sent.len()
    );
}

/// `[y/n]` of a program that takes the key without Enter, and asks the next thing at once. The Enter that
/// follows an answer would take the next question's default.
#[test]
fn the_enter_of_an_answer_does_not_answer_the_next_question() {
    for (name, next, want) in [
        (
            "askenter2",
            "\\nRemove all your files? [Y/n] ",
            "all your files?",
        ),
        // The same line in the same place: that it was printed once more says that the key was taken.
        (
            "askenter3",
            "\\r\\033[KRemove the old build? [y/n] ",
            "old build?",
        ),
    ] {
        let home = Home::new(name);
        let srv = Server::start(&home);
        let mut p = agent(
            &home,
            &srv,
            &format!(
                "stty -icanon -echo min 1; printf 'Remove the old build? [y/n] '; \
                 k=$(dd bs=1 count=1 2>/dev/null); echo \"first $k\" >>\"$LOG\"; printf '{next}'; \
                 k=$(dd bs=1 count=1 2>/dev/null | od -An -tx1); echo \"second$k\" >>\"$LOG\"; sleep 60"
            ),
        );
        let a = asked(&mut p.c, "old build?");
        p.c.call(
            "attention.answer",
            json!({ "target": p.id, "ask": a["id"], "choice": "y" }),
        );
        assert_eq!(keys(&p, 1), ["first y"], "{name}");
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(
            keys(&p, 1),
            ["first y"],
            "{name}: nobody answered the second"
        );
        let b = asked(&mut p.c, want);
        assert_ne!(a["id"], b["id"], "{name}");
    }
}

/// The other kind reads a line: there Enter is part of the answer, also when the question fills the row
/// and the answer wraps.
#[test]
fn a_question_that_takes_a_line_gets_its_enter() {
    for (name, cols, echo) in [
        ("askl1", 80, "echo"),
        ("askl2", 28, "echo"),
        ("askl3", 80, "-echo"),
    ] {
        let home = Home::new(name);
        let srv = Server::start(&home);
        // 28 characters, the cursor waits behind them.
        let mut p = agent(
            &home,
            &srv,
            &format!(
                "stty {echo}; while [ ! -e \"$LOG.go\" ]; do sleep 0.05; done; \
                 printf 'Remove the old one? [yes/no]'; read -r l; echo \"line $l\" >>\"$LOG\"; sleep 60"
            ),
        );
        p.c.call(
            "pane.resize",
            json!({ "target": p.id, "cols": cols, "rows": 24 }),
        );
        std::fs::write(p.log.with_extension("go"), "").unwrap();
        let a = asked(&mut p.c, "[yes/no]");
        p.c.call(
            "attention.answer",
            json!({ "target": p.id, "ask": a["id"], "choice": "yes" }),
        );
        assert_eq!(keys(&p, 1), ["line yes"], "{name}");
    }
}
