//! Predictions against simulated programs behind a slow link. The clock is simulated, so nothing
//! here depends on how fast the machine is.

use super::*;

const COLS: u16 = 40;
const ROWS: u16 = 8;

/// What runs on the far side.
#[derive(Clone, Copy, PartialEq, Debug)]
enum App {
    /// A line editor: echoes, erases, Enter runs the line and prints a prompt.
    Shell,
    /// Reads a password: no echo, Enter returns to the shell.
    Password,
    /// The same, showing `*`.
    Masked,
    /// A full-screen editor in insert mode.
    Insert,
    /// A full-screen program where keys are commands.
    Normal,
    /// A line editor that shows a ghost suggestion right of the cursor.
    Suggest,
    /// Answers every key with something unrelated.
    Hostile,
}

struct Remote {
    app: App,
    line: String,
    rng: u64,
}

impl Remote {
    fn next(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    fn key(&mut self, bytes: &[u8]) -> Vec<u8> {
        let s = String::from_utf8_lossy(bytes).into_owned();
        let mut out = String::new();
        for c in s.chars() {
            match (self.app, c) {
                (App::Shell | App::Suggest, '\r') => {
                    let line = std::mem::take(&mut self.line);
                    match line.as_str() {
                        "sudo" => {
                            self.app = App::Password;
                            out += "\r\nPassword: ";
                        }
                        "login" => {
                            self.app = App::Masked;
                            out += "\r\nwho goes there ";
                        }
                        "vim" => {
                            self.app = App::Insert;
                            out += "\x1b[?1049h\x1b[2J\x1b[H";
                        }
                        "top" => {
                            self.app = App::Normal;
                            out += "\x1b[?1049h\x1b[2J\x1b[3;3H";
                        }
                        l => out += &format!("\x1b[K\r\nran {l}\r\n$ "),
                    }
                }
                (App::Password | App::Masked, '\r') => {
                    self.app = App::Shell;
                    out += "\r\nok\r\n$ ";
                }
                (App::Password, _) => {}
                (App::Masked, _) => out.push('*'),
                (App::Shell, '\x7f') => {
                    if let Some(c) = self.line.pop() {
                        let w = c.width().unwrap_or(1);
                        out += &"\x08".repeat(w);
                        out += "\x1b[K";
                    }
                }
                (App::Shell, c) => {
                    self.line.push(c);
                    out.push(c);
                }
                (App::Suggest, c) => {
                    self.line.push(c);
                    const HINT: &str = "git status";
                    out.push(c);
                    out += "\x1b[K";
                    if let Some(rest) = HINT.strip_prefix(self.line.as_str())
                        && !rest.is_empty()
                    {
                        out += &format!("\x1b[2m{rest}\x1b[0m\x1b[{}D", rest.len());
                    }
                }
                (App::Insert, '\x1b') | (App::Normal, 'q') => {
                    self.app = App::Shell;
                    out += "\x1b[?1049l";
                }
                (App::Insert, '\r') => out += "\r\n",
                (App::Insert, c) => out.push(c),
                (App::Normal, c) => {
                    out += &format!("\x1b[{};{}H", 1 + c as u32 % 7, 1 + c as u32 % 30);
                }
                (App::Hostile, c) => {
                    let r = self.next();
                    out += &match r % 9 {
                        0 => c.to_string(),
                        1 => format!("\x1b[{};{}H", r % 9, r % 41),
                        2 => "\x1b[2J".into(),
                        3 => "\r\n".repeat((r % 5) as usize),
                        4 => format!("{c}\x1b[D"),
                        5 => "\x1b[?1049h".into(),
                        6 => "\x1b[?1049l".into(),
                        7 => format!("\x1b[1A{c}한"),
                        _ => "\x1b[L\x1b[P\x08".into(),
                    };
                }
            }
        }
        out.into_bytes()
    }
}

/// A pane on a link with `delay` ms each way: input and output arrive in order, later.
struct Sim {
    term: Terminal,
    /// The same output without any prediction.
    plain: Terminal,
    p: Predict,
    remote: Remote,
    now: Instant,
    delay: u64,
    up: VecDeque<(Instant, Vec<u8>)>,
    down: VecDeque<(Instant, Vec<u8>)>,
    /// Everything that was drawn as a prediction.
    drawn: String,
    most: usize,
}

impl Sim {
    fn new(app: App, delay: u64, mode: Mode) -> Sim {
        let mut s = Sim {
            term: Terminal::new(COLS, ROWS, 100),
            plain: Terminal::new(COLS, ROWS, 100),
            p: Predict::default(),
            remote: Remote {
                app,
                line: String::new(),
                rng: 0x9e37_79b9_7f4a_7c15,
            },
            now: Instant::now(),
            delay,
            up: VecDeque::new(),
            down: VecDeque::new(),
            drawn: String::new(),
            most: 0,
        };
        s.p.configure(mode, Link::Remote(Some(2.0 * delay as f32)));
        s.output(b"$ ");
        s
    }

