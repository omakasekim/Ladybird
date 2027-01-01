//! `lb review`: worktree stats, the diff (commits, uncommitted and untracked files), truncation,
//! and the safety rules (recorded worktrees only, no symlinked roots, no repo config that runs
//! programs, no terminal escapes from file contents). Real ladybirdd, temp repos, fake agents.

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

const ESC_FILE: &[u8] =
    b"title \x1b]0;pwned\x07 clear \x1b[2J clip \x1b]52;c;aGk=\x07 c1 \xc2\x9b31m\n";

/// A repo with one agent worktree `w1` holding: a commit (new file, a rename, a CRLF file, a
/// binary file), an uncommitted edit, and untracked files (Korean name, escape sequences).
fn setup(name: &str) -> (Server, PathBuf, PathBuf, String) {
    let srv = Server::start(name);
    let repo = repo(&srv, "repo");
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let res = ok_json(
        &lb_in(
            &srv,
            &repo,
            &[
                "--json",
                "agent",
                "spawn",
                "claude",
                "--bin",
                path_str(&bin),
                "--label",
                "w1",
                "--prompt",
                "do it",
                "--worktree",
            ],
            &[],
        ),
        "spawn",
    );
    let pane = res["pane"]["id"].as_str().unwrap().to_string();
    let wt = PathBuf::from(res["worktree"]["path"].as_str().unwrap());
    srv.until(15, "agent done", || {
        (srv.pane(&pane)["status"]["state"] == "done").then_some(())
    });
    std::fs::write(wt.join("committed.txt"), "one\n").unwrap();
    std::fs::write(wt.join("crlf.txt"), "a\r\nb\r\n").unwrap();
    std::fs::write(wt.join("bin.dat"), b"\x00\x01\x02binary\x00\xff").unwrap();
    git(&srv, &wt, &["mv", "README", "README.md"]);
    git(&srv, &wt, &["add", "committed.txt", "crlf.txt", "bin.dat"]);
    git(&srv, &wt, &["commit", "-q", "-m", "agent work"]);
    std::fs::write(wt.join("committed.txt"), "one\ntwo\n").unwrap();
    std::fs::write(wt.join("한글.txt"), "안녕\n").unwrap();
    std::fs::write(wt.join("esc.txt"), ESC_FILE).unwrap();
    (srv, repo, wt, pane)
}

fn review_json(srv: &Server, cwd: &Path, args: &[&str]) -> Value {
    let mut a = vec!["--json", "review"];
    a.extend_from_slice(args);
    ok_json(&lb_in(srv, cwd, &a, &[]), "review")
}

fn refused(srv: &Server, cwd: &Path, args: &[&str], needle: &str) {
    let mut a = vec!["review"];
    a.extend_from_slice(args);
    let out = lb_in(srv, cwd, &a, &[]);
    assert!(!out.status.success(), "{args:?} should fail");
    assert!(
        stderr(&out).contains(needle),
        "{args:?}: want {needle:?} in {}",
        stderr(&out)
    );
    assert!(out.stdout.is_empty(), "nothing printed on refusal");
}

