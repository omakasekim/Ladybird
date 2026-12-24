//! The palette as one place to search: actions first, and by typing also sessions, tabs, panes,
//! layouts, hosts, themes and settings.

use super::{BUILTINS, HIDDEN};
use crate::chrome::Chrome;
use crate::chrome::testing::{Recorder, fixture, layouts};
use crate::i18n::{self, Locale};
use crate::model::{AppState, Intent, Overlay};
use crate::ui::{Input, Key, Rect};
use serde_json::json;

struct P {
    st: AppState,
    c: Chrome,
}

impl P {
    fn new() -> P {
        let mut st = fixture();
        st.overlays.palette = true;
        st.layouts = layouts();
        st.hosts = vec!["devbox".into(), "gpu-1".into()].into();
        let mut p = P {
            st,
            c: Chrome::default(),
        };
        p.frame(&Input::default());
        p
    }

    fn frame(&mut self, input: &Input) -> (Recorder, Vec<Intent>) {
        let l = self.c.layout(Rect::new(0.0, 0.0, 1000.0, 700.0), &self.st);
        let mut r = Recorder::default();
        let out = self.c.draw(&mut r, input, &self.st, &l);
        (r, out)
    }

    /// Titles found for `query`.
    fn find(&mut self, query: &str) -> Vec<String> {
        self.c.finder.field.clear();
        self.frame(&Input::default());
        self.frame(&Input {
            text: query.into(),
            ..Default::default()
        });
        self.c.finder.shown().map(str::to_owned).collect()
    }

    fn enter(&mut self) -> Vec<Intent> {
        self.frame(&Input {
            keys: vec![Key::Enter],
            ..Default::default()
        })
        .1
    }

    fn action(&mut self, query: &str) -> (String, serde_json::Value) {
        self.find(query);
        let out = self.enter();
        out.iter()
            .find_map(|i| match i {
                Intent::Action { name, args } => Some((name.clone(), args.clone())),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{query:?}: no action in {out:?}"))
    }
}

/// Nothing the config can bind is missing here. The hidden ones are the palette itself and
/// actions that need an argument the palette offers as rows (modes, tabs).
#[test]
fn every_action_is_in_the_palette() {
    let mut missing = Vec::new();
    for (name, _) in lb_config::BUILTIN_ACTIONS {
        let listed = BUILTINS.iter().any(|(n, _)| n == name);
        if !listed
            && !HIDDEN.contains(name)
            && *name != crate::chrome::ai::ACTION
            && *name != crate::chrome::fleet::ACTION
        {
            missing.push(*name);
        }
    }
    assert!(missing.is_empty(), "not in the palette: {missing:?}");
    for (name, title) in BUILTINS {
        assert!(lb_config::is_builtin(name), "{name} is not an action");
        assert_eq!(i18n::action(name), Some(*title), "{name}");
    }
}

#[test]
fn an_empty_query_lists_actions_only() {
    let mut p = P::new();
    let all = p.find("");
    assert!(all.iter().any(|t| t == "Split right"));
    for t in ["Open layout api", "New tab on devbox", "Font size", "notes"] {
        assert!(!all.iter().any(|x| x == t), "{t} without typing");
    }
}

#[test]
fn everything_is_found_by_typing() {
    let mut p = P::new();
    for (query, title) in [
        ("notes", "notes"),
        ("layout api", "Open layout api"),
        ("devbox", "New tab on devbox"),
        ("font size", "Font size"),
        ("font.size", "Font size"),
        ("undo close", "Undo close"),
        ("quit", "Quit Ladybird"),
    ] {
        let found = p.find(query);
        assert_eq!(found.first().map(String::as_str), Some(title), "{query:?}");
    }
    let (r, _) = p.frame(&Input::default());
    assert!(r.has_text("Quit Ladybird"));
    // Scattered letters in long details do not drag in unrelated rows.
    assert!(p.find("zqx").is_empty());
}

#[test]
fn chosen_rows_go_where_they_say() {
    let mut p = P::new();
    assert_eq!(
        p.action("open layout api"),
        ("layouts.open".into(), json!({ "name": "api" }))
    );
    assert_eq!(
        p.action("devbox"),
        ("domain.open".into(), json!({ "host": "devbox" }))
    );
    assert_eq!(
        p.action("font size"),
        ("settings.open".into(), json!({ "key": "font.size" }))
    );
    p.find("session notes");
    let out = p.enter();
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Focus(f) if f.server == "local")),
        "{out:?}"
    );
    assert!(out.iter().any(|i| matches!(
        i,
        Intent::SetOverlay {
            which: Overlay::Palette,
            open: false
        }
    )));
}

