//! Find in all panes (`search.scrollback`) in a server that is busy: a hundred panes, output while it
//! searches, and panes that are closed in the middle of it. What it says has to be true of every pane that
//! was there the whole time, and nobody else may have to wait for it.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PANES: usize = 100;
const NEEDLES: usize = 200;
const NEWEST: usize = 5;

/// What one answer says, checked for itself: hits of a pane come together, oldest first, and `span` marks
/// the pattern in the text.
fn hits(r: &Value) -> BTreeMap<String, (u64, Vec<String>)> {
    let mut all: BTreeMap<String, (u64, Vec<String>)> = BTreeMap::new();
    let mut last: (String, i64) = (String::new(), 0);
    for m in r["matches"].as_array().unwrap() {
        let pane = m["pane"].as_str().unwrap().to_string();
        let line = m["line"].as_i64().unwrap();
        let text = m["text"].as_str().unwrap();
        let span = |i: usize| m["span"][i].as_u64().unwrap() as usize;
        assert_eq!(&text[span(0)..span(1)], "needle", "{m}");
        assert_eq!(
            text.chars().take_while(|c| *c != 'n').count() as u64,
            m["col"],
            "{m}"
        );
        if last.0 == pane {
            assert!(line > last.1, "{m} after line {}", last.1);
        } else {
            assert!(!all.contains_key(&pane), "{pane} is in two places");
        }
        last = (pane.clone(), line);
        all.entry(pane).or_default().1.push(text.to_string());
    }
    for (pane, n) in r["counts"].as_object().unwrap() {
        all.get_mut(pane).expect("a count without a hit").0 = n.as_u64().unwrap();
    }
    all
}

#[test]
fn a_hundred_panes_with_output_and_closing_panes() {
    let home = Home::new("find100");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let mut ids = Vec::new();
    for i in 0..PANES {
        // Every third goes on printing: a hundred lines a second, some of them hits of their own.
        let more = if i % 3 == 0 {
            "n=0; while :; do n=$((n+1)); echo \"$n goes on\"; [ $((n % 50)) != 0 ] || echo \"9 needle late\"; sleep 0.01; done"
        } else {
            "exec cat"
        };
        let script = format!(
            "i=0; while [ $i -lt {NEEDLES} ]; do echo \"{i} needle $i\"; echo \"hay $i\"; i=$((i+1)); done; echo READY; {more}"
        );
        let r = c.call(
            "session.create",
            json!({ "name": format!("s{i}"), "command": ["/bin/bash", "-c", script] }),
        );
        ids.push(r["pane"]["id"].as_str().unwrap().to_string());
    }
    for id in &ids {
        c.wait_text(id, "READY", 60);
    }

    let stop = Arc::new(AtomicBool::new(false));
    // When a pane was closed: an answer to a question from before that may still have it.
    let closed: Arc<Mutex<BTreeMap<String, Instant>>> = Arc::default();
    // Those that are being closed: from then on an answer may be without it.
    let closing: Arc<Mutex<BTreeSet<String>>> = Arc::default();
    let searchers: Vec<_> = (0..4)
        .map(|_| {
            let (mut c, stop, closed, ids) =
                (srv.client(), stop.clone(), closed.clone(), ids.clone());
            let closing = closing.clone();
            std::thread::spawn(move || {
                let mut done = 0;
                let mut slowest = Duration::ZERO;
                while !stop.load(Ordering::SeqCst) {
                    let began = Instant::now();
                    let r = c.call(
                        "search.scrollback",
                        json!({ "pattern": "needle", "literal": true, "per_pane": NEWEST }),
                    );
                    slowest = slowest.max(began.elapsed());
                    let found = hits(&r);
                    let gone = closed.lock().unwrap().clone();
                    let going = closing.lock().unwrap().clone();
                    for (i, id) in ids.iter().enumerate() {
                        match (found.get(id), gone.get(id)) {
                            // Closed before the question was asked.
                            (Some(_), Some(at)) => assert!(*at >= began, "{id} is closed"),
                            (None, Some(_)) => {}
                            (None, None) => assert!(going.contains(id), "{id} is missing"),
                            (Some((n, texts)), None) => {
                                assert_eq!(texts.len(), NEWEST, "{id}");
                                if i % 3 == 0 {
                                    assert!(*n >= NEEDLES as u64, "{id}: {n}");
                                } else {
                                    assert_eq!(*n, NEEDLES as u64, "{id}");
                                    let want: Vec<_> = (NEEDLES - NEWEST..NEEDLES)
                                        .map(|k| format!("{i} needle {k}"))
                                        .collect();
                                    assert_eq!(*texts, want, "{id}");
                                }
                            }
                        }
                    }
                    done += 1;
                }
                (done, slowest)
            })
        })
        .collect();

    // Meanwhile panes are closed, and somebody types.
    let mut typed = Duration::ZERO;
    for k in 0..25 {
        let gone = &ids[k * 4];
        closing.lock().unwrap().insert(gone.clone());
        c.call("pane.close", json!({ "target": gone }));
        closed.lock().unwrap().insert(gone.clone(), Instant::now());
        let to = ids[k * 4 + 1..]
            .iter()
            .zip(k * 4 + 1..)
            .find(|(_, i)| i % 3 != 0 && i % 4 != 0);
        let to = to.unwrap().0;
        let t = Instant::now();
        c.call(
            "pane.input",
            json!({ "target": to, "data": format!("typed-{k}\n") }),
        );
        c.wait_text(to, &format!("typed-{k}"), 20);
        typed = typed.max(t.elapsed());
        std::thread::sleep(Duration::from_millis(60));
    }
    stop.store(true, Ordering::SeqCst);
    let mut searches = 0;
    let mut slowest = Duration::ZERO;
    for s in searchers {
        let (n, t) = s.join().unwrap();
        searches += n;
        slowest = slowest.max(t);
    }
    println!("{searches} searches, the slowest {slowest:?}; typing to echo at most {typed:?}");
    assert!(searches >= 4, "{searches}");

    // Afterwards the answer is exact again, and what was closed is not in it.
    let r = c.call(
        "search.scrollback",
        json!({ "pattern": "needle", "per_pane": 1 }),
    );
    assert_eq!(hits(&r).len(), PANES - 25);
    assert_eq!(r["panes"], PANES - 25, "{}", r["panes"]);
}

