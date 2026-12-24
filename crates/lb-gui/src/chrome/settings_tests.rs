use super::servers::Field;
use super::*;
use crate::chrome::testing::{Op, Recorder, fixture};
use crate::chrome::text::Measurer;
use crate::model::AppState;
use crate::theme::Resolved;
use crate::ui::Mods;
use lb_common::settings::OPTIONS;

const WIN: Rect = Rect::new(0.0, 0.0, 1000.0, 700.0);

/// The panel with everything that lives between frames.
struct Bench {
    v: SettingsView,
    m: Measurer,
    st: AppState,
    win: Rect,
    time: f64,
}

impl Bench {
    /// The fixture with the real default settings, `set` on top.
    fn new(set: Value) -> Bench {
        let mut st = fixture();
        let mut d = lb_config::default_settings();
        for (k, v) in set.as_object().into_iter().flatten() {
            d.insert(k.clone(), v.clone());
        }
        if let Some(c) = &mut st.config {
            c.settings = Value::Object(d);
        }
        let mut b = Bench {
            v: SettingsView::default(),
            m: Measurer::default(),
            st,
            win: WIN,
            time: 1.0,
        };
        b.frame(&Input::default(), true);
        b
    }

    fn frame(&mut self, input: &Input, opened: bool) -> (Recorder, Vec<Intent>) {
        let mut rec = Recorder::default();
        let t = Resolved::default();
        let mut out = Vec::new();
        self.time += 0.05;
        let mut input = input.clone();
        input.time = self.time;
        let mut cx = Ctx {
            p: &mut rec,
            m: &mut self.m,
            input: &input,
            state: &self.st,
            t: &t,
            out: &mut out,
            keys: true,
            window: self.win,
            redraw_in: None,
            tip: None,
        };
        self.v.draw(&mut cx, opened);
        assert_eq!(rec.clip_depth, 0, "unbalanced clips");
        (rec, out)
    }

    fn still(&mut self) -> Recorder {
        self.frame(&Input::default(), false).0
    }

    fn key(&mut self, k: Key) -> Vec<Intent> {
        self.keys(&[k], Mods::default())
    }

    fn keys(&mut self, k: &[Key], mods: Mods) -> Vec<Intent> {
        let input = Input {
            keys: k.to_vec(),
            mods,
            ..Default::default()
        };
        self.frame(&input, false).1
    }

    fn text(&mut self, s: &str) -> Vec<Intent> {
        let input = Input {
            text: s.into(),
            ..Default::default()
        };
        self.frame(&input, false).1
    }

    fn click(&mut self, p: (f32, f32)) -> Vec<Intent> {
        let input = Input {
            mouse: p,
            clicked: true,
            down: true,
            ..Default::default()
        };
        self.frame(&input, false).1
    }

    fn click_text(&mut self, label: &str) -> Vec<Intent> {
        let rec = self.still();
        let (x, y) = rec
            .text_pos(label)
            .unwrap_or_else(|| panic!("{label:?} not drawn:\n{}", rec.dump()));
        self.click((x + 2.0, y + 4.0))
    }

    fn stop(&self, s: Stop) -> Rect {
        self.v
            .stops
            .iter()
            .find(|(x, _)| *x == s)
            .unwrap_or_else(|| panic!("no {s:?} in {:?}", self.v.stops))
            .1
    }

    /// Opens the panel at an option, as the palette does.
    fn show(&mut self, key: &str) {
        self.v.show(key);
        self.still();
        self.still();
    }

    fn go(&mut self, s: Section) {
        self.v.section = s;
        self.v.focus = Some(Stop::Nav);
        self.still();
    }
}

fn mid(r: Rect) -> (f32, f32) {
    (r.x + r.w * 0.5, r.y + r.h * 0.5)
}

fn closes(out: &[Intent]) -> bool {
    out.iter().any(|i| {
        matches!(
            i,
            Intent::SetOverlay {
                which: Overlay::Settings,
                open: false
            }
        )
    })
}

