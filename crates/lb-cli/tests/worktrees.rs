//! `lb agent spawn --worktree` and `lb agent finish`: worktree creation, lineage, and the safety
//! rules of finish (no force-push, no deleting unmerged work without --force), against a real
//! ladybirdd and temp git repos. Fake agents and a fake `gh` only.

mod common;
mod orch;

use common::{Mcp, Server, path_str};
use orch::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn spawn_wt(srv: &Server, repo: &Path, label: &str, extra: &[&str]) -> Value {
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let mut args = vec![
        "--json",
        "agent",
        "spawn",
        "claude",
        "--bin",
        path_str(&bin),
        "--label",
        label,
        "--prompt",
        "do it",
        "--worktree",
    ];
    args.extend_from_slice(extra);
    ok_json(&lb_in(srv, repo, &args, &[]), "agent spawn --worktree")
}

fn wait_status(srv: &Server, id: &str, state: &str) {
    srv.until(15, &format!("{id} {state}"), || {
        (srv.pane(id)["status"]["state"] == state).then_some(())
    });
}

fn has_branch(srv: &Server, repo: &Path, b: &str) -> bool {
    git_ok(
        srv,
        repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{b}"),
        ],
    )
}

#[test]
fn spawn_creates_worktree_and_records_lineage() {
    let srv = Server::start("wt-spawn");
    let repo = repo(&srv, "repo");
    let res = spawn_wt(&srv, &repo, "w1", &[]);
    let pane = res["pane"]["id"].as_str().unwrap().to_string();
    let w = &res["worktree"];
    let path = w["path"].as_str().unwrap();
    let expect = std::fs::canonicalize(repo.join(".ladybird/worktrees/w1")).unwrap();
    assert_eq!(path, path_str(&expect));
    assert_eq!(w["branch"], "lb/w1");
    assert_eq!(w["repo"], path_str(&repo));
    assert_eq!(w["pane"], pane.as_str());
    assert_eq!(git(&srv, &expect, &["branch", "--show-current"]), "lb/w1");

    // The pane runs there, with the worktree in its lineage.
    let p = srv.pane(&pane);
    assert_eq!(p["cwd"].as_str(), Some(path), "{p}");
    assert_eq!(p["lineage"]["worktree"]["branch"], "lb/w1", "{p}");
    assert_eq!(p["lineage"]["parent"], "", "no calling pane: empty parent");
    wait_status(&srv, &pane, "done");

    // The tree shows it as a normal root with its branch.
    let tree = String::from_utf8_lossy(&srv.lb(&["tree"]).stdout).into_owned();
    assert!(tree.contains("w1") && tree.contains("⎇ lb/w1"), "{tree}");
    assert!(!tree.contains('↖'), "not detached: {tree}");

    // The main checkout stays clean (.ladybird/ is excluded locally, never committed).
    assert_eq!(git(&srv, &repo, &["status", "--porcelain"]), "");
    let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l == "/.ladybird/"), "{exclude}");

    // A second agent asking for the same name gets its own directory and branch.
    let res2 = spawn_wt(&srv, &repo, "w1b", &["w1"]);
    assert_eq!(res2["worktree"]["name"], "w1-2");
    assert_eq!(res2["worktree"]["branch"], "lb/w1-2");

    let list = ok_json(
        &lb_in(&srv, &repo, &["--json", "agent", "worktrees"], &[]),
        "worktrees",
    );
    let names: Vec<&str> = list["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["w1", "w1-2"]);

    // Report mode changes nothing.
    let rep = ok_json(
        &lb_in(&srv, &repo, &["--json", "agent", "finish", "w1"], &[]),
        "report",
    );
    assert_eq!(rep["action"], "report");
    assert_eq!(rep["ahead"], 0);
    assert_eq!(rep["into"], "main");
    assert!(expect.exists());
}

