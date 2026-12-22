use super::*;
use crate::chrome::testing::{Recorder, fixture};
use crate::chrome::text::Measurer;
use crate::model::AppState;
use crate::theme::Resolved;
use crate::ui::Mods;

const WIN: Rect = Rect::new(0.0, 0.0, 1000.0, 700.0);

fn frame(
    v: &mut SettingsView,
    st: &AppState,
    input: &Input,
    opened: bool,
) -> (Recorder, Vec<Intent>) {
    let mut rec = Recorder::default();
    let t = Resolved::default();
    let mut m = Measurer::default();
    let mut out = Vec::new();
    let mut cx = Ctx {
        p: &mut rec,
        m: &mut m,
        input,
        state: st,
        t: &t,
        out: &mut out,
        keys: true,
        window: WIN,
        redraw_in: None,
    };
    v.draw(&mut cx, opened);
    assert_eq!(rec.clip_depth, 0, "unbalanced clips");
    (rec, out)
}

fn click_at(p: (f32, f32)) -> Input {
    Input {
        mouse: (p.0 + 2.0, p.1 + 4.0),
        clicked: true,
        down: true,
        ..Default::default()
    }
}

fn click_text(v: &mut SettingsView, st: &AppState, label: &str) -> Vec<Intent> {
    let (rec, _) = frame(v, st, &Input::default(), false);
    let pos = rec
        .text_pos(label)
        .unwrap_or_else(|| panic!("{label:?} not drawn:\n{}", rec.dump()));
    frame(v, st, &click_at(pos), false).1
}

fn typed(s: &str) -> Input {
    Input {
        text: s.into(),
        ..Default::default()
    }
}

fn keys(k: &[Key], mods: Mods) -> Input {
    Input {
        keys: k.to_vec(),
        mods,
        ..Default::default()
    }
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

#[test]
fn settings_draws_sections_and_themes() {
    let st = fixture();
    let mut v = SettingsView::default();
    let (rec, out) = frame(&mut v, &st, &Input::default(), true);
    assert!(out.is_empty(), "{out:?}");
    for s in [
        "Settings",
        "Theme",
        "Font size",
        "Servers",
        "Terminal font",
        "13",
        "Reload config",
    ] {
        assert!(rec.has_text(s), "missing {s}:\n{}", rec.dump());
    }
    for th in &st.themes {
        assert!(rec.has_text(&th.name), "{}", th.name);
    }
    assert_eq!(rec.count_shadows(), 1);
    // Exactly one check: the current theme.
    let checks = rec.icons().iter().filter(|i| **i == Icon::Check).count();
    assert_eq!(checks, 1);
}

#[test]
fn settings_click_theme_emits_set_theme() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let out = click_text(&mut v, &st, "Ladybird Day");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::SetTheme(n) if n == "Ladybird Day")),
        "{out:?}"
    );
}

#[test]
fn settings_empty_themes_fall_back_to_builtin() {
    let mut st = fixture();
    st.themes.clear();
    let mut v = SettingsView::default();
    let (rec, _) = frame(&mut v, &st, &Input::default(), true);
    assert!(rec.has_text("Ladybird Night") && rec.has_text("Ladybird Day"));
}

#[test]
fn settings_font_stepper() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let out = click_text(&mut v, &st, "+");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::SetFontSize(s) if *s == 14.0)),
        "{out:?}"
    );
    let out = click_text(&mut v, &st, "−");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::SetFontSize(s) if *s == 12.0)),
        "{out:?}"
    );
    let mut big = fixture();
    big.font_size = 32.0;
    let out = click_text(&mut v, &big, "+");
    assert!(
        !out.iter().any(|i| matches!(i, Intent::SetFontSize(_))),
        "{out:?}"
    );
    let mut frac = fixture();
    frac.font_size = 13.5;
    let (rec, _) = frame(&mut v, &frac, &Input::default(), false);
    assert!(rec.has_text("13.5"));
}

#[test]
fn settings_remove_only_for_remote() {
    let st = fixture();
    let mut v = SettingsView::default();
    let (rec, _) = frame(&mut v, &st, &Input::default(), true);
    let removes = rec.texts().iter().filter(|s| **s == "Remove").count();
    assert_eq!(removes, 1, "{}", rec.dump());
    assert!(rec.has_text("this Mac") && rec.has_text("build-box"));
    let out = click_text(&mut v, &st, "Remove");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::RemoveServer(id) if id == "build")),
        "{out:?}"
    );
}

