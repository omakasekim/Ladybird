use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use crate::*;

/// Temp LADYBIRD_HOME with the given files.
fn home(name: &str, files: &[(&str, &str)]) -> lb_common::testdir::TestDir {
    let dir = lb_common::testdir::TestDir::new(&format!("config-test-{name}"));
    for (f, src) in files {
        let p = dir.join(f);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap_or_else(|e| panic!("{e}"));
        }
        std::fs::write(p, src).unwrap_or_else(|e| panic!("{e}"));
    }
    dir
}

/// The sample from ARCHITECTURE.md "Lua config".
const SAMPLE: &str = r#"
local lb = ladybird
lb.set { theme = "Ladybird Night", font = { family = "JetBrains Mono", size = 13 } }
lb.bind("cmd+d", "split.right")
lb.bind("cmd+shift+d", "split.below")
lb.bind("ctrl+a r", "mode.enter", { name = "resize" })   -- key sequence
lb.mode("resize", { { "left", "pane.resize.left" }, { "right", "pane.resize.right" }, { "escape", "mode.exit" } })
lb.action("deploy", "Run deploy in a split", function(ctx)
  local env = lb.ui.pick { title = "Environment", items = { "staging", "production" } }
  if env then lb.run { command = "make deploy ENV=" .. env, split = "below", label = "deploy" } end
end)
lb.on("pane.status", function(ev) if ev.status.state == "failed" then lb.notify { title = "Failed", body = ev.pane } end end)
lb.resume_rule("claude", { "claude", "--continue" })
"#;

#[derive(Default)]
struct MockHost {
    calls: Mutex<Vec<(Option<u64>, String, Value)>>,
    pick: Mutex<Option<Value>>,
}

impl Host for MockHost {
    fn call(&self, conn: Option<u64>, method: &str, params: Value) -> Result<Value, String> {
        if let Ok(mut c) = self.calls.lock() {
            c.push((conn, method.to_owned(), params));
        }
        match method {
            "ui.pick" => Ok(self
                .pick
                .lock()
                .ok()
                .and_then(|p| p.clone())
                .unwrap_or(Value::Null)),
            "run" => Ok(json!({ "pane": { "id": "p9" } })),
            "pane.capture" => Ok(json!({ "text": "hello" })),
            "state.get" => Ok(json!({ "sessions": [] })),
            "boom" => Err("nope".into()),
            _ => Ok(json!({})),
        }
    }
}

impl MockHost {
    fn methods(&self) -> Vec<String> {
        self.calls
            .lock()
            .map(|c| c.iter().map(|(_, m, _)| m.clone()).collect())
            .unwrap_or_default()
    }
}

#[test]
fn defaults_without_init() {
    let h = home("empty", &[]);
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.theme, "Ladybird Night");
    assert!(c.keymap.len() > 40);
    assert!(c.modes.contains_key("resize"));
    assert_eq!(
        c.settings.get("paste_confirm_bytes"),
        Some(&json!(5 * 1024 * 1024))
    );
    assert_eq!(c.settings.get("shell_integration"), Some(&json!(true)));
    assert!(c.settings.contains_key("open_handler"));
    let r = c.to_result();
    assert_eq!(r.keymap, c.keymap);
}

