//! `lbfuzz`: a small mutation fuzzer for the stable toolchain (cargo-fuzz needs nightly).
//!
//! ```text
//! nice -n 15 cargo run --release -p lb_fuzz --bin lbfuzz -- <target|all> [--secs N] [--seed S] [--max-len N]
//! ```
//! Seeds come from `fuzz/corpus/<target>/` plus a built-in dictionary of escape sequences,
//! JSON and HTTP fragments. Each iteration mutates a seed (bit flips, byte edits, dictionary
//! inserts, splices, repeats, truncation) and runs the target under `catch_unwind`. A panic is
//! saved as `fuzz/corpus/<target>/crash-<hash>` (minimised by deletion first) and the run goes on;
//! the exit status is 1 if anything crashed. A slow input (over 2 s) is saved as `slow-<hash>`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DICT: &[&[u8]] = &[
    b"\x1b[",
    b"\x1b]",
    b"\x1bP",
    b"\x1b_",
    b"\x1b^",
    b"\x1b\\",
    b"\x07",
    b"\x9b",
    b"\x9d",
    b"\x1b[?1049h",
    b"\x1b[?1049l",
    b"\x1b[?2026h",
    b"\x1b[?2026l",
    b"\x1b[?2004h",
    b"\x1b]8;;",
    b"\x1b]8;id=1;http://x/\x07",
    b"\x1b]52;c;",
    b"\x1b]52;c;?\x07",
    b"\x1b]0;t\x07",
    b"\x1b]7;file://h/tmp\x07",
    b"\x1b]133;A\x07",
    b"\x1b]133;D;1\x07",
    b"\x1b]7711;status=working\x07",
    b"\x1b]7711;resume=claude --continue\x07",
    b"\x1b]9;hi\x07",
    b"\x1b]777;notify;a;b\x07",
    b"\x1b[21t",
    b"\x1b[14t",
    b"\x1b[18t",
    b"\x1bP$qm\x1b\\",
    b"\x1b[>4;2m",
    b"\x1b[?u",
    b"\x1b[>31u",
    b"\x1b[<u",
    b"\x1b[6n",
    b"\x1b[c",
    b"\x1b[>c",
    b"\x1b[?25$p",
    b"\x1b[38;2;1;2;3m",
    b"\x1b[4:3m",
    b"\x1b[58;5;9m",
    b"\x1b[1;99999r",
    b"\x1b[99999@",
    b"\x1b[200~",
    b"\x1b[201~",
    b"\x1b_Ga=T,f=100;\x1b\\",
    b"\x1b#8",
    b"\x1bc",
    // States a snapshot must carry over: saved cursors, both screens, charsets, pending wraps,
    // split glyphs, regions, stacks.
    b"\x1b7",
    b"\x1b8",
    b"\x1bM",
    b"\x1bD",
    b"\x1bE",
    b"\x1b[?47h",
    b"\x1b[?47l",
    b"\x1b[?7l",
    b"\x1b[?7h",
    b"\x1b[?6h",
    b"\x1b[?6l",
    b"\x1b[2;3r",
    b"\x1b[r",
    b"\x1b[4h",
    b"\x1b[4l",
    b"\x1b[J",
    b"\x1b[2J",
    b"\x1b[3J",
    b"\x1b[K",
    b"\x1b[1K",
    b"\x1b[H",
    b"\x1b[3b",
    b"\x1b[2@",
    b"\x1b[P",
    b"\x1b[2X",
    b"\x1b[L",
    b"\x1b[M",
    b"\x1b[S",
    b"\x1b[T",
    b"\x1b[3g",
    b"\x1bH",
    b"\x1b[Z",
    b"\x1b[41m",
    b"\x1b[m",
    b"\x1b)0\x0e",
    b"\x1b*0\x1bn",
    b"\x1b+0\x1bO",
    b"\x0f",
    b"\x1b[22t",
    b"\x1b[23t",
    b"\x1b[!p",
    // Left and right margins, protection, rectangles, columns, national sets, saved modes.
    b"\x1b[?69h\x1b[2;4s",
    b"\x1b[?69l",
    b"\x1b[s",
    b"\x1b[1\"q",
    b"\x1b[\"q",
    b"\x1bV",
    b"\x1bW",
    b"\x1b[?J",
    b"\x1b[?1K",
    b"\x1b[1;2;3;4$z",
    b"\x1b[1;2;3;4${",
    b"\x1b[42;1;2;3;4$x",
    b"\x1b[1;1;2;3;1;2;2$v",
    b"\x1b[2'}",
    b"\x1b['~",
    b"\x1b6",
    b"\x1b9",
    b"\x1b[?45h",
    b"\x1b[?1045h",
    b"\x1b[?42h\x1b(K",
    b"\x1b(A",
    b"\x1b[?6;7;69s",
    b"\x1b[?6;7;69r",
    b"\x1b[2e",
    b"\x1b[3a",
    b"\x1b_Ga=T,f=24,s=1,v=1,c=2,r=3,i=1;AAAA\x1b\\",
    b"\x1b_Ga=T,f=24,s=1,v=2,m=1;AAAA\x1b\\",
    b"\x1bP0;1q#1;2;9;9;9#1~~-~~\x1b\\",
    b"\x1b]1337;MultipartFile=inline=1:\x07",
    "\u{1F1F0}".as_bytes(),
    "\u{1F1F7}".as_bytes(),
    "\u{1F468}\u{200D}".as_bytes(),
    "\u{2764}\u{FE0F}".as_bytes(),
    b"\r\n",
    b"\t",
    b"\x08",
    "中".as_bytes(),
    "👍🏽".as_bytes(),
    "e\u{301}".as_bytes(),
    b"\xf0\x9f",
    b"\xed\xa0\x80",
    b"\xff",
    br#"{"id":1,"method":"pane.input","params":{"target":"p1","data_b64":"aGk="}}"#,
    br#"{"id":2,"method":"state.get"}"#,
    br#""params":"#,
    br#"{"#,
    br#"}"#,
    br#"[["#,
    br#"\u0000"#,
    br#"1e999"#,
    br#"-0"#,
    br#""\ud800""#,
    b"J\x02\x00\x00\x00{}",
    b"B\x05\x00\x00\x00\x02\x01\x00\x00\x00",
    b"GET /ws?token=",
    b" HTTP/1.1\r\n",
    b"Host: localhost:7711\r\n",
    b"Origin: https://e\r\n",
    b"Upgrade: websocket\r\n",
    b"\r\n\r\n",
    b"https://",
    b"file:///",
    b"mailto:",
    b"www.",
    b"src/main.rs:42:9",
    b"(12,3)",
    b"../",
    b"..\\",
    b"\\",
    b"/",
    b"\x00",
    b".",
    "\u{202e}".as_bytes(),
    b"lb.bind(\"cmd+d\",\"split.right\")\n",
    b"lb.set{theme=1}\n",
    b"ladybird.mode(\"x\",{{}})\n",
    b"lb.action(\"a\",\"b\",function() end)\n",
    b"local t={} t[1]=t\n",
    b"lb.on(\"pane.status\",print)\n",
    b"lb.resume_rule(\"c\",{\"c\"})\n",
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn hash(d: &[u8]) -> u64 {
    d.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    })
}