#[test]
fn settings_add_server_flow_and_token_masked() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let secret = "s3cr3t-tok";
    let mut seen = Vec::new();
    // Click Name, type; Tab to URL, type; Tab to token, type; Enter.
    click_text(&mut v, &st, "Name");
    let steps = [
        typed("box"),
        keys(&[Key::Tab], Mods::default()),
        typed("ws://box:7711/ws"),
        keys(&[Key::Tab], Mods::default()),
        typed(secret),
        Input::default(),
    ];
    for s in &steps {
        let (rec, out) = frame(&mut v, &st, s, false);
        assert!(out.is_empty(), "{out:?}");
        seen.extend(rec.texts().iter().map(|s| s.to_string()));
        if s.text == secret {
            assert!(rec.has_text("••••••••••"), "{}", rec.dump());
        }
    }
    assert!(
        !seen.iter().any(|s| s.contains(secret)),
        "token leaked to painter"
    );
    let (rec, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
    assert!(!rec.has_text(secret));
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::AddServer { name, url, token, .. }
                if name == "box" && url == "ws://box:7711/ws" && token == secret)),
        "{out:?}"
    );
    // Fields cleared.
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(rec.has_text("Name") && rec.has_text("ws://host:7711/ws") && rec.has_text("Token"));
}

#[test]
fn settings_shift_tab_cycles_back_and_add_button() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let shift = Mods {
        shift: true,
        ..Default::default()
    };
    frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false); // Theme list
    frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // wraps to Token
    frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // URL
    frame(&mut v, &st, &typed("wss://x/ws"), false);
    frame(&mut v, &st, &keys(&[Key::Tab], shift), false); // Name
    frame(&mut v, &st, &typed("x"), false);
    let out = click_text(&mut v, &st, "Add");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::AddServer { name, url, token, .. }
                if name == "x" && url == "wss://x/ws" && token.is_empty())),
        "{out:?}"
    );
}

#[test]
fn wss_url_shows_fingerprint_field_and_validates_it() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(
        !rec.has_text(i18n::t(FP_PLACEHOLDER)),
        "hidden for an empty URL"
    );
    click_text(&mut v, &st, "Name");
    frame(&mut v, &st, &typed("box"), false);
    frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false);
    frame(&mut v, &st, &typed("wss://box:7711/ws"), false);
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(rec.has_text(i18n::t(FP_PLACEHOLDER)), "{}", rec.dump());
    // URL -> Token -> Fingerprint by keyboard.
    frame(
        &mut v,
        &st,
        &keys(&[Key::Tab, Key::Tab], Mods::default()),
        false,
    );
    assert_eq!(v.focus, Some(FP));
    frame(&mut v, &st, &typed("sha256:nope"), false);
    let (_, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
    assert!(out.is_empty(), "{out:?}");
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(rec.has_text(i18n::t(ERR_FP)), "{}", rec.dump());
    v.fp.clear();
    let hex = "AB".repeat(32);
    frame(&mut v, &st, &typed(&hex), false);
    let (_, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
    let want = format!("sha256:{}", "ab".repeat(32));
    assert!(
        out.iter().any(
            |i| matches!(i, Intent::AddServer { url, fingerprint: Some(f), .. }
                if url == "wss://box:7711/ws" && *f == want)
        ),
        "{out:?}"
    );
    // A ws:// URL never carries a fingerprint and skips the field.
    frame(&mut v, &st, &typed("b"), false);
    frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false);
    frame(&mut v, &st, &typed("ws://b/ws"), false);
    frame(
        &mut v,
        &st,
        &keys(&[Key::Tab, Key::Tab], Mods::default()),
        false,
    );
    assert_eq!(v.focus, Some(THEMES), "wraps past the hidden field");
}

#[test]
fn pin_mismatch_shows_inline_with_forget_hint() {
    let mut st = fixture();
    let msg = "TLS certificate of build:7711 does NOT match the pinned in /h/known_servers.json \
                   fingerprint.\n  expected: sha256:aa\n  presented: sha256:bb\nSomeone may be \
                   intercepting this connection.\nCheck the fingerprint on the server, then if the \
                   change is expected run: lb known forget build:7711";
    assert_eq!(pin_mismatch(msg), Some("build:7711"));
    assert_eq!(pin_mismatch("connect timed out"), None);
    let id = st.servers.keys().find(|k| *k != "local").cloned();
    let id = id.unwrap_or_else(|| {
        let mut s = st.servers["local"].clone();
        s.id = "r1".into();
        s.name = "build".into();
        st.servers.insert("r1".into(), s);
        "r1".into()
    });
    st.servers.get_mut(&id).unwrap().conn = Conn::Offline(msg.into());
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(
        rec.has_text("Certificate does not match the pinned fingerprint"),
        "{}",
        rec.dump()
    );
    assert!(rec.has_text("If the change is expected, run: lb known forget build:7711"));
}