/// (server, key, value) of every `config.set`.
fn sets(out: &[Intent]) -> Vec<(String, Value)> {
    out.iter()
        .filter_map(|i| match i {
            Intent::Call {
                server,
                method,
                params,
            } if method == "config.set" => {
                assert_eq!(server, "local", "settings.lua of this machine");
                Some((
                    params["key"].as_str().unwrap_or_default().to_owned(),
                    params["value"].clone(),
                ))
            }
            _ => None,
        })
        .collect()
}

fn set1(key: &str, v: Value) -> Vec<(String, Value)> {
    vec![(key.to_owned(), v)]
}

#[test]
fn sections_and_their_options_are_drawn_with_an_explanation() {
    let mut b = Bench::new(Value::Null);
    let rec = b.still();
    assert_eq!(rec.count_shadows(), 1);
    for s in Section::ALL {
        assert!(rec.has_text(i18n::t(s.title())), "{s:?}");
    }
    b.win = Rect::new(0.0, 0.0, 1000.0, 5000.0);
    for s in Section::ALL {
        b.go(s);
        // Tall enough to draw all of a section at once.
        let rows: Vec<_> = b.v.rows(&b.st);
        for r in rows {
            b.show(r.key);
            let rec = b.still();
            assert!(rec.has_text(i18n::t(r.label)), "{}", r.key);
            let first = i18n::t(r.hint).split(' ').next().unwrap_or_default();
            assert!(rec.has_text(first), "{}: {first:?}", r.key);
        }
    }
}

#[test]
fn every_option_can_be_reached_and_shows_its_value() {
    // With everything on, each option of the schema is a stop of its section.
    let mut b = Bench::new(json!({ "follow_system_appearance": true }));
    for o in OPTIONS {
        if !rows::supported(o.key) {
            continue;
        }
        b.show(o.key);
        let on = matches!(b.v.focus,
            Some(Stop::Opt(k) | Stop::Entry(k, _)) if k == o.key);
        assert!(on, "{}: {:?}", o.key, b.v.focus);
        // The palette's jump scrolled it into view.
        let r = b.v.placed.iter().find(|(k, _)| *k == o.key).unwrap().1;
        assert!(
            r.y < b.v.view.bottom() && r.bottom() > b.v.view.y,
            "{} at {r:?} in {:?}",
            o.key,
            b.v.view
        );
    }
}

#[test]
fn a_switch_flips_shows_at_once_and_is_saved() {
    let mut b = Bench::new(json!({ "status_bar": true }));
    b.show("status_bar");
    let r = b.stop(Stop::Opt("status_bar"));
    let out = b.click(mid(r));
    assert_eq!(sets(&out), set1("status_bar", json!(false)));
    let o = settings::find("status_bar").unwrap();
    assert_eq!(b.v.value(&b.st, o), Some(json!(false)), "before the answer");
    // The keyboard does the same, from the shown value.
    let out = b.text(" ");
    assert_eq!(sets(&out), set1("status_bar", json!(true)));
    // No answer: the real value comes back.
    b.time += PENDING_S;
    b.still();
    assert!(b.v.pending.is_empty());
}

#[test]
fn a_refused_change_says_why_and_shows_the_real_value() {
    let mut b = Bench::new(json!({ "status_bar": true }));
    b.show("status_bar");
    b.text(" ");
    b.v.failed("status_bar", "disk full");
    let rec = b.still();
    assert!(rec.has_text("disk full"), "{}", rec.dump());
    let o = settings::find("status_bar").unwrap();
    assert_eq!(b.v.value(&b.st, o), Some(json!(true)));
}

