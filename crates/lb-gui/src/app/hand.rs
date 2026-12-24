//! Hangul under X11, where the input method cannot be switched off for a moment.
//!
//! Elsewhere it is off while keys are commands, and it is told to forget a syllable that was finished here
//! (app/typing.rs). winit makes a new input context for either. Under X11 a new one gets no key before the
//! window has lost the focus and got it back: Hangul would be dead from then on. So there the input method
//! stays on and takes the letters, and what it shows tells which ones. They are commands or text, like
//! those of every other key.
//!
//! But it goes on composing with letters that were commands, or that were typed already when the focus
//! moved: after `ctrl+b n` it makes 후 of the next ㅎ. [`Hand`] knows what it has in hand. Once some of
//! that is used, the syllable is put together here, from the letters that were typed since, until both
//! have the same in hand again.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use winit::event::Ime;
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::input::{hangul, layout};

/// So long a key waits for what the input method makes of it. After that somebody else had it.
const PATIENCE: Duration = Duration::from_secs(2);

const BACKSPACE: PhysicalKey = PhysicalKey::Code(KeyCode::Backspace);

/// What becomes of the keys that the input method takes.
pub trait Keys {
    /// Is the next one a command?
    fn commands(&self) -> bool;
    /// A letter that is one.
    fn command(&mut self, letter: Letter);
    /// Backspace, taken for letters that were used already.
    fn backspace(&mut self);
}

/// A letter that the input method took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Letter {
    pub c: char,
    /// The key that wrote it, if the keyboard told.
    pub key: Option<PhysicalKey>,
    /// The key of the letter before it wrote this one too: ㄳ is one key in some layouts.
    with_last: bool,
}

/// What the input method has in hand.
#[derive(Debug, Default)]
pub struct Hand {
    /// The letters it is composing with.
    has: Vec<char>,
    /// It shows nothing any more. It commits them next, or they are gone.
    hidden: bool,
    /// It has committed something. `has` is what it kept, and shows again.
    committed: bool,
    /// Some of `has` was used. What was typed since, as far as the syllable is not finished.
    own: Option<Vec<char>>,
    /// Keys that went down and that it has not answered for.
    keys: VecDeque<(Instant, PhysicalKey)>,
    /// The last letter and its key. While that is held down, nothing tells of it again.
    last: Option<(char, PhysicalKey)>,
}

impl Hand {
    /// Everything in it was used: the syllable was finished here.
    pub fn use_all(&mut self) {
        self.own = (!self.has.is_empty()).then(Vec::new);
    }

    /// A key went down. The keyboard tells before the input method has it.
    pub fn down(&mut self, key: PhysicalKey) {
        if self.keys.len() == 16 {
            self.keys.pop_front();
        }
        self.keys.push_back((Instant::now(), key));
    }

    /// The window got this key: the input method did not want it, and has nothing in hand any more.
    pub fn passed(&mut self, key: PhysicalKey) {
        let mut keys = std::mem::take(&mut self.keys);
        if let Some(i) = keys.iter().position(|(_, k)| *k == key) {
            keys.drain(..=i);
        }
        *self = Hand {
            keys,
            ..Hand::default()
        };
    }

