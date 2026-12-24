//! The real `ladybirdd`, for tests that need the program and not only what it does.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::SystemTime;

/// Next to the `lb` of these tests. Built when it is not there or older than its sources, which happens when
/// only the tests of this crate are run.
pub fn ladybirdd() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let bin = Path::new(env!("CARGO_BIN_EXE_lb")).with_file_name("ladybirdd");
        let built = std::fs::metadata(&bin).and_then(|m| m.modified());
        if !built.is_ok_and(|b| b >= newest(&sources())) {
            let mut c = Command::new(env!("CARGO"));
            c.args(["build", "-p", "lb_server", "--bin", "ladybirdd"]);
            if !cfg!(debug_assertions) {
                c.arg("--release");
            }
            let status = c.status().expect("cargo");
            assert!(status.success(), "building ladybirdd: {status}");
        }
        bin
    })
}

fn sources() -> Vec<PathBuf> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    ["lb-server", "lb-term", "lb-config", "lb-proto", "lb-common"]
        .map(|c| crates.join(c).join("src"))
        .to_vec()
}

fn newest(dirs: &[PathBuf]) -> SystemTime {
    let mut newest = SystemTime::UNIX_EPOCH;
    let mut left = dirs.to_vec();
    while let Some(d) = left.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                left.push(e.path());
            } else {
                newest = newest.max(m.modified().unwrap());
            }
        }
    }
    newest
}
