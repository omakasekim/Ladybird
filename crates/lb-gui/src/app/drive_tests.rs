//! Everyday tasks through the window's own input, each on a real server in a folder of its own.
//! `LB_DRIVE_OUT=dir` also writes what was on screen.

use super::*;
use crate::chrome::data;
use crate::chrome::style::RectExt;
use crate::i18n::{self, K};
use lb_proto::model::StatusState;

const EN: &str = "ladybird.set { locale = 'en' }\n";
const KO: &str = "ladybird.set { locale = 'ko' }\n";
const SIZE: (u32, u32) = (1100, 700);

impl Drive {
    fn split(&mut self, chord: &str) -> Focus {
        let (n, before) = (self.app.layout.panes.len(), self.focus());
        self.key(chord);
        self.until("the split", |a| {
            a.layout.panes.len() == n + 1
                && a.focused_key()
                    .is_some_and(|k| k.1 != before.pane && a.panes.contains_key(&k))
        });
        self.prompt();
        self.focus()
    }

    fn prompt(&mut self) {
        self.until("a prompt", |a| pane_text(a).trim_end().ends_with('$'));
    }

    fn new_tab(&mut self) -> Focus {
        let before = self.focus();
        self.key("cmd+t");
        self.until("the new tab", |a| {
            a.state.focus.as_ref().is_some_and(|f| f.tab != before.tab)
                && pane_text(a).contains('$')
        });
        self.focus()
    }

    /// Current and total of the find field.
    fn found(&mut self, current: usize, total: usize) {
        self.until(&format!("{current}/{total}"), |a| {
            let s = a.state.search.as_ref();
            s.is_some_and(|s| !s.busy && (s.current, s.total) == (current, total))
        });
    }

    /// Lines found in all panes, by pane.
    fn all_found(&mut self, want: &[(&str, usize)]) {
        self.until(&format!("{want:?} in all panes"), |a| {
            let v = &a.state.find_all;
            let got: Vec<_> = v
                .groups
                .iter()
                .map(|g| (g.pane.as_str(), g.total))
                .collect();
            !v.busy && got == want
        });
    }

    /// Text of the line the find field is on.
    fn current_line(&mut self) -> String {
        let k = self.app.focused_key().unwrap();
        let v = self.app.panes.get_mut(&k).unwrap();
        let s = v.search.as_mut().unwrap();
        let m = s.search.matches()[s.current.unwrap()];
        v.term.lock().text_abs(m.start.0, m.start.0)
    }

    fn complaints(&self) -> Vec<&str> {
        let failed = i18n::t(K::RequestFailed);
        let items = self.app.state.activity.iter();
        items
            .filter(|a| a.title == failed)
            .map(|a| a.body.as_str())
            .collect()
    }

    fn pos(&self, pane: &str) -> (f32, f32) {
        let ps = &self.app.layout.panes;
        let r = ps.iter().find(|p| p.pane == pane).expect("on screen").rect;
        (r.x, r.y)
    }
}

#[test]
fn the_keys_of_another_system() {
    use lb_config::Platform::{Mac, Other};
    assert_eq!(key_on(Other, "cmd+d"), "ctrl+shift+d");
    assert_eq!(key_on(Other, "cmd+shift+enter"), "ctrl+alt+shift+enter");
    assert_eq!(key_on(Other, "cmd+1"), "alt+1");
    // Those of a text field, and what goes to the program.
    assert_eq!(key_on(Other, "cmd+a"), "cmd+a");
    assert_eq!(key_on(Other, "ctrl+c"), "ctrl+c");
    // Two keys do the same: it is the one that was named.
    assert_eq!(key_on(Mac, "cmd+shift+p"), "cmd+shift+p");
}

