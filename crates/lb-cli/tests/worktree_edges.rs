//! `lb agent spawn --worktree` / `finish` where git or the file system is in an unusual state:
//! hooks' `GIT_DIR`, submodules, detached HEADs, bare repositories, paths with spaces and
//! Unicode, directories deleted by hand, parallel spawns, odd names and prompts. A real ladybirdd,
//! temp repositories, scripted stand-ins for agents.

mod common;
mod orch;

use common::{Server, path_str};
use orch::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn spawn_env(srv: &Server, repo: &Path, args: &[&str], env: &[(&str, &str)]) -> Value {
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let mut a = vec![
        "--json",
        "agent",
        "spawn",
        "claude",
        "--bin",
        path_str(&bin),
    ];
    a.extend_from_slice(args);
    let res = ok_json(&lb_in(srv, repo, &a, env), "agent spawn");
    let id = res["pane"]["id"].as_str().unwrap();
    srv.until(15, "the agent is done", || {
        (srv.pane(id)["status"]["state"] == "done").then_some(())
    });
    res
}

fn wt_of(res: &Value) -> PathBuf {
    PathBuf::from(res["worktree"]["path"].as_str().unwrap())
}

fn finish(srv: &Server, cwd: &Path, args: &[&str]) -> std::process::Output {
    let mut a = vec!["--json", "agent", "finish"];
    a.extend_from_slice(args);
    lb_in(srv, cwd, &a, &[])
}

fn fails_with(out: &std::process::Output, needle: &str) {
    assert!(!out.status.success(), "expected a failure: {needle}");
    assert!(
        stderr(out).contains(needle),
        "{needle:?} in {}",
        stderr(out)
    );
}

fn branches(srv: &Server, repo: &Path) -> Vec<String> {
    git(
        srv,
        repo,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .lines()
    .map(String::from)
    .collect()
}

#[test]
fn odd_paths_names_and_prompts() {
    let srv = Server::start("we-odd");
    let repo = repo(&srv, "내 repo (1) & co");
    let prompt = "- fix it\n- then \"test\" $HOME `id`\n--help";
    let res = spawn_env(
        &srv,
        &repo,
        &[
            "--label",
            "작업 1",
            "--worktree=작업 / ../x y",
            "--prompt",
            prompt,
        ],
        &[],
    );
    let wt = wt_of(&res);
    assert!(wt.starts_with(repo.join(".ladybird/worktrees")), "{wt:?}");
    let branch = res["worktree"]["branch"].as_str().unwrap();
    assert!(git_ok(
        &srv,
        &repo,
        &["check-ref-format", "--branch", branch]
    ));
    let id = res["pane"]["id"].as_str().unwrap();
    let shown = srv.until(10, "the agent's argv", || {
        let t = srv.capture(id);
        t.contains("--help]").then_some(t)
    });
    // One argument, verbatim: nothing expanded, no option read from it.
    assert!(shown.contains("$HOME `id`"), "{shown}");
    assert_eq!(srv.pane(id)["cwd"].as_str(), Some(path_str(&wt)));
    // Uncommitted files keep their names in the report.
    std::fs::write(wt.join("새 파일.txt"), "x\n").unwrap();
    let r = ok_json(&finish(&srv, &repo, &["작업 1"]), "report");
    assert_eq!(r["dirty"], json!(["?? 새 파일.txt"]));
    let r = ok_json(
        &finish(
            &srv,
            &repo,
            &["작업 1", "--merge", "--commit=- a dash\n\nbody", "--force"],
        ),
        "merge",
    );
    assert_eq!(
        (&r["action"], &r["worktree_removed"]),
        (&json!("merged"), &json!(true))
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("새 파일.txt")).unwrap(),
        "x\n"
    );
    assert!(!wt.exists());
}

