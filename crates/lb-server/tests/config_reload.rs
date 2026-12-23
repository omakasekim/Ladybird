//! Config hot reload (file watcher) and `config.set` (settings.lua overrides), against a real
//! headless ladybirdd in a temp LADYBIRD_HOME.

mod common;

use common::{Frame, Home, Server};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn wait_config_changed(c: &mut common::Client, secs: u64) -> Value {
    let t = Instant::now();
    loop {
        while let Some(f) = c.backlog.pop_front() {
            if let Frame::Json(v) = f
                && v["event"] == "config.changed"
            {
                return v["data"].clone();
            }
        }
        assert!(
            t.elapsed() < Duration::from_secs(secs),
            "no config.changed within {secs}s"
        );
        if let Frame::Json(v) = c.read_frame()
            && v["event"] == "config.changed"
        {
            return v["data"].clone();
        }
    }
}

#[test]
fn init_lua_save_hot_reloads_and_reports_errors() {
    let home = Home::new("hotreload");
    std::fs::write(home.dir.join("init.lua"), "ladybird.set { padding = 12 }\n").unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    assert_eq!(c.call("config.get", json!({}))["settings"]["padding"], 12);
    c.call("events.subscribe", json!({ "kinds": ["config.changed"] }));

    // An editor-style save: write a temp file, rename over init.lua.
    let tmp = home.dir.join("init.lua.swp");
    std::fs::write(&tmp, "ladybird.set { padding = 16 }\n").unwrap();
    std::fs::rename(&tmp, home.dir.join("init.lua")).unwrap();
    let t0 = Instant::now();
    let ev = wait_config_changed(&mut c, 10);
    let latency = t0.elapsed();
    assert_eq!(ev["ok"], true, "{ev}");
    let cfg = c.call("config.get", json!({}));
    assert_eq!(cfg["settings"]["padding"], 16);
    assert!(cfg["settings"].get("config_error").is_none());
    eprintln!("hot reload latency: {} ms", latency.as_millis());

    // A broken save: the error comes with the event and in config.get, the old config stays.
    std::fs::write(
        home.dir.join("init.lua"),
        "ladybird.set { padding = 20 }\nthis is not lua\n",
    )
    .unwrap();
    let ev = wait_config_changed(&mut c, 10);
    assert_eq!(ev["ok"], false, "{ev}");
    let err = ev["error"].as_str().unwrap_or_default().to_string();
    assert!(err.contains("init.lua:2"), "{err}");
    let cfg = c.call("config.get", json!({}));
    assert_eq!(cfg["settings"]["config_error"], err.as_str());
    assert_eq!(cfg["settings"]["padding"], 16, "the last working init.lua");

    // Writing an unrelated file in the home does not reload.
    std::fs::write(home.dir.join("init.lua"), "ladybird.set { padding = 24 }\n").unwrap();
    assert_eq!(wait_config_changed(&mut c, 10)["ok"], true);
    std::fs::write(home.dir.join("notes.txt"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(800));
    c.call("server.info", json!({}));
    let extra = c
        .backlog
        .iter()
        .filter(|f| matches!(f, Frame::Json(v) if v["event"] == "config.changed"))
        .count();
    assert_eq!(extra, 0, "unrelated file triggered a reload");
}

#[test]
fn config_set_writes_settings_lua_and_never_init_lua() {
    let home = Home::new("cfgset");
    let init = "-- my config\nladybird.set { theme = \"Ladybird Night\", font = { size = 13 } }\n";
    std::fs::write(home.dir.join("init.lua"), init).unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("config.set", json!({ "key": "font.size", "value": 15 }));
    assert_eq!(r["ok"], true, "{r}");
    let r = c.call(
        "config.set",
        json!({ "key": "theme", "value": "Ladybird Day" }),
    );
    assert_eq!(r["ok"], true, "{r}");
    let cfg = c.call("config.get", json!({}));
    assert_eq!(cfg["font"]["size"], 15.0);
    assert_eq!(cfg["theme"], "Ladybird Day");
    assert_eq!(
        std::fs::read_to_string(home.dir.join("init.lua")).unwrap(),
        init
    );
    let settings = std::fs::read_to_string(home.dir.join("settings.lua")).unwrap();
    assert!(settings.contains("theme = \"Ladybird Day\""), "{settings}");
    // Removing the override falls back to init.lua.
    c.call("config.set", json!({ "key": "theme", "value": null }));
    assert_eq!(c.call("config.get", json!({}))["theme"], "Ladybird Night");
    // The keys set in settings.lua are listed, so the panel can offer to reset them.
    let cfg = c.call("config.get", json!({}));
    assert_eq!(cfg["settings"]["overrides"], json!(["font.size"]));
    // A value that would keep the file from loading is refused before it is written.
    let file = home.dir.join("settings.lua");
    let before = std::fs::read(&file).unwrap();
    for (key, value) in [
        ("font.size", json!(400)),
        ("text.bidi", json!("sideways")),
        ("status_bar", json!("yes")),
        ("history.exclude", json!(["("])),
        ("ai", json!(1)),
    ] {
        let bad = c.call_raw("config.set", json!({ "key": key, "value": value }));
        assert_eq!(bad["error"]["code"], "bad_request", "{key}: {bad}");
    }
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // Scrollback length of new panes.
    c.call(
        "config.set",
        json!({ "key": "scrollback_lines", "value": 50 }),
    );
    let r = c.call(
        "session.create",
        json!({ "command": ["sh", "-c", "seq 1 500; sleep 60"] }),
    );
    let p = r["pane"]["id"].as_str().unwrap().to_string();
    c.wait_text(&p, "500", 10);
    let text = c.call("pane.capture", json!({ "target": p, "scrollback": true }))["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        text.lines().count() <= 50 + 24 + 1,
        "{}",
        text.lines().count()
    );
    // A bad key is a bad_request.
    let bad = c.call_raw("config.set", json!({ "key": "a..b", "value": 1 }));
    assert_eq!(bad["error"]["code"], "bad_request", "{bad}");
}