#[test]
fn numbers_step_type_and_stay_in_range() {
    let mut b = Bench::new(Value::Null);
    b.show("font.size");
    let out = b.key(Key::Right);
    assert!(out.contains(&Intent::SetFontSize(14.0)), "{out:?}");
    assert_eq!(sets(&out), set1("font.size", json!(14.0)));
    // Fast steps add up without waiting for the server.
    let out = b.key(Key::Right);
    assert_eq!(sets(&out), set1("font.size", json!(15.0)));
    // Typing replaces the value.
    b.show("scrollback_lines");
    b.text("25000");
    let out = b.key(Key::Enter);
    assert_eq!(sets(&out), set1("scrollback_lines", json!(25000)));
    // Out of range: kept in the field, explained, not sent.
    b.text("99999999999");
    let out = b.key(Key::Enter);
    assert!(sets(&out).is_empty(), "{out:?}");
    let rec = b.still();
    let e = b.v.error.clone().unwrap().1;
    assert!(rec.has_text(e.split(' ').next().unwrap()), "{e}");
    // Esc drops it and the panel stays.
    let out = b.key(Key::Escape);
    assert!(!closes(&out));
    assert!(b.v.error.is_none() && b.v.typing.is_none());
}

#[test]
fn sizes_in_bytes_are_shown_in_megabytes() {
    let mut b = Bench::new(json!({ "paste_confirm_bytes": 5 << 20 }));
    b.show("paste_confirm_bytes");
    assert!(b.still().texts().contains(&"5"));
    b.text("2");
    let out = b.key(Key::Enter);
    assert_eq!(sets(&out), set1("paste_confirm_bytes", json!(2 << 20)));
}

#[test]
fn choices_move_with_arrows_and_clicks() {
    let mut b = Bench::new(json!({ "locale": "auto" }));
    b.show("locale");
    let out = b.key(Key::Right);
    assert_eq!(sets(&out), set1("locale", json!("en")));
    let out = b.click_text("한국어");
    assert_eq!(sets(&out), set1("locale", json!("ko")));
    // Picking what is already set does nothing.
    let out = b.click_text("한국어");
    assert!(sets(&out).is_empty(), "{out:?}");
}

#[test]
fn a_theme_is_previewed_then_kept_or_put_back() {
    let mut b = Bench::new(Value::Null);
    b.show("theme");
    b.key(Key::Enter);
    let rec = b.still();
    for t in &b.st.themes {
        assert!(rec.has_text(&t.name), "{}", t.name);
    }
    let out = b.key(Key::Down);
    let shown = match out.as_slice() {
        [Intent::PreviewTheme(Some(n)), ..] => n.clone(),
        o => panic!("{o:?}"),
    };
    assert_ne!(shown, b.st.theme.name);
    // Esc: the theme from before, nothing saved, the panel stays.
    let out = b.key(Key::Escape);
    assert!(out.contains(&Intent::PreviewTheme(None)) && !closes(&out));
    assert!(sets(&out).is_empty());
    // Enter keeps it.
    b.key(Key::Enter);
    b.key(Key::Down);
    let out = b.key(Key::Enter);
    assert!(out.contains(&Intent::SetTheme(shown.clone())), "{out:?}");
    assert_eq!(sets(&out), set1("theme", json!(shown)));
}

#[test]
fn themes_come_from_the_built_in_ones_until_the_server_answers() {
    let mut b = Bench::new(Value::Null);
    b.st.themes.clear();
    b.show("theme");
    b.key(Key::Enter);
    let rec = b.still();
    assert!(rec.has_text("Ladybird Night") && rec.has_text("Ladybird Day"));
}

#[test]
fn following_the_system_shows_the_light_and_dark_theme() {
    let mut b = Bench::new(json!({
        "follow_system_appearance": true,
        "theme_light": "Ladybird Day",
        "theme_dark": "Ladybird Night",
    }));
    let keys: Vec<_> = b.v.rows(&b.st).iter().map(|r| r.key).collect();
    assert!(keys.contains(&"theme_light") && !keys.contains(&"theme"));
    b.show("theme_light");
    b.key(Key::Enter);
    b.key(Key::Down);
    let out = b.key(Key::Enter);
    // Saved only: which of the two is on screen is the system's choice.
    assert_eq!(sets(&out)[0].0, "theme_light");
    assert!(!out.iter().any(|i| matches!(i, Intent::SetTheme(_))));
}

