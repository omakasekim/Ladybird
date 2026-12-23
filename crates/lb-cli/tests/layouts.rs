//! `lb layout list|show|save|load|rm` against a real server in a temp home (docs/sessions.md).

mod common;

use common::Server;
use serde_json::json;

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn out(o: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn layout_commands_end_to_end() {
    let mut srv = Server::start("layout");
    std::fs::create_dir_all(srv.user.join("proj")).unwrap();
    std::fs::write(
        srv.home.join("init.lua"),
        r#"ladybird.layout("dev", { cwd = "~/proj", tabs = {
             { title = "code", layout = { split = "row", children = {
               { title = "ed", command = { "sh", "-c", "echo hi-from-layout; sleep 300" } },
               {} } } },
           } })"#,
    )
    .unwrap();
    srv.call("config.reload", json!({}));

    let o = srv.lb(&["layout", "list"]);
    assert!(o.status.success(), "{}", out(&o));
    let t = out(&o);
    assert!(
        t.contains("dev") && t.contains("config") && t.contains("1 tabs, 2 panes"),
        "{t}"
    );

    let v = srv.json(&["layout", "show", "dev"]);
    assert_eq!(v["spec"]["tabs"][0]["title"], "code");

    let o = srv.lb(&["layout", "load", "dev"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("opened"), "{}", out(&o));
    let o = srv.lb(&["layout", "load", "dev"]);
    assert!(out(&o).contains("already open"), "{}", out(&o));

    let st = srv.call("state.get", json!({}));
    let ed = st["sessions"][0]["tabs"][0]["layout"]["children"][0]["pane"]
        .as_str()
        .unwrap()
        .to_string();
    srv.until(10, "layout command output", || {
        srv.capture(&ed).contains("hi-from-layout").then_some(())
    });

    let v = srv.json(&["layout", "save", "mine", "--session", "dev"]);
    assert_eq!(v["panes"], 2);
    assert!(srv.home.join("layouts/mine.json").exists());
    let o = srv.lb(&["layout", "save", "mine", "--session", "dev"]);
    assert!(!o.status.success());
    assert!(out(&o).contains("exists"), "{}", out(&o));
    assert!(
        srv.lb(&["layout", "save", "mine", "-s", "dev", "--force"])
            .status
            .success()
    );

    // Restart: the session comes back; the saved layout loads as a second session without
    // running its command (saved layouts say run = false).
    srv.restart();
    let v = srv.json(&["layout", "load", "mine", "--name", "copy"]);
    assert_eq!(v["created"], true);
    let p = v["session"]["tabs"][0]["layout"]["children"][0]["pane"]
        .as_str()
        .unwrap()
        .to_string();
    srv.until(10, "hint", || {
        srv.capture(&p).contains("not started").then_some(())
    });
    let st = srv.call("state.get", json!({}));
    let names: Vec<&str> = st["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["dev", "copy"]);
    assert_eq!(st["panes"][&ed]["title"], "ed");

    assert!(srv.lb(&["layout", "rm", "mine"]).status.success());
    let o = srv.lb(&["layout", "rm", "mine"]);
    assert!(!o.status.success());
    let o = srv.lb(&["layout", "load", "nope"]);
    assert!(!o.status.success());
    srv.stop();
}
