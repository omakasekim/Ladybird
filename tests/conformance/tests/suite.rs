//! Conformance runner (`harness = false`).
//!
//! `cargo test -p lb_conformance [FILTER...]` runs every case whose name or area contains one
//! of the filters, prints one line per case and the scoreboard, and fails when a case does not
//! behave as its `Expect` says (a `Pass` case failing, or a `KnownFail` case passing).
//! `LB_CONFORMANCE_WRITE=1` (whole suite only) rewrites the scoreboard in docs/conformance.md.

use lb_conformance::suite::{self, Expect, Outcome};

fn main() {
    let mut filters = Vec::new();
    let mut list = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--list" => list = true,
            s if s.starts_with('-') => {} // libtest flags (--nocapture, -q, ...): ignored
            s => filters.push(s.to_owned()),
        }
    }
    let cases = lb_conformance::cases::all();
    let picked: Vec<_> = cases
        .iter()
        .filter(|c| {
            filters.is_empty()
                || filters.iter().any(|f| {
                    c.name.contains(f.as_str()) || format!("{:?}", c.area).eq_ignore_ascii_case(f)
                })
        })
        .collect();
    if list {
        for c in &picked {
            println!("{:?}::{}: test", c.area, c.name);
        }
        return;
    }
    let mut results = Vec::new();
    let mut bad = Vec::new();
    for c in &picked {
        let r = suite::run_case(c);
        let tag = match (r.expect, r.outcome) {
            (Expect::Pass, Outcome::Pass) => "ok",
            (Expect::Policy(_), Outcome::Pass) => "ok (policy)",
            (Expect::Unsupported(_), Outcome::Pass) => "not supported",
            (Expect::KnownFail(_), Outcome::Fail) => "known failure",
            (Expect::KnownFail(_), Outcome::Pass) => "UNEXPECTED PASS (promote to Pass)",
            (_, Outcome::Fail) => "FAILED",
        };
        println!("case {:?}::{} ... {tag}", r.area, r.name);
        if !r.ok() {
            bad.push(format!("{:?}::{}: {tag}\n{}", r.area, r.name, r.message));
        }
        results.push(r);
    }
    let board = suite::scoreboard(&results);
    println!("\n{board}");
    if filters.is_empty() && std::env::var_os("LB_CONFORMANCE_WRITE").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/conformance.md");
        let doc = std::fs::read_to_string(path).expect("docs/conformance.md");
        let new = suite::splice(&doc, &board).expect("scoreboard markers in docs/conformance.md");
        std::fs::write(path, new).expect("write docs/conformance.md");
        println!("wrote {path}");
    }
    if !bad.is_empty() {
        eprintln!("\n{} case(s) did not behave as expected:\n", bad.len());
        for b in &bad {
            eprintln!("{b}\n");
        }
        std::process::exit(1);
    }
    println!(
        "test result: ok. {} cases ({} filtered out)",
        picked.len(),
        cases.len() - picked.len()
    );
}
