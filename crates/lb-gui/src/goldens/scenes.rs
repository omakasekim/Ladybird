//! The golden scenes: chrome, every overlay, complex text and images, in both themes and at
//! 1x/2x. One test renders them all (one GPU device at a time) and lists every mismatch.

use std::collections::HashMap;

use base64::Engine as _;
use lb_proto::model::{Node, SplitDir};

use super::{Mode, Scene};
use crate::chrome::Chrome;
use crate::chrome::testing::fixture;
use crate::model::{AiView, AppState, UiRequest};
use crate::ui::Rect;

const SIZE: (f32, f32) = (720.0, 440.0);

#[derive(Clone, Copy, PartialEq)]
enum Th {
    Dark,
    Light,
}

impl Th {
    fn tag(self) -> &'static str {
        match self {
            Th::Dark => "dark",
            Th::Light => "light",
        }
    }
}

fn base(th: Th, scale: f32) -> AppState {
    let mut st = fixture();
    st.theme = match th {
        Th::Dark => crate::theme::presets::night(),
        Th::Light => crate::theme::presets::day(),
    };
    st.scale = scale;
    st.font_size = 13.0;
    st
}

fn scene(name: &str, th: Th, scale: f32, st: AppState) -> Scene {
    let tag = if scale > 1.0 { "@2x" } else { "" };
    Scene {
        name: format!("{name}-{}{tag}", th.tag()),
        state: st,
        chrome: Chrome::default(),
        size: SIZE,
        feeds: HashMap::new(),
        mode: Mode::None,
        ligatures: false,
        crop: None,
        locale: crate::i18n::Locale::En,
    }
}

/// Focus tab `t1` of session `s1` with this layout and these panes.
fn set_layout(st: &mut AppState, layout: Node, focus: &str) {
    let sv = st.servers.get_mut("local").expect("fixture has local");
    let tab = &mut sv.sessions[0].tabs[0];
    tab.layout = layout;
    tab.active_pane = Some(focus.into());
    if let Some(f) = st.focus.as_mut() {
        f.pane = focus.into();
    }
}

fn leaf(p: &str) -> Node {
    Node::Pane { pane: p.into() }
}

fn split(dir: SplitDir, ratios: &[f32], children: Vec<Node>) -> Node {
    Node::Split {
        split: dir,
        ratios: ratios.to_vec(),
        children,
    }
}

/// A shell session with colours, a URL and a path (hint targets).
const SHELL: &str = concat!(
    "\x1b[1;32mme@mac\x1b[0m \x1b[1;34m~/code/ladybird\x1b[0m $ cargo test -p lb_term\r\n",
    "   \x1b[1;32mCompiling\x1b[0m lb_term v0.6.0\r\n",
    "    \x1b[1;32mFinished\x1b[0m test profile in 4.21s\r\n",
    "test grid::tests::reflow ... \x1b[32mok\x1b[0m\r\n",
    "test bidi::tests::mirror ... \x1b[31mFAILED\x1b[0m\r\n",
    "  --> crates/lb-term/src/bidi.rs:142:9\r\n",
    "docs: https://ladybird.dev/docs/bidi\r\n",
    "\x1b[7m reverse \x1b[0m \x1b[4munderline\x1b[0m \x1b[3mitalic\x1b[0m \x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m\r\n",
    "\x1b[1;32mme@mac\x1b[0m \x1b[1;34m~/code/ladybird\x1b[0m $ ",
);

/// Just a prompt (under the overlays).
const PROMPT: &str = "\x1b[1;32mme@mac\x1b[0m \x1b[1;34m~/code/ladybird\x1b[0m $ ";

const AGENT: &str = concat!(
    "\x1b[1m● claude\x1b[0m  waiting for approval\r\n\r\n",
    "Edit crates/lb-gui/src/chrome/tabbar.rs?\r\n",
    "\x1b[32m+    let w = (tw + 16.0).round();\x1b[0m\r\n",
    "\x1b[31m-    let w = tw + 16.0;\x1b[0m\r\n\r\n",
    " \x1b[7m 1 Yes \x1b[0m  2 No  3 Always\r\n",
);

