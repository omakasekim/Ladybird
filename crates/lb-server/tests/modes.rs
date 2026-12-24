//! A pane whose program died: the next program starts with sane modes, and the text stays.
#![cfg(unix)]

mod common;

use common::{Client, Home, Server, unb64};
use lb_term::Terminal;
use serde_json::json;

/// What a client that attaches now draws.
fn view(c: &mut Client, pane: &str) -> Terminal {
    let a = c.call("pane.attach", json!({ "target": pane }));
    let mut t = Terminal::new(
        a["pane"]["cols"].as_u64().unwrap() as u16,
        a["pane"]["rows"].as_u64().unwrap() as u16,
        1000,
    );
    t.feed_snapshot(&unb64(a["snapshot_b64"].as_str().unwrap()));
    c.call("pane.detach", json!({ "target": pane }));
    t
}

/// The first run prints a menu with the cursor above it and `modes`, every later one NEW.
fn program(home: &Home, name: &str, modes: &str) -> Vec<String> {
    let ran = home.dir.join(name);
    let script = format!(
        "if [ -e '{f}' ]; then echo NEW; else : > '{f}'; \
         printf 'log line\\r\\n> input\\r\\nmenu below\\033[2;8H{modes}'; fi; exec sleep 300",
        f = ran.display(),
    );
    vec!["/bin/sh".into(), "-c".into(), script]
}

const PRIMARY: &str = r"\033[2;5r\033[?1003h\033[?1006h\033[?25l\033[>5u\033[?2004h\033[2;8H";
const ALT: &str = r"\033[?1049h\033[3;9r\033[?1002h\033[?1hFULLSCREEN";

fn assert_sane(t: &Terminal, what: &str) {
    let m = t.modes();
    assert!(!m.mouse && !m.sgr_mouse, "{what}: mouse {m:?}");
    assert!(!m.alt_screen, "{what}: alternate screen");
    assert!(!m.app_cursor && m.kitty_flags == 0, "{what}: keys {m:?}");
    assert!(t.cursor().visible, "{what}: cursor");
}

/// Margins are not in `modes`: 40 lines scroll through the whole screen only without them.
fn assert_no_margins(t: &mut Terminal, what: &str) {
    for i in 0..40 {
        t.feed(format!("\r\nfill {i}").as_bytes());
    }
    assert_eq!(
        t.row_text(0).trim(),
        format!("fill {}", 40 - t.rows()),
        "{what}"
    );
}

#[test]
fn a_restarted_program_starts_with_sane_modes() {
    let home = Home::new("modes-restart");
    let srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "main" }));
    for (label, modes, last) in [("one", PRIMARY, "menu below"), ("two", ALT, "FULLSCREEN")] {
        let cmd = program(&home, label, modes);
        c.call("run", json!({ "command": cmd, "label": label }));
        c.wait_text(label, last, 10);
        let t = view(&mut c, label);
        assert!(t.modes().mouse, "{label}: a live program keeps its modes");
        assert_eq!(t.modes().alt_screen, label == "two");

        c.call("pane.restart", json!({ "target": label }));
        let text = c.wait_text(label, "NEW", 10);
        assert!(
            text.contains("log line\n> input\nmenu below\n"),
            "{label}: {text}"
        );
        let mut t = view(&mut c, label);
        assert_sane(&t, label);
        assert!(!t.modes().bracketed_paste);
        assert_no_margins(&mut t, label);
    }
}

#[test]
fn a_restored_pane_starts_with_sane_modes() {
    let home = Home::new("modes-restore");
    let mut srv = Server::start(&home);
    let mut c = srv.client();
    c.call("session.create", json!({ "name": "main" }));
    for (label, modes, last) in [("one", PRIMARY, "menu below"), ("two", ALT, "FULLSCREEN")] {
        let cmd = program(&home, label, modes);
        c.call("run", json!({ "command": cmd, "label": label }));
        c.wait_text(label, last, 10);
    }
    srv.stop();
    let srv = Server::start(&home);
    let mut c = srv.client();
    for label in ["one", "two"] {
        let text = c.wait_text(label, "was running", 10);
        assert!(
            text.contains("log line\n> input\nmenu below\n"),
            "{label}: {text}"
        );
        let mut t = view(&mut c, label);
        assert_sane(&t, label);
        assert_no_margins(&mut t, label);
    }
}