#[test]
fn the_window_follows_the_system_until_a_theme_is_chosen() {
    let follows = |name: &str, init: &str, settings: &str| {
        let lua = |s: &str| format!("ladybird.set {{ {s} }}");
        let h = home(
            name,
            &[("init.lua", &lua(init)), ("settings.lua", &lua(settings))],
        );
        let (c, err) = Config::load(&h);
        assert_eq!(err, None);
        c.settings["follow_system_appearance"] == json!(true)
    };
    let (nord, on) = (r#"theme = "Nord""#, "follow_system_appearance = true");
    assert!(follows("follow-0", "", ""));
    assert!(!follows("follow-1", nord, ""));
    assert!(!follows("follow-2", "", nord), "chosen in Settings");
    // Both, said by whoever wrote it, in either file.
    assert!(follows("follow-3", &format!("{nord}, {on}"), ""));
    assert!(follows("follow-4", on, nord));
    assert!(follows("follow-5", nord, on));
}

#[test]
fn sample_config_parses() {
    let h = home("sample", &[("init.lua", SAMPLE)]);
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.font.family, "JetBrains Mono");
    assert_eq!(c.font.size, 13.0);
    let seq = c
        .binding("ctrl+a r")
        .unwrap_or_else(|| panic!("no sequence binding"));
    assert_eq!(seq.action, "mode.enter");
    assert_eq!(seq.args, json!({ "name": "resize" }));
    assert_eq!(c.modes["resize"].len(), 3);
    assert_eq!(c.modes["resize"][2].keys, "escape");
    assert!(
        c.actions
            .iter()
            .any(|a| a.name == "deploy" && a.description == "Run deploy in a split")
    );
    assert_eq!(c.handlers, vec!["pane.status".to_owned()]);
    assert_eq!(
        c.resume_for(&["claude".into()]),
        Some(vec!["claude".into(), "--continue".into()])
    );
    assert_eq!(
        c.resume_for(&["node".into(), "/x/bin/claude".into()]),
        Some(vec!["claude".into(), "--continue".into()])
    );
    assert_eq!(c.resume_for(&["zsh".into()]), None);
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
}

#[test]
fn bind_unbind_sequence_and_settings() {
    let src = r#"
        ladybird.unbind("cmd+k")
        ladybird.unbind("ctrl+shift+k")
        ladybird.bind("Shift+Cmd+K", "clear")
        ladybird.bind("ctrl+b c", "tab.new")
        ladybird.bind("cmd+e", function() return 1 end)
        ladybird.bind("cmd+g", "no.such.action")
        ladybird.set { scrollback_lines = 50000, open_handler = "zed {file}:{line}:{col}", my_gui_flag = { a = 1 } }
    "#;
    let h = home("bind", &[("init.lua", src)]);
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert!(c.binding("cmd+k").is_none());
    assert_eq!(
        c.binding("cmd+shift+k").map(|b| b.action.as_str()),
        Some("clear")
    );
    assert_eq!(
        c.binding("ctrl+b c").map(|b| b.action.as_str()),
        Some("tab.new")
    );
    assert!(
        c.binding("cmd+e")
            .is_some_and(|b| b.action.starts_with("lua.bind."))
    );
    assert_eq!(c.warnings.len(), 1, "{:?}", c.warnings);
    assert!(c.warnings[0].contains("no.such.action"));
    assert_eq!(c.settings["scrollback_lines"], json!(50000));
    assert_eq!(c.settings["open_handler"], json!("zed {file}:{line}:{col}"));
    assert_eq!(c.settings["my_gui_flag"], json!({ "a": 1 }));
    // Keys are unique after rebinding.
    let mut keys: Vec<_> = c.keymap.iter().map(|b| b.keys.clone()).collect();
    let n = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), n);
}

#[test]
fn errors_have_line_numbers_and_never_panic() {
    let cases = [
        ("syntax", "ladybird.set { theme = \n\n x x }", "init.lua:3"),
        (
            "runtime",
            "local x = 1\nerror('my bad')",
            "init.lua:2: my bad",
        ),
        (
            "badkey",
            "\n\nladybird.bind('cmd+banana', 'copy')",
            "unknown key",
        ),
        (
            "badkey_line",
            "\n\nladybird.bind('cmd+banana', 'copy')",
            "init.lua:3",
        ),
        (
            "builtin",
            "ladybird.action('copy', 'x', function() end)",
            "built in",
        ),
        (
            "font",
            "ladybird.set { font = { size = 400 } }",
            "out of range",
        ),
        (
            "hostless",
            "ladybird.run { command = 'ls' }",
            "not available",
        ),
        ("loop", "while true do end", "timed out"),
        (
            "require_missing",
            "require('nope')",
            "module 'nope' not found",
        ),
    ];
    for (name, src, want) in cases {
        let h = home(name, &[("init.lua", src)]);
        let (c, err) = Config::load(&h);
        let err = err.unwrap_or_else(|| panic!("{name}: no error"));
        assert!(err.contains(want), "{name}: {err}");
        assert!(!c.keymap.is_empty(), "{name}: defaults kept");
    }
}