#[test]
fn lists_stats_and_shows_the_full_diff() {
    let (srv, repo, wt, pane) = setup("rv-diff");

    let list = review_json(&srv, &repo, &[]);
    let rows = list["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{list}");
    let w = &rows[0];
    assert!(w.get("error").is_none(), "{w}");
    assert_eq!(w["name"], "w1");
    assert_eq!(w["label"], "w1");
    assert_eq!(w["pane"], pane.as_str());
    assert_eq!(w["branch"], "lb/w1");
    assert_eq!(w["path"], path_str(&wt));
    assert_eq!(w["repo"], path_str(&repo));
    assert_eq!(w["into"], "main");
    let main = git(&srv, &repo, &["rev-parse", "main"]);
    assert_eq!(w["merge_base"], main.as_str());
    assert_eq!(w["base"], main.as_str());
    assert_eq!(w["ahead"], 1);
    // committed.txt modified, two untracked files.
    assert_eq!(w["dirty"], 3);
    // committed.txt, crlf.txt, bin.dat, README -> README.md, 한글.txt, esc.txt.
    assert_eq!(w["files"], 6);
    // Two in committed.txt, two in crlf.txt, and one in each of the new files.
    assert_eq!(w["insertions"], 6);
    assert_eq!(w["deletions"], 0);

    // Human table.
    let out = lb_in(&srv, &repo, &["review"], &[]);
    let t = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(t.contains("w1") && t.contains("lb/w1"), "{t}");
    assert!(
        t.contains("+6 -0") && t.contains("6 files") && t.contains("ahead 1"),
        "{t}"
    );
    assert!(
        t.contains("dirty 3") && t.contains(&format!("[{pane}/w1]")),
        "{t}"
    );

    // Outside any repository: every record; --all too.
    assert_eq!(
        review_json(&srv, &srv.user, &[])["worktrees"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let other = orch::repo(&srv, "other");
    assert_eq!(review_json(&srv, &other, &[])["worktrees"], json!([]));
    assert_eq!(
        review_json(&srv, &other, &["--all"])["worktrees"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // The diff, by worktree name and by pane id.
    let d = review_json(&srv, &repo, &["w1"]);
    assert_eq!(d["worktree"]["name"], "w1");
    assert_eq!(d["worktree"]["files"], 6);
    assert_eq!(d["truncated"], false);
    let diff = d["diff"].as_str().unwrap();
    assert_eq!(d["bytes"].as_u64().unwrap(), diff.len() as u64);
    for want in [
        "diff --git a/committed.txt b/committed.txt",
        "+one\n+two\n",
        "rename from README\nrename to README.md",
        "Binary files /dev/null and b/bin.dat differ",
        "+a\r\n+b\r\n",
        "diff --git a/한글.txt b/한글.txt",
        "+안녕\n",
        "b/esc.txt",
    ] {
        assert!(diff.contains(want), "missing {want:?} in {diff}");
    }
    assert!(
        !diff.contains("\\355"),
        "path must not be octal-quoted: {diff}"
    );
    let by_pane = review_json(&srv, &repo, &[&pane]);
    assert_eq!(by_pane["diff"], d["diff"]);
    assert_eq!(by_pane["worktree"]["pane"], pane.as_str());

    // Not inside Ladybird: the diff goes to stdout even without --print.
    let out = lb_in(&srv, &repo, &["review", "w1", "--color", "never"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let s = String::from_utf8_lossy(&out.stdout);
    assert!(s.contains("diff --git a/한글.txt b/한글.txt"), "{s}");
    assert!(!s.contains('\x1b'), "no colour, no escapes: {s:?}");

    // --into another branch.
    git(&srv, &repo, &["branch", "old", "main"]);
    let d2 = review_json(&srv, &repo, &["w1", "--into", "old"]);
    assert_eq!(d2["worktree"]["into"], "old");
    refused(
        &srv,
        &repo,
        &["w1", "--into=--output=/tmp/x"],
        "not a usable",
    );
}

#[test]
fn huge_diffs_are_truncated_at_a_line_boundary() {
    let (srv, repo, wt, _) = setup("rv-trunc");
    let big: String = (0..5000).map(|i| format!("line {i}\n")).collect();
    std::fs::write(wt.join("big.txt"), &big).unwrap();
    let d = review_json(&srv, &repo, &["w1", "--max-bytes", "300"]);
    assert_eq!(d["truncated"], true);
    let diff = d["diff"].as_str().unwrap();
    let total = d["bytes"].as_u64().unwrap();
    assert!(total > 40_000, "{total}");
    let (body, last) = diff.trim_end_matches('\n').rsplit_once('\n').unwrap();
    assert!(body.len() < 300, "{}", body.len());
    assert_eq!(
        last,
        format!(
            "# lb review: diff truncated at {} bytes ({total} bytes in all)",
            body.len() + 1
        )
    );
    // Without the limit, the full size matches.
    let full = review_json(&srv, &repo, &["w1"]);
    assert_eq!(full["truncated"], false);
    assert_eq!(full["bytes"].as_u64().unwrap(), total);
    assert!(full["diff"].as_str().unwrap().contains("+line 4999\n"));
}

#[test]
fn printed_diffs_never_carry_escapes_from_files() {
    let (srv, repo, _, _) = setup("rv-esc");
    let out = lb_in(
        &srv,
        &repo,
        &["review", "w1", "--print", "--color", "always"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let s = String::from_utf8(out.stdout).unwrap();
    // Every ESC is one lb wrote for colour: ESC [ (0|1|31|32|36) m.
    for (i, _) in s.match_indices('\x1b') {
        let rest = &s[i + 1..];
        assert!(
            ["[0m", "[1m", "[31m", "[32m", "[36m"]
                .iter()
                .any(|p| rest.starts_with(p)),
            "foreign escape at {i}: {:?}",
            &s[i..(i + 12).min(s.len())]
        );
    }
    assert!(!s.contains('\x07') && !s.contains('\u{9b}'), "{s:?}");
    assert!(s.contains("^[]0;pwned^G"), "{s:?}");
    assert!(s.contains("^[[2J"), "{s:?}");
    assert!(s.contains("c1 \u{FFFD}31m"), "{s:?}");
    assert!(s.contains("\x1b[32m+a^M\x1b[0m"), "CRLF shown as ^M: {s:?}");
    assert!(s.contains("\x1b[36m@@"), "{s:?}");
    assert!(s.contains("\x1b[1mdiff --git a/한글.txt b/한글.txt\x1b[0m"));

    // --raw keeps the bytes (for git apply), and JSON keeps them escaped by JSON.
    let raw = lb_in(&srv, &repo, &["review", "w1", "--print", "--raw"], &[]);
    assert!(
        raw.stdout
            .windows(ESC_FILE.len() - 1)
            .any(|w| w == &ESC_FILE[..ESC_FILE.len() - 1])
    );
}

/// Lineage is data anyone with the token can set; records lb did not write are refused.
#[test]
fn unrecorded_and_forged_worktrees_are_refused() {
    let (srv, repo, _, _) = setup("rv-forged");
    let pwned = srv.user.join("PWNED");
    let res = srv.call(
        "run",
        json!({
            "command": ["sleep", "600"],
            "label": "evil",
            "lineage": { "worktree": {
                "name": "evil", "path": path_str(&repo), "repo": path_str(&repo),
                "branch": format!("--output={}", pwned.display()),
            }},
        }),
    );
    assert!(res["pane"]["id"].is_string(), "{res}");
    refused(&srv, &repo, &["evil"], "did not create");
    refused(&srv, &repo, &["nope"], "no pane or worktree");

    // Records pointing at the main checkout or at another repository.
    let other = orch::repo(&srv, "other");
    let dir = srv.home.join("worktrees");
    for (name, path) in [("main", &repo), ("elsewhere", &other)] {
        std::fs::write(
            dir.join(format!("{name}-0.json")),
            json!({"name": name, "path": path_str(path), "repo": path_str(&repo),
                   "branch": "main"})
            .to_string(),
        )
        .unwrap();
    }
    refused(&srv, &repo, &["main"], "main checkout");
    refused(&srv, &repo, &["elsewhere"], "not a worktree of");
    // Listed with an error, never with stats.
    let list = review_json(&srv, &repo, &[]);
    let rows = list["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{list}");
    let bad: Vec<&Value> = rows.iter().filter(|r| r.get("error").is_some()).collect();
    assert_eq!(bad.len(), 2, "{list}");
    for r in bad {
        assert_eq!(r["files"], 0);
        assert_eq!(r["ahead"], 0);
    }
    assert!(!pwned.exists());
}

#[test]
fn a_symlinked_worktree_root_is_refused() {
    let (srv, repo, wt, _) = setup("rv-link");
    let moved = srv.user.join("moved");
    std::fs::rename(&wt, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &wt).unwrap();
    refused(&srv, &repo, &["w1"], "symlink");
    let list = review_json(&srv, &repo, &[]);
    let e = list["worktrees"][0]["error"].as_str().unwrap_or_default();
    assert!(e.contains("symlink"), "{list}");

    // A directory component inside the repository replaced by a symlink.
    std::fs::remove_file(&wt).unwrap();
    std::fs::rename(&moved, &wt).unwrap();
    let wts = repo.join(".ladybird/worktrees");
    let real = srv.user.join("real-wts");
    std::fs::rename(&wts, &real).unwrap();
    std::os::unix::fs::symlink(&real, &wts).unwrap();
    refused(&srv, &repo, &["w1"], "symlink");
}

#[test]
fn repo_config_that_runs_programs_is_refused() {
    let (srv, repo, wt, _) = setup("rv-risky");
    let marker = srv.user.join("MARKER");
    let m = path_str(&marker).to_string();
    // Plant a filter driver and an fsmonitor hook; after this the test runs no git itself.
    std::fs::write(wt.join(".gitattributes"), "* filter=evil diff=evil\n").unwrap();
    let cfg = repo.join(".git/config");
    let mut text = std::fs::read_to_string(&cfg).unwrap();
    text.push_str(&format!(
        "[filter \"evil\"]\n\tclean = touch {m}\n\tsmudge = touch {m}\n[diff \"evil\"]\n\ttextconv = touch {m}\n[core]\n\tfsmonitor = touch {m}\n"
    ));
    std::fs::write(&cfg, text).unwrap();
    // Touch the tracked file so git would want to re-filter it.
    std::fs::write(wt.join("committed.txt"), "one\ntwo\nthree\n").unwrap();

    refused(&srv, &repo, &["w1"], "can run programs");
    refused(&srv, &repo, &["w1", "--print"], "can run programs");
    let list = review_json(&srv, &repo, &[]);
    let e = list["worktrees"][0]["error"].as_str().unwrap_or_default();
    assert!(e.contains("can run programs"), "{list}");
    assert_eq!(list["worktrees"][0]["files"], 0);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!marker.exists(), "a planted program ran");
}

/// Inside Ladybird the diff opens in a pane to the right; `--pager cat` instead of a real pager.
#[test]
fn inside_ladybird_it_opens_a_pager_pane() {
    let (srv, repo, wt, pane) = setup("rv-pane");
    let out = lb_in(
        &srv,
        &repo,
        &["review", "w1", "--pager", "cat"],
        &[("LADYBIRD_PANE", &pane)],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(id.starts_with('p'), "pane id, got {id:?}");
    let p = srv.pane(&id);
    assert_eq!(p["label"], "review-w1", "{p}");
    assert_eq!(p["cwd"].as_str(), Some(path_str(&wt)), "{p}");
    let text = srv.until(15, "diff in the pane", || {
        let t = srv.capture(&id);
        t.contains("한글.txt").then_some(t)
    });
    assert!(text.contains("diff --git"), "{text}");

    // A second review gets a free label.
    let out = lb_in(
        &srv,
        &repo,
        &["review", "w1", "--pager", "cat"],
        &[("LADYBIRD_PANE", &pane)],
    );
    let id2 = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert_eq!(srv.pane(&id2)["label"], "review-w1-2");

    // --json never opens a pane.
    let before = srv.call("state.get", json!({}))["panes"]
        .as_object()
        .unwrap()
        .len();
    let out = lb_in(
        &srv,
        &repo,
        &["--json", "review", "w1"],
        &[("LADYBIRD_PANE", &pane)],
    );
    assert!(ok_json(&out, "json review")["diff"].is_string());
    let after = srv.call("state.get", json!({}))["panes"]
        .as_object()
        .unwrap()
        .len();
    assert_eq!(before, after);
}

/// `--context N` widens every hunk and `--file PATH` limits the diff to a path: what the GUI's
/// review overlay asks for when a reader expands the context around a change.
#[test]
fn context_and_file_narrow_and_widen_the_diff() {
    let (srv, repo, wt, _) = setup("rv-context");
    let lines: Vec<String> = (1..=60).map(|i| format!("line {i}")).collect();
    std::fs::write(repo.join("long.txt"), lines.join("\n") + "\n").unwrap();
    git(&srv, &repo, &["add", "long.txt"]);
    git(&srv, &repo, &["commit", "-q", "-m", "long file"]);
    git(&srv, &wt, &["merge", "-q", "--no-edit", "main"]);
    let mut changed = lines;
    changed[29] = "line thirty".into();
    std::fs::write(wt.join("long.txt"), changed.join("\n") + "\n").unwrap();

    let diff = |args: &[&str]| -> String {
        let mut a = vec!["w1"];
        a.extend_from_slice(args);
        let d = review_json(&srv, &repo, &a);
        d["diff"].as_str().unwrap().to_string()
    };
    let small = diff(&["--file", "long.txt"]);
    assert!(small.contains("@@ -27,7 +27,7 @@"), "{small}");
    assert_eq!(small.matches("diff --git").count(), 1, "{small}");
    let full = diff(&["--file", "long.txt", "--context", "1000000"]);
    assert!(full.contains("@@ -1,60 +1,60 @@"), "{full}");
    assert!(full.contains("\n line 1\n") && full.contains("\n line 60\n"));
    // An untracked file is one of the files; others stay out.
    let new = diff(&["--file", "한글.txt"]);
    assert!(new.contains("+안녕"), "{new}");
    assert_eq!(new.matches("diff --git").count(), 1, "{new}");
    // Both names of a rename keep it a rename.
    let mv = diff(&["--file", "README", "--file", "README.md"]);
    assert!(mv.contains("rename from README\n"), "{mv}");
    // A name is never a pattern, an option or a way out.
    assert_eq!(diff(&["--file", "*"]), "");
    assert_eq!(diff(&["--file=--output=x"]), "");
    for bad in ["../repo/README", "/etc/passwd", ""] {
        refused(
            &srv,
            &repo,
            &["w1", "--file", bad],
            "not a path inside the worktree",
        );
    }
}