#[test]
fn leaving_the_system_s_appearance_keeps_the_colours() {
    let mut b = Bench::new(json!({ "follow_system_appearance": true }));
    let light = |t: &lb_proto::Theme| t.appearance == lb_proto::Appearance::Light;
    b.st.theme = crate::theme::builtin().into_iter().find(light).unwrap();
    let day = json!(b.st.theme.name);
    b.show("follow_system_appearance");
    let out = b.text(" ");
    // The theme first: no other one shows in between.
    let off = ("follow_system_appearance".to_owned(), json!(false));
    assert_eq!(sets(&out), [("theme".to_owned(), day), off]);
    // It is the one in the config already: nothing to save but the switch.
    let mut b = Bench::new(json!({ "follow_system_appearance": true }));
    b.show("follow_system_appearance");
    let out = b.text(" ");
    assert_eq!(sets(&out), set1("follow_system_appearance", json!(false)));
}

#[test]
fn fonts_are_suggested_and_checked() {
    let mut b = Bench::new(Value::Null);
    b.show("font.family");
    // Typing filters the installed fonts.
    b.keys(
        &[Key::Char('a')],
        Mods {
            cmd: true,
            ..Default::default()
        },
    );
    b.text("mon");
    let rec = b.still();
    assert!(rec.has_text("JetBrains Mono") && rec.has_text("Monaco"));
    assert!(!rec.has_text("Menlo"));
    b.key(Key::Down);
    let out = b.key(Key::Enter);
    assert_eq!(sets(&out), set1("font.family", json!("JetBrains Mono")));
    // A font that is not there is refused, in any case a known one is accepted.
    b.keys(
        &[Key::Char('a')],
        Mods {
            cmd: true,
            ..Default::default()
        },
    );
    b.text("Comic Mono");
    let out = b.key(Key::Enter);
    assert!(sets(&out).is_empty(), "{out:?}");
    assert!(b.v.error.as_ref().unwrap().1.contains("Comic Mono"));
    b.key(Key::Escape);
    b.keys(
        &[Key::Char('a')],
        Mods {
            cmd: true,
            ..Default::default()
        },
    );
    b.text("menlo");
    let out = b.key(Key::Enter);
    assert_eq!(sets(&out), set1("font.family", json!("Menlo")));
}

#[test]
fn commands_are_split_like_a_shell_does() {
    let mut b = Bench::new(Value::Null);
    b.show("shell");
    b.text("fish -C 'echo hi'");
    // Leaving the field saves it.
    let out = b.key(Key::Tab);
    assert_eq!(sets(&out), set1("shell", json!(["fish", "-C", "echo hi"])));
    b.show("shell");
    b.text(" 'open");
    b.key(Key::Enter);
    assert_eq!(b.v.error.as_ref().unwrap().1, i18n::t(K::ErrQuote));
}

#[test]
fn list_entries_are_added_checked_and_removed() {
    let mut b = Bench::new(json!({ "history": { "enabled": true, "exclude": ["^aws "] } }));
    b.show("history.exclude");
    assert!(b.still().has_text("^aws "));
    b.text("(");
    let out = b.key(Key::Enter);
    assert!(sets(&out).is_empty() && b.v.error.is_some(), "{out:?}");
    b.key(Key::Backspace);
    assert!(b.v.error.is_none(), "typing clears the error");
    b.text("^op ");
    let out = b.key(Key::Enter);
    assert_eq!(
        sets(&out),
        set1("history.exclude", json!(["^aws ", "^op"])),
        "trimmed"
    );
    let r = b.stop(Stop::Entry("history.exclude", 0));
    let out = b.click(mid(r));
    assert_eq!(sets(&out), set1("history.exclude", json!(["^op"])));
}