fn mutate(rng: &mut Rng, seeds: &[Vec<u8>], base: &[u8], max_len: usize) -> Vec<u8> {
    let mut v = base.to_vec();
    for _ in 0..1 + rng.below(8) {
        let len = v.len();
        match rng.below(10) {
            0 if len > 0 => {
                let i = rng.below(len);
                v[i] ^= 1 << rng.below(8);
            }
            1 if len > 0 => {
                let i = rng.below(len);
                v[i] = rng.next() as u8;
            }
            2 => {
                let i = rng.below(len + 1);
                v.insert(i, rng.next() as u8);
            }
            3 if len > 0 => {
                let i = rng.below(len);
                let n = 1 + rng.below((len - i).min(16));
                v.drain(i..i + n);
            }
            4 | 5 => {
                let i = rng.below(len + 1);
                let d = DICT[rng.below(DICT.len())];
                v.splice(i..i, d.iter().copied());
            }
            6 if !seeds.is_empty() => {
                let o = &seeds[rng.below(seeds.len())];
                if !o.is_empty() {
                    let a = rng.below(o.len());
                    let b = a + rng.below(o.len() - a + 1);
                    let i = rng.below(len + 1);
                    v.splice(i..i, o[a..b].iter().copied());
                }
            }
            7 if len > 0 => {
                let a = rng.below(len);
                let b = (a + 1 + rng.below(32)).min(len);
                let piece = v[a..b].to_vec();
                for _ in 0..1 + rng.below(20) {
                    v.splice(b..b, piece.iter().copied());
                }
            }
            8 if len > 0 => v.truncate(rng.below(len)),
            _ => {
                let i = rng.below(len + 1);
                let n = rng.below(5);
                let num = [
                    b"0".as_slice(),
                    b"1",
                    b"65535",
                    b"4294967296",
                    b";",
                    b":",
                    b"?",
                    b"-1",
                ][n];
                v.splice(i..i, num.iter().copied());
            }
        }
    }
    v.truncate(max_len);
    v
}

fn crashes(f: fn(&[u8]), d: &[u8]) -> bool {
    catch_unwind(AssertUnwindSafe(|| f(d))).is_err()
}

