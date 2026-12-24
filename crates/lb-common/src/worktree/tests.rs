//! Against real git, in temp repositories with their own config.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "lb-wt-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(std::fs::canonicalize(d).unwrap())
    }
    fn repo(&self, name: &str) -> PathBuf {
        let d = self.0.join(name);
        std::fs::create_dir_all(&d).unwrap();
        g(&d, &["init", "-q", "-b", "main"]);
        configure(&d);
        commit(&d, "README", "hello\n");
        d
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn configure(d: &Path) {
    for (k, v) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", ".git/hooks"),
        ("protocol.file.allow", "always"),
    ] {
        g(d, &["config", k, v]);
    }
}

fn g(d: &Path, args: &[&str]) -> String {
    git(d, args).unwrap_or_else(|e| panic!("{}: {e}", d.display()))
}

fn write(d: &Path, f: &str, body: &str) {
    let p = d.join(f);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn commit(d: &Path, f: &str, body: &str) -> String {
    write(d, f, body);
    g(d, &["add", "-A"]);
    g(d, &["commit", "-q", "-m", &format!("add {f}")]);
    g(d, &["rev-parse", "HEAD"])
}

fn read(d: &Path, f: &str) -> String {
    std::fs::read_to_string(d.join(f)).unwrap()
}

fn paths(c: &[Conflict]) -> Vec<&str> {
    c.iter().map(|c| c.path.as_str()).collect()
}

#[test]
fn names_are_safe() {
    for (raw, want) in [
        ("worker 1", "worker-1"),
        ("../../etc", "etc"),
        ("-x", "x"),
        ("a..b", "a-b"),
        ("a....b", "a--b"),
        ("a...b", "a-.b"),
        ("x.lock", "x"),
        ("x..lock", "x-lock"),
        ("x.lock.lock", "x"),
        ("", "wt"),
        ("한글", "wt"),
        ("fix\nthe\tbug", "fix-the-bug"),
    ] {
        assert_eq!(sanitize_name(raw), want, "{raw:?}");
        assert_eq!(sanitize_name(want), want, "stable");
    }
    assert_eq!(sanitize_name(&"a".repeat(100)).len(), 64);
    // Every result is a branch name git accepts.
    let t = Tmp::new("names");
    for raw in ["@{-1}", "a~1^2:3", "a?*[b", "\\", "..a.lock..", "-", "a/.b"] {
        let b = format!("{BRANCH_PREFIX}{}", sanitize_name(raw));
        g(&t.0, &["check-ref-format", "--branch", &b]);
    }
    assert_eq!(numbered("fix", 1), "fix");
    assert_eq!(numbered("fix", 12), "fix-12");
    let long = numbered(&"a".repeat(64), 7);
    assert!(long.len() == 64 && long.ends_with("a-7"), "{long}");
}

#[test]
fn main_checkout_of_every_layout() {
    let t = Tmp::new("layout");
    let r = t.repo("plain");
    let sub = r.join("a/b");
    std::fs::create_dir_all(&sub).unwrap();
    let w = create(&sub, "w", None, None).unwrap();
    for d in [r.as_path(), sub.as_path(), Path::new(&w.path)] {
        let x = Repo::of(d).unwrap();
        assert_eq!((x.path.as_path(), x.bare), (r.as_path(), false), "{d:?}");
    }

    // A submodule is a repository of its own, also from one of its worktrees.
    let sup = t.repo("super");
    g(
        &sup,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            r.to_str().unwrap(),
            "mod",
        ],
    );
    g(&sup, &["commit", "-q", "-m", "sub"]);
    let module = sup.join("mod");
    let sw = create(&module, "s", None, None).unwrap();
    assert_eq!(sw.repo, module.to_str().unwrap());
    assert_eq!(Repo::of(Path::new(&sw.path)).unwrap().path, module);
    let head = g(&sup, &["rev-parse", "HEAD"]);
    assert_eq!(Repo::of(&sup).unwrap().submodules(&head), ["mod"]);
    assert!(Repo::of(&r).unwrap().submodules("HEAD").is_empty());

    // Bare: by itself, from a worktree, and as `.git` next to its worktrees.
    let bare = t.0.join("bare repo.git");
    g(&r, &["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    let x = Repo::of(&bare).unwrap();
    assert_eq!((x.path.as_path(), x.bare), (bare.as_path(), true));
    let bw = create(&bare, "b", None, None).unwrap();
    verify(&bw).unwrap();
    assert_eq!(Repo::of(Path::new(&bw.path)).unwrap(), x);
    let hub = t.0.join("hub");
    std::fs::create_dir_all(&hub).unwrap();
    let dot = hub.join(".git");
    g(&r, &["clone", "-q", "--bare", ".", dot.to_str().unwrap()]);
    let x = Repo::of(&hub).unwrap();
    assert_eq!((x.path.as_path(), x.bare), (hub.as_path(), true));
    let e = check_main(&x, "main").unwrap_err().0;
    assert!(e.contains("bare repository"), "{e}");

    // A separate git directory: known from the checkout, refused from elsewhere.
    let sep = t.0.join("sep");
    let gd = t.0.join("sep-git");
    g(
        &t.0,
        &[
            "init",
            "-q",
            "-b",
            "main",
            "--separate-git-dir",
            gd.to_str().unwrap(),
            sep.to_str().unwrap(),
        ],
    );
    configure(&sep);
    commit(&sep, "f", "x\n");
    let sw = create(&sep, "s", None, None).unwrap();
    assert_eq!(sw.repo, sep.to_str().unwrap());
    let e = Repo::of(Path::new(&sw.path)).unwrap_err().0;
    assert!(e.contains("from the main checkout"), "{e}");

    let plain = t.0.join("nothing");
    std::fs::create_dir_all(&plain).unwrap();
    let e = Repo::of(&plain).unwrap_err().0;
    assert!(e.contains("not inside a git repository"), "{e}");
    g(&plain, &["init", "-q", "-b", "main"]);
    let e = create(&plain, "x", None, None).unwrap_err().0;
    assert!(e.contains("no commits yet"), "{e}");
}

#[test]
fn parallel_spawns_never_share_a_name() {
    let t = Tmp::new("race");
    let r = t.repo("한글 repo with spaces");
    let made: Vec<Worktree> = std::thread::scope(|s| {
        let h: Vec<_> = (0..12)
            .map(|_| s.spawn(|| create(&r, "same", None, None).unwrap()))
            .collect();
        h.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut names: Vec<&str> = made.iter().map(|w| w.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 12, "{names:?}");
    for w in &made {
        verify(w).unwrap();
        assert_eq!(head_branch(Path::new(&w.path)).as_deref(), Some(&*w.branch));
        assert_eq!(read(Path::new(&w.path), "README"), "hello\n");
    }
    // One exclude line, and a clean main checkout.
    let ex = read(&r, ".git/info/exclude");
    assert!(ex.lines().any(|l| l == "/.ladybird/"), "{ex}");
    assert!(status(&r, Untracked::All).unwrap().is_empty());
}

#[test]
fn a_taken_name_is_never_touched() {
    let t = Tmp::new("taken");
    let r = t.repo("r");
    let base = g(&r, &["rev-parse", "HEAD"]);
    let repo = Repo::of(&r).unwrap();
    let root = repo.root(None).unwrap();
    // A branch of that name, in another case, packed: two refs that would share one file.
    g(&r, &["branch", "lb/Fix"]);
    g(&r, &["pack-refs", "--all"]);
    let taken = |n: &str| add(&repo, &planned(&repo, &root, n, &base).unwrap());
    assert_eq!(taken("fix"), Err(AddError::Taken));
    assert!(!root.join("fix").exists());
    // A directory of that name with someone's file in it.
    write(&root, "dir/keep.txt", "mine");
    assert_eq!(taken("dir"), Err(AddError::Taken));
    assert_eq!(read(&root, "dir/keep.txt"), "mine");
    assert_eq!(create(&r, "dir", None, None).unwrap().name, "dir-2");
    // A branch named `lb` leaves no room for `lb/...`: said plainly, nothing left behind.
    let r2 = t.repo("r2");
    g(&r2, &["branch", "lb"]);
    let e = create(&r2, "x", None, None).unwrap_err().0;
    assert!(e.contains("rename that branch"), "{e}");
    assert!(!r2.join(".ladybird/worktrees/x").exists());
}

#[cfg(unix)]
#[test]
fn a_failed_checkout_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;
    let t = Tmp::new("fail");
    let r = t.repo("r");
    // A smudge filter that fails, like a disk that fills up during the checkout.
    write(&r, ".gitattributes", "*.dat filter=broken\n");
    commit(&r, "x.dat", "data\n");
    g(&r, &["config", "filter.broken.smudge", "false"]);
    g(&r, &["config", "filter.broken.required", "true"]);
    let e = create(&r, "w", None, None).unwrap_err().0;
    assert!(e.contains("worktree add"), "{e}");
    assert!(!r.join(".ladybird/worktrees/w").exists());
    assert!(!branch_exists(&r, "lb/w"));
    assert_eq!(g(&r, &["worktree", "list"]).lines().count(), 1);
    // The name is free again once it works.
    g(&r, &["config", "filter.broken.required", "false"]);
    g(&r, &["config", "filter.broken.smudge", "cat"]);
    assert_eq!(create(&r, "w", None, None).unwrap().name, "w");
    // A root that cannot be written.
    let ro = t.0.join("ro");
    std::fs::create_dir_all(&ro).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    let e = create(&r, "z", None, Some(ro.join("in").to_str().unwrap()))
        .unwrap_err()
        .0;
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(e.contains("creating"), "{e}");
    assert!(!branch_exists(&r, "lb/z"));
}

#[test]
fn exclude_names_only_the_root() {
    let r = Path::new("/r");
    let line = |p: &str| exclude_line(r, Path::new(p));
    assert_eq!(line("/r/.ladybird/worktrees").unwrap(), "/.ladybird/");
    assert_eq!(line("/r/src/wt").unwrap(), "/src/wt/");
    assert_eq!(line("/r/a[1]*/w t").unwrap(), "/a\\[1]\\*/w t/");
    assert_eq!(line("/elsewhere/wt"), None);
    assert_eq!(line("/r"), None);

    let t = Tmp::new("exclude");
    let repo = t.repo("r");
    let ex = repo.join(".git/info/exclude");
    std::fs::create_dir_all(ex.parent().unwrap()).unwrap();
    // The user's own lines, not UTF-8 and without a final newline, survive.
    std::fs::write(&ex, b"caf\xe9.txt").unwrap();
    create(&repo, "w", None, Some("src/wt")).unwrap();
    assert_eq!(std::fs::read(&ex).unwrap(), b"caf\xe9.txt\n/src/wt/\n");
    write(&repo, "src/new.rs", "fn f() {}\n");
    let st = status(&repo, Untracked::All).unwrap();
    assert_eq!(st.len(), 1, "{st:?}");
    assert_eq!(st[0].path, "src/new.rs");
}

#[test]
fn work_state_sees_everything_that_could_be_lost() {
    let t = Tmp::new("state");
    let r = t.repo("r");
    let w = create(&r, "w", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    let into = "refs/heads/main";
    let st = work_state(&w, into).unwrap();
    assert!(st.exists && st.loses(&w, "main").is_none(), "{st:?}");
    write(&wt, "새 파일 1.txt", "x\n");
    let st = work_state(&w, into).unwrap();
    assert_eq!(st.dirty[0].path, "새 파일 1.txt", "no octal quoting");
    assert!(st.loses(&w, "main").unwrap().contains("uncommitted"));
    commit_all(&w, "-m starts with a dash\n\nand has a body").unwrap();
    assert_eq!(work_state(&w, into).unwrap().ahead, 1);
    // A tag named like the target branch does not confuse the count.
    g(&wt, &["tag", "main"]);
    assert_eq!(work_state(&w, into).unwrap().ahead, 1);
    // Commits on a detached HEAD are on no branch.
    g(&wt, &["checkout", "-q", "--detach"]);
    commit(&wt, "lost", "x");
    let st = work_state(&w, into).unwrap();
    assert_eq!((st.on_branch.as_deref(), st.stray), (None, 1));
    assert!(st.loses(&w, "main").unwrap().contains("detached HEAD"));
    let e = commit_all(&w, "x").unwrap_err().0;
    assert!(e.contains("detached HEAD"), "{e}");
    // A count that cannot be made is an error, not zero.
    assert!(work_state(&w, "refs/heads/nope").is_err());

    // The directory removed by hand: the branch still counts, and can still be cleaned up.
    let w2 = create(&r, "gone", None, None).unwrap();
    commit(Path::new(&w2.path), "f", "x");
    std::fs::remove_dir_all(&w2.path).unwrap();
    let st = work_state(&w2, into).unwrap();
    assert!(!st.exists && st.ahead == 1);
    remove_dir(&w2, false).unwrap();
    assert!(!registered(&w2).unwrap());
    remove_dir(&w2, false).unwrap();
    assert!(remove_branch(&w2, into, false).is_err());
    assert_eq!(remove_branch(&w2, into, true).unwrap(), st.head);
    assert_eq!(remove_branch(&w2, into, true).unwrap(), None);
}

#[test]
fn a_directory_that_stopped_being_a_worktree_is_left_alone() {
    let t = Tmp::new("notwt");
    let r = t.repo("r");
    let w = create(&r, "w", None, None).unwrap();
    write(&r, "untracked in main", "mine\n");
    write(Path::new(&w.path), "work", "x\n");
    std::fs::remove_file(Path::new(&w.path).join(".git")).unwrap();
    for e in [
        verify(&w).unwrap_err(),
        work_state(&w, "refs/heads/main").map(|_| ()).unwrap_err(),
        commit_all(&w, "x").unwrap_err(),
        snapshot(&w).map(|_| ()).unwrap_err(),
        remove_dir(&w, true).unwrap_err(),
        changes(&w, "HEAD").map(|_| ()).unwrap_err(),
    ] {
        assert!(e.0.contains("no longer a git worktree"), "{e}");
    }
    assert_eq!(g(&r, &["log", "--format=%s"]), "add README");
    assert!(Path::new(&w.path).join("work").exists());
}

#[test]
fn rollback_keeps_work_that_already_happened() {
    let t = Tmp::new("rollback");
    let r = t.repo("r");
    let w = create(&r, "w", None, None).unwrap();
    rollback(&w).unwrap();
    assert!(!Path::new(&w.path).exists() && !branch_exists(&r, "lb/w"));
    let w = create(&r, "w", None, None).unwrap();
    write(Path::new(&w.path), "early", "x");
    assert!(rollback(&w).unwrap_err().0.contains("kept"));
    assert!(Path::new(&w.path).join("early").exists() && branch_exists(&r, "lb/w"));
}

#[test]
fn submodules_do_not_block_or_lose_anything() {
    let t = Tmp::new("submod");
    let lib = t.repo("lib");
    let r = t.repo("r");
    g(
        &r,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            lib.to_str().unwrap(),
            "lib",
        ],
    );
    g(&r, &["commit", "-q", "-m", "sub"]);
    let w = create(&r, "w", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    g(
        &wt,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "update",
            "--init",
        ],
    );
    let into = "refs/heads/main";
    let st = work_state(&w, into).unwrap();
    assert_eq!(st.submodules.len(), 1);
    assert!(st.loses(&w, "main").is_none(), "{st:?}");
    // A commit made inside the submodule and recorded: it exists nowhere else.
    configure(&wt.join("lib"));
    commit(&wt.join("lib"), "new", "x\n");
    g(&wt, &["add", "lib"]);
    g(&wt, &["commit", "-q", "-m", "bump"]);
    let st = work_state(&w, "HEAD").unwrap();
    assert_eq!(st.submodules[0].unpushed, 1);
    g(&r, &["merge", "-q", "--ff-only", "lb/w"]);
    let st = work_state(&w, into).unwrap();
    assert!(st.loses(&w, "main").unwrap().contains("submodule lib"));
    // git itself would refuse without --force; clean ones go.
    let w2 = create(&r, "w2", None, None).unwrap();
    remove_dir(&w2, false).unwrap();
    assert!(!Path::new(&w2.path).exists());
    remove_dir(&w, false).unwrap();
    assert!(!wt.exists());
}

#[test]
fn changes_count_commits_edits_and_new_files() {
    let t = Tmp::new("changes");
    let r = t.repo("r");
    commit(&r, "keep", "1\n2\n3\n4\n5\n6\n7\n8\n");
    let base = commit(&r, "old name", "a\nb\nc\nd\ne\n");
    let w = create(&r, "w", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    assert_eq!(changes(&w, &base).unwrap(), Changes::default());
    commit(&wt, "committed", "x\ny\n");
    write(&wt, "README", "changed\n");
    write(&wt, "디렉터리/new.txt", "1\n2\n3\n");
    std::fs::rename(wt.join("old name"), wt.join("new name")).unwrap();
    std::fs::write(wt.join("bin"), [0u8, 1, 2, 0]).unwrap();
    write(&wt, ".gitignore", "ignored\n");
    write(&wt, "ignored", "secret\n");
    let index = |d: &Path| std::fs::read(d.join(g(d, &["rev-parse", "--git-path", "index"])));
    let before = index(&wt).unwrap();
    let c = changes(&w, &base).unwrap();
    let find = |p: &str| {
        c.files
            .iter()
            .find(|f| f.path == p)
            .unwrap_or_else(|| panic!("{p} in {c:?}"))
    };
    assert_eq!(find("committed").insertions, 2);
    assert_eq!(
        (find("README").insertions, find("README").deletions),
        (1, 1)
    );
    assert_eq!(find("디렉터리/new.txt").insertions, 3);
    assert_eq!(find("new name").from.as_deref(), Some("old name"));
    assert!(find("bin").binary);
    assert!(!c.files.iter().any(|f| f.path == "ignored"));
    assert_eq!(c.files.len(), 6, "{c:?}");
    assert_eq!((c.insertions, c.deletions), (2 + 1 + 3 + 1, 1));
    assert_eq!(
        index(&wt).unwrap(),
        before,
        "the agent's index is untouched"
    );
    let gd = PathBuf::from(g(&wt, &["rev-parse", "--absolute-git-dir"]));
    assert!(
        !std::fs::read_dir(gd)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("lb-index")),
        "no private index left"
    );
    let (n, list) = commits(&wt, &base, "HEAD", 10).unwrap();
    assert_eq!((n, list[0].subject.as_str()), (1, "add committed"));
}

#[test]
fn merge_reports_conflicts_and_changes_nothing() {
    let t = Tmp::new("merge");
    let r = t.repo("r");
    commit(&r, "f", "a\nb\nc\n");
    let repo = Repo::of(&r).unwrap();
    let w = create(&r, "w", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    assert_eq!(
        merge_branch(&repo, &w, "main", "m", OnConflict::Stop).unwrap(),
        MergeOutcome::Nothing
    );
    commit(&wt, "f", "a\ntheirs\nc\n");
    commit(&wt, "extra", "x\n");
    let head = commit(&r, "f", "a\nours\nc\n");

    let got = merge_branch(&repo, &w, "main", "m", OnConflict::Stop).unwrap();
    let MergeOutcome::Conflicts(c) = got else {
        panic!("{got:?}")
    };
    assert_eq!(paths(&c), ["f"]);
    assert_eq!(c[0].kind, "contents");
    assert_eq!(g(&r, &["rev-parse", "HEAD"]), head);
    assert!(status(&r, Untracked::All).unwrap().is_empty());
    assert!(!r.join("extra").exists());

    // Left on request, and then nothing else is started on top of it.
    let got = merge_branch(&repo, &w, "main", "m", OnConflict::Leave).unwrap();
    assert!(
        matches!(&got, MergeOutcome::Left(c) if paths(c) == ["f"]),
        "{got:?}"
    );
    assert!(read(&r, "f").contains("<<<<<<<"));
    let e = check_main(&repo, "main").unwrap_err().0;
    assert!(e.contains("middle of a merge"), "{e}");
    // Resolved to our side the status is clean, but it still is the user's merge.
    g(&r, &["checkout", "HEAD", "--", "f"]);
    g(&r, &["rm", "-q", "-f", "extra"]);
    assert!(status(&r, Untracked::No).unwrap().is_empty());
    let e = merge_branch(&repo, &w, "main", "m", OnConflict::Stop)
        .unwrap_err()
        .0;
    assert!(e.contains("middle of a merge"), "{e}");
    assert!(r.join(".git/MERGE_HEAD").exists(), "not aborted for them");
    g(&r, &["merge", "--abort"]);

    // Untracked files in the way: git's reason, nothing changed.
    g(&wt, &["checkout", "-q", "HEAD~2", "--", "f"]);
    g(&wt, &["commit", "-q", "-m", "undo f"]);
    write(&r, "extra", "untracked, mine\n");
    let e = merge_branch(&repo, &w, "main", "m", OnConflict::Stop)
        .unwrap_err()
        .0;
    assert!(e.contains("changed nothing") && e.contains("extra"), "{e}");
    assert_eq!(read(&r, "extra"), "untracked, mine\n");
    std::fs::remove_file(r.join("extra")).unwrap();

    // Not on the branch, dirty, or detached: refused.
    write(&r, "f", "wip\n");
    let e = check_main(&repo, "main").unwrap_err().0;
    assert!(e.contains("uncommitted changes"), "{e}");
    g(&r, &["checkout", "-q", "--", "f"]);
    g(&r, &["checkout", "-q", "--detach"]);
    let e = check_main(&repo, "main").unwrap_err().0;
    assert!(e.contains("detached HEAD"), "{e}");
    g(&r, &["checkout", "-q", "main"]);

    let got = merge_branch(&repo, &w, "main", "Merge it", OnConflict::Stop).unwrap();
    assert!(matches!(got, MergeOutcome::Merged(_)), "{got:?}");
    assert_eq!(read(&r, "extra"), "x\n");
    assert_eq!(read(&r, "f"), "a\nours\nc\n");
    assert_eq!(g(&r, &["log", "-1", "--format=%s"]), "Merge it");
}

#[cfg(unix)]
#[test]
fn a_hook_that_refuses_the_merge_leaves_no_trace() {
    use std::os::unix::fs::PermissionsExt;
    let t = Tmp::new("hook");
    let r = t.repo("r");
    let repo = Repo::of(&r).unwrap();
    let w = create(&r, "w", None, None).unwrap();
    commit(Path::new(&w.path), "new", "x\n");
    write(
        &r,
        ".git/hooks/commit-msg",
        "#!/bin/sh\necho no thanks >&2\nexit 1\n",
    );
    std::fs::set_permissions(
        r.join(".git/hooks/commit-msg"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let head = g(&r, &["rev-parse", "HEAD"]);
    let e = merge_branch(&repo, &w, "main", "m", OnConflict::Stop)
        .unwrap_err()
        .0;
    assert!(e.contains("no thanks"), "{e}");
    assert_eq!(g(&r, &["rev-parse", "HEAD"]), head);
    check_main(&repo, "main").unwrap();
    assert!(!r.join("new").exists());
}

#[test]
fn selected_files_are_merged_three_way() {
    let t = Tmp::new("files");
    let r = t.repo("r");
    commit(&r, "f", "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    commit(&r, "gone", "x\n");
    commit(&r, "moved/old.txt", "a\nb\nc\nd\ne\nf\n");
    commit(&r, "clash", "a\n");
    let repo = Repo::of(&r).unwrap();
    let w = create(&r, "w", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    write(&wt, "f", "1\n2\n3\n4\n5\n6\n7\n8\nnine\n");
    std::fs::remove_file(wt.join("gone")).unwrap();
    std::fs::rename(wt.join("moved/old.txt"), wt.join("moved/new.txt")).unwrap();
    write(&wt, "clash", "theirs\n");
    write(&wt, "dir with space/새 파일.txt", "new\n");
    write(&wt, "dir with space/-dash", "d\n");
    write(&wt, "unwanted", "no\n");
    commit_all(&w, "all the work").unwrap();
    // Meanwhile on main: another line of f, and the same line of clash.
    write(&r, "clash", "ours\n");
    commit(&r, "f", "one\n2\n3\n4\n5\n6\n7\n8\n9\n");
    let pick = |p: &[&str], on| {
        let p: Vec<String> = p.iter().map(|s| s.to_string()).collect();
        merge_files(&repo, &w, "main", &p, "take some", on)
    };
    let got = pick(
        &["f", "gone", "./dir with space/", "moved/new.txt"],
        OnConflict::Stop,
    )
    .unwrap();
    assert!(matches!(got, MergeOutcome::Merged(_)), "{got:?}");
    assert_eq!(read(&r, "f"), "one\n2\n3\n4\n5\n6\n7\n8\nnine\n");
    assert!(!r.join("gone").exists() && !r.join("moved/old.txt").exists());
    assert_eq!(read(&r, "moved/new.txt"), "a\nb\nc\nd\ne\nf\n");
    assert_eq!(read(&r, "dir with space/새 파일.txt"), "new\n");
    assert_eq!(read(&r, "dir with space/-dash"), "d\n");
    assert!(!r.join("unwanted").exists());
    assert_eq!(read(&r, "clash"), "ours\n");
    assert_eq!(
        g(&r, &["log", "-1", "--format=%s %p"]).split(' ').count(),
        3
    );
    assert!(status(&r, Untracked::All).unwrap().is_empty());

    assert_eq!(
        pick(&["f"], OnConflict::Stop).unwrap(),
        MergeOutcome::Nothing
    );
    let head = g(&r, &["rev-parse", "HEAD"]);
    let got = pick(&["clash", "unwanted"], OnConflict::Stop).unwrap();
    assert!(
        matches!(&got, MergeOutcome::Conflicts(c) if paths(c) == ["clash"]),
        "{got:?}"
    );
    assert_eq!(g(&r, &["rev-parse", "HEAD"]), head);
    assert!(status(&r, Untracked::All).unwrap().is_empty());
    let e = pick(&["README"], OnConflict::Stop).unwrap_err().0;
    assert!(e.contains("did not change \"README\""), "{e}");
    // `f` is not a prefix match for other names, and an empty path selects nothing.
    assert!(pick(&["un"], OnConflict::Stop).is_err());
    assert!(pick(&[""], OnConflict::Stop).is_err());
    let got = pick(&["clash"], OnConflict::Leave).unwrap();
    assert!(matches!(got, MergeOutcome::Left(_)), "{got:?}");
    assert!(read(&r, "clash").contains(">>>>>>>"));
    g(&r, &["cherry-pick", "--abort"]);
    check_main(&repo, "main").unwrap();
    let left: Vec<_> = std::fs::read_dir(r.join(".git"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("lb-pick"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Git before 2.40 cannot try a pick in memory (Debian 12 has 2.39): the pick itself then finds
/// that there is nothing to take, and stops.
#[test]
fn a_pick_of_what_is_there_already_is_not_a_failure() {
    let t = Tmp::new("empty-pick");
    let r = t.repo("r");
    g(&r, &["checkout", "-q", "-b", "side"]);
    commit(&r, "f", "same\n");
    let part = g(&r, &["rev-parse", "HEAD"]);
    g(&r, &["checkout", "-q", "main"]);
    commit(&r, "f", "same\n");
    let head = g(&r, &["rev-parse", "HEAD"]);
    for on in [OnConflict::Stop, OnConflict::Leave] {
        let e = git(&r, &["cherry-pick", &part]);
        assert!(e.is_err());
        let got = super::merge::settle(&r, e, "CHERRY_PICK_HEAD", "cherry-pick", None, on);
        assert_eq!(got.unwrap(), MergeOutcome::Nothing);
        assert_eq!(g(&r, &["rev-parse", "HEAD"]), head);
        assert!(!r.join(".git/CHERRY_PICK_HEAD").exists());
    }
}

#[test]
fn records_round_trip() {
    let t = Tmp::new("records");
    let mut w = Worktree {
        name: "a".into(),
        path: "/x/a".into(),
        branch: "lb/a".into(),
        repo: "/x".into(),
        ..Default::default()
    };
    save_record(&t.0, &w).unwrap();
    w.repo = "/y".into();
    w.fleet = Some("fix/claude-1".into());
    save_record(&t.0, &w).unwrap();
    std::fs::write(records_dir(&t.0).join(".a.json.tmp1.2"), "{").unwrap();
    std::fs::write(records_dir(&t.0).join("broken.json"), "{").unwrap();
    let all = records(&t.0);
    assert_eq!(all.len(), 2, "same name in two repositories");
    assert_eq!(all[1], w);
    remove_record(&t.0, &w);
    assert_eq!(records(&t.0).len(), 1);
}

/// Every state a `kill -9` during `add` can leave behind.
#[test]
fn an_interrupted_add_is_finished_or_undone() {
    let t = Tmp::new("resume");
    let r = t.repo("r");
    let repo = Repo::of(&r).unwrap();
    let base = g(&r, &["rev-parse", "HEAD"]);
    let root = repo.root(None).unwrap();
    let make = |n: &str| {
        let w = planned(&repo, &root, n, &base).unwrap();
        add(&repo, &w).unwrap();
        w
    };
    let again = |w: &Worktree| {
        assert!(!Path::new(&w.path).exists() && !branch_exists(&r, &w.branch));
        assert_eq!(make(&w.name).path, w.path);
    };
    // Complete.
    let w = make("done");
    assert!(resume_add(&w).unwrap());
    // Only the directory; the directory and the branch.
    for branch in [false, true] {
        let w = make("claimed");
        remove_dir(&w, false).unwrap();
        if !branch {
            remove_branch(&w, "HEAD", false).unwrap();
        }
        std::fs::create_dir(&w.path).unwrap();
        assert!(!resume_add(&w).unwrap());
        again(&w);
        remove_dir(&w, false).unwrap();
        remove_branch(&w, "HEAD", false).unwrap();
    }
    // Half checked out, git gone.
    let w = make("half");
    let gd = PathBuf::from(g(Path::new(&w.path), &["rev-parse", "--absolute-git-dir"]));
    std::fs::write(gd.join("locked"), "initializing").unwrap();
    std::fs::remove_file(Path::new(&w.path).join("README")).unwrap();
    assert!(!resume_add(&w).unwrap());
    again(&w);
    // git is still at it: waited for.
    let w = make("slow");
    let gd = PathBuf::from(g(Path::new(&w.path), &["rev-parse", "--absolute-git-dir"]));
    std::fs::write(gd.join("locked"), "initializing").unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::remove_file(gd.join("locked")).unwrap();
        });
        assert!(resume_add(&w).unwrap());
    });
    // Somebody's files or commits: kept.
    write(Path::new(&w.path), "work", "x");
    assert!(resume_add(&w).unwrap_err().0.contains("has changes"));
    let w = make("other");
    remove_dir(&w, false).unwrap();
    write(Path::new(&w.path), "mine", "x");
    assert!(resume_add(&w).is_err());
    assert!(Path::new(&w.path).join("mine").exists());
}

/// lb was killed right after it started a git that is slow to begin: that git holds the lock.
#[cfg(unix)]
#[test]
fn a_git_that_outlived_lb_is_waited_for() {
    let t = Tmp::new("orphan");
    let r = t.repo("r");
    let repo = Repo::of(&r).unwrap();
    let base = g(&r, &["rev-parse", "HEAD"]);
    let w = planned(&repo, &repo.root(None).unwrap(), "slow", &base).unwrap();
    let lock = RepoLock::new(&repo.common);
    std::fs::create_dir(&w.path).unwrap();
    lock.git(&r, &["update-ref", &w.branch_ref(), &base, ""])
        .unwrap();
    // An alias is the simplest git that takes its time.
    let late = format!(
        "alias.late=!sleep 0.4; exec git worktree add --quiet -- '{}' {}",
        w.path, w.branch
    );
    let mut orphan = lock
        .command(&r)
        .args(["-c", &late, "late"])
        .spawn()
        .unwrap();
    // The kernel does this to a killed lb.
    drop(lock);
    assert_eq!(resume_add(&w), Ok(true), "it was finished by then");
    assert!(orphan.wait().unwrap().success());
    assert!(Path::new(&w.path).join("README").exists());
}

#[test]
fn discard_keeps_or_can_bring_back_everything() {
    let t = Tmp::new("discard");
    let r = t.repo("r");
    let into = "refs/heads/main";
    let w = create(&r, "w", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    let sha = commit(&wt, "done", "x");
    let before = fingerprint(&w).unwrap();
    assert_eq!(fingerprint(&w).unwrap(), before);
    write(&wt, "wip", "y");
    let dirty = fingerprint(&w).unwrap();
    assert_ne!(dirty, before);
    write(&wt, "wip", "yy");
    assert_ne!(fingerprint(&w).unwrap(), dirty);
    assert!(
        discard(&w, into, false, true)
            .unwrap_err()
            .0
            .contains("uncommitted")
    );
    std::fs::remove_file(wt.join("wip")).unwrap();
    assert!(
        discard(&w, into, false, true)
            .unwrap_err()
            .0
            .contains("not merged")
    );
    // Keeping the branch loses nothing.
    let d = discard(&w, into, false, false).unwrap();
    assert_eq!((d.branch, d.recover), (None, Some(sha.clone())));
    assert!(!wt.exists() && branch_exists(&r, "lb/w"));

    let w = create(&r, "x", None, None).unwrap();
    let wt = PathBuf::from(&w.path);
    write(&wt, "wip", "y");
    let d = discard(&w, into, true, true).unwrap();
    let id = d.recover.unwrap();
    assert_eq!((d.branch.as_ref(), d.snapshot_error), (Some(&id), None));
    assert_eq!(g(&r, &["show", &format!("{id}:wip")]), "y");
    assert!(!wt.exists() && !branch_exists(&r, "lb/x"));
}

#[test]
fn git_errors_fit_in_a_sentence() {
    let e = "error: unable to write file big\nfatal: Could not reset index file\n";
    assert_eq!(
        one_line(e),
        "error: unable to write file big; fatal: Could not reset index file (is the disk full?)"
    );
    let e = "fatal: cannot create directory at 'x': No space left on device\n";
    assert_eq!(one_line(e), e.trim());
    assert_eq!(one_line("\n"), "");
}

#[test]
fn a_patch_shows_what_changes_counts_whatever_the_config_says() {
    let t = Tmp::new("patch");
    let r = t.repo("r");
    commit(&r, "w/keep", "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    let base = commit(&r, "old name", "a\nb\nc\nd\n");
    // What the user may have in ~/.gitconfig: paths must still be told from prefixes.
    for (k, v) in [
        ("diff.mnemonicPrefix", "true"),
        ("diff.noprefix", "true"),
        ("diff.renames", "false"),
        ("color.ui", "always"),
    ] {
        g(&r, &["config", k, v]);
    }
    let w = create(&r, "p", None, None).unwrap();
    let d = Path::new(&w.path);
    g(d, &["mv", "old name", "new name"]);
    commit(d, "w/keep", "1\n2\n3\n4\nfive\n6\n7\n8\n9\n");
    write(d, "새/untracked *.txt", "x\n");
    write(d, ".gitignore", "ignored\n");
    write(d, "ignored", "no\n");
    let index = std::fs::read(git_read(d, &["rev-parse", "--git-path", "index"]).unwrap());
    let all = patch::PatchOptions {
        files: &[],
        context: None,
        max_bytes: 1 << 20,
    };
    let text = |p: &patch::Patch| String::from_utf8(p.bytes.clone()).unwrap();
    let p = patch::patch(&w, &base, all).unwrap();
    let s = text(&p);
    assert!(!p.truncated && p.total == s.len() as u64);
    for l in [
        "diff --git a/w/keep b/w/keep\n",
        "--- a/w/keep\n+++ b/w/keep\n@@ -2,7 +2,7 @@",
        "rename from old name\nrename to new name\n",
        "+++ b/새/untracked *.txt\t\n",
        "+++ b/.gitignore\n",
    ] {
        assert!(s.contains(l), "{l:?} in {s}");
    }
    assert!(!s.contains("+no") && !s.contains('\u{1b}'), "{s}");
    let n = changes(&w, &base).unwrap().files.len();
    assert_eq!(s.matches("diff --git ").count(), n);
    assert_eq!(
        std::fs::read(git_read(d, &["rev-parse", "--git-path", "index"]).unwrap()).ok(),
        index.ok(),
        "the agent's index is not touched"
    );

    // One file, with all of its lines; the star is no pattern.
    let one = |f: &str, context| {
        let files = [f.to_string()];
        let o = patch::PatchOptions {
            files: &files,
            context,
            ..all
        };
        patch::patch(&w, &base, o).map(|p| text(&p))
    };
    let s = one("w/keep", Some(100)).unwrap();
    assert!(s.contains("@@ -1,9 +1,9 @@") && s.matches("diff --git").count() == 1);
    assert_eq!(one("새/*", None).unwrap(), "");
    for bad in ["../r/README", "/etc/passwd", "a\0b", ""] {
        assert!(one(bad, None).unwrap_err().0.contains("not a path inside"));
    }
    // Cut at a line.
    let p = patch::patch(
        &w,
        &base,
        patch::PatchOptions {
            max_bytes: 30,
            ..all
        },
    )
    .unwrap();
    assert!(p.truncated && text(&p).starts_with("# lb review: diff truncated at 0 bytes"));

    // The directory is gone, the commit is not.
    let tip = branch_tip(&r, &w.branch).unwrap();
    let s = text(&patch::patch_between(&r, &base, &tip, all).unwrap());
    assert!(s.contains("+five\n") && !s.contains("untracked"), "{s}");
}

/// Git stores any bytes as a name. Taking such a file used to report "nothing to merge".
#[test]
fn a_name_that_is_not_utf8_is_refused_when_taken_alone() {
    let t = Tmp::new("bytes");
    let r = t.repo("r");
    let w = create(&r, "b", None, None).unwrap();
    let repo = Repo::of(&r).unwrap();
    let blob = g(&r, &["hash-object", "-w", "README"]);
    // Made in the object store: not every disk can hold such a name.
    let index = t.0.join("index");
    let with = |args: &[&str], input: &[u8]| {
        use std::io::Write as _;
        let mut c = command(&r);
        c.env("GIT_INDEX_FILE", &index).args(args);
        let mut c = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input).unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}");
        text(out.stdout)
    };
    with(&["read-tree", "HEAD"], b"");
    let mut info = format!("100644 {blob}\td/\u{fffd}ok\0100644 {blob}\td/caf").into_bytes();
    info.extend_from_slice(b"\xe9\0");
    with(&["update-index", "--add", "-z", "--index-info"], &info);
    let tree = with(&["write-tree"], b"");
    let tip = g(&r, &["commit-tree", &tree, "-p", "HEAD", "-m", "x"]);
    g(&r, &["update-ref", &w.branch_ref(), &tip]);
    let head = g(&r, &["rev-parse", "HEAD"]);
    let trial_only = |p: &str| {
        merge_files(
            &repo,
            &w,
            "main",
            &[p.to_string()],
            "take",
            OnConflict::Stop,
        )
    };
    for p in ["d/caf\u{fffd}", "d"] {
        let e = trial_only(p).unwrap_err().0;
        assert!(e.contains("not UTF-8"), "{e}");
    }
    assert_eq!(g(&r, &["rev-parse", "HEAD"]), head);
    // A name that really has this character is an ordinary one.
    let got = trial_only("d/\u{fffd}ok").unwrap();
    assert!(matches!(got, MergeOutcome::Merged(_)), "{got:?}");
}