/// The lines it reads scroll out of a full scrollback while it reads them. A line it names is one the pane
/// had, once, and in order.
#[test]
fn lines_that_scroll_away_during_the_search() {
    let home = Home::new("findscroll");
    std::fs::write(
        home.dir.join("init.lua"),
        "ladybird.set { scrollback_lines = 3000 }\n",
    )
    .unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call(
        "session.create",
        json!({ "command": ["/bin/bash", "-c", "n=0; while :; do n=$((n+1)); echo \"needle $n\"; done"] }),
    );
    assert!(r["pane"]["id"].is_string(), "{r}");
    // Until the scrollback is full, and every new line pushes one out.
    let t = Instant::now();
    loop {
        let r = c.call(
            "search.scrollback",
            json!({ "pattern": "needle", "limit": 1 }),
        );
        if r["matches"][0]["line"].as_i64().is_some_and(|l| l > 0) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "{r}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut before = 0;
    let mut most = 0;
    for _ in 0..40 {
        let r = c.call(
            "search.scrollback",
            json!({ "pattern": "^needle \\d+$", "limit": 10000 }),
        );
        let numbers: Vec<(i64, u64)> = r["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                let text = m["text"].as_str().unwrap();
                (
                    m["line"].as_i64().unwrap(),
                    text.strip_prefix("needle ").unwrap().parse().unwrap(),
                )
            })
            .collect();
        // The newest line may be only half printed: `needle 40` of `needle 4012`.
        let (&newest, whole) = numbers.split_last().expect("the pane is full of them");
        let &(line, n) = whole.last().expect("more than one");
        assert!(newest.0 > line, "{newest:?} after line {line}");
        let due = (n + (newest.0 - line) as u64).to_string();
        assert!(
            due.starts_with(&newest.1.to_string()),
            "{newest:?}, not {due}"
        );
        for w in whole.windows(2) {
            assert!(w[0].0 < w[1].0, "{w:?}");
            // One line for each number: the distance is the same.
            assert_eq!(w[1].0 - w[0].0, w[1].1 as i64 - w[0].1 as i64, "{w:?}");
        }
        let last = n;
        assert!(last >= before);
        before = last;
        most = most.max(numbers.len());
    }
    assert!(most > 2000, "{most}");
}