/// Shrink by deleting chunks while it still crashes (bounded effort).
fn minimise(f: fn(&[u8]), mut d: Vec<u8>) -> Vec<u8> {
    let mut chunk = d.len() / 2;
    let deadline = Instant::now() + Duration::from_secs(20);
    while chunk > 0 && Instant::now() < deadline {
        let mut i = 0;
        while i + chunk <= d.len() {
            let mut t = d.clone();
            t.drain(i..i + chunk);
            if crashes(f, &t) {
                d = t;
            } else {
                i += chunk;
            }
        }
        chunk /= 2;
    }
    d
}

fn load(dir: &Path) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .collect();
    v.sort();
    v
}

fn run(name: &str, f: fn(&[u8]), corpus: &Path, secs: u64, seed: u64, max_len: usize) -> usize {
    let dir = corpus.join(name);
    let _ = std::fs::create_dir_all(&dir);
    let mut seeds = load(&dir);
    if seeds.is_empty() {
        seeds.push(Vec::new());
    }
    let mut rng = Rng(seed | 1);
    let start = Instant::now();
    let (mut iters, mut found) = (0u64, 0usize);
    let mut seen = std::collections::HashSet::new();
    while start.elapsed() < Duration::from_secs(secs) {
        let base = seeds[rng.below(seeds.len())].clone();
        let input = mutate(&mut rng, &seeds, &base, max_len);
        let t0 = Instant::now();
        let bad = crashes(f, &input);
        let took = t0.elapsed();
        iters += 1;
        if bad {
            let m = minimise(f, input);
            let h = hash(&m);
            if seen.insert(h) {
                found += 1;
                let p = dir.join(format!("crash-{h:016x}"));
                let _ = std::fs::write(&p, &m);
                eprintln!("[{name}] CRASH saved {} ({} bytes)", p.display(), m.len());
            }
        } else if took > Duration::from_secs(2) {
            let p = dir.join(format!("slow-{:016x}", hash(&input)));
            let _ = std::fs::write(&p, &input);
            eprintln!("[{name}] SLOW ({took:?}) saved {}", p.display());
        } else if rng.below(64) == 0 && seeds.len() < 4096 {
            // No coverage feedback: keep a sample of mutants to diversify the pool (memory only).
            seeds.push(input);
        }
    }
    eprintln!(
        "[{name}] {iters} execs in {:.1}s ({:.0}/s), {found} new crashes",
        start.elapsed().as_secs_f64(),
        iters as f64 / start.elapsed().as_secs_f64()
    );
    found
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `lbfuzz <target> --replay FILE...`: run inputs with the normal panic message.
    if let Some(i) = args.iter().position(|a| a == "--replay") {
        let Some(f) = args.first().and_then(|t| lb_fuzz::target(t)) else {
            eprintln!("usage: lbfuzz <target> --replay FILE...");
            std::process::exit(2);
        };
        let mut bad = 0;
        for p in &args[i + 1..] {
            let d = std::fs::read(p).unwrap_or_default();
            eprintln!(
                "== {p} ({} bytes): {:?}",
                d.len(),
                String::from_utf8_lossy(&d)
            );
            if crashes(f, &d) {
                bad += 1;
            }
        }
        std::process::exit(i32::from(bad > 0));
    }
    let mut target = None;
    let (mut secs, mut seed, mut max_len) = (60u64, 0x5eed_1ad1_b12du64, 4096usize);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--secs" => secs = it.next().and_then(|s| s.parse().ok()).unwrap_or(secs),
            "--seed" => seed = it.next().and_then(|s| s.parse().ok()).unwrap_or(seed),
            "--max-len" => max_len = it.next().and_then(|s| s.parse().ok()).unwrap_or(max_len),
            "-h" | "--help" => {
                println!("lbfuzz <target|all> [--secs N] [--seed S] [--max-len N]");
                for (n, _) in lb_fuzz::TARGETS {
                    println!("  {n}");
                }
                return;
            }
            t => target = Some(t.to_string()),
        }
    }
    let corpus = std::env::var_os("LBFUZZ_CORPUS")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus"));
    // Quiet panics: the fuzzer reports them itself.
    std::panic::set_hook(Box::new(|_| {}));
    let name = target.unwrap_or_else(|| "all".into());
    let list: Vec<(&str, lb_fuzz::Target)> = if name == "all" {
        lb_fuzz::TARGETS.to_vec()
    } else {
        match lb_fuzz::target(&name) {
            Some(f) => vec![(
                lb_fuzz::TARGETS
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map_or("", |t| t.0),
                f,
            )],
            None => {
                eprintln!("unknown target {name}");
                std::process::exit(2);
            }
        }
    };
    let mut total = 0;
    for (n, f) in list {
        total += run(n, f, &corpus, secs, seed, max_len);
    }
    std::process::exit(i32::from(total > 0));
}
