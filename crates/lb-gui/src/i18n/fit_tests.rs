//! Korean labels must fit the chrome: no chrome string may be cut with an ellipsis on any
//! surface at the default window size. Drawn offscreen with the recording painter (Hangul is
//! two cells wide there, as in the real UI font). With `LB_PNG_DIR` set, the same surfaces
//! are also rendered to PNGs with the real system fonts for a visual check.

use super::*;
use crate::chrome::Chrome;
use crate::chrome::surfaces::{self, Surface};
use crate::chrome::testing::Recorder;
use crate::ui::Rect;

const W: f32 = 960.0;
const H: f32 = 620.0;

/// Every chrome string of `l`, for spotting a cut one.
fn chrome_strings(l: Locale) -> Vec<&'static str> {
    K::ALL.iter().map(|k| text(l, *k)).collect()
}

fn draw(s: &Surface) -> Recorder {
    let mut c = Chrome::default();
    (s.prepare)(&mut c);
    let l = c.layout(Rect::new(0.0, 0.0, W, H), &s.state);
    let mut p = Recorder::default();
    for i in &s.frames {
        p.clear();
        let _ = c.draw(&mut p, i, &s.state, &l);
    }
    p
}

fn cut_chrome_strings(l: Locale) -> Vec<String> {
    let prev = current();
    set(l);
    let all = chrome_strings(l);
    let mut bad = Vec::new();
    for s in surfaces::all() {
        let name = s.name;
        let p = draw(&s);
        for t in p.texts() {
            // Some labels end in an ellipsis themselves ("Layouts…").
            if let Some(head) = t.strip_suffix('…').filter(|_| !all.contains(&t)) {
                let head = head.trim_end();
                if let Some(full) = all.iter().find(|s| head.is_empty() || s.starts_with(head)) {
                    bad.push(format!("{name}: {t:?} (from {full:?})"));
                }
            }
        }
    }
    set(prev);
    bad
}

#[test]
fn korean_labels_fit_every_surface() {
    let bad = cut_chrome_strings(Locale::Ko);
    assert!(
        bad.is_empty(),
        "truncated Korean chrome strings:\n{}",
        bad.join("\n")
    );
}

#[test]
fn english_labels_fit_every_surface() {
    let bad = cut_chrome_strings(Locale::En);
    assert!(
        bad.is_empty(),
        "truncated English chrome strings:\n{}",
        bad.join("\n")
    );
}

#[test]
fn korean_surfaces_show_korean() {
    let prev = current();
    set(Locale::Ko);
    let want: &[(&str, &[K])] = &[
        (
            "palette",
            &[K::PalettePlaceholder, K::ActSplitRight, K::ActSplitDown],
        ),
        ("picker", &[K::PickerPlaceholder]),
        (
            "settings",
            &[
                K::Settings,
                K::SecAppearance,
                K::SecAi,
                K::OptFollowSystem,
                K::SetThemeLight,
                K::Language,
                K::LanguageAuto,
                K::ActReloadConfig,
            ],
        ),
        ("sidebar", &[K::NeedsYou, K::Working, K::Sessions]),
        ("activity", &[K::Activity, K::MarkAllRead]),
        ("paste", &[K::PasteBody, K::Cancel, K::Paste]),
        ("search", &[K::InvalidRegex]),
        ("find-all-new", &[K::ActFindAll, K::FindAllHint]),
        ("find-all-none", &[K::NoResults]),
        ("context", &[K::ActCopyContext, K::CtxLastOutput, K::CtxCwd]),
    ];
    let surf = surfaces::all();
    for (name, keys) in want {
        let p = draw(surf.iter().find(|s| s.name == *name).unwrap());
        for k in *keys {
            let s = t(*k);
            // Placeholders and inputs may be drawn in pieces (caret); headings whole.
            assert!(
                p.has_text(s),
                "{name}: {s:?} ({}) missing:\n{}",
                k.name(),
                p.dump()
            );
        }
    }
    let p = draw(surf.iter().find(|s| s.name == "settings").unwrap());
    assert!(
        p.has_text("한국어") && p.has_text("English"),
        "language chips"
    );
    set(prev);
}