#[test]
fn patterns_have_a_name_a_regex_and_an_address() {
    let mut b = Bench::new(Value::Null);
    b.show("hint_patterns");
    b.text("ticket");
    b.key(Key::Tab);
    b.text(r"[A-Z]+-\d+");
    b.key(Key::Tab);
    b.text("https://tracker/{0}");
    let out = b.key(Key::Enter);
    let want = json!([{ "name": "ticket", "regex": r"[A-Z]+-\d+", "open": "https://tracker/{0}" }]);
    assert_eq!(sets(&out), set1("hint_patterns", want));
    // Without a name it is not added.
    b.key(Key::Tab);
    b.text("x+");
    let out = b.key(Key::Enter);
    assert!(sets(&out).is_empty() && b.v.error.is_some());
}

#[test]
fn flags_toggle_one_by_one_in_a_fixed_order() {
    let mut b = Bench::new(json!({ "hint_kinds": ["path"] }));
    b.show("hint_kinds");
    assert_eq!(b.v.focus, Some(Stop::Entry("hint_kinds", 0)));
    let out = b.text(" ");
    assert_eq!(sets(&out), set1("hint_kinds", json!(["url", "path"])));
    b.key(Key::Right);
    let out = b.text(" ");
    assert_eq!(sets(&out), set1("hint_kinds", json!(["url"])));
}

#[test]
fn reset_removes_an_option_from_settings_lua() {
    let mut b = Bench::new(json!({ "cursor_blink": true, "overrides": ["cursor_blink"] }));
    b.show("cursor_blink");
    let out = b.click_text(i18n::t(K::SetReset));
    assert_eq!(sets(&out), set1("cursor_blink", Value::Null));
    // Nothing to reset on an untouched option.
    b.show("cursor_smooth");
    assert!(!b.still().texts().contains(&i18n::t(K::SetReset)));
}

#[test]
fn search_finds_options_in_every_section() {
    let mut b = Bench::new(Value::Null);
    b.text("scrollback");
    let rec = b.still();
    assert!(rec.has_text(i18n::t(K::SetScrollback)), "{}", rec.dump());
    assert!(rec.has_text(i18n::t(K::SecTerminal)));
    // Enter goes to the first hit.
    b.key(Key::Enter);
    assert_eq!(b.v.focus, Some(Stop::Opt("scrollback_lines")));
    // Esc: clear the search, then close.
    let out = b.key(Key::Escape);
    assert!(!closes(&out) && b.v.query.text.is_empty());
    let out = b.key(Key::Escape);
    assert!(closes(&out));
    // Nothing found says so. A key name finds its option.
    let mut b = Bench::new(Value::Null);
    b.text("zzzz");
    assert!(b.still().has_text(i18n::t(K::SetNoMatch)));
    b.v.query.set("copy_on_select");
    assert!(b.still().has_text(i18n::t(K::SetCopySelect)));
}

#[test]
fn hidden_options_open_through_the_search() {
    // History is off: its details are not in the section, but the palette can still ask.
    let mut b = Bench::new(json!({ "history": { "enabled": false } }));
    b.go(Section::History);
    let keys: Vec<_> = b.v.rows(&b.st).iter().map(|r| r.key).collect();
    assert_eq!(keys, ["history.enabled"]);
    b.show("history.max_mb");
    assert!(!b.v.query.text.is_empty());
    assert_eq!(b.v.focus, Some(Stop::Opt("history.max_mb")));
}