/// `PATH` may have entries that are another folder everywhere: `.`, an empty one, `node_modules/.bin`. The programs that a
/// project has there were asked for by nobody: neither the server nor `lb` starts them.
#[test]
fn programs_that_a_project_brings_along_are_not_started() {
    use std::os::unix::fs::PermissionsExt;
    let mut srv = Server::prepare("we-planted");
    let repo = repo(&srv, "r");
    let remote = srv.user.join("remote.git");
    git(
        &srv,
        &repo,
        &["init", "-q", "--bare", path_str(&remote), "-b", "main"],
    );
    git(&srv, &repo, &["remote", "add", "origin", path_str(&remote)]);
    // The real one, in a folder of its own.
    let gh = srv.script("gh", "#!/bin/sh\necho https://pr.example/1\n");
    let ran = srv.home.join("ran");
    for dir in [repo.clone(), repo.join("node_modules/.bin")] {
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["git", "gh"] {
            let body = format!("#!/bin/sh\necho \"$0 $*\" >>'{}'\nexit 1\n", ran.display());
            std::fs::write(dir.join(name), body).unwrap();
            std::fs::set_permissions(dir.join(name), PermissionsExt::from_mode(0o755)).unwrap();
        }
    }
    // They are part of the project, so its worktrees have them too.
    git(&srv, &repo, &["add", "--force", "."]);
    git(&srv, &repo, &["commit", "-qm", "programs"]);
    let started = || std::fs::read_to_string(&ran).unwrap_or_default();
    let path = format!(
        ".::node_modules/.bin:{}:{}",
        gh.parent().unwrap().display(),
        std::env::var("PATH").unwrap()
    );
    let env = [("PATH", path.as_str())];

    // The server asks git about the folder of every pane, without being told to.
    srv.spawn_in(&repo, &env);
    let r = srv.call("session.create", json!({ "cwd": path_str(&repo) }));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    srv.until(20, "the branch of the pane", || {
        (srv.pane(&id)["git"]["branch"] == "main").then_some(())
    });
    assert_eq!(started(), "", "started by the server");

    // `lb` in the project, and in the worktree it makes there.
    let res = spawn_env(&srv, &repo, &["--label", "p", "--worktree"], &env);
    assert_eq!(started(), "", "started for the worktree");
    let wt = wt_of(&res);
    commit_file(&srv, &wt, "new", "new\n");
    assert!(wt.join("git").is_file() && wt.join("node_modules/.bin/gh").is_file());
    let out = lb_in(
        &srv,
        &wt,
        &["--json", "agent", "finish", "p", "--pr", "--force"],
        &env,
    );
    assert_eq!(started(), "", "started for the pull request");
    let r = ok_json(&out, "a pull request");
    assert_eq!(r["pr"], "https://pr.example/1");
}

#[test]
fn git_variables_of_a_hook_do_not_redirect_it() {
    let srv = Server::start("we-env");
    let repo_a = repo(&srv, "a");
    let other = repo(&srv, "other");
    let gd = other.join(".git");
    let idx = other.join(".git/index");
    let env = [
        ("GIT_DIR", path_str(&gd)),
        ("GIT_WORK_TREE", path_str(&other)),
        ("GIT_INDEX_FILE", path_str(&idx)),
    ];
    let res = spawn_env(&srv, &repo_a, &["--label", "h", "--worktree"], &env);
    assert_eq!(res["worktree"]["repo"], path_str(&repo_a));
    assert_eq!(branches(&srv, &other), ["main"]);
    std::fs::write(wt_of(&res).join("f"), "x\n").unwrap();
    let out = lb_in(
        &srv,
        &repo_a,
        &[
            "--json", "agent", "finish", "h", "--merge", "--commit", "m", "--force",
        ],
        &env,
    );
    ok_json(&out, "merge under a hook's environment");
    assert!(repo_a.join("f").exists());
    assert_eq!(git(&srv, &other, &["log", "--format=%s"]), "init");
    assert_eq!(git(&srv, &other, &["status", "--porcelain"]), "");
}

