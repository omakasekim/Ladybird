//! An input method under X11 as a model, and what [`Hand`] makes of it.

use winit::keyboard::KeyCode;

use super::*;
use crate::input::hangul::{is_tail, is_vowel, letters, pair, split, syllable};

/// First consonant, vowel, last consonant.
type Parts = (Option<char>, Option<char>, Option<char>);

/// ibus with its Hangul engine: libhangul's automaton for the usual (2-set) layout.
#[derive(Clone, Debug, Default)]
pub(in crate::app) struct Ibus {
    now: Parts,
    /// What it was before each letter, for backspace.
    before: Vec<Parts>,
    /// A consonant after a single vowel goes in front of it. So it is unless somebody switches it off.
    pub reorder: bool,
    /// ㄱ and ㅅ are ㄳ without a vowel too.
    pub pairs: bool,
    /// Of others winit does not tell what they show after a commit, until they begin anew.
    pub silent: bool,
    /// winit knows that something is being composed.
    composing: bool,
}

fn text(p: Parts) -> String {
    match p {
        (Some(l), Some(v), t) => syllable(l, v, t).expect("a syllable").to_string(),
        (l, v, t) => l.into_iter().chain(v).chain(t).collect(),
    }
}

impl Ibus {
    /// As it is when nobody has changed its settings.
    pub fn usual() -> Ibus {
        Ibus {
            reorder: true,
            ..Ibus::default()
        }
    }

    /// All that its settings can make of it.
    fn all() -> [Ibus; 4] {
        [(true, false), (false, false), (true, true), (false, true)].map(|(reorder, pairs)| Ibus {
            reorder,
            pairs,
            ..Ibus::default()
        })
    }

    pub fn idle(&self) -> bool {
        self.now == Parts::default()
    }

    /// What a letter makes: what is finished with it, and what goes on.
    fn next(&self, c: char) -> (Option<Parts>, Parts) {
        let (l, v, t) = self.now;
        let begins = (Some(self.now), (Some(c), None, None));
        if is_vowel(c) {
            return match (v, t) {
                (_, Some(t)) => {
                    let (stays, goes) = split(t).map_or((None, t), |(a, b)| (Some(a), b));
                    (Some((l, v, stays)), (Some(goes), Some(c), None))
                }
                (Some(v), None) => match pair(v, c) {
                    Some(both) => (None, (l, Some(both), None)),
                    None => (Some(self.now), (None, Some(c), None)),
                },
                (None, None) => (None, (l, Some(c), None)),
            };
        }
        match self.now {
            (None, None, None) => (None, (Some(c), None, None)),
            (_, _, Some(t)) => match pair(t, c) {
                Some(both) => (None, (l, v, Some(both))),
                None => begins,
            },
            (Some(_), Some(_), None) if is_tail(c) => (None, (l, v, Some(c))),
            (None, Some(_), None) if self.reorder => (None, (Some(c), v, None)),
            (Some(l), None, None) if self.pairs && pair(l, c).is_some() => {
                (None, (None, None, pair(l, c)))
            }
            _ => begins,
        }
    }

    fn shows(&mut self, begins: bool) -> Vec<Ime> {
        let mut all = Vec::new();
        if begins {
            self.composing = true;
            all.push(nothing());
        }
        if self.composing {
            let text = text(self.now);
            let end = Some((text.len(), text.len()));
            all.push(Ime::Preedit(text, end));
        }
        all
    }

    fn commits(&mut self, p: Parts) -> Vec<Ime> {
        // Once from the input method, once from winit.
        let mut all = vec![nothing(), nothing(), Ime::Commit(text(p))];
        if self.silent {
            all.remove(0);
        }
        self.composing = false;
        self.before.clear();
        all
    }

    /// What winit tells of a letter.
    pub fn letter(&mut self, c: char) -> Vec<Ime> {
        let idle = self.idle();
        let (done, next) = self.next(c);
        let mut all = done.map_or(Vec::new(), |p| self.commits(p));
        self.before.push(if done.is_some() {
            // The one that was taken along stands alone when the vowel is taken back.
            match next {
                (l, Some(_), None) => (l, None, None),
                _ => Parts::default(),
            }
        } else {
            self.now
        });
        self.now = next;
        all.extend(self.shows(idle || done.is_some() && !self.silent));
        all
    }

