//! Replays every file under fuzz/corpus/<target>/ (seeds and saved crashes) through its
//! target: a regression test for every bug the fuzzer has found.

use std::path::Path;

#[test]
fn corpus_replays_clean() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let mut n = 0;
    for (name, f) in lb_fuzz::TARGETS {
        let dir = root.join(name);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            panic!("missing corpus dir {}", dir.display());
        };
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        files.sort();
        for p in files {
            let d = std::fs::read(&p).unwrap();
            let r = std::panic::catch_unwind(|| f(&d));
            assert!(r.is_ok(), "{name}: {} fails", p.display());
            n += 1;
        }
    }
    assert!(
        n >= lb_fuzz::TARGETS.len(),
        "corpus is nearly empty ({n} files)"
    );
}

#[test]
fn targets_survive_trivial_inputs() {
    for (_, f) in lb_fuzz::TARGETS {
        for d in [
            &b""[..],
            b"\x00",
            b"\xff\xff\xff\xff",
            b"\x1b",
            b"J\xff\xff\xff\xff",
        ] {
            f(d);
        }
    }
}