    fn output(&mut self, b: &[u8]) {
        self.term.feed(b);
        self.plain.feed(b);
    }

    fn key(&mut self, b: &[u8]) {
        self.p.input(&self.term, b, self.now);
        let at = self.now + Duration::from_millis(self.delay);
        self.up.push_back((at, b.to_vec()));
        self.frame();
    }

    fn text(&mut self, s: &str, gap: u64) {
        for c in s.chars() {
            self.key(c.to_string().as_bytes());
            self.pass(gap);
        }
    }

    fn frame(&mut self) {
        self.p.update(&self.term, self.now);
        if let Some(s) = self.p.shown(&self.term) {
            self.most = self.most.max(s.cells.len());
            for (col, w, c) in &s.cells {
                assert!(col + w < usize::from(COLS), "{s:?}");
                self.drawn.extend(*c);
            }
            assert!(s.row < usize::from(ROWS) && s.cursor < usize::from(COLS));
        }
    }

    fn pass(&mut self, ms: u64) {
        for _ in 0..ms.div_ceil(4) {
            self.now += Duration::from_millis(4);
            while self.up.front().is_some_and(|u| u.0 <= self.now) {
                let (at, b) = self.up.pop_front().unwrap();
                let out = self.remote.key(&b);
                if !out.is_empty() {
                    self.down
                        .push_back((at + Duration::from_millis(self.delay), out));
                }
            }
            while self.down.front().is_some_and(|d| d.0 <= self.now) {
                let (_, b) = self.down.pop_front().unwrap();
                self.output(&b);
            }
            self.frame();
        }
    }

    fn cells(&self) -> Vec<(usize, usize, Option<char>)> {
        self.p
            .shown(&self.term)
            .map(|s| s.cells)
            .unwrap_or_default()
    }

    fn overlay(&self) -> String {
        let mut c = self.cells();
        c.sort();
        c.iter().map(|x| x.2.unwrap_or('_')).collect()
    }