    /// Backspace. None: it has nothing in hand, and lets it pass.
    pub fn back(&mut self) -> Option<Vec<Ime>> {
        if self.idle() {
            return None;
        }
        self.now = self.before.pop().unwrap_or_default();
        if self.idle() {
            self.composing = false;
            // It shows an empty text, and that it is done.
            return Some(vec![nothing(), nothing()]);
        }
        Some(self.shows(false))
    }

    /// Any other key: it commits what it has, and lets the key pass.
    pub fn flush(&mut self) -> Vec<Ime> {
        let now = std::mem::take(&mut self.now);
        if now == Parts::default() {
            return Vec::new();
        }
        self.commits(now)
    }
}

fn nothing() -> Ime {
    Ime::Preedit(String::new(), None)
}

/// A window with a text in it. Its keyboard is for commands or for the text.
#[derive(Clone, Debug, Default)]
struct Page {
    commands: bool,
    ran: String,
    keys: Vec<Option<PhysicalKey>>,
    /// How often it got a backspace that the input method took.
    backs: usize,
    text: String,
    /// What is being composed behind it.
    shown: String,
}

impl Keys for Page {
    fn commands(&self) -> bool {
        self.commands
    }
    fn command(&mut self, letter: Letter) {
        self.ran.push(letter.c);
        self.keys.push(letter.key);
    }
    fn backspace(&mut self) {
        assert!(self.shown.is_empty(), "it is not behind the text");
        self.text.pop();
        self.backs += 1;
    }
}

impl Page {
    fn all(&self) -> String {
        format!("{}{}", self.text, self.shown)
    }
}

/// Hands at the keyboard of that window.
#[derive(Default)]
struct Desk {
    method: Ibus,
    hand: Hand,
    page: Page,
    /// The keyboard tells which keys go down.
    tells: bool,
}

const SPACE: PhysicalKey = PhysicalKey::Code(KeyCode::Space);

const LETTERS: &str = "ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡㅃㅉㄸㄲㅆㅒㅖ";

const KEYS: [KeyCode; 26] = [
    KeyCode::KeyQ,
    KeyCode::KeyW,
    KeyCode::KeyE,
    KeyCode::KeyR,
    KeyCode::KeyT,
    KeyCode::KeyY,
    KeyCode::KeyU,
    KeyCode::KeyI,
    KeyCode::KeyO,
    KeyCode::KeyP,
    KeyCode::KeyA,
    KeyCode::KeyS,
    KeyCode::KeyD,
    KeyCode::KeyF,
    KeyCode::KeyG,
    KeyCode::KeyH,
    KeyCode::KeyJ,
    KeyCode::KeyK,
    KeyCode::KeyL,
    KeyCode::KeyZ,
    KeyCode::KeyX,
    KeyCode::KeyC,
    KeyCode::KeyV,
    KeyCode::KeyB,
    KeyCode::KeyN,
    KeyCode::KeyM,
];

/// The key that writes `c`, in Hangul or in Latin letters.
pub(in crate::app) fn key(c: char) -> PhysicalKey {
    let code = KEYS.into_iter().map(PhysicalKey::Code);
    let mut on = code.filter(|k| layout::writes(*k, c));
    on.next().unwrap_or_else(|| panic!("no key for {c}"))
}

impl Desk {
    fn new(method: Ibus) -> Desk {
        Desk {
            method,
            ..Desk::default()
        }
    }

    fn tell(&mut self, all: Vec<Ime>) {
        for ime in all {
            for ime in self.hand.event(ime, &mut self.page) {
                match ime {
                    Ime::Preedit(text, _) => self.page.shown = text,
                    Ime::Commit(text) => {
                        self.page.shown.clear();
                        self.page.text += &text;
                    }
                    _ => {}
                }
            }
        }
    }

    fn letter(&mut self, c: char) {
        if self.tells {
            self.hand.down(key(c));
        }
        let all = self.method.letter(c);
        self.tell(all);
    }

    /// The syllable is finished where it is.
    fn finish(&mut self) {
        self.page.text += &std::mem::take(&mut self.page.shown);
        self.hand.use_all();
    }