const LOGS: &str = concat!(
    "\x1b[2m12:00:01\x1b[0m GET /health 200 0.2ms\r\n",
    "\x1b[2m12:00:02\x1b[0m GET /ws 101\r\n",
    "\x1b[2m12:00:05\x1b[0m \x1b[33mWARN\x1b[0m slow client p7\r\n",
    "\x1b[2m12:00:09\x1b[0m GET /app 200 1.1ms\r\n",
);

/// Right-to-left, mixed direction, ligature candidates, emoji, CJK, combining marks and box
/// drawing.
const TEXT: &str = concat!(
    "Arabic:  مرحبا بالعالم\r\n",
    "Hebrew:  שלום עולם\r\n",
    "Mixed:   file مرحبا.txt (123) end\r\n",
    "Ligs:    -> => != === <= >= :: </> www\r\n",
    "Emoji:   🐞 ✅ 🚀 👍🏽 ❤️ 🇰🇷\r\n",
    "CJK:     日本語 中文 한국어 テスト\r\n",
    "Marks:   é ñ ü ﬁ Å\r\n",
    "Box:     ┌──┬──┐ ╭──╮ ▁▂▃▅▇█ ⣿\r\n",
    "         └──┴──┘ ╰──╯ ░▒▓ ●○◆\r\n",
    "\x1b[38;2;255;120;80mtruecolor\x1b[0m \x1b[48;5;24m 256 bg \x1b[0m \x1b[9mstrike\x1b[0m\r\n",
);

/// Kitty graphics: an opaque gradient and a half-transparent disc.
fn images() -> Vec<u8> {
    let (w, h) = (96u32, 64u32);
    let mut grad = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            grad.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 160, 255]);
        }
    }
    let d = 64u32;
    let mut disc = Vec::with_capacity((d * d * 4) as usize);
    for y in 0..d {
        for x in 0..d {
            let (dx, dy) = (x as f32 - 31.5, y as f32 - 31.5);
            let inside = dx * dx + dy * dy <= 30.0 * 30.0;
            disc.extend_from_slice(&[230, 60, 60, if inside { 200 } else { 0 }]);
        }
    }
    let b64 = |v: &[u8]| base64::engine::general_purpose::STANDARD.encode(v);
    let mut out = b"Images:\r\n".to_vec();
    out.extend_from_slice(
        format!("\x1b_Ga=T,i=1,q=2,f=32,s={w},v={h};{}\x1b\\", b64(&grad)).as_bytes(),
    );
    out.extend_from_slice(b"\x1b[5A\x1b[16C");
    out.extend_from_slice(
        format!("\x1b_Ga=T,i=2,q=2,f=32,s={d},v={d};{}\x1b\\", b64(&disc)).as_bytes(),
    );
    out.extend_from_slice(b"\r\n\r\n\r\n\r\ntext after the images\r\n");
    out
}

/// Chrome: tab bar, sidebar, status bar, a three-pane split.
fn chrome(th: Th, scale: f32) -> Scene {
    let mut st = base(th, scale);
    st.sidebar_open = true;
    st.status_bar = true;
    set_layout(
        &mut st,
        split(
            SplitDir::Row,
            &[0.55, 0.45],
            vec![
                leaf("p1"),
                split(SplitDir::Column, &[0.5, 0.5], vec![leaf("p2"), leaf("p3")]),
            ],
        ),
        "p1",
    );
    let mut sc = scene("chrome", th, scale, st);
    sc.feeds.insert("p1".into(), SHELL.into());
    sc.feeds.insert("p2".into(), AGENT.into());
    sc.feeds.insert("p3".into(), LOGS.into());
    if scale > 1.0 {
        // The top-left corner at 2x: tab bar, sidebar and pane text (keeps the PNG small).
        sc.crop = Some(Rect::new(0.0, 0.0, 460.0, 240.0));
    }
    sc
}

