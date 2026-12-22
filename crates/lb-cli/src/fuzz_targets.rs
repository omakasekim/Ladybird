//! Fuzz target for the plan TOML parser and DAG validator (redteam v0.4.0, docs/SECURITY.md).
//!
//! lb-cli has no library target, so this target cannot live in `fuzz/` with the others; it runs
//! as tests here, with a small TOML-aware mutator:
//! - `plan_fuzz_corpus_and_smoke` (always): replays `fuzz/corpus/plan_toml/` and runs a short,
//!   fixed-seed mutation round;
//! - `plan_fuzz_long` (ignored): `LB_FUZZ_SECS=300 cargo test -p lb_cli --release --bin lb
//!   plan_fuzz_long -- --ignored`. Failing inputs are written to `fuzz/corpus/plan_toml/crash-*`.

use crate::plan;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DICT: &[&str] = &[
    "[[task]]\n",
    "[[tasks]]\n",
    "id = \"a\"\n",
    "id = \"b\"\n",
    "id = \"c\"\n",
    "id = \"../x\"\n",
    "id = \"-x\"\n",
    "command = \"true\"\n",
    "command = [\"sh\", \"-c\", \"exit 1\"]\n",
    "command = []\n",
    "agent = \"claude\"\n",
    "prompt = \"hi\"\n",
    "depends_on = [\"a\"]\n",
    "depends_on = [\"b\", \"c\"]\n",
    "depends_on = [\"a\", \"a\"]\n",
    "worktree = true\n",
    "worktree = \"../../etc\"\n",
    "worktree = \"-c core.sshCommand=x\"\n",
    "label = \"p3\"\n",
    "label = \"x\"\n",
    "timeout = 1e308\n",
    "timeout = nan\n",
    "timeout = -1\n",
    "retries = 4294967295\n",
    "max_parallel = 18446744073709551615\n",
    "split = \"right\"\n",
    "cwd = \"/tmp\"\n",
    "env = { A = \"1\" }\n",
    "[task.success]\n",
    "regex = \"(a+)+$\"\n",
    "regex = \"[\"\n",
    "exit_code = [0, 1]\n",
    "status = \"done\"\n",
    "\"\"\"",
    "'''",
    "\\u0000",
    "\n",
    "=",
    "[",
    "]",
    "{",
    "}",
    ",",
    "\"",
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

fn mutate(r: &mut Rng, seeds: &[Vec<u8>], base: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    for _ in 0..1 + r.below(6) {
        let len = v.len();
        match r.below(6) {
            0 | 1 => {
                let i = r.below(len + 1);
                let d = DICT[r.below(DICT.len())].as_bytes();
                v.splice(i..i, d.iter().copied());
            }
            2 if len > 0 => {
                let i = r.below(len);
                let n = 1 + r.below((len - i).min(24));
                v.drain(i..i + n);
            }
            3 if len > 0 => {
                let i = r.below(len);
                v[i] = r.next() as u8;
            }
            4 => {
                let o = &seeds[r.below(seeds.len())];
                if !o.is_empty() {
                    let a = r.below(o.len());
                    let b = a + r.below(o.len() - a + 1);
                    let i = r.below(len + 1);
                    v.splice(i..i, o[a..b].iter().copied());
                }
            }
            _ if len > 0 => {
                let a = r.below(len);
                let b = (a + 1 + r.below(64)).min(len);
                let piece = v[a..b].to_vec();
                for _ in 0..1 + r.below(30) {
                    v.splice(b..b, piece.iter().copied());
                }
            }
            _ => {}
        }
    }
    v.truncate(64 * 1024);
    v
}

/// The target: parse + validate never panic; an accepted plan is a DAG whose levels hold every
/// task once with its dependencies in earlier levels, and every name that becomes a path, branch
/// or label is safe.
pub fn plan_toml(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // prompt_file reads a file; the fuzzer must not read the machine's files or block on a FIFO.
    if text.contains("prompt_file") {
        return;
    }
    let Ok(f) = plan::parse(text) else {
        return;
    };
    let base = Path::new("/nonexistent-lb-fuzz");
    let Ok(p) = plan::resolve(f, base, "fuzz") else {
        return;
    };
    assert!(!p.tasks.is_empty() && p.tasks.len() <= 256);
    assert!((1..=64).contains(&p.max_parallel));
    let safe = |s: &str| {
        !s.is_empty()
            && !s.starts_with(['-', '.'])
            && !s.contains("..")
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    assert!(safe(&p.name), "plan name {:?}", p.name);
    for t in &p.tasks {
        assert!(safe(&t.id), "task id {:?}", t.id);
        if let Some(w) = &t.worktree
            && !w.is_empty()
        {
            assert!(safe(w), "worktree {w:?}");
        }
        assert!(lb_proto::model::pane_number(&t.label).is_none());
        if let Some(to) = t.timeout {
            assert!(to.is_finite() && to > 0.0);
        }
    }
    let levels = plan::levels(&p.tasks).expect("resolve accepted a plan levels() refuses");
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (i, l) in levels.iter().enumerate() {
        for id in l {
            assert!(at.insert(id.as_str(), i).is_none(), "{id} twice");
        }
    }
    assert_eq!(at.len(), p.tasks.len());
    let ids: HashSet<&str> = p.tasks.iter().map(|t| t.id.as_str()).collect();
    for t in &p.tasks {
        for d in &t.depends_on {
            assert!(ids.contains(d.as_str()));
            assert!(at[d.as_str()] < at[t.id.as_str()], "{} before {d}", t.id);
        }
    }
}

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/plan_toml")
}

fn seeds() -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = std::fs::read_dir(corpus_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .collect();
    v.sort();
    if v.is_empty() {
        v.push(Vec::new());
    }
    v
}

fn run(secs: f64, iters: u64, seed: u64) -> u64 {
    let mut pool = seeds();
    let mut r = Rng(seed | 1);
    let start = Instant::now();
    let mut n = 0u64;
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut bad = Vec::new();
    while n < iters && start.elapsed() < Duration::from_secs_f64(secs) {
        let base = pool[r.below(pool.len())].clone();
        let input = mutate(&mut r, &pool, &base);
        n += 1;
        if std::panic::catch_unwind(|| plan_toml(&input)).is_err() {
            bad.push(input);
        } else if r.below(32) == 0 && pool.len() < 4096 {
            pool.push(input);
        }
    }
    std::panic::set_hook(prev);
    for b in &bad {
        let h = b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| {
            (h ^ u64::from(*x)).wrapping_mul(0x100_0000_01b3)
        });
        let _ = std::fs::write(corpus_dir().join(format!("crash-{h:016x}")), b);
    }
    assert!(bad.is_empty(), "{} failing plan inputs saved", bad.len());
    n
}

#[test]
fn plan_fuzz_corpus_and_smoke() {
    for s in seeds() {
        plan_toml(&s);
    }
    run(30.0, 3000, 0x1adb_f022);
}

#[test]
#[ignore]
fn plan_fuzz_long() {
    let secs: f64 = std::env::var("LB_FUZZ_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60.0);
    let n = run(secs, u64::MAX, 0x5eed_9a11);
    eprintln!("plan_toml: {n} execs in {secs}s");
}