    fn space(&mut self) {
        if self.tells {
            self.hand.down(SPACE);
        }
        let all = self.method.flush();
        self.tell(all);
        self.finish();
        self.hand.passed(SPACE);
        self.page.text.push(' ');
    }

    fn back(&mut self) {
        if self.tells {
            self.hand.down(BACKSPACE);
        }
        match self.method.back() {
            Some(all) => self.tell(all),
            None => {
                self.finish();
                self.hand.passed(BACKSPACE);
                self.page.text.pop();
            }
        }
    }

    /// Types `text`. After every letter it stands there as it does without any trouble before it.
    fn types(&mut self, text: &str) {
        let before = self.page.all();
        let mut typed = Vec::new();
        for c in letters(text) {
            if c == ' ' {
                self.space();
            } else {
                self.letter(c);
            }
            typed.push(c);
            let (done, now) = hangul::compose(&typed);
            assert_eq!(self.page.all(), format!("{before}{done}{now}"), "{typed:?}");
        }
    }
}

/// Single letters and all pairs of them.
fn used() -> Vec<String> {
    let one = LETTERS.chars().map(String::from);
    let two = LETTERS
        .chars()
        .flat_map(|a| LETTERS.chars().map(move |b| format!("{a}{b}")));
    one.chain(two).collect()
}

#[test]
fn text_after_commands_is_whole() {
    let texts = [
        "한글 입력",
        "사자 값이 ",
        "까치 없다",
        "ㅋㅋ 관",
        "의외로 옛 닭 ",
    ];
    let methods = Ibus::all()
        .into_iter()
        .flat_map(|m| [(m.clone(), false), (m, true)]);
    for (n, (method, tells)) in methods.enumerate() {
        for (i, used) in used().iter().enumerate() {
            // Every pair of letters meets every text, but not with every method.
            let some = match used.chars().count() {
                1 => &texts[..],
                _ => &texts[(i + n) % texts.len()..][..1],
            };
            for text in some {
                let mut d = Desk::new(method.clone());
                d.tells = tells;
                d.types("앞");
                d.space();
                d.page.commands = true;
                for c in used.chars() {
                    d.letter(c);
                }
                assert_eq!(d.page.ran, *used);
                assert_eq!(d.page.all(), "앞 ");
                d.page.commands = false;
                d.types(text);
                assert_eq!(d.page.all(), format!("앞 {text}"), "{used} {method:?}");
                assert_eq!(d.page.ran, *used);
                // And both have the same in hand again.
                assert_eq!(d.hand.own, None, "{used} {text}");
            }
        }
    }
}

/// The focus moves while a syllable is being composed.
#[test]
fn a_syllable_is_not_taken_along() {
    for method in Ibus::all() {
        for first in ["관", "닭", "값", "의", "ㅃ", "얘", "한그"] {
            let typed = letters(first);
            for n in 1..=typed.len() {
                for text in ["한글 입력", "각하", "있다 ", "닭이"] {
                    let mut d = Desk::new(method.clone());
                    for c in &typed[..n] {
                        d.letter(*c);
                    }
                    let (done, now) = hangul::compose(&typed[..n]);
                    assert_eq!(d.page.all(), format!("{done}{now}"));
                    d.finish();
                    d.types(text);
                    assert_eq!(d.page.all(), format!("{done}{now}{text}"), "{method:?}");
                    // Twice, and with nothing in between.
                    d.finish();
                    d.finish();
                    d.types("가");
                    assert_eq!(d.page.all(), format!("{done}{now}{text}가"));
                }
            }
        }
    }
}

/// As long as nothing was used, everything goes to the window as it came.
#[test]
fn without_commands_nothing_changes() {
    for method in Ibus::all() {
        let mut d = Desk::new(method);
        for c in letters("ㅏ가관닭이ㄱㅅ") {
            for ime in d.method.letter(c) {
                assert_eq!(d.hand.event(ime.clone(), &mut d.page), [ime]);
            }
        }
        for ime in d.method.back().unwrap() {
            assert_eq!(d.hand.event(ime.clone(), &mut d.page), [ime]);
        }
        for ime in d.method.flush() {
            assert_eq!(d.hand.event(ime.clone(), &mut d.page), [ime]);
        }
        assert_eq!(d.page.ran, "");
    }
}