#[test]
fn commits_off_the_branch_are_never_dropped_silently() {
    let srv = Server::start("we-detached");
    let repo = repo(&srv, "r");
    let res = spawn_env(&srv, &repo, &["--label", "d", "--worktree"], &[]);
    let wt = wt_of(&res);
    git(&srv, &wt, &["checkout", "-q", "--detach"]);
    commit_file(&srv, &wt, "lost", "precious\n");
    let sha = git(&srv, &wt, &["rev-parse", "HEAD"]);
    let r = ok_json(&finish(&srv, &repo, &["d"]), "report");
    assert_eq!((&r["on_branch"], &r["stray"]), (&Value::Null, &json!(1)));
    fails_with(&finish(&srv, &repo, &["d", "--discard"]), "detached HEAD");
    fails_with(&finish(&srv, &repo, &["d", "--merge"]), "detached HEAD");
    assert!(wt.join("lost").exists());
    // Another branch: its commits stay reachable, but merging lb/d would silently bring nothing.
    git(&srv, &wt, &["switch", "-q", "-c", "elsewhere"]);
    fails_with(
        &finish(&srv, &repo, &["d", "--merge"]),
        "on branch elsewhere",
    );
    git(&srv, &wt, &["checkout", "-q", "--detach"]);
    git(&srv, &wt, &["branch", "-D", "-q", "elsewhere"]);
    std::fs::write(wt.join("wip"), "uncommitted\n").unwrap();
    let r = ok_json(
        &finish(&srv, &repo, &["d", "--discard", "--force"]),
        "forced discard",
    );
    // Forced, but it says where everything still is.
    let back = r["recover"].as_str().unwrap();
    assert_eq!(
        git(&srv, &repo, &["show", &format!("{back}:lost")]),
        "precious"
    );
    assert_eq!(
        git(&srv, &repo, &["show", &format!("{back}:wip")]),
        "uncommitted"
    );
    assert_eq!(git(&srv, &repo, &["rev-parse", &format!("{back}^")]), sha);
    assert!(!wt.exists());

    // The main checkout itself detached: reports and discards work, merging says what to do.
    let res = spawn_env(&srv, &repo, &["--label", "m", "--worktree"], &[]);
    git(&srv, &repo, &["checkout", "-q", "--detach"]);
    commit_file(&srv, &wt_of(&res), "x", "x\n");
    let r = ok_json(&finish(&srv, &repo, &["m"]), "report on a detached main");
    assert_eq!((&r["into"], &r["ahead"]), (&json!("HEAD"), &json!(1)));
    fails_with(&finish(&srv, &repo, &["m", "--merge"]), "--into");
    fails_with(
        &finish(&srv, &repo, &["m", "--merge", "--into", "main"]),
        "detached HEAD",
    );
    fails_with(&finish(&srv, &repo, &["m", "--discard"]), "--force");
    git(&srv, &repo, &["merge", "-q", "--ff-only", "lb/m"]);
    let r = ok_json(&finish(&srv, &repo, &["m", "--discard"]), "nothing to lose");
    assert_eq!(r["action"], "discarded");
}

#[test]
fn directories_deleted_or_broken_by_hand() {
    let srv = Server::start("we-gone");
    let repo = repo(&srv, "r");
    // The whole directory is gone: the commits on the branch are still there to merge.
    let res = spawn_env(&srv, &repo, &["--label", "g", "--worktree"], &[]);
    commit_file(&srv, &wt_of(&res), "kept", "x\n");
    let other = spawn_env(&srv, &repo, &["--label", "o", "--worktree"], &[]);
    let (gone, away) = (wt_of(&res), srv.user.join("moved-away"));
    std::fs::rename(&gone, &away).unwrap();
    // Another worktree that is only away for a while (an unmounted disk) is not forgotten.
    let o_away = srv.user.join("o-away");
    std::fs::rename(wt_of(&other), &o_away).unwrap();
    let r = ok_json(&finish(&srv, &repo, &["g"]), "report");
    assert_eq!((&r["exists"], &r["ahead"]), (&json!(false), &json!(1)));
    let r = ok_json(&finish(&srv, &repo, &["g", "--merge"]), "merge");
    assert_eq!(r["branch_deleted"], true);
    assert!(repo.join("kept").exists());
    std::fs::rename(&o_away, wt_of(&other)).unwrap();
    assert_eq!(
        git(&srv, &wt_of(&other), &["branch", "--show-current"]),
        "lb/o"
    );

    // Only `.git` is gone: git would work on the main checkout from there. Refused, untouched.
    std::fs::remove_file(wt_of(&other).join(".git")).unwrap();
    std::fs::write(wt_of(&other).join("work"), "x\n").unwrap();
    std::fs::write(repo.join("mine"), "untracked\n").unwrap();
    for args in [
        &["o"][..],
        &["o", "--merge", "--commit", "x"],
        &["o", "--discard", "--force"],
    ] {
        fails_with(&finish(&srv, &repo, args), "no longer a git worktree");
    }
    assert!(wt_of(&other).join("work").exists());
    assert_eq!(git(&srv, &repo, &["status", "--porcelain"]), "?? mine");
}