#[test]
fn korean_previews() {
    let Ok(dir) = std::env::var("LB_PNG_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let prev = current();
    set(Locale::Ko);
    for s in surfaces::all() {
        let mut c = Chrome::default();
        (s.prepare)(&mut c);
        for (i, input) in s.frames.iter().enumerate() {
            let img = crate::chrome::png::render_with(&mut c, W, H, &s.state, input);
            if i + 1 == s.frames.len() {
                img.save(&dir.join(format!("ko-{}.png", s.name))).unwrap();
            }
        }
    }
    set(prev);
}

/// The same in Korean: key names, product names and the language list.
const NAMES: &[&str] = &[
    "Alt", "Ctrl", "Emacs", "Enter", "Esc", "English", "Shift", "Super", "URL", "UUID",
];

/// What the test scenes put in on purpose (names, commands, code): the words of the string
/// literals in the files that build them.
fn fixture_words() -> std::collections::HashSet<String> {
    let mut words = std::collections::HashSet::new();
    for src in [
        include_str!("../chrome/testing.rs"),
        include_str!("../chrome/surfaces.rs"),
        include_str!("../goldens/scenes.rs"),
    ] {
        let mut lit: Option<String> = None;
        let mut it = src.chars();
        while let Some(c) = it.next() {
            match (&mut lit, c) {
                (Some(s), '\\') => s.push(match it.next() {
                    Some('"') => '"',
                    _ => ' ',
                }),
                (Some(s), '"') => {
                    words.extend(words_of(s).map(str::to_owned));
                    lit = None;
                }
                (Some(s), c) => s.push(c),
                (None, '"') => lit = Some(String::new()),
                (None, _) => {}
            }
        }
    }
    words
}

/// Runs of three or more ASCII letters.
fn words_of(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| w.len() >= 3)
}

/// Every text that a window shows in Korean is Korean: whatever reads the same in English is a
/// name, an action, something a scene put there, or a string the Korean table keeps on purpose.
/// A label written straight into the code instead of the tables fails here.
#[test]
fn no_surface_shows_an_untranslated_string() {
    let prev = current();
    let shown = |l: Locale| -> Vec<(String, Vec<String>)> {
        set(l);
        let mut v: Vec<_> = surfaces::all()
            .iter()
            .map(|s| {
                let texts = draw(s).texts().into_iter().map(str::to_owned).collect();
                (s.name.to_owned(), texts)
            })
            .collect();
        // The "ui-" scenes are the surfaces above, with the words of their own language.
        let scenes = crate::goldens::scenes::all();
        let scenes = scenes.into_iter().filter(|s| !s.name.starts_with("ui-"));
        v.extend(scenes.map(|mut sc| {
            sc.locale = l;
            (sc.name.clone(), crate::goldens::texts(&mut sc))
        }));
        v
    };
    let en = shown(Locale::En);
    let ko = shown(Locale::Ko);
    set(prev);
    let same: Vec<&str> = K::ALL
        .iter()
        .map(|k| text(Locale::Ko, *k))
        .filter(|s| !s.chars().any(is_hangul))
        .collect();
    let mut data = fixture_words();
    for t in crate::theme::builtin() {
        data.extend(words_of(&t.name).map(str::to_owned));
    }
    let known = |t: &str| {
        // A text cut to fit ends in part of a word.
        let end = t.strip_suffix('…').unwrap_or(t);
        same.contains(&t)
            || lb_config::is_builtin(t)
            || words_of(t).all(|w| {
                data.contains(w)
                    || NAMES.contains(&w)
                    || (end.ends_with(w) && data.iter().any(|d| d.starts_with(w)))
            })
    };
    let mut bad = std::collections::BTreeSet::new();
    for ((name, en), (_, ko)) in en.iter().zip(&ko) {
        for t in ko.iter().filter(|t| en.contains(t) && !known(t)) {
            bad.insert(format!("{name}: {t:?}"));
        }
    }
    let list: Vec<_> = bad.into_iter().collect();
    assert!(
        list.is_empty(),
        "not translated (data of a new scene belongs in a string literal of its file):\n{}",
        list.join("\n")
    );
}

fn is_hangul(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c)
}
