//! Programs that Ladybird starts by their name: `git`, `gh`, `ssh`, `man`, an opener.
//!
//! `PATH` may have entries that are no fixed place: an empty one and `.` are the folder one is in, and
//! `node_modules/.bin` is a folder in it. For what somebody types into a shell that is their own choice. But Ladybird
//! asks git about the folder of every pane by itself, and there a downloaded project could bring a `git` of its own
//! along. So only entries count here that are the same place from everywhere.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where a program is looked for when there is no `PATH`, and where a missing one is said to be missing.
const USUAL: &[&str] = if cfg!(windows) {
    &["C:\\Windows\\System32"]
} else {
    &["/usr/bin", "/bin"]
};

fn folders(path: Option<&OsStr>) -> Vec<PathBuf> {
    let Some(path) = path else {
        return USUAL.iter().map(PathBuf::from).collect();
    };
    std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .collect()
}

/// `PATH` without the entries that are another place in every folder, for a program that starts others itself.
pub fn path() -> OsString {
    // Only a name with a separator in it cannot be joined, and none of these had one before.
    std::env::join_paths(folders(std::env::var_os("PATH").as_deref())).unwrap_or_default()
}

/// Where the program `name` is. A name with a slash says that itself.
pub fn find(name: impl AsRef<OsStr>) -> Option<PathBuf> {
    find_in(std::env::var_os("PATH").as_deref(), name.as_ref())
}

fn find_in(path: Option<&OsStr>, name: &OsStr) -> Option<PathBuf> {
    if Path::new(name).components().count() != 1 {
        return Some(name.into());
    }
    let file = file(name);
    folders(path)
        .into_iter()
        .map(|d| d.join(&file))
        .find(|p| runs(p))
}

/// [`find`], or the place where it is missing: starting that fails with `NotFound`, as the plain name would.
pub fn place(name: impl AsRef<OsStr>) -> PathBuf {
    find(&name).unwrap_or_else(|| Path::new(USUAL[0]).join(file(name.as_ref())))
}

/// [`Command::new`] for a program that is given by its name.
pub fn command(name: impl AsRef<OsStr>) -> Command {
    Command::new(place(name))
}

fn file(name: &OsStr) -> PathBuf {
    let mut file = PathBuf::from(name);
    if cfg!(windows) && file.extension().is_none() {
        file.set_extension("exe");
    }
    file
}

#[cfg(unix)]
fn runs(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(p: &Path) -> bool {
    p.is_file()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_entries_that_are_one_place_count() {
        let dir = crate::testdir::TestDir::new("program");
        let (one, two) = (dir.join("one"), dir.join("two"));
        for (folder, mode) in [(&one, 0o644), (&two, 0o755)] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("tool"), "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(folder.join("tool"), PermissionsExt::from_mode(mode)).unwrap();
        }
        // A folder of that name is no program.
        std::fs::create_dir_all(dir.join("three/tool")).unwrap();
        let find = |path: &str| find_in(Some(path.as_ref()), "tool".as_ref());
        let (one, two, three) = (one.display(), two.display(), dir.join("three"));
        let tool = Some(PathBuf::from(format!("{two}/tool")));
        assert_eq!(find(&format!("{two}")), tool);
        assert_eq!(find(&format!("{one}:{}:{two}", three.display())), tool);
        assert_eq!(find(&format!("{one}")), None, "it may not be executed");

        // From inside the folder, all of these are that folder, and none of them is looked at.
        let up = "../".repeat(std::env::current_dir().unwrap().components().count() - 1);
        let from_here = format!("{up}{}", &format!("{two}")[1..]);
        assert!(Path::new(&from_here).join("tool").is_file(), "{from_here}");
        assert_eq!(find(&from_here), None);
        assert_eq!(find(&format!("{from_here}::.:{two}")), tool);
        assert_eq!(find(""), None);
    }

    #[test]
    fn names_with_a_slash_and_a_missing_path() {
        let find = |path: Option<&str>, name: &str| find_in(path.map(OsStr::new), name.as_ref());
        for name in ["/no/such/tool", "./tool", "bin/tool"] {
            assert_eq!(find(Some("/usr/bin"), name), Some(name.into()));
        }
        assert!(find(None, "env").is_some(), "the usual places");
        assert_eq!(find(Some("/usr/bin"), "no-such-program-anywhere"), None);
        let e = command("no-such-program-anywhere").spawn().unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(
            folders(Some(OsStr::new(":.:/a::b/c:/d e:"))),
            [Path::new("/a"), Path::new("/d e")]
        );
    }
}
