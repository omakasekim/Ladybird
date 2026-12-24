//! `$LADYBIRD_HOME/backups/<version>/`: what a home looked like when a server of that version
//! last had it.
//!
//! `state.json` says which version wrote it (`saved_by`, new in 0.9; the ones before 0.9 drop
//! it). A copy is made
//! - when a server stops, under its own version: an older one that is started on this home
//!   afterwards, on purpose or not, knows nothing of this and may drop what it does not know;
//! - when a server starts on a home of another version, under that one's name, before it changes
//!   anything (that server may have been killed).
//!
//! Files that are only ever replaced as a whole are hard links, so a copy costs no space until
//! they change. Nothing here can keep a server from starting or stopping.
//!
//! What the user removes must not live on here. The saved text of a pane is deleted from every
//! copy when the pane is closed or its scrollback is cleared ([`forget_text`]), and the copies of
//! other versions are deleted after [`LONGEST`] (docs/SECURITY.md, "Copies of the state").

use crate::journal::{JOURNAL, PREVIOUS, SNAPSHOT};
use lb_proto::VERSION;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const DIR: &str = "backups";
/// In front of the name of a copy that is being made, and of the one it replaces.
const NEW: &str = ".new-";
const EARLIER: &str = ".old-";
/// Copies kept, not counting this version's.
const KEEP: usize = 4;
/// How long the copy of another version is kept. (With a clock that jumps ahead they go early; the
/// state itself does not depend on them.)
const LONGEST: Duration = Duration::from_secs(14 * 86_400);
/// The name for the versions that do not sign what they save.
const OLD: &str = "before-0.9";

/// The version that saved this home last; `None` for one before 0.9. Outer `None`: there is no
/// state yet, or none that can be read. A damaged file does not say who wrote it, but its copy does.
fn saved_by(home: &Path) -> Option<Option<String>> {
    let read = |f: &str| serde_json::from_slice(&std::fs::read(home.join(f)).ok()?).ok();
    let v: Value = read(SNAPSHOT).or_else(|| read(PREVIOUS))?;
    Some(v.get("saved_by").and_then(Value::as_str).map(String::from))
}

/// A version as a folder name. It comes from a file.
fn folder(version: Option<&str>) -> String {
    match version {
        Some(v)
            if (1..=32).contains(&v.len())
                && v.starts_with(|c: char| c.is_ascii_digit())
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c)) =>
        {
            v.to_string()
        }
        _ => OLD.into(),
    }
}

/// What [`on_start`] found.
#[derive(Default)]
pub struct Found {
    /// What the user should know. An ordinary upgrade is not worth a word.
    pub notice: Option<String>,
    /// The copy it made.
    pub made: Option<PathBuf>,
}

/// Before the saved state is read: keep it if another version wrote it.
pub fn on_start(home: &Path) -> Found {
    tidy(&home.join(DIR));
    let Some(last) = saved_by(home).filter(|l| l.as_deref() != Some(VERSION)) else {
        return Found::default();
    };
    let mut found = Found::default();
    found.notice = look(home, last, &mut found.made);
    found
}

fn look(home: &Path, last: Option<String>, made: &mut Option<PathBuf>) -> Option<String> {
    let own = home.join(DIR).join(VERSION);
    let had = own.is_dir();
    let name = folder(last.as_deref());
    let kept = keep(home, &name);
    let kept = match kept {
        Ok(p) => {
            let text = format!("What it left is kept in {}", p.display());
            *made = Some(p);
            text
        }
        Err(e) => {
            crate::log(&format!("backup of the state of {name}: {e}"));
            format!("Keeping a copy of what it left failed: {e}")
        }
    };
    if had {
        // This version was here before, so another one was used in between. Its copy gets another
        // name: the next stop of this server writes one under its own.
        let aside = home.join(DIR).join(format!("{VERSION}-earlier"));
        let _ = std::fs::remove_dir_all(&aside);
        let own = match std::fs::rename(&own, &aside) {
            Ok(()) => {
                // Its time starts now.
                let _ = std::fs::File::open(&aside).and_then(|d| d.set_modified(SystemTime::now()));
                aside
            }
            Err(e) => {
                crate::log(&format!("backup: renaming {}: {e}", own.display()));
                own
            }
        };
        let who = last.map_or("An older Ladybird".into(), |v| format!("Ladybird {v}"));
        return Some(format!(
            "{who} used {} since Ladybird {VERSION} did. {kept}; what {VERSION} had before that is in {}.",
            home.display(),
            own.display()
        ));
    }
    let newer = last.filter(|v| lb_common::version::newer(v, VERSION))?;
    Some(format!(
        "{} was last used by Ladybird {newer}, which is newer than this server ({VERSION}). {kept}.",
        home.display()
    ))
}