#[test]
fn tab_reaches_every_control_both_ways_with_a_ring() {
    let mut b = Bench::new(Value::Null);
    b.go(Section::Terminal);
    let mut seen = Vec::new();
    loop {
        b.key(Key::Tab);
        let f = b.v.focus.unwrap();
        if seen.contains(&f) {
            break;
        }
        seen.push(f);
        // On screen after the frame that follows.
        b.still();
        b.still();
        if let Stop::Opt(_) = f {
            let r = b.stop(f);
            let v = b.v.view;
            assert!(r.y >= v.y && r.bottom() <= v.bottom(), "{f:?} {r:?} {v:?}");
        }
    }
    let rows = b.v.rows(&b.st);
    for r in &rows {
        assert!(seen.contains(&Stop::Opt(r.key)), "{}", r.key);
    }
    for s in [Stop::Search, Stop::Nav, Stop::EditFile, Stop::Reload] {
        assert!(seen.contains(&s), "{s:?}");
    }
    let shift = Mods {
        shift: true,
        ..Default::default()
    };
    let at = b.v.focus;
    b.key(Key::Tab);
    b.keys(&[Key::Tab], shift);
    assert_eq!(b.v.focus, at);
    let t = Resolved::default();
    let rec = b.still();
    let ring = |r: &Recorder| {
        r.ops
            .iter()
            .any(|o| matches!(o, Op::Border(_, _, w, c) if *w == FOCUS_W && *c == t.focus_ring))
    };
    assert!(ring(&rec), "{}", rec.dump());
    // The ring belongs to the keyboard: a click on a switch draws none.
    b.show("cursor_blink");
    let r = b.stop(Stop::Opt("cursor_blink"));
    b.click(mid(r));
    assert!(!ring(&b.still()));
}

#[test]
fn arrows_change_the_section_from_the_list() {
    let mut b = Bench::new(Value::Null);
    b.key(Key::Tab);
    assert_eq!(b.v.focus, Some(Stop::Nav));
    b.key(Key::Down);
    assert_eq!(b.v.section, Section::Text);
    b.key(Key::Right);
    assert_eq!(b.v.focus, Some(Stop::Opt("font.family")));
}

#[test]
fn a_broken_config_is_said_on_top_with_the_file() {
    for (err, file) in [
        ("init.lua:3: unexpected symbol", "init.lua"),
        ("settings.lua:1: unexpected symbol", "settings.lua"),
    ] {
        let mut b = Bench::new(json!({ "config_error": err }));
        let rec = b.still();
        assert!(rec.has_text(i18n::t(K::ConfigError)));
        assert!(rec.has_text("unexpected symbol"), "{}", rec.dump());
        let out = b.click_text(i18n::t(K::SetOpenFile));
        assert!(
            out.contains(&Intent::Action {
                name: "config.edit".into(),
                args: json!({ "file": file }),
            }),
            "{out:?}"
        );
    }
    let mut b = Bench::new(json!({ "warnings": ["unknown setting colour"] }));
    assert!(b.still().has_text("unknown setting colour"));
}

#[test]
fn without_a_server_nothing_can_be_saved_and_the_panel_says_so() {
    let mut b = Bench::new(Value::Null);
    let sv = b.st.servers.get_mut("local").unwrap();
    sv.conn = Conn::Offline("gone".into());
    let first = i18n::t(K::SetOffline).split(' ').next().unwrap();
    assert!(b.still().has_text(first));
    b.st.servers.clear();
    b.st.focus = None;
    b.show("status_bar");
    let out = b.text(" ");
    assert!(sets(&out).is_empty());
    assert!(b.v.error.is_some());
}

#[test]
fn closes_from_outside_the_button_and_escape_only() {
    let mut b = Bench::new(Value::Null);
    let pr = panel_rect(WIN);
    assert!(!closes(&b.click((pr.x + 40.0, pr.bottom() - 90.0))));
    assert!(closes(&b.click((2.0, 2.0))));
    assert!(closes(&b.click((pr.right() - 28.0, pr.y + 28.0))));
    assert!(closes(&b.key(Key::Escape)));
}