#[test]
fn require_sibling_files() {
    let h = home(
        "require",
        &[
            (
                "init.lua",
                "local k = require('keys')\nk.apply()\nrequire('lua.extra')",
            ),
            (
                "keys.lua",
                "return { apply = function() ladybird.bind('cmd+y', 'tab.new') end }",
            ),
            ("lua/extra.lua", "ladybird.set { theme = 'Nord' }"),
        ],
    );
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(
        c.binding("cmd+y").map(|b| b.action.as_str()),
        Some("tab.new")
    );
    assert_eq!(c.theme, "Nord");
}

#[test]
fn action_uses_ui_pick_through_host() {
    let h = home("pick", &[("init.lua", SAMPLE)]);
    let host = Arc::new(MockHost::default());
    if let Ok(mut p) = host.pick.lock() {
        *p = Some(json!("staging"));
    }
    let (lua, config, err) = Lua::spawn(&h, host.clone());
    assert_eq!(err, None);
    assert!(config.actions.iter().any(|a| a.name == "deploy"));
    let (tx, rx) = mpsc::channel();
    lua.run_action("deploy", Value::Null, json!({ "pane": "p1" }), Some(7), tx);
    let r = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r, Ok(Value::Null));
    let calls = host.calls.lock().map(|c| c.clone()).unwrap_or_default();
    assert_eq!(calls[0].0, Some(7), "conn is passed through");
    assert_eq!(calls[0].1, "ui.pick");
    assert_eq!(calls[0].2["items"], json!(["staging", "production"]));
    assert_eq!(calls[1].1, "run");
    assert_eq!(calls[1].2["command"], json!("make deploy ENV=staging"));
    assert_eq!(calls[1].2["split"], json!("below"));

    // Cancelled pick: no run.
    if let Ok(mut p) = host.pick.lock() {
        *p = None;
    }
    let (tx, rx) = mpsc::channel();
    lua.run_action("deploy", Value::Null, Value::Null, None, tx);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).ok(),
        Some(Ok(Value::Null))
    );
    assert_eq!(host.methods().iter().filter(|m| *m == "run").count(), 1);

    // Unknown action.
    let (tx, rx) = mpsc::channel();
    lua.run_action("nope", Value::Null, Value::Null, None, tx);
    let r = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(r.is_err_and(|e| e.contains("unknown action")));
}