fn single(name: &str, th: Th, scale: f32, feed: Vec<u8>) -> Scene {
    let mut st = base(th, scale);
    set_layout(&mut st, leaf("p1"), "p1");
    let mut sc = scene(name, th, scale, st);
    sc.feeds.insert("p1".into(), feed);
    sc
}

fn palette(th: Th) -> Scene {
    let mut sc = single("palette", th, 1.0, PROMPT.into());
    sc.state.overlays.palette = true;
    sc
}

fn review(th: Th) -> Scene {
    const DIFF: &str = "diff --git a/src/main.rs b/src/main.rs\n\
index 1111111..2222222 100644\n\
--- a/src/main.rs\n\
+++ b/src/main.rs\n\
@@ -1,6 +1,7 @@ fn main() {\n \
fn main() {\n\
-    println!(\"hi\");\n\
+    println!(\"hello\"); // greet\n\
+    let n = 42;\n     \
let args: Vec<String> = std::env::args().collect();\n     \
run(&args);\n \
}\n\
diff --git a/docs/old.md b/docs/new.md\n\
similarity index 100%\n\
rename from docs/old.md\n\
rename to docs/new.md\n\
diff --git a/logo.png b/logo.png\n\
new file mode 100644\n\
Binary files /dev/null and b/logo.png differ\n";
    let wt = |name: &str| {
        serde_json::json!({
            "name": name, "label": format!("{name}-agent"), "pane": "p1",
            "branch": format!("lb/{name}"), "path": format!("/repo/.ladybird/worktrees/{name}"),
            "repo": "/repo", "into": "main", "ahead": 2, "dirty": 0, "files": 3,
            "insertions": 3, "deletions": 1
        })
    };
    let list = serde_json::json!({ "worktrees": [wt("fix-a"), wt("fix-b")] }).to_string();
    let diff = serde_json::json!({
        "worktree": wt("fix-a"), "diff": DIFF, "truncated": false, "bytes": DIFF.len()
    })
    .to_string();
    let runner: crate::review::Runner = std::sync::Arc::new(move |args: &[String]| {
        if args.iter().any(|a| a == "--all") {
            Ok(list.clone())
        } else {
            Ok(diff.clone())
        }
    });
    let mut sc = single("review", th, 1.0, PROMPT.into());
    sc.state.overlays.review = true;
    sc.chrome.review.inline = true;
    sc.chrome
        .review
        .set_runner(runner, std::sync::Arc::new(|| {}));
    sc.chrome.review.open(Some("fix-a".into()));
    sc.chrome.review.poll();
    sc.chrome.review.poll();
    sc
}

fn runbook(th: Th) -> Scene {
    use lb_common::runbook::{self as rb, Sidecar, StepState};
    const SRC: &str = "# Deploy\n\n## Build\n```bash\ncargo build\n```\n\n## Test\n```sh\ncargo test\n```\n\n## Migrate\n```bash\n./migrate\n```\n\n## Ship\n```bash\n./ship\n```\n\n## Notes\n```bash {skip}\necho never\n```\n";
    let mut sc = single("runbook", th, 1.0, PROMPT.into());
    let Ok(book) = rb::parse(SRC) else {
        return sc;
    };
    // Paths that do not exist: the panel never finds a sidecar on disk.
    let run = crate::chrome::runbook::Run {
        server: "local".into(),
        label: "runbook".into(),
        file: "/nonexistent/lb-goldens/deploy.md".into(),
        home: "/nonexistent/lb-goldens/home".into(),
        started: 1_000.0,
    };
    let mut side = Sidecar::new(&run.file, "abc", &book, "pane", run.started + 1.0);
    side.steps[0].state = StepState::Ok;
    side.steps[0].duration_ms = Some(1_200);
    side.steps[1].state = StepState::Failed;
    side.steps[1].exit_code = Some(2);
    side.steps[1].duration_ms = Some(300);
    side.steps[2].state = StepState::Running;
    sc.chrome.runbook.open(run, &book);
    sc.chrome.runbook.apply(&side);
    sc
}