    /// Everything arrived and every timer ran: nothing is drawn, and the terminal is what it is
    /// without prediction.
    fn settle(&mut self) {
        self.pass(4 * self.delay + 3500);
        assert_eq!(self.p.shown(&self.term), None);
        assert!(self.p.events.is_empty() && self.p.deadline().is_none());
        assert_eq!(self.term.snapshot(), self.plain.snapshot());
        assert_eq!(self.term.text(true, None), self.plain.text(true, None));
    }
}

#[test]
fn typing_shows_before_the_echo_and_is_confirmed() {
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("e", 0);
    assert_eq!(s.overlay(), "", "nothing before the first echo");
    s.pass(320);
    s.text("cho hi", 40);
    // 240 ms of typing: none of it echoed yet, all of it shown.
    assert_eq!(s.overlay(), "cho hi");
    let shown = s.p.shown(&s.term).unwrap();
    assert_eq!((shown.row, shown.cursor), (0, 9));
    assert_eq!(s.term.row_text(0).trim_end(), "$ e");
    s.pass(200);
    assert!(s.overlay().len() < 6, "the first ones are confirmed");
    s.settle();
    assert_eq!(s.term.row_text(0).trim_end(), "$ echo hi");
}

#[test]
fn a_whole_line_typed_at_once_shows_when_its_first_character_echoes() {
    let mut s = Sim::new(App::Shell, 200, Mode::Auto);
    s.text("abcdefghij", 50);
    // The first echo is in (400 ms); the rest is still on its way.
    assert!(s.overlay().ends_with("ghij"), "{:?}", s.overlay());
    s.settle();
}

#[test]
fn a_fast_link_and_local_panes_show_nothing_in_auto() {
    let mut s = Sim::new(App::Shell, 5, Mode::Auto);
    s.text("echo hello\recho", 30);
    s.settle();
    assert_eq!(s.drawn, "");
    // The same with `always`.
    let mut s = Sim::new(App::Shell, 5, Mode::Always);
    s.text("echo hello\recho", 4);
    s.settle();
    assert_ne!(s.drawn, "");
    // A local pane is not even followed.
    let mut s = Sim::new(App::Shell, 200, Mode::Auto);
    s.p.configure(Mode::Auto, Link::Local);
    s.text("echo", 30);
    assert!(s.p.events.is_empty());
    s.settle();
    assert_eq!(s.drawn, "");
    let mut s = Sim::new(App::Shell, 200, Mode::Never);
    s.text("echo hello", 30);
    assert!(s.p.events.is_empty());
    s.settle();
    assert_eq!(s.drawn, "");
}

#[test]
fn an_unmeasured_link_is_judged_by_its_echoes() {
    let mut s = Sim::new(App::Shell, 100, Mode::Auto);
    s.p.configure(Mode::Auto, Link::Remote(None));
    s.text("a", 300);
    s.text("bcd", 10);
    assert_eq!(s.overlay(), "bcd");
    s.settle();
}

#[test]
fn the_latency_threshold_does_not_flap() {
    let mut p = Predict::default();
    for (rtt, slow) in [
        (30.0, false),
        (41.0, true),
        (30.0, true),
        (24.0, false),
        (39.0, false),
    ] {
        p.configure(Mode::Auto, Link::Remote(Some(rtt)));
        assert_eq!(p.slow, slow, "{rtt}");
    }
}

#[test]
fn passwords_are_never_drawn() {
    for (cmd, gap) in [("sudo", 30), ("sudo", 400), ("login", 30), ("login", 400)] {
        for mode in [Mode::Auto, Mode::Always] {
            let mut s = Sim::new(App::Shell, 150, mode);
            s.text(cmd, 60);
            s.pass(400);
            assert_ne!(s.drawn, "", "the command itself is predicted");
            s.drawn.clear();
            s.key(b"\r");
            // Typed ahead of the prompt or after it, with a mask character in it.
            s.pass(gap);
            s.text("*Hunter2!", 90);
            assert_eq!(s.drawn, "", "{cmd} {gap} {mode:?}");
            s.pass(500);
            s.key(b"\r");
            s.settle();
            assert_eq!(s.drawn, "", "{cmd} {gap} {mode:?}");
            // And the shell after it is predicted again.
            s.text("ls -la", 100);
            assert_ne!(s.drawn, "");
            s.settle();
        }
    }
}

#[test]
fn a_prompt_that_appears_by_itself_takes_the_trust_away() {
    let mut s = Sim::new(App::Shell, 150, Mode::Always);
    s.text("abc", 400);
    s.drawn.clear();
    // A job in the background asks for something, without a word that gives it away.
    s.output(b"\r\nspeak friend: ");
    s.remote.app = App::Password;
    s.text("mellon", 60);
    s.settle();
    assert_eq!(s.drawn, "");
    // With such a word nothing is followed at all.
    s.output(b"\r\nEnter passphrase for key '/x/id': ");
    s.text("mellon", 60);
    assert!(s.p.events.is_empty());
}

#[test]
fn backspace_erases_what_was_typed_and_nothing_else() {
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("ab", 400);
    s.text("cd", 10);
    s.key(b"\x7f");
    s.key(b"\x7f");
    s.key(b"\x7f");
    // c and d are gone again, b (confirmed) is blanked, a is left.
    assert_eq!(s.overlay(), "___");
    assert_eq!(s.p.shown(&s.term).unwrap().cursor, 3);
    s.key(b"\x7f");
    // Beyond what was typed here: not ours to guess.
    s.key(b"\x7f");
    s.key(b"\x7f");
    assert_eq!(s.p.shown(&s.term).unwrap().cursor, 2);
    s.settle();
    assert_eq!(s.term.row_text(0).trim_end(), "$");
}

#[test]
fn wide_characters_take_two_cells() {
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("한", 400);
    // An IME commits whole words.
    s.key("국어 日本".as_bytes());
    assert_eq!(
        s.cells(),
        [
            (4, 2, Some('국')),
            (6, 2, Some('어')),
            (8, 1, Some(' ')),
            (9, 2, Some('日')),
            (11, 2, Some('本'))
        ]
    );
    s.key(b"\x7f");
    assert_eq!(s.p.shown(&s.term).unwrap().cursor, 11);
    s.settle();
    assert_eq!(s.term.row_text(0).trim_end(), "$ 한국어 日");
}

#[test]
fn characters_that_join_or_run_the_other_way_are_left_alone() {
    for text in [
        "e\u{301}",
        "👩\u{200d}💻",
        "🇰🇷",
        "👍🏽",
        "שלום",
        "مرحبا",
        "नमस्ते",
        "\u{1112}\u{1161}\u{11ab}",
    ] {
        let mut s = Sim::new(App::Shell, 150, Mode::Always);
        s.text("a", 400);
        s.drawn.clear();
        s.key(text.as_bytes());
        s.pass(100);
        assert_eq!(s.drawn, "", "{text}");
        s.settle();
    }
}

#[test]
fn it_stops_short_of_the_last_column() {
    let mut s = Sim::new(App::Shell, 100, Mode::Always);
    s.text("x", 300);
    s.text(&"0123456789".repeat(6), 7);
    s.settle();
    assert!(s.most > 5);
    let mut s = Sim::new(App::Shell, 100, Mode::Always);
    s.text("x", 300);
    s.text(&"가나다라마".repeat(6), 7);
    s.settle();
    assert!(s.most > 5);
}

#[test]
fn full_screen_programs_have_to_prove_it() {
    // An editor's insert mode echoes: shown after four characters.
    let mut s = Sim::new(App::Shell, 100, Mode::Auto);
    s.text("vim", 60);
    s.key(b"\r");
    s.pass(400);
    s.drawn.clear();
    s.text("abc", 260);
    s.text("d", 10);
    assert_eq!(s.drawn, "", "three echoes are not enough");
    s.pass(300);
    s.text("efg", 10);
    assert_eq!(s.overlay(), "efg");
    s.key(b"\x1b");
    s.settle();
    // Keys that are commands never show.
    let mut s = Sim::new(App::Shell, 100, Mode::Always);
    s.text("top", 60);
    s.key(b"\r");
    s.pass(400);
    s.drawn.clear();
    s.text("jjkkhlwbxxddppjjjjjkkk", 35);
    s.settle();
    assert_eq!(s.drawn, "");
}

#[test]
fn three_wrong_guesses_end_it_in_a_full_screen_program() {
    let mut s = Sim::new(App::Insert, 100, Mode::Always);
    s.output(b"\x1b[?1049h\x1b[H");
    for round in 0..5 {
        s.drawn.clear();
        s.remote.app = App::Insert;
        s.text("abcdefgh", 100);
        assert_eq!(s.drawn.is_empty(), round >= 3, "{round}");
        s.remote.app = App::Normal;
        s.text("zz", 40);
        s.pass(700);
    }
    s.settle();
}

#[test]
fn a_ghost_suggestion_is_typed_over_and_real_text_is_not() {
    let mut s = Sim::new(App::Suggest, 150, Mode::Auto);
    s.text("g", 400);
    assert_eq!(s.term.row_text(0).trim_end(), "$ git status");
    s.text("it", 10);
    assert_eq!(s.overlay(), "", "not seen yet what typing does here");
    s.pass(400);
    s.text(" st", 10);
    assert_eq!(s.overlay(), " st");
    s.settle();
    // Text in front of which a line editor inserts.
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("a", 400);
    s.output(b"XYZ\x1b[3D");
    s.drawn.clear();
    for c in ["1", "2", "3"] {
        s.p.input(&s.term, c.as_bytes(), s.now);
        s.pass(200);
        s.output(format!("\x1b[@{c}").as_bytes());
        s.pass(200);
    }
    assert_eq!(s.drawn, "");
    assert_eq!(s.term.row_text(0).trim_end(), "$ a123XYZ");
    s.settle();
}

#[test]
fn a_contradiction_rolls_back_and_a_redraw_in_two_parts_does_not() {
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("ab", 400);
    s.text("cd", 10);
    assert_eq!(s.overlay(), "cd");
    // A prompt redraws the line; the frame falls between its two halves.
    s.output(b"\r\x1b[K$ ");
    s.frame();
    assert_eq!(s.overlay(), "cd");
    s.output(b"ab");
    s.pass(60);
    assert_eq!(s.overlay(), "cd");
    // Something else happens and stays.
    s.output(b"\r\nsomething\r\n$ ");
    s.pass(60);
    assert_eq!(s.overlay(), "");
    s.settle();
}

/// Without a pause to start from, typing is picked up again in full flight.
#[test]
fn typing_ahead_lands_when_its_text_appears() {
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("make", 60);
    s.key(b"\r");
    s.drawn.clear();
    s.text("git status --short", 60);
    assert!(s.overlay().len() >= 3, "{:?}", s.overlay());
    assert!("git status --short".ends_with(&s.overlay()));
    s.settle();
    assert_eq!(s.term.row_text(2).trim_end(), "$ git status --short");
    // Repeated characters are counted right: what is on screen plus the guess is what was typed.
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.key(b"\r");
    s.text("aaaaaaaaaa", 40);
    let real = s.term.row_text(2).trim_end().to_string();
    assert!(s.overlay().len() >= 3, "{:?}", s.overlay());
    assert_eq!(real + &s.overlay(), "$ aaaaaaaaaa");
    s.settle();
    // Typed into an editor that was taking commands until just now.
    let mut s = Sim::new(App::Normal, 120, Mode::Auto);
    s.output(b"\x1b[?1049h\x1b[H");
    s.text("jjkkhl", 60);
    s.remote.app = App::Insert;
    s.text("the quick brown fox", 60);
    assert!(s.overlay().len() >= 3, "{:?}", s.overlay());
    s.settle();
}

#[test]
fn a_dead_link_does_not_keep_predictions_on_screen() {
    let mut s = Sim::new(App::Shell, 100, Mode::Auto);
    s.text("a", 300);
    s.text("bcd", 10);
    assert_eq!(s.overlay(), "bcd");
    s.up.clear();
    s.down.clear();
    let due = s.p.deadline().unwrap();
    assert!(due > s.now && due < s.now + Duration::from_secs(4));
    s.pass(4000);
    assert_eq!(s.overlay(), "");
    s.settle();
}

#[test]
fn resizing_scrolling_and_pasting() {
    let mut s = Sim::new(App::Shell, 150, Mode::Auto);
    s.text("a", 400);
    s.text("bc", 10);
    s.term.resize(COLS - 5, ROWS);
    s.plain.resize(COLS - 5, ROWS);
    s.frame();
    assert_eq!(s.overlay(), "");
    s.settle();
    for _ in 0..20 {
        s.output(b"\r\nline");
    }
    s.output(b"\r\n$ ");
    s.remote.line.clear();
    s.text("a", 400);
    s.text("bc", 10);
    assert_eq!(s.overlay(), "bc");
    s.term.scroll(3);
    assert_eq!(s.p.shown(&s.term), None, "not over old output");
    s.term.scroll_to_bottom();
    // A paste and what is typed right after it.
    s.p.barrier(s.now);
    s.up.push_back((s.now + Duration::from_millis(150), vec![b'p'; 9]));
    s.drawn.clear();
    s.text("z", 10);
    assert!(!s.drawn.contains('z'));
    s.settle();
}

/// Random typing against every program at several delays: whatever happens, the screen ends up
/// as it is without prediction, and predictions stay bounded.
#[test]
fn the_final_screen_never_depends_on_predictions() {
    let mut seed = 0x1234_5678_9abc_def1_u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let keys: [&[u8]; 16] = [
        b"a",
        b"b",
        b"1",
        b" ",
        b"\x7f",
        b"\r",
        b"\x1b",
        b"\x1b[D",
        b"\x1b[C",
        b"\t",
        b"\x03",
        "한".as_bytes(),
        "日本語".as_bytes(),
        "é".as_bytes(),
        b"q",
        b"*",
    ];
    let apps = [
        App::Shell,
        App::Password,
        App::Masked,
        App::Insert,
        App::Normal,
        App::Suggest,
        App::Hostile,
        App::Hostile,
    ];
    for round in 0..240 {
        let app = apps[round % apps.len()];
        let mode = [Mode::Auto, Mode::Always][rnd(2) as usize];
        let mut s = Sim::new(app, [3, 40, 120, 400][rnd(4) as usize], mode);
        s.remote.rng = rnd(u64::MAX).max(1);
        for _ in 0..rnd(80) {
            s.key(keys[rnd(keys.len() as u64) as usize]);
            s.pass([0, 4, 30, 150][rnd(4) as usize]);
            assert!(s.p.events.len() <= MAX_PENDING);
            assert_eq!(s.p.events.is_empty(), s.p.deadline().is_none());
            if app == App::Hostile && rnd(6) == 0 {
                // Output nobody asked for, cut anywhere.
                let junk = [
                    b"\x1b[2J\x1b[H".as_slice(),
                    b"\x1b]0;x\x07\x1b[3;",
                    b"\r\n\r\n\r\n",
                    b"\x1b[?1049h",
                    b"\xed\x95",
                    b"\x1bc$ ",
                    b"\x1b[5;39Hab",
                ][rnd(7) as usize];
                s.output(junk);
            }
        }
        s.settle();
    }
}

/// Drawn over the pane while pending (fainter, underlined, the cursor after it), and afterwards
/// the frame is the same as in a pane that never predicted.
#[test]
fn the_frame_after_confirmation_has_no_trace_of_it() {
    use crate::render::text::Fonts;
    use crate::term::{PaneView, ViewStyle};
    let fonts = Fonts::new("Menlo", 26.0, None);
    let cell = fonts.cell;
    let mut glyphs = GlyphCache::new(fonts, 512, 2048, 256, 1024);
    let theme = crate::theme::builtin().into_iter().next().unwrap();
    let pal = Palette::from_theme(&theme);
    let c = [1.0, 0.0, 0.0, 1.0];
    let st = ViewStyle {
        selection: c,
        search_match: c,
        search_current: c,
        cursor: c,
        cursor_text: c,
        link: c,
        failed: c,
        pad_x: 20.0,
        pad_y: 16.0,
    };
    let view = || {
        let mut v = PaneView::new("x-t", "p1", 20, 4, pal.clone());
        v.rect = crate::ui::Rect {
            x: 0.0,
            y: 0.0,
            w: 20.0 * cell.w + 40.0,
            h: 4.0 * cell.h + 32.0,
        };
        v.term.lock().feed(b"$ ");
        v
    };
    let (mut a, mut b) = (view(), view());
    let frame = |v: &mut PaneView, glyphs: &mut GlyphCache| -> Vec<([f32; 4], [f32; 4])> {
        v.build(glyphs, &st, true, true, &[]);
        v.batch.insts.iter().map(|i| (i.rect, i.color)).collect()
    };
    a.predict.configure(Mode::Always, Link::Remote(Some(200.0)));
    let now = Instant::now();
    let typed = |v: &mut PaneView, s: &str| {
        let h = v.term.clone_handle();
        v.predict.input(&h.lock(), s.as_bytes(), now);
    };
    typed(&mut a, "a");
    for v in [&mut a, &mut b] {
        v.term.lock().feed(b"a");
    }
    typed(&mut a, "b한");
    let (fa, fb) = (frame(&mut a, &mut glyphs), frame(&mut b, &mut glyphs));
    assert_eq!(
        a.term.lock().cursor().col,
        3,
        "the terminal itself did not move"
    );
    let x = |col: f32| st.pad_x + col * cell.w;
    let line = |f: &[([f32; 4], [f32; 4])], col: f32, w: f32| {
        f.iter().any(|(r, _)| {
            (r[0] - x(col)).abs() < 0.5
                && (r[2] - w * cell.w).abs() < 0.5
                && (r[3] - cell.underline_thick).abs() < 0.01
        })
    };
    assert!(line(&fa, 3.0, 1.0) && line(&fa, 4.0, 2.0) && !line(&fb, 3.0, 1.0));
    let caret = |f: &[([f32; 4], [f32; 4])]| f.iter().rev().find(|i| i.1 == c).map(|i| i.0[0]);
    assert_eq!(caret(&fa), Some(x(6.0)));
    assert_eq!(caret(&fb), Some(x(3.0)));
    // The echo arrives.
    for v in [&mut a, &mut b] {
        v.term.lock().feed("b한".as_bytes());
    }
    let h = a.term.clone_handle();
    a.predict
        .update(&h.lock(), now + Duration::from_millis(210));
    assert_eq!(frame(&mut a, &mut glyphs), frame(&mut b, &mut glyphs));
}