/// After the last save of this server.
pub fn on_stop(home: &Path) {
    if saved_by(home).is_none() {
        return;
    }
    if let Err(e) = keep(home, VERSION) {
        crate::log(&format!("backup: {e}"));
    }
}

/// Copy the state to `backups/<name>`, in place of an earlier copy of that name.
fn keep(home: &Path, name: &str) -> std::io::Result<PathBuf> {
    let dir = home.join(DIR);
    crate::make_private_dir(&dir)?;
    let (to, tmp) = (dir.join(name), dir.join(format!("{NEW}{name}")));
    clear(&tmp)?;
    let made = (|| {
        crate::make_private_dir(&tmp)?;
        for f in [SNAPSHOT, PREVIOUS] {
            copy(&home.join(f), &tmp.join(f))?;
        }
        // Written in place, so not a link.
        if home.join(JOURNAL).exists() {
            std::fs::copy(home.join(JOURNAL), tmp.join(JOURNAL))?;
            private(&tmp.join(JOURNAL))?;
        }
        for (sub, ext) in [("scrollback", "bin"), ("fleets", "json")] {
            let Ok(files) = std::fs::read_dir(home.join(sub)) else {
                continue;
            };
            crate::make_private_dir(&tmp.join(sub))?;
            for f in files.flatten() {
                let p = f.path();
                if p.extension().is_some_and(|e| e == ext)
                    && f.file_type().is_ok_and(|t| t.is_file())
                {
                    copy(&p, &tmp.join(sub).join(f.file_name()))?;
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = made {
        let _ = clear(&tmp);
        return Err(e);
    }
    // Deleting takes a while with many panes. The earlier copy is moved away first, so whenever this
    // ends there is a whole one: [`tidy`] finishes what a killed server began.
    let earlier = dir.join(format!("{EARLIER}{name}"));
    clear(&earlier)?;
    match std::fs::rename(&to, &earlier) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            let _ = clear(&tmp);
            return Err(e);
        }
        _ => {}
    }
    if let Err(e) = std::fs::rename(&tmp, &to) {
        let _ = std::fs::rename(&earlier, &to);
        let _ = clear(&tmp);
        return Err(e);
    }
    if let Err(e) = clear(&earlier) {
        crate::log(&format!("backup: {}: {e}", earlier.display()));
    }
    prune(&dir, name);
    Ok(to)
}

fn clear(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// After a server that was killed while it made a copy.
fn tidy(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut left: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(NEW) || n.starts_with(EARLIER))
        .collect();
    // The earlier ones first: they say whether the new one was finished.
    left.sort_by_key(|n| n.starts_with(NEW));
    for n in left {
        let path = dir.join(&n);
        let done = match n.strip_prefix(EARLIER) {
            // Killed between the two renames: the new copy was whole by then.
            Some(name) if !dir.join(name).exists() => {
                std::fs::rename(dir.join(format!("{NEW}{name}")), dir.join(name))
                    .and_then(|()| clear(&path))
                    .or_else(|_| std::fs::rename(&path, dir.join(name)))
            }
            _ => clear(&path),
        };
        if let Err(e) = done {
            crate::log(&format!("backup: {}: {e}", path.display()));
        }
    }
}

/// A second name for the same file, or a real copy where there are no links or it is one itself.
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let is_link = match std::fs::symlink_metadata(from) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        m => m?.file_type().is_symlink(),
    };
    if is_link || std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
    }
    private(to)
}

/// 0600, whatever the original had.
fn private(file: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    #[cfg(not(unix))]
    let _ = file; // Windows: the profile directory's ACL applies.
    Ok(())
}

/// This version's copy, if there is one.
pub fn own(home: &Path) -> Option<PathBuf> {
    Some(home.join(DIR).join(VERSION)).filter(|p| p.is_dir())
}

/// The pane was closed or cleared: its text goes from every copy. Pane numbers are not used again
/// in a home, except after `--no-restore`; the text goes then too, rather than staying by mistake.
pub fn forget_text(home: &Path, pane: u32) {
    let Ok(rd) = std::fs::read_dir(home.join(DIR)) else {
        return;
    };
    for e in rd.flatten() {
        let file = e.path().join("scrollback").join(format!("p{pane}.bin"));
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && file.exists() => {
                crate::log(&format!("backup: {}: {e}", file.display()));
            }
            _ => {}
        }
    }
}

