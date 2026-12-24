use super::*;

fn tmp(tag: &str) -> lb_common::testdir::TestDir {
    lb_common::testdir::TestDir::new(&format!("doctor-{tag}"))
}

#[test]
fn empty_home_is_healthy_enough() {
    let h = tmp("empty");
    let r = diagnose(&h, false);
    assert!(
        r.checks
            .iter()
            .all(|c| c.level < Level::Fail || c.id == "version" || c.id == "shell"),
        "{}",
        human(&r)
    );
    assert!(human(&r).contains("Ladybird doctor"));
}

/// redteam: `--fix` never follows a symlink out of the home (chmod, log trim, temp
/// removal) and changes nothing in a home owned by someone else.
#[cfg(unix)]
#[test]
fn fix_never_follows_symlinks_out_of_home() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let h = tmp("links");
    let out = tmp("links-outside");
    std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    // A 0644 file outside the home, linked from a name the permission check walks.
    let victim = out.join("authorized_keys");
    std::fs::write(&victim, b"ssh-ed25519 AAAA keep\n").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&victim, h.join("state.json")).unwrap();
    // A linked-out subdirectory with a file and a stale-temp lookalike in it.
    let sub = out.join("scroll");
    std::fs::create_dir(&sub).unwrap();
    std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(sub.join("p1.bin"), b"x").unwrap();
    std::fs::set_permissions(sub.join("p1.bin"), std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(sub.join(".x.tmp999999.1"), b"x").unwrap();
    symlink(&sub, h.join("scrollback")).unwrap();
    // server.log: a big file of attacker text; server.log.old: a link to the victim.
    let big = vec![b'z'; (SERVER_LOG_WARN + 10) as usize];
    let big_out = out.join("big.img");
    std::fs::write(&big_out, &big).unwrap();
    symlink(&big_out, h.join("server.log")).unwrap();
    let fixed = fix_home(&h);
    assert_eq!(mode(&victim), 0o644, "{fixed:?}");
    assert_eq!(mode(&sub), 0o755, "{fixed:?}");
    assert_eq!(mode(&sub.join("p1.bin")), 0o644, "{fixed:?}");
    assert!(sub.join(".x.tmp999999.1").exists(), "{fixed:?}");
    assert_eq!(std::fs::metadata(&big_out).unwrap().len(), big.len() as u64);
    // A regular server.log with a symlinked .old: the link is replaced, not written through.
    std::fs::remove_file(h.join("server.log")).unwrap();
    std::fs::write(h.join("server.log"), &big).unwrap();
    symlink(&victim, h.join("server.log.old")).unwrap();
    let fixed = fix_home(&h);
    assert_eq!(
        std::fs::read(&victim).unwrap(),
        b"ssh-ed25519 AAAA keep\n",
        "{fixed:?}"
    );
    assert!(!is_link(&h.join("server.log.old")));
    assert_eq!(std::fs::metadata(h.join("server.log")).unwrap().len(), 0);
    assert_eq!(
        std::fs::metadata(h.join("server.log.old")).unwrap().len(),
        SERVER_LOG_KEEP
    );
    // A home reached through a symlink is judged by its target.
    let alias = out.join("alias");
    symlink(&h, &alias).unwrap();
    assert_eq!(
        diagnose(&alias, false)
            .checks
            .iter()
            .find(|c| c.id == "home")
            .unwrap()
            .level,
        Level::Ok
    );
    let _ = std::fs::remove_dir_all(&h);
}

/// redteam: a home owned by another uid (e.g. pre-created under /tmp) is a failure and
/// --fix changes nothing in it. Root-owned / is the stand-in for "someone else's".
#[cfg(unix)]
#[test]
fn foreign_home_is_refused() {
    if rustix::process::getuid().is_root() {
        return;
    }
    // check_home only: a full diagnose would size the whole disk.
    let home = check_home(Path::new("/"));
    assert_eq!(home.level, Level::Fail, "{}", home.summary);
    let fixed = fix_home(Path::new("/"));
    assert_eq!(fixed.len(), 1, "{fixed:?}");
    assert!(fixed[0].starts_with("nothing changed"), "{fixed:?}");
}