#[test]
fn backspace_takes_what_was_typed() {
    let methods = Ibus::all()
        .into_iter()
        .flat_map(|m| [(m.clone(), false), (m, true)]);
    for (method, tells) in methods {
        let desk = || {
            let mut d = Desk::new(method.clone());
            d.tells = tells;
            d
        };
        for used in ["ㅜ", "ㅌ", "ㄱㅏ"] {
            let mut d = desk();
            d.page.commands = true;
            for c in used.chars() {
                d.letter(c);
            }
            d.page.commands = false;
            for c in letters("하난") {
                d.letter(c);
            }
            // After a vowel it has another syllable in hand than we do. If the keyboard does not tell, nobody
            // does when that is empty, and the letter goes with the next key.
            let late = used == "ㅜ" && method.reorder && !tells;
            for left in ["하나", if late { "하나" } else { "하ㄴ" }, "하"] {
                d.back();
                assert_eq!(d.page.all(), left, "{used} {method:?}");
            }
            d.types("나");
            assert_eq!(d.page.all(), "하나");
        }
        // It has 타 in hand after that, and commits it with the space. ㅌ was a command.
        let mut d = desk();
        d.page.commands = true;
        d.letter('ㅌ');
        d.page.commands = false;
        d.letter('ㅏ');
        d.letter('ㄴ');
        d.back();
        d.space();
        assert_eq!(d.page.all(), "ㅏ ", "{method:?}");
        // What was finished here is text like any other: a character for a key.
        let mut d = desk();
        d.types("둘셋");
        d.finish();
        for left in ["둘", ""] {
            d.back();
            assert_eq!(d.page.all(), left, "{method:?}");
        }
        // As a command it is a key like the others.
        let mut d = desk();
        d.page.text = "xyz".into();
        d.page.commands = true;
        for c in "ㄷㅏ".chars() {
            d.letter(c);
        }
        d.back();
        assert_eq!((&*d.page.text, &*d.page.ran), ("xy", "ㄷㅏ"));
        d.letter('ㅓ');
        assert_eq!(d.page.ran, "ㄷㅏㅓ");
    }
}

/// Backspace has emptied its hand. What it shows then is new, the same letter as well.
#[test]
fn the_same_letter_after_backspace() {
    for method in Ibus::all() {
        for (c, tells) in LETTERS.chars().flat_map(|c| [(c, false), (c, true)]) {
            // Only the keyboard tells that it was one.
            let backs = |n| if tells { n } else { 0 };
            let mut d = Desk::new(method.clone());
            d.tells = tells;
            d.page.text = "xyz".into();
            d.page.commands = true;
            d.letter(c);
            d.back();
            assert_eq!(d.page.backs, backs(1), "{method:?}");
            d.letter(c);
            assert_eq!(d.page.ran, format!("{c}{c}"), "{method:?}");
            // For the text now: it was not typed there.
            d.page.commands = false;
            d.back();
            assert_eq!(d.page.backs, backs(2), "{method:?}");
            d.letter(c);
            let left = if tells { "x" } else { "xyz" };
            assert_eq!(d.page.all(), format!("{left}{c}"), "{method:?}");
            // It is what is being composed.
            d.back();
            assert_eq!(d.page.all(), left, "{method:?}");
            // Nothing is in hand any more: a key like the others.
            d.back();
            assert_eq!(d.page.text.len(), left.len() - 1, "{method:?}");
            assert_eq!((d.page.backs, d.hand.own), (backs(2), None));
        }
    }
}