/// Delete the copies of other versions when their time is over. Ends when there are none: new ones
/// are only made at a start.
pub async fn expire(home: PathBuf) {
    loop {
        let h = home.clone();
        let left = tokio::task::spawn_blocking(move || prune(&h.join(DIR), VERSION));
        if left.await.unwrap_or(0) == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
    }
}

/// Keep `just_made`, this version's copy, and of the others the newest that are not too old.
/// Returns how many others are left.
fn prune(dir: &Path, just_made: &str) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut all: Vec<_> = rd
        .flatten()
        .filter(|e| e.file_name() != just_made && e.file_name() != VERSION)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().as_encoded_bytes().starts_with(b"."))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    all.sort();
    let others = all.len() + usize::from(just_made != VERSION);
    let extra = others.saturating_sub(KEEP);
    let old = |t: &SystemTime| t.elapsed().is_ok_and(|a| a > LONGEST);
    let mut left = others;
    for (i, (t, p)) in all.iter().enumerate() {
        if i < extra || old(t) {
            match std::fs::remove_dir_all(p) {
                Ok(()) => left -= 1,
                Err(e) => crate::log(&format!("backup: {}: {e}", p.display())),
            }
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_common::testdir::TestDir;

    fn home(tag: &str, by: &str, session: &str) -> TestDir {
        let h = TestDir::new(tag);
        std::fs::create_dir_all(h.join("scrollback")).unwrap();
        write(&h, by, session);
        std::fs::write(h.join(JOURNAL), "journal").unwrap();
        std::fs::write(h.join("scrollback/p1.bin"), "text").unwrap();
        std::fs::write(h.join("scrollback/.p1.bin.tmp1.1"), "half").unwrap();
        h
    }
    /// As a server does it: by a rename.
    fn write(h: &Path, by: &str, session: &str) {
        let v = if by.is_empty() {
            serde_json::json!({ "session": session })
        } else {
            serde_json::json!({ "session": session, "saved_by": by })
        };
        crate::server::write_atomic(&h.join(SNAPSHOT), v.to_string().as_bytes(), 0o600).unwrap();
    }
    fn has(h: &Path, version: &str, session: &str) -> bool {
        std::fs::read_to_string(h.join(DIR).join(version).join(SNAPSHOT))
            .is_ok_and(|s| s.contains(session))
    }

    #[test]
    fn an_upgrade_is_silent_and_keeps_a_copy() {
        let h = home("bk-up", "", "old");
        assert_eq!(on_start(&h).notice, None);
        write(&h, VERSION, "new");
        let kept = h.join(DIR).join(OLD);
        assert!(
            has(&h, OLD, "old"),
            "the copy does not change with the file"
        );
        assert_eq!(
            std::fs::read_to_string(kept.join("scrollback/p1.bin")).unwrap(),
            "text"
        );
        assert_eq!(
            std::fs::read_dir(kept.join("scrollback")).unwrap().count(),
            1
        );
        // The same version again: nothing to do.
        assert_eq!(on_start(&h).notice, None);
        assert!(!h.join(DIR).join(VERSION).exists());
        // An empty home.
        let e = TestDir::new("bk-empty");
        assert_eq!(on_start(&e).notice, None);
        on_stop(&e);
        assert!(!e.join(DIR).exists());
    }

    #[test]
    fn an_older_server_in_between_is_noticed() {
        let h = home("bk-old", VERSION, "mine");
        on_stop(&h);
        // One before 0.9 drops the signature.
        write(&h, "", "theirs");
        let said = on_start(&h).notice.unwrap();
        assert!(said.starts_with("An older Ladybird used "), "{said}");
        // Also after this server saved and stopped.
        write(&h, VERSION, "next");
        on_stop(&h);
        let mine = format!("{VERSION}-earlier");
        assert!(said.contains(&mine), "{said}");
        assert!(has(&h, &mine, "mine") && has(&h, OLD, "theirs") && has(&h, VERSION, "next"));
    }

    #[test]
    fn a_newer_state_is_kept_and_said() {
        let h = home("bk-new", "99.1.0", "newer");
        let said = on_start(&h).notice.unwrap();
        assert!(said.contains("Ladybird 99.1.0"), "{said}");
        assert!(has(&h, "99.1.0", "newer"));
        // The name comes from a file.
        write(&h, "../../x", "evil");
        on_start(&h);
        assert!(has(&h, OLD, "evil"));
    }

    #[test]
    fn only_the_newest_are_kept() {
        // Versions that this program can never have again: the copy of its own is never deleted.
        let h = home("bk-many", "0.1.0", "s");
        for v in ["0.1.0", "0.2.0", "0.3.0", "0.4.0", "0.5.0", "0.6.0"] {
            write(&h, v, v);
            keep(&h, v).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut left: Vec<_> = std::fs::read_dir(h.join(DIR))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["0.3.0", "0.4.0", "0.5.0", "0.6.0"]);
    }

    #[test]
    fn a_damaged_state_is_not_taken_for_an_older_one() {
        let h = home("bk-damaged", "", "theirs");
        on_start(&h);
        write(&h, VERSION, "mine");
        std::fs::copy(h.join(SNAPSHOT), h.join(PREVIOUS)).unwrap();
        on_stop(&h);
        for damaged in ["", "{\"session\": \"mi"] {
            // A file of its own: in place it would change the linked copy too.
            std::fs::remove_file(h.join(SNAPSHOT)).unwrap();
            std::fs::write(h.join(SNAPSHOT), damaged).unwrap();
            assert_eq!(on_start(&h).notice, None, "{damaged:?}");
            assert!(has(&h, VERSION, "mine"), "{damaged:?}");
            assert!(has(&h, OLD, "theirs"), "{damaged:?}");
        }
        // Both: nobody knows.
        std::fs::write(h.join(PREVIOUS), "").unwrap();
        assert_eq!(on_start(&h).notice, None);
        assert!(has(&h, VERSION, "mine") && has(&h, OLD, "theirs"));
        // And one of another version is still seen to be that.
        std::fs::write(h.join(PREVIOUS), "{\"saved_by\":\"99.1.0\"}").unwrap();
        assert!(on_start(&h).notice.unwrap().contains("Ladybird 99.1.0"));
    }

    /// Every place where a server can be killed while it makes a copy, as it leaves the folder.
    #[test]
    fn a_copy_that_was_interrupted_is_finished_or_undone() {
        let h = home("bk-half", VERSION, "first");
        on_stop(&h);
        let dir = h.join(DIR);
        let (own, new, old) = (
            dir.join(VERSION),
            dir.join(format!("{NEW}{VERSION}")),
            dir.join(format!("{EARLIER}{VERSION}")),
        );
        let make = |at: &Path, session: &str| {
            std::fs::create_dir_all(at).unwrap();
            std::fs::write(at.join(SNAPSHOT), format!("{{\"session\":\"{session}\"}}")).unwrap();
        };
        let only = |session: &str, when: &str| {
            assert_eq!(on_start(&h).notice, None, "{when}");
            assert!(has(&h, VERSION, session), "{when}");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "{when}");
        };
        std::fs::create_dir(&new).unwrap();
        only("first", "while copying");
        std::fs::rename(&own, &old).unwrap();
        make(&new, "second");
        only("second", "between the renames");
        std::fs::create_dir(&old).unwrap();
        only("second", "while deleting the earlier one");
        std::fs::rename(&own, &old).unwrap();
        only("second", "no new one after all");
    }

    // Windows does not open a folder as a file.
    #[cfg(unix)]
    #[test]
    fn the_copies_of_others_go_after_two_weeks() {
        let h = home("bk-age", VERSION, "s");
        on_stop(&h);
        for v in ["0.1.0", "0.2.0"] {
            keep(&h, v).unwrap();
        }
        let dir = h.join(DIR);
        let days = |v: &str, n: u64| {
            let at = SystemTime::now() - Duration::from_secs(n * 86_400);
            let d = std::fs::File::open(dir.join(v)).unwrap();
            d.set_modified(at).unwrap();
        };
        days(VERSION, 90);
        days("0.1.0", 15);
        days("0.2.0", 13);
        assert_eq!(prune(&dir, VERSION), 1);
        assert!(!dir.join("0.1.0").exists() && dir.join("0.2.0").exists());
        assert!(own(&h).is_some(), "replaced at every stop");
        days("0.2.0", 15);
        assert_eq!(prune(&dir, VERSION), 0);
    }

    #[test]
    fn a_linked_state_is_copied() {
        let h = home("bk-link", "1.0.0", "s");
        std::fs::rename(h.join(SNAPSHOT), h.join("real")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(h.join("real"), h.join(SNAPSHOT)).unwrap();
        #[cfg(not(unix))]
        std::fs::copy(h.join("real"), h.join(SNAPSHOT)).unwrap();
        keep(&h, "1.0.0").unwrap();
        std::fs::write(h.join("real"), "changed").unwrap();
        assert!(has(&h, "1.0.0", "\"s\""));
    }
}