#[test]
fn find_in_the_pane() {
    let Some(mut d) = Drive::new("find", SIZE, EN) else {
        return;
    };
    d.run("seq 1 200 | sed 's/^/row needle /'", "\nrow needle 200");
    let left = d.focus();
    d.split("cmd+d");
    d.run("for i in 1 2 3; do echo needle $i; done", "\nneedle 3");
    d.key("cmd+alt+left");
    assert_eq!(d.focus(), left);
    // It starts at the newest; Enter goes on to the older ones, Shift+Enter back.
    d.key("cmd+f");
    d.typed("needle 1");
    d.found(111, 111);
    assert_eq!(d.current_line(), "row needle 199");
    d.shot("find-typed");
    d.key("enter");
    d.found(110, 111);
    d.key("up");
    d.found(109, 111);
    d.key("shift+enter");
    d.key("down");
    d.found(111, 111);
    // The other pane has the field now: it is searched, and Enter works there.
    d.key("cmd+alt+right");
    d.found(1, 1);
    assert_eq!(d.current_line(), "needle 1");
    d.shot("find-other-pane");
    d.key("cmd+alt+left");
    d.found(111, 111);
    // Closed and opened again: the old text is selected and found.
    d.key("escape");
    assert!(d.app.state.search.is_none());
    d.key("cmd+f");
    d.found(111, 111);
    d.shot("find-again");
    d.typed("hello");
    d.found(0, 0);
    d.key("escape");
    // Hangul, composed as an input method does.
    d.app.test_clipboard = Some("echo '한글 검색'".into());
    d.key("cmd+v");
    d.key("enter");
    d.until("the echo", |a| pane_text(a).contains("\n한글 검색"));
    d.key("cmd+f");
    d.hangul("한글");
    d.found(2, 2);
    d.key("escape");
    assert_eq!(d.complaints(), [""; 0]);
}

/// The count follows what the pane prints meanwhile; the match and the view stay where they are.
#[test]
fn the_find_count_follows_new_output() {
    let Some(mut d) = Drive::new("findnew", SIZE, EN) else {
        return;
    };
    let gate = d.app.home.join("user/go");
    d.run("seq 1 200 | sed 's/^/row needle /'", "\nrow needle 200");
    d.prompt();
    // It prints as soon as the file is there, and once more a second time.
    let wait = "for i in 1 2; do until [ -e go ]; do sleep .05; done; rm go; \
                echo \"new n\"eedle $i; done";
    d.app.test_clipboard = Some(format!("cd ~; {wait}"));
    d.key("cmd+v");
    d.key("enter");
    d.key("cmd+f");
    d.typed("needle");
    d.found(201, 201);
    for _ in 0..60 {
        d.key("up");
    }
    d.found(141, 201);
    let (line, view) = (d.current_line(), d.screen());
    std::fs::write(&gate, "").unwrap();
    d.found(141, 202);
    assert_eq!(d.current_line(), line);
    assert_eq!(d.screen(), view, "the view stays");
    std::fs::write(&gate, "").unwrap();
    d.found(141, 203);
    // Down to the new ones.
    d.key("cmd+a");
    d.typed("new needle");
    d.found(2, 2);
    assert_eq!(d.current_line(), "new needle 2");
    // A cleared pane has nothing left to find.
    d.key("escape");
    d.key("cmd+f");
    d.found(2, 2);
    let (server, pane) = d.app.focused_key().unwrap();
    let num = d.app.panes[&(server.clone(), pane)].num;
    let clear = b"PS1=; printf '\\033[H\\033[2J\\033[3J'\r";
    d.app.net.input(&server, num, clear);
    d.found(0, 0);
    // An idle search costs nothing.
    d.rest(300);
    assert!(
        !d.app.needs_redraw
            && d.app.panes.values().all(|v| {
                v.search
                    .as_ref()
                    .is_none_or(|s| s.search.is_done() && s.due().is_none())
            })
    );
}

/// A window that nobody sees draws once a second, and at once when it is seen again.
#[test]
fn a_hidden_window_hardly_draws() {
    let Some(mut d) = Drive::new("hidden", SIZE, EN) else {
        return;
    };
    d.rest(300);
    let frames = |d: &mut Drive, ms: u64| {
        let t = Instant::now();
        let mut n = 0;
        while let Some(left) = Duration::from_millis(ms).checked_sub(t.elapsed()) {
            d.app.redraw();
            n += usize::from(d.sleep(left));
        }
        n
    };
    assert!(frames(&mut d, 300) > 5);
    d.app.on_window_event(WindowEvent::Occluded(true));
    let n = frames(&mut d, 1500);
    assert!((1..=2).contains(&n), "{n}");
    d.app.on_window_event(WindowEvent::Occluded(false));
    assert!(d.sleep(Duration::ZERO), "drawn at once");
}