/// All keys go down before the input method answers for the first.
#[test]
fn hands_are_quicker_than_the_input_method() {
    let down = |d: &mut Desk, keys: &str| {
        for k in keys.chars() {
            d.hand.down(match k {
                ' ' => SPACE,
                '<' => BACKSPACE,
                c => key(c),
            });
        }
    };
    for method in Ibus::all() {
        for used in LETTERS.chars() {
            let mut d = Desk::new(method.clone());
            down(&mut d, &format!("{used}ㅎㅏ ㄴ<<<ㅌ"));
            d.page.commands = true;
            d.letter(used);
            d.page.commands = false;
            d.letter('ㅎ');
            d.letter('ㅏ');
            // The keys behind the space are not for the syllable in front of it.
            d.space();
            assert_eq!(d.page.all(), "하 ", "{used} {method:?}");
            d.letter('ㄴ');
            // It takes the first, and the window gets the others.
            for left in ["하 ", "하", ""] {
                d.back();
                assert_eq!(d.page.all(), left, "{used} {method:?}");
            }
            d.page.commands = true;
            d.letter('ㅌ');
            assert_eq!(d.page.ran, format!("{used}ㅌ"));
            assert_eq!(d.page.keys, [Some(key(used)), Some(key('ㅌ'))]);
            assert_eq!((d.page.backs, d.hand.keys.len()), (0, 0));
        }
    }
}

/// winit keeps to itself what some input methods show after a commit. Their letters come late then, but all
/// of them, once and in their order.
#[test]
fn an_input_method_that_is_not_heard() {
    for reorder in [false, true] {
        for used in LETTERS.chars() {
            let mut d = Desk::new(Ibus {
                reorder,
                silent: true,
                ..Ibus::default()
            });
            d.tells = true;
            d.page.commands = true;
            for c in [used, 'ㅏ', 'ㄴ', 'ㅏ', 'ㅈ'] {
                d.letter(c);
            }
            let all = d.method.flush();
            d.tell(all);
            assert_eq!(d.page.ran, format!("{used}ㅏㄴㅏㅈ"));
            d.hand.passed(PhysicalKey::Code(KeyCode::Escape));

            d.letter(used);
            d.page.commands = false;
            for c in letters("한글") {
                d.letter(c);
            }
            d.space();
            assert_eq!(d.page.all(), "한글 ", "{used} {reorder}");
        }
    }
}

/// Where a letter is not on the key that the usual layout has it on, the keyboard tells the key.
#[test]
fn the_key_counts_in_every_layout() {
    let code = PhysicalKey::Code;
    let mut d = Desk::default();
    d.page.commands = true;
    let press = |d: &mut Desk, key: KeyCode, all: &[&str]| {
        d.hand.down(code(key));
        let all = all.iter().map(|t| Ime::Preedit((*t).into(), None));
        d.tell(all.collect());
        std::mem::take(&mut d.page.keys)
    };
    // The 3-set layout: ㅔ is on c, ㄳ on shift+v, and ㄱ has a key for each end of a syllable.
    assert_eq!(
        press(&mut d, KeyCode::KeyC, &["", "ㅔ"]),
        [Some(code(KeyCode::KeyC))]
    );
    assert_eq!(
        press(&mut d, KeyCode::KeyK, &["게"]),
        [Some(code(KeyCode::KeyK))]
    );
    assert_eq!(
        press(&mut d, KeyCode::KeyV, &["겏"]),
        [Some(code(KeyCode::KeyV))]
    );
    d.hand = Hand::default();
    // Japanese: letters become a syllable.
    assert_eq!(
        press(&mut d, KeyCode::KeyK, &["", "ｋ"]),
        [Some(code(KeyCode::KeyK))]
    );
    assert_eq!(
        press(&mut d, KeyCode::KeyA, &["か"]),
        [Some(code(KeyCode::KeyA))]
    );
    assert_eq!(
        press(&mut d, KeyCode::KeyN, &["かｎ"]),
        [Some(code(KeyCode::KeyN))]
    );
    d.hand = Hand::default();
    // Chinese: a space between the syllables is nobody's key.
    assert_eq!(
        press(&mut d, KeyCode::KeyW, &["", "w"]),
        [Some(code(KeyCode::KeyW))]
    );
    assert_eq!(
        press(&mut d, KeyCode::KeyL, &["w l"]),
        [Some(code(KeyCode::KeyL))]
    );
    // Somebody else had the key x, some time ago.
    d.hand = Hand::default();
    let then = Instant::now()
        .checked_sub(PATIENCE)
        .expect("it is up long enough");
    d.hand.keys.push_back((then, code(KeyCode::KeyX)));
    assert_eq!(
        press(&mut d, KeyCode::KeyC, &["", "ㅔ"]),
        [Some(code(KeyCode::KeyC))]
    );
    // Or just now. A key that the window got is answered for.
    d.hand = Hand::default();
    d.hand.down(code(KeyCode::KeyX));
    assert_eq!(
        press(&mut d, KeyCode::KeyC, &["", "ㅊ"]),
        [Some(code(KeyCode::KeyC))]
    );
    d.hand.down(code(KeyCode::Digit0));
    d.hand.down(code(KeyCode::KeyC));
    d.hand.passed(code(KeyCode::Digit0));
    let all = vec![nothing(), Ime::Preedit("ㅔ".into(), None)];
    d.tell(all);
    assert_eq!(
        std::mem::take(&mut d.page.keys),
        [Some(code(KeyCode::KeyC))]
    );
    // A key that writes nothing, and that nobody answered for.
    d.hand = Hand::default();
    d.hand.down(code(KeyCode::Escape));
    assert_eq!(
        press(&mut d, KeyCode::KeyC, &["", "ㅔ"]),
        [Some(code(KeyCode::KeyC))]
    );
    d.hand.down(code(KeyCode::Escape));
    // Held down: the keyboard does not tell of it again.
    let again = |c: &str| {
        let commit = Ime::Commit(c.into());
        vec![
            nothing(),
            nothing(),
            commit,
            nothing(),
            Ime::Preedit(c.into(), None),
        ]
    };
    d.tell(again("ㅔ"));
    assert_eq!(
        std::mem::take(&mut d.page.keys),
        [Some(code(KeyCode::KeyC))]
    );
    // It does not tell at all.
    d.hand = Hand::default();
    d.tell(vec![nothing(), Ime::Preedit("ㅔ".into(), None)]);
    d.tell(again("ㅔ"));
    assert_eq!(d.page.keys, [None, None]);
}

