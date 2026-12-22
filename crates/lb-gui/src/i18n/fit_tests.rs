//! Korean labels must fit the chrome: no chrome string may be cut with an ellipsis on any
//! surface at the default window size. Drawn offscreen with the recording painter (Hangul is
//! two cells wide there, as in the real UI font). With `LB_PNG_DIR` set, the same surfaces
//! are also rendered to PNGs with the real system fonts for a visual check.

use super::*;
use crate::chrome::Chrome;
use crate::chrome::testing::{Recorder, fixture};
use crate::model::{AppState, ContextPick, PasteConfirm, SearchView};
use crate::ui::{Input, Rect};

const W: f32 = 960.0;
const H: f32 = 620.0;

fn surfaces() -> Vec<(&'static str, AppState)> {
    let base = || {
        let mut st = fixture();
        if let Some(c) = &mut st.config {
            c.settings = serde_json::json!({
                "follow_system_appearance": true,
                "theme_light": "Ladybird Day",
                "theme_dark": "Ladybird Night",
                "locale": "ko",
                "status_bar": true,
            });
        }
        st
    };
    let mut v = Vec::new();
    v.push(("tabbar", base()));
    let mut st = base();
    st.sidebar_open = true;
    st.status_bar = true;
    v.push(("sidebar", st));
    let mut st = base();
    st.overlays.palette = true;
    v.push(("palette", st));
    let mut st = base();
    st.overlays.picker = true;
    v.push(("picker", st));
    let mut st = base();
    st.overlays.settings = true;
    v.push(("settings", st));
    let mut st = base();
    st.overlays.activity = true;
    v.push(("activity", st));
    let mut st = base();
    st.paste_confirm = Some(PasteConfirm {
        bytes: 6 << 20,
        preview: "cargo build --release".into(),
    });
    v.push(("paste", st));
    let mut st = base();
    st.search = Some(SearchView {
        error: Some("bad".into()),
        ..Default::default()
    });
    v.push(("search", st));
    let mut st = base();
    st.context = Some(ContextPick::Copy);
    v.push(("context", st));
    v
}

/// Every chrome string of `l`, for spotting a cut one.
fn chrome_strings(l: Locale) -> Vec<&'static str> {
    K::ALL.iter().map(|k| text(l, *k)).collect()
}

fn draw(st: &AppState) -> Recorder {
    let mut c = Chrome::default();
    let l = c.layout(Rect::new(0.0, 0.0, W, H), st);
    let mut p = Recorder::default();
    // Two frames: the first opens overlays and builds their lists.
    let _ = c.draw(&mut p, &Input::default(), st, &l);
    p.clear();
    p.ops.clear();
    let _ = c.draw(&mut p, &Input::default(), st, &l);
    p
}

fn cut_chrome_strings(l: Locale) -> Vec<String> {
    let prev = current();
    set(l);
    let all = chrome_strings(l);
    let mut bad = Vec::new();
    for (name, st) in surfaces() {
        let p = draw(&st);
        for t in p.texts() {
            if let Some(head) = t.strip_suffix('…') {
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
                K::Theme,
                K::ThemeClickHint,
                K::OptFollowSystem,
                K::OptLigatures,
                K::Language,
                K::LanguageAuto,
                K::Servers,
                K::ActReloadConfig,
            ],
        ),
        ("sidebar", &[K::NeedsYou, K::Working, K::Done, K::Sessions]),
        ("activity", &[K::Activity, K::MarkAllRead]),
        ("paste", &[K::PasteBody, K::Cancel, K::Paste]),
        ("search", &[K::InvalidRegex]),
        ("context", &[K::ActCopyContext, K::CtxLastOutput, K::CtxCwd]),
    ];
    let surf = surfaces();
    for (name, keys) in want {
        let st = &surf.iter().find(|(n, _)| n == name).unwrap().1;
        let p = draw(st);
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
    let settings = &surf.iter().find(|(n, _)| *n == "settings").unwrap().1;
    let p = draw(settings);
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
    for (name, st) in surfaces() {
        let mut c = Chrome::default();
        let input = Input::default();
        let _ = crate::chrome::png::render_with(&mut c, W, H, &st, &input);
        crate::chrome::png::render_with(&mut c, W, H, &st, &input)
            .save(&dir.join(format!("ko-{name}.png")))
            .unwrap();
    }
    set(prev);
}