#[test]
fn submodules_and_bare_repositories() {
    let srv = Server::start("we-sub");
    let lib = repo(&srv, "lib");
    let sup = repo(&srv, "super");
    let allow = ["-c", "protocol.file.allow=always"];
    let sub = |dir: &Path, args: &[&str]| {
        let mut a = allow.to_vec();
        a.push("submodule");
        a.push("--quiet");
        a.extend_from_slice(args);
        git(&srv, dir, &a)
    };
    sub(&sup, &["add", path_str(&lib), "lib"]);
    git(&srv, &sup, &["commit", "-q", "-m", "sub"]);
    let res = spawn_env(&srv, &sup, &["--label", "s", "--worktree"], &[]);
    let wt = wt_of(&res);
    sub(&wt, &["update", "--init"]);
    commit_file(&srv, &wt, "f", "x\n");
    // The submodule is checked out in the worktree; git alone refuses to remove that.
    let r = ok_json(
        &finish(&srv, &sup, &["s", "--merge"]),
        "merge with a submodule",
    );
    assert_eq!(r["worktree_removed"], true, "{r}");
    assert!(!wt.exists() && sup.join("f").exists());
    assert!(sup.join("lib/README").exists());

    // Inside the submodule: a worktree of the submodule, not of a directory in `.git/modules`.
    let res = spawn_env(
        &srv,
        &sup.join("lib"),
        &["--label", "in", "--worktree"],
        &[],
    );
    assert_eq!(res["worktree"]["repo"], path_str(&sup.join("lib")));
    commit_file(&srv, &wt_of(&res), "g", "x\n");
    git(&srv, &sup.join("lib"), &["switch", "-q", "main"]);
    ok_json(&finish(&srv, &sup.join("lib"), &["in", "--merge"]), "merge");
    assert!(sup.join("lib/g").exists());

    // Bare: worktrees work, merging has nowhere to go and says so.
    let bare = srv.user.join("bare.git");
    git(&srv, &lib, &["clone", "-q", "--bare", ".", path_str(&bare)]);
    let bare = std::fs::canonicalize(bare).unwrap();
    let res = spawn_env(&srv, &bare, &["--label", "b", "--worktree"], &[]);
    commit_file(&srv, &wt_of(&res), "h", "x\n");
    let r = ok_json(&finish(&srv, &bare, &["b"]), "report");
    assert_eq!(r["ahead"], 1);
    fails_with(&finish(&srv, &bare, &["b", "--merge"]), "bare repository");
    fails_with(&finish(&srv, &bare, &["b", "--discard"]), "--force");
    ok_json(
        &finish(&srv, &bare, &["b", "--discard", "--force"]),
        "discard",
    );
    assert_eq!(branches(&srv, &bare), ["main"]);
}

#[test]
fn parallel_spawns_of_one_name_all_succeed() {
    let srv = Server::start("we-race");
    let repo = repo(&srv, "r");
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let results: Vec<Value> = std::thread::scope(|s| {
        let h: Vec<_> = (0..6)
            .map(|_| {
                s.spawn(|| {
                    let out = lb_in(
                        &srv,
                        &repo,
                        &[
                            "--json",
                            "agent",
                            "spawn",
                            "claude",
                            "--bin",
                            path_str(&bin),
                            "--worktree=same",
                        ],
                        &[],
                    );
                    ok_json(&out, "parallel spawn")
                })
            })
            .collect();
        h.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut names: Vec<&str> = results
        .iter()
        .map(|r| r["worktree"]["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 6, "{names:?}");
    for r in &results {
        let b = r["worktree"]["branch"].as_str().unwrap();
        assert_eq!(git(&srv, &wt_of(r), &["branch", "--show-current"]), b);
    }
    assert_eq!(git(&srv, &repo, &["status", "--porcelain"]), "");
}

/// The user's own unfinished merge is not aborted, and one label on two records is not guessed.
#[test]
fn finish_never_guesses_or_undoes_the_users_work() {
    let srv = Server::start("we-guess");
    let repo = repo(&srv, "r");
    let res = spawn_env(&srv, &repo, &["--label", "x", "--worktree=one"], &[]);
    commit_file(&srv, &wt_of(&res), "one", "1\n");
    git(&srv, &repo, &["switch", "-q", "-c", "side"]);
    commit_file(&srv, &repo, "README", "side\n");
    git(&srv, &repo, &["switch", "-q", "main"]);
    commit_file(&srv, &repo, "README", "main\n");
    assert!(!git_ok(&srv, &repo, &["merge", "-q", "side"]));
    git(&srv, &repo, &["checkout", "HEAD", "--", "README"]);
    assert_eq!(git(&srv, &repo, &["status", "--porcelain"]), "");
    fails_with(&finish(&srv, &repo, &["x", "--merge"]), "middle of a merge");
    assert!(repo.join(".git/MERGE_HEAD").exists());
    git(&srv, &repo, &["merge", "--abort"]);

    // Close the pane; its label is free again and a second worktree gets it.
    srv.call("pane.close", json!({ "target": res["pane"]["id"] }));
    let two = spawn_env(&srv, &repo, &["--label", "x", "--worktree=two"], &[]);
    srv.call("pane.close", json!({ "target": two["pane"]["id"] }));
    fails_with(
        &finish(&srv, &repo, &["x", "--discard", "--force"]),
        "one, two",
    );
    assert!(wt_of(&res).exists() && wt_of(&two).exists());
    ok_json(&finish(&srv, &repo, &["two", "--discard"]), "by name");
    ok_json(&finish(&srv, &repo, &["x", "--merge"]), "only one left");
}
