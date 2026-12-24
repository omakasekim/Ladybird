//! A folder for one test that is gone after the test, also when the test fails. For the tests of
//! every crate here; the programs do not use it.

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Deleted with everything in it when dropped. Reads as the folder's path.
#[derive(Debug)]
pub struct TestDir(PathBuf);

impl TestDir {
    /// An empty folder in the system's temporary directory. `name` only helps to tell what a
    /// folder belongs to while a test runs.
    pub fn new(name: &str) -> TestDir {
        TestDir::within(&std::env::temp_dir(), name)
    }

    /// The same directly in `/tmp`: the path of a Unix socket has to be short (104 bytes on
    /// macOS), and the system's temporary directory there is long already.
    pub fn short(name: &str) -> TestDir {
        TestDir::within(Path::new("/tmp"), name)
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
        // A program that is still on its way out may add a file in between.
        for _ in 0..5 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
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

    #[test]
    fn two_of_the_same_name_do_not_meet() {
        let (a, b) = (TestDir::new("same"), TestDir::new("same"));
        assert_ne!(&*a, &*b);
        assert!(a.is_dir() && b.is_dir());
    }
}