fn ai(th: Th) -> Scene {
    let mut sc = single("ai", th, 1.0, PROMPT.into());
    sc.state.ai = Some(AiView {
        generation: 1,
        pane: Some(("local".into(), "p1".into())),
        command: Some("cargo test -p lb_term".into()),
        text: "The test `bidi::tests::mirror` failed: the mirrored bracket is looked up \
               before the run is reordered, so `(` stays `(` in a right-to-left run.\n\n\
               Mirror after reordering, then run the one test again:"
            .into(),
        busy: false,
        error: None,
        suggested: Some("cargo test -p lb_term bidi::tests::mirror".into()),
        cancel: Default::default(),
    });
    sc
}

fn domains(th: Th) -> Scene {
    use crate::i18n::{self, K};
    let mut sc = single("domains", th, 1.0, PROMPT.into());
    sc.state.ui_request = Some(UiRequest {
        server: String::new(),
        request_id: "lb.domain.pick".into(),
        title: i18n::t(K::DmPick).to_owned(),
        items: Some(vec![
            "build-box · ws://build:7711/ws".into(),
            i18n::f(K::DmNewHost, &["devbox"]),
            i18n::f(K::DmPlain, &["devbox"]),
            i18n::t(K::DmOther).to_owned(),
        ]),
        placeholder: None,
    });
    sc
}

fn copy_mode(th: Th) -> Scene {
    let mut sc = single("copymode", th, 1.0, SHELL.into());
    // Up three rows and a visual selection of two words.
    sc.mode = Mode::Copy("kkk0vee");
    sc
}

fn hints(th: Th) -> Scene {
    let mut sc = single("hints", th, 1.0, SHELL.into());
    sc.mode = Mode::Hints;
    sc
}

fn text(th: Th, scale: f32) -> Scene {
    let mut sc = single("text", th, scale, TEXT.into());
    sc.ligatures = true;
    if scale > 1.0 {
        sc.crop = Some(Rect::new(0.0, 36.0, 460.0, 220.0));
    }
    sc
}

fn image(th: Th) -> Scene {
    single("images", th, 1.0, images())
}

fn settings(th: Th) -> Scene {
    let mut sc = single("settings", th, 1.0, PROMPT.into());
    sc.state.overlays.settings = true;
    sc
}

fn activity(th: Th) -> Scene {
    let mut sc = single("activity", th, 1.0, SHELL.into());
    sc.state.overlays.activity = true;
    sc
}

fn search(th: Th) -> Scene {
    let mut sc = single("search", th, 1.0, SHELL.into());
    sc.state.search = Some(crate::model::SearchView {
        total: 3,
        current: 1,
        ..Default::default()
    });
    sc
}

/// Korean UI strings (longer, CJK) in the palette and the review overlay.
fn korean(what: &str) -> Scene {
    let mut sc = match what {
        "review" => review(Th::Dark),
        _ => palette(Th::Dark),
    };
    sc.name = format!("{what}-ko");
    sc.locale = crate::i18n::Locale::Ko;
    sc
}

/// The same scene on a 2x (Retina) display.
fn at2x(mut sc: Scene) -> Scene {
    sc.state.scale = 2.0;
    sc.name.push_str("@2x");
    sc
}

/// A small window: many long tab titles, the AI overlay and the review overlay must still fit.
fn narrow(what: &str) -> Scene {
    let mut st = base(Th::Dark, 1.0);
    set_layout(&mut st, leaf("p1"), "p1");
    {
        let sv = st.servers.get_mut("local").expect("fixture has local");
        let tabs = &mut sv.sessions[0].tabs;
        tabs[1].title = "a very long tab title that cannot fit".into();
        tabs[2].title = "integration tests (nightly)".into();
        for i in 5..9 {
            tabs.push(crate::chrome::testing::tab(
                &format!("t{i}"),
                &format!("tab {i}"),
                &["p5"],
            ));
        }
    }
    let mut sc = match what {
        "ai" => ai(Th::Dark),
        "review" => review(Th::Dark),
        _ => single("x", Th::Dark, 1.0, SHELL.into()),
    };
    sc.chrome = match what {
        "review" => std::mem::take(&mut sc.chrome),
        _ => Chrome::default(),
    };
    let ai = sc.state.ai.take();
    let rv = sc.state.overlays.review;
    sc.state = st;
    sc.state.ai = ai;
    sc.state.overlays.review = rv;
    sc.state.status_bar = true;
    sc.name = format!("narrow-{what}");
    sc.size = (440.0, 300.0);
    sc
}