#[test]
fn settings_invalid_url_shows_error() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    click_text(&mut v, &st, "Name");
    frame(&mut v, &st, &typed("box"), false);
    frame(&mut v, &st, &keys(&[Key::Tab], Mods::default()), false);
    frame(&mut v, &st, &typed("http://box"), false);
    let (_, out) = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false);
    assert!(out.is_empty(), "{out:?}");
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(rec.has_text(i18n::t(ERR_SCHEME)), "{}", rec.dump());
    // Empty form: required error.
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let out = click_text(&mut v, &st, "Add");
    assert!(out.is_empty(), "{out:?}");
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    assert!(rec.has_text(i18n::t(ERR_REQUIRED)));
    // Reopening resets the form and error.
    let (rec, _) = frame(&mut v, &st, &Input::default(), true);
    assert!(!rec.has_text(i18n::t(ERR_REQUIRED)));
}

#[test]
fn settings_reload_calls_focused_server() {
    let mut st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    // The footer sits below the fold of a 700 px window: scroll the body to the end.
    let wheel = Input {
        mouse: (500.0, 300.0),
        scroll: -400.0,
        ..Default::default()
    };
    frame(&mut v, &st, &wheel, false);
    let out = click_text(&mut v, &st, "Reload config");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Call { server, method, .. }
                if server == "local" && method == "config.reload")),
        "{out:?}"
    );
    st.focus = None;
    let out = click_text(&mut v, &st, "Reload config");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Call { server, .. } if server == "build")),
        "first server by id: {out:?}"
    );
}

#[test]
fn settings_escape_and_outside_click_close() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let (_, out) = frame(&mut v, &st, &keys(&[Key::Escape], Mods::default()), false);
    assert!(closes(&out), "{out:?}");
    let (_, out) = frame(&mut v, &st, &click_at((2.0, 2.0)), false);
    assert!(closes(&out), "{out:?}");
    // A click inside the panel on nothing does not close.
    let (rec, _) = frame(&mut v, &st, &Input::default(), false);
    let p = rec.text_pos("Settings").unwrap_or_default();
    let (_, out) = frame(&mut v, &st, &click_at((p.0 + 200.0, p.1)), false);
    assert!(!closes(&out), "{out:?}");
    let out = {
        let (rec, _) = frame(&mut v, &st, &Input::default(), false);
        let _ = rec;
        let pr = panel_rect(
            WIN,
            body_h(st.themes.len(), server_rows_h(&st), false, false, false),
        );
        let close = Rect::new(pr.right() - PAD - HEADER_H, pr.y + PAD, HEADER_H, HEADER_H);
        frame(
            &mut v,
            &st,
            &click_at((close.x + 10.0, close.y + 8.0)),
            false,
        )
        .1
    };
    assert!(closes(&out), "close button: {out:?}");
}

#[test]
fn settings_panel_geometry_and_short_window() {
    let st = fixture();
    let pr = panel_rect(
        WIN,
        body_h(st.themes.len(), server_rows_h(&st), false, false, false),
    );
    assert_eq!(pr.w, SETTINGS_W);
    assert!(pr.y >= 64.0);
    let small = panel_rect(Rect::new(0.0, 0.0, 400.0, 300.0), 1000.0);
    assert_eq!(small.w, 352.0);
    assert!(small.h <= 300.0 - 96.0);
    // Scrolled body in a short window keeps clips balanced and hides off-view clicks.
    let mut rec = Recorder::default();
    let t = Resolved::default();
    let mut m = Measurer::default();
    let mut out = Vec::new();
    let input = Input {
        mouse: (200.0, 150.0),
        scroll: -72.0,
        ..Default::default()
    };
    let mut v = SettingsView::default();
    let mut cx = Ctx {
        p: &mut rec,
        m: &mut m,
        input: &input,
        state: &st,
        t: &t,
        out: &mut out,
        keys: true,
        window: Rect::new(0.0, 0.0, 400.0, 300.0),
        redraw_in: None,
    };
    v.draw(&mut cx, true);
    assert!(v.scroll > 0.0);
    assert_eq!(rec.clip_depth, 0);
}

fn config_sets(out: &[Intent]) -> Vec<(String, serde_json::Value)> {
    out.iter()
        .filter_map(|i| match i {
            Intent::Call { method, params, .. } if method == "config.set" => Some((
                params["key"].as_str().unwrap_or_default().to_string(),
                params["value"].clone(),
            )),
            _ => None,
        })
        .collect()
}

fn with_settings(v: serde_json::Value) -> AppState {
    let mut st = fixture();
    if let Some(c) = &mut st.config {
        c.settings = v;
    }
    st
}