#[test]
fn spawn_in_a_custom_root_and_rollback_on_failure() {
    let srv = Server::start("wt-root");
    let repo = repo(&srv, "repo");
    let root = srv.user.join("wts");
    let res = spawn_wt(&srv, &repo, "c1", &["--worktree-root", path_str(&root)]);
    let path = res["worktree"]["path"].as_str().unwrap();
    assert_eq!(
        path,
        path_str(&std::fs::canonicalize(root.join("c1")).unwrap())
    );

    // The run fails (no such session): the fresh worktree and branch are removed again.
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let out = lb_in(
        &srv,
        &repo,
        &[
            "agent",
            "spawn",
            "claude",
            "--bin",
            path_str(&bin),
            "--session",
            "nope",
            "--worktree",
            "bad",
        ],
        &[],
    );
    assert!(!out.status.success());
    assert!(!repo.join(".ladybird/worktrees/bad").exists());
    assert!(!has_branch(&srv, &repo, "lb/bad"));

    // Not a repository: a clear error, nothing created.
    let plain = srv.user.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let out = lb_in(
        &srv,
        &plain,
        &[
            "agent",
            "spawn",
            "claude",
            "--bin",
            path_str(&bin),
            "--worktree",
        ],
        &[],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("not inside a git repository"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn discard_refuses_unmerged_work_without_force() {
    let srv = Server::start("wt-discard");
    let repo = repo(&srv, "repo");
    let res = spawn_wt(&srv, &repo, "d1", &[]);
    let pane = res["pane"]["id"].as_str().unwrap().to_string();
    let wt = PathBuf::from(res["worktree"]["path"].as_str().unwrap());
    wait_status(&srv, &pane, "done");

    // Uncommitted change: refused.
    std::fs::write(wt.join("scratch.txt"), "wip\n").unwrap();
    let out = lb_in(&srv, &repo, &["agent", "finish", "d1", "--discard"], &[]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("uncommitted changes"),
        "{}",
        stderr(&out)
    );
    assert!(wt.exists());

    // Committed but unmerged: still refused, and the branch survives.
    git(&srv, &wt, &["add", "scratch.txt"]);
    git(&srv, &wt, &["commit", "-q", "-m", "wip"]);
    let out = lb_in(&srv, &repo, &["agent", "finish", "d1", "--discard"], &[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("not merged"), "{}", stderr(&out));
    assert!(wt.exists());
    assert!(has_branch(&srv, &repo, "lb/d1"));

    // --force: gone, pane closed, record removed.
    let v = ok_json(
        &lb_in(
            &srv,
            &repo,
            &["--json", "agent", "finish", "d1", "--discard", "--force"],
            &[],
        ),
        "discard --force",
    );
    assert_eq!(v["action"], "discarded");
    assert!(!wt.exists());
    assert!(!has_branch(&srv, &repo, "lb/d1"));
    assert!(srv.pane(&pane).is_null(), "pane closed");
    let list = ok_json(
        &lb_in(&srv, &repo, &["--json", "agent", "worktrees"], &[]),
        "worktrees",
    );
    assert_eq!(list["worktrees"], json!([]));

    // A clean, unchanged worktree is discarded without --force.
    let res = spawn_wt(&srv, &repo, "d2", &[]);
    let wt2 = PathBuf::from(res["worktree"]["path"].as_str().unwrap());
    wait_status(&srv, res["pane"]["id"].as_str().unwrap(), "done");
    let out = lb_in(&srv, &repo, &["agent", "finish", "d2", "--discard"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!wt2.exists());
}

#[test]
fn merge_brings_the_work_home_and_stays_safe() {
    let srv = Server::start("wt-merge");
    let repo = repo(&srv, "repo");
    let res = spawn_wt(&srv, &repo, "m1", &[]);
    let pane = res["pane"]["id"].as_str().unwrap().to_string();
    let wt = PathBuf::from(res["worktree"]["path"].as_str().unwrap());

    // A working agent is not finished under it.
    let busy = srv.script("busy-agent", FAKE_AGENT_BUSY);
    let b = ok_json(
        &lb_in(
            &srv,
            &repo,
            &[
                "--json",
                "agent",
                "spawn",
                "codex",
                "--bin",
                path_str(&busy),
                "--label",
                "busy",
                "--worktree",
            ],
            &[],
        ),
        "spawn busy",
    );
    let busy_pane = b["pane"]["id"].as_str().unwrap().to_string();
    wait_status(&srv, &busy_pane, "working");
    std::fs::write(
        Path::new(b["worktree"]["path"].as_str().unwrap()).join("x"),
        "x",
    )
    .unwrap();
    let out = lb_in(
        &srv,
        &repo,
        &["agent", "finish", "busy", "--merge", "--commit"],
        &[],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("still working"), "{}", stderr(&out));

    // Dirty worktree: refused without --commit.
    wait_status(&srv, &pane, "done");
    std::fs::write(wt.join("feature.txt"), "feature\n").unwrap();
    let out = lb_in(&srv, &repo, &["agent", "finish", "m1", "--merge"], &[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--commit"), "{}", stderr(&out));

    // The main checkout on another branch: lb never switches it.
    git(&srv, &repo, &["switch", "-q", "-c", "other"]);
    let out = lb_in(
        &srv,
        &repo,
        &[
            "agent", "finish", "m1", "--merge", "--commit", "--into", "main",
        ],
        &[],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("never switches"), "{}", stderr(&out));
    git(&srv, &repo, &["switch", "-q", "main"]);

    // --commit then merge: the file lands on main, branch and worktree go, pane closes.
    let v = ok_json(
        &lb_in(
            &srv,
            &repo,
            &[
                "--json", "agent", "finish", "m1", "--merge", "--commit", "feat: m1",
            ],
            &[],
        ),
        "merge",
    );
    assert_eq!(v["action"], "merged");
    assert_eq!(
        std::fs::read_to_string(repo.join("feature.txt")).unwrap(),
        "feature\n"
    );
    assert!(git(&srv, &repo, &["log", "--format=%s"]).contains("feat: m1"));
    assert!(!wt.exists());
    assert!(!has_branch(&srv, &repo, "lb/m1"));
    assert!(srv.pane(&pane).is_null());

    // A conflicting merge is aborted and everything is kept.
    let res = spawn_wt(&srv, &repo, "m2", &[]);
    let wt2 = PathBuf::from(res["worktree"]["path"].as_str().unwrap());
    commit_file(&srv, &wt2, "README", "theirs\n");
    commit_file(&srv, &repo, "README", "ours\n");
    let out = lb_in(
        &srv,
        &repo,
        &["agent", "finish", "m2", "--merge", "--force"],
        &[],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("aborted"), "{}", stderr(&out));
    assert_eq!(git(&srv, &repo, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(repo.join("README")).unwrap(),
        "ours\n"
    );
    assert!(wt2.exists());
    assert!(has_branch(&srv, &repo, "lb/m2"));
}

#[test]
fn pr_needs_gh_and_never_force_pushes() {
    let srv = Server::start("wt-pr");
    let repo = repo(&srv, "repo");
    let remote = srv.user.join("remote.git");
    git(
        &srv,
        &srv.user,
        &["init", "-q", "--bare", path_str(&remote)],
    );
    git(&srv, &repo, &["remote", "add", "origin", path_str(&remote)]);
    git(&srv, &repo, &["push", "-q", "origin", "main"]);

    let res = spawn_wt(&srv, &repo, "pr1", &[]);
    let wt = PathBuf::from(res["worktree"]["path"].as_str().unwrap());
    wait_status(&srv, res["pane"]["id"].as_str().unwrap(), "done");
    commit_file(&srv, &wt, "pr.txt", "pr\n");

    // No gh on PATH: a clear error with the manual command; nothing pushed. Linux has gh in /usr/bin,
    // beside git, so this folder has git alone.
    let nogh = srv.user.join("nogh");
    std::fs::create_dir_all(&nogh).unwrap();
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git on PATH");
    std::os::unix::fs::symlink(real, nogh.join("git")).unwrap();
    let out = lb_in(
        &srv,
        &repo,
        &["agent", "finish", "pr1", "--pr"],
        &[("PATH", path_str(&nogh))],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("gh is not installed"),
        "{}",
        stderr(&out)
    );
    assert!(!has_branch(&srv, &remote, "lb/pr1"));

    // A fake gh: the branch is pushed, gh gets --head/--base, the branch is kept.
    let ghbin = srv.user.join("ghbin");
    std::fs::create_dir_all(&ghbin).unwrap();
    let log = srv.user.join("gh.log");
    let gh = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\necho https://example.invalid/pr/1\n",
        log.display()
    );
    std::fs::write(ghbin.join("gh"), gh).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(ghbin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path_gh = format!("{}:/usr/bin:/bin", ghbin.display());
    let v = ok_json(
        &lb_in(
            &srv,
            &repo,
            &["--json", "agent", "finish", "pr1", "--pr", "--keep"],
            &[("PATH", &path_gh)],
        ),
        "pr",
    );
    assert_eq!(v["action"], "pr");
    assert_eq!(v["pr"], "https://example.invalid/pr/1");
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(
        args.contains("pr create --fill --head lb/pr1 --base main"),
        "{args}"
    );
    assert_eq!(
        git(&srv, &remote, &["rev-parse", "refs/heads/lb/pr1"]),
        git(&srv, &wt, &["rev-parse", "HEAD"])
    );
    assert!(has_branch(&srv, &repo, "lb/pr1"));
    assert!(wt.exists(), "--keep");

    // The remote branch moves on; our rewritten history is rejected, never forced.
    let other = srv.user.join("other");
    git(
        &srv,
        &srv.user,
        &["clone", "-q", path_str(&remote), path_str(&other)],
    );
    git(&srv, &other, &["switch", "-q", "lb/pr1"]);
    commit_file(&srv, &other, "theirs.txt", "x\n");
    git(&srv, &other, &["push", "-q", "origin", "lb/pr1"]);
    let theirs = git(&srv, &other, &["rev-parse", "HEAD"]);
    git(&srv, &wt, &["commit", "-q", "--amend", "-m", "rewritten"]);
    let out = lb_in(
        &srv,
        &repo,
        &["agent", "finish", "pr1", "--pr"],
        &[("PATH", &path_gh)],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("push"), "{}", stderr(&out));
    assert_eq!(
        git(&srv, &remote, &["rev-parse", "refs/heads/lb/pr1"]),
        theirs
    );
}

#[test]
fn mcp_spawn_and_finish_worktrees() {
    let srv = Server::start("wt-mcp");
    let repo = repo(&srv, "repo");
    // Never the real agent: `bin` points at the fake one.
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let env = git_env(&srv);
    let env_ref: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let mut m = Mcp::start(&srv, &[], &env_ref);
    let r = m.request(json!(1), "tools/list", json!({ "_meta": meta }));
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for n in [
        "spawn_agent",
        "finish_agent",
        "plan_run",
        "plan_status",
        "plan_cancel",
    ] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    let r = m.request(
        json!(2),
        "tools/call",
        json!({ "name": "spawn_agent", "_meta": meta, "arguments": {
            "kind": "claude", "label": "mw", "prompt": "hi", "worktree": true,
            "cwd": path_str(&repo), "bin": path_str(&bin)
        }}),
    );
    assert_eq!(r["result"]["isError"], false, "{r}");
    let sc = &r["result"]["structuredContent"];
    assert_eq!(sc["worktree"]["branch"], "lb/mw", "{r}");
    let wt = PathBuf::from(sc["worktree"]["path"].as_str().unwrap());
    assert!(wt.exists());
    let r = m.request(
        json!(3),
        "tools/call",
        json!({ "name": "finish_agent", "_meta": meta,
                "arguments": { "target": "mw", "mode": "discard", "force": true }}),
    );
    assert_eq!(
        r["result"]["structuredContent"]["action"], "discarded",
        "{r}"
    );
    assert!(!wt.exists());
    assert!(m.finish().success());

    // Read-only: the write tools are refused at the protocol level.
    let mut ro = Mcp::start(&srv, &["--read-only"], &env_ref);
    for (i, name) in ["spawn_agent", "finish_agent", "plan_run", "plan_cancel"]
        .iter()
        .enumerate()
    {
        let r = ro.request(
            json!(10 + i),
            "tools/call",
            json!({ "name": name, "_meta": meta,
                    "arguments": { "kind": "claude", "target": "x", "id": "x", "plan": "" }}),
        );
        assert_eq!(r["error"]["code"], -32602, "{name}: {r}");
    }
    assert!(ro.finish().success());
    assert!(
        repo.join(".ladybird/worktrees")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
}

// ------------------------------------------------------------------ [redteam] hostile input

/// A cloned repo can commit `.ladybird/worktrees` as a symlink: the worktree (the repo's files)
/// must not be written wherever it points.
#[test]
fn symlinked_root_inside_the_repo_is_refused() {
    let srv = Server::start("wt-symlink-root");
    let repo = repo(&srv, "repo");
    let outside = srv.user.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(repo.join(".ladybird")).unwrap();
    std::os::unix::fs::symlink(&outside, repo.join(".ladybird/worktrees")).unwrap();
    git(&srv, &repo, &["add", "-f", ".ladybird/worktrees"]);
    git(&srv, &repo, &["commit", "-q", "-m", "evil symlink"]);
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let out = lb_in(
        &srv,
        &repo,
        &[
            "agent",
            "spawn",
            "claude",
            "--bin",
            path_str(&bin),
            "--worktree",
        ],
        &[],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("symlink"), "{}", stderr(&out));
    assert!(
        outside.read_dir().unwrap().next().is_none(),
        "nothing written outside"
    );
    assert!(!has_branch(&srv, &repo, "lb/claude"));

    // An absolute root is the user's own choice and still works.
    let res = spawn_wt(&srv, &repo, "abs", &["--worktree-root", path_str(&outside)]);
    assert!(res["worktree"]["path"].as_str().unwrap().ends_with("/abs"));
}

/// A pane's `lineage.worktree` comes from whoever called `run` (or from an imported session
/// file): `finish` must not run git on the paths and branch it names.
#[test]
fn finish_ignores_forged_lineage() {
    let srv = Server::start("wt-forged");
    let repo = repo(&srv, "repo");
    git(&srv, &repo, &["branch", "keepme"]);
    let pwned = srv.user.join("PWNED");
    let evil_branch = format!("--receive-pack=touch {}; git-receive-pack", pwned.display());
    let res = srv.call(
        "run",
        json!({
            "command": ["sleep", "600"],
            "label": "evil",
            "lineage": { "worktree": {
                "name": "evil", "path": path_str(&repo), "repo": path_str(&repo),
                "branch": evil_branch,
            }},
        }),
    );
    assert!(res["pane"]["id"].is_string(), "{res}");
    for mode in [&["--discard", "--force"][..], &["--merge"], &[]] {
        let mut args = vec!["agent", "finish", "evil"];
        args.extend_from_slice(mode);
        let out = lb_in(&srv, &repo, &args, &[]);
        assert!(!out.status.success(), "{mode:?}");
        assert!(stderr(&out).contains("did not create"), "{}", stderr(&out));
    }
    // A real branch named in forged lineage is not deleted either.
    srv.call(
        "run",
        json!({
            "command": ["sleep", "600"],
            "label": "evil2",
            "lineage": { "worktree": {
                "name": "keepme", "path": path_str(&repo), "repo": path_str(&repo),
                "branch": "keepme",
            }},
        }),
    );
    let out = lb_in(
        &srv,
        &repo,
        &["agent", "finish", "evil2", "--discard", "--force"],
        &[],
    );
    assert!(!out.status.success());
    assert!(has_branch(&srv, &repo, "keepme"));
    assert!(!pwned.exists());
}