/// Agent awareness (v0.6): attention badges on the sidebar's pane rows and the accent mark on
/// background tabs that have one.
fn attention(th: Th) -> Scene {
    use lb_proto::model::{Attention, Need};
    let mut sc = chrome(th, 1.0);
    sc.name = format!("attention-{}", th.tag());
    let sv = sc
        .state
        .servers
        .get_mut("local")
        .expect("fixture has local");
    let mut set = |p: &str, a: Attention| {
        if let Some(pane) = sv.panes.get_mut(p) {
            pane.attention = a;
        }
    };
    set(
        "p2",
        Attention {
            need: Some(Need::Approval),
            since: 1,
            ..Default::default()
        },
    );
    set(
        "p3",
        Attention {
            bell: true,
            ..Default::default()
        },
    );
    set(
        "p4",
        Attention {
            finished: Some(1),
            ..Default::default()
        },
    );
    set(
        "p5",
        Attention {
            unread: true,
            ..Default::default()
        },
    );
    sc
}

/// The agents overview (`agents.overview`) over the attention state above.
fn agents(th: Th) -> Scene {
    let mut sc = attention(th);
    sc.name = format!("agents-{}", th.tag());
    sc.state.overlays.agents = true;
    sc.state.agent_lines.insert(
        ("local".into(), "p1".into()),
        "Edit crates/lb-gui/src/chrome/tabbar.rs?".into(),
    );
    sc.state.agent_lines.insert(
        ("local".into(), "p2".into()),
        "Allow `cargo test`? 1 Yes 2 No".into(),
    );
    sc
}

/// The SSH prompt overlay (v0.6): an unknown host key (dark) and a key passphrase (light).
fn ssh(th: Th) -> Scene {
    use crate::chrome::ssh_prompt::{Prompt, PromptKind};
    let mut sc = single("ssh", th, 1.0, PROMPT.into());
    sc.chrome.ssh.prompt = Some(match th {
        Th::Dark => Prompt {
            id: 1,
            kind: PromptKind::UnknownKey,
            title: "Unknown host key for devbox".into(),
            lines: vec![
                "ED25519 key fingerprint is".into(),
                "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU".into(),
                "It will be saved to ~/.ssh/known_hosts.".into(),
            ],
        },
        Th::Light => Prompt {
            id: 1,
            kind: PromptKind::Passphrase,
            title: "Passphrase for ~/.ssh/id_ed25519".into(),
            lines: vec!["Needed to connect to devbox.".into()],
        },
    });
    if th == Th::Light {
        sc.chrome.ssh.type_for_test("hunter2");
    }
    sc
}

/// The changed-host-key warning.
fn ssh_changed() -> Scene {
    use crate::chrome::ssh_prompt::{Prompt, PromptKind};
    let mut sc = single("ssh-changed", Th::Dark, 1.0, PROMPT.into());
    sc.name = "ssh-changed".into();
    sc.chrome.ssh.prompt = Some(Prompt {
        id: 1,
        kind: PromptKind::ChangedKey {
            confirm: "[devbox]:2222".into(),
        },
        title: "The host key for devbox has changed".into(),
        lines: vec![
            "Someone could be intercepting the connection, or the host was reinstalled.".into(),
            "New ED25519 key: SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU".into(),
            "Recorded in ~/.ssh/known_hosts line 12.".into(),
        ],
    });
    sc
}