#[test]
fn handlers_exec_and_reload() {
    let src = r#"
        ladybird.on("pane.status", function(ev)
            if ev.status.state == "failed" then ladybird.notify { title = "Failed", body = ev.pane } end
        end)
        ladybird.action("cap", "capture", function(ctx, args)
            local t = ladybird.capture(ctx.pane, { lines = 5 })
            ladybird.send(ctx.pane, t .. "!")
            return { got = t, n = args.n }
        end)
        ladybird.action("fail", "host error", function() ladybird.call("boom", {}) end)
    "#;
    let h = home("handlers", &[("init.lua", src)]);
    let host = Arc::new(MockHost::default());
    let (lua, _c, err) = Lua::spawn(&h, host.clone());
    assert_eq!(err, None);
    assert!(lua.wants("pane.status"));
    assert!(!lua.wants("pane.output"));
    lua.emit("pane.output", json!({})); // ignored
    lua.emit(
        "pane.status",
        json!({ "pane": "p3", "status": { "state": "failed" } }),
    );
    lua.emit(
        "pane.status",
        json!({ "pane": "p4", "status": { "state": "done" } }),
    );

    let (tx, rx) = mpsc::channel();
    lua.run_action("cap", json!({ "n": 3 }), json!({ "pane": "p2" }), None, tx);
    let r = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(r, Ok(json!({ "got": "hello", "n": 3 })));
    let calls = host.calls.lock().map(|c| c.clone()).unwrap_or_default();
    let notify: Vec<_> = calls.iter().filter(|c| c.1 == "notify").collect();
    assert_eq!(notify.len(), 1);
    assert_eq!(notify[0].2, json!({ "title": "Failed", "body": "p3" }));
    let input = calls
        .iter()
        .find(|c| c.1 == "pane.input")
        .map(|c| c.2.clone());
    assert_eq!(input, Some(json!({ "target": "p2", "data": "hello!" })));

    let (tx, rx) = mpsc::channel();
    lua.run_action("fail", Value::Null, Value::Null, None, tx);
    let r = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        r.as_ref()
            .is_err_and(|e| e.contains("nope") && e.contains("init.lua:")),
        "{r:?}"
    );

    let (tx, rx) = mpsc::channel();
    lua.exec(
        "return ladybird.platform .. '/' .. #ladybird.state().sessions".into(),
        None,
        tx,
    );
    let r = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        r.as_ref()
            .is_ok_and(|v| v.as_str().is_some_and(|s| s.ends_with("/0"))),
        "{r:?}"
    );

    // Reload with a broken file reports the error and keeps the old actions.
    std::fs::write(h.join("init.lua"), "this is not lua").unwrap_or_else(|e| panic!("{e}"));
    let (_c, err) = lua.reload();
    assert!(err.is_some_and(|e| e.contains("init.lua:1")));
    let (tx, rx) = mpsc::channel();
    lua.run_action("cap", json!({}), json!({ "pane": "p2" }), None, tx);
    assert!(
        rx.recv_timeout(Duration::from_secs(5))
            .is_ok_and(|r| r.is_ok())
    );
    // What the file set before it broke stays in effect, and settings.lua still applies.
    assert!(_c.actions.iter().any(|a| a.name == "cap"));
    overrides::set(&h, "font.size", json!(17)).unwrap_or_else(|e| panic!("{e}"));
    let (c, err) = lua.reload();
    assert!(err.is_some_and(|e| e.contains("init.lua:1")));
    assert_eq!(c.font.size, 17.0);
    assert!(c.actions.iter().any(|a| a.name == "cap"));
    assert_eq!(c.overrides, ["font.size"]);
    overrides::set(&h, "font.size", Value::Null).unwrap_or_else(|e| panic!("{e}"));
    // Fixed file reloads cleanly.
    std::fs::write(h.join("init.lua"), "ladybird.set { theme = 'Dracula' }")
        .unwrap_or_else(|e| panic!("{e}"));
    let (c, err) = lua.reload();
    assert_eq!(err, None);
    assert_eq!(c.theme, "Dracula");
    assert!(!lua.wants("pane.status"));
}

#[test]
fn ui_input_and_action_timeout() {
    let src = r#"
        ladybird.action("ask", "input", function() return ladybird.ui.input { title = "Name" } end)
        ladybird.action("spin", "loop", function() while true do end end)
    "#;
    let h = home("timeout", &[("init.lua", src)]);
    let host = Arc::new(MockHost::default());
    let (lua, _c, _e) = Lua::spawn(&h, host.clone());
    let (tx, rx) = mpsc::channel();
    lua.run_action("ask", Value::Null, Value::Null, None, tx);
    // MockHost answers {} for ui.input → nil → null.
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).ok(),
        Some(Ok(Value::Null))
    );
    let _ = (lua, host);
}