    /// An event of the input method: what it is to the window.
    pub fn event(&mut self, ime: Ime, to: &mut impl Keys) -> Vec<Ime> {
        while let Some((t, _)) = self.keys.front()
            && t.elapsed() > PATIENCE
        {
            self.keys.pop_front();
        }
        // Then it took the last letter back. After any other key that ends what it shows, it commits.
        let backspace = self.keys.front().is_some_and(|(_, k)| *k == BACKSPACE);
        let (text, commits) = match &ime {
            Ime::Preedit(text, _) if text.is_empty() && !backspace => {
                // It says so after a commit too, before it shows what it kept.
                self.hidden |= !self.committed;
                return match self.own {
                    None => vec![ime],
                    Some(_) => Vec::new(),
                };
            }
            Ime::Preedit(text, _) => (text, false),
            Ime::Commit(text) => (text, true),
            // It is another one now, or none.
            Ime::Enabled | Ime::Disabled => {
                *self = Hand::default();
                return vec![ime];
            }
        };
        let mut now = hangul::letters(text);
        now.retain(|c| !c.is_whitespace());
        let had = std::mem::take(&mut self.has);
        let (new, mut gone) = if self.hidden && !commits {
            (now.clone(), had)
        } else {
            differ(had, &now)
        };
        let less = !commits && new.is_empty() && !gone.is_empty();
        if less && let Some(i) = self.keys.iter().position(|(_, k)| *k == BACKSPACE) {
            self.keys.drain(..=i);
        }
        (self.hidden, self.committed) = (false, commits);
        // It commits what it never showed, and has nothing in hand after that.
        let whole = commits && !new.is_empty();
        if !commits {
            self.has = now;
        } else if !whole {
            // It goes on with the rest.
            self.has = std::mem::take(&mut gone);
        }
        let new = self.written(new);
        if self.own.is_none() && !to.commands() {
            return vec![ime];
        }

        let mut own = self.own.take().unwrap_or_default();
        let typed = own.len();
        for c in gone.iter().rev() {
            if let Some(i) = own.iter().rposition(|o| o == c) {
                own.remove(i);
            }
        }
        // Backspace took none of what was typed since: it is for the window.
        if less && own.len() == typed {
            to.backspace();
        }
        for letter in new {
            if !to.commands() {
                own.push(letter.c);
            } else if !letter.with_last {
                to.command(letter);
            }
        }
        self.compose(&own, whole)
    }

    /// The letters with the keys that wrote them, in the order in which these went down.
    fn written(&mut self, mut new: Vec<char>) -> Vec<Letter> {
        let writes = |k: &(Instant, PhysicalKey)| layout::us(k.1).is_some();
        let told = self.keys.iter().any(writes);
        let keys = &mut self.keys;
        let usual = |keys: &VecDeque<(Instant, PhysicalKey)>, c: char| {
            keys.iter().position(|(_, k)| layout::writes(*k, c))
        };
        // ㅏ and then ㄴ can come as 나.
        new.sort_by_key(|c| usual(keys, *c).unwrap_or(usize::MAX));
        let last = &mut self.last;
        let letter = |c| {
            // Another layout than the usual one: the first key that is left.
            let i = usual(keys, c).or_else(|| keys.iter().position(writes));
            let key = i.and_then(|i| keys.drain(..=i).next_back());
            let key = key.map(|(_, k)| k);
            if let Some(k) = key {
                *last = Some((c, k));
            }
            Letter {
                c,
                key: last.filter(|l| l.0 == c).map(|l| l.1),
                with_last: told && key.is_none(),
            }
        };
        new.into_iter().map(letter).collect()
    }

    /// The text of the letters that were typed since something was used. `whole`: nothing more belongs to it.
    fn compose(&mut self, own: &[char], whole: bool) -> Vec<Ime> {
        let (mut done, mut now) = hangul::compose(own);
        if whole {
            done.push_str(&std::mem::take(&mut now));
        } else if !own.iter().all(|c| layout::hangul(*c)) {
            // Only the input method knows when that is finished.
            now = std::mem::take(&mut done) + &now;
        }
        let rest = hangul::letters(&now);
        // From here on what the input method shows is right.
        self.own = (rest != self.has).then_some(rest);
        let end = Some((now.len(), now.len()));
        let mut all = Vec::new();
        if !done.is_empty() {
            all.push(Ime::Commit(done));
        }
        all.push(Ime::Preedit(now, end));
        all
    }
}

/// The letters of `now` that are not among those it `had`, and those of them that are gone.
fn differ(had: Vec<char>, now: &[char]) -> (Vec<char>, Vec<char>) {
    let (mut new, mut gone) = (Vec::new(), had);
    for c in now {
        match gone.iter().position(|g| g == c) {
            Some(i) => {
                gone.remove(i);
            }
            None => new.push(*c),
        }
    }
    // Some layouts make ㅆ of ㅅ and ㅅ, and backspace makes ㅅ of it.
    new.retain_mut(|n| {
        for g in 0..gone.len() {
            if hangul::doubled(gone[g]) == Some(*n) {
                *n = gone.remove(g);
                return true;
            }
            if hangul::doubled(*n) == Some(gone[g]) {
                gone[g] = *n;
                return false;
            }
        }
        true
    });
    (new, gone)
}

#[cfg(test)]
#[path = "hand_tests.rs"]
pub(super) mod tests;