pub fn all() -> Vec<Scene> {
    let mut v = Vec::new();
    for th in [Th::Dark, Th::Light] {
        v.push(chrome(th, 1.0));
        v.push(chrome(th, 2.0));
        v.push(text(th, 1.0));
        v.push(text(th, 2.0));
        v.push(palette(th));
        v.push(review(th));
        v.push(runbook(th));
        v.push(ai(th));
        v.push(domains(th));
        v.push(copy_mode(th));
        v.push(hints(th));
        v.push(image(th));
        v.push(settings(th));
        v.push(activity(th));
        v.push(search(th));
        v.push(attention(th));
        v.push(agents(th));
        v.push(ssh(th));
    }
    if std::env::var_os("LB_GOLDENS_EXTRA").is_some() {
        for sc in [
            review(Th::Dark),
            runbook(Th::Light),
            ai(Th::Dark),
            hints(Th::Dark),
            copy_mode(Th::Light),
            image(Th::Dark),
            settings(Th::Light),
            activity(Th::Dark),
            palette(Th::Light),
            domains(Th::Dark),
            search(Th::Dark),
        ] {
            v.push(at2x(sc));
        }
    }
    v.push(korean("palette"));
    v.push(korean("review"));
    v.push(narrow("chrome"));
    v.push(narrow("ai"));
    v.push(narrow("review"));
    v.push(ssh_changed());
    v
}

#[test]
fn goldens_match() {
    let fails = super::run(all());
    assert!(
        fails.is_empty(),
        "golden mismatches (LB_GOLDENS=update regenerates; actual/diff PNGs in .scratch/goldens/):\n{}",
        fails.join("\n")
    );
}

#[test]
fn rendering_is_deterministic() {
    // Same scene twice in one process: identical pixels (the goldens rely on it).
    let mut a = chrome(Th::Dark, 1.0);
    let mut b = chrome(Th::Dark, 1.0);
    let (Ok(x), Ok(y)) = (super::render(&mut a), super::render(&mut b)) else {
        println!("SKIP: no GPU adapter");
        return;
    };
    let (d, _) = super::compare(&x, &y).expect("same size");
    assert_eq!(d.pixels, 0, "{d:?}");
}

#[test]
fn compare_counts_pixels_over_the_tolerance() {
    let a = super::Image {
        w: 2,
        h: 1,
        rgb: vec![0, 0, 0, 100, 100, 100],
    };
    let b = super::Image {
        w: 2,
        h: 1,
        rgb: vec![0, 0, super::CHANNEL_TOL, 100, 100, 200],
    };
    let (d, _) = super::compare(&a, &b).expect("same size");
    assert_eq!((d.pixels, d.total, d.max_delta), (1, 2, 100));
    assert!(!d.ok());
    let c = super::Image {
        w: 1,
        h: 1,
        rgb: vec![0, 0, 0],
    };
    assert!(super::compare(&a, &c).is_none());
}

#[test]
fn quantized_goldens_stay_within_the_tolerance() {
    const { assert!(super::QUANT_ERR < super::CHANNEL_TOL) };
    let rgb: Vec<u8> = (0..=255).collect();
    let a = super::Image {
        w: 1,
        h: 256 / 3,
        rgb: rgb[..255].to_vec(),
    };
    let q = a.quantized();
    for (x, y) in a.rgb.iter().zip(&q.rgb) {
        assert!(x.abs_diff(*y) <= super::QUANT_ERR, "{x} -> {y}");
    }
    assert_eq!((q.rgb[0], q.rgb[254]), (0, 255));
    // Indexed PNG round trip.
    let dir = super::workspace_dir().join(".scratch/goldens");
    let path = dir.join(format!("roundtrip-{}.png", std::process::id()));
    q.save(&path).expect("save");
    let back = super::Image::load(&path).expect("load");
    let _ = std::fs::remove_file(&path);
    assert_eq!((back.w, back.h, back.rgb), (q.w, q.h, q.rgb));
}