#[test]
fn nothing_runs_while_paused() {
    let src = r#"
        ladybird.every(0.05, function() ladybird.notify { title = "tick" } end)
        ladybird.on("pane.exited", function() ladybird.notify { title = "exited" } end)
        ladybird.action("long", "loop", function() while true do end end)
    "#;
    let h = home("paused", &[("init.lua", src)]);
    let host = Arc::new(MockHost::default());
    let (lua, _c, err) = Lua::spawn(&h, host.clone());
    assert_eq!(err, None);
    let titles = || {
        let calls = host.calls.lock().unwrap();
        let of = |c: &(Option<u64>, String, Value)| c.2["title"].as_str().map(String::from);
        calls.iter().filter_map(of).collect::<Vec<_>>()
    };
    let until = |what: &str| {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while !titles().iter().any(|t| t == what) {
            assert!(std::time::Instant::now() < end, "{what}: {:?}", titles());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    until("tick");
    let paused = lua.pause(Duration::from_secs(5)).unwrap();
    let before = titles().len();
    lua.emit("pane.exited", json!({ "pane": "p1" }));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(titles().len(), before);
    drop(paused);
    until("exited");
    // A script that does not end is not waited for, and the pause is off then.
    let (tx, rx) = mpsc::channel();
    lua.run_action("long", Value::Null, Value::Null, None, tx);
    assert!(lua.pause(Duration::from_millis(100)).is_none());
    assert!(rx.try_recv().is_err(), "it still runs");
}

#[test]
fn settings_lua_overrides_init_lua_and_maps_font_keys() {
    let h = home(
        "settings-override",
        &[
            (
                "init.lua",
                r#"ladybird.set {
                    theme = "Nord",
                    padding = 12,
                    font = { family = "Menlo", size = 12, fallback = { "A" }, ligatures = false },
                }"#,
            ),
            (
                "settings.lua",
                r#"ladybird.set {
                    theme = "Dracula",
                    font = { size = 15, fallback = { "Symbols Nerd Font" }, ligatures = true,
                             features = { "calt", "ss01", "-liga" }, weight = 450 },
                    theme_dark = "Tokyo Night",
                }"#,
            ),
        ],
    );
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.theme, "Dracula");
    assert_eq!(c.settings["padding"], json!(12));
    assert_eq!(c.font.family, "Menlo");
    assert_eq!(c.font.size, 15.0);
    assert_eq!(c.settings["font_fallback"], json!(["Symbols Nerd Font"]));
    assert_eq!(c.settings["font_ligatures"], json!(true));
    assert_eq!(
        c.settings["font_features"],
        json!(["calt", "ss01", "-liga"])
    );
    assert_eq!(c.settings["font_weight"], json!(450.0));
    assert_eq!(c.settings["theme_dark"], json!("Tokyo Night"));
}

#[test]
fn one_key_of_a_table_keeps_the_others() {
    let h = home(
        "table-merge",
        &[(
            "init.lua",
            r#"ladybird.set { ai = { model = "llama3" }, attention = { patterns = { "ok?" } } }"#,
        )],
    );
    overrides::set(&h, "ai.enabled", json!(true)).unwrap();
    overrides::set(&h, "attention.stall_after", json!(90)).unwrap();
    overrides::set(&h, "history.private", json!(true)).unwrap();
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.settings["ai"]["enabled"], json!(true));
    assert_eq!(c.settings["ai"]["model"], json!("llama3"), "from init.lua");
    assert_eq!(
        c.settings["ai"]["endpoint"],
        json!("http://127.0.0.1:11434"),
        "the default"
    );
    assert_eq!(c.settings["attention"]["patterns"], json!(["ok?"]));
    assert_eq!(c.settings["attention"]["stall_after"], json!(90));
    assert_eq!(c.settings["history"]["retention_days"], json!(365));
    assert_eq!(
        c.overrides,
        ["ai.enabled", "attention.stall_after", "history.private"]
    );
}

#[test]
fn the_settings_schema_covers_every_default() {
    use lb_common::settings::{OPTIONS, find_flat};
    let defaults = Value::Object(default_settings());
    // Every default is an option (or a table of options), and its value passes its own check.
    for (k, v) in default_settings() {
        if k == "agents" {
            // Its keys are names that the user chooses, and it has a check of its own.
            assert_eq!(lb_common::agents::check(&v), Vec::<String>::new());
            assert!(check::validate("agents", &json!({ "goose": { "prompt": "-t" } })).is_ok());
            assert!(check::validate("agents", &json!({ "goose": { "prompt": "t" } })).is_err());
        } else if lb_common::settings::TABLES.contains(&k.as_str()) {
            let keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            for s in keys {
                assert!(
                    lb_common::settings::find(&format!("{k}.{s}")).is_some(),
                    "{k}.{s} is not in lb_common::settings::OPTIONS"
                );
            }
        } else {
            assert!(
                find_flat(&k).is_some(),
                "{k} is not in lb_common::settings::OPTIONS"
            );
        }
    }
    for o in OPTIONS {
        if let Some(v) = o.read(&defaults) {
            assert_eq!(check::validate(o.key, v), Ok(()), "{}", o.key);
        }
    }
    assert_eq!(lb_common::settings::HINT_KINDS, keyboard::HINT_KINDS);
}