/// Hanja, and letters that were a command before they became something else.
#[test]
fn other_text_in_place_of_letters() {
    let mut d = Desk::default();
    d.types("한");
    d.tell(vec![Ime::Preedit("漢".into(), None)]);
    d.tell(vec![nothing(), Ime::Commit("漢".into())]);
    assert_eq!(d.page.all(), "漢");

    // Finished here, and changed afterwards.
    let mut d = Desk::default();
    d.types("한");
    d.finish();
    d.tell(vec![nothing(), Ime::Commit("漢".into())]);
    assert_eq!(d.page.all(), "한漢");
    d.method = Ibus::default();
    d.types("글 ");
    assert_eq!(d.page.all(), "한漢글 ");

    // Pinyin with a command in front of it.
    let mut d = Desk::default();
    d.page.commands = true;
    d.tell(vec![nothing(), Ime::Preedit("w".into(), None)]);
    d.page.commands = false;
    for (text, shown) in [("wh", "h"), ("w ha", "ha"), ("w hao", "hao")] {
        d.tell(vec![Ime::Preedit(text.into(), None)]);
        assert_eq!(d.page.all(), shown);
    }
    d.tell(vec![nothing(), Ime::Commit("我好".into())]);
    assert_eq!((&*d.page.text, &*d.page.shown), ("我好", ""));
    assert_eq!(d.hand.own, None);

    // Another input method.
    let mut d = Desk::default();
    d.types("한");
    d.finish();
    assert_eq!(d.hand.event(Ime::Disabled, &mut d.page), [Ime::Disabled]);
    d.method = Ibus::default();
    d.types("글");
    assert_eq!(d.page.all(), "한글");
}

#[test]
fn doubled_letters_that_a_layout_makes_of_two() {
    let mut d = Desk::default();
    d.page.commands = true;
    for (text, ran) in [
        ("이", "ㅇㅣ"),
        ("잇", "ㅅ"),
        ("있", "ㅅ"),
        ("잇", ""),
        ("이", ""),
    ] {
        d.page.ran.clear();
        d.page.text = "xy".into();
        d.tell(vec![Ime::Preedit(text.into(), None)]);
        assert_eq!(d.page.ran, ran, "{text}");
        assert_eq!(
            d.page.text.len(),
            if ran.is_empty() { 1 } else { 2 },
            "{text}"
        );
    }
}