#[test]
fn find_in_all_panes() {
    let Some(mut d) = Drive::new("findall", SIZE, KO) else {
        return;
    };
    let p1 = d.focus().pane;
    // One noisy pane, one with a single line far up, in another tab.
    d.run("seq 1 300 | sed 's/^/noisy marker /'", "\nnoisy marker 300");
    let p2 = d.split("cmd+d").pane;
    d.app.test_clipboard = Some("printf 'x\\n%.0s' $(seq 500); echo 여기 marker; seq 1 400".into());
    d.key("cmd+v");
    d.key("enter");
    d.until("400", |a| pane_text(a).trim_end().ends_with("400\n$"));
    let t2 = d.new_tab();
    d.run("echo third marker", "\nthird marker");
    // ⌘F twice: the text comes along.
    d.key("cmd+f");
    d.typed("marker");
    d.found(2, 2);
    d.key("cmd+f");
    assert!(d.app.state.search.is_none() && d.app.state.overlays.find_all);
    // The focused pane first. Every pane gives its newest, however much another one has.
    d.all_found(&[(&t2.pane, 2), (&p1, 301), (&p2, 2)]);
    let g = &d.app.state.find_all.groups;
    assert_eq!(g[1].hits.len(), 50);
    assert_eq!(g[1].hits[0].text, "noisy marker 300");
    d.shot("all-ko");
    // Narrowed with Hangul; Enter goes there, in the other tab, where the find field is on it.
    d.key("cmd+a");
    d.hangul("여기");
    d.typed(" marker");
    d.all_found(&[(&p2, 2)]);
    d.key("enter");
    let there = p2.clone();
    d.until("the jump", move |a| {
        a.focused_key().is_some_and(|k| k.1 == there)
            && a.panes.values().any(|v| v.term.lock().display_offset() > 0)
    });
    d.found(2, 2);
    assert_eq!(d.current_line(), "여기 marker");
    assert!(d.screen().contains("\n여기 marker\n"), "{}", d.screen());
    d.shot("all-jumped");
    // Back in the list: the same text and the same line. ⌘F there is the field on this pane.
    d.key("cmd+f");
    d.all_found(&[(&p2, 2)]);
    d.key("cmd+f");
    assert!(!d.app.state.overlays.find_all);
    d.found(2, 2);
    // The button of the field, then a click on a line of another pane.
    d.key("cmd+f");
    d.key("cmd+a");
    d.typed("noisy marker 29");
    d.all_found(&[(&p1, 11)]);
    d.shot("all-one");
    // The second line of the only pane in the list.
    d.click(550.0, 207.0);
    let there = p1.clone();
    d.until("the clicked pane", move |a| {
        a.focused_key().is_some_and(|k| k.1 == there) && a.state.search.is_some()
    });
    d.until("a match", |a| a.state.search.as_ref().unwrap().current > 0);
    assert_eq!(d.current_line(), "noisy marker 298");
    // The palette opens it too, and Escape leaves the keyboard to the pane.
    d.key("escape");
    d.key("cmd+p");
    d.typed("find in all");
    d.key("enter");
    assert!(d.app.state.overlays.find_all, "from the palette");
    d.key("escape");
    assert!(!d.app.chrome.wants_keyboard(&d.app.state));
    assert_eq!(d.complaints(), [""; 0]);
}

/// `lb search --jump` to a pane in a tab that was not shown yet.
#[test]
fn reveal_a_line_of_another_tab() {
    let Some(mut d) = Drive::new("reveal", SIZE, EN) else {
        return;
    };
    let first = d.focus();
    d.run("clear; seq 1 2000", "\n2000");
    d.key("cmd+k");
    d.run("echo look here; seq 1 900", "\n900");
    d.new_tab();
    d.until("the first to be left", |a| a.panes.len() == 1);
    d.key("cmd+f");
    d.key("cmd+f");
    d.app.intent(crate::model::Intent::FindAll {
        query: "^look".into(),
        regex: true,
        case: false,
    });
    d.all_found(&[(&first.pane, 1)]);
    let line = d.app.state.find_all.groups[0].hits[0].line;
    d.key("escape");
    d.call("pane.reveal", json!({ "target": first.pane, "line": line }));
    d.until("the line", |a| {
        a.focused_key().is_some_and(|k| {
            a.panes.get(&k).is_some_and(|v| {
                let t = v.term.lock();
                let top = t.viewport_to_abs(0);
                t.text_abs(top, top + 60).contains("look here\n1\n")
            })
        })
    });
}

