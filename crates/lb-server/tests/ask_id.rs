//! One question has one id (docs/attention.md, "Answering"): from the first `attention.list` that offers it until
//! it is answered or gone. Real programs ask in panes of a real `ladybirdd`. Some clients fetch the
//! list as fast as they can, others only when an event says so, as the page of a phone does.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Keeps every core busy twice over until it is dropped.
struct Load {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Load {
    fn new() -> Load {
        let stop = Arc::new(AtomicBool::new(false));
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let threads = (0..cores * 2)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let mut x = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        for _ in 0..10_000 {
                            x = std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005) + 1);
                        }
                    }
                })
            })
            .collect();
        Load { stop, threads }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// One id of a question, as all lists of one client showed it.
struct Shown {
    id: String,
    first: Instant,
    /// When the last list with it was asked for.
    last: Instant,
    lists: usize,
    /// The question and both of its answers were there.
    whole: bool,
}

/// (pane, step) -> its ids, in the order they came.
type Seen = BTreeMap<(String, usize), Vec<Shown>>;

fn step_of(ask: &Value) -> Option<usize> {
    ask["lines"].as_array()?.iter().find_map(|l| {
        let (_, l) = l.as_str()?.split_once("step")?;
        let digits = l.chars().take_while(char::is_ascii_digit).count();
        l[..digits].parse().ok()
    })
}

fn whole(ask: &Value) -> bool {
    let text = ask["lines"].to_string();
    ask["choices"].as_array().is_some_and(|c| c.len() == 2)
        && (text.contains("Do you want to proceed?") || text.contains("[y/N]"))
}

/// Fetches the list again and again, and notes every id.
fn watch(mut c: Client, stop: Arc<AtomicBool>) -> JoinHandle<(Seen, usize)> {
    std::thread::spawn(move || {
        let mut seen = Seen::new();
        let mut lists = 0;
        while !stop.load(Ordering::Relaxed) {
            let asked = Instant::now();
            let l = c.call("attention.list", json!({ "needs": true }));
            lists += 1;
            for row in l["panes"].as_array().unwrap() {
                let ask = &row["ask"];
                let Some(id) = ask["id"].as_str() else {
                    continue;
                };
                // Without its step it is nothing the program meant to ask.
                let key = (
                    row["pane"].as_str().unwrap().to_string(),
                    step_of(ask).unwrap_or(0),
                );
                let ids = seen.entry(key).or_default();
                match ids.last_mut() {
                    Some(s) if s.id == id => {
                        s.last = asked;
                        s.lists += 1;
                        s.whole &= whole(ask);
                    }
                    _ => ids.push(Shown {
                        id: id.to_string(),
                        first: asked,
                        last: asked,
                        lists: 1,
                        whole: whole(ask),
                    }),
                }
            }
        }
        (seen, lists)
    })
}

/// A program that asks step after step, and what it wrote down: `<step> <key>`.
struct Program {
    kind: &'static str,
    pane: String,
    log: PathBuf,
}

impl Program {
    /// `$LOG` is the file it writes to, `$N` the number of steps.
    fn start(home: &Home, c: &mut Client, kind: &'static str, script: &str, n: usize) -> Program {
        let log = home.dir.join(kind);
        std::fs::write(&log, "").unwrap();
        let r = c.call(
            "run",
            json!({
                "command": ["/bin/bash", "-c", script],
                "env": { "LOG": log.to_str().unwrap(), "N": n.to_string() },
                "agent": "claude",
                "label": kind,
            }),
        );
        let pane = r["pane"]["id"].as_str().unwrap().to_string();
        Program { kind, pane, log }
    }

    fn keys(&self) -> Vec<(usize, String)> {
        std::fs::read_to_string(&self.log)
            .unwrap()
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(i, k)| (i.parse().unwrap(), k.to_string()))
            .collect()
    }

    fn done(&self) -> bool {
        std::fs::read_to_string(&self.log).unwrap().contains("end")
    }
}

/// What a phone did: the accepted answers (step -> key, when), and what went wrong.
#[derive(Default)]
struct Told {
    answers: BTreeMap<usize, (String, Instant)>,
    wrong: Vec<String>,
}