#[test]
fn the_panel_fits_small_windows() {
    let pr = panel_rect(WIN);
    assert_eq!((pr.w, pr.h), (PANEL_W, PANEL_H));
    assert!(pr.y >= 64.0);
    for (w, h) in [(440.0, 300.0), (600.0, 420.0), (360.0, 240.0)] {
        let win = Rect::new(0.0, 0.0, w, h);
        let pr = panel_rect(win);
        assert!(pr.x >= 0.0 && pr.right() <= w && pr.bottom() <= h, "{pr:?}");
        let mut b = Bench::new(Value::Null);
        b.win = win;
        // Every section can be opened, scrolled and used there.
        for s in Section::ALL {
            b.go(s);
            let rec = b.still();
            for o in &rec.ops {
                if let Op::Text(x, _, t, size, ..) = o {
                    let end = x + crate::chrome::testing::text_w(t, *size);
                    assert!(
                        end <= pr.right() + 0.5,
                        "{s:?} {t:?} ends at {end} in {pr:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn scrolling_shows_there_is_more_and_stops_at_the_ends() {
    let mut b = Bench::new(Value::Null);
    b.go(Section::Terminal);
    let wheel = |d: f32| Input {
        mouse: mid(panel_rect(WIN)),
        scroll: d,
        ..Default::default()
    };
    b.frame(&wheel(-100_000.0), false);
    b.still();
    let max = b.v.body_h - b.v.view.h;
    assert!(max > 0.0 && (b.v.scroll - max).abs() < 1.0);
    b.frame(&wheel(100_000.0), false);
    assert_eq!(b.v.scroll, 0.0);
}

#[test]
fn an_idle_panel_measures_nothing() {
    let mut b = Bench::new(Value::Null);
    for s in Section::ALL {
        b.go(s);
        b.still();
        assert_eq!(b.still().measures, 0, "{s:?}");
    }
}

#[test]
fn editing_the_files_and_reloading() {
    let mut b = Bench::new(Value::Null);
    let out = b.click_text(i18n::t(K::ActReloadConfig));
    assert!(
        matches!(out.as_slice(), [Intent::Action { name, .. }, ..] if name == "config.reload"),
        "{out:?}"
    );
    let out = b.click_text(i18n::t(K::SetEditFile));
    assert!(matches!(out.as_slice(), [Intent::Action { name, .. }, ..] if name == "config.edit"));
}

// --- servers -----------------------------------------------------------------------------------

fn servers() -> Bench {
    let mut b = Bench::new(Value::Null);
    b.go(Section::Servers);
    b
}

#[test]
fn servers_show_their_state_and_ask_before_removal() {
    let mut b = servers();
    let rec = b.still();
    assert!(rec.has_text("this Mac") && rec.has_text("build-box"));
    assert!(rec.has_text("connection refused"), "{}", rec.dump());
    // Only the remote one can go.
    let removes =
        b.v.stops
            .iter()
            .filter(|(s, _)| matches!(s, Stop::Server(_)))
            .count();
    assert_eq!(removes, 1);
    let out = b.click_text(i18n::t(K::Remove));
    assert!(out.is_empty(), "asks first: {out:?}");
    // The safe answer has the keyboard.
    assert_eq!(b.v.focus, Some(Stop::RemoveNo));
    assert!(b.still().has_text("build-box"));
    b.key(Key::Enter);
    assert!(b.v.servers.removing.is_none());
    b.click_text(i18n::t(K::Remove));
    let out = b.click_text(i18n::t(K::Remove));
    assert_eq!(out, [Intent::RemoveServer("build".into())]);
}

#[test]
fn a_server_is_added_and_its_token_never_drawn() {
    let mut b = servers();
    let at = b.stop(Stop::Field(Field::Name));
    b.click(mid(at));
    b.text("box");
    b.key(Key::Tab);
    b.text("ws://box:7711/ws");
    b.key(Key::Tab);
    b.text("s3cret");
    let rec = b.still();
    assert!(!rec.has_text("s3cret") && rec.has_text("••••••"));
    let out = b.key(Key::Enter);
    assert_eq!(
        out,
        [Intent::AddServer {
            name: "box".into(),
            url: "ws://box:7711/ws".into(),
            token: "s3cret".into(),
            fingerprint: None,
        }]
    );
    assert!(!b.still().has_text("••••"), "the form is empty again");
}

#[test]
fn a_wrong_server_address_is_explained() {
    let mut b = servers();
    let at = b.stop(Stop::AddServer);
    assert!(b.click(mid(at)).is_empty());
    assert!(b.still().has_text(i18n::t(K::ErrRequired)));
    b.v.servers.set_text(Field::Name, "box");
    b.v.servers.set_text(Field::Url, "http://box");
    assert!(b.click(mid(at)).is_empty());
    assert!(b.still().has_text(i18n::t(K::ErrScheme)));
    // wss:// asks for the fingerprint, optional but checked.
    b.v.servers.set_text(Field::Url, "wss://box/ws");
    b.v.servers.set_text(Field::Fingerprint, "abc");
    b.still();
    let at = b.stop(Stop::AddServer);
    assert!(b.click(mid(at)).is_empty());
    assert!(b.still().has_text(i18n::t(K::ErrFingerprint)));
    let fp = "ab".repeat(32);
    b.v.servers.set_text(Field::Fingerprint, &fp);
    b.still();
    let at = b.stop(Stop::AddServer);
    let out = b.click(mid(at));
    assert!(
        matches!(
            out.as_slice(),
            [Intent::AddServer {
                fingerprint: Some(_),
                ..
            }]
        ),
        "{out:?}"
    );
}

#[test]
fn a_changed_certificate_names_the_command_that_forgets_it() {
    let msg = "certificate of box:7711 does NOT match the pinned one; if you changed it, \
               run: lb known forget box:7711 and connect again";
    assert_eq!(pin_mismatch(msg), Some("box:7711"));
    assert_eq!(pin_mismatch("connection refused"), None);
    let mut b = servers();
    b.st.servers.get_mut("build").unwrap().conn = Conn::Offline(msg.into());
    let rec = b.still();
    assert!(rec.has_text(i18n::t(K::PinMismatch)));
    assert!(rec.has_text("box:7711"), "{}", rec.dump());
}

#[test]
fn assistive_tech_asks_are_done_on_the_next_frame() {
    let mut b = Bench::new(Value::Null);
    b.v.ask(Ask::Text("scrollback_lines", "5000".into()));
    let (_, out) = b.frame(&Input::default(), false);
    assert_eq!(sets(&out), set1("scrollback_lines", json!(5000)));
    b.v.ask(Ask::Act(Act::Set("cursor_blink", json!(true))));
    let (_, out) = b.frame(&Input::default(), false);
    assert_eq!(sets(&out), set1("cursor_blink", json!(true)));
}

/// The search field begins where the labels do, and the cross ends where the controls do, in a wide
/// panel and in a narrow one.
#[test]
fn everything_stands_on_the_same_two_edges() {
    for (w, h) in [(1000.0, 700.0), (440.0, 420.0)] {
        let mut b = Bench::new(json!({}));
        b.win = Rect::new(0.0, 0.0, w, h);
        let rec = b.still();
        let search = b.stop(Stop::Search);
        let label = rec.text_pos("Follow system appearance").expect("a label");
        assert_eq!(search.x, label.0, "{w} wide");
        let control = b.stop(Stop::Opt("follow_system_appearance"));
        let cross = rec.ops.iter().find_map(|o| match o {
            Op::Icon(r, Icon::Close, _) => Some(*r),
            _ => None,
        });
        // The strokes of the cross end 3 px before the edge of its box.
        let cross = cross.expect("a cross").right() - 3.0;
        assert_eq!(cross, control.right(), "{w} wide");
    }
}