#[test]
fn broken_settings_lua_keeps_init_and_combines_errors() {
    let h = home(
        "settings-broken",
        &[
            (
                "init.lua",
                r#"ladybird.set { theme = "Nord", padding = 16 }"#,
            ),
            ("settings.lua", "ladybird.set { theme = \n error('bad')"),
        ],
    );
    let (c, err) = Config::load(&h);
    assert_eq!(c.theme, "Nord");
    assert_eq!(c.settings["padding"], json!(16));
    let err = err.unwrap_or_else(|| panic!("expected settings.lua error"));
    assert!(err.starts_with("settings.lua:"), "{err}");

    let h2 = home(
        "both-broken",
        &[
            ("init.lua", "error('init fail')"),
            ("settings.lua", "error('settings fail')"),
        ],
    );
    let (_c, err) = Config::load(&h2);
    let err = err.unwrap_or_else(|| panic!("expected combined error"));
    assert!(err.contains("init.lua:1: init fail"), "{err}");
    assert!(err.contains("; settings.lua:1: settings fail"), "{err}");
}

#[test]
fn overrides_set_updates_config_load() {
    let h = home(
        "overrides-to-load",
        &[("init.lua", r#"ladybird.set { theme = "Nord" }"#)],
    );
    overrides::set(&h, "theme", json!("Ladybird Day")).unwrap();
    overrides::set(&h, "font.size", json!(18)).unwrap();
    overrides::set(&h, "font.ligatures", json!(true)).unwrap();
    overrides::set(&h, "font.fallback", json!(["JetBrains Mono"])).unwrap();
    overrides::set(&h, "status_bar", json!(true)).unwrap();

    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.theme, "Ladybird Day");
    assert_eq!(c.font.size, 18.0);
    assert_eq!(c.settings["font_ligatures"], json!(true));
    assert_eq!(c.settings["font_fallback"], json!(["JetBrains Mono"]));
    assert_eq!(c.settings["status_bar"], json!(true));
}

/// `text = { bidi = ... }`: stored as `settings.text_bidi`, validated, and the
/// dotted key from `lb config set text.bidi off` round-trips through settings.lua.
#[test]
fn text_bidi_setting() {
    let h = home("text_bidi", &[]);
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.settings["text_bidi"], json!("implicit"));
    overrides::set(&h, "text.bidi", json!("off")).unwrap();
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.settings["text_bidi"], json!("off"));
    assert!(crate::check::check(&h).errors.is_empty());
    let h = home(
        "text_bidi_bad",
        &[("init.lua", r#"ladybird.set { text = { bidi = "visual" } }"#)],
    );
    let (_, err) = Config::load(&h);
    assert!(
        err.as_deref().is_some_and(|e| e.contains("text.bidi")),
        "{err:?}"
    );
}

/// `graphics = { max_mb, animation }` (graphics2): defaults, `lb config set` round trip,
/// validation.
#[test]
fn graphics_settings() {
    let h = home("graphics_settings", &[]);
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.settings["graphics_max_mb"], json!(512));
    assert_eq!(c.settings["graphics_animation"], json!("focused"));
    overrides::set(&h, "graphics.max_mb", json!(64)).unwrap();
    overrides::set(&h, "graphics.animation", json!("always")).unwrap();
    let (c, err) = Config::load(&h);
    assert_eq!(err, None);
    assert_eq!(c.settings["graphics_max_mb"].as_f64(), Some(64.0));
    assert_eq!(c.settings["graphics_animation"], json!("always"));
    assert!(crate::check::check(&h).errors.is_empty());
    for (name, lua, needle) in [
        (
            "graphics_bad_anim",
            r#"ladybird.set { graphics = { animation = "sometimes" } }"#,
            "graphics.animation",
        ),
        (
            "graphics_bad_mb",
            r#"ladybird.set { graphics = { max_mb = -1 } }"#,
            "graphics.max_mb",
        ),
        (
            "graphics_not_table",
            r#"ladybird.set { graphics = 5 }"#,
            "graphics must be a table",
        ),
    ] {
        let h = home(name, &[("init.lua", lua)]);
        let (_, err) = Config::load(&h);
        assert!(
            err.as_deref().is_some_and(|e| e.contains(needle)),
            "{name}: {err:?}"
        );
    }
}