#[cfg(unix)]
#[test]
fn fixes_permissions_stale_files_and_big_logs() {
    use std::os::unix::fs::PermissionsExt;
    let h = tmp("fix");
    std::fs::set_permissions(&h, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(h.join("state.json"), b"{\"sessions\":[],\"panes\":{}}").unwrap();
    std::fs::set_permissions(h.join("state.json"), std::fs::Permissions::from_mode(0o644)).unwrap();
    // A server.json and socket left by a dead server (no lock held).
    std::fs::write(
        h.join("server.json"),
        br#"{"pid":999999,"port":1,"token":"x","socket":"","version":"0"}"#,
    )
    .unwrap();
    std::fs::write(h.join(".state.json.tmp999999.3"), b"x").unwrap();
    let big = vec![b'x'; (SERVER_LOG_WARN + 10) as usize];
    std::fs::write(h.join("server.log"), &big).unwrap();
    let r = diagnose(&h, false);
    let get = |r: &Report, id: &str| r.checks.iter().find(|c| c.id == id).unwrap().clone();
    assert_eq!(get(&r, "home").level, Level::Warn);
    assert_eq!(get(&r, "permissions").level, Level::Warn);
    assert_eq!(get(&r, "server").level, Level::Warn);
    assert_eq!(get(&r, "locks").level, Level::Warn);
    assert_eq!(get(&r, "logs").level, Level::Warn);
    for c in &r.checks {
        for f in &c.safe_fixes {
            apply(f).unwrap();
        }
    }
    let r = diagnose(&h, false);
    for id in ["home", "permissions", "locks", "logs"] {
        assert_eq!(get(&r, id).level, Level::Ok, "{id}: {}", human(&r));
    }
    assert_eq!(get(&r, "server").level, Level::Info);
    assert!(!h.join("server.json").exists());
    assert_eq!(std::fs::metadata(h.join("server.log")).unwrap().len(), 0);
    assert_eq!(
        std::fs::metadata(h.join("server.log.old")).unwrap().len(),
        SERVER_LOG_KEEP
    );
}

#[cfg(unix)]
#[test]
fn copies_of_the_state_are_as_private_as_the_state() {
    use std::os::unix::fs::PermissionsExt;
    let h = tmp("bkperm");
    let mode = |p: &Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    };
    mode(&h, 0o700);
    let version = h.join("backups/0.9.0");
    let text = version.join("scrollback");
    std::fs::create_dir_all(&text).unwrap();
    // A link leads out of the home: what is there is left alone.
    let outside = tmp("bkperm-out");
    std::fs::write(outside.join("theirs"), "x").unwrap();
    mode(&outside.join("theirs"), 0o644);
    std::os::unix::fs::symlink(&*outside, h.join("backups/link")).unwrap();
    let files = [version.join("state.json"), text.join("p1.bin")];
    let dirs = [h.join("backups"), version, text];
    for f in &files {
        std::fs::write(f, "x").unwrap();
        mode(f, 0o644);
    }
    for d in &dirs {
        mode(d, 0o755);
    }
    let check = || {
        let r = diagnose(&h, false);
        r.checks
            .into_iter()
            .find(|c| c.id == "permissions")
            .unwrap()
    };
    let c = check();
    assert_eq!(c.level, Level::Warn, "{}", c.summary);
    assert_eq!(c.safe_fixes.len(), 5, "{}", c.summary);
    for f in &c.safe_fixes {
        apply(f).unwrap();
    }
    assert_eq!(check().level, Level::Ok, "{}", check().summary);
    let is = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert!(files.iter().all(|f| is(f) == 0o600) && dirs.iter().all(|d| is(d) == 0o700));
    assert_eq!(is(&outside.join("theirs")), 0o644);
}

#[test]
fn journal_and_crash_reports_are_reported() {
    let h = tmp("journal");
    std::fs::write(
        h.join("state.json"),
        br#"{"sessions":[{"id":"s1"}],"panes":{},"journal_gen":3}"#,
    )
    .unwrap();
    let mut j = lb_proto::wal::header(3).to_vec();
    lb_proto::wal::encode_record(b"{}", &mut j);
    j.extend_from_slice(&[9, 0, 0]);
    std::fs::write(h.join("state.journal"), &j).unwrap();
    let c = check_journal(&h);
    assert_eq!(c.level, Level::Info, "{}", c.summary);
    assert!(c.summary.contains("1 record"), "{}", c.summary);
    assert!(c.summary.contains("torn"), "{}", c.summary);
    std::fs::create_dir_all(h.join("crashes")).unwrap();
    std::fs::write(
        h.join("crashes/ladybirdd-1-2-0.txt"),
        "program: ladybirdd\ntime: 2026-12-23T00:00:00.000Z\npanic: boom\n",
    )
    .unwrap();
    let crashes = list_crashes(&h);
    assert_eq!(crashes.len(), 1);
    assert_eq!(crashes[0].panic, "boom");
    assert_eq!(check_crashes(&h, &crashes).level, Level::Warn);
}

#[test]
fn pem_decodes() {
    let pem = "-----BEGIN CERTIFICATE-----\nAAEC\nAw==\n-----END CERTIFICATE-----\n";
    assert_eq!(pem_der(pem), Some(vec![0, 1, 2, 3]));
    assert_eq!(pem_der("junk"), None);
}

/// Nobody is told to stop a server that can be replaced while it runs.
#[test]
fn an_older_server_is_not_stopped_needlessly() {
    use serde_json::json;
    let new = json!({ "hands_over": true });
    let old = json!({});
    assert!(how_to_change(Some(&new), "2.0.0", "2.0.1").contains("lb server restart"));
    assert!(how_to_change(Some(&old), "1.0.0", "2.0.0").contains("lb kill-server"));
    // An older version never takes over from a newer one.
    assert!(how_to_change(Some(&new), "2.0.1", "2.0.0").contains("lb server stop"));
}