#[test]
fn panes_and_tabs() {
    let Some(mut d) = Drive::new("panes", SIZE, EN) else {
        return;
    };
    // A split and a tab open where you are.
    d.run("cd /usr/share && pwd", "\n/usr/share");
    let here = |a: &App| {
        let f = a.state.focus.as_ref().unwrap();
        a.state.servers[LOCAL].panes[&f.pane].cwd == "/usr/share"
    };
    d.until("the folder", here);
    let p1 = d.focus().pane;
    let p2 = d.split("cmd+d").pane;
    d.until("the folder in the split", here);
    // Moved: they trade places, the focus stays on the pane.
    assert!(d.pos(&p1).0 < d.pos(&p2).0);
    if cfg!(target_os = "macos") {
        d.key("cmd+alt+shift+left");
    } else {
        // It has no key of its own there.
        d.key("cmd+p");
        d.typed("move pane left");
        d.key("enter");
    }
    let (a, b) = (p1.clone(), p2.clone());
    d.until("the move", move |app| {
        let ps = &app.layout.panes;
        ps.first().is_some_and(|p| p.pane == b) && ps.last().is_some_and(|p| p.pane == a)
    });
    assert!(d.pos(&p2).0 < d.pos(&p1).0);
    assert_eq!(d.focus().pane, p2);
    // Zoom and back.
    d.key("cmd+shift+enter");
    d.until("the zoom", |a| a.layout.panes.len() == 1);
    d.key("cmd+shift+enter");
    d.until("both", |a| a.layout.panes.len() == 2);
    let tab = d.new_tab();
    d.until("the folder in the tab", here);
    // Renamed in Korean from the palette.
    d.key("cmd+p");
    d.typed("rename tab");
    d.key("enter");
    d.hangul("작업");
    d.key("enter");
    let name = |a: &App| {
        let sv = &a.state.servers[LOCAL];
        let f = a.state.focus.as_ref().unwrap();
        data::locate(sv, &f.pane).map(|(_, t)| t.title.clone())
    };
    d.until("the name", move |a| name(a).as_deref() == Some("작업"));
    // Closed and brought back.
    d.key("cmd+shift+w");
    d.until("the close", |a| a.state.servers[LOCAL].panes.len() == 2);
    d.key("cmd+shift+t");
    d.until("the tab again", move |a| {
        a.state.focus.as_ref() == Some(&tab)
    });
    // A new session is where you land.
    let old = d.focus().session;
    d.key("cmd+n");
    d.until("the new session", move |a| {
        a.state.focus.as_ref().is_some_and(|f| f.session != old) && pane_text(a).contains('$')
    });
    d.key("cmd+w");
    d.until("the old session", |a| {
        a.state.servers[LOCAL].sessions.len() == 1 && a.focused_key().is_some()
    });
    d.rest(300);
    assert_eq!(d.complaints(), [""; 0], "closing is no failure");
}

/// The first minutes of somebody who has just got Ladybird.
#[test]
fn a_first_start() {
    let Some(mut d) = Drive::new("first", (960, 620), EN) else {
        return;
    };
    let card = |d: &Drive| d.app.chrome.empty.rect();
    let row = |d: &Drive, i: f32| {
        let r = card(d).expect("the card");
        (r.x + 40.0, r.y + 40.0 + 32.0 * i + 16.0)
    };
    assert_eq!(card(&d), None);
    d.app.chrome.empty.welcome = true;
    d.app.redraw();
    d.turn();
    d.shot("first-1");
    let whole = card(&d).expect("the card");
    // Short output does not reach it.
    d.run("seq 1 60", "\n60");
    assert_eq!(card(&d), Some(whole));
    // A click on a row does what it says, and that was that row. So does the key.
    let (x, y) = row(&d, 1.0);
    let n = d.app.layout.panes.len();
    d.click(x, y);
    d.until("the split", |a| a.layout.panes.len() == n + 1);
    d.mouse(5.0, 300.0);
    d.until("a prompt", |a| pane_text(a).contains('$'));
    assert_eq!(card(&d).map(|r| r.h), Some(whole.h - 32.0));
    d.shot("first-2-split");
    let (x, y) = row(&d, 1.0);
    d.click(x, y);
    d.mouse(5.0, 300.0);
    d.rest(50);
    // Nobody waits: it says so, beside the card.
    let (r, said) = (card(&d).expect("the card"), d.app.chrome.toast.rect());
    assert!(said.is_some_and(|s| s.right() < r.x), "{said:?} {r:?}");
    d.shot("first-3-nobody-waits");
    d.key("cmd+shift+p");
    d.shot("first-4-palette");
    d.key("escape");
    assert_eq!(card(&d).map(|r| r.h), Some(whole.h - 96.0));
    // A line that would run below it: it is gone, for good.
    d.typed("printf '%055d\\n' $(seq 1 30)\n");
    d.until("the card to go", |a| a.chrome.empty.rect().is_none());
    d.shot("first-5-gone");
    d.key("cmd+shift+p");
    d.typed("getting started");
    d.key("enter");
    d.rest(50);
    assert_eq!(card(&d), Some(whole), "asked for: whole, over text too");
    d.shot("first-6-asked");
    d.click(whole.right() - 20.0, whole.y + 20.0);
    d.rest(50);
    assert_eq!(card(&d), None);

    // A full-screen program has the window for itself.
    d.app.chrome.empty = Default::default();
    d.key("cmd+t");
    d.until("a clean tab", |a| {
        a.layout.panes.len() == 1 && pane_text(a).trim() == "$"
    });
    d.app.chrome.empty.welcome = true;
    d.app.redraw();
    d.turn();
    assert!(card(&d).is_some());
    d.typed("printf '\\033[?1049h'; read x\n");
    d.until("the card to go", |a| a.chrome.empty.rect().is_none());
}