/// Looks only when an event says that something changed in its pane, answers with the first id it
/// was given, some at once and some late, and then taps a second time.
fn phone(srv: &Server, p: &Program) -> JoinHandle<Told> {
    let (mut c, mut events) = (srv.client(), srv.client());
    events.call("events.subscribe", json!({ "kinds": ["pane.attention"] }));
    events
        .s
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let p = Program {
        kind: p.kind,
        pane: p.pane.clone(),
        log: p.log.clone(),
    };
    std::thread::spawn(move || {
        let mut told = Told::default();
        let row = |c: &mut Client| -> Value {
            let l = c.call("attention.list", json!({ "needs": true }));
            let rows = l["panes"].as_array().unwrap();
            let mine = rows.iter().find(|r| r["pane"] == p.pane.as_str());
            mine.map_or(Value::Null, |r| r["ask"].clone())
        };
        let send = |c: &mut Client, ask: &Value, key: &str| {
            c.call_raw(
                "attention.answer",
                json!({ "target": p.pane, "ask": ask["id"], "choice": key }),
            )
        };
        let mut last = 0;
        let mut news = Instant::now();
        let mut look = true;
        while !p.done() {
            assert!(
                news.elapsed() < Duration::from_secs(60),
                "{} stands still after step {last}: {:?}",
                p.kind,
                told.wrong
            );
            let next = events
                .backlog
                .pop_front()
                .or_else(|| events.try_read_frame());
            if let Some(Frame::Json(e)) = &next {
                look |= e["data"]["pane"] == p.pane.as_str();
            }
            // Nothing for a while: without an event nobody would have come to see it.
            let silent = next.is_none();
            if !look && !silent {
                continue;
            }
            let ask = row(&mut c);
            let step = step_of(&ask).unwrap_or(0);
            if !whole(&ask) || step <= last {
                look = false;
                continue;
            }
            // It can be on its way: the list is asked for on another connection.
            let until = Instant::now() + Duration::from_secs(3);
            while !look && Instant::now() < until {
                let next = events
                    .backlog
                    .pop_front()
                    .or_else(|| events.try_read_frame());
                if let Some(Frame::Json(e)) = &next {
                    look |= e["data"]["pane"] == p.pane.as_str();
                }
            }
            if !look {
                told.wrong.push(format!(
                    "{} step {step}: no event said that it is there",
                    p.kind
                ));
            }
            look = false;
            let shown = Instant::now();
            std::thread::sleep(Duration::from_millis((step * 137 % 700) as u64));
            let keys = if p.kind == "line" {
                ["y", "n"]
            } else {
                ["1", "2"]
            };
            let key = keys[usize::from(step.is_multiple_of(3))];
            let mut ask = ask;
            let mut r = send(&mut c, &ask, key);
            if !r["error"].is_null() {
                told.wrong.push(format!(
                    "{} step {step}: its id was refused {} ms after it was offered: {}",
                    p.kind,
                    shown.elapsed().as_millis(),
                    r["error"]
                ));
                // Go on all the same, with what is there now.
                while !r["error"].is_null() && step_of(&ask) == Some(step) {
                    ask = row(&mut c);
                    r = send(&mut c, &ask, key);
                }
            }
            told.answers.insert(step, (key.into(), Instant::now()));
            last = step;
            news = Instant::now();
            // The finger comes down again: with the old id, and with what a new list has.
            if send(&mut c, &ask, key)["error"]["code"] != "conflict" {
                told.wrong
                    .push(format!("{} step {step}: its id answered twice", p.kind));
            }
            for _ in 0..3 {
                let again = row(&mut c);
                if step_of(&again) == Some(step) && send(&mut c, &again, key)["error"].is_null() {
                    told.wrong.push(format!(
                        "{} step {step}: a second tap was taken, with another id",
                        p.kind
                    ));
                }
            }
        }
        told
    })
}

/// A menu like Claude's, about step `$i`.
const MENU: &str = "printf 'Do you want to proceed?\\n❯ 1. Yes\\n  2. No\\n'";
const KEY: &str = "k=$(dd bs=1 count=1 2>/dev/null); echo \"$i $k\" >>\"$LOG\"";