#[test]
fn theme_click_applies_and_persists() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let out = click_text(&mut v, &st, "Ladybird Day");
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::SetTheme(n) if n == "Ladybird Day"))
    );
    assert_eq!(
        config_sets(&out),
        [("theme".to_string(), serde_json::json!("Ladybird Day"))]
    );
    // Persisted to the local server's settings.lua.
    assert!(
        out.iter()
            .any(|i| matches!(i, Intent::Call { server, .. } if server == "local"))
    );
}

#[test]
fn font_stepper_persists() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let out = click_text(&mut v, &st, "+");
    assert_eq!(
        config_sets(&out),
        [("font.size".to_string(), serde_json::json!(14.0))]
    );
}

#[test]
fn option_switches_flip_and_persist() {
    let st = with_settings(serde_json::json!({ "status_bar": true }));
    let mut v = SettingsView::default();
    let (rec, _) = frame(&mut v, &st, &Input::default(), true);
    for (label, ..) in OPTIONS {
        let label = i18n::t(label);
        assert!(rec.has_text(label), "{label}");
    }
    // Click the switch at the right end of the "Status bar" row.
    let (_, y) = rec.text_pos("Status bar").unwrap();
    let inner_right = panel_rect(WIN, 0.0).right() - PAD;
    let out = frame(&mut v, &st, &click_at((inner_right - 20.0, y)), false).1;
    assert_eq!(
        config_sets(&out),
        [("status_bar".to_string(), serde_json::json!(false))]
    );
}

#[test]
fn keyboard_reaches_every_control() {
    let st = fixture();
    let mut v = SettingsView::default();
    frame(&mut v, &st, &Input::default(), true);
    let tab = keys(&[Key::Tab], Mods::default());
    // Theme list: Down then Enter applies the next theme.
    frame(&mut v, &st, &tab, false);
    assert_eq!(v.focus, Some(THEMES));
    frame(&mut v, &st, &keys(&[Key::Down], Mods::default()), false);
    let out = frame(&mut v, &st, &keys(&[Key::Enter], Mods::default()), false).1;
    let applied = config_sets(&out);
    assert_eq!(applied.len(), 1, "{out:?}");
    assert_eq!(applied[0].0, "theme");
    assert_ne!(
        applied[0].1,
        serde_json::json!(st.theme.name),
        "moved off the current theme"
    );
    // Font stepper: Right = bigger.
    frame(&mut v, &st, &tab, false);
    let out = frame(&mut v, &st, &keys(&[Key::Right], Mods::default()), false).1;
    assert_eq!(
        config_sets(&out),
        [("font.size".to_string(), serde_json::json!(14.0))]
    );
    // Three switches: Space flips each.
    for (_, key, _) in OPTIONS {
        frame(&mut v, &st, &tab, false);
        let out = frame(&mut v, &st, &typed(" "), false).1;
        assert_eq!(
            config_sets(&out),
            [(key.to_string(), serde_json::json!(true))]
        );
    }
    // Language chips: Right picks the next language.
    frame(&mut v, &st, &tab, false);
    assert_eq!(v.focus, Some(LANG));
    let out = frame(&mut v, &st, &keys(&[Key::Right], Mods::default()), false).1;
    assert_eq!(
        config_sets(&out),
        [("locale".to_string(), serde_json::json!("en"))]
    );
    // Then the add-server fields, in order.
    frame(&mut v, &st, &tab, false);
    assert_eq!(v.focus, Some(NAME));
    // A focus ring is drawn for the focused switch.
    let mut v2 = SettingsView::default();
    frame(&mut v2, &st, &Input::default(), true);
    for _ in 0..3 {
        frame(&mut v2, &st, &tab, false);
    }
    let (rec, _) = frame(&mut v2, &st, &Input::default(), false);
    let t = Resolved::default();
    assert!(rec.ops.iter().any(
        |o| matches!(o, crate::chrome::testing::Op::Border(_, _, _, c) if *c == t.focus_ring)
    ));
}

#[test]
fn follow_appearance_marks_and_modifier_clicks() {
    let st = with_settings(serde_json::json!({
        "follow_system_appearance": true,
        "theme_light": "Ladybird Day",
        "theme_dark": "Ladybird Night",
    }));
    let mut v = SettingsView::default();
    let (rec, _) = frame(&mut v, &st, &Input::default(), true);
    assert!(
        rec.has_text("Light") && rec.has_text("Dark"),
        "{}",
        rec.dump()
    );
    assert!(rec.has_text("Shift-click"));
    let (x, y) = rec.text_pos("Ladybird Night").unwrap();
    let mut shift_click = click_at((x, y));
    shift_click.mods.shift = true;
    let out = frame(&mut v, &st, &shift_click, false).1;
    assert_eq!(
        config_sets(&out),
        [(
            "theme_light".to_string(),
            serde_json::json!("Ladybird Night")
        )]
    );
    assert!(!out.iter().any(|i| matches!(i, Intent::SetTheme(_))));
}