/// A theme picked here stays picked: it is saved like one picked in Settings.
#[test]
fn a_theme_is_kept() {
    let mut p = P::new();
    p.find("theme day");
    let out = p.enter();
    let name = out
        .iter()
        .find_map(|i| match i {
            Intent::SetTheme(n) => Some(n.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{out:?}"));
    let saved = |out: &[Intent], key: &str| {
        out.iter().any(|i| {
            matches!(i, Intent::Call { server, method, params }
                if server == "local" && method == "config.set"
                    && *params == json!({ "key": key, "value": name }))
        })
    };
    assert!(saved(&out, "theme"), "{out:?}");

    // Following the system, it replaces the theme of the current appearance.
    let shown = P::new().st.theme.name;
    for now in [shown.clone(), shown.to_lowercase()] {
        let mut p = P::new();
        if let Some(c) = &mut p.st.config {
            c.settings = json!({
                "follow_system_appearance": true, "theme_light": now, "theme_dark": "x",
            });
        }
        p.find("theme day");
        let out = p.enter();
        assert!(saved(&out, "theme_light"), "{now}: {out:?}");
    }
}

/// `palette.keys`, from the menu bar or a key: every action that has a key, and nothing else.
#[test]
fn the_shortcuts_open_as_a_list_of_their_own() {
    let mut p = P::new();
    p.st.overlays.palette = false;
    p.frame(&Input::default());
    p.c.finder.show_keys();
    p.st.overlays.palette = true;
    p.frame(&Input::default());
    let all: Vec<_> = p.c.finder.shown().collect();
    // The keys the sample state has.
    assert_eq!(all, ["Split right"]);
    assert!(p.find("review").is_empty());
    // The next time it is the palette again.
    p.st.overlays.palette = false;
    p.frame(&Input::default());
    p.st.overlays.palette = true;
    p.frame(&Input::default());
    assert!(p.c.finder.shown().count() > 9);
    // The same from its own row.
    p.find("keyboard shortcuts");
    p.enter();
    assert_eq!(p.c.finder.shown().collect::<Vec<_>>(), ["Split right"]);
}

/// Layouts and hosts are asked for when the palette opens and may come later.
#[test]
fn late_layouts_appear_without_moving_the_selection() {
    let mut p = P::new();
    let full = std::mem::take(&mut p.st.layouts);
    p.frame(&Input::default());
    assert!(p.find("open layout api").is_empty());
    p.st.layouts = full;
    p.frame(&Input::default());
    assert_eq!(
        p.c.finder.shown().next(),
        Some("Open layout api"),
        "found once loaded"
    );
    let (r, _) = p.frame(&Input::default());
    assert_eq!(r.measures, 0, "idle frames measure nothing");
}

#[test]
fn korean_finds_by_both_languages() {
    let prev = i18n::current();
    i18n::set(Locale::Ko);
    let mut p = P::new();
    for (query, title) in [
        ("글꼴 크기", "글꼴 크기"),
        ("font size", "글꼴 크기"),
        ("닫기 취소", "닫기 취소"),
        ("undo close", "닫기 취소"),
        ("api 레이아웃", "api 레이아웃 열기"),
    ] {
        let found = p.find(query);
        assert_eq!(found.first().map(String::as_str), Some(title), "{query:?}");
    }
    i18n::set(prev);
}

/// An agent is found by its name, whatever its title says, also alone in its tab.
#[test]
fn agents_and_panes_are_found_by_name() {
    let mut p = P::new();
    let sv = p.st.servers.get_mut("local").unwrap();
    let lone = sv.panes.get_mut("p5").unwrap();
    lone.agent = Some(lb_proto::model::Agent::Claude);
    lone.title = "Fix the login form".into();
    for q in ["claude", "클로드"] {
        let found = p.find(q);
        for t in ["claude", "Fix the login form", "Agents overview"] {
            assert!(found.iter().any(|x| x == t), "{q}: {t} not in {found:?}");
        }
    }
    let found = p.find("에이전트 codex");
    assert_eq!(
        found.first().map(String::as_str),
        Some("codex"),
        "{found:?}"
    );
    // The action comes before the panes that the word finds as well.
    let found = p.find("agent");
    let at = |t: &str| found.iter().position(|x| x == t);
    assert!(at("Agents overview") < at("codex"), "{found:?}");
}

#[test]
fn keys_are_found_and_listed() {
    let mut p = P::new();
    for q in ["keys", "shortcuts", "단축키"] {
        let found = p.find(q);
        assert_eq!(
            found.first().map(String::as_str),
            Some("Keyboard shortcuts"),
            "{q}"
        );
    }
    let out = p.enter();
    assert!(
        !out.iter().any(|i| matches!(i, Intent::SetOverlay { .. })),
        "{out:?}"
    );
    let (r, _) = p.frame(&Input::default());
    assert!(r.has_text("Split right"));
    let all: Vec<String> = p.c.finder.shown().map(str::to_owned).collect();
    let keymap = &p.st.config.as_ref().unwrap().keymap;
    assert!(!all.is_empty() && all.len() <= keymap.len(), "{all:?}");
    // It narrows by typing, and a row does what it says.
    assert_eq!(p.action("split right").0, "split.right");
    // The next time it is the whole palette again.
    p.st.overlays.palette = false;
    p.frame(&Input::default());
    p.st.overlays.palette = true;
    p.frame(&Input::default());
    assert!(p.c.finder.shown().count() > all.len());
}

#[test]
fn a_chord_finds_what_it_does() {
    let mut p = P::new();
    let keys = &p.st.config.as_ref().unwrap().keymap;
    let raw = keys
        .iter()
        .find(|b| b.action == "split.right")
        .unwrap()
        .keys
        .clone();
    assert_eq!(p.action(&raw).0, "split.right");
    let mut hint = String::new();
    crate::chrome::data::format_keys(&raw, &mut hint);
    assert_eq!(p.action(&hint.to_lowercase()).0, "split.right");
}