/// A window starts in the colours the last one had, before any server has answered.
#[test]
fn the_first_frame_has_the_right_colours() {
    let Some(mut d) = Drive::new("look", (400, 300), EN) else {
        return;
    };
    let theme = |a: &App| a.state.theme.name.clone();
    let next = |home: PathBuf, dark: Option<bool>| {
        let net = Net::start(Arc::new(|| {}));
        let mut a = App::new(Proxy::Queue(mpsc::channel().0), Instant::now(), net, home);
        a.system_dark = dark;
        a.first_look();
        theme(&a)
    };
    // Nothing chosen: as the system is, also in the very first window.
    for (dark, name) in [(true, "Ladybird Night"), (false, "Ladybird Day")] {
        d.app.system_dark = Some(dark);
        d.app.pick_theme();
        assert_eq!(theme(&d.app), name);
        assert_eq!(next(d.app.home.join("missing"), Some(dark)), name);
        assert_eq!(next(d.app.home.clone(), Some(dark)), name);
    }
    // One for light, one for dark.
    let init = d.app.home.join("init.lua");
    let two = "ladybird.set { theme_light = 'Solarized Light', theme_dark = 'Nord' }\n";
    std::fs::write(&init, format!("{EN}{two}")).unwrap();
    d.until("the light theme", |a| {
        a.state.theme.name == "Solarized Light"
    });
    assert_eq!(next(d.app.home.clone(), Some(true)), "Nord");
    assert_eq!(next(d.app.home.clone(), Some(false)), "Solarized Light");
    // One for always.
    std::fs::write(&init, format!("{EN}ladybird.set {{ theme = 'dracula' }}\n")).unwrap();
    d.until("the one theme", |a| a.state.theme.name == "Dracula");
    for dark in [Some(true), Some(false), None] {
        assert_eq!(next(d.app.home.clone(), dark), "Dracula");
    }
}

/// Two closes undone before the server has answered the first of them, as on a slow connection.
#[test]
fn closes_are_undone_before_their_answers() {
    let Some(mut d) = Drive::new("undo", SIZE, EN) else {
        return;
    };
    let second = d.new_tab();
    let third = d.new_tab();
    // No turn of the event loop in between: no answer can have come.
    for (action, args) in [
        ("tab.close", json!({ "tab": second.tab })),
        ("tab.close", json!({ "tab": third.tab })),
        ("close.undo", Value::Null),
        ("close.undo", Value::Null),
    ] {
        d.app.run_action(action, args);
    }
    let asked = |p: &&Pending| matches!(p, Pending::Close { undo: true, .. });
    assert_eq!(d.app.calls.values().filter(asked).count(), 2);
    d.until("all answers", |a| {
        let open = |p: &Pending| matches!(p, Pending::Close { .. } | Pending::Undo(_));
        !a.calls.values().any(open)
    });
    // The state that says so can come after the answers.
    d.rest(300);
    let panes = &d.local().panes;
    assert!(panes.contains_key(&second.pane) && panes.contains_key(&third.pane));
    assert_eq!(d.complaints(), [""; 0]);
}

#[test]
fn an_agent_waits() {
    let Some(mut d) = Drive::new("agent", SIZE, EN) else {
        return;
    };
    let first = d.focus();
    d.key("cmd+shift+j");
    assert!(d.focus() == first, "nobody waits");
    d.new_tab();
    let ask = "printf 'Do you want to proceed?\\n 1. Yes\\n'; read x; echo got $x; sleep 60";
    let p = d.split_running(ask, json!({ "agent": "claude", "label": "claude" }));
    let waiting = json!({ "target": p, "state": "waiting", "reason": "needs approval" });
    d.call("status.set", waiting);
    d.key("cmd+1");
    let one = first.clone();
    d.until("the first tab", move |a| {
        a.state.focus.as_ref() == Some(&one)
    });
    let id = p.clone();
    d.until("the badge", move |a| {
        crate::chrome::sidebar::next_needing(&a.state).is_some_and(|f| f.pane == id)
    });
    d.shot("agent-waits");
    // One key goes there, and the answer goes in.
    d.key("cmd+shift+j");
    d.until("the question", |a| pane_text(a).contains("proceed?"));
    assert_eq!(d.focus().pane, p);
    d.run("1", "got 1");
    // The list of what happened leads there too.
    d.key("cmd+1");
    d.key("cmd+j");
    assert!(d.app.state.overlays.activity);
    d.key("enter");
    let id = p.clone();
    d.until("the agent", move |a| {
        a.focused_key().is_some_and(|k| k.1 == id)
    });
}

