//! The golden scenes: chrome, every overlay, complex text and images, in both themes and at
//! 1x, 1.5x and 2x. One test renders them all (one GPU device at a time) and lists every mismatch.

use std::collections::HashMap;

use base64::Engine as _;
use lb_proto::model::{Node, SplitDir};

use super::{Mode, Scene};
use crate::chrome::Chrome;
use crate::chrome::surfaces;
use crate::chrome::testing::fixture;
use crate::i18n::Locale;
use crate::model::{AiView, AppState, UiRequest};
use crate::ui::Rect;

mod shots;

const SIZE: (f32, f32) = (720.0, 440.0);
const NARROW: (f32, f32) = (440.0, 300.0);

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
    let tag = if scale > 1.0 {
        format!("@{scale}x")
    } else {
        String::new()
    };
    Scene {
        name: format!("{name}-{}{tag}", th.tag()),
        state: st,
        chrome: Chrome::default(),
        size: SIZE,
        feeds: HashMap::new(),
        mode: Mode::None,
        ligatures: false,
        scrolled: 0.0,
        crop: None,
        locale: crate::i18n::Locale::En,
        frames: super::still(),
        fault: None,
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

/// The character of a block pattern: bit 0 is the top left box, two columns, `rows` rows
/// (3: sextants, 4: octants).
fn block_char(bits: u32, rows: u32) -> char {
    let known: &[(u32, char)] = if rows == 3 {
        &[
            (0, ' '),
            (0b01_0101, '▌'),
            (0b10_1010, '▐'),
            (0b11_1111, '█'),
        ]
    } else {
        &[
            (0x00, ' '),
            (0x01, '\u{1CEA8}'),
            (0x02, '\u{1CEAB}'),
            (0x03, '\u{1FB82}'),
            (0x05, '▘'),
            (0x0A, '▝'),
            (0x0F, '▀'),
            (0x14, '\u{1FBE6}'),
            (0x28, '\u{1FBE7}'),
            (0x3F, '\u{1FB85}'),
            (0x40, '\u{1CEA3}'),
            (0x50, '▖'),
            (0x55, '▌'),
            (0x5A, '▞'),
            (0x5F, '▛'),
            (0x80, '\u{1CEA0}'),
            (0xA0, '▗'),
            (0xA5, '▚'),
            (0xAA, '▐'),
            (0xAF, '▜'),
            (0xC0, '▂'),
            (0xF0, '▄'),
            (0xF5, '▙'),
            (0xFA, '▟'),
            (0xFC, '▆'),
            (0xFF, '█'),
        ]
    };
    if let Some(&(_, c)) = known.iter().find(|(b, _)| *b == bits) {
        return c;
    }
    let skipped = known.iter().filter(|(b, _)| *b < bits).count() as u32;
    let first = if rows == 3 { 0x1FB00 } else { 0x1CD00 };
    char::from_u32(first + bits - skipped).unwrap_or('?')
}

/// A ring drawn with 2 x `rows` boxes per cell, `cols` x `lines` cells.
fn ring(cols: u32, lines: u32, rows: u32) -> Vec<String> {
    let (w, h) = ((cols * 2) as f32, (lines * rows) as f32);
    let inside = |x: u32, y: u32| {
        let (dx, dy) = (
            (x as f32 + 0.5) / w * 2.0 - 1.0,
            (y as f32 + 0.5) / h * 2.0 - 1.0,
        );
        (0.3..=0.98).contains(&(dx * dx + dy * dy))
    };
    (0..lines)
        .map(|l| {
            (0..cols)
                .map(|c| {
                    let bits = (0..rows * 2)
                        .filter(|i| inside(c * 2 + i % 2, l * rows + i / 2))
                        .fold(0, |b, i| b | 1 << i);
                    block_char(bits, rows)
                })
                .collect()
        })
        .collect()
}

/// Cell shapes that must join: boxes of every weight, dashes, rounded corners and diagonals,
/// Powerline, wedges, shades, and pictures from sextants and octants.
fn shapes_feed() -> Vec<u8> {
    let mut out = String::new();
    let (a, b) = (ring(12, 6, 3), ring(12, 6, 4));
    let boxes = [
        "┌─┬─┐┏━┳━┓╔═╦═╗╓─╥─╖",
        "│ │ │┃ ┃ ┃║ ║ ║║ ║ ║",
        "├─┼─┤┣━╋━┫╠═╬═╣╟─╫─╢",
        "└─┴─┘┗━┻━┛╚═╩═╝╙─╨─╜",
        "╭┄┄┄╮╭┅┅╮╱╲╱╲╱╲ ▕▔▔▏",
        "╰╌╌╌╯╰╍╍╯╲╱╲╱╲╱ ▕▁▁▏",
    ];
    for i in 0..6 {
        out.push_str(&format!(
            "{}  \x1b[36m{}\x1b[0m \x1b[35m{}\x1b[0m\r\n",
            boxes[i], a[i], b[i]
        ));
    }
    // Powerline segments: each separator must meet its neighbour's background.
    out.push_str(concat!(
        "\x1b[30;44m main \x1b[34;42m\u{E0B0}\x1b[30;42m ~/code \x1b[32;45m\u{E0B4}",
        "\x1b[30;45m x \x1b[0;35m\u{E0B0}\x1b[0m \x1b[33m\u{E0B6}\x1b[30;43m ok ",
        "\x1b[31;43m\u{E0B2}\x1b[30;41m 12:00 \x1b[0m\x1b[31m\u{E0BC}\x1b[0m\r\n",
    ));
    // Wedges, triangles, eighths, shades and fills.
    out.push_str("\u{1FB4A}\u{1FB4B}\u{1FB40}\u{1FB3F} \u{1FB48}\u{1FB52} ");
    out.push_str("\u{1FB6C}\u{1FB6D}\u{1FB6E}\u{1FB6F} \u{1FB68}\u{1FB69}\u{1FB6A}\u{1FB6B} ");
    out.push_str("\u{1FB82}\u{1FB83}\u{1FB84}\u{1FB85}\u{1FB86} ");
    out.push_str("\u{1FB95}\u{1FB95}\u{1FB98}\u{1FB98}\u{1FB99}\u{1FB99}\u{1FB97}\u{1FB97} ");
    out.push_str("░░▒▒▓▓██ \u{1FBA7}\u{1FBA6}\u{1FBA7}\u{1FBA6}\r\n");
    out.push_str("▏▎▍▌▋▊▉█ ▁▂▃▄▅▆▇█ ▚▞▚▞ ⠁⠃⠇⡇⣇⣧⣷⣿⣿⡿⠿⠟⠛\r\n");
    out.into_bytes()
}

/// Underline styles and colours (also under wide characters and emoji), then fallback text in
/// the grid: each row's bars must line up.
const STYLES: &str = concat!(
    "\x1b[4msingle under\x1b[0m \x1b[4:2mdouble under\x1b[0m \x1b[4:3mcurly under\x1b[0m\r\n",
    "\x1b[4:4mdotted under\x1b[0m \x1b[4:5mdashed under\x1b[0m \x1b[9mstrikethrough\x1b[0m\r\n",
    "\x1b[4:3;58;2;255;80;80mred curl\x1b[0m \x1b[4:4;58;5;39mblue dots\x1b[0m ",
    "\x1b[4:5;58;5;214morange\x1b[0m \x1b[4:2;58;5;35mgreen\x1b[0m\r\n",
    "\x1b[4:3;58;5;203m한국어 日本\x1b[0m \x1b[4:4m漢字\x1b[0m \x1b[4:5m가나다\x1b[0m \x1b[1;4mbold\x1b[0m\r\n",
    "|ab|cd|ef|gh|ij|kl|\r\n",
    "|한|글|日|本|中|文|\r\n",
    "|👍|👍🏽|👨\u{200d}👩\u{200d}👧|🇰🇷|🇯🇵|🏳️\u{200d}🌈|\r\n",
    "|→ |⇒ |✓ |★ |⌘ |∑ |\r\n",
    "|é |ñ |ạ̈|①|㈜|ﾊﾝ|\r\n",
    "\x1b[2mfaint\x1b[0m \x1b[1mbold\x1b[0m \x1b[3mitalic\x1b[0m \x1b[1;3mboth\x1b[0m ",
    "\x1b[7m reversed \x1b[0m \x1b[8mhidden\x1b[0m|\r\n",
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
@@ -1,5 +1,6 @@ fn main() {\n \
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
    review_of("review", th, 1.0, DIFF)
}

/// The kinds of files people review: several languages, moved and rewritten lines, a long line.
const REVIEW_CODE: &str = "diff --git a/crates/lb-term/src/scroll.rs b/crates/lb-term/src/scroll.rs\n\
index 1111111..2222222 100644\n\
--- a/crates/lb-term/src/scroll.rs\n\
+++ b/crates/lb-term/src/scroll.rs\n\
@@ -12,9 +12,10 @@ impl Viewport {\n     \
/// Rows above the live screen.\n     \
#[inline]\n\
-    pub fn scroll(&mut self, delta: i32) -> bool {\n\
-        let next = self.offset + delta;\n\
+    pub fn scroll(&mut self, delta: i32, limit: usize) -> bool {\n\
+        let next = self.offset.saturating_add_signed(delta as isize);\n\
+        let next = next.min(limit);\n         \
if next == self.offset {\n             \
return false; // nothing moved\n         \
}\n\
-        println!(\"scrolled {}\", next);\n\
+        tracing::debug!(target: \"scroll\", offset = next, limit, \"scrolled to {} of {} (한글 로그)\", next, limit);\n         \
self.offset = next;\n\
@@ -70,4 +71,5 @@ mod tests {\n     \
fn clamps_to_history() {\n \
\t\tlet mut v = Viewport::new(80, 24);\n\
-        assert_eq!(v.scroll(-1), false);\n\
+        assert!(!v.scroll(-1, HISTORY_MAX), \"the live screen is the end\");\n\
+        assert!(v.scroll(0x10, 0b1111));\n     \
}\n\
diff --git a/web/src/app.ts b/web/src/app.ts\n\
--- a/web/src/app.ts\n\
+++ b/web/src/app.ts\n\
@@ -1,3 +1,3 @@\n \
import { connect } from \"./net\";\n\
-const re = /a+/g;\n\
+const re = /[a-z]+/gi;\n \
export default connect;\n\
diff --git a/.github/workflows/a-rather-long-workflow-name-for-ci.yml b/.github/workflows/a-rather-long-workflow-name-for-ci.yml\n\
new file mode 100644\n\
--- /dev/null\n\
+++ b/.github/workflows/a-rather-long-workflow-name-for-ci.yml\n\
@@ -0,0 +1,2 @@\n\
+name: ci\n\
+on: [push]\n";

/// Side by side in a wide window.
fn review_split(th: Th) -> Scene {
    let mut sc = review_of("review-split", th, 1.0, REVIEW_CODE);
    sc.size = (1500.0, 440.0);
    sc
}

/// Unified at a fractional or double scale, scrolled sideways, cropped to the code.
fn review_code(th: Th, scale: f32) -> Scene {
    let mut sc = review_of("review-code", th, scale, REVIEW_CODE);
    sc.chrome.review.show_files = Some(false);
    if scale > 1.5 {
        sc.chrome.review.hscroll = 8;
    }
    sc.crop = Some(Rect::new(0.0, 60.0, 560.0, 260.0));
    sc
}

/// What git would say of `diff`: files, added and removed lines. Counted here, not with the reader of
/// the popup, so that its list and its headline can disagree in a picture if one of them is wrong.
fn diff_stat(diff: &str) -> (usize, usize, usize) {
    let lines = |mark: char, header: &str| {
        diff.lines()
            .filter(|l| l.starts_with(mark) && !l.starts_with(header))
            .count()
    };
    let files = diff
        .lines()
        .filter(|l| l.starts_with("diff --git "))
        .count();
    (files, lines('+', "+++ "), lines('-', "--- "))
}

fn review_of(name: &str, th: Th, scale: f32, diff: &'static str) -> Scene {
    let (files, insertions, deletions) = diff_stat(diff);
    let wt = |name: &str| {
        serde_json::json!({
            "name": name, "label": format!("{name}-agent"), "pane": "p1",
            "branch": format!("lb/{name}"), "path": format!("/repo/.ladybird/worktrees/{name}"),
            "repo": "/repo", "into": "main", "ahead": 2, "dirty": 0, "files": files,
            "insertions": insertions, "deletions": deletions
        })
    };
    let list = serde_json::json!({ "worktrees": [wt("fix-a"), wt("fix-b")] }).to_string();
    let diff = serde_json::json!({
        "worktree": wt("fix-a"), "diff": diff, "truncated": false, "bytes": diff.len()
    })
    .to_string();
    let runner: crate::review::Runner = std::sync::Arc::new(move |args: &[String]| {
        if args.iter().any(|a| a == "--all") {
            Ok(list.clone())
        } else {
            Ok(diff.clone())
        }
    });
    let mut sc = single(name, th, scale, PROMPT.into());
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

/// An attempt of a fleet on another server, answered as `fleet.compare` and `fleet.diff` do.
fn review_remote(th: Th, locale: Locale, ask: bool) -> Scene {
    use crate::review::source::Remote;
    let prev = crate::i18n::current();
    crate::i18n::set(locale);
    let (files, insertions, deletions) = diff_stat(REVIEW_CODE);
    let attempt = |id: &str, dirty: u64| {
        serde_json::json!({
            "id": id, "state": "done", "cleaned": false,
            "worktree": { "branch": format!("lb/import-{id}"), "path": format!("/w/import-{id}") },
            "work": {
                "commits": 2, "files": files, "insertions": insertions, "deletions": deletions,
                "uncommitted": dirty,
            },
        })
    };
    let list = serde_json::json!({ "fleet": {
        "id": "import", "repo": "/work/importer", "compared_with": "main",
        "attempts": [attempt("claude-1", 1), attempt("claude-2", 0), attempt("codex-1", 0)],
    } });
    let diff = serde_json::json!({ "diff": REVIEW_CODE, "bytes": REVIEW_CODE.len() });
    let mut sc = single("review-remote", th, 1.0, PROMPT.into());
    sc.state.overlays.review = true;
    let v = &mut sc.chrome.review;
    v.inline = true;
    let fleet = Remote {
        server: "devbox".into(),
        name: "devbox".into(),
        fleet: "import".into(),
    };
    v.open_from(Some(fleet), Some("claude-1".into()));
    for answer in [list, diff] {
        for r in v.take_requests() {
            v.answer(r.id, Ok(answer.clone()));
        }
        v.poll();
    }
    if ask {
        v.ask(crate::review::Confirm::Approve);
    }
    crate::i18n::set(prev);
    let ko = if locale == Locale::Ko { "-ko" } else { "" };
    let what = if ask { "-merge" } else { "" };
    sc.name = format!("review-remote{what}{ko}-{}", th.tag());
    sc.locale = locale;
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

/// The grid corner that a feed of short rows covers.
fn small(mut sc: Scene, w: f32, h: f32) -> Scene {
    sc.crop = Some(Rect::new(0.0, 36.0, w, h));
    sc
}

fn shapes(th: Th, scale: f32) -> Scene {
    small(single("shapes", th, scale, shapes_feed()), 420.0, 160.0)
}

fn styles(th: Th, scale: f32) -> Scene {
    small(single("styles", th, scale, STYLES.into()), 340.0, 176.0)
}

/// Scrolled up by a trackpad to the middle of a line: cut rows at both edges of the grid.
fn scrolled() -> Scene {
    let feed: String = (1..=30)
        .map(|i| {
            format!(
                "\x1b[4{}m {i:2} \x1b[0m line {i} \x1b[4:3munder\x1b[0m\r\n",
                i % 7 + 1
            )
        })
        .collect();
    let mut sc = single("scrolled", Th::Dark, 1.0, feed.into());
    sc.size = (420.0, 180.0);
    sc.scrolled = 60.0;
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
    let prev = crate::i18n::current();
    crate::i18n::set(Locale::Ko);
    let mut sc = match what {
        "review" => review(Th::Dark),
        _ => palette(Th::Dark),
    };
    crate::i18n::set(prev);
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
    sc.size = NARROW;
    sc
}

/// Every kind of news about panes: in the sidebar with the reason beside it, and as signs on the tabs.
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

/// A surface of chrome/surfaces.rs over a prompt.
fn ui(name: &str, th: Th, locale: Locale, size: (f32, f32)) -> Scene {
    // Some states hold text that the app words itself.
    let prev = crate::i18n::current();
    crate::i18n::set(locale);
    let found = surfaces::all().into_iter().find(|s| s.name == name);
    let s = found.unwrap_or_else(|| panic!("no surface {name:?}"));
    let look = base(th, 1.0);
    let mut sc = scene(name, th, 1.0, s.state);
    sc.state.theme = look.theme;
    sc.state.scale = look.scale;
    sc.state.font_size = look.font_size;
    (s.prepare)(&mut sc.chrome);
    crate::i18n::set(prev);
    sc.frames = s.frames;
    sc.locale = locale;
    sc.size = size;
    sc.feeds.insert("p1".into(), PROMPT.into());
    sc.feeds.insert("p2".into(), AGENT.into());
    let ko = if locale == Locale::Ko { "-ko" } else { "" };
    let wide = match size.0 {
        w if w < SIZE.0 => "-narrow",
        w if w > SIZE.0 => "-wide",
        _ => "",
    };
    sc.name = format!("ui-{name}{ko}{wide}-{}", th.tag());
    sc
}

/// The fleet panel (`fleet.open`, v0.7).
fn fleet(th: Th, locale: Locale) -> Scene {
    let mut sc = ui("fleet", th, locale, SIZE);
    let ko = if locale == Locale::Ko { "-ko" } else { "" };
    sc.name = format!("fleet{ko}-{}", th.tag());
    sc
}

/// `increase_contrast` with the sidebar and a list open.
fn contrast(th: Th) -> Scene {
    let mut sc = ui("sidebar", th, Locale::En, SIZE);
    sc.state.contrast = true;
    sc.state.overlays.activity = true;
    sc.name = format!("ui-contrast-{}", th.tag());
    sc
}

pub fn all() -> Vec<Scene> {
    let mut v = vec![scrolled(), fleet(Th::Light, Locale::Ko)];
    for th in [Th::Dark, Th::Light] {
        v.push(chrome(th, 1.0));
        v.push(chrome(th, 2.0));
        v.push(text(th, 1.0));
        v.push(text(th, 2.0));
        v.push(palette(th));
        v.push(shapes(th, 1.0));
        v.push(shapes(th, 1.5));
        v.push(styles(th, 1.0));
        v.push(styles(th, 1.5));
        v.push(review(th));
        v.push(review_split(th));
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
        v.push(fleet(th, Locale::En));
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
        for s in surfaces::all() {
            v.push(ui(s.name, Th::Dark, Locale::En, (960.0, 620.0)));
            v.push(ui(s.name, Th::Light, Locale::Ko, (960.0, 620.0)));
            v.push(ui(s.name, Th::Dark, Locale::Ko, NARROW));
            v.push(ui(s.name, Th::Light, Locale::En, NARROW));
        }
    }
    // Surfaces that the scenes above do not show, each in one theme and one language.
    for (name, th, locale, size) in [
        ("palette-search", Th::Dark, Locale::En, SIZE),
        ("palette-keys", Th::Light, Locale::Ko, SIZE),
        ("picker", Th::Light, Locale::En, SIZE),
        ("fleet-none", Th::Light, Locale::En, SIZE),
        ("fleet", Th::Light, Locale::En, NARROW),
        ("history", Th::Light, Locale::Ko, SIZE),
        ("find-all", Th::Dark, Locale::En, SIZE),
        ("find-all", Th::Light, Locale::Ko, SIZE),
        ("find-all", Th::Dark, Locale::Ko, NARROW),
        ("find-all", Th::Light, Locale::En, NARROW),
        ("find-all-older", Th::Light, Locale::En, SIZE),
        ("find-all-none", Th::Dark, Locale::Ko, SIZE),
        ("search", Th::Dark, Locale::Ko, NARROW),
        ("search", Th::Light, Locale::En, NARROW),
        ("settings-text", Th::Light, Locale::Ko, SIZE),
        ("settings-servers", Th::Dark, Locale::En, SIZE),
        ("settings-broken", Th::Light, Locale::En, SIZE),
        ("settings", Th::Dark, Locale::Ko, NARROW),
        ("fleet-files", Th::Dark, Locale::En, SIZE),
        ("fleet-files", Th::Light, Locale::Ko, SIZE),
        ("fleet-files-unlisted", Th::Dark, Locale::Ko, NARROW),
        ("fleet-files-many", Th::Light, Locale::En, SIZE),
        ("fleet-leave", Th::Dark, Locale::En, SIZE),
        ("fleet-leave", Th::Light, Locale::Ko, SIZE),
        ("fleet-left", Th::Light, Locale::En, SIZE),
        ("layouts", Th::Dark, Locale::En, SIZE),
        ("layouts-quiet", Th::Light, Locale::Ko, SIZE),
        ("layouts-delete", Th::Light, Locale::En, NARROW),
        ("layouts-empty", Th::Dark, Locale::En, SIZE),
        ("rename", Th::Light, Locale::En, SIZE),
        ("paste", Th::Dark, Locale::En, SIZE),
        ("confirm", Th::Light, Locale::En, SIZE),
        ("undo", Th::Dark, Locale::En, SIZE),
        ("lost", Th::Light, Locale::En, SIZE),
        ("empty", Th::Light, Locale::Ko, SIZE),
        ("no-server", Th::Dark, Locale::En, SIZE),
        ("welcome", Th::Light, Locale::En, SIZE),
        ("welcome", Th::Dark, Locale::Ko, SIZE),
        ("tab-tip", Th::Light, Locale::Ko, SIZE),
        ("badge-tip", Th::Dark, Locale::En, SIZE),
        ("sidebar", Th::Light, Locale::Ko, SIZE),
        ("sidebar-one", Th::Dark, Locale::En, SIZE),
        ("mode", Th::Dark, Locale::En, SIZE),
        ("mode-status", Th::Light, Locale::En, SIZE),
        ("activity", Th::Dark, Locale::Ko, NARROW),
        ("ai-error", Th::Light, Locale::En, SIZE),
        ("config-error", Th::Dark, Locale::Ko, SIZE),
    ] {
        v.push(ui(name, th, locale, size));
    }
    for th in [Th::Dark, Th::Light] {
        v.push(contrast(th));
    }
    v.push(shapes(Th::Dark, 2.0));
    v.push(styles(Th::Light, 2.0));
    v.push(review_code(Th::Dark, 1.5));
    v.push(review_code(Th::Light, 2.0));
    v.push(review_remote(Th::Dark, Locale::En, false));
    v.push(review_remote(Th::Light, Locale::Ko, false));
    v.push(review_remote(Th::Light, Locale::En, true));
    v.push(review_remote(Th::Dark, Locale::Ko, true));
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

/// Whatever is missing, moved by a pixel, or a little off in its colour fails the comparison,
/// however small or faint it is. The badge counts and icons of the sidebar are some twenty pixels, far
/// below `MAX_DIFF_FRACTION` of the window, and the active tab is five levels from the bar.
#[test]
fn a_fault_in_any_control_is_noticed() {
    use super::Fault;
    use crate::chrome::testing::{Op, Recorder};
    for (th, faults) in [
        (
            Th::Dark,
            &[Fault::Missing, Fault::Moved(0.0, 1.0), Fault::Tinted(6)][..],
        ),
        (
            Th::Light,
            &[Fault::Missing, Fault::Moved(1.0, 0.0), Fault::Paler(0.75)],
        ),
    ] {
        let mut sc = chrome(th, 1.0);
        let Ok(golden) = super::render(&mut sc) else {
            println!("SKIP: no GPU adapter");
            return;
        };
        let mut rec = Recorder::default();
        let cl = sc
            .chrome
            .layout(Rect::new(0.0, 0.0, sc.size.0, sc.size.1), &sc.state);
        sc.chrome.draw(&mut rec, &super::still()[0], &sc.state, &cl);
        // The operations that `Scene::fault` counts, in the same order.
        let drawn: Vec<String> = rec
            .ops
            .iter()
            .filter_map(|o| match o {
                Op::Rect(r, ..) => Some(format!("rectangle {r:?}")),
                Op::Border(r, ..) => Some(format!("border {r:?}")),
                Op::Text(_, _, t, ..) => Some(t.clone()),
                Op::Icon(_, i, _) => Some(format!("{i:?}")),
                _ => None,
            })
            .collect();
        assert!(drawn.iter().any(|t| t == "Overview"), "{drawn:?}");
        for fault in faults {
            // A missing one for each; of the others every third is enough.
            let step = if *fault == Fault::Missing { 1 } else { 3 };
            let mut seen = 0;
            for (nth, what) in drawn.iter().enumerate().step_by(step) {
                let mut sc = chrome(th, 1.0);
                sc.fault = Some((nth, *fault));
                let img = super::render(&mut sc).expect("rendered before");
                // What something else covers, or has the colour of what is behind it, cannot be seen.
                let step = |(a, b): (&u8, &u8)| a.abs_diff(*b);
                if img.rgb.iter().zip(&golden.rgb).map(step).max() <= Some(2) {
                    continue;
                }
                seen += 1;
                let (d, _) = super::compare(&img, &golden).expect("same size");
                assert!(
                    !d.ok() || super::compare_strips(&img, &golden).is_some(),
                    "{}: {fault:?} {what:?}: {d:?}",
                    sc.name
                );
            }
            assert!(seen * step * 2 > drawn.len(), "{fault:?}: only {seen}");
        }
    }
}

#[test]
fn faint_and_tiny_differences_show_in_the_strips() {
    let grey = |c: u8| super::Image {
        w: 20,
        h: 12,
        rgb: vec![c; 20 * 12 * 3],
    };
    let a = grey(100);
    assert_eq!(super::compare_strips(&a, &a), None);
    assert_eq!(super::compare_strips(&grey(101), &a), None);
    // Three pieces in each of 12 rows, two in each of 20 columns.
    assert_eq!(
        super::compare_strips(&grey(102), &a),
        Some(((0, 0), 2, 3 * 12 + 2 * 20))
    );
    // A one pixel line, five levels from what is behind it: across, and down.
    let (mut across, mut down) = (grey(100), grey(100));
    for i in 0..12 {
        across.rgb[(9 * 20 + i) * 3] = 105;
        down.rgb[(i * 20 + 13) * 3] = 105;
    }
    assert_eq!(
        super::compare_strips(&across, &a),
        Some(((0, 9), 5, 2 + 12)),
        "a whole piece, a half one, and one of four pixels in every column"
    );
    assert_eq!(
        super::compare_strips(&down, &a),
        Some(((13, 0), 5, 2)),
        "five levels in one pixel of eight are too little across"
    );
    let small = super::Image {
        w: 1,
        h: 1,
        rgb: vec![100; 3],
    };
    assert_eq!(super::compare_strips(&small, &a), Some(((0, 0), 255, 1)));
}

#[test]
fn differences_count_more_when_they_are_close_together() {
    let blank = |w: u32, h: u32| super::Image {
        w,
        h,
        rgb: vec![0; (w * h * 3) as usize],
    };
    let set = |img: &mut super::Image, x: u32, y: u32| {
        let i = ((y * img.w + x) * 3) as usize;
        img.rgb[i] = 255;
    };
    let n = super::MAX_TILE_DIFF as u32 + 1;
    let (a, mut close, mut apart) = (blank(500, 401), blank(500, 401), blank(500, 401));
    for i in 0..n {
        // Across the border of two tiles, in the last rows.
        set(&mut close, 124 + i, 400);
        set(&mut apart, i * 50, 7);
    }
    let (d, _) = super::compare(&close, &a).expect("same size");
    assert_eq!((d.pixels, d.tile), (n as usize, n as usize), "{d:?}");
    assert!(!d.ok());
    let (d, _) = super::compare(&apart, &a).expect("same size");
    assert_eq!((d.pixels, d.tile), (n as usize, 1), "{d:?}");
    assert!(d.ok());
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
    assert_eq!((d.tile, d.tile_at), (1, (0, 0)));
    assert!(!d.ok());
    let c = super::Image {
        w: 1,
        h: 1,
        rgb: vec![0, 0, 0],
    };
    assert!(super::compare(&a, &c).is_none());
}

/// A golden is stored as it was rendered, with few colours (an indexed PNG) and with many.
#[test]
fn a_stored_golden_is_exact() {
    for many in [false, true] {
        let img = super::Image {
            w: 40,
            h: 20,
            rgb: (0..40 * 20 * 3u32)
                .map(|i| {
                    if many {
                        (i * 7 % 251) as u8
                    } else {
                        (i / 3 % 5 * 50) as u8
                    }
                })
                .collect(),
        };
        let dir = super::workspace_dir().join(".scratch/goldens");
        let path = dir.join(format!("roundtrip-{}-{many}.png", std::process::id()));
        img.save(&path).expect("save");
        let back = super::Image::load(&path).expect("load");
        let _ = std::fs::remove_file(&path);
        assert_eq!((back.w, back.h, back.rgb), (img.w, img.h, img.rgb));
    }
}

#[test]
fn block_chars_match_the_patterns() {
    for rows in [3, 4] {
        let all: std::collections::HashSet<char> = (0..1u32 << (rows * 2))
            .map(|b| block_char(b, rows))
            .collect();
        assert_eq!(all.len(), 1 << (rows * 2), "one character per pattern");
    }
    assert_eq!(block_char(0b10_1001, 3), '\u{1FB27}');
    assert_eq!(block_char(0xFE, 4), '\u{1CDE5}');
}
