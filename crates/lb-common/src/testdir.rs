//! A folder for one test that is gone after the test, also when the test fails. For the tests of
//! every crate here; the programs do not use it.

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Where the folders with sockets in them are: directly in `/tmp`, because the path of a Unix
/// socket has to be short (104 bytes on macOS), and the system's temporary directory there is long
/// already. `scripts/gate.sh` names a folder of its own in `LB_TEST_TMP`, so that nothing stays
/// behind when it is stopped in the middle of a test.
pub fn short_root() -> PathBuf {
    std::env::var_os("LB_TEST_TMP").map_or_else(|| "/tmp".into(), PathBuf::from)
}

/// Deletes a test's folder with everything in it. A program that is still on its way out may add a
/// file in between (a shell writes its history last), so this is tried for a second.
pub fn remove(dir: &Path) {
    for _ in 0..50 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Deleted with everything in it when dropped. Reads as the folder's path.
#[derive(Debug)]
pub struct TestDir(PathBuf);

impl TestDir {
    /// An empty folder in the system's temporary directory. `name` only helps to tell what a
    /// folder belongs to while a test runs.
    pub fn new(name: &str) -> TestDir {
        TestDir::within(&std::env::temp_dir(), name)
    }

    /// The same in [`short_root`], for sockets.
    pub fn short(name: &str) -> TestDir {
        TestDir::within(&short_root(), name)
    }

    fn within(parent: &Path, name: &str) -> TestDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!("lb-{name}-{}-{n}", std::process::id()));
        // From an earlier process with the same id, which was killed.
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            panic!("{}: {e}", dir.display());
        }
        TestDir(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<OsStr> for TestDir {
    fn as_ref(&self) -> &OsStr {
        self.0.as_os_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_gone_afterwards_also_when_the_test_fails() {
        let kept = {
            let d = TestDir::new("testdir");
            std::fs::create_dir_all(d.join("a/b")).unwrap();
            std::fs::write(d.join("a/b/c"), "x").unwrap();
            d.to_path_buf()
        };
        assert!(!kept.exists());
        let (tx, rx) = std::sync::mpsc::channel();
        let failed = std::thread::spawn(move || {
            let d = TestDir::short("testdir");
            tx.send(d.to_path_buf()).unwrap();
            panic!("a failing test (expected)");
        })
        .join();
        assert!(failed.is_err());
        assert!(!rx.recv().unwrap().exists());
    }

    /// As shells do when their server ends: they write into their home until they are gone.
    #[test]
    fn a_folder_that_still_gets_files_is_deleted_too() {
        let dir = TestDir::short("busy").to_path_buf();
        for round in 0..20 {
            std::fs::create_dir_all(&dir).unwrap();
            let started = std::sync::Arc::new(std::sync::Barrier::new(2));
            let writer = std::thread::spawn({
                let (dir, started) = (dir.clone(), started.clone());
                move || {
                    started.wait();
                    let t = std::time::Instant::now();
                    let mut n = 0;
                    while t.elapsed() < Duration::from_millis(30) {
                        let _ = std::fs::write(dir.join(n.to_string()), "x");
                        n += 1;
                    }
                }
            });
            started.wait();
            remove(&dir);
            writer.join().unwrap();
            assert!(!dir.exists(), "round {round}");
        }
    }

    #[test]
    fn two_of_the_same_name_do_not_meet() {
        let (a, b) = (TestDir::new("same"), TestDir::new("same"));
        assert_ne!(&*a, &*b);
        assert!(a.is_dir() && b.is_dir());
    }
}