#[test]
fn copy_scroll_look_and_reconnect() {
    let Some(mut d) = Drive::new("misc", SIZE, EN) else {
        return;
    };
    d.run("echo first; seq 1 200; echo last word", "\nlast word");
    let k = d.app.focused_key().unwrap();
    let offset = |d: &Drive| d.app.panes[&k].term.lock().display_offset();
    // Scrolled back; typing returns to the end.
    d.mouse(300.0, 300.0);
    d.wheel(5.0);
    d.rest(300);
    assert!(offset(&d) > 0);
    d.key("x");
    assert_eq!(offset(&d), 0);
    d.key("backspace");
    // Selected with the mouse, copied, pasted.
    let y = {
        let r = d.app.layout.panes[0].rect;
        let row = d.screen().lines().position(|l| l == "last word").unwrap();
        let (_, h) = d.app.cell_px().unwrap();
        r.y + 8.0 + (row as f32 + 0.5) * h as f32
    };
    d.drag((9.0, y), (400.0, y));
    d.key("cmd+c");
    assert_eq!(d.app.test_clipboard.as_deref(), Some("last word"));
    d.typed("echo ");
    d.key("cmd+v");
    d.key("enter");
    d.until("the paste", |a| {
        pane_text(a).contains("$ echo last word\nlast word")
    });
    // Copy mode: the line above, with the keyboard.
    d.key("cmd+shift+x");
    d.typed("kVy");
    assert_eq!(
        d.app.test_clipboard.as_deref().map(str::trim_end),
        Some("last word")
    );
    assert!(d.app.copy.is_none());
    // The output of the last command.
    d.key("cmd+=");
    assert_eq!(d.app.state.font_size, 14.0);
    d.key("cmd+0");
    assert_eq!(d.app.state.font_size, 13.0);
    // Another theme from the palette: shown while it is chosen, kept with Enter.
    let night = d.app.state.theme.name.clone();
    d.key("cmd+p");
    d.typed("theme nord");
    d.key("enter");
    d.rest(100);
    assert_ne!(d.app.state.theme.name, night);
    // A command from the history.
    d.key("cmd+y");
    d.until("the history", |a| !a.state.history.rows.is_empty());
    d.typed("first");
    d.key("enter");
    d.until("the command", |a| {
        pane_text(a).ends_with("; echo last word")
    });
    d.key("ctrl+c");
    // The server goes and comes back.
    d.stop_server();
    d.until("the loss", |a| !a.server_online(LOCAL));
    d.shot("lost");
    d.start_server();
    d.until("the way back", |a| {
        a.server_online(LOCAL) && pane_text(a).contains('$')
    });
    d.run("echo and on", "\nand on");
}

/// The server sent its state before it heard of the new focus: the focus stays. After its answer
/// it is followed again, as when another window moves the focus.
#[test]
fn an_old_state_does_not_take_the_focus_back() {
    let Some(mut d) = Drive::new("focus", SIZE, EN) else {
        return;
    };
    let left = d.focus();
    let right = d.split("cmd+d");
    let (sessions, panes) = {
        let sv = &d.app.state.servers[LOCAL];
        (sv.sessions.clone(), sv.panes.clone())
    };
    let old = || lb_proto::StateSnapshot {
        sessions: sessions.clone(),
        panes: panes.clone(),
    };
    d.app.intent(Intent::Focus(left.clone()));
    d.app.apply_state(LOCAL, old());
    assert_eq!(d.focus(), left);
    d.until("the answer", |a| {
        !a.calls.values().any(|p| matches!(p, Pending::Focus(_)))
    });
    d.app.apply_state(LOCAL, old());
    assert_eq!(d.focus(), right);
}