/// Dozens of questions of five kinds of programs, on a computer that has too much to do. While all
/// that goes on, no list may give a question a second id, offer half of one, or offer one that is
/// answered. No key may reach a question that it was not meant for.
#[test]
fn one_question_has_one_id_under_load() {
    const N: usize = 12;
    let home = Home::new("askid");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let command = "printf '\\033[H\\033[2JBash command\\n\\n  make step%s\\n\\n' $i";
    let chosen = MENU.replace("❯ 1", "  1").replace("  2", "❯ 2");
    let scripts = [
        // The next question is there at once.
        (
            "quick",
            format!(
                "stty -icanon -echo min 1; for ((i=1; i<=N; i++)); do {command}; {MENU}; {KEY}; done"
            ),
        ),
        // It thinks about each answer, and the question stays on the screen meanwhile.
        (
            "slow",
            format!(
                "stty -icanon -echo min 1; for ((i=1; i<=N; i++)); do {command}; {MENU}; {KEY}; sleep 0.8; done"
            ),
        ),
        // It marks what was chosen, draws all of it again, and only then thinks about it. No process has to
        // start for that but the last one: after 2 s with it the question would count as asked again.
        (
            "redraws",
            format!(
                "stty -icanon -echo min 1; for ((i=1; i<=N; i++)); do {command}; {MENU}; {KEY}; \
                 {command}; {chosen}; {command}; {MENU}; sleep 0.5; \
                 printf '\\033[H\\033[2JRunning it\\n'; done"
            ),
        ),
        // The question comes some time after what it is about.
        (
            "parts",
            format!(
                "stty -icanon -echo min 1; for ((i=1; i<=N; i++)); do {command}; sleep 0.15; {MENU}; {KEY}; done"
            ),
        ),
        // The answer is echoed behind it and takes Enter.
        (
            "line",
            "for ((i=1; i<=N; i++)); do printf '\\033[H\\033[2JOverwrite step%s.txt? [y/N] ' $i; \
             read -r k; echo \"$i $k\" >>\"$LOG\"; sleep 0.6; done"
                .to_string(),
        ),
    ];
    let load = Load::new();
    let programs: Vec<Program> = scripts
        .iter()
        .map(|(kind, s)| {
            let s = format!("{s}; echo end >>\"$LOG\"; sleep 60");
            Program::start(&home, &mut c, kind, &s, N)
        })
        .collect();
    let stop = Arc::new(AtomicBool::new(false));
    let watchers: Vec<_> = (0..3).map(|_| watch(srv.client(), stop.clone())).collect();
    let phones: Vec<_> = programs.iter().map(|p| phone(&srv, p)).collect();
    let told: Vec<Told> = phones.into_iter().map(|t| t.join().unwrap()).collect();
    stop.store(true, Ordering::Relaxed);
    let seen: Vec<(Seen, usize)> = watchers.into_iter().map(|t| t.join().unwrap()).collect();
    drop(load);

    let mut wrong: Vec<String> = Vec::new();
    let mut questions = 0;
    for (p, told) in programs.iter().zip(&told) {
        wrong.extend(told.wrong.iter().cloned());
        for (i, (step, key)) in p.keys().into_iter().enumerate() {
            questions += 1;
            assert_eq!(step, i + 1, "{}: {:?}", p.kind, p.keys());
            match told.answers.get(&step) {
                Some((k, _)) if *k == key => {}
                other => wrong.push(format!(
                    "{} step {step}: it got {key:?}, and the answer to it was {:?}",
                    p.kind,
                    other.map(|(k, _)| k)
                )),
            }
        }
    }
    for (seen, _) in &seen {
        for ((pane, step), ids) in seen {
            let i = programs.iter().position(|p| p.pane == *pane).unwrap();
            let kind = programs[i].kind;
            if ids.len() > 1 {
                let each: Vec<String> = ids
                    .iter()
                    .map(|s| {
                        format!(
                            "{} in {} lists from {} ms on",
                            &s.id[..8],
                            s.lists,
                            s.first.duration_since(ids[0].first).as_millis()
                        )
                    })
                    .collect();
                wrong.push(format!(
                    "{kind} step {step}: {} ids: {}",
                    ids.len(),
                    each.join(", ")
                ));
            }
            if ids.iter().any(|s| !s.whole) {
                wrong.push(format!(
                    "{kind} step {step}: offered before all of it was there"
                ));
            }
            let last = ids.iter().map(|s| s.last).max().unwrap();
            let answered = told[i].answers.get(step).map(|(_, at)| *at);
            if let Some(late) = answered.and_then(|at| last.checked_duration_since(at))
                && !late.is_zero()
            {
                wrong.push(format!(
                    "{kind} step {step}: still offered {} ms after its answer",
                    late.as_millis()
                ));
            }
        }
    }
    let lists: usize = seen.iter().map(|(_, n)| n).sum();
    println!(
        "{questions} questions in {lists} lists of {} clients",
        seen.len()
    );
    assert_eq!(questions, N * programs.len());
    assert!(
        wrong.is_empty(),
        "{} faults in {questions} questions and {lists} lists:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// The questions of the only pane, as one client sees them.
struct Desk {
    c: Client,
    pane: String,
    log: PathBuf,
    srv: Server,
    _home: Home,
}

impl Desk {
    /// Runs `script` as an agent. `$LOG` is the file it writes to.
    fn new(name: &str, script: &str) -> Desk {
        let home = Home::new(name);
        let srv = Server::start(&home);
        let mut c = srv.client();
        let p = Program::start(&home, &mut c, "program", script, 0);
        Desk {
            c,
            pane: p.pane,
            log: p.log,
            srv,
            _home: home,
        }
    }

    /// The next event about the pane. Panics when there is none, for `what`.
    fn news(&self) -> impl FnMut(&str) -> Value + use<> {
        let mut events = self.srv.client();
        events.call("events.subscribe", json!({ "kinds": ["pane.attention"] }));
        events
            .s
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        move |what| {
            let t = Instant::now();
            loop {
                let next = events
                    .backlog
                    .pop_front()
                    .or_else(|| events.try_read_frame());
                if let Some(Frame::Json(e)) = next {
                    return e["data"]["attention"].clone();
                }
                assert!(t.elapsed() < Duration::from_secs(10), "no event: {what}");
            }
        }
    }

    fn row(&mut self) -> Value {
        let l = self.c.call("attention.list", json!({}));
        l["panes"][0].clone()
    }

    /// The row of the pane once `is` holds.
    fn until(&mut self, what: &str, is: impl Fn(&Value) -> bool) -> Value {
        let t = Instant::now();
        loop {
            let r = self.row();
            if is(&r) {
                return r;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "{what}: {r}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn asked(&mut self) -> Value {
        self.until("no question", |r| r["ask"]["id"].is_string())["ask"].clone()
    }

    fn answer(&mut self, ask: &Value, key: &str) -> Value {
        self.c.call_raw(
            "attention.answer",
            json!({ "target": self.pane, "ask": ask["id"], "choice": key }),
        )
    }

    fn types(&mut self, keys: &str) {
        self.c
            .call("pane.input", json!({ "target": self.pane, "data": keys }));
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.c.call(
            "pane.resize",
            json!({ "target": self.pane, "cols": cols, "rows": rows }),
        );
    }

    /// Waits until the pane shows `last` below `first`.
    fn shows(&mut self, first: &str, last: &str) {
        let t = Instant::now();
        loop {
            let p = json!({ "target": self.pane });
            let s = self.c.call("pane.capture", p)["text"].to_string();
            if s.split_once(first).is_some_and(|(_, s)| s.contains(last)) {
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "no {first}: {s}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wrote(&self, lines: usize) -> Vec<String> {
        let t = Instant::now();
        loop {
            let s = std::fs::read_to_string(&self.log).unwrap();
            if s.lines().count() >= lines {
                return s.lines().map(String::from).collect();
            }
            assert!(t.elapsed() < Duration::from_secs(20), "only {s:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// A bell, a title, a notification, a clock, the same screen drawn once more, another size, another
/// window, somebody who looks at the other choice: the question is still the same one, for everybody
/// who looks at any moment. A higher screen brings back what the program has cleared, which ends in the
/// same question.
#[test]
fn what_happens_beside_a_question_does_not_change_its_id() {
    // One draws when it gets another size, one every second, and one never does.
    let programs = [
        ("askbeside", "DRAWS=1; "),
        ("askticks", "TICKS=1; "),
        ("askstill", ""),
    ];
    std::thread::scope(|s| {
        for (name, draws) in programs {
            s.spawn(move || beside(name, draws));
        }
    });
}

fn beside(name: &str, draws: &str) {
    // `read` comes back once a second, so that the shell gets to its trap. What a terminal reports is
    // no key for this program either.
    let script = "i=1; draw() { printf '\\033[H\\033[2JBash command\\n\\n  make step%s and then put everything in its place\\n\\n' $i; \
         printf 'Do you want to proceed?\\n%s 1. Yes\\n%s 2. No\\n' \"$one\" \"$two\"; }; \
         one=❯; two=' '; stty -echo; [ -z \"$DRAWS\" ] || trap draw WINCH; draw; \
         (while [ ! -e \"$LOG.go\" ]; do sleep 0.05; done; printf '\\a'; sleep 0.5; \
          printf '\\033]0;it waits\\a'; sleep 0.5; printf '\\033]9;needs your permission\\a'; sleep 0.5; printf '\\a'; \
          for s in 1 2 3 4 5 6; do printf '\\0337\\033[20;1H12:00:0%s  %s files\\0338' $s $((s * 7)); sleep 0.4; done; \
          draw; sleep 0.5; echo beside >>\"$LOG\") & \
         until [ \"$k\" = 1 ] || [ \"$k\" = 2 ]; do k=; read -rsn1 -t 1 k; [ -z \"$TICKS\" ] || draw; \
          case $k in A) one=❯; two=' '; draw;; B) one=' '; two=❯; draw;; esac; done; echo \"$i $k\" >>\"$LOG\"; sleep 60";
    let mut d = Desk::new(name, &format!("{draws}{script}"));
    let first = d.asked();
    let stop = Arc::new(AtomicBool::new(false));
    let watchers: Vec<_> = (0..2)
        .map(|_| watch(d.srv.client(), stop.clone()))
        .collect();
    std::fs::write(d.log.with_extension("go"), "").unwrap();
    // The other window, and the mouse on its way there.
    for report in ["\x1b[O", "\x1b[<35;3;4M\x1b[<35;4;4M", "\x1b[I"] {
        d.types(report);
        std::thread::sleep(Duration::from_millis(200));
    }
    d.wrote(1);
    // The arrows only move the mark.
    for (arrow, marked) in [("\x1b[B", "❯ 2. No"), ("\x1b[A", "❯ 1. Yes")] {
        d.types(arrow);
        d.until(marked, |r| r["ask"]["lines"].to_string().contains(marked));
    }
    for (cols, rows) in [(40, 30), (39, 24), (120, 50), (30, 12), (80, 24)] {
        d.resize(cols, rows);
        std::thread::sleep(Duration::from_millis(600));
    }
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(d.row()["attention"]["need"], "approval");
    stop.store(true, Ordering::Relaxed);
    for w in watchers {
        let (seen, lists) = w.join().unwrap();
        assert_eq!(seen.len(), 1, "{name}");
        let ids = seen.values().next().unwrap();
        let ids: Vec<(&str, usize)> = ids.iter().map(|s| (s.id.as_str(), s.lists)).collect();
        assert!(
            ids.len() == 1 && ids[0].0 == first["id"],
            "{name}: {first} {ids:?}"
        );
        println!("{name}: one id in {} of {lists} lists", ids[0].1);
    }
    // And the first id is the one that answers.
    let r = d.answer(&first, "1");
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(d.wrote(2)[1], "1 1");
}

/// Somebody at the pane types the moment a question is printed, before anybody had a look at it. The key was
/// for that one, whatever its program shows then, so nobody else may answer it while the program thinks.
#[test]
fn a_key_before_the_first_look_uses_the_question_up() {
    const STEPS: usize = 5;
    for (name, after) in [
        ("askfast1", ":"),
        ("askfast2", "printf '%s' \"$k\""),
        // Its menu once more.
        ("askfast3", "draw"),
    ] {
        let script = format!(
            "draw() {{ printf '\\033[H\\033[2JBash command\\n\\n  make step%s\\n\\n' $i; \
             printf 'Do you want to proceed?\\n❯ 1. Yes\\n  2. No\\n'; }}; \
             for i in {{1..{STEPS}}}; do draw; echo \"$i asks\" >>\"$LOG\"; read -rsn1 k; {after}; sleep 0.6; \
             echo \"$i $k\" >>\"$LOG\"; done; sleep 60"
        );
        let mut d = Desk::new(name, &script);
        for i in 1..=STEPS {
            d.wrote(2 * i - 1);
            // Whoever types there sees it through the server. On Linux it can still be on its way to it.
            let step = format!("make step{i}");
            d.shows(&step, "2. No");
            d.types("1");
            let mut lists = 0;
            loop {
                // What the program has written by now is older than the list.
                let done = d.wrote(0).len() >= 2 * i;
                let r = d.row();
                let asks = r["ask"]["lines"].to_string().contains(&step);
                assert!(!asks, "{name} {i}, list {lists}: {r}");
                if done {
                    break;
                }
                lists += 1;
            }
            assert!(lists > 0, "{name} {i}");
            assert_eq!(d.wrote(2 * i)[2 * i - 1], format!("{i} 1"), "{name}");
        }
    }
}

/// The same words are asked again and again: each time it is another question, and each gets the one
/// answer that was given to it.
#[test]
fn the_same_words_asked_again_have_another_id() {
    for (name, ask, between) in [
        // Below the last one, soon with a full screen.
        ("asksame1", "printf 'Overwrite it? [y/N] '; read -r k", ":"),
        // In the same place, after it has worked for a moment.
        (
            "asksame2",
            "printf '\\033[H\\033[2JDo you want to proceed?\\n❯ 1. Yes\\n  2. No\\n'; read -rsn1 k",
            "printf '\\033[H\\033[2J* Cooking (esc to interrupt)'; sleep 0.05",
        ),
    ] {
        let mut d = Desk::new(
            name,
            &format!(
                "for i in {{1..30}}; do {ask}; echo \"$i $k\" >>\"$LOG\"; {between}; done; sleep 60"
            ),
        );
        let mut ids: Vec<Value> = Vec::new();
        for i in 1..=30 {
            let last = ids.last().cloned();
            let r = d.until(&format!("{name} {i}: no question"), |r| {
                r["ask"]["id"].is_string() && Some(&r["ask"]["id"]) != last.as_ref()
            });
            let ask = r["ask"].clone();
            assert!(!ids.contains(&ask["id"]), "{name} {i}: {ask}");
            ids.push(ask["id"].clone());
            let key = ask["choices"][i % 2]["key"].as_str().unwrap().to_string();
            let r = d.answer(&ask, &key);
            assert!(r["error"].is_null(), "{name} {i}: {r}");
            let r = d.answer(&ask, &key);
            assert_eq!(r["error"]["code"], "conflict", "{name} {i}: {r}");
            let got = d.wrote(i);
            assert_eq!(
                (got.len(), &got[i - 1]),
                (i, &format!("{i} {key}")),
                "{name}"
            );
        }
    }
}

/// The program takes the answer and asks the same again in the same place. For 2 s that can as well be the
/// last question, drawn once more before the program gets to the answer. Then it is offered, though the program
/// says nothing else: it waits for the next key.
#[test]
fn the_same_question_in_the_same_place_is_offered_again_by_itself() {
    let head = "printf '\\033[H\\033[2JBash command\\n\\n  make\\n\\n'";
    let line = "printf '\\033[H\\033[2JOverwrite it? [y/N] '";
    let programs = [
        // At once, and nothing else was there in between.
        ("askagain1", format!("{head}; {MENU}"), ":"),
        // Its first rows stand there alone for so long that the screen settles without a question.
        ("askagain2", format!("{head}; $1; {MENU}"), "sleep 0.8"),
        // A line, which takes Enter.
        ("askagain3", line.to_string(), ":"),
    ];
    std::thread::scope(|s| {
        for (name, ask, wait) in &programs {
            s.spawn(move || {
                let key = match *name {
                    "askagain3" => "read -r k; echo \"$i $k\" >>\"$LOG\"",
                    _ => KEY,
                };
                let script = format!(
                    "stty -icanon -echo min 1; ask() {{ {ask}; }}; ask :; i=1; {key}; ask '{wait}'; i=2; {key}; sleep 60"
                );
                let mut d = Desk::new(name, &script);
                let first = d.asked();
                let mut told = d.news();
                let keys = match first["choices"][0]["key"].as_str() {
                    Some("1") => ["1", "2"],
                    _ => ["y", "n"],
                };
                let t = Instant::now();
                assert!(d.answer(&first, keys[0])["error"].is_null(), "{name}");
                // Somebody hears of it, and nobody was offered it before.
                let (second, after) = loop {
                    told(name);
                    let r = d.row();
                    let after = t.elapsed();
                    if r["ask"]["id"].is_string() {
                        break (r["ask"].clone(), after);
                    }
                    let r = d.answer(&first, keys[1]);
                    assert_eq!(r["error"]["code"], "conflict", "{name}: {r}");
                };
                assert!(after >= Duration::from_secs(2), "{name}: {after:?}");
                assert_eq!(second["lines"], first["lines"], "{name}");
                assert_eq!(second["wording"], first["wording"], "{name}");
                assert_ne!(second["id"], first["id"], "{name}");
                assert!(d.answer(&second, keys[1])["error"].is_null(), "{name}");
                let got = [format!("1 {}", keys[0]), format!("2 {}", keys[1])];
                assert_eq!(d.wrote(2), got, "{name}");
            });
        }
    });
}

/// The pane is too low for the question: what it is about has gone off the top, and all that can be seen of the
/// next one is the same. The program takes the first one back without a key, and asks the next. A tap that was meant
/// for the first one does not answer it.
#[test]
fn on_a_low_pane_the_next_question_has_another_id() {
    std::thread::scope(|s| {
        for (name, screen) in [("asklow1", ""), ("asklow2", "\\033[?1049h")] {
            s.spawn(move || {
                let script = format!(
                    "stty -icanon -echo min 1; until [ -e \"$LOG.0\" ]; do sleep 0.02; done; printf '{screen}'; \
                     for i in 1 2 2; do printf '\\033[H\\033[2JBash command\\n\\n  make step%s\\n\\n' $i; {MENU}; \
                     n=$((n + 1)); echo \"$n asks $i\" >>\"$LOG\"; [ $n = 3 ] || until [ -e \"$LOG.$n\" ]; do sleep 0.02; done; \
                     done; {KEY}; sleep 60"
                );
                let mut d = Desk::new(name, &script);
                let go = |d: &Desk, n: usize| {
                    std::fs::write(d.log.with_extension(n.to_string()), "").unwrap();
                };
                d.resize(60, 5);
                go(&d, 0);
                let first = d.asked();
                assert!(!first.to_string().contains("step1"), "{name}: {first}");
                go(&d, 1);
                d.wrote(2);
                // From the moment that the server has it on, nobody is offered the first one.
                d.until(&format!("{name}: it is still offered"), |r| {
                    r["ask"]["id"] != first["id"]
                });
                let r = d.answer(&first, "1");
                assert_eq!(r["error"]["code"], "conflict", "{name}: {r}");
                let second = d.asked();
                assert_ne!(second["id"], first["id"], "{name}");
                assert_ne!(second["wording"], first["wording"], "{name}");
                assert_eq!(second["lines"], first["lines"], "{name}");
                assert_eq!(second["cut"], "above", "{name}: {second}");
                // Drawn once more it is the same, though not all of it can be seen.
                go(&d, 2);
                d.wrote(3);
                std::thread::sleep(Duration::from_millis(1000));
                assert_eq!(d.asked()["id"], second["id"], "{name}");
                let r = d.answer(&first, "1");
                assert_eq!(r["error"]["code"], "conflict", "{name}: {r}");
                assert!(d.answer(&second, "2")["error"].is_null(), "{name}");
                assert_eq!(d.wrote(4)[3], "2 2", "{name}");
            });
        }
    });
}

/// A full-screen program leaves out what its pane has no room for. So there is nothing to answer until there is room again,
/// and then it is the same question, or another one that was asked meanwhile without a word.
#[test]
fn a_question_that_its_pane_is_too_low_for_is_not_offered() {
    // It looks at its size by itself, and draws again when that is another one or when it asks something else.
    let script = "stty -icanon -echo min 1; printf '\\033[?1049h'; \
         (while :; do h=$(stty size </dev/tty); h=${h% *}; i=1; [ ! -e \"$LOG.next\" ] || i=2; \
           if [ \"$h $i\" != \"$was\" ]; then was=\"$h $i\"; \
             set -- 'Bash command' '' \"  make step$i\" '' 'Do you want to proceed?' '❯ 1. Yes' '  2. No'; \
             while [ $# -ge \"$h\" ]; do shift; done; n=0; out='\\033[2J'; \
             for row; do n=$((n + 1)); out=\"$out\\033[$n;1H$row\"; done; \
             printf \"$out\\033[$h;1Hstep $i\"; echo \"drawn $h $i\" >>\"$LOG\"; fi; sleep 0.05; done) & \
         k=$(dd bs=1 count=1 2>/dev/null); kill $!; echo \"got $k\" >>\"$LOG\"; sleep 60";
    std::thread::scope(|s| {
        for (name, other) in [("askroom1", false), ("askroom2", true)] {
            s.spawn(move || {
                let mut d = Desk::new(name, script);
                let mut told = d.news();
                let first = d.asked();
                while told(name).is_null() {}
                d.resize(80, 5);
                let low = |r: &Value| r["low"] == true;
                let r = d.until(&format!("{name}: it is still offered"), low);
                assert_eq!((&r["drawing"], r.get("ask")), (&json!(true), None), "{r}");
                assert_eq!(r["attention"]["need"], "approval", "{name}: it still waits");
                // Whoever has it on hears of it.
                told("nothing to answer now");
                if other {
                    std::fs::write(d.log.with_extension("next"), "").unwrap();
                    while !d.wrote(3)[2].ends_with(" 2") {}
                }
                // For as long as the pane is that low.
                let t = Instant::now();
                while t.elapsed() < Duration::from_millis(1500) {
                    let r = d.answer(&first, "1");
                    assert_eq!(r["error"]["code"], "conflict", "{name}: {r}");
                    let r = d.row();
                    assert!(r["ask"].is_null() && r["low"] == true, "{name}: {r}");
                }
                d.resize(80, 24);
                told("there is room again");
                let now = d.asked();
                let step = if other { "make step2" } else { "make step1" };
                assert!(now["lines"].to_string().contains(step), "{name}: {now}");
                assert_eq!(now["id"] != first["id"], other, "{name}: {now}");
                if other {
                    let r = d.answer(&first, "1");
                    assert_eq!(r["error"]["code"], "conflict", "{name}: {r}");
                }
                assert!(d.answer(&now, "2")["error"].is_null(), "{name}");
                let got = d.wrote(if other { 5 } else { 4 });
                assert_eq!(got.last().unwrap(), "got 2", "{name}: {got:?}");
            });
        }
    });
}

/// A pane that waits has a question to answer, has its answer, or is still drawing: the list says which,
/// and an event tells of each change.
#[test]
fn the_list_says_why_there_is_nothing_to_answer() {
    let mut d = Desk::new(
        "askwhy",
        // It never stops to print, not even to start a process: that takes longer than a screen needs to settle
        // when the computer is busy.
        "stty -icanon -echo min 1; printf '\\033]7711;status=waiting\\a'; \
         while [ ! -e \"$LOG.go\" ]; do for ((i = 0; i < 1000; i++)); do :; done; printf '\\033[HOne moment %s' $((++n)); done; \
         printf '\\033[H\\033[2JDo you want to run step1?\\n❯ 1. Yes\\n  2. No\\n'; \
         k=$(dd bs=1 count=1 2>/dev/null); echo \"1 $k\" >>\"$LOG\"; while [ ! -e \"$LOG.on\" ]; do sleep 0.05; done; \
         printf '\\033]7711;status=working\\a\\033[H\\033[2Jon it'; sleep 60",
    );
    let mut told = d.news();
    let r = d.until("does not wait", |r| r["attention"]["need"] == "approval");
    assert_eq!((&r["drawing"], r.get("ask")), (&json!(true), None), "{r}");
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(d.row()["drawing"], true, "it has never settled");
    while d.row()["ask"].is_null() {
        std::fs::write(d.log.with_extension("go"), "").unwrap();
        told("the question");
    }
    let ask = d.asked();
    assert_eq!(ask["choices"].as_array().unwrap().len(), 2, "{ask}");
    assert!(d.answer(&ask, "1")["error"].is_null());
    assert_eq!(told("the answer")["need"], "approval");
    let r = d.row();
    assert_eq!((&r["answered"], r.get("ask")), (&json!(true), None), "{r}");
    let e = d.answer(&ask, "2");
    assert_eq!(e["error"]["code"], "conflict", "{e}");
    std::fs::write(d.log.with_extension("on"), "").unwrap();
    assert_eq!(told("the end").get("need"), None);
    let r = d.row();
    assert!(r.get("answered").is_none() && r.get("ask").is_none(), "{r}");
    assert_eq!(d.wrote(1), ["1 1"]);
}