/// A new tab is there before the server answers, which waits for the disk: who went on meanwhile
/// stays there. The same with a tab that was brought back.
#[test]
fn a_late_answer_does_not_take_the_focus_back() {
    let Some(mut d) = Drive::new("late", SIZE, EN) else {
        return;
    };
    let first = d.focus();
    let asked = d.app.moves;
    let tab = d.new_tab();
    d.until("the answer", |a| {
        !a.calls.values().any(|p| matches!(p, Pending::Opened(_)))
    });
    d.key("cmd+1");
    assert_eq!(d.focus(), first);
    let opened = || json!({ "pane": { "id": tab.pane } });
    let back = || json!({ "session": tab.session, "tab": tab.tab, "pane": tab.pane });
    d.app.response(LOCAL, Pending::Opened(asked), opened());
    d.app.response(LOCAL, Pending::Undo(asked), back());
    assert_eq!(d.focus(), first);
    // Nobody went anywhere: it gets the focus, and the next one after it too.
    let asked = d.app.moves;
    d.app.response(LOCAL, Pending::Opened(asked), opened());
    assert_eq!(d.focus(), tab);
    let opened = json!({ "pane": { "id": first.pane } });
    d.app.response(LOCAL, Pending::Opened(asked), opened);
    assert_eq!(d.focus(), first);
    d.app.response(LOCAL, Pending::Undo(asked), back());
    assert_eq!(d.focus(), tab);
}

/// Two panes in a small window: everything that is drawn has room.
#[test]
fn a_small_window() {
    let Some(mut d) = Drive::new("small", (440, 300), KO) else {
        return;
    };
    d.split("cmd+d");
    d.key("cmd+f");
    d.typed("abcdefgh");
    d.found(0, 0);
    d.shot("small-find");
    d.key("cmd+f");
    d.all_found(&[]);
    d.shot("small-all");
    d.key("escape");
    d.key("cmd+p");
    d.shot("small-palette");
}

/// Not a test: what a window at rest costs, with `LB_PANES` panes (1) of which `LB_PER_TAB` (all) are
/// in one tab, each with 10,000 lines. The event loop sleeps as the real one does. `LB_SECS` (10) for
/// each line.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "a measurement"]
fn a_window_at_rest() {
    fn env(name: &str, or: usize) -> usize {
        std::env::var(name).map_or(or, |v| v.parse().unwrap())
    }
    fn cpu() -> Duration {
        let mut u = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: getrusage fills the struct it is given.
        let u = unsafe {
            assert_eq!(libc::getrusage(libc::RUSAGE_SELF, u.as_mut_ptr()), 0);
            u.assume_init()
        };
        let d = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
        d(u.ru_utime) + d(u.ru_stime)
    }
    let (n, secs) = (env("LB_PANES", 1), env("LB_SECS", 10));
    let per = env("LB_PER_TAB", n);
    let Some(mut d) = Drive::new("rest", (1600, 1000), EN) else {
        return;
    };
    let call = |d: &mut Drive, method: &str, params: Value| {
        let was = d.app.state.servers[LOCAL].panes.len();
        let id = d.app.net.call(LOCAL, method, params);
        d.app.calls.insert(id, Pending::Opened(d.app.moves));
        d.until(method, |a| a.state.servers[LOCAL].panes.len() == was + 1);
    };
    let ids = |d: &Drive| -> Vec<String> {
        let mut v: Vec<_> = d.app.state.servers[LOCAL].panes.keys().cloned().collect();
        v.sort_by_key(|p| p[1..].parse::<u32>().unwrap());
        v
    };
    for i in 1..n {
        let k = i % per;
        if k == 0 {
            let session = d.focus().session;
            call(
                &mut d,
                "tab.create",
                serde_json::json!({ "session": session }),
            );
        } else {
            let all = ids(&d);
            // Halves a pane of this tab, the largest first.
            let level = usize::BITS - k.leading_zeros();
            let target = &all[i - k + k - (1 << (level - 1))];
            let direction = if level % 2 == 1 { "right" } else { "below" };
            call(
                &mut d,
                "pane.split",
                serde_json::json!({ "target": target, "direction": direction }),
            );
        }
    }
    for p in ids(&d) {
        let data = "clear; seq -f 'line %.0f of ordinary output' 10000\r";
        let params = serde_json::json!({ "target": p, "data": data });
        d.app.net.call(LOCAL, "pane.input", params);
    }
    d.rest(3000 + 100 * n as u64);
    let at_rest = |d: &mut Drive, what: &str| {
        let (t, c) = (Instant::now(), cpu());
        let (mut frames, mut wakes) = (0, 0);
        let all = Duration::from_secs(secs as u64);
        while let Some(left) = all.checked_sub(t.elapsed()) {
            frames += usize::from(d.sleep(left));
            wakes += 1;
        }
        let used = (cpu() - c).as_secs_f64() / t.elapsed().as_secs_f64();
        println!(
            "rest.{what}: {n} panes, {} in view: cpu {:.2} %, {frames} frames, {wakes} wakes in {secs} s, {:.1} MiB",
            d.app.panes.len(),
            used * 100.0,
            crate::perfbench::footprint_mib()
        );
    };
    at_rest(&mut d, "quiet");
    let busy = serde_json::json!({ "target": "p1", "data": "sleep 1000\r" });
    d.app.net.call(LOCAL, "pane.input", busy);
    d.rest(1500);
    at_rest(&mut d, "a program runs");
    d.app.on_window_event(WindowEvent::Occluded(true));
    at_rest(&mut d, "a program runs, hidden");
}

#[test]
fn what_is_typed_into_the_window_is_followed_by_one_frame() {
    let Some(mut d) = Drive::new("lb-drive-next", (700, 420), "") else {
        return;
    };
    d.key("cmd+p");
    d.until("the palette", |a| a.state.overlays.palette);
    d.app.frame();
    assert!(!d.app.needs_redraw, "a list at rest draws nothing");
    // A surface can change after it was drawn, by a key or a click that it handles last.
    d.app.ui_in.text.push('x');
    d.app.frame();
    assert!(d.app.needs_redraw, "the next frame shows what the key did");
    d.app.frame();
    assert!(!d.app.needs_redraw, "and it was the last one");
}

/// A command that fails in front of somebody has said so itself. One that fails where nobody looks is
/// news until somebody has looked.
#[test]
fn a_failure_is_news_once() {
    let Some(mut d) = Drive::new("fail", SIZE, EN) else {
        return;
    };
    /// How many panes need the user, and the signs of the tabs.
    fn signs(a: &App) -> (usize, Vec<StatusState>) {
        let sv = &a.state.servers[LOCAL];
        let tabs = sv.sessions.iter().flat_map(|s| &s.tabs);
        let signs = tabs.map(|t| data::tab_state(t, sv)).collect();
        (data::needs_you_count(&a.state), signs)
    }
    use StatusState::{Failed, Idle, Working};
    d.key("cmd+b");
    let first = d.focus();
    // In view: no sign of anything, not even for the moment that it takes.
    for (cmd, code) in [("false", 1), ("(exit 42)", 42), ("grep word nowhere", 2)] {
        d.typed(cmd);
        let (id, exit) = (first.pane.clone(), format!("exit {code}"));
        let start = Instant::now();
        d.typed("\n");
        d.until(cmd, move |a| {
            let now = signs(a);
            // Only a machine that stands still for so long shows it as work.
            let slow = start.elapsed() >= crate::model::SETTLE;
            let quiet = now == (0, vec![Idle]) || slow && now == (0, vec![Working]);
            assert!(quiet, "{cmd}: {now:?}");
            a.state.servers[LOCAL].panes[&id].status.reason.as_deref() == Some(exit.as_str())
        });
        d.rest(50);
        assert_eq!(signs(&d.app), (0, vec![Idle]), "{cmd}");
        assert!(d.app.state.activity.is_empty(), "{cmd}");
    }
    // Neither is a command that you stop yourself.
    d.typed("sleep 30\n");
    d.until("the sleep", |a| signs(a) == (0, vec![Working]));
    d.key("ctrl+c");
    d.until("the prompt", |a| {
        let p = &a.state.servers[LOCAL].panes[&first.pane];
        p.status.reason.as_deref() == Some("exit 130")
    });
    d.rest(50);
    assert_eq!(signs(&d.app), (0, vec![Idle]));
    assert!(d.app.state.activity.is_empty());
    d.shot("fail-1-in-view");
    // It fails when this file is there, however long the way to the other tab takes.
    let gate = d.app.home.join("user/fail");
    let second = d.new_tab();
    d.typed("until test -e ~/fail; do sleep 0.05; done; false\n");
    d.key("cmd+1");
    d.until("the work", |a| signs(a) == (0, vec![Idle, Working]));
    std::fs::write(gate, "").unwrap();
    d.until("the failure", |a| signs(a) == (1, vec![Idle, Failed]));
    d.shot("fail-2-elsewhere");
    d.key("cmd+j");
    d.shot("fail-3-activity");
    // Enter goes there, and with that it is over.
    d.key("enter");
    d.until("the other tab", |a| signs(a) == (0, vec![Idle, Idle]));
    assert_eq!(d.focus(), second);
    d.shot("fail-4-seen");
}
